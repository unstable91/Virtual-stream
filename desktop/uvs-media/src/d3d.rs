//! Shared Direct3D 11 device with `VIDEO_SUPPORT` and multithread protection
//! so FFmpeg D3D11VA and our swapchain renderer operate on the same GPU device.
//!
//! Includes automatic fallback to non-video hardware D3D11 and WARP software rendering so
//! the app always starts cleanly on virtual machines, RDP sessions, and Microsoft Store
//! certification hosts without physical GPU acceleration.

use tracing::{info, warn};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice1, IDXGIFactory2,
};
use windows::core::Interface;

use crate::MediaError;

#[derive(Clone)]
pub struct D3DContext {
    pub factory: IDXGIFactory2,
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub adapter_name: String,
    /// `true` when the device supports `D3D11_CREATE_DEVICE_VIDEO_SUPPORT` (D3D11VA HW decode).
    pub supports_video: bool,
}

// D3D11Device & Multithread-protected immediate context are safe to share across threads.
unsafe impl Send for D3DContext {}
unsafe impl Sync for D3DContext {}

impl D3DContext {
    /// Create a D3D11 device on the primary DXGI adapter (typically the low-power iGPU),
    /// falling back gracefully to standard hardware D3D11 or WARP on VM/headless environments.
    pub fn new() -> Result<Self, MediaError> {
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory1()?;
            let feature_levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];
            let mut feature_level = D3D_FEATURE_LEVEL::default();
            let mut device = None;
            let mut context = None;
            let mut adapter_name = String::from("Microsoft Basic Render Driver (WARP)");
            let mut supports_video = false;

            if let Ok(adapter) = factory.EnumAdapters1(0) {
                let adapter: IDXGIAdapter1 = adapter;
                if let Ok(desc) = adapter.GetDesc1() {
                    let name_len = desc
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.Description.len());
                    adapter_name = String::from_utf16_lossy(&desc.Description[..name_len]);
                }

                // Tier 1: Hardware GPU + D3D11VA hardware video decode support.
                if D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    Some(&mut feature_level),
                    Some(&mut context),
                )
                .is_ok()
                {
                    supports_video = true;
                } else {
                    // Tier 2: Adapter without VIDEO_SUPPORT (e.g., virtual GPU / RDP).
                    warn!(
                        adapter = %adapter_name,
                        "D3D11 VIDEO_SUPPORT unavailable; retrying standard adapter device"
                    );
                    device = None;
                    context = None;
                    let _ = D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        Default::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&feature_levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        Some(&mut feature_level),
                        Some(&mut context),
                    );
                }
            }

            // Tier 3: Software WARP fallback (guaranteed on headless/Store certification VMs).
            if device.is_none() || context.is_none() {
                warn!("Hardware D3D11 adapter unavailable; falling back to WARP software renderer");
                adapter_name = String::from("Microsoft Basic Render Driver (WARP)");
                supports_video = false;
                device = None;
                context = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    Some(&mut feature_level),
                    Some(&mut context),
                )?;
            }

            let device = device.ok_or_else(|| MediaError::D3D("null ID3D11Device".into()))?;
            let context =
                context.ok_or_else(|| MediaError::D3D("null ID3D11DeviceContext".into()))?;

            // Mandatory when FFmpeg D3D11VA and the renderer share the same ID3D11Device.
            let mt: ID3D11Multithread = device.cast()?;
            let _ = mt.SetMultithreadProtected(true);

            // Cap DXGI frame queue depth to 1 so DWM flip-discard doesn't add 33-50 ms of extra lag.
            if let Ok(dxgi_dev) = device.cast::<IDXGIDevice1>() {
                let _ = dxgi_dev.SetMaximumFrameLatency(1);
            }

            info!(
                adapter = %adapter_name,
                ?feature_level,
                supports_video,
                "Initialized shared D3D11 context"
            );
            Ok(Self {
                factory,
                device,
                context,
                adapter_name,
                supports_video,
            })
        }
    }
}
