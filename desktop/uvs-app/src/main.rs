//! `unstablevs.exe` — Native Android-to-Windows 11 Continuity & Virtual App-Windowing Engine.
//!
//! Double-clicking `unstablevs.exe` (no arguments) opens the Windows 11 GUI App Dock + System Tray
//! with zero console window. CLI subcommands (`launch`, `bench`, `devices`, `pair`, `apps`, `encoders`)
//! remain available when invoked from PowerShell or pinned taskbar shortcuts.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod gui;
mod icons;
mod session;
mod transfer;

use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use tracing::info;
use tracing_subscriber::EnvFilter;
use uvs_adb::discovery::DiscoveryHandle;
use uvs_adb::{AdbClient, PairingSession};
use uvs_proto::server_args::{ServerArgs, VideoCodecArg};

use crate::config::AppConfig;
use crate::icons::icon_ico_path;
use crate::session::LaunchOptions;

#[derive(Parser)]
#[command(
    name = "unstablevs",
    version,
    about = "Native Android-to-Windows 11 Virtual App-Windowing Engine"
)]
struct Cli {
    /// Increase log verbosity (`-v` = debug, `-vv` = trace).
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Clone, Copy, ValueEnum)]
enum CodecChoice {
    H264,
    H265,
    Av1,
}

impl From<CodecChoice> for VideoCodecArg {
    fn from(c: CodecChoice) -> Self {
        match c {
            CodecChoice::H264 => VideoCodecArg::H264,
            CodecChoice::H265 => VideoCodecArg::H265,
            CodecChoice::Av1 => VideoCodecArg::Av1,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// List connected USB/wireless ADB devices and scan local mDNS for Wireless debugging.
    Devices {
        /// Seconds to listen for mDNS advertisements.
        #[arg(long, default_value_t = 3)]
        scan_secs: u64,
    },
    /// Pair with an Android 11+ device over Wireless debugging (QR code by default, or manual code).
    Pair {
        /// Manual pairing endpoint (`IP:PORT` shown on phone under "Pair device with pairing code").
        #[arg(long)]
        endpoint: Option<String>,
        /// 6-digit pairing code (required when `--endpoint` is passed).
        #[arg(long)]
        code: Option<String>,
        /// Timeout in seconds waiting for QR scan.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
    },
    /// List installed launchable Android apps and their package names.
    Apps {
        #[arg(short, long)]
        serial: Option<String>,
    },
    /// List hardware/software media encoders available on the Android device.
    Encoders {
        #[arg(short, long)]
        serial: Option<String>,
    },
    /// Launch an individual Android app in its own native hardware-decoded Windows 11 window.
    Launch {
        /// Android package name (e.g. `com.android.settings`, `+pkg` to force-restart, `?name` to search).
        package: String,
        #[arg(short, long)]
        serial: Option<String>,
        /// Virtual display geometry `<W>x<H>/<dpi>` (dimensions auto-aligned to multiples of 16).
        #[arg(long, default_value = "1088x2400/440")]
        size: String,
        #[arg(long, value_enum, default_value_t = CodecChoice::H264)]
        codec: CodecChoice,
        #[arg(long, default_value_t = 8_000_000)]
        bitrate: u32,
        #[arg(long, default_value_t = 60)]
        max_fps: u32,
        /// Force a specific Android MediaCodec encoder (run `unstablevs encoders` to inspect).
        #[arg(long)]
        video_encoder: Option<String>,
        /// Disable audio capture/playback.
        #[arg(long)]
        no_audio: bool,
        /// Disable dynamic virtual display resize when dragging the window border.
        #[arg(long)]
        no_flex: bool,
        /// Turn the physical phone panel off while streaming.
        #[arg(long)]
        turn_screen_off: bool,
        /// Show live FPS, decode latency, and bitrate in the window title bar.
        #[arg(long)]
        debug_hud: bool,
    },
    /// Stream the phone's main screen directly in a native window with bottom nav controls.
    Phone {
        #[arg(short, long)]
        serial: Option<String>,
        #[arg(long)]
        no_audio: bool,
        #[arg(long)]
        debug_hud: bool,
    },
    /// Headless decode + D3D11 offscreen render benchmark on a connected device.
    Bench {
        package: String,
        #[arg(short, long)]
        serial: Option<String>,
        #[arg(long, default_value_t = 600)]
        frames: usize,
        #[arg(long, default_value = "1088x2400/440")]
        size: String,
        #[arg(long, value_enum, default_value_t = CodecChoice::H264)]
        codec: CodecChoice,
        #[arg(long, default_value_t = 8_000_000)]
        bitrate: u32,
        #[arg(long)]
        video_encoder: Option<String>,
    },
}

fn parse_size_spec(spec: &str) -> Result<(u32, u32, u32)> {
    let (wh, dpi_str) = spec.split_once('/').unwrap_or((spec, "440"));
    let (w_str, h_str) = wh
        .split_once('x')
        .or_else(|| wh.split_once('X'))
        .ok_or_else(|| {
            anyhow::anyhow!("Invalid --size '{spec}', expected WxH/dpi (e.g. 1088x2400/440)")
        })?;
    let w: u32 = w_str.parse()?;
    let h: u32 = h_str.parse()?;
    let dpi: u32 = dpi_str.parse()?;
    Ok((w, h, dpi))
}

fn attach_parent_console_if_cli() {
    if std::env::args_os().len() > 1 {
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(
                windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
    }
}

fn main() -> Result<()> {
    attach_parent_console_if_cli();

    let cli = Cli::parse();
    let default_level = match cli.verbose {
        0 => "info",
        1 => "debug",
        _ => "trace",
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level)),
        )
        .with_target(false)
        .init();

    // Pre-load any user-supplied LGPL FFmpeg replacement DLLs from `%LOCALAPPDATA%\UnstableVS\ffmpeg\`
    // before Windows resolves the delay-loaded FFmpeg imports (LGPL-3.0 §4 MSIX compliance).
    uvs_media::preload_ffmpeg_overrides();

    let adb = AdbClient::new();
    if let Some(custom) = AppConfig::load().custom_adb_path {
        let p = std::path::PathBuf::from(custom);
        if p.is_file() {
            adb.set_adb_binary(Some(p));
        }
    }

    // No subcommand -> launch the native Windows 11 GUI App Dock + System Tray directly!
    let Some(command) = cli.command else {
        return gui::run_gui(adb);
    };

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_cli_command(adb, command))
}

async fn run_cli_command(adb: AdbClient, command: Commands) -> Result<()> {
    match command {
        Commands::Devices { scan_secs } => {
            adb.ensure_server().await?;
            let devs = adb.list_devices().await?;
            println!("=== Connected ADB devices ===");
            if devs.is_empty() {
                println!("  (none)");
            } else {
                for d in &devs {
                    println!(
                        "  {:<32} {:<12} model={}",
                        d.serial,
                        format!("{:?}", d.state),
                        d.model.as_deref().unwrap_or("-")
                    );
                }
            }

            println!("\n=== Local mDNS Wireless Debugging ({scan_secs}s scan) ===");
            let mut found = Vec::new();
            if let Ok(mut disc) = DiscoveryHandle::start() {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(scan_secs);
                while let Ok(Some(svc)) = tokio::time::timeout(
                    deadline.saturating_duration_since(tokio::time::Instant::now()),
                    disc.rx.recv(),
                )
                .await
                {
                    if !found
                        .iter()
                        .any(|s: &uvs_adb::DiscoveredService| s.fullname == svc.fullname)
                    {
                        println!(
                            "  [{:?}] {:<24} -> {}",
                            svc.kind,
                            svc.instance,
                            svc.endpoint()
                        );
                        found.push(svc);
                    }
                }
                disc.shutdown();
            }
            if found.is_empty() {
                if let Ok(cli_svcs) = adb.mdns_services_cli().await {
                    for (name, kind, ep) in cli_svcs {
                        println!("  [adb-mdns] {name}  {kind}  -> {ep}");
                    }
                } else {
                    println!("  (none found)");
                }
            }
        }
        Commands::Pair {
            endpoint,
            code,
            timeout,
        } => {
            let mut cfg = AppConfig::load();
            if let Some(ep) = endpoint {
                let pin = match code {
                    Some(c) => c,
                    None => bail!("--code <6-digit pin> is required with --endpoint"),
                };
                adb.ensure_server().await?;
                let msg = adb.pair_wireless(&ep, &pin).await?;
                println!("{msg}");
                cfg.remember_device(&ep, None, Some(ep.clone()));
                let _ = cfg.save();
            } else {
                let session = PairingSession::new();
                println!("On your Android phone:");
                println!(
                    "  Settings -> Developer options -> Wireless debugging -> Pair device with QR code\n"
                );
                println!("{}", session.qr.render_terminal()?);
                println!(
                    "Waiting up to {timeout}s for phone to scan (service {})...",
                    session.qr.service_name
                );
                let connected = session
                    .wait_and_pair(&adb, Duration::from_secs(timeout))
                    .await?;
                info!(target = %connected, "Pairing succeeded");
                println!("Paired & connected: {connected}");
                cfg.remember_device(&connected, None, Some(connected.clone()));
                let _ = cfg.save();
            }
        }
        Commands::Apps { serial } => {
            let dev = session::resolve_device(&adb, serial.as_deref()).await?;
            let out =
                session::run_server_query(&adb, &dev.serial, &ServerArgs::list_apps()).await?;
            println!("{out}");
        }
        Commands::Encoders { serial } => {
            let dev = session::resolve_device(&adb, serial.as_deref()).await?;
            let out =
                session::run_server_query(&adb, &dev.serial, &ServerArgs::list_encoders()).await?;
            println!("{out}");
        }
        Commands::Launch {
            package,
            serial,
            size,
            codec,
            bitrate,
            max_fps,
            video_encoder,
            no_audio,
            no_flex,
            turn_screen_off,
            debug_hud,
        } => {
            let Some(_single_instance) = uvs_win::acquire_single_instance() else {
                info!("UnstableVS is already running; focused existing instance");
                return Ok(());
            };
            let (width, height, dpi) = parse_size_spec(&size)?;
            let ico = icon_ico_path(&package);
            let opts = LaunchOptions {
                serial,
                package: Some(package),
                display_name: None,
                icon_path: ico.exists().then_some(ico),
                width,
                height,
                dpi,
                codec: codec.into(),
                bit_rate: bitrate,
                max_fps,
                video_encoder,
                virtual_display: true,
                audio: !no_audio,
                smooth_video: true,
                flex_display: !no_flex,
                always_on_top: false,
                turn_screen_off,
                debug_hud,
            };
            session::run_interactive_launch(&adb, opts).await?;
        }
        Commands::Phone {
            serial,
            no_audio,
            debug_hud,
        } => {
            let Some(_single_instance) = uvs_win::acquire_single_instance() else {
                info!("UnstableVS is already running; focused existing instance");
                return Ok(());
            };
            let opts = LaunchOptions {
                serial,
                package: None,
                display_name: Some("Phone Screen".into()),
                icon_path: None,
                width: 1088,
                height: 2400,
                dpi: 440,
                codec: VideoCodecArg::H264,
                bit_rate: 8_000_000,
                max_fps: 60,
                video_encoder: None,
                virtual_display: true,
                audio: !no_audio,
                smooth_video: true,
                flex_display: false,
                always_on_top: false,
                turn_screen_off: false,
                debug_hud,
            };
            session::run_interactive_launch(&adb, opts).await?;
        }
        Commands::Bench {
            package,
            serial,
            frames,
            size,
            codec,
            bitrate,
            video_encoder,
        } => {
            let (width, height, dpi) = parse_size_spec(&size)?;
            let opts = LaunchOptions {
                serial,
                package: Some(package),
                display_name: None,
                icon_path: None,
                width,
                height,
                dpi,
                codec: codec.into(),
                bit_rate: bitrate,
                max_fps: 60,
                video_encoder,
                virtual_display: true,
                audio: false,
                smooth_video: true,
                flex_display: false,
                always_on_top: false,
                turn_screen_off: false,
                debug_hud: false,
            };
            session::run_bench(&adb, opts, frames).await?;
        }
    }

    Ok(())
}
