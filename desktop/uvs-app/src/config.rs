//! Persistent configuration in `%APPDATA%\UnstableVS\config.toml`.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub devices: Vec<KnownDevice>,
    #[serde(default)]
    pub pinned_apps: Vec<String>,
    #[serde(default = "default_resolution")]
    pub resolution_preset: String,
    #[serde(default = "default_codec")]
    pub default_codec: String,
    #[serde(default = "default_bitrate")]
    pub default_bitrate: u32,
    #[serde(default = "default_max_fps")]
    pub max_fps: u32,
    #[serde(default = "default_true")]
    pub smooth_video: bool,
    #[serde(default = "default_true")]
    pub virtual_display_mode: bool,
    #[serde(default = "default_true")]
    pub audio_enabled: bool,
    #[serde(default = "default_true")]
    pub clipboard_sync: bool,
    #[serde(default)]
    pub always_on_top: bool,
    #[serde(default)]
    pub turn_screen_off: bool,
    #[serde(default)]
    pub debug_hud: bool,
    /// Saved `adb tcpip 5555` wireless endpoint (e.g. `192.168.43.1:5555` over mobile hotspot).
    #[serde(default)]
    pub last_tcpip_endpoint: Option<String>,
    /// Optional user-selected `adb.exe` path (for Android Studio / custom SDK installs).
    #[serde(default)]
    pub custom_adb_path: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            pinned_apps: Vec::new(),
            resolution_preset: default_resolution(),
            default_codec: default_codec(),
            default_bitrate: default_bitrate(),
            max_fps: default_max_fps(),
            smooth_video: true,
            virtual_display_mode: true,
            audio_enabled: true,
            clipboard_sync: true,
            always_on_top: false,
            turn_screen_off: false,
            debug_hud: false,
            last_tcpip_endpoint: None,
            custom_adb_path: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownDevice {
    pub serial: String,
    pub model: Option<String>,
    pub last_endpoint: Option<String>,
}

fn default_resolution() -> String {
    "720p".to_string()
}

fn default_codec() -> String {
    "h264".to_string()
}

fn default_bitrate() -> u32 {
    4_000_000
}

fn default_max_fps() -> u32 {
    60
}

fn default_true() -> bool {
    true
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("UnstableVS").join("config.toml")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self)?;
        std::fs::write(path, body)?;
        Ok(())
    }

    pub fn remember_device(
        &mut self,
        serial: &str,
        model: Option<String>,
        endpoint: Option<String>,
    ) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.serial == serial) {
            if model.is_some() {
                d.model = model;
            }
            if endpoint.is_some() {
                d.last_endpoint = endpoint;
            }
        } else {
            self.devices.push(KnownDevice {
                serial: serial.to_string(),
                model,
                last_endpoint: endpoint,
            });
        }
    }
}
