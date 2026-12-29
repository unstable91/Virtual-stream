//! Strict per-user single-instance enforcement using a Win32 named mutex and
//! existing-instance foreground activation.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, FindWindowExW, FindWindowW, HWND_MESSAGE,
    IsIconic, PostMessageW, RegisterWindowMessageW, SW_RESTORE, SW_SHOW, SetForegroundWindow,
    ShowWindow,
};
use windows::core::{PCWSTR, w};

/// Per-user named mutex ensuring strictly one interactive `unstablevs.exe` runs at a time.
const SINGLE_INSTANCE_MUTEX: PCWSTR = w!("Local\\UnstableVS.SingleInstance.Mutex.v1");

/// Window class & title of the hidden message-only host window inside `WindowManager`.
pub(crate) const INSTANCE_HOST_CLASS: PCWSTR = w!("UnstableVSClipboardListener");
pub(crate) const INSTANCE_HOST_TITLE: PCWSTR = w!("UnstableVS.InstanceHost");

/// Registered Win32 message posted by a second launch to wake & focus the running instance.
pub fn activate_instance_msg() -> u32 {
    unsafe { RegisterWindowMessageW(w!("UnstableVS.ActivateInstance.v1")) }
}

/// RAII guard holding the process-wide single-instance Win32 mutex.
/// Releasing (dropping) the guard frees the lock so a subsequent instance may start.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

// SAFETY: The mutex is created with `bInitialOwner = false`, so it has no thread affinity and
// `CloseHandle` may safely run on any thread.
unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Attempt to acquire the global UnstableVS single-instance lock.
///
/// - Returns `Some(SingleInstanceGuard)` if this is the sole running instance.
/// - Returns `None` if another instance is already running (after signaling it to restore and
///   come to the foreground).
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    acquire_named_mutex(SINGLE_INSTANCE_MUTEX, true)
}

fn acquire_named_mutex(name: PCWSTR, notify_existing: bool) -> Option<SingleInstanceGuard> {
    unsafe {
        match CreateMutexW(None, false, name) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    if notify_existing {
                        notify_existing_instance();
                    }
                    return None;
                }
                Some(SingleInstanceGuard { handle })
            }
            Err(_) => {
                if GetLastError() == ERROR_ACCESS_DENIED && notify_existing {
                    notify_existing_instance();
                }
                None
            }
        }
    }
}

/// Signal the already-running UnstableVS instance to restore and focus its window.
pub fn notify_existing_instance() {
    unsafe {
        // Grant the running process permission to take foreground focus from this launch.
        let _ = AllowSetForegroundWindow(ASFW_ANY);

        let msg = activate_instance_msg();
        if msg != 0
            && let Ok(host_hwnd) = FindWindowExW(
                Some(HWND_MESSAGE),
                None,
                INSTANCE_HOST_CLASS,
                INSTANCE_HOST_TITLE,
            )
            && !host_hwnd.0.is_null()
        {
            let _ = PostMessageW(Some(host_hwnd), msg, WPARAM(0), LPARAM(0));
        }

        // Belt-and-suspenders: directly restore & focus any visible UnstableVS streaming window.
        if let Ok(app_hwnd) = FindWindowW(w!("UnstableVSAppWindow"), PCWSTR::null())
            && !app_hwnd.0.is_null()
        {
            if IsIconic(app_hwnd).as_bool() {
                let _ = ShowWindow(app_hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(app_hwnd, SW_SHOW);
            }
            let _ = BringWindowToTop(app_hwnd);
            let _ = SetForegroundWindow(app_hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::HSTRING;

    #[test]
    fn single_instance_mutex_blocks_second_acquire_and_releases_on_drop() {
        let unique = format!(
            "Local\\UnstableVS.UnitTest.Mutex.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let wide = HSTRING::from(unique);
        let name = PCWSTR(wide.as_ptr());

        let first = acquire_named_mutex(name, false);
        assert!(first.is_some(), "first acquisition must succeed");

        let second = acquire_named_mutex(name, false);
        assert!(
            second.is_none(),
            "second acquisition while first is alive must fail"
        );

        drop(first);

        let third = acquire_named_mutex(name, false);
        assert!(
            third.is_some(),
            "acquisition after dropping first guard must succeed"
        );
    }

    #[test]
    fn activate_message_id_is_registered() {
        assert_ne!(activate_instance_msg(), 0);
    }
}
