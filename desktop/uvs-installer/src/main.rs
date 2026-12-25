//! `UnstableVS-Setup.exe` — Native Windows 11 single-file GUI Installer & Uninstaller.
//!
//! Reads the gzipped SFX payload appended to itself (`[gz_bytes][u64_le gz_len][b"UVSSFX01"]`),
//! installs `unstablevs.exe`, required FFmpeg DLLs, bundled `adb.exe`, and a high-res brand `.ico`
//! into `%LOCALAPPDATA%\UnstableVS`, creates Desktop & Start Menu shortcuts, registers cleanly in
//! Windows Installed Apps (`HKCU\...\Uninstall\UnstableVS`), and launches UnstableVS immediately.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::unbounded;
use flate2::read::GzDecoder;
use slint::{ComponentHandle, SharedString, Timer, TimerMode};
use uvs_ui::rgba_to_slint_image;
use uvs_win::brand::render_logo_rgba;

slint::include_modules!();

const SFX_MAGIC: &[u8; 8] = b"UVSSFX01";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

enum WorkerMsg {
    Progress(f32, String),
    Installed { auto_launch: bool },
    Uninstalled,
    Error(String),
}

fn install_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("UnstableVS")
}

fn desktop_shortcut_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Desktop").join("UnstableVS.lnk"))
}

fn start_menu_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|p| {
        PathBuf::from(p)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("UnstableVS")
    })
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let uninstall_flag = args.iter().any(|a| a == "--uninstall" || a == "/uninstall");

    let win = InstallerWindow::new()?;
    let logo_64 = render_logo_rgba(64);
    win.set_brand_logo(rgba_to_slint_image(&logo_64, 64, 64));
    win.set_has_brand_logo(true);
    win.set_version_text(SharedString::from(format!(
        "v{APP_VERSION} · Windows 11 (x64)"
    )));

    let target_dir = install_dir();
    let already_installed = target_dir.join("unstablevs.exe").exists();
    win.set_install_path(SharedString::from(target_dir.display().to_string()));
    win.set_already_installed(already_installed);

    if uninstall_flag {
        win.set_status_text(SharedString::from(
            "Click Uninstall to remove UnstableVS from your PC.",
        ));
    } else if already_installed {
        win.set_status_text(SharedString::from(
            "UnstableVS is already installed. Click Update / Reinstall to refresh files.",
        ));
    }

    let (tx, rx) = unbounded::<WorkerMsg>();

    {
        let tx = tx.clone();
        let win_weak = win.as_weak();
        win.on_start_install(move || {
            let Some(w) = win_weak.upgrade() else {
                return;
            };
            let desktop = w.get_create_desktop_shortcut();
            let start_menu = w.get_create_start_menu();
            let auto_launch = w.get_launch_after();
            w.set_stage(1);
            w.set_progress(0.05);
            w.set_status_text(SharedString::from("Preparing installation..."));

            let tx = tx.clone();
            std::thread::spawn(move || match run_install(desktop, start_menu, &tx) {
                Ok(()) => {
                    let _ = tx.send(WorkerMsg::Installed { auto_launch });
                }
                Err(e) => {
                    let _ = tx.send(WorkerMsg::Error(format!("Install failed: {e:#}")));
                }
            });
        });
    }

    {
        let tx = tx.clone();
        let win_weak = win.as_weak();
        win.on_start_uninstall(move || {
            let Some(w) = win_weak.upgrade() else {
                return;
            };
            w.set_stage(1);
            w.set_progress(0.15);
            w.set_status_text(SharedString::from("Removing UnstableVS..."));

            let tx = tx.clone();
            std::thread::spawn(move || match run_uninstall(&tx) {
                Ok(()) => {
                    let _ = tx.send(WorkerMsg::Uninstalled);
                }
                Err(e) => {
                    let _ = tx.send(WorkerMsg::Error(format!("Uninstall failed: {e:#}")));
                }
            });
        });
    }

    {
        let win_weak = win.as_weak();
        win.on_launch_app(move || {
            launch_installed_app();
            if let Some(w) = win_weak.upgrade() {
                let _ = w.hide();
            }
            let _ = slint::quit_event_loop();
        });
    }

    {
        let win_weak = win.as_weak();
        win.on_close_setup(move || {
            if let Some(w) = win_weak.upgrade() {
                let _ = w.hide();
            }
            let _ = slint::quit_event_loop();
        });
    }

    let timer = Timer::default();
    {
        let win_weak = win.as_weak();
        timer.start(TimerMode::Repeated, Duration::from_millis(40), move || {
            while let Ok(msg) = rx.try_recv() {
                let Some(w) = win_weak.upgrade() else {
                    continue;
                };
                match msg {
                    WorkerMsg::Progress(p, text) => {
                        w.set_progress(p);
                        w.set_status_text(SharedString::from(text));
                    }
                    WorkerMsg::Installed { auto_launch } => {
                        w.set_stage(2);
                        w.set_progress(1.0);
                        w.set_already_installed(true);
                        w.set_status_text(SharedString::from(
                            "UnstableVS installed successfully! Ready to launch.",
                        ));
                        if auto_launch {
                            launch_installed_app();
                            let _ = w.hide();
                            let _ = slint::quit_event_loop();
                            return;
                        }
                    }
                    WorkerMsg::Uninstalled => {
                        w.set_stage(3);
                        w.set_progress(1.0);
                        w.set_already_installed(false);
                        w.set_status_text(SharedString::from(
                            "UnstableVS has been uninstalled cleanly.",
                        ));
                    }
                    WorkerMsg::Error(err) => {
                        w.set_stage(4);
                        w.set_status_text(SharedString::from(err));
                    }
                }
            }
        });
    }

    win.run()?;
    Ok(())
}

fn run_install(
    create_desktop: bool,
    create_start_menu: bool,
    tx: &crossbeam_channel::Sender<WorkerMsg>,
) -> Result<()> {
    let dir = install_dir();
    let _ = tx.send(WorkerMsg::Progress(
        0.08,
        "Stopping running UnstableVS & ADB daemon...".into(),
    ));
    stop_running_app(&dir);
    std::thread::sleep(Duration::from_millis(400));

    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

    let _ = tx.send(WorkerMsg::Progress(
        0.15,
        "Extracting UnstableVS runtime files...".into(),
    ));
    extract_sfx_payload(&dir, tx)?;

    let _ = tx.send(WorkerMsg::Progress(
        0.82,
        "Generating UnstableVS app icon...".into(),
    ));
    let ico_path = dir.join("unstablevs.ico");
    write_brand_ico(&ico_path)?;

    // Save a copy of the setup binary as the registered uninstaller so Windows Settings -> Apps works.
    let uninstaller_path = dir.join("Uninstall-UnstableVS.exe");
    if let Ok(self_exe) = std::env::current_exe()
        && self_exe != uninstaller_path
    {
        let _ = fs::copy(&self_exe, &uninstaller_path);
    }

    let app_exe = dir.join("unstablevs.exe");
    if create_desktop && let Some(lnk) = desktop_shortcut_path() {
        let _ = tx.send(WorkerMsg::Progress(
            0.88,
            "Creating Desktop shortcut...".into(),
        ));
        create_shortcut(&lnk, &app_exe, &dir, &ico_path)?;
    }

    if create_start_menu && let Some(sm_dir) = start_menu_dir() {
        let _ = tx.send(WorkerMsg::Progress(
            0.92,
            "Creating Start Menu shortcut...".into(),
        ));
        let _ = fs::create_dir_all(&sm_dir);
        create_shortcut(&sm_dir.join("UnstableVS.lnk"), &app_exe, &dir, &ico_path)?;
    }

    let _ = tx.send(WorkerMsg::Progress(
        0.96,
        "Registering in Windows Installed Apps...".into(),
    ));
    register_uninstall_entry(&dir, &ico_path, &uninstaller_path);

    Ok(())
}

fn run_uninstall(tx: &crossbeam_channel::Sender<WorkerMsg>) -> Result<()> {
    let dir = install_dir();
    let _ = tx.send(WorkerMsg::Progress(
        0.2,
        "Stopping running UnstableVS & ADB daemon...".into(),
    ));
    stop_running_app(&dir);
    std::thread::sleep(Duration::from_millis(400));

    let _ = tx.send(WorkerMsg::Progress(0.45, "Removing shortcuts...".into()));
    if let Some(lnk) = desktop_shortcut_path() {
        let _ = fs::remove_file(lnk);
    }
    if let Some(sm_dir) = start_menu_dir() {
        let _ = fs::remove_dir_all(sm_dir);
    }

    let _ = tx.send(WorkerMsg::Progress(
        0.65,
        "Removing Windows registry entry...".into(),
    ));
    let _ = Command::new("reg")
        .args([
            "delete",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\UnstableVS",
            "/f",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status();

    let _ = tx.send(WorkerMsg::Progress(
        0.85,
        "Removing application files...".into(),
    ));
    let self_exe = std::env::current_exe().ok();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if self_exe.as_deref() == Some(p.as_path()) {
                continue;
            }
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
    // Schedule deferred cleanup of the uninstaller itself if running from inside %LOCALAPPDATA%\UnstableVS.
    if let Some(me) = self_exe
        && me.starts_with(&dir)
    {
        let script = format!("ping 127.0.0.1 -n 3 >nul & rd /s /q \"{}\"", dir.display());
        let _ = Command::new("cmd")
            .args(["/C", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else {
        let _ = fs::remove_dir_all(&dir);
    }
    Ok(())
}

fn extract_sfx_payload(dest_dir: &Path, tx: &crossbeam_channel::Sender<WorkerMsg>) -> Result<()> {
    let exe_path = std::env::current_exe().context("locate installer exe")?;
    let mut file = File::open(&exe_path).context("open installer exe")?;
    let total_len = file.metadata()?.len();
    if total_len < 16 {
        bail!("Installer binary is missing embedded payload.");
    }

    file.seek(SeekFrom::End(-16))?;
    let mut trailer = [0u8; 16];
    file.read_exact(&mut trailer)?;
    if &trailer[8..16] != SFX_MAGIC {
        bail!(
            "No embedded payload found (run scripts/build-installer.ps1 to create UnstableVS-Setup.exe)."
        );
    }
    let gz_len = u64::from_le_bytes(trailer[0..8].try_into().unwrap());
    let payload_offset = total_len
        .checked_sub(16 + gz_len)
        .ok_or_else(|| anyhow!("Corrupted installer payload length"))?;

    file.seek(SeekFrom::Start(payload_offset))?;
    let limited = file.take(gz_len);
    let mut gz = GzDecoder::new(limited);

    let mut count_buf = [0u8; 4];
    gz.read_exact(&mut count_buf)
        .context("read payload file count")?;
    let count = u32::from_le_bytes(count_buf);

    for i in 0..count {
        let mut nlen_buf = [0u8; 2];
        gz.read_exact(&mut nlen_buf)?;
        let nlen = u16::from_le_bytes(nlen_buf) as usize;
        let mut name_bytes = vec![0u8; nlen];
        gz.read_exact(&mut name_bytes)?;
        let rel_name = String::from_utf8(name_bytes).context("invalid utf-8 filename")?;
        if rel_name.contains("..") || rel_name.starts_with('/') || rel_name.starts_with('\\') {
            bail!("Unsafe filename in payload: {rel_name}");
        }

        let mut flen_buf = [0u8; 8];
        gz.read_exact(&mut flen_buf)?;
        let flen = u64::from_le_bytes(flen_buf);

        let frac = 0.18 + (i as f32 / count.max(1) as f32) * 0.62;
        let _ = tx.send(WorkerMsg::Progress(
            frac,
            format!("Installing {rel_name}..."),
        ));

        let out_path = dest_dir.join(&rel_name);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out_file = create_file_with_retry(&out_path)
            .with_context(|| format!("create {}", out_path.display()))?;
        let mut remaining = flen;
        let mut buf = [0u8; 64 * 1024];
        while remaining > 0 {
            let chunk = (remaining as usize).min(buf.len());
            gz.read_exact(&mut buf[..chunk])?;
            out_file.write_all(&buf[..chunk])?;
            remaining -= chunk as u64;
        }
    }
    Ok(())
}

fn write_brand_ico(path: &Path) -> Result<()> {
    let rgba = render_logo_rgba(128);
    let img = image::RgbaImage::from_raw(128, 128, rgba)
        .ok_or_else(|| anyhow!("failed to build brand icon image"))?;
    let mut f = File::create(path)?;
    image::DynamicImage::ImageRgba8(img).write_to(&mut f, image::ImageFormat::Ico)?;
    Ok(())
}

fn create_shortcut(lnk_path: &Path, target: &Path, work_dir: &Path, ico_path: &Path) -> Result<()> {
    let esc = |p: &Path| p.display().to_string().replace('\'', "''");
    let ps = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{}'); \
         $s.TargetPath = '{}'; \
         $s.WorkingDirectory = '{}'; \
         $s.IconLocation = '{},0'; \
         $s.Description = 'UnstableVS — Android-to-Windows 11 Virtual Phone'; \
         $s.Save()",
        esc(lnk_path),
        esc(target),
        esc(work_dir),
        esc(ico_path),
    );
    let st = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("invoke powershell for shortcut creation")?;
    if !st.success() {
        bail!("Failed to create shortcut {}", lnk_path.display());
    }
    Ok(())
}

fn register_uninstall_entry(dir: &Path, ico_path: &Path, uninstaller_path: &Path) {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\UnstableVS";
    let uninstall_cmd = format!("\"{}\" --uninstall", uninstaller_path.display());
    let entries: [(&str, &str, String); 6] = [
        ("DisplayName", "REG_SZ", "UnstableVS".into()),
        ("DisplayVersion", "REG_SZ", APP_VERSION.into()),
        ("Publisher", "REG_SZ", "UnstableVS".into()),
        ("InstallLocation", "REG_SZ", dir.display().to_string()),
        ("DisplayIcon", "REG_SZ", ico_path.display().to_string()),
        ("UninstallString", "REG_SZ", uninstall_cmd),
    ];
    for (name, ty, val) in entries {
        let _ = Command::new("reg")
            .args(["add", key, "/v", name, "/t", ty, "/d", &val, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

fn create_file_with_retry(path: &Path) -> std::io::Result<File> {
    let mut last_err = None;
    for attempt in 0..10 {
        match File::create(path) {
            Ok(f) => return Ok(f),
            Err(e) => {
                last_err = Some(e);
                if attempt == 3 {
                    // Try moving a still-mapped executable/DLL aside so extraction can proceed cleanly.
                    let old = path.with_extension("old");
                    let _ = fs::remove_file(&old);
                    let _ = fs::rename(path, &old);
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }
    Err(last_err.unwrap())
}

fn stop_running_app(install_dir: &Path) {
    let _ = Command::new("taskkill")
        .args(["/IM", "unstablevs.exe", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();

    let adb_exe = install_dir.join("adb.exe");
    if adb_exe.exists() {
        let _ = Command::new(&adb_exe)
            .arg("kill-server")
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    let _ = Command::new("taskkill")
        .args(["/IM", "adb.exe", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

fn launch_installed_app() {
    let dir = install_dir();
    let exe = dir.join("unstablevs.exe");
    let _ = Command::new(&exe).current_dir(&dir).spawn();
}
