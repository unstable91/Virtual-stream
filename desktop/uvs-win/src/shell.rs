//! Native Win32 Shell helpers for opening HTTPS documentation/privacy links,
//! Explorer folders (e.g. LGPL FFmpeg override directory), and selecting `adb.exe`.

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_FILEMUSTEXIST, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog,
    SIGDN_FILESYSPATH, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

/// Validate that a URL uses strict `https://` before launching the default browser.
pub fn is_safe_https_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.starts_with("https://") && !trimmed.chars().any(char::is_control)
}

/// Open an `https://` URL in the user's default browser via `ShellExecuteW`.
pub fn open_https_url(url: &str) -> bool {
    if !is_safe_https_url(url) {
        return false;
    }
    let wide = HSTRING::from(url.trim());
    let ret = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &wide,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (ret.0 as isize) > 32
}

/// Ensure `dir` exists and open it in Windows Explorer.
pub fn open_folder_in_explorer(dir: &Path) -> bool {
    let _ = std::fs::create_dir_all(dir);
    let wide = HSTRING::from(dir.as_os_str());
    let ret = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &wide,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (ret.0 as isize) > 32
}

/// Open a native Windows 11 File Open dialog filtered to `adb.exe`.
/// Runs on a dedicated STA thread so it never conflicts with the caller's COM apartment.
pub fn pick_adb_executable() -> Option<PathBuf> {
    std::thread::Builder::new()
        .name("uvs-file-picker".into())
        .spawn(pick_adb_executable_sta)
        .ok()?
        .join()
        .ok()?
}

fn pick_adb_executable_sta() -> Option<PathBuf> {
    unsafe {
        let co_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let result = (|| -> Option<PathBuf> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let _ = dialog.SetTitle(w!("Locate Android Platform-Tools (adb.exe)"));
            let opts = dialog.GetOptions().ok()?;
            let _ =
                dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR);
            let filters = [
                COMDLG_FILTERSPEC {
                    pszName: w!("Android Debug Bridge (adb.exe)"),
                    pszSpec: w!("adb.exe"),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("Executable files (*.exe)"),
                    pszSpec: w!("*.exe"),
                },
            ];
            let _ = dialog.SetFileTypes(&filters);
            dialog.Show(None).ok()?;
            let item = dialog.GetResult().ok()?;
            let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = raw.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(raw.0.cast()));
            path
        })();
        if co_ok {
            CoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_url_guard_rejects_unsafe_schemes() {
        assert!(is_safe_https_url(
            "https://developer.android.com/studio/terms"
        ));
        assert!(!is_safe_https_url("http://example.com"));
        assert!(!is_safe_https_url("file:///C:/Windows/System32/cmd.exe"));
        assert!(!is_safe_https_url("javascript:alert(1)"));
        assert!(!is_safe_https_url("https://example.com\nmalicious"));
    }
}
