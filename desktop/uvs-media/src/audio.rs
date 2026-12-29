//! Low-latency Opus/AAC/FLAC audio decoder (FFmpeg) -> adaptive WASAPI output (`cpal`)
//! with drift-capped ring buffer, native format/rate/channel adaptation, and automatic
//! Windows default-device hot-swap recovery (e.g., Bluetooth headphones <-> laptop speakers).

use std::collections::VecDeque;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cpal::SampleFormat;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ffmpeg_next::ffi;
use parking_lot::Mutex;
use tracing::{info, warn};
use uvs_proto::CodecId;

use crate::MediaError;
use crate::decoder::ensure_ffmpeg_init;

const INPUT_SAMPLE_RATE: u32 = 48_000;
const INPUT_CHANNELS: usize = 2;
/// Target steady-state buffer (~45 ms stereo frames at 48 kHz).
const TARGET_FRAMES: usize = (INPUT_SAMPLE_RATE as usize * 45) / 1000;
/// Cap before dropping excess buffered frames (~140 ms).
const MAX_FRAMES: usize = (INPUT_SAMPLE_RATE as usize * 140) / 1000;
/// How often to check whether Windows switched the default output endpoint.
const DEVICE_POLL_INTERVAL: Duration = Duration::from_millis(1200);
/// Retry interval when no audio output device is currently available.
const RETRY_INTERVAL: Duration = Duration::from_millis(1500);

/// Stereo frame ring buffer with stateful linear interpolation resampler.
struct StereoRing {
    frames: VecDeque<(f32, f32)>,
    input_rate: u32,
    cur: (f32, f32),
    next: (f32, f32),
    has_pair: bool,
    frac: f64,
}

impl StereoRing {
    fn new(input_rate: u32) -> Self {
        Self {
            frames: VecDeque::with_capacity(MAX_FRAMES + 1024),
            input_rate: input_rate.max(8_000),
            cur: (0.0, 0.0),
            next: (0.0, 0.0),
            has_pair: false,
            frac: 0.0,
        }
    }

    fn set_input_rate(&mut self, rate: u32) {
        if rate >= 8_000 && rate != self.input_rate {
            self.input_rate = rate;
        }
    }

    fn clear(&mut self) {
        self.frames.clear();
        self.cur = (0.0, 0.0);
        self.next = (0.0, 0.0);
        self.has_pair = false;
        self.frac = 0.0;
    }

    #[inline]
    fn push_frame(&mut self, l: f32, r: f32) {
        self.frames.push_back((l, r));
    }

    fn trim_excess(&mut self) {
        if self.frames.len() > MAX_FRAMES {
            let drop_n = self.frames.len() - TARGET_FRAMES;
            self.frames.drain(..drop_n);
        }
    }

    /// Pop one stereo frame resampled to `output_rate`.
    /// Fast-paths 1:1 passthrough when `input_rate == output_rate`.
    #[inline]
    fn pop_resampled(&mut self, output_rate: u32) -> (f32, f32) {
        let out_rate = output_rate.max(8_000);
        if self.input_rate == out_rate {
            self.has_pair = false;
            self.frac = 0.0;
            return self.frames.pop_front().unwrap_or((0.0, 0.0));
        }

        if !self.has_pair {
            if self.frames.len() < 2 {
                return (0.0, 0.0);
            }
            self.cur = self.frames.pop_front().unwrap_or((0.0, 0.0));
            self.next = self.frames.pop_front().unwrap_or((0.0, 0.0));
            self.has_pair = true;
            self.frac = 0.0;
        }

        let t = self.frac as f32;
        let l = self.cur.0 + (self.next.0 - self.cur.0) * t;
        let r = self.cur.1 + (self.next.1 - self.cur.1) * t;

        let step = self.input_rate as f64 / out_rate as f64;
        self.frac += step;
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            if let Some(s) = self.frames.pop_front() {
                self.cur = self.next;
                self.next = s;
            } else {
                self.cur = self.next;
                self.has_pair = false;
                self.frac = 0.0;
                break;
            }
        }
        (l, r)
    }
}

trait OutputSample: cpal::SizedSample {
    fn from_f32_clamped(v: f32) -> Self;
    fn silence() -> Self;
}

impl OutputSample for f32 {
    #[inline]
    fn from_f32_clamped(v: f32) -> Self {
        v.clamp(-1.0, 1.0)
    }
    #[inline]
    fn silence() -> Self {
        0.0
    }
}

impl OutputSample for f64 {
    #[inline]
    fn from_f32_clamped(v: f32) -> Self {
        v.clamp(-1.0, 1.0) as f64
    }
    #[inline]
    fn silence() -> Self {
        0.0
    }
}

impl OutputSample for i16 {
    #[inline]
    fn from_f32_clamped(v: f32) -> Self {
        (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
    }
    #[inline]
    fn silence() -> Self {
        0
    }
}

impl OutputSample for u16 {
    #[inline]
    fn from_f32_clamped(v: f32) -> Self {
        ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0).round() as u16
    }
    #[inline]
    fn silence() -> Self {
        32768
    }
}

impl OutputSample for i32 {
    #[inline]
    fn from_f32_clamped(v: f32) -> Self {
        (v.clamp(-1.0, 1.0) as f64 * 2_147_483_647.0).round() as i32
    }
    #[inline]
    fn silence() -> Self {
        0
    }
}

impl OutputSample for u32 {
    #[inline]
    fn from_f32_clamped(v: f32) -> Self {
        ((v.clamp(-1.0, 1.0) as f64 * 0.5 + 0.5) * 4_294_967_295.0).round() as u32
    }
    #[inline]
    fn silence() -> Self {
        1u32 << 31
    }
}

impl OutputSample for i8 {
    #[inline]
    fn from_f32_clamped(v: f32) -> Self {
        (v.clamp(-1.0, 1.0) * 127.0).round() as i8
    }
    #[inline]
    fn silence() -> Self {
        0
    }
}

impl OutputSample for u8 {
    #[inline]
    fn from_f32_clamped(v: f32) -> Self {
        ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * 255.0).round() as u8
    }
    #[inline]
    fn silence() -> Self {
        128
    }
}

/// Fill an interleaved output buffer of arbitrary channel count & sample type from `StereoRing`.
fn fill_output_buffer<T: OutputSample>(
    out: &mut [T],
    ring: &mut StereoRing,
    channels: usize,
    output_rate: u32,
) {
    let ch = channels.max(1);
    for frame in out.chunks_exact_mut(ch) {
        let (l, r) = ring.pop_resampled(output_rate);
        match ch {
            1 => {
                frame[0] = T::from_f32_clamped((l + r) * 0.5);
            }
            2 => {
                frame[0] = T::from_f32_clamped(l);
                frame[1] = T::from_f32_clamped(r);
            }
            _ => {
                frame[0] = T::from_f32_clamped(l);
                frame[1] = T::from_f32_clamped(r);
                for extra in &mut frame[2..] {
                    *extra = T::silence();
                }
            }
        }
    }
}

pub struct AudioPlayer {
    ctx: *mut ffi::AVCodecContext,
    pkt: *mut ffi::AVPacket,
    frame: *mut ffi::AVFrame,
    opened: bool,
    ring: Arc<Mutex<StereoRing>>,
    stream: Option<cpal::Stream>,
    device_id: Option<cpal::DeviceId>,
    needs_reopen: Arc<AtomicBool>,
    last_device_check: Instant,
}

unsafe impl Send for AudioPlayer {}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        // Drop the WASAPI stream before freeing FFmpeg structures.
        self.stream = None;
        unsafe {
            if !self.frame.is_null() {
                ffi::av_frame_free(&mut self.frame);
            }
            if !self.pkt.is_null() {
                ffi::av_packet_free(&mut self.pkt);
            }
            if !self.ctx.is_null() {
                ffi::avcodec_free_context(&mut self.ctx);
            }
        }
    }
}

impl AudioPlayer {
    pub fn new(codec_id: CodecId) -> Result<Self, MediaError> {
        ensure_ffmpeg_init();
        let av_id = match codec_id {
            CodecId::Opus => ffi::AVCodecID::AV_CODEC_ID_OPUS,
            CodecId::Aac => ffi::AVCodecID::AV_CODEC_ID_AAC,
            CodecId::Flac => ffi::AVCodecID::AV_CODEC_ID_FLAC,
            other => return Err(MediaError::UnsupportedCodec(other)),
        };

        unsafe {
            let codec = ffi::avcodec_find_decoder(av_id);
            if codec.is_null() {
                return Err(MediaError::Audio(format!(
                    "audio decoder not found for {codec_id:?}"
                )));
            }
            let ctx = ffi::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(MediaError::Audio("avcodec_alloc_context3 failed".into()));
            }
            (*ctx).sample_rate = INPUT_SAMPLE_RATE as i32;
            ffi::av_channel_layout_default(&mut (*ctx).ch_layout, INPUT_CHANNELS as i32);

            let pkt = ffi::av_packet_alloc();
            let frame = ffi::av_frame_alloc();
            if pkt.is_null() || frame.is_null() {
                if !pkt.is_null() {
                    let mut p = pkt;
                    ffi::av_packet_free(&mut p);
                }
                if !frame.is_null() {
                    let mut f = frame;
                    ffi::av_frame_free(&mut f);
                }
                let mut c = ctx;
                ffi::avcodec_free_context(&mut c);
                return Err(MediaError::Audio("packet/frame alloc failed".into()));
            }

            let ring = Arc::new(Mutex::new(StereoRing::new(INPUT_SAMPLE_RATE)));
            let needs_reopen = Arc::new(AtomicBool::new(false));
            let (stream, device_id) =
                open_default_wasapi_stream(ring.clone(), needs_reopen.clone());

            Ok(Self {
                ctx,
                pkt,
                frame,
                opened: false,
                ring,
                stream,
                device_id,
                needs_reopen,
                last_device_check: Instant::now(),
            })
        }
    }

    /// Check if Windows changed the default audio output device (e.g. Bluetooth disconnect ->
    /// laptop speakers) or if the WASAPI stream reported an error, and seamlessly reopen it.
    pub fn check_device_health(&mut self) {
        let error_flagged = self.needs_reopen.load(Ordering::Relaxed);
        let interval = if self.stream.is_some() {
            DEVICE_POLL_INTERVAL
        } else {
            RETRY_INTERVAL
        };
        if !error_flagged && self.last_device_check.elapsed() < interval {
            return;
        }
        self.last_device_check = Instant::now();
        let forced = self.needs_reopen.swap(false, Ordering::SeqCst);

        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            if self.stream.is_some() || self.device_id.is_some() {
                warn!("Default Windows audio output device disconnected; waiting for new device");
                self.stream = None;
                self.device_id = None;
                self.ring.lock().clear();
            }
            return;
        };

        let new_id = device.id().ok();
        let device_changed = self.stream.is_none() || forced || new_id != self.device_id;
        if !device_changed {
            return;
        }

        let dev_name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "Default Output".to_string());
        info!(
            device = %dev_name,
            reason = if forced {
                "stream_error"
            } else if self.stream.is_none() {
                "initial_retry"
            } else {
                "default_device_changed"
            },
            "Switching Windows WASAPI audio output"
        );

        // Drop old stream before opening new endpoint so WASAPI releases cleanly.
        self.stream = None;
        self.ring.lock().clear();

        if let Some(s) =
            open_wasapi_on_device(&device, self.ring.clone(), self.needs_reopen.clone())
        {
            self.stream = Some(s);
            self.device_id = new_id;
        } else {
            self.device_id = None;
        }
    }

    pub fn push_packet(&mut self, data: &[u8], config: bool) -> Result<(), MediaError> {
        self.check_device_health();

        unsafe {
            if config {
                if !self.opened {
                    let extra =
                        ffi::av_mallocz(data.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
                            as *mut u8;
                    if extra.is_null() {
                        return Err(MediaError::Audio("extradata alloc failed".into()));
                    }
                    ptr::copy_nonoverlapping(data.as_ptr(), extra, data.len());
                    (*self.ctx).extradata = extra;
                    (*self.ctx).extradata_size = data.len() as i32;
                    let codec = ffi::avcodec_find_decoder((*self.ctx).codec_id);
                    let ret = ffi::avcodec_open2(self.ctx, codec, ptr::null_mut());
                    if ret < 0 {
                        return Err(MediaError::Audio(format!("audio open2 failed: {ret}")));
                    }
                    self.opened = true;
                }
                return Ok(());
            }

            if !self.opened {
                let codec = ffi::avcodec_find_decoder((*self.ctx).codec_id);
                let ret = ffi::avcodec_open2(self.ctx, codec, ptr::null_mut());
                if ret < 0 {
                    return Err(MediaError::Audio(format!("audio open2 failed: {ret}")));
                }
                self.opened = true;
            }

            ffi::av_packet_unref(self.pkt);
            let ret = ffi::av_new_packet(self.pkt, data.len() as i32);
            if ret < 0 {
                return Err(MediaError::Audio(format!("av_new_packet failed: {ret}")));
            }
            ptr::copy_nonoverlapping(data.as_ptr(), (*self.pkt).data, data.len());
            let ret = ffi::avcodec_send_packet(self.ctx, self.pkt);
            ffi::av_packet_unref(self.pkt);
            if ret < 0 {
                return Ok(());
            }

            loop {
                let ret = ffi::avcodec_receive_frame(self.ctx, self.frame);
                if ret == ffi::AVERROR(ffi::EAGAIN) || ret == ffi::AVERROR_EOF {
                    break;
                }
                if ret < 0 {
                    break;
                }

                let nb = (*self.frame).nb_samples as usize;
                let ch = ((*self.frame).ch_layout.nb_channels as usize).max(1);
                let fmt = (*self.frame).format;
                let frame_rate = (*self.frame).sample_rate;
                let mut ring = self.ring.lock();
                if frame_rate >= 8_000 {
                    ring.set_input_rate(frame_rate as u32);
                }

                if fmt == ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP as i32 {
                    let left = std::slice::from_raw_parts((*self.frame).data[0] as *const f32, nb);
                    let right = if ch >= 2 {
                        std::slice::from_raw_parts((*self.frame).data[1] as *const f32, nb)
                    } else {
                        left
                    };
                    for i in 0..nb {
                        ring.push_frame(left[i], right[i]);
                    }
                } else if fmt == ffi::AVSampleFormat::AV_SAMPLE_FMT_FLT as i32 {
                    let s =
                        std::slice::from_raw_parts((*self.frame).data[0] as *const f32, nb * ch);
                    for i in 0..nb {
                        let l = s[i * ch];
                        let r = if ch >= 2 { s[i * ch + 1] } else { l };
                        ring.push_frame(l, r);
                    }
                } else if fmt == ffi::AVSampleFormat::AV_SAMPLE_FMT_S16 as i32 {
                    let s =
                        std::slice::from_raw_parts((*self.frame).data[0] as *const i16, nb * ch);
                    for i in 0..nb {
                        let l = s[i * ch] as f32 / 32768.0;
                        let r = if ch >= 2 {
                            s[i * ch + 1] as f32 / 32768.0
                        } else {
                            l
                        };
                        ring.push_frame(l, r);
                    }
                } else if fmt == ffi::AVSampleFormat::AV_SAMPLE_FMT_S16P as i32 {
                    let left = std::slice::from_raw_parts((*self.frame).data[0] as *const i16, nb);
                    let right = if ch >= 2 {
                        std::slice::from_raw_parts((*self.frame).data[1] as *const i16, nb)
                    } else {
                        left
                    };
                    for i in 0..nb {
                        ring.push_frame(left[i] as f32 / 32768.0, right[i] as f32 / 32768.0);
                    }
                } else if fmt == ffi::AVSampleFormat::AV_SAMPLE_FMT_S32 as i32 {
                    let s =
                        std::slice::from_raw_parts((*self.frame).data[0] as *const i32, nb * ch);
                    for i in 0..nb {
                        let l = (s[i * ch] as f64 / 2_147_483_648.0) as f32;
                        let r = if ch >= 2 {
                            (s[i * ch + 1] as f64 / 2_147_483_648.0) as f32
                        } else {
                            l
                        };
                        ring.push_frame(l, r);
                    }
                }

                ring.trim_excess();
                ffi::av_frame_unref(self.frame);
            }
            Ok(())
        }
    }
}

fn open_default_wasapi_stream(
    ring: Arc<Mutex<StereoRing>>,
    needs_reopen: Arc<AtomicBool>,
) -> (Option<cpal::Stream>, Option<cpal::DeviceId>) {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        warn!("No default Windows audio output device; will retry automatically");
        return (None, None);
    };
    let id = device.id().ok();
    let stream = open_wasapi_on_device(&device, ring, needs_reopen);
    if stream.is_some() {
        (stream, id)
    } else {
        (None, None)
    }
}

fn build_typed_stream<T: OutputSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    ring: Arc<Mutex<StereoRing>>,
    needs_reopen: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = config.channels as usize;
    let out_rate = config.sample_rate;
    let err_fn = move |err| {
        warn!(error = %err, "WASAPI audio stream error; scheduling automatic device reopen");
        needs_reopen.store(true, Ordering::SeqCst);
    };
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            let mut guard = ring.lock();
            fill_output_buffer(out, &mut guard, channels, out_rate);
        },
        err_fn,
        None,
    )
}

fn try_open_with_format(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    sample_format: SampleFormat,
    ring: Arc<Mutex<StereoRing>>,
    needs_reopen: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error> {
    match sample_format {
        SampleFormat::F32 => build_typed_stream::<f32>(device, config, ring, needs_reopen),
        SampleFormat::F64 => build_typed_stream::<f64>(device, config, ring, needs_reopen),
        SampleFormat::I16 => build_typed_stream::<i16>(device, config, ring, needs_reopen),
        SampleFormat::U16 => build_typed_stream::<u16>(device, config, ring, needs_reopen),
        SampleFormat::I32 => build_typed_stream::<i32>(device, config, ring, needs_reopen),
        SampleFormat::U32 => build_typed_stream::<u32>(device, config, ring, needs_reopen),
        SampleFormat::I8 => build_typed_stream::<i8>(device, config, ring, needs_reopen),
        SampleFormat::U8 => build_typed_stream::<u8>(device, config, ring, needs_reopen),
        _ => build_typed_stream::<f32>(device, config, ring, needs_reopen),
    }
}

fn open_wasapi_on_device(
    device: &cpal::Device,
    ring: Arc<Mutex<StereoRing>>,
    needs_reopen: Arc<AtomicBool>,
) -> Option<cpal::Stream> {
    let dev_name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Output".to_string());

    // 1. Prefer the exact native WASAPI shared-mode mix format of the laptop/headset output.
    if let Ok(supported) = device.default_output_config() {
        let fmt = supported.sample_format();
        let cfg = supported.config();
        match try_open_with_format(device, cfg, fmt, ring.clone(), needs_reopen.clone()) {
            Ok(stream) => {
                if let Err(e) = stream.play() {
                    warn!(device = %dev_name, error = %e, "Failed to start native WASAPI playback");
                } else {
                    info!(
                        device = %dev_name,
                        sample_rate = cfg.sample_rate,
                        channels = cfg.channels,
                        format = ?fmt,
                        "WASAPI audio output active"
                    );
                    return Some(stream);
                }
            }
            Err(e) => {
                warn!(
                    device = %dev_name,
                    sample_rate = cfg.sample_rate,
                    channels = cfg.channels,
                    format = ?fmt,
                    error = %e,
                    "Native WASAPI output config failed; trying fallbacks"
                );
            }
        }
    }

    // 2. Fallback matrix for unusual drivers (48 kHz / 44.1 kHz, F32 / I16, stereo / mono).
    let fallbacks = [
        (48_000, 2, SampleFormat::F32),
        (44_100, 2, SampleFormat::F32),
        (48_000, 2, SampleFormat::I16),
        (44_100, 2, SampleFormat::I16),
        (48_000, 1, SampleFormat::F32),
    ];
    for (rate, ch, fmt) in fallbacks {
        let cfg = cpal::StreamConfig {
            channels: ch,
            sample_rate: rate,
            buffer_size: cpal::BufferSize::Default,
        };
        if let Ok(stream) =
            try_open_with_format(device, cfg, fmt, ring.clone(), needs_reopen.clone())
            && stream.play().is_ok()
        {
            info!(
                device = %dev_name,
                sample_rate = rate,
                channels = ch,
                format = ?fmt,
                "WASAPI audio output active (fallback config)"
            );
            return Some(stream);
        }
    }

    warn!(device = %dev_name, "Could not open any WASAPI audio output stream");
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_unity_48k_passthrough() {
        let mut ring = StereoRing::new(48_000);
        ring.push_frame(0.25, -0.25);
        ring.push_frame(0.5, -0.5);
        assert_eq!(ring.pop_resampled(48_000), (0.25, -0.25));
        assert_eq!(ring.pop_resampled(48_000), (0.5, -0.5));
        assert_eq!(ring.pop_resampled(48_000), (0.0, 0.0));
    }

    #[test]
    fn resample_upsample_48k_to_96k_linear_midpoints() {
        let mut ring = StereoRing::new(48_000);
        ring.push_frame(0.0, 1.0);
        ring.push_frame(1.0, 0.0);
        ring.push_frame(0.0, -1.0);
        let a = ring.pop_resampled(96_000);
        let b = ring.pop_resampled(96_000);
        let c = ring.pop_resampled(96_000);
        assert!((a.0 - 0.0).abs() < 1e-5 && (a.1 - 1.0).abs() < 1e-5);
        assert!((b.0 - 0.5).abs() < 1e-5 && (b.1 - 0.5).abs() < 1e-5);
        assert!((c.0 - 1.0).abs() < 1e-5 && (c.1 - 0.0).abs() < 1e-5);
    }

    #[test]
    fn resample_downsample_48k_to_44k1_preserves_duration_ratio() {
        let mut ring = StereoRing::new(48_000);
        // Push 100 ms of 48 kHz constant ramp (4800 frames).
        for i in 0..4800 {
            let v = i as f32 / 4800.0;
            ring.push_frame(v, -v);
        }
        // Pull 4410 frames at 44.1 kHz (= 100 ms); should drain almost all 4800 input frames cleanly.
        let mut last = (0.0f32, 0.0f32);
        for _ in 0..4405 {
            last = ring.pop_resampled(44_100);
        }
        assert!(last.0 > 0.95 && last.0 <= 1.0, "last.0 = {}", last.0);
        assert!(last.1 < -0.95 && last.1 >= -1.0, "last.1 = {}", last.1);
        assert!(
            ring.frames.len() < 16,
            "remaining frames = {}",
            ring.frames.len()
        );
    }

    #[test]
    fn channel_mapping_mono_stereo_surround_and_i16() {
        // Mono downmix
        let mut ring = StereoRing::new(48_000);
        ring.push_frame(0.8, 0.2);
        let mut mono = [0.0f32; 1];
        fill_output_buffer(&mut mono, &mut ring, 1, 48_000);
        assert!((mono[0] - 0.5).abs() < 1e-5);

        // 6-channel surround places L/R on ch 0/1 and zeros ch 2..6
        ring.push_frame(0.5, -0.5);
        let mut surround = [99.0f32; 6];
        fill_output_buffer(&mut surround, &mut ring, 6, 48_000);
        assert_eq!(surround, [0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);

        // i16 conversion with clamping
        ring.push_frame(1.5, -1.5);
        let mut pcm16 = [0i16; 2];
        fill_output_buffer(&mut pcm16, &mut ring, 2, 48_000);
        assert_eq!(pcm16, [32767, -32767]);
    }

    #[test]
    fn buffer_cap_trims_excess_latency() {
        let mut ring = StereoRing::new(48_000);
        for _ in 0..(MAX_FRAMES + 500) {
            ring.push_frame(0.1, 0.1);
        }
        ring.trim_excess();
        assert_eq!(ring.frames.len(), TARGET_FRAMES);
    }
}
