//! Android app catalog parsing and local PNG + ICO icon cache in `%LOCALAPPDATA%\UnstableVS\icons\`.

use std::path::{Path, PathBuf};

use base64::Engine;
use image::imageops::FilterType;
use serde::{Deserialize, Serialize};
use tracing::debug;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedApp {
    pub package_name: String,
    pub name: String,
    pub is_system: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AppsCacheFile {
    apps: Vec<CachedApp>,
}

pub fn cache_root_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("UnstableVS")
}

pub fn icons_dir() -> PathBuf {
    cache_root_dir().join("icons")
}

fn sanitize_pkg_filename(pkg: &str) -> String {
    pkg.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn icon_png_path(pkg: &str) -> PathBuf {
    icons_dir().join(format!("{}.png", sanitize_pkg_filename(pkg)))
}

pub fn icon_ico_path(pkg: &str) -> PathBuf {
    icons_dir().join(format!("{}.ico", sanitize_pkg_filename(pkg)))
}

pub fn load_cached_apps() -> Vec<CachedApp> {
    let path = cache_root_dir().join("apps_cache.toml");
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    toml::from_str::<AppsCacheFile>(&text)
        .map(|f| f.apps)
        .unwrap_or_default()
}

pub fn save_cached_apps(apps: &[CachedApp]) {
    let dir = cache_root_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("apps_cache.toml");
    if let Ok(body) = toml::to_string(&AppsCacheFile {
        apps: apps.to_vec(),
    }) {
        let _ = std::fs::write(path, body);
    }
}

/// Parse server output from `list_apps_with_icons=true|meta` and persist any decoded icons
/// as both `.png` (for Slint dock) and `.ico` (for Win32 titlebar + Windows 11 taskbar pinning).
pub fn parse_and_cache_apps(server_output: &str) -> Vec<CachedApp> {
    let dir = icons_dir();
    let _ = std::fs::create_dir_all(&dir);
    let engine = base64::engine::general_purpose::STANDARD;

    let mut apps = Vec::new();
    for raw_line in server_output.lines() {
        let line = raw_line.trim();
        let Some(rest) = line
            .strip_prefix("[server] UVS_APP\t")
            .or_else(|| line.strip_prefix("UVS_APP\t"))
        else {
            continue;
        };
        let mut parts = rest.splitn(4, '\t');
        let Some(sys_str) = parts.next() else {
            continue;
        };
        let Some(pkg) = parts.next() else { continue };
        let Some(label) = parts.next() else { continue };
        let icon_b64 = parts.next().unwrap_or("");

        if !icon_b64.is_empty()
            && let Ok(png_bytes) = engine.decode(icon_b64.trim())
        {
            let png_path = icon_png_path(pkg);
            if std::fs::write(&png_path, &png_bytes).is_ok() {
                let ico_path = icon_ico_path(pkg);
                if !ico_path.exists() {
                    write_ico_from_png_bytes(&png_bytes, &ico_path);
                }
            }
        }

        apps.push(CachedApp {
            package_name: pkg.to_string(),
            name: if label.trim().is_empty() {
                pkg.to_string()
            } else {
                label.trim().to_string()
            },
            is_system: sys_str == "1",
        });
    }

    apps.sort_by(|a, b| {
        a.is_system
            .cmp(&b.is_system)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.package_name.cmp(&b.package_name))
    });
    apps.dedup_by(|a, b| a.package_name == b.package_name);
    if !apps.is_empty() {
        save_cached_apps(&apps);
    }
    apps
}

fn write_ico_from_png_bytes(png_bytes: &[u8], ico_path: &Path) {
    match image::load_from_memory(png_bytes) {
        Ok(img) => {
            let resized = img.resize_exact(48, 48, FilterType::Lanczos3);
            if let Err(e) = resized.save_with_format(ico_path, image::ImageFormat::Ico) {
                debug!(error = %e, ?ico_path, "Could not save .ico");
            }
        }
        Err(e) => debug!(error = %e, "Could not decode icon PNG for .ico conversion"),
    }
}
