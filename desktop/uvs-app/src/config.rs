//! Persistent configuration in `%APPDATA%\UnstableVS\config.toml`.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub devices: Vec<KnownDevice>,
    #[serde(default)]
    pub pinned_apps: Vec<String>,
    #[serde(default = "default_codec")]
    pub default_codec: String,
    #[serde(default = "default_bitrate")]
    pub default_bitrate: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownDevice {
    pub serial: String,
    pub model: Option<String>,
    pub last_endpoint: Option<String>,
}

fn default_codec() -> String {
    "h264".to_string()
}

fn default_bitrate() -> u32 {
    8_000_000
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
