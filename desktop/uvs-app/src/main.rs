//! `unstablevs.exe` — Native Android-to-Windows 11 Virtual App-Windowing Engine.

mod config;
mod session;

use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use tracing::info;
use tracing_subscriber::EnvFilter;
use uvs_adb::discovery::DiscoveryHandle;
use uvs_adb::{AdbClient, PairingSession};
use uvs_proto::server_args::{ServerArgs, VideoCodecArg};

use crate::config::AppConfig;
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
        /// Turn the physical phone panel off while streaming (fallback if OEM locks virtual displays).
        #[arg(long)]
        turn_screen_off: bool,
        /// Show live FPS, decode latency, and bitrate in the window title bar.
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

#[tokio::main]
async fn main() -> Result<()> {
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

    let adb = AdbClient::new();

    let Some(command) = cli.command else {
        return run_interactive_menu(&adb).await;
    };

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
                    "  Settings -> Developer options -> Wireless debugging -> Pair device with QR code"
                );
                println!(
                    "  (realme UI / ColorOS: also enable 'Disable permission monitoring' in Developer options)\n"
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
            let (width, height, dpi) = parse_size_spec(&size)?;
            let opts = LaunchOptions {
                serial,
                package,
                width,
                height,
                dpi,
                codec: codec.into(),
                bit_rate: bitrate,
                max_fps,
                video_encoder,
                audio: !no_audio,
                flex_display: !no_flex,
                turn_screen_off,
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
                package,
                width,
                height,
                dpi,
                codec: codec.into(),
                bit_rate: bitrate,
                max_fps: 60,
                video_encoder,
                audio: false,
                flex_display: false,
                turn_screen_off: false,
                debug_hud: false,
            };
            session::run_bench(&adb, opts, frames).await?;
        }
    }

    Ok(())
}

fn prompt_line(prompt: &str) -> Result<String> {
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

async fn run_interactive_menu(adb: &AdbClient) -> Result<()> {
    println!("============================================================");
    println!(
        "  UnstableVS v{} — Android Virtual App-Windowing Engine",
        env!("CARGO_PKG_VERSION")
    );
    println!("============================================================\n");

    let _ = adb.ensure_server().await;

    loop {
        println!("\nChecking connected Android devices...");
        match adb.list_devices().await {
            Ok(devs) if !devs.is_empty() => {
                for d in &devs {
                    println!(
                        "  * {:<28} [{:?}] {}",
                        d.serial,
                        d.state,
                        d.model.as_deref().unwrap_or("")
                    );
                }
            }
            Ok(_) => println!(
                "  (No device connected yet — choose [1] or [2] to pair over Wi-Fi, or plug in USB)"
            ),
            Err(e) => println!("  (ADB check failed: {e})"),
        }

        println!("\nChoose an action:");
        println!("  [1] Pair phone with QR code (Wireless debugging)");
        println!("  [2] Pair phone with 6-digit pairing code");
        println!("  [3] Scan Wi-Fi (mDNS) & refresh devices");
        println!("  [4] List installed apps on phone");
        println!("  [5] Launch an Android app in a native window (default: com.android.settings)");
        println!("  [6] Run 600-frame hardware-decode benchmark");
        println!("  [0] Exit");

        let choice = prompt_line("\nEnter number: ")?;
        let res: Result<()> = match choice.as_str() {
            "1" => {
                let session = PairingSession::new();
                println!("\nOn your Android phone:");
                println!(
                    "  Settings -> Developer options -> Wireless debugging -> Pair device with QR code"
                );
                println!(
                    "  (realme UI / ColorOS: also enable 'Disable permission monitoring' in Developer options)\n"
                );
                println!("{}", session.qr.render_terminal()?);
                println!(
                    "Waiting up to 120s for phone to scan (service {})...",
                    session.qr.service_name
                );
                match session.wait_and_pair(adb, Duration::from_secs(120)).await {
                    Ok(ep) => {
                        println!("\nPaired & connected: {ep}");
                        let mut cfg = AppConfig::load();
                        cfg.remember_device(&ep, None, Some(ep.clone()));
                        let _ = cfg.save();
                        Ok(())
                    }
                    Err(e) => Err(e.into()),
                }
            }
            "2" => {
                let ep = prompt_line("Phone IP:PORT (from 'Pair device with pairing code'): ")?;
                let pin = prompt_line("6-digit pairing code: ")?;
                if ep.is_empty() || pin.is_empty() {
                    println!("Cancelled.");
                    Ok(())
                } else {
                    match adb.pair_wireless(&ep, &pin).await {
                        Ok(msg) => {
                            println!("{msg}");
                            // Try auto-connecting via mDNS now that it's paired.
                            let _ = session::resolve_device(adb, None).await;
                            Ok(())
                        }
                        Err(e) => Err(e.into()),
                    }
                }
            }
            "3" => {
                println!("Scanning local Wi-Fi mDNS for 3s...");
                if let Ok(mut disc) = DiscoveryHandle::start() {
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
                    let mut count = 0usize;
                    while let Ok(Some(svc)) = tokio::time::timeout(
                        deadline.saturating_duration_since(tokio::time::Instant::now()),
                        disc.rx.recv(),
                    )
                    .await
                    {
                        println!("  [{:?}] {} -> {}", svc.kind, svc.instance, svc.endpoint());
                        count += 1;
                    }
                    disc.shutdown();
                    if count == 0 {
                        println!("  (No mDNS Wireless debugging services seen)");
                    }
                }
                Ok(())
            }
            "4" => {
                async {
                    let dev = session::resolve_device(adb, None).await?;
                    let out = session::run_server_query(adb, &dev.serial, &ServerArgs::list_apps())
                        .await?;
                    println!("{out}");
                    Ok(())
                }
                .await
            }
            "5" => {
                async {
                    let pkg = prompt_line(
                        "Package name (Enter for com.android.settings, or ?name to search): ",
                    )?;
                    let package = if pkg.is_empty() {
                        "com.android.settings".to_string()
                    } else {
                        pkg
                    };
                    let opts = LaunchOptions {
                        serial: None,
                        package,
                        width: 1088,
                        height: 2400,
                        dpi: 440,
                        codec: VideoCodecArg::H264,
                        bit_rate: 8_000_000,
                        max_fps: 60,
                        video_encoder: None,
                        audio: true,
                        flex_display: true,
                        turn_screen_off: false,
                        debug_hud: true,
                    };
                    session::run_interactive_launch(adb, opts).await
                }
                .await
            }
            "6" => {
                async {
                    let opts = LaunchOptions {
                        serial: None,
                        package: "com.android.settings".to_string(),
                        width: 1088,
                        height: 2400,
                        dpi: 440,
                        codec: VideoCodecArg::H264,
                        bit_rate: 8_000_000,
                        max_fps: 60,
                        video_encoder: None,
                        audio: false,
                        flex_display: false,
                        turn_screen_off: false,
                        debug_hud: false,
                    };
                    session::run_bench(adb, opts, 600).await
                }
                .await
            }
            "0" | "q" | "quit" | "exit" => return Ok(()),
            _ => {
                println!("Unknown choice '{choice}'.");
                Ok(())
            }
        };

        if let Err(e) = res {
            println!("\nError: {e:#}");
            let _ = prompt_line("Press Enter to continue...");
        }
    }
}
