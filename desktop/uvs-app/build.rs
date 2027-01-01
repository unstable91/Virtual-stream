//! Windows build script for `unstablevs.exe`:
//! 1. Configures MSVC `/DELAYLOAD` for LGPL-3.0 FFmpeg DLLs (`avcodec-63.dll`, `avutil-61.dll`)
//!    so end users can drop replacement LGPL builds into `%LOCALAPPDATA%\UnstableVS\ffmpeg\`
//!    even inside a signed, read-only Microsoft Store MSIX package.
//! 2. Embeds Windows `VS_VERSION_INFO` metadata and the multi-size `unstablevs.ico` icon
//!    resource for clean Windows Explorer, Task Manager, and WACK certification presentation.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../packaging/msix/unstablevs.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    // LGPL-3.0 §4 MSIX compliance: delay-load FFmpeg DLLs on the main `unstablevs` binary.
    if target_env == "msvc" {
        println!("cargo:rustc-link-lib=delayimp");
        println!("cargo:rustc-link-arg-bin=unstablevs=/DELAYLOAD:avcodec-63.dll");
        println!("cargo:rustc-link-arg-bin=unstablevs=/DELAYLOAD:avutil-61.dll");
        // Silence benign LNK4199 when linking the unit-test harness (which doesn't call FFmpeg).
        println!("cargo:rustc-link-arg-bin=unstablevs=/IGNORE:4199");
    }

    // Embed Windows VERSIONINFO & application icon when rc.exe is available.
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir
        .join("..")
        .join("..")
        .join("packaging")
        .join("msix")
        .join("unstablevs.ico");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    if let Some(rc_exe) = find_rc_exe() {
        let ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into());
        let mut parts = ver.split('.').filter_map(|p| p.parse::<u16>().ok());
        let major = parts.next().unwrap_or(0);
        let minor = parts.next().unwrap_or(1);
        let patch = parts.next().unwrap_or(0);
        let build = 0u16;

        let icon_line = if ico_path.is_file() {
            let escaped = ico_path.display().to_string().replace('\\', "\\\\");
            format!("1 ICON \"{escaped}\"\r\n")
        } else {
            String::new()
        };

        let rc_content = format!(
            "{icon_line}\
1 VERSIONINFO\r\n\
FILEVERSION {major},{minor},{patch},{build}\r\n\
PRODUCTVERSION {major},{minor},{patch},{build}\r\n\
FILEFLAGSMASK 0x3fL\r\n\
FILEFLAGS 0x0L\r\n\
FILEOS 0x40004L\r\n\
FILETYPE 0x1L\r\n\
FILESUBTYPE 0x0L\r\n\
BEGIN\r\n\
    BLOCK \"StringFileInfo\"\r\n\
    BEGIN\r\n\
        BLOCK \"040904b0\"\r\n\
        BEGIN\r\n\
            VALUE \"CompanyName\", \"Rupesh Ranjan\"\r\n\
            VALUE \"FileDescription\", \"UnstableVS - Android-to-Windows 11 Virtual Phone & Continuity\"\r\n\
            VALUE \"FileVersion\", \"{major}.{minor}.{patch}.{build}\"\r\n\
            VALUE \"InternalName\", \"unstablevs.exe\"\r\n\
            VALUE \"LegalCopyright\", \"Copyright (C) 2026 Rupesh Ranjan\"\r\n\
            VALUE \"OriginalFilename\", \"unstablevs.exe\"\r\n\
            VALUE \"ProductName\", \"UnstableVS\"\r\n\
            VALUE \"ProductVersion\", \"{major}.{minor}.{patch}.{build}\"\r\n\
        END\r\n\
    END\r\n\
    BLOCK \"VarFileInfo\"\r\n\
    BEGIN\r\n\
        VALUE \"Translation\", 0x0409, 1200\r\n\
    END\r\n\
END\r\n"
        );

        let rc_file = out_dir.join("unstablevs.rc");
        let res_file = out_dir.join("unstablevs.res");
        if std::fs::write(&rc_file, rc_content).is_ok() {
            let status = Command::new(&rc_exe)
                .args(["/nologo", "/fo"])
                .arg(&res_file)
                .arg(&rc_file)
                .status();
            if matches!(status, Ok(s) if s.success()) && res_file.is_file() {
                println!("cargo:rustc-link-arg-bin=unstablevs={}", res_file.display());
            }
        }
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("rc.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(kits_bin) {
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest);
        }
    }
    None
}
