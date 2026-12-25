//! Zero-copy D3D11 NV12 → BGRA shader renderer with flip-discard swapchain
//! and optional headless offscreen render target (for automated verification).

use std::ffi::c_void;
use std::time::Instant;

use tracing::debug;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_RENDER_TARGET_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIEWPORT, ID3D11Buffer, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_FEATURE_PRESENT_ALLOW_TEARING, DXGI_PRESENT, DXGI_PRESENT_ALLOW_TEARING,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory5, IDXGISwapChain1,
};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
    WaitForSingleObject,
};
use windows::core::{Interface, s};

use crate::MediaError;
use crate::d3d::D3DContext;
use crate::decoder::DecodedFrame;

const SHADER_SRC: &str = r#"
cbuffer Params : register(b0) {
    float2 uv_max;     // visible video size / allocated texture size
    float2 pad0;
};

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut vs_main(uint vid : SV_VertexID) {
    VSOut o;
    float2 p = float2((vid << 1) & 2, vid & 2);
    o.pos = float4(p * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.uv  = p * uv_max;
    return o;
}

Texture2D<float>  tex_y  : register(t0);
Texture2D<float2> tex_uv : register(t1);
SamplerState      samp   : register(s0);

// BT.709 limited-range NV12 -> linear/sRGB BGRA output
float4 ps_main(VSOut inp) : SV_TARGET {
    float y = tex_y.Sample(samp, inp.uv);
    float2 uv = tex_uv.Sample(samp, inp.uv);
    float c = 1.16438356 * (y - 16.0 / 255.0);
    float d = uv.x - 0.5;
    float e = uv.y - 0.5;
    float r = saturate(c + 1.79274107 * e);
    float g = saturate(c - 0.21324861 * d - 0.53290933 * e);
    float b = saturate(c + 2.11240179 * d);
    return float4(r, g, b, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct ShaderParams {
    uv_max: [f32; 2],
    _pad: [f32; 2],
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RenderStats {
    pub frames_rendered: u64,
    pub last_render_us: u64,
    pub video_width: u32,
    pub video_height: u32,
}

enum RenderTarget {
    SwapChain {
        swapchain: IDXGISwapChain1,
        allow_tearing: bool,
        rtv: Option<ID3D11RenderTargetView>,
    },
    Offscreen {
        texture: ID3D11Texture2D,
        rtv: ID3D11RenderTargetView,
    },
}

struct Nv12Surface {
    tex: ID3D11Texture2D,
    srv_y: ID3D11ShaderResourceView,
    srv_uv: ID3D11ShaderResourceView,
    tex_w: u32,
    tex_h: u32,
    last_vid_w: u32,
    last_vid_h: u32,
    has_frame: bool,
}

pub struct VideoRenderer {
    d3d: D3DContext,
    target: RenderTarget,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    cbuf: ID3D11Buffer,
    last_uv_max: [f32; 2],
    nv12: Option<Nv12Surface>,
    win_w: u32,
    win_h: u32,
    stats: RenderStats,
}

unsafe impl Send for VideoRenderer {}

impl VideoRenderer {
    /// Create a flip-discard swapchain renderer bound to a native Win32 `HWND`.
    pub fn for_hwnd(
        d3d: D3DContext,
        hwnd: isize,
        width: u32,
        height: u32,
    ) -> Result<Self, MediaError> {
        let win_w = width.max(1);
        let win_h = height.max(1);
        unsafe {
            let allow_tearing = d3d
                .factory
                .cast::<IDXGIFactory5>()
                .ok()
                .map(|f5| {
                    let mut supported: i32 = 0;
                    let ok = f5.CheckFeatureSupport(
                        DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                        &mut supported as *mut _ as *mut c_void,
                        std::mem::size_of::<i32>() as u32,
                    );
                    ok.is_ok() && supported != 0
                })
                .unwrap_or(false);

            let sc_flags = if allow_tearing {
                DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32
            } else {
                0
            };

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: win_w,
                Height: win_h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: sc_flags,
                ..Default::default()
            };

            let swapchain = d3d.factory.CreateSwapChainForHwnd(
                &d3d.device,
                HWND(hwnd as *mut c_void),
                &desc,
                None,
                None,
            )?;

            let rtv = create_swapchain_rtv(&d3d, &swapchain)?;

            Self::finish_init(
                d3d,
                RenderTarget::SwapChain {
                    swapchain,
                    allow_tearing,
                    rtv: Some(rtv),
                },
                win_w,
                win_h,
            )
        }
    }

    /// Create a headless offscreen BGRA render target (used for automated GPU tests & bench).
    pub fn new_offscreen(d3d: D3DContext, width: u32, height: u32) -> Result<Self, MediaError> {
        let win_w = width.max(1);
        let win_h = height.max(1);
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: win_w,
                Height: win_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut texture = None;
            d3d.device
                .CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.ok_or_else(|| MediaError::D3D("null offscreen tex".into()))?;
            let mut rtv = None;
            d3d.device
                .CreateRenderTargetView(&texture, None, Some(&mut rtv))?;
            let rtv = rtv.ok_or_else(|| MediaError::D3D("null offscreen rtv".into()))?;
            Self::finish_init(d3d, RenderTarget::Offscreen { texture, rtv }, win_w, win_h)
        }
    }

    fn finish_init(
        d3d: D3DContext,
        target: RenderTarget,
        win_w: u32,
        win_h: u32,
    ) -> Result<Self, MediaError> {
        unsafe {
            let vs_blob = compile_shader(SHADER_SRC, "vs_main", "vs_5_0")?;
            let ps_blob = compile_shader(SHADER_SRC, "ps_main", "ps_5_0")?;

            let mut vs = None;
            d3d.device.CreateVertexShader(
                std::slice::from_raw_parts(
                    vs_blob.GetBufferPointer() as *const u8,
                    vs_blob.GetBufferSize(),
                ),
                None,
                Some(&mut vs),
            )?;
            let vs = vs.ok_or_else(|| MediaError::D3D("null VS".into()))?;

            let mut ps = None;
            d3d.device.CreatePixelShader(
                std::slice::from_raw_parts(
                    ps_blob.GetBufferPointer() as *const u8,
                    ps_blob.GetBufferSize(),
                ),
                None,
                Some(&mut ps),
            )?;
            let ps = ps.ok_or_else(|| MediaError::D3D("null PS".into()))?;

            let samp_desc = windows::Win32::Graphics::Direct3D11::D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            d3d.device
                .CreateSamplerState(&samp_desc, Some(&mut sampler))?;
            let sampler = sampler.ok_or_else(|| MediaError::D3D("null sampler".into()))?;

            let init_params = ShaderParams {
                uv_max: [1.0, 1.0],
                _pad: [0.0, 0.0],
            };
            let cbuf_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<ShaderParams>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let init_data = D3D11_SUBRESOURCE_DATA {
                pSysMem: &init_params as *const _ as *const c_void,
                ..Default::default()
            };
            let mut cbuf = None;
            d3d.device
                .CreateBuffer(&cbuf_desc, Some(&init_data), Some(&mut cbuf))?;
            let cbuf = cbuf.ok_or_else(|| MediaError::D3D("null cbuf".into()))?;

            Ok(Self {
                d3d,
                target,
                vs,
                ps,
                sampler,
                cbuf,
                last_uv_max: [1.0, 1.0],
                nv12: None,
                win_w,
                win_h,
                stats: RenderStats::default(),
            })
        }
    }

    /// Resize the swapchain buffers when the Win32 window changes size, and immediately
    /// re-present the last decoded frame from VRAM so maximize/restore never stretches or flickers.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), MediaError> {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.win_w && h == self.win_h {
            return Ok(());
        }
        self.win_w = w;
        self.win_h = h;
        if let RenderTarget::SwapChain {
            swapchain,
            allow_tearing,
            rtv,
            ..
        } = &mut self.target
        {
            unsafe {
                self.d3d.context.OMSetRenderTargets(None, None);
                *rtv = None;
                let flags = if *allow_tearing {
                    DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING
                } else {
                    windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0)
                };
                swapchain.ResizeBuffers(0, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, flags)?;
                *rtv = Some(create_swapchain_rtv(&self.d3d, swapchain)?);
            }
        }
        self.redraw_last()?;
        Ok(())
    }

    /// Re-render the most recent NV12 texture already residing in VRAM (zero decode cost).
    pub fn redraw_last(&mut self) -> Result<(), MediaError> {
        let Some(nv12) = &self.nv12 else {
            return Ok(());
        };
        if !nv12.has_frame {
            return Ok(());
        }
        let (vid_w, vid_h, tex_w, tex_h) =
            (nv12.last_vid_w, nv12.last_vid_h, nv12.tex_w, nv12.tex_h);
        self.draw_current_nv12(vid_w, vid_h, tex_w, tex_h)
    }

    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    /// Compute the aspect-preserving letterboxed viewport inside `(win_w, win_h)`.
    pub fn compute_viewport(
        win_w: u32,
        win_h: u32,
        vid_w: u32,
        vid_h: u32,
    ) -> (f32, f32, f32, f32) {
        let ww = win_w.max(1) as f32;
        let wh = win_h.max(1) as f32;
        let vw = vid_w.max(1) as f32;
        let vh = vid_h.max(1) as f32;
        let scale = (ww / vw).min(wh / vh);
        let dw = (vw * scale).round().max(1.0);
        let dh = (vh * scale).round().max(1.0);
        let x = ((ww - dw) * 0.5).floor();
        let y = ((wh - dh) * 0.5).floor();
        (x, y, dw, dh)
    }

    /// Render a decoded frame to the swapchain (or offscreen target) and present.
    pub fn render(&mut self, frame: &DecodedFrame) -> Result<(), MediaError> {
        let t0 = Instant::now();
        let (vid_w, vid_h, tex_w, tex_h) = match frame {
            DecodedFrame::D3D11 {
                texture,
                array_slice,
                width,
                height,
                ..
            } => {
                let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { texture.GetDesc(&mut src_desc) };
                self.ensure_nv12_surface(src_desc.Width, src_desc.Height)?;
                let nv12 = self.nv12.as_ref().unwrap();
                let copy_box = D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: src_desc.Width,
                    bottom: src_desc.Height,
                    back: 1,
                };
                // Pure GPU-side VRAM copy from D3D11VA decoder array slice into SRV-bindable NV12 texture.
                unsafe {
                    self.d3d.context.CopySubresourceRegion(
                        &nv12.tex,
                        0,
                        0,
                        0,
                        0,
                        texture,
                        *array_slice,
                        Some(&copy_box),
                    );
                }
                (*width, *height, nv12.tex_w, nv12.tex_h)
            }
            DecodedFrame::SoftwareNv12 {
                nv12: bytes,
                width,
                height,
            } => {
                // NV12 requires even dimensions.
                let tw = (width + 1) & !1;
                let th = (height + 1) & !1;
                self.ensure_nv12_surface(tw, th)?;
                let nv12 = self.nv12.as_ref().unwrap();
                unsafe {
                    self.d3d.context.UpdateSubresource(
                        &nv12.tex,
                        0,
                        None,
                        bytes.as_ptr() as *const c_void,
                        *width,
                        0,
                    );
                }
                (*width, *height, nv12.tex_w, nv12.tex_h)
            }
        };

        if let Some(nv12) = self.nv12.as_mut() {
            nv12.last_vid_w = vid_w;
            nv12.last_vid_h = vid_h;
            nv12.has_frame = true;
        }
        self.draw_current_nv12(vid_w, vid_h, tex_w, tex_h)?;

        self.stats.frames_rendered += 1;
        self.stats.last_render_us = t0.elapsed().as_micros() as u64;
        self.stats.video_width = vid_w;
        self.stats.video_height = vid_h;
        Ok(())
    }

    fn draw_current_nv12(
        &mut self,
        vid_w: u32,
        vid_h: u32,
        tex_w: u32,
        tex_h: u32,
    ) -> Result<(), MediaError> {
        let nv12 = self.nv12.as_ref().unwrap();
        let uv_max = [vid_w as f32 / tex_w as f32, vid_h as f32 / tex_h as f32];
        let uv_changed = (uv_max[0] - self.last_uv_max[0]).abs() > 1e-6
            || (uv_max[1] - self.last_uv_max[1]).abs() > 1e-6;
        if uv_changed {
            self.last_uv_max = uv_max;
        }
        let params = ShaderParams {
            uv_max,
            _pad: [0.0, 0.0],
        };

        unsafe {
            let rtv_ref = match &self.target {
                RenderTarget::SwapChain { rtv, .. } => rtv.as_ref().unwrap(),
                RenderTarget::Offscreen { rtv, .. } => rtv,
            };

            let (vx, vy, vw, vh) = Self::compute_viewport(self.win_w, self.win_h, vid_w, vid_h);
            // Skip full-screen VRAM clear when the aspect-locked video fills 100% of the canvas.
            let fills_canvas = vx <= 0.5
                && vy <= 0.5
                && vw >= (self.win_w as f32 - 0.5)
                && vh >= (self.win_h as f32 - 0.5);
            if !fills_canvas {
                let clear = [0.05f32, 0.05, 0.06, 1.0];
                self.d3d.context.ClearRenderTargetView(rtv_ref, &clear);
            }

            let vp = D3D11_VIEWPORT {
                TopLeftX: vx,
                TopLeftY: vy,
                Width: vw,
                Height: vh,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };

            if uv_changed {
                self.d3d.context.UpdateSubresource(
                    &self.cbuf,
                    0,
                    None,
                    &params as *const _ as *const c_void,
                    0,
                    0,
                );
            }

            self.d3d
                .context
                .OMSetRenderTargets(Some(&[Some(rtv_ref.clone())]), None);
            self.d3d.context.RSSetViewports(Some(&[vp]));
            self.d3d
                .context
                .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.d3d.context.VSSetShader(&self.vs, None);
            self.d3d
                .context
                .VSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            self.d3d.context.PSSetShader(&self.ps, None);
            self.d3d.context.PSSetShaderResources(
                0,
                Some(&[Some(nv12.srv_y.clone()), Some(nv12.srv_uv.clone())]),
            );
            self.d3d
                .context
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

            self.d3d.context.Draw(3, 0);

            self.d3d
                .context
                .PSSetShaderResources(0, Some(&[None, None]));

            if let RenderTarget::SwapChain {
                swapchain,
                allow_tearing,
                ..
            } = &self.target
            {
                let flags = if *allow_tearing {
                    DXGI_PRESENT_ALLOW_TEARING
                } else {
                    DXGI_PRESENT(0)
                };
                swapchain.Present(0, flags).ok()?;
            }
        }
        Ok(())
    }

    /// Read back the offscreen BGRA target for automated pixel verification.
    pub fn readback_offscreen_luma_avg(&self) -> Result<f64, MediaError> {
        let RenderTarget::Offscreen { texture, .. } = &self.target else {
            return Err(MediaError::D3D(
                "readback only valid on offscreen renderer".into(),
            ));
        };
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.win_w,
                Height: self.win_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut staging = None;
            self.d3d
                .device
                .CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.ok_or_else(|| MediaError::D3D("null staging tex".into()))?;
            self.d3d.context.CopyResource(&staging, texture);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.d3d
                .context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let mut sum = 0u64;
            let count = (self.win_w as u64) * (self.win_h as u64);
            let base = mapped.pData as *const u8;
            for y in 0..self.win_h as usize {
                let row = base.add(y * mapped.RowPitch as usize);
                for x in 0..self.win_w as usize {
                    let b = *row.add(x * 4) as u64;
                    let g = *row.add(x * 4 + 1) as u64;
                    let r = *row.add(x * 4 + 2) as u64;
                    sum += (r + g + b) / 3;
                }
            }
            self.d3d.context.Unmap(&staging, 0);
            Ok(sum as f64 / count.max(1) as f64)
        }
    }

    fn ensure_nv12_surface(&mut self, w: u32, h: u32) -> Result<(), MediaError> {
        if let Some(cur) = &self.nv12
            && cur.tex_w == w
            && cur.tex_h == h
        {
            return Ok(());
        }
        debug!(w, h, "Allocating NV12 SRV render texture");
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let mut tex = None;
            self.d3d
                .device
                .CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex = tex.ok_or_else(|| MediaError::D3D("null NV12 tex".into()))?;

            let mut srv_y_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8_UNORM,
                ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_y_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv_y = None;
            self.d3d
                .device
                .CreateShaderResourceView(&tex, Some(&srv_y_desc), Some(&mut srv_y))?;
            let srv_y = srv_y.ok_or_else(|| MediaError::D3D("null Y SRV".into()))?;

            let mut srv_uv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8_UNORM,
                ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            srv_uv_desc.Anonymous.Texture2D.MipLevels = 1;
            let mut srv_uv = None;
            self.d3d.device.CreateShaderResourceView(
                &tex,
                Some(&srv_uv_desc),
                Some(&mut srv_uv),
            )?;
            let srv_uv = srv_uv.ok_or_else(|| MediaError::D3D("null UV SRV".into()))?;

            self.nv12 = Some(Nv12Surface {
                tex,
                srv_y,
                srv_uv,
                tex_w: w,
                tex_h: h,
                last_vid_w: w,
                last_vid_h: h,
                has_frame: false,
            });
            Ok(())
        }
    }
}

unsafe fn create_swapchain_rtv(
    d3d: &D3DContext,
    swapchain: &IDXGISwapChain1,
) -> Result<ID3D11RenderTargetView, MediaError> {
    let backbuffer: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0)? };
    let rtv_desc = D3D11_RENDER_TARGET_VIEW_DESC {
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        ViewDimension: windows::Win32::Graphics::Direct3D11::D3D11_RTV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    let mut rtv = None;
    unsafe {
        d3d.device
            .CreateRenderTargetView(&backbuffer, Some(&rtv_desc), Some(&mut rtv))?;
    }
    rtv.ok_or_else(|| MediaError::D3D("null backbuffer RTV".into()))
}

unsafe fn compile_shader(src: &str, entry: &str, target: &str) -> Result<ID3DBlob, MediaError> {
    let entry_c = std::ffi::CString::new(entry).unwrap();
    let target_c = std::ffi::CString::new(target).unwrap();
    let mut code = None;
    let mut err = None;
    let hr = unsafe {
        D3DCompile(
            src.as_ptr() as *const c_void,
            src.len(),
            s!("uvs_nv12.hlsl"),
            None,
            None,
            windows::core::PCSTR(entry_c.as_ptr() as *const u8),
            windows::core::PCSTR(target_c.as_ptr() as *const u8),
            0,
            0,
            &mut code,
            Some(&mut err),
        )
    };
    if let Err(e) = hr {
        let msg = err
            .map(|b| unsafe {
                let s = std::slice::from_raw_parts(
                    b.GetBufferPointer() as *const u8,
                    b.GetBufferSize(),
                );
                String::from_utf8_lossy(s).into_owned()
            })
            .unwrap_or_else(|| e.to_string());
        return Err(MediaError::D3D(format!(
            "HLSL compile {entry} failed: {msg}"
        )));
    }
    code.ok_or_else(|| MediaError::D3D("D3DCompile returned null blob".into()))
}

/// Sub-millisecond Windows 10/11 waitable timer for smooth 60 FPS burst pacing with 0% CPU spin.
pub struct HighResPacer {
    handle: Option<HANDLE>,
}

impl HighResPacer {
    pub fn new() -> Self {
        const TIMER_ALL_ACCESS: u32 = 0x001F_0003;
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                windows::core::PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
            .ok()
        };
        Self { handle }
    }

    pub fn sleep(&self, dur: std::time::Duration) {
        if dur.is_zero() {
            return;
        }
        if let Some(h) = self.handle {
            // Negative relative time in 100-nanosecond intervals.
            let ticks_100ns = -((dur.as_nanos() / 100).max(1) as i64);
            unsafe {
                if SetWaitableTimer(h, &ticks_100ns, 0, None, None, false).is_ok() {
                    let _ = WaitForSingleObject(h, INFINITE);
                    return;
                }
            }
        }
        std::thread::sleep(dur);
    }
}

impl Default for HighResPacer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for HighResPacer {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}
