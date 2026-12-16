//! Native Win32 app-window thread, per-monitor DPI v2, AppUserModelID,
//! and Win32 -> Android input translation.

pub mod brand;
pub mod input;
pub mod window;

pub use input::{
    AKEYCODE_APP_SWITCH, AKEYCODE_BACK, AKEYCODE_HOME, AndroidMeta, compute_initial_window_size,
    map_client_to_video, vk_to_android_keycode,
};
pub use window::{WindowConfig, WindowEvent, WindowHandle, WindowManager};

#[derive(Debug, thiserror::Error)]
pub enum WinError {
    #[error("Win32 error: {0}")]
    Win32(String),
    #[error("window thread terminated unexpectedly")]
    ThreadStopped,
}
