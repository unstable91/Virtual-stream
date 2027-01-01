//! FFmpeg hardware video decoder (`AV_HWDEVICE_TYPE_D3D11VA`) with software fallback.

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::Once;

use ffmpeg_next::ffi;
use tracing::{debug, info, warn};
use uvs_proto::CodecId;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::System::LibraryLoader::{LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
use windows::core::{HSTRING, Interface};

use crate::MediaError;
use crate::d3d::D3DContext;

static FFMPEG_INIT: Once = Once::new();

/// LGPL-3.0 FFmpeg shared libraries in topological dependency order.
pub const FFMPEG_OVERRIDE_DLLS: [&str; 3] = ["avutil-61.dll", "swresample-7.dll", "avcodec-63.dll"];

/// User-writable override directory where end users may drop ABI-compatible custom LGPL FFmpeg
/// builds (satisfies LGPL-3.0 §4 library replacement even inside a sealed Microsoft Store MSIX).
pub fn ffmpeg_override_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("UVS_FFMPEG_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("UnstableVS").join("ffmpeg")
}

/// Pre-load any user-supplied LGPL FFmpeg DLLs from `ffmpeg_override_dir()` before Windows
/// resolves the delay-loaded imports for `avutil-61.dll` / `avcodec-63.dll`.
/// Returns `true` if at least one user-supplied override DLL was loaded.
pub fn preload_ffmpeg_overrides() -> bool {
    let dir = ffmpeg_override_dir();
    if !dir.is_dir() {
        return false;
    }
    let mut loaded_any = false;
    for dll in FFMPEG_OVERRIDE_DLLS {
        let candidate = dir.join(dll);
        if candidate.is_file() {
            let wide = HSTRING::from(candidate.as_os_str());
            match unsafe { LoadLibraryExW(&wide, None, LOAD_WITH_ALTERED_SEARCH_PATH) } {
                Ok(_) => {
                    info!(path = %candidate.display(), "Loaded user-supplied LGPL FFmpeg override DLL");
                    loaded_any = true;
                }
                Err(e) => {
                    warn!(
                        path = %candidate.display(),
                        error = %e,
                        "Failed to load user FFmpeg override DLL; falling back to bundled LGPL build"
                    );
                }
            }
        }
    }
    loaded_any
}

pub fn ensure_ffmpeg_init() {
    FFMPEG_INIT.call_once(|| {
        preload_ffmpeg_overrides();
        let _ = ffmpeg_next::init();
        unsafe {
            ffi::av_log_set_level(ffi::AV_LOG_WARNING);
        }
    });
}

/// Decoded video frame ready for the D3D11 renderer.
pub enum DecodedFrame {
    /// Hardware-decoded NV12 texture array slice living directly on our shared `ID3D11Device`.
    D3D11 {
        /// Holds the underlying `AVFrame` alive until the GPU copy completes.
        _av_frame: AvFrameGuard,
        texture: ID3D11Texture2D,
        array_slice: u32,
        width: u32,
        height: u32,
    },
    /// Software-decoded fallback converted to packed NV12 bytes (`Y` plane followed by interleaved `UV`).
    SoftwareNv12 {
        nv12: Vec<u8>,
        width: u32,
        height: u32,
    },
}

/// RAII wrapper around `*mut ffi::AVFrame`.
pub struct AvFrameGuard(*mut ffi::AVFrame);

unsafe impl Send for AvFrameGuard {}

impl Drop for AvFrameGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ffi::av_frame_free(&mut self.0);
            }
        }
    }
}

pub struct VideoDecoder {
    ctx: *mut ffi::AVCodecContext,
    pkt: *mut ffi::AVPacket,
    /// Pending SPS/PPS/VPS config bytes prepended to the next media packet (scrcpy convention).
    pending_config: Option<Vec<u8>>,
    hw_active: bool,
}

unsafe impl Send for VideoDecoder {}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        unsafe {
            if !self.pkt.is_null() {
                ffi::av_packet_free(&mut self.pkt);
            }
            if !self.ctx.is_null() {
                ffi::avcodec_free_context(&mut self.ctx);
            }
        }
    }
}

unsafe extern "C" fn select_d3d11_format(
    _ctx: *mut ffi::AVCodecContext,
    pix_fmts: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    let mut p = pix_fmts;
    while !p.is_null() && unsafe { *p } != ffi::AVPixelFormat::AV_PIX_FMT_NONE {
        if unsafe { *p } == ffi::AVPixelFormat::AV_PIX_FMT_D3D11 {
            return ffi::AVPixelFormat::AV_PIX_FMT_D3D11;
        }
        p = unsafe { p.add(1) };
    }
    // Fall back to the first offered software format.
    if !pix_fmts.is_null() {
        unsafe { *pix_fmts }
    } else {
        ffi::AVPixelFormat::AV_PIX_FMT_NONE
    }
}

impl VideoDecoder {
    /// Open an FFmpeg video decoder for `codec_id`, attaching a D3D11VA hardware device
    /// built on top of `d3d.device` so decoded textures live on the rendering GPU.
    pub fn new(codec_id: CodecId, d3d: Option<&D3DContext>) -> Result<Self, MediaError> {
        ensure_ffmpeg_init();

        let av_codec_id = match codec_id {
            CodecId::H264 => ffi::AVCodecID::AV_CODEC_ID_H264,
            CodecId::H265 => ffi::AVCodecID::AV_CODEC_ID_HEVC,
            CodecId::Av1 => ffi::AVCodecID::AV_CODEC_ID_AV1,
            CodecId::Vp8 => ffi::AVCodecID::AV_CODEC_ID_VP8,
            CodecId::Vp9 => ffi::AVCodecID::AV_CODEC_ID_VP9,
            other => return Err(MediaError::UnsupportedCodec(other)),
        };

        unsafe {
            let codec = ffi::avcodec_find_decoder(av_codec_id);
            if codec.is_null() {
                return Err(MediaError::Ffmpeg(format!(
                    "FFmpeg decoder not found for {codec_id:?}"
                )));
            }

            let ctx = ffi::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(MediaError::Ffmpeg("avcodec_alloc_context3 failed".into()));
            }

            (*ctx).flags |= ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            // Frame-level multithreading adds 1+ frames of decode latency.
            (*ctx).thread_count = 1;

            let mut hw_active = false;
            if let Some(d3d_ctx) = d3d
                && d3d_ctx.supports_video
            {
                match create_d3d11va_hw_ctx(d3d_ctx) {
                    Ok(hw_buf) => {
                        (*ctx).hw_device_ctx = hw_buf;
                        (*ctx).get_format = Some(select_d3d11_format);
                        hw_active = true;
                        info!(?codec_id, adapter = %d3d_ctx.adapter_name, "D3D11VA hardware decode enabled");
                    }
                    Err(e) => {
                        warn!(error = %e, "D3D11VA setup failed, falling back to software decode");
                    }
                }
            } else if let Some(d3d_ctx) = d3d {
                info!(
                    ?codec_id,
                    adapter = %d3d_ctx.adapter_name,
                    "D3D11 adapter lacks VIDEO_SUPPORT; using software video decode"
                );
            }

            let ret = ffi::avcodec_open2(ctx, codec, ptr::null_mut());
            if ret < 0 {
                let mut c = ctx;
                ffi::avcodec_free_context(&mut c);
                return Err(MediaError::Ffmpeg(format!("avcodec_open2 failed: {ret}")));
            }

            let pkt = ffi::av_packet_alloc();
            if pkt.is_null() {
                let mut c = ctx;
                ffi::avcodec_free_context(&mut c);
                return Err(MediaError::Ffmpeg("av_packet_alloc failed".into()));
            }

            Ok(Self {
                ctx,
                pkt,
                pending_config: None,
                hw_active,
            })
        }
    }

    pub fn is_hw_active(&self) -> bool {
        self.hw_active
    }

    /// Feed one scrcpy packet (`config = true` stores SPS/PPS to prepend to the next frame).
    /// Returns zero or more decoded frames.
    pub fn decode_packet(
        &mut self,
        data: &[u8],
        config: bool,
        pts_us: Option<u64>,
    ) -> Result<Vec<DecodedFrame>, MediaError> {
        if config {
            debug!(len = data.len(), "Caching codec config packet (SPS/PPS)");
            self.pending_config = Some(data.to_vec());
            return Ok(Vec::new());
        }

        // Prepend cached config packet (SPS/PPS) to the first frame after config.
        let combined: Vec<u8>;
        let payload = if let Some(cfg) = self.pending_config.take() {
            combined = [cfg.as_slice(), data].concat();
            combined.as_slice()
        } else {
            data
        };

        unsafe {
            ffi::av_packet_unref(self.pkt);
            let ret = ffi::av_new_packet(self.pkt, payload.len() as i32);
            if ret < 0 {
                return Err(MediaError::Ffmpeg(format!("av_new_packet failed: {ret}")));
            }
            ptr::copy_nonoverlapping(payload.as_ptr(), (*self.pkt).data, payload.len());
            (*self.pkt).pts = pts_us.map(|p| p as i64).unwrap_or(ffi::AV_NOPTS_VALUE);

            let ret = ffi::avcodec_send_packet(self.ctx, self.pkt);
            ffi::av_packet_unref(self.pkt);
            if ret < 0 && ret != ffi::AVERROR(ffi::EAGAIN) {
                return Err(MediaError::Ffmpeg(format!(
                    "avcodec_send_packet failed: {ret}"
                )));
            }

            self.drain_frames()
        }
    }

    /// Flush any buffered frames at end-of-stream (useful in offline tests).
    pub fn flush(&mut self) -> Result<Vec<DecodedFrame>, MediaError> {
        unsafe {
            let _ = ffi::avcodec_send_packet(self.ctx, ptr::null());
            self.drain_frames()
        }
    }

    unsafe fn drain_frames(&mut self) -> Result<Vec<DecodedFrame>, MediaError> {
        let mut out = Vec::with_capacity(1);
        loop {
            let frame = unsafe { ffi::av_frame_alloc() };
            if frame.is_null() {
                return Err(MediaError::Ffmpeg("av_frame_alloc failed".into()));
            }
            let ret = unsafe { ffi::avcodec_receive_frame(self.ctx, frame) };
            if ret == ffi::AVERROR(ffi::EAGAIN) || ret == ffi::AVERROR_EOF {
                let mut f = frame;
                unsafe { ffi::av_frame_free(&mut f) };
                break;
            }
            if ret < 0 {
                let mut f = frame;
                unsafe { ffi::av_frame_free(&mut f) };
                return Err(MediaError::Ffmpeg(format!(
                    "avcodec_receive_frame failed: {ret}"
                )));
            }

            let width = unsafe { (*frame).width as u32 };
            let height = unsafe { (*frame).height as u32 };
            let fmt = unsafe { (*frame).format };

            if fmt == ffi::AVPixelFormat::AV_PIX_FMT_D3D11 as i32 {
                let raw_tex = unsafe { (*frame).data[0] as *mut c_void };
                let array_slice = unsafe { (*frame).data[1] as usize as u32 };
                // Borrow the COM pointer from FFmpeg and AddRef it into an owned ID3D11Texture2D.
                let borrowed = unsafe { ID3D11Texture2D::from_raw_borrowed(&raw_tex) };
                let texture = borrowed
                    .ok_or_else(|| MediaError::D3D("null D3D11 texture in AVFrame".into()))?
                    .clone();
                out.push(DecodedFrame::D3D11 {
                    _av_frame: AvFrameGuard(frame),
                    texture,
                    array_slice,
                    width,
                    height,
                });
            } else {
                let guard = AvFrameGuard(frame);
                let nv12 = unsafe { sw_frame_to_nv12(frame, width, height)? };
                drop(guard);
                out.push(DecodedFrame::SoftwareNv12 {
                    nv12,
                    width,
                    height,
                });
            }
        }
        Ok(out)
    }
}

/// Build an FFmpeg `AV_HWDEVICE_TYPE_D3D11VA` context wrapping our existing `ID3D11Device`.
unsafe fn create_d3d11va_hw_ctx(d3d: &D3DContext) -> Result<*mut ffi::AVBufferRef, MediaError> {
    let hw_device_ref =
        unsafe { ffi::av_hwdevice_ctx_alloc(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA) };
    if hw_device_ref.is_null() {
        return Err(MediaError::Ffmpeg("av_hwdevice_ctx_alloc failed".into()));
    }

    let hw_ctx = unsafe { &mut *((*hw_device_ref).data as *mut ffi::AVHWDeviceContext) };
    let d3d_hw = unsafe { &mut *(hw_ctx.hwctx as *mut ffi::AVD3D11VADeviceContext) };

    // Hand FFmpeg an owned COM reference (FFmpeg releases `device` on context uninit).
    let owned_device = d3d.device.clone();
    d3d_hw.device = owned_device.into_raw() as *mut ffi::ID3D11Device;

    let ret = unsafe { ffi::av_hwdevice_ctx_init(hw_device_ref) };
    if ret < 0 {
        let mut r = hw_device_ref;
        unsafe { ffi::av_buffer_unref(&mut r) };
        return Err(MediaError::Ffmpeg(format!(
            "av_hwdevice_ctx_init(D3D11VA) failed: {ret}"
        )));
    }
    Ok(hw_device_ref)
}

/// Convert a software-decoded `YUV420P` or `NV12` AVFrame into tightly packed NV12 bytes.
unsafe fn sw_frame_to_nv12(
    frame: *const ffi::AVFrame,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, MediaError> {
    let w = width as usize;
    let h = height as usize;
    let mut nv12 = vec![0u8; w * h + w * (h / 2)];
    let fmt = unsafe { (*frame).format };

    let y_ptr = unsafe { (*frame).data[0] };
    let y_stride = unsafe { (*frame).linesize[0] as usize };
    for row in 0..h {
        unsafe {
            ptr::copy_nonoverlapping(y_ptr.add(row * y_stride), nv12.as_mut_ptr().add(row * w), w);
        }
    }

    let uv_dst = &mut nv12[w * h..];
    if fmt == ffi::AVPixelFormat::AV_PIX_FMT_NV12 as i32 {
        let uv_ptr = unsafe { (*frame).data[1] };
        let uv_stride = unsafe { (*frame).linesize[1] as usize };
        for row in 0..(h / 2) {
            unsafe {
                ptr::copy_nonoverlapping(
                    uv_ptr.add(row * uv_stride),
                    uv_dst.as_mut_ptr().add(row * w),
                    w,
                );
            }
        }
    } else if fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32
        || fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P as i32
    {
        let u_ptr = unsafe { (*frame).data[1] };
        let v_ptr = unsafe { (*frame).data[2] };
        let u_stride = unsafe { (*frame).linesize[1] as usize };
        let v_stride = unsafe { (*frame).linesize[2] as usize };
        for row in 0..(h / 2) {
            let dst_row = &mut uv_dst[row * w..(row + 1) * w];
            for col in 0..(w / 2) {
                unsafe {
                    dst_row[col * 2] = *u_ptr.add(row * u_stride + col);
                    dst_row[col * 2 + 1] = *v_ptr.add(row * v_stride + col);
                }
            }
        }
    } else {
        return Err(MediaError::Ffmpeg(format!(
            "unsupported software pixel format {fmt}"
        )));
    }

    Ok(nv12)
}
