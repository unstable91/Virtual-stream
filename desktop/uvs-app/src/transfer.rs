//! Milestone 3 Continuity Bridge file transfers:
//! - Drag-and-drop files from Windows Explorer -> Android Downloads/UnstableVS + MediaStore scan
//!   + ShareTrampolineActivity chooser on the active virtual display.
//! - Windows clipboard image (`Ctrl+V`) -> ShareFileProvider PNG + Android ClipboardManager + PASTE.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};
use uvs_adb::AdbClient;
use uvs_proto::{ControlMsg, KeyAction};
use uvs_win::WindowHandle;

use crate::session::{COMPANION_PACKAGE, ensure_companion_installed};

const REMOTE_DOWNLOAD_DIR: &str = "/sdcard/Download/UnstableVS";
const REMOTE_SHARED_DIR: &str = "/sdcard/Android/data/com.unstablevs.companion/files/shared";
const AKEYCODE_PASTE: u32 = 279;

/// Single-quote escape a string for POSIX `sh` (`adb shell`), safe against spaces, quotes, `$`, etc.
pub fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Sanitize a Windows file path's basename into a safe Android filename (no path separators,
/// control chars, or `|` delimiters used by `ShareTrampolineActivity`).
pub fn sanitize_android_filename(path: &Path) -> String {
    let raw = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("shared_file");

    let mut clean: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | '|' | ':' | '*' | '?' | '"' | '<' | '>' | '\0' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();

    while clean.starts_with('.') {
        clean.remove(0);
    }
    let clean = clean.trim().to_string();
    if clean.is_empty() {
        return "shared_file".to_string();
    }

    // Cap total length to 160 chars while keeping the file extension intact.
    if clean.chars().count() <= 160 {
        return clean;
    }
    let (stem, ext) = match clean.rfind('.') {
        Some(idx) if idx > 0 && clean.len() - idx <= 16 => (&clean[..idx], &clean[idx..]),
        _ => (clean.as_str(), ""),
    };
    let max_stem = 160usize.saturating_sub(ext.chars().count());
    let truncated_stem: String = stem.chars().take(max_stem).collect();
    format!("{truncated_stem}{ext}")
}

/// Disambiguate colliding sanitized filenames within a single multi-file drop batch.
pub fn unique_batch_name(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_lowercase()) {
        return base.to_string();
    }
    let (stem, ext) = match base.rfind('.') {
        Some(idx) if idx > 0 && base.len() - idx <= 16 => (&base[..idx], &base[idx..]),
        _ => (base, ""),
    };
    for n in 2..=999 {
        let candidate = format!("{stem}_{n}{ext}");
        if used.insert(candidate.to_lowercase()) {
            return candidate;
        }
    }
    format!("{stem}_dup{ext}")
}

/// Extract the virtual display ID logged by `NewDisplayCapture`:
/// `New display: 720x1600/300 (id=4)` -> `Some(4)`.
pub fn parse_virtual_display_id(server_log_line: &str) -> Option<i32> {
    let marker = "(id=";
    let start = server_log_line.find(marker)? + marker.len();
    let rest = &server_log_line[start..];
    let end = rest.find(')')?;
    rest[..end].trim().parse::<i32>().ok()
}

/// Transfer dropped Windows files to `/sdcard/Download/UnstableVS`, stage them for
/// `ShareFileProvider`, scan into MediaStore, and open Android's native Share Sheet on `display_id`.
pub async fn transfer_dropped_files(
    adb: AdbClient,
    serial: String,
    display_id: i32,
    paths: Vec<PathBuf>,
    ctrl_tx: UnboundedSender<ControlMsg>,
    win: Arc<WindowHandle>,
    restore_title: String,
) {
    let files: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
    if files.is_empty() {
        return;
    }

    let total_files = files.len();
    win.set_title(if total_files == 1 {
        let name = sanitize_android_filename(&files[0]);
        format!("Preparing {name}...")
    } else {
        format!("Preparing {total_files} files...")
    });

    let companion_ready = ensure_companion_installed(&adb, &serial).await;
    let prep_cmd = format!(
        "mkdir -p {} {}",
        shell_single_quote(REMOTE_DOWNLOAD_DIR),
        shell_single_quote(REMOTE_SHARED_DIR),
    );
    let _ = adb.shell_exec(&serial, &prep_cmd).await;

    let mut used_names = HashSet::new();
    let mut staged_names: Vec<String> = Vec::with_capacity(total_files);

    for (idx, local_path) in files.iter().enumerate() {
        let safe_name = unique_batch_name(&sanitize_android_filename(local_path), &mut used_names);
        let download_path = format!("{REMOTE_DOWNLOAD_DIR}/{safe_name}");
        let staged_path = format!("{REMOTE_SHARED_DIR}/{safe_name}");

        let mut last_ui = Instant::now() - Duration::from_secs(1);
        let win_prog = win.clone();
        let name_prog = safe_name.clone();
        let push_res = adb
            .push_file(&serial, local_path, &download_path, |sent, total| {
                if last_ui.elapsed() >= Duration::from_millis(120) || sent >= total {
                    last_ui = Instant::now();
                    let pct = sent
                        .saturating_mul(100)
                        .checked_div(total)
                        .unwrap_or(100)
                        .min(100);
                    let label = if total_files > 1 {
                        format!("Sending {}/{total_files}: {name_prog} ({pct}%)...", idx + 1)
                    } else {
                        format!("Sending {name_prog} ({pct}%)...")
                    };
                    win_prog.set_title(label);
                }
            })
            .await;

        match push_res {
            Ok(bytes) => {
                info!(
                    serial = %serial,
                    file = %safe_name,
                    bytes,
                    "Transferred dropped file to Android"
                );
                let _ = ctrl_tx.send(ControlMsg::ScanFile(download_path.clone()));
                if companion_ready {
                    let cp_cmd = format!(
                        "cp {} {}",
                        shell_single_quote(&download_path),
                        shell_single_quote(&staged_path),
                    );
                    if let Ok(o) = adb.shell_exec(&serial, &cp_cmd).await
                        && o.exit_code == 0
                    {
                        staged_names.push(safe_name);
                    }
                }
            }
            Err(e) => {
                warn!(file = %safe_name, error = %e, "Failed to transfer dropped file");
            }
        }
    }

    if staged_names.is_empty() {
        win.set_title(restore_title);
        return;
    }

    if companion_ready {
        let joined = staged_names.join("|");
        let display_flag = if display_id >= 0 {
            format!("--display {display_id} ")
        } else {
            String::new()
        };
        let am_cmd = format!(
            "am start {display_flag}-n {COMPANION_PACKAGE}/.ShareTrampolineActivity \
             --es uvs_action share --es uvs_files {} --es uvs_saved_dir 'Downloads/UnstableVS'",
            shell_single_quote(&joined),
        );
        match adb.shell_exec(&serial, &am_cmd).await {
            Ok(o) if o.exit_code == 0 => {}
            _ if !display_flag.is_empty() => {
                let fallback = format!(
                    "am start -n {COMPANION_PACKAGE}/.ShareTrampolineActivity \
                     --es uvs_action share --es uvs_files {} --es uvs_saved_dir 'Downloads/UnstableVS'",
                    shell_single_quote(&joined),
                );
                let _ = adb.shell_exec(&serial, &fallback).await;
            }
            _ => {}
        }
    }

    let done_msg = if staged_names.len() == 1 {
        format!("Sent {} ✓", staged_names[0])
    } else {
        format!("Sent {} files ✓", staged_names.len())
    };
    win.set_title(done_msg);
    tokio::time::sleep(Duration::from_secs(2)).await;
    win.set_title(restore_title);
}

/// Push a Windows clipboard PNG to `ShareFileProvider`, set Android's ClipboardManager via
/// `ShareTrampolineActivity`, and inject `KEYCODE_PASTE` into the active app on `display_id`.
pub async fn paste_clipboard_image(
    adb: AdbClient,
    serial: String,
    display_id: i32,
    png_bytes: Vec<u8>,
    ctrl_tx: UnboundedSender<ControlMsg>,
    win: Arc<WindowHandle>,
    restore_title: String,
) {
    if png_bytes.is_empty() {
        return;
    }
    if !ensure_companion_installed(&adb, &serial).await {
        warn!("Companion APK unavailable; cannot paste clipboard image");
        return;
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let file_name = format!("uvs_clip_{ts}.png");
    let staged_path = format!("{REMOTE_SHARED_DIR}/{file_name}");

    win.set_title("Pasting image...");
    let prep_cmd = format!(
        "mkdir -p {0} && rm -f {0}/uvs_clip_*.png",
        shell_single_quote(REMOTE_SHARED_DIR),
    );
    let _ = adb.shell_exec(&serial, &prep_cmd).await;

    if let Err(e) = adb.push_bytes(&serial, &staged_path, &png_bytes).await {
        warn!(error = %e, "Failed to push clipboard image to Android");
        win.set_title(restore_title);
        return;
    }

    let display_flag = if display_id >= 0 {
        format!("--display {display_id} ")
    } else {
        String::new()
    };
    let am_cmd = format!(
        "am start {display_flag}-n {COMPANION_PACKAGE}/.ShareTrampolineActivity \
         --es uvs_action paste_image --es uvs_file {}",
        shell_single_quote(&file_name),
    );
    let _ = adb.shell_exec(&serial, &am_cmd).await;

    // Wait briefly for ShareTrampolineActivity to write ClipboardManager and finish() back
    // to the target app, then trigger KEYCODE_PASTE.
    tokio::time::sleep(Duration::from_millis(240)).await;
    let _ = ctrl_tx.send(ControlMsg::InjectKeycode {
        action: KeyAction::Down,
        keycode: AKEYCODE_PASTE,
        repeat: 0,
        meta_state: 0,
    });
    let _ = ctrl_tx.send(ControlMsg::InjectKeycode {
        action: KeyAction::Up,
        keycode: AKEYCODE_PASTE,
        repeat: 0,
        meta_state: 0,
    });

    info!(
        bytes = png_bytes.len(),
        "Pasted Windows clipboard image to Android"
    );
    win.set_title("Pasted image ✓");
    tokio::time::sleep(Duration::from_millis(1600)).await;
    win.set_title(restore_title);
}

/// Extract recent user-app package names from `dumpsys activity recents` output (newest first),
/// excluding system launchers and UnstableVS companion itself.
pub fn parse_recent_packages(dumpsys_output: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in dumpsys_output.lines() {
        let Some(pos) = line.find("A=") else {
            continue;
        };
        let rest = &line[pos + 2..];
        let token = rest
            .split(|c: char| c.is_whitespace() || c == '}' || c == ')' || c == ',')
            .next()
            .unwrap_or("");
        // Format is either `10234:com.whatsapp` or `com.whatsapp`.
        let pkg = token.rsplit_once(':').map(|(_, p)| p).unwrap_or(token);
        if pkg.contains('.')
            && pkg != COMPANION_PACKAGE
            && !pkg.starts_with("com.android.launcher")
            && !pkg.starts_with("com.oppo.launcher")
            && !pkg.starts_with("com.android.systemui")
            && !out.iter().any(|p| p == pkg)
        {
            out.push(pkg.to_string());
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

/// Open the UnstableVS Home App Switcher (`recents`) or immediately jump to the previous app
/// (`switch_prev`) on the active virtual display.
pub async fn open_virtual_app_switcher(
    adb: AdbClient,
    serial: String,
    display_id: i32,
    quick_prev: bool,
) {
    let running_pkgs = match adb
        .shell_exec(&serial, "dumpsys activity recents | grep 'Recent #' -A 1")
        .await
    {
        Ok(o) => parse_recent_packages(&String::from_utf8_lossy(&o.stdout)),
        Err(_) => Vec::new(),
    };
    let mode = if quick_prev { "switch_prev" } else { "recents" };
    let display_flag = if display_id >= 0 {
        format!("--display {display_id} ")
    } else {
        String::new()
    };
    let extra_running = if running_pkgs.is_empty() {
        String::new()
    } else {
        format!(
            " --es uvs_running {}",
            shell_single_quote(&running_pkgs.join(","))
        )
    };
    let cmd = format!(
        "am start {display_flag}-n {COMPANION_PACKAGE}/.HomeActivity --es uvs_mode {mode}{extra_running}"
    );
    let _ = adb.shell_exec(&serial, &cmd).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_and_quote_filenames() {
        assert_eq!(
            sanitize_android_filename(Path::new(r"C:\Users\me\My Photo (1).jpg")),
            "My Photo (1).jpg"
        );
        assert_eq!(
            sanitize_android_filename(Path::new("...hidden|bad:name?.png")),
            "hidden_bad_name_.png"
        );
        assert_eq!(
            shell_single_quote("it's a $test.pdf"),
            "'it'\\''s a $test.pdf'"
        );
    }

    #[test]
    fn unique_batch_names_disambiguate_case_insensitively() {
        let mut used = HashSet::new();
        assert_eq!(unique_batch_name("img.jpg", &mut used), "img.jpg");
        assert_eq!(unique_batch_name("IMG.JPG", &mut used), "IMG_2.JPG");
        assert_eq!(unique_batch_name("img.jpg", &mut used), "img_3.jpg");
    }

    #[test]
    fn parses_virtual_display_id_from_server_log() {
        assert_eq!(
            parse_virtual_display_id("[server] INFO: New display: 720x1600/300 (id=7)"),
            Some(7)
        );
        assert_eq!(parse_virtual_display_id("Device: RMX5003"), None);
    }

    #[test]
    fn parses_recent_packages_from_dumpsys() {
        let sample = "\
  * Recent #0: Task{abc #101 type=standard A=10241:com.google.android.youtube}
  * Recent #1: Task{def #100 type=standard A=10301:com.unstablevs.companion}
  * Recent #2: Task{ghi #99 type=standard A=10210:com.whatsapp}
  * Recent #3: Task{jkl #98 type=standard A=10100:com.android.launcher}
  * Recent #4: Task{mno #97 type=standard A=com.android.chrome}";
        assert_eq!(
            parse_recent_packages(sample),
            vec![
                "com.google.android.youtube".to_string(),
                "com.whatsapp".to_string(),
                "com.android.chrome".to_string(),
            ]
        );
    }
}
