//! Native Win32 app-window thread, per-monitor DPI v2, AppUserModelID,
//! bidirectional Windows clipboard sync, OLE drag-and-drop, and Win32 -> Android input translation.

pub mod brand;
pub mod clipboard;
pub mod drop_target;
pub mod input;
pub mod shell;
pub mod single_instance;
pub mod window;

pub use clipboard::{
    ClipboardEvent, ClipboardSyncState, has_clipboard_image, read_clipboard_image_png,
    read_clipboard_text, write_clipboard_text_tracked,
};
pub use input::{
    AKEYCODE_APP_SWITCH, AKEYCODE_BACK, AKEYCODE_HOME, AndroidMeta, compute_initial_window_size,
    map_client_to_video, vk_to_android_keycode,
};
pub use shell::{is_safe_https_url, open_folder_in_explorer, open_https_url, pick_adb_executable};
pub use single_instance::{SingleInstanceGuard, acquire_single_instance, notify_existing_instance};
pub use window::{WindowConfig, WindowEvent, WindowHandle, WindowManager};

#[derive(Debug, thiserror::Error)]
pub enum WinError {
    #[error("Win32 error: {0}")]
    Win32(String),
    #[error("window thread terminated unexpectedly")]
    ThreadStopped,
}
