//! Command-line argument builder for `com.genymobile.scrcpy.Server`.

use crate::SERVER_VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodecArg {
    H264,
    H265,
    Av1,
}

impl VideoCodecArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
            Self::Av1 => "av1",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodecArg {
    Opus,
    Aac,
    Flac,
    Raw,
}

impl AudioCodecArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Opus => "opus",
            Self::Aac => "aac",
            Self::Flac => "flac",
            Self::Raw => "raw",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayImePolicy {
    Local,
    Fallback,
    Hide,
}

impl DisplayImePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Fallback => "fallback",
            Self::Hide => "hide",
        }
    }
}

/// Round a dimension to a multiple of 16 (minimum 16) for MediaTek encoder compatibility.
pub fn align16(v: u32) -> u32 {
    let aligned = (v + 8) & !15;
    aligned.max(16)
}

#[derive(Debug, Clone)]
pub struct ServerArgs {
    pub scid: u32,
    pub log_level: String,
    pub video: bool,
    pub audio: bool,
    pub control: bool,
    pub video_codec: VideoCodecArg,
    pub audio_codec: AudioCodecArg,
    /// Android audio source (`playback` uses AudioPolicy ROUTE_FLAG_LOOP_BACK on Android 13+,
    /// silencing the phone speaker even without Bluetooth, with automatic REMOTE_SUBMIX fallback).
    pub audio_source: Option<String>,
    pub video_bit_rate: u32,
    pub max_fps: Option<u32>,
    pub video_encoder: Option<String>,
    /// Extra MediaCodec key-value options (e.g. `low-latency=1,i-frame-interval=2`).
    pub video_codec_options: Option<String>,
    /// Virtual display specification: `Some((width, height, dpi))` or `None` for main display.
    pub new_display: Option<(u32, u32, u32)>,
    pub flex_display: bool,
    pub vd_name: String,
    pub vd_destroy_content: bool,
    pub vd_system_decorations: bool,
    pub min_size_alignment: u32,
    pub keep_active: bool,
    pub display_ime_policy: Option<DisplayImePolicy>,
    pub tunnel_forward: bool,
    /// Optional direct TCP port on the Android device (bypasses `adb forward` for wireless devices).
    pub direct_tcp_port: Option<u16>,
    pub cleanup: bool,
    pub power_on: bool,
    pub power_off_on_close: bool,
    pub clipboard_autosync: bool,
}

impl ServerArgs {
    pub fn for_virtual_app(scid: u32, width: u32, height: u32, dpi: u32) -> Self {
        Self {
            scid: scid & 0x7fff_ffff,
            log_level: "info".to_string(),
            video: true,
            audio: true,
            control: true,
            video_codec: VideoCodecArg::H264,
            audio_codec: AudioCodecArg::Opus,
            audio_source: Some("playback".to_string()),
            video_bit_rate: 4_000_000,
            max_fps: Some(60),
            video_encoder: None,
            // i-frame-interval=10 avoids keyframe Wi-Fi spikes; operating-rate=120 locks MTK VPU clocks;
            // max-bframes=0 + CBR (bitrate-mode=2) eliminate B-frame reordering & bitrate surges (~60 fps steady).
            video_codec_options: Some(
                "i-frame-interval=10,operating-rate=120,max-bframes=0,bitrate-mode=2".to_string(),
            ),
            new_display: Some((align16(width), align16(height), dpi)),
            flex_display: true,
            vd_name: "UnstableVS".to_string(),
            vd_destroy_content: true,
            vd_system_decorations: true,
            min_size_alignment: 16,
            keep_active: true,
            display_ime_policy: Some(DisplayImePolicy::Hide),
            tunnel_forward: true,
            direct_tcp_port: None,
            cleanup: true,
            power_on: false,
            power_off_on_close: false,
            clipboard_autosync: true,
        }
    }

    pub fn to_args(&self) -> Vec<String> {
        let mut args = vec![
            SERVER_VERSION.to_string(),
            format!("scid={:08x}", self.scid & 0x7fff_ffff),
            format!("log_level={}", self.log_level),
            format!("video={}", self.video),
            format!("audio={}", self.audio),
            format!("control={}", self.control),
            format!("video_codec={}", self.video_codec.as_str()),
            format!("audio_codec={}", self.audio_codec.as_str()),
            format!("video_bit_rate={}", self.video_bit_rate),
            format!("min_size_alignment={}", self.min_size_alignment),
            format!("tunnel_forward={}", self.tunnel_forward),
            format!("cleanup={}", self.cleanup),
            format!("power_on={}", self.power_on),
            format!("power_off_on_close={}", self.power_off_on_close),
            format!("clipboard_autosync={}", self.clipboard_autosync),
        ];
        if let Some(src) = &self.audio_source {
            args.push(format!("audio_source={src}"));
            args.push("audio_dup=false".to_string());
        }
        if let Some(fps) = self.max_fps {
            args.push(format!("max_fps={fps}"));
        }
        if let Some(enc) = &self.video_encoder {
            args.push(format!("video_encoder={enc}"));
        }
        if let Some(opts) = &self.video_codec_options {
            args.push(format!("video_codec_options={opts}"));
        }
        if let Some((w, h, dpi)) = self.new_display {
            args.push(format!("new_display={}x{}/{dpi}", align16(w), align16(h)));
            args.push(format!("flex_display={}", self.flex_display));
            args.push(format!("vd_name={}", self.vd_name));
            args.push(format!("vd_destroy_content={}", self.vd_destroy_content));
            args.push(format!(
                "vd_system_decorations={}",
                self.vd_system_decorations
            ));
            args.push(format!("keep_active={}", self.keep_active));
        }
        if let Some(port) = self.direct_tcp_port {
            args.push(format!("direct_tcp_port={port}"));
        }
        if let Some(ime) = self.display_ime_policy {
            args.push(format!("display_ime_policy={}", ime.as_str()));
        }
        args
    }

    /// Build the one-shot args to list installed launchable apps.
    pub fn list_apps() -> Vec<String> {
        vec![
            SERVER_VERSION.to_string(),
            "log_level=info".to_string(),
            "list_apps=true".to_string(),
            "cleanup=false".to_string(),
        ]
    }

    /// Build the one-shot args to emit `UVS_APP\t<sys>\t<pkg>\t<label>\t<base64_png>` records.
    pub fn list_apps_with_icons(include_icons: bool) -> Vec<String> {
        vec![
            SERVER_VERSION.to_string(),
            "log_level=warn".to_string(),
            format!(
                "list_apps_with_icons={}",
                if include_icons { "true" } else { "meta" }
            ),
            "cleanup=false".to_string(),
        ]
    }

    /// Build the one-shot args to list video & audio encoders on the device.
    pub fn list_encoders() -> Vec<String> {
        vec![
            SERVER_VERSION.to_string(),
            "log_level=info".to_string(),
            "list_encoders=true".to_string(),
            "cleanup=false".to_string(),
        ]
    }
}
