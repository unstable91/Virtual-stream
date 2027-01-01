//! Multi-window virtual-display & phone-mirror session orchestration:
//! shared D3D11Context + WindowManager, server deployment, ADB forwarding,
//! audio claim arbitration, Windows 11 taskbar pinning, and auto-reconnect.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use parking_lot::Mutex;
use rand::RngExt;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};
use uvs_adb::discovery::{DiscoveryHandle, ServiceKind};
use uvs_adb::protocol::{ShellPacket, detect_windows_gateway_ips, probe_tcp_endpoint};
use uvs_adb::{AdbClient, DeviceInfo, DeviceState};
use uvs_media::{AudioPlayer, D3DContext, DecodedFrame, HighResPacer, VideoDecoder, VideoRenderer};
use uvs_proto::device_msg::parse_device_msg;
use uvs_proto::media::{CodecId, DEVICE_NAME_FIELD_LEN, FrameHeader, parse_device_name};
use uvs_proto::server_args::{ServerArgs, VideoCodecArg, align16};
use uvs_proto::{ControlMsg, CopyKey, DeviceMsg, socket_name};
use uvs_win::window::unpack_size;
use uvs_win::{
    ClipboardEvent, ClipboardSyncState, WindowConfig, WindowEvent, WindowHandle, WindowManager,
    write_clipboard_text_tracked,
};

const REMOTE_SERVER_PATH: &str = "/data/local/tmp/uvs-server.jar";
const REMOTE_HASH_PATH: &str = "/data/local/tmp/uvs-server.sha256";
const REMOTE_COMPANION_PATH: &str = "/data/local/tmp/uvs-companion.apk";
const REMOTE_COMPANION_HASH_PATH: &str = "/data/local/tmp/uvs-companion.sha256";
pub const COMPANION_PACKAGE: &str = "com.unstablevs.companion";

/// Embedded `uvs-server.jar` built from `android/server/`.
pub const SERVER_JAR_BYTES: &[u8] = include_bytes!("../assets/uvs-server.jar");
/// Embedded `uvs-companion.apk` built from `android/companion/` (Virtual Phone Home + Widgets + App Drawer).
pub const COMPANION_APK_BYTES: &[u8] = include_bytes!("../assets/uvs-companion.apk");

pub fn server_jar_sha256() -> String {
    let mut hasher = Sha256::new();
    hasher.update(SERVER_JAR_BYTES);
    hex::encode(hasher.finalize())
}

pub fn companion_apk_sha256() -> String {
    let mut hasher = Sha256::new();
    hasher.update(COMPANION_APK_BYTES);
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub serial: Option<String>,
    /// `Some(pkg)` launches an isolated virtual display for that app;
    /// `None` mirrors the phone's main screen directly with full navigation controls.
    pub package: Option<String>,
    /// Friendly window title (e.g. "WhatsApp" or "Phone Screen").
    pub display_name: Option<String>,
    /// Optional `.ico` path for the window titlebar and Windows 11 taskbar pinning.
    pub icon_path: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub codec: VideoCodecArg,
    pub bit_rate: u32,
    pub max_fps: u32,
    pub video_encoder: Option<String>,
    /// When `package` is `None`:
    /// - `true` (default): creates an isolated off-screen Virtual Display with Android's
    ///   app-drawer launcher (`SecondaryDisplayLauncher`) so the physical phone stays OFF & LOCKED!
    /// - `false`: mirrors the physical display 0 directly.
    pub virtual_display: bool,
    pub audio: bool,
    pub smooth_video: bool,
    pub flex_display: bool,
    pub always_on_top: bool,
    pub turn_screen_off: bool,
    pub debug_hud: bool,
}

impl LaunchOptions {
    pub fn session_key(&self) -> String {
        self.package
            .clone()
            .unwrap_or_else(|| "__phone_screen__".to_string())
    }
}

type ControlEntry = (String, tokio::sync::mpsc::UnboundedSender<ControlMsg>);

/// Shared host state supporting multiple simultaneous Android app windows on one GPU device
/// and one Win32 GUI thread.
pub struct SessionHost {
    pub d3d: D3DContext,
    pub win_mgr: Arc<WindowManager>,
    pub clipboard_state: Arc<ClipboardSyncState>,
    audio_claimed: Arc<AtomicBool>,
    active: Mutex<HashMap<String, Arc<WindowHandle>>>,
    controls: Arc<Mutex<HashMap<String, ControlEntry>>>,
    settings_tx: Mutex<Option<Sender<()>>>,
}

impl SessionHost {
    pub fn new() -> Result<Arc<Self>> {
        let d3d = D3DContext::new().context("init shared D3D11 context")?;
        let win_mgr = WindowManager::spawn().context("start Win32 window thread")?;
        let clipboard_state = win_mgr.clipboard_state();
        clipboard_state.set_enabled(crate::config::AppConfig::load().clipboard_sync);
        let controls: Arc<Mutex<HashMap<String, ControlEntry>>> =
            Arc::new(Mutex::new(HashMap::new()));

        // Single background bridge forwarding Windows WM_CLIPBOARDUPDATE text to each
        // connected Android device once (deduplicated per device serial).
        let clip_rx = win_mgr.clipboard_events();
        let controls_clip = controls.clone();
        let clip_state_bg = clipboard_state.clone();
        std::thread::Builder::new()
            .name("uvs-clip-bridge".into())
            .spawn(move || {
                let mut seq: u64 = 10_000;
                while let Ok(ev) = clip_rx.recv() {
                    if !clip_state_bg.is_enabled() {
                        continue;
                    }
                    let ClipboardEvent::Text(text) = ev;
                    let targets: Vec<tokio::sync::mpsc::UnboundedSender<ControlMsg>> = {
                        let map = controls_clip.lock();
                        let mut seen_serials = HashSet::new();
                        let mut out = Vec::new();
                        for (serial, tx) in map.values() {
                            if seen_serials.insert(serial.clone()) {
                                out.push(tx.clone());
                            }
                        }
                        out
                    };
                    if targets.is_empty() {
                        continue;
                    }
                    seq = seq.wrapping_add(1);
                    let mut sent_any = false;
                    for tx in targets {
                        if tx
                            .send(ControlMsg::SetClipboard {
                                sequence: seq,
                                paste: false,
                                text: text.clone(),
                            })
                            .is_ok()
                        {
                            sent_any = true;
                        }
                    }
                    if sent_any {
                        info!(len = text.len(), "Synced Windows clipboard -> Android");
                    }
                }
            })
            .ok();

        Ok(Arc::new(Self {
            d3d,
            win_mgr,
            clipboard_state,
            audio_claimed: Arc::new(AtomicBool::new(false)),
            active: Mutex::new(HashMap::new()),
            controls,
            settings_tx: Mutex::new(None),
        }))
    }

    pub fn set_clipboard_sync(&self, enabled: bool) {
        self.clipboard_state.set_enabled(enabled);
        if enabled {
            self.clipboard_state.reset_session_cache();
        }
    }

    pub fn set_settings_callback(&self, tx: Sender<()>) {
        *self.settings_tx.lock() = Some(tx);
    }

    pub fn notify_open_settings(&self) {
        if let Some(tx) = self.settings_tx.lock().as_ref() {
            let _ = tx.send(());
        }
    }

    #[allow(dead_code)]
    pub fn send_control(&self, key: &str, msg: ControlMsg) -> bool {
        if let Some((_, tx)) = self.controls.lock().get(key) {
            tx.send(msg).is_ok()
        } else {
            false
        }
    }

    pub fn active_keys(&self) -> Vec<String> {
        self.active.lock().keys().cloned().collect()
    }

    pub fn is_active(&self, key: &str) -> bool {
        self.active.lock().contains_key(key)
    }

    pub fn set_always_on_top(&self, topmost: bool) {
        let handles: Vec<Arc<WindowHandle>> = self.active.lock().values().cloned().collect();
        for h in handles {
            h.set_always_on_top(topmost);
        }
    }

    pub fn close_key(&self, key: &str) {
        if let Some(h) = self.active.lock().remove(key) {
            h.close();
        }
    }

    pub fn close_all(&self) {
        let handles: Vec<Arc<WindowHandle>> = self.active.lock().drain().map(|(_, h)| h).collect();
        for h in handles {
            h.close();
        }
    }

    pub fn shutdown(&self) {
        self.close_all();
        self.win_mgr.shutdown();
    }
}

/// Push `uvs-server.jar` to `/data/local/tmp` only if the device's hash differs.
pub async fn ensure_server_deployed(adb: &AdbClient, serial: &str) -> Result<()> {
    let want = server_jar_sha256();
    let check = adb
        .shell_exec(serial, &format!("cat {REMOTE_HASH_PATH} 2>/dev/null"))
        .await;
    if let Ok(out) = check {
        let got = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if got == want {
            let exists = adb
                .shell_exec(serial, &format!("test -f {REMOTE_SERVER_PATH}"))
                .await;
            if matches!(exists, Ok(o) if o.exit_code == 0) {
                debug!(serial, "uvs-server.jar already up to date on device");
                return Ok(());
            }
        }
    }

    info!(
        serial,
        bytes = SERVER_JAR_BYTES.len(),
        "Deploying uvs-server.jar to device..."
    );
    adb.push_bytes(serial, REMOTE_SERVER_PATH, SERVER_JAR_BYTES)
        .await
        .context("push uvs-server.jar")?;
    let _ = adb
        .shell_exec(
            serial,
            &format!("printf '%s' '{want}' > {REMOTE_HASH_PATH}"),
        )
        .await;
    Ok(())
}

/// Auto-install `uvs-companion.apk` (UnstableVS Home + Widgets + App Drawer + App Switcher)
/// if missing or outdated, and grant widget-binding + wallpaper storage permissions over ADB
/// (single fast shell command, no root needed).
pub async fn ensure_companion_installed(adb: &AdbClient, serial: &str) -> bool {
    let want = companion_apk_sha256();
    let grant_cmds = format!(
        "appwidget grantbind --package {COMPANION_PACKAGE} --user 0 2>/dev/null; \
         pm grant {COMPANION_PACKAGE} android.permission.READ_EXTERNAL_STORAGE 2>/dev/null; \
         pm grant {COMPANION_PACKAGE} android.permission.READ_MEDIA_IMAGES 2>/dev/null; \
         appops set {COMPANION_PACKAGE} MANAGE_EXTERNAL_STORAGE allow 2>/dev/null"
    );

    // Single combined round-trip check (cuts ~200 ms off wireless startup).
    let check_cmd = format!(
        "H=$(cat {REMOTE_COMPANION_HASH_PATH} 2>/dev/null); \
         P=$(pm path {COMPANION_PACKAGE} 2>/dev/null); \
         if [ \"$H\" = '{want}' ] && [ -n \"$P\" ]; then \
           {grant_cmds}; echo UVS_OK; \
         elif [ -n \"$P\" ]; then \
           echo UVS_UPDATE; \
         else \
           echo UVS_INSTALL; \
         fi"
    );
    let installed = match adb.shell_exec(serial, &check_cmd).await {
        Ok(o) => {
            let out = String::from_utf8_lossy(&o.stdout);
            if out.contains("UVS_OK") {
                debug!(
                    serial,
                    "uvs-companion.apk already installed & permissions active"
                );
                return true;
            }
            out.contains("UVS_UPDATE")
        }
        Err(_) => false,
    };

    info!(
        serial,
        bytes = COMPANION_APK_BYTES.len(),
        "Installing UnstableVS Home companion APK on device..."
    );
    if let Err(e) = adb
        .push_bytes(serial, REMOTE_COMPANION_PATH, COMPANION_APK_BYTES)
        .await
    {
        warn!(error = %e, "Failed to push uvs-companion.apk; falling back to default launcher");
        return installed;
    }

    match adb
        .shell_exec(serial, &format!("pm install -r -g {REMOTE_COMPANION_PATH}"))
        .await
    {
        Ok(o) if String::from_utf8_lossy(&o.stdout).contains("Success") => {
            let post_cmd =
                format!("printf '%s' '{want}' > {REMOTE_COMPANION_HASH_PATH}; {grant_cmds}");
            let _ = adb.shell_exec(serial, &post_cmd).await;
            info!(
                serial,
                "UnstableVS Home companion installed (widgets & phone wallpaper sync enabled)"
            );
            true
        }
        Ok(o) => {
            warn!(
                stdout = %String::from_utf8_lossy(&o.stdout).trim(),
                stderr = %String::from_utf8_lossy(&o.stderr).trim(),
                "pm install uvs-companion.apk did not succeed; falling back to default launcher"
            );
            installed
        }
        Err(e) => {
            warn!(error = %e, "Failed to run pm install for uvs-companion.apk");
            installed
        }
    }
}

/// Resolve an online ADB device serial, attempting mDNS auto-connect if no device is online yet.
pub async fn resolve_device(adb: &AdbClient, requested: Option<&str>) -> Result<DeviceInfo> {
    adb.ensure_server().await?;
    let devices = adb.list_devices().await?;
    if let Some(dev) = pick_online_device(&devices, requested) {
        return Ok(dev);
    }

    // Fast probe: saved TCP/IP 5555 endpoint (e.g. mobile hotspot) or Windows default gateway:5555.
    if requested.is_none() || requested.is_some_and(|r| r.contains(':')) {
        let mut candidates: Vec<String> = Vec::new();
        if let Some(req) = requested {
            candidates.push(req.to_string());
        }
        if let Some(saved) = crate::config::AppConfig::load().last_tcpip_endpoint
            && !candidates.contains(&saved)
        {
            candidates.push(saved);
        }
        for gw in detect_windows_gateway_ips().await {
            let ep = format!("{gw}:5555");
            if !candidates.contains(&ep) {
                candidates.push(ep);
            }
        }
        for ep in candidates {
            if probe_tcp_endpoint(&ep, Duration::from_millis(600)).await
                && adb.connect_wireless(&ep).await.is_ok()
            {
                let devices = adb.list_devices().await?;
                if let Some(dev) = pick_online_device(&devices, requested) {
                    return Ok(dev);
                }
            }
        }
    }

    info!("No matching online ADB device yet; scanning mDNS for wireless debugging...");
    if let Ok(mut disc) = DiscoveryHandle::start() {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while let Ok(Some(svc)) = tokio::time::timeout(
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            disc.rx.recv(),
        )
        .await
        {
            if svc.kind != ServiceKind::Connect {
                continue;
            }
            if let Some(req) = requested {
                let matches = svc.endpoint() == req
                    || svc.instance.contains(req)
                    || svc.serial_hint.as_deref() == Some(req);
                if !matches {
                    continue;
                }
            }
            let ep = svc.endpoint();
            info!(endpoint = %ep, "Discovered wireless device via mDNS, connecting...");
            if adb.connect_wireless(&ep).await.is_ok() {
                let devices = adb.list_devices().await?;
                if let Some(dev) = pick_online_device(&devices, requested) {
                    disc.shutdown();
                    return Ok(dev);
                }
            }
        }
        disc.shutdown();
    }

    if let Ok(svcs) = adb.mdns_services_cli().await {
        for (_name, kind, ep) in svcs {
            if kind.contains("_adb-tls-connect") && adb.connect_wireless(&ep).await.is_ok() {
                let devices = adb.list_devices().await?;
                if let Some(dev) = pick_online_device(&devices, requested) {
                    return Ok(dev);
                }
            }
        }
    }

    bail!("No online Android device found. Pair via Wireless debugging or plug in USB.")
}

pub fn pick_online_device(devices: &[DeviceInfo], requested: Option<&str>) -> Option<DeviceInfo> {
    let online: Vec<&DeviceInfo> = devices
        .iter()
        .filter(|d| d.state == DeviceState::Device)
        .collect();
    if let Some(req) = requested {
        online
            .into_iter()
            .find(|d| d.serial == req || d.model.as_deref() == Some(req))
            .cloned()
    } else {
        online.first().cloned().cloned()
    }
}

/// Run a one-shot server info command (`list_apps=true`, `list_apps_with_icons=...`, `list_encoders=true`).
pub async fn run_server_query(
    adb: &AdbClient,
    serial: &str,
    server_args: &[String],
) -> Result<String> {
    ensure_server_deployed(adb, serial).await?;
    let cmd = format!(
        "CLASSPATH={REMOTE_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {}",
        server_args.join(" ")
    );
    let out = adb.shell_exec(serial, &cmd).await?;
    let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stderr.trim().is_empty() {
        combined.push('\n');
        combined.push_str(&stderr);
    }
    Ok(combined)
}

struct ActiveTransport {
    local_port: u16,
    device_name: String,
    video_codec: CodecId,
    initial_width: u32,
    initial_height: u32,
    virtual_display_id: Arc<AtomicI32>,
    video_stream: TcpStream,
    audio_stream: Option<(CodecId, TcpStream)>,
    control_stream: TcpStream,
    shell_task: tokio::task::JoinHandle<()>,
}

/// Extract IPv4 host from a wireless ADB serial like `192.168.43.1:5555`.
fn parse_wireless_ip(serial: &str) -> Option<String> {
    let (host, port_str) = serial.rsplit_once(':')?;
    if port_str.parse::<u16>().is_err() {
        return None;
    }
    let ip: std::net::Ipv4Addr = host.parse().ok()?;
    Some(ip.to_string())
}

async fn start_server_transport(
    adb: &AdbClient,
    serial: &str,
    opts: &LaunchOptions,
    with_audio: bool,
) -> Result<ActiveTransport> {
    let try_direct =
        std::env::var("UVS_DISABLE_DIRECT_TCP").is_err() && parse_wireless_ip(serial).is_some();
    if try_direct {
        match start_server_transport_inner(adb, serial, opts, with_audio, true).await {
            Ok(tr) => return Ok(tr),
            Err(e) => {
                warn!(
                    serial,
                    error = %e,
                    "Direct TCP wireless connect failed; falling back to ADB forward tunnel"
                );
            }
        }
    }
    start_server_transport_inner(adb, serial, opts, with_audio, false).await
}

async fn start_server_transport_inner(
    adb: &AdbClient,
    serial: &str,
    opts: &LaunchOptions,
    with_audio: bool,
    allow_direct_tcp: bool,
) -> Result<ActiveTransport> {
    ensure_server_deployed(adb, serial).await?;

    let scid: u32 = rand::rng().random_range(1..0x7fff_ffff);
    let direct_target = if allow_direct_tcp {
        parse_wireless_ip(serial).map(|ip| (ip, rand::rng().random_range(27200u16..27950u16)))
    } else {
        None
    };

    let (local_port, connect_addr, direct_tcp_port) = if let Some((ip, port)) = direct_target {
        info!(serial, addr = %format!("{ip}:{port}"), "Using Direct TCP wireless transport (bypassing ADB tunnel)");
        (0u16, format!("{ip}:{port}"), Some(port))
    } else {
        let remote = format!("localabstract:{}", socket_name(Some(scid)));
        let lp = adb
            .forward_ephemeral(serial, &remote)
            .await
            .context("adb forward")?;
        debug!(serial, local_port = lp, %remote, "Established ADB forward");
        (lp, format!("127.0.0.1:{lp}"), None)
    };

    let mut sargs = ServerArgs::for_virtual_app(scid, opts.width, opts.height, opts.dpi);
    sargs.video_codec = opts.codec;
    sargs.video_bit_rate = opts.bit_rate;
    sargs.max_fps = Some(opts.max_fps);
    sargs.video_encoder = opts.video_encoder.clone();
    sargs.direct_tcp_port = direct_tcp_port;
    if let Ok(override_opts) = std::env::var("UVS_CODEC_OPTS") {
        sargs.video_codec_options = if override_opts.is_empty() || override_opts == "none" {
            None
        } else {
            Some(override_opts)
        };
    }
    sargs.audio = with_audio;
    sargs.cleanup = false;

    let is_virtual = opts.package.is_some() || opts.virtual_display;
    let virtual_display_id = Arc::new(AtomicI32::new(if is_virtual { -1 } else { 0 }));
    if is_virtual {
        // Isolated off-screen virtual display: physical phone stays completely OFF, locked,
        // and untouched while you open/switch/close any Android app on Windows!
        sargs.new_display = Some((opts.width, opts.height, opts.dpi));
        sargs.vd_system_decorations = true;
        sargs.flex_display = opts.package.is_some() && opts.flex_display;
        sargs.power_on = false;
    } else {
        // Explicit physical screen mirror mode (display 0).
        sargs.new_display = None;
        sargs.flex_display = false;
        sargs.power_on = true;
    }

    let cmd = format!(
        "CLASSPATH={REMOTE_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {}",
        sargs.to_args().join(" ")
    );
    let mut shell = adb.shell_spawn(serial, &cmd).await?;

    let vd_id_parser = virtual_display_id.clone();
    let shell_task = tokio::spawn(async move {
        while let Ok(Some(pkt)) = shell.read_packet().await {
            match pkt {
                ShellPacket::Stdout(b) => {
                    let s = String::from_utf8_lossy(&b);
                    for line in s.lines() {
                        if !line.trim().is_empty() {
                            if let Some(id) = crate::transfer::parse_virtual_display_id(line) {
                                vd_id_parser.store(id, Ordering::SeqCst);
                            }
                            info!(target: "uvs_server", "{line}");
                        }
                    }
                }
                ShellPacket::Stderr(b) => {
                    let s = String::from_utf8_lossy(&b);
                    for line in s.lines() {
                        if !line.trim().is_empty() {
                            if let Some(id) = crate::transfer::parse_virtual_display_id(line) {
                                vd_id_parser.store(id, Ordering::SeqCst);
                            }
                            warn!(target: "uvs_server", "{line}");
                        }
                    }
                }
                ShellPacket::Exit(code) => {
                    info!(target: "uvs_server", exit_code = code, "uvs-server exited");
                    break;
                }
            }
        }
    });

    // Connect video socket with retry + 1-byte dummy handshake.
    let addr = connect_addr;
    let mut video_stream = None;
    for attempt in 0..40 {
        if let Ok(mut s) = TcpStream::connect(&addr).await {
            let _ = s.set_nodelay(true);
            let mut dummy = [0u8; 1];
            match tokio::time::timeout(Duration::from_millis(500), s.read_exact(&mut dummy)).await {
                Ok(Ok(_)) => {
                    video_stream = Some(s);
                    break;
                }
                _ => {
                    if attempt == 39 {
                        if local_port != 0 {
                            let _ = adb.kill_forward(serial, local_port).await;
                        }
                        shell_task.abort();
                        bail!("Timed out waiting for uvs-server video handshake on {addr}");
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut video_stream = video_stream.ok_or_else(|| anyhow!("Failed to connect video socket"))?;

    // Connect ALL sockets before reading headers (DesktopConnection blocks in accept()).
    let raw_audio_stream = if with_audio {
        let s = TcpStream::connect(&addr)
            .await
            .context("connect audio socket")?;
        let _ = s.set_nodelay(true);
        Some(s)
    } else {
        None
    };

    let control_stream = TcpStream::connect(&addr)
        .await
        .context("connect control socket")?;
    let _ = control_stream.set_nodelay(true);

    let mut name_buf = [0u8; DEVICE_NAME_FIELD_LEN];
    video_stream
        .read_exact(&mut name_buf)
        .await
        .context("read device name")?;
    let device_name = parse_device_name(&name_buf);

    let mut vcodec_buf = [0u8; 4];
    video_stream
        .read_exact(&mut vcodec_buf)
        .await
        .context("read video codec id")?;
    let video_codec = CodecId::from_be_bytes(vcodec_buf)?;
    if matches!(video_codec, CodecId::Disabled | CodecId::ConfigError) {
        if local_port != 0 {
            let _ = adb.kill_forward(serial, local_port).await;
        }
        shell_task.abort();
        bail!("Server aborted video stream ({video_codec:?})");
    }

    let audio_stream = if let Some(mut s) = raw_audio_stream {
        let mut codec_buf = [0u8; 4];
        match tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut codec_buf)).await {
            Ok(Ok(_)) => match CodecId::from_be_bytes(codec_buf)? {
                CodecId::Disabled => {
                    warn!("Device disabled audio stream; continuing video-only");
                    None
                }
                CodecId::ConfigError => {
                    warn!("Device audio config error; continuing video-only");
                    None
                }
                c => Some((c, s)),
            },
            _ => {
                warn!("Timed out reading audio header; continuing video-only");
                None
            }
        }
    } else {
        None
    };

    let mut hdr_buf = [0u8; 12];
    video_stream
        .read_exact(&mut hdr_buf)
        .await
        .context("read initial video session header")?;
    let (initial_width, initial_height) = match FrameHeader::parse(&hdr_buf) {
        FrameHeader::Session(s) => (s.width, s.height),
        FrameHeader::Packet(_) => (align16(opts.width), align16(opts.height)),
    };

    info!(
        device = %device_name,
        ?video_codec,
        width = initial_width,
        height = initial_height,
        audio = audio_stream.is_some(),
        "Connected to uvs-server"
    );

    Ok(ActiveTransport {
        local_port,
        device_name,
        video_codec,
        initial_width,
        initial_height,
        virtual_display_id,
        video_stream,
        audio_stream,
        control_stream,
        shell_task,
    })
}

enum RenderMsg {
    Frame {
        frame: DecodedFrame,
        pts_us: Option<u64>,
        received_at: Instant,
        decode_us: u64,
        bytes: usize,
    },
    Resize,
    Stop,
}

/// Convenience CLI wrapper creating a dedicated `SessionHost` for a single window.
pub async fn run_interactive_launch(adb: &AdbClient, opts: LaunchOptions) -> Result<()> {
    let host = SessionHost::new()?;
    let res = run_window_session(adb, host.clone(), opts).await;
    host.shutdown();
    res
}

/// Run one native Android app (or phone-screen) window inside a shared `SessionHost`.
/// Safe to run concurrently for multiple simultaneous windows.
pub async fn run_window_session(
    adb: &AdbClient,
    host: Arc<SessionHost>,
    opts: LaunchOptions,
) -> Result<()> {
    let session_key = opts.session_key();
    let owns_audio = opts.audio
        && host
            .audio_claimed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();

    let result = run_window_session_inner(adb, &host, &opts, &session_key, owns_audio).await;

    host.active.lock().remove(&session_key);
    host.controls.lock().remove(&session_key);
    if owns_audio {
        host.audio_claimed.store(false, Ordering::SeqCst);
    }
    result
}

async fn run_window_session_inner(
    adb: &AdbClient,
    host: &Arc<SessionHost>,
    opts: &LaunchOptions,
    session_key: &str,
    owns_audio: bool,
) -> Result<()> {
    let mut dev = resolve_device(adb, opts.serial.as_deref()).await?;
    // Clean up any orphaned uvs-server processes from a prior crashed session before spawning the
    // first active stream, so no stale Android AudioPolicy or capture lock remains behind.
    if host.active_keys().is_empty() {
        let _ = adb
            .shell_exec(
                &dev.serial,
                "pkill -f 'com.genymobile.scrcpy.Server' 2>/dev/null || true",
            )
            .await;
    }
    let use_companion_home = if opts.package.is_none() && opts.virtual_display {
        ensure_companion_installed(adb, &dev.serial).await
    } else {
        false
    };
    let mut transport = start_server_transport(adb, &dev.serial, opts, owns_audio).await?;

    let friendly = opts
        .display_name
        .clone()
        .or_else(|| opts.package.clone())
        .unwrap_or_else(|| {
            if opts.virtual_display {
                "Virtual Phone".to_string()
            } else {
                "Phone Mirror".to_string()
            }
        });
    let base_title = format!("{friendly} — {} (Virtual Stream)", transport.device_name);

    let relaunch_command = opts.package.as_ref().and_then(|pkg| {
        std::env::current_exe()
            .ok()
            .map(|exe| format!("\"{}\" launch {pkg}", exe.display()))
    });

    let win = Arc::new(host.win_mgr.create_window(WindowConfig {
        title: base_title.clone(),
        aumid: format!("UnstableVS.App.{session_key}"),
        relaunch_command,
        relaunch_display_name: Some(friendly.clone()),
        icon_path: opts.icon_path.clone(),
        video_width: transport.initial_width,
        video_height: transport.initial_height,
        flex_display: opts.package.is_some() && opts.flex_display,
        always_on_top: opts.always_on_top,
    })?);
    host.active
        .lock()
        .insert(session_key.to_string(), win.clone());

    let (ext_ctrl_tx, mut ext_ctrl_rx) = tokio::sync::mpsc::unbounded_channel::<ControlMsg>();
    host.controls.lock().insert(
        session_key.to_string(),
        (dev.serial.clone(), ext_ctrl_tx.clone()),
    );

    let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel::<WindowEvent>();
    let closed_flag = Arc::new(AtomicBool::new(false));
    {
        let ev_rx = win.events.clone();
        let closed = closed_flag.clone();
        std::thread::Builder::new()
            .name("uvs-ui-bridge".into())
            .spawn(move || {
                while let Ok(ev) = ev_rx.recv() {
                    let is_close = matches!(ev, WindowEvent::Closed);
                    if ui_tx.send(ev).is_err() || is_close {
                        closed.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            })
            .ok();
    }

    let session_epoch = Instant::now();
    let last_input_ms = Arc::new(AtomicU64::new(0));
    let (render_tx, render_rx) = bounded::<RenderMsg>(12);
    let render_win = win.clone();
    let hud_enabled = opts.debug_hud;
    let smooth_video = opts.smooth_video;
    let hud_base_title = base_title.clone();
    let init_size = win.initial_client_size;
    let canvas_size = win.canvas_size.clone();
    let hwnd = win.hwnd;
    let d3d_render = host.d3d.clone();
    let render_input_ms = last_input_ms.clone();
    let render_thread = std::thread::Builder::new()
        .name("uvs-render".into())
        .spawn(move || {
            run_render_loop(
                d3d_render,
                hwnd,
                init_size.0,
                init_size.1,
                canvas_size,
                render_rx,
                render_win,
                hud_enabled,
                smooth_video,
                hud_base_title,
                session_epoch,
                render_input_ms,
            );
        })?;

    loop {
        let active_serial = dev.serial.clone();
        let local_port = transport.local_port;
        let vd_id_arc = transport.virtual_display_id.clone();
        let shell_task = transport.shell_task;
        host.clipboard_state.reset_session_cache();
        host.controls.lock().insert(
            session_key.to_string(),
            (active_serial.clone(), ext_ctrl_tx.clone()),
        );

        let (mut ctrl_read, mut ctrl_write) = transport.control_stream.into_split();
        if let Some(pkg) = &opts.package {
            let start_bytes = ControlMsg::StartApp(pkg.clone()).to_bytes();
            ctrl_write.write_all(&start_bytes).await?;
        } else if use_companion_home {
            // Land directly on UnstableVS Home (widgets, pinned dock, searchable app drawer & shade)
            // instead of AOSP's barebones SecondaryDisplayLauncher.
            let start_bytes = ControlMsg::StartApp(COMPANION_PACKAGE.to_string()).to_bytes();
            ctrl_write.write_all(&start_bytes).await?;
        }
        if opts.turn_screen_off {
            let off = ControlMsg::SetDisplayPower { on: false }.to_bytes();
            ctrl_write.write_all(&off).await?;
        }
        ctrl_write.flush().await?;

        let audio_task = transport.audio_stream.map(|(acodec, astream)| {
            tokio::spawn(async move {
                run_audio_pump(acodec, astream).await;
            })
        });

        let clip_state_dev = host.clipboard_state.clone();
        let dev_msg_task = tokio::spawn(async move {
            let mut buf = Vec::with_capacity(4096);
            let mut tmp = [0u8; 4096];
            loop {
                match ctrl_read.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        while let Ok(Some((msg, used))) = parse_device_msg(&buf) {
                            buf.drain(..used);
                            match msg {
                                DeviceMsg::Clipboard(text) => {
                                    if write_clipboard_text_tracked(&clip_state_dev, &text) {
                                        info!(
                                            len = text.len(),
                                            "Synced Android clipboard -> Windows"
                                        );
                                    } else {
                                        debug!(
                                            len = text.len(),
                                            "Ignored duplicate/disabled device clipboard"
                                        );
                                    }
                                }
                                DeviceMsg::AckClipboard(seq) => {
                                    debug!(seq, "Clipboard ack");
                                }
                                DeviceMsg::UhidOutput { id, .. } => {
                                    debug!(id, "UHID output");
                                }
                            }
                        }
                    }
                }
            }
        });

        let vcodec = transport.video_codec;
        let d3d_dec = host.d3d.clone();
        let rtx = render_tx.clone();
        let vwin = win.clone();
        let mut video_task = tokio::spawn(async move {
            run_video_pump(vcodec, d3d_dec, transport.video_stream, rtx, vwin).await
        });

        let mut ctrl_batch = Vec::with_capacity(512);
        let user_closed = loop {
            tokio::select! {
                res = &mut video_task => {
                    match res {
                        Ok(Ok(())) => info!("Video stream ended"),
                        Ok(Err(e)) => warn!(error = %e, "Video stream interrupted"),
                        Err(e) => warn!(error = %e, "Video task panicked"),
                    }
                    break closed_flag.load(Ordering::SeqCst);
                }
                ev = ui_rx.recv() => {
                    let Some(first_ev) = ev else { break true; };
                    // Drain immediately queued UI events so rapid touch drags coalesce & flush in one TCP write.
                    let mut batch_events = vec![first_ev];
                    while let Ok(more) = ui_rx.try_recv() {
                        batch_events.push(more);
                        if batch_events.len() >= 32 {
                            break;
                        }
                    }

                    // Coalesce consecutive InjectTouch(Move) for the same pointer so drags never lag behind.
                    let mut coalesced: Vec<WindowEvent> = Vec::with_capacity(batch_events.len());
                    for item in batch_events {
                        if let (
                            Some(WindowEvent::Control(ControlMsg::InjectTouch {
                                action: uvs_proto::MotionAction::Move,
                                pointer_id: prev_pid,
                                ..
                            })),
                            WindowEvent::Control(ControlMsg::InjectTouch {
                                action: uvs_proto::MotionAction::Move,
                                pointer_id: cur_pid,
                                ..
                            }),
                        ) = (coalesced.last(), &item)
                            && *prev_pid == *cur_pid
                        {
                            *coalesced.last_mut().unwrap() = item;
                            continue;
                        }
                        coalesced.push(item);
                    }

                    ctrl_batch.clear();
                    let mut should_break: Option<bool> = None;
                    for item in coalesced {
                        match item {
                            WindowEvent::Closed => {
                                should_break = Some(true);
                                break;
                            }
                            WindowEvent::Resized { .. } => {
                                let _ = render_tx.try_send(RenderMsg::Resize);
                            }
                            WindowEvent::OpenSettings => {
                                host.notify_open_settings();
                            }
                            WindowEvent::AppSwitch { quick_prev } => {
                                last_input_ms.store(
                                    session_epoch.elapsed().as_millis() as u64,
                                    Ordering::Relaxed,
                                );
                                if use_companion_home {
                                    let adb_c = adb.clone();
                                    let serial_c = active_serial.clone();
                                    let display_id = vd_id_arc.load(Ordering::SeqCst);
                                    tokio::spawn(async move {
                                        crate::transfer::open_virtual_app_switcher(
                                            adb_c, serial_c, display_id, quick_prev,
                                        )
                                        .await;
                                    });
                                } else {
                                    ControlMsg::InjectKeycode {
                                        action: uvs_proto::KeyAction::Down,
                                        keycode: uvs_win::AKEYCODE_APP_SWITCH,
                                        repeat: 0,
                                        meta_state: 0,
                                    }
                                    .serialize(&mut ctrl_batch);
                                    ControlMsg::InjectKeycode {
                                        action: uvs_proto::KeyAction::Up,
                                        keycode: uvs_win::AKEYCODE_APP_SWITCH,
                                        repeat: 0,
                                        meta_state: 0,
                                    }
                                    .serialize(&mut ctrl_batch);
                                }
                            }
                            WindowEvent::FlexResize { width, height } => {
                                ControlMsg::ResizeDisplay { width, height }
                                    .serialize(&mut ctrl_batch);
                            }
                            WindowEvent::SyncClipboardFromDevice { delay_ms } => {
                                if host.clipboard_state.is_enabled() {
                                    if delay_ms == 0 {
                                        ControlMsg::GetClipboard {
                                            copy_key: CopyKey::None,
                                        }
                                        .serialize(&mut ctrl_batch);
                                    } else {
                                        let tx = ext_ctrl_tx.clone();
                                        tokio::spawn(async move {
                                            tokio::time::sleep(Duration::from_millis(delay_ms))
                                                .await;
                                            let _ = tx.send(ControlMsg::GetClipboard {
                                                copy_key: CopyKey::None,
                                            });
                                        });
                                    }
                                }
                            }
                            WindowEvent::PasteImageRequested => {
                                if host.clipboard_state.is_enabled() {
                                    let adb_c = adb.clone();
                                    let serial_c = active_serial.clone();
                                    let display_id = vd_id_arc.load(Ordering::SeqCst);
                                    let ctrl_c = ext_ctrl_tx.clone();
                                    let win_c = win.clone();
                                    let restore = base_title.clone();
                                    tokio::spawn(async move {
                                        if let Ok(Some(png)) = tokio::task::spawn_blocking(
                                            uvs_win::read_clipboard_image_png,
                                        )
                                        .await
                                        {
                                            crate::transfer::paste_clipboard_image(
                                                adb_c, serial_c, display_id, png, ctrl_c, win_c,
                                                restore,
                                            )
                                            .await;
                                        }
                                    });
                                }
                            }
                            WindowEvent::FilesDropped(paths) => {
                                let adb_c = adb.clone();
                                let serial_c = active_serial.clone();
                                let display_id = vd_id_arc.load(Ordering::SeqCst);
                                let ctrl_c = ext_ctrl_tx.clone();
                                let win_c = win.clone();
                                let restore = base_title.clone();
                                tokio::spawn(async move {
                                    crate::transfer::transfer_dropped_files(
                                        adb_c, serial_c, display_id, paths, ctrl_c, win_c, restore,
                                    )
                                    .await;
                                });
                            }
                            WindowEvent::Control(msg) => {
                                last_input_ms.store(
                                    session_epoch.elapsed().as_millis() as u64,
                                    Ordering::Relaxed,
                                );
                                // In Virtual Phone Mode with UnstableVS Home installed, map Home
                                // (`○` / bottom swipe-up) straight back to UnstableVS Home!
                                if use_companion_home
                                    && let ControlMsg::InjectKeycode {
                                        action,
                                        keycode: uvs_win::AKEYCODE_HOME,
                                        ..
                                    } = msg
                                {
                                    if action == uvs_proto::KeyAction::Down {
                                        ControlMsg::StartApp(COMPANION_PACKAGE.to_string())
                                            .serialize(&mut ctrl_batch);
                                    }
                                    continue;
                                }
                                msg.serialize(&mut ctrl_batch);
                            }
                        }
                    }
                    if let Some(closed) = should_break {
                        break closed;
                    }
                    if !ctrl_batch.is_empty() && ctrl_write.write_all(&ctrl_batch).await.is_err() {
                        break false;
                    }
                }
                Some(ext_msg) = ext_ctrl_rx.recv() => {
                    ctrl_batch.clear();
                    ext_msg.serialize(&mut ctrl_batch);
                    while let Ok(more) = ext_ctrl_rx.try_recv() {
                        more.serialize(&mut ctrl_batch);
                        if ctrl_batch.len() >= 16 * 1024 {
                            break;
                        }
                    }
                    if ctrl_write.write_all(&ctrl_batch).await.is_err() {
                        break false;
                    }
                }
            }
        };

        dev_msg_task.abort();
        if let Some(t) = audio_task {
            t.abort();
        }
        shell_task.abort();
        if local_port != 0 {
            let _ = adb.kill_forward(&active_serial, local_port).await;
        }

        if user_closed || closed_flag.load(Ordering::SeqCst) {
            break;
        }

        win.set_title(format!("{friendly} — Reconnecting..."));
        let mut delay = Duration::from_secs(1);
        let reconnected = loop {
            if closed_flag.load(Ordering::SeqCst) {
                break None;
            }
            while let Ok(ev) = ui_rx.try_recv() {
                match ev {
                    WindowEvent::Closed => {
                        closed_flag.store(true, Ordering::SeqCst);
                    }
                    WindowEvent::Resized { .. } => {
                        let _ = render_tx.try_send(RenderMsg::Resize);
                    }
                    _ => {}
                }
            }
            if closed_flag.load(Ordering::SeqCst) {
                break None;
            }

            if let Ok(new_dev) = resolve_device(adb, opts.serial.as_deref()).await
                && let Ok(new_tr) =
                    start_server_transport(adb, &new_dev.serial, opts, owns_audio).await
            {
                break Some((new_dev, new_tr));
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(10));
        };

        match reconnected {
            Some((new_dev, new_tr)) => {
                dev = new_dev;
                transport = new_tr;
                win.update_video_size(transport.initial_width, transport.initial_height);
                win.set_title(base_title.clone());
                info!("Reconnected seamlessly");
            }
            None => break,
        }
    }

    let _ = render_tx.send(RenderMsg::Stop);
    let _ = render_thread.join();
    win.close();
    Ok(())
}

async fn run_video_pump(
    codec: CodecId,
    d3d: D3DContext,
    stream: TcpStream,
    render_tx: Sender<RenderMsg>,
    win: Arc<WindowHandle>,
) -> Result<()> {
    let mut reader = BufReader::with_capacity(64 * 1024, stream);
    let (pkt_tx, pkt_rx) = bounded::<(Vec<u8>, bool, Option<u64>, Instant)>(8);
    // Zero-allocation packet buffer recycling pool (eliminates 60 heap allocs/sec at steady 60 FPS).
    let (free_tx, free_rx) = bounded::<Vec<u8>>(10);
    let dec_thread = std::thread::Builder::new()
        .name("uvs-decode".into())
        .spawn(move || -> Result<()> {
            let mut decoder = VideoDecoder::new(codec, Some(&d3d))?;
            while let Ok((payload, config, pts, recv_at)) = pkt_rx.recv() {
                let len = payload.len();
                let t0 = Instant::now();
                let frames = decoder.decode_packet(&payload, config, pts)?;
                let decode_us = t0.elapsed().as_micros() as u64;
                if payload.capacity() <= 512 * 1024 {
                    let _ = free_tx.try_send(payload);
                }
                for frame in frames {
                    let _ = render_tx.send(RenderMsg::Frame {
                        frame,
                        pts_us: pts,
                        received_at: recv_at,
                        decode_us,
                        bytes: len,
                    });
                }
            }
            Ok(())
        })?;

    let mut hdr = [0u8; 12];
    loop {
        reader.read_exact(&mut hdr).await?;
        let recv_at = Instant::now();
        match FrameHeader::parse(&hdr) {
            FrameHeader::Session(s) => {
                info!(
                    width = s.width,
                    height = s.height,
                    client_resized = s.client_resized,
                    "Video stream geometry updated"
                );
                win.update_video_size(s.width, s.height);
            }
            FrameHeader::Packet(p) => {
                let want = p.len as usize;
                let mut payload = free_rx
                    .try_recv()
                    .unwrap_or_else(|_| Vec::with_capacity(want.max(4096)));
                payload.resize(want, 0);
                if want > 0 {
                    reader.read_exact(&mut payload).await?;
                }
                if pkt_tx.send((payload, p.config, p.pts_us, recv_at)).is_err() {
                    break;
                }
            }
        }
    }
    drop(pkt_tx);
    let _ = dec_thread.join();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_render_loop(
    d3d: D3DContext,
    hwnd: isize,
    init_w: u32,
    init_h: u32,
    canvas_size: Arc<AtomicU64>,
    rx: Receiver<RenderMsg>,
    win: Arc<WindowHandle>,
    hud_enabled: bool,
    smooth_video: bool,
    base_title: String,
    session_epoch: Instant,
    last_input_ms: Arc<AtomicU64>,
) {
    let mut renderer = match VideoRenderer::for_hwnd(d3d, hwnd, init_w, init_h) {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "Failed to create D3D11 swapchain renderer");
            return;
        }
    };

    let pacer = HighResPacer::new();
    let mut cur_w = init_w;
    let mut cur_h = init_h;
    let mut last_present = Instant::now() - Duration::from_millis(20);
    let mut last_pts_us: Option<u64> = None;
    let mut sync_anchor: Option<(Instant, u64)> = None;
    let mut last_hud = Instant::now();
    let mut frames_in_window = 0u64;
    let mut bytes_in_window = 0usize;
    let mut recent_deltas_ms: Vec<f64> = Vec::with_capacity(120);

    let sync_size = |renderer: &mut VideoRenderer, cur_w: &mut u32, cur_h: &mut u32| {
        let (lw, lh) = unpack_size(canvas_size.load(Ordering::SeqCst));
        if lw > 0 && lh > 0 && (lw != *cur_w || lh != *cur_h) {
            if let Err(e) = renderer.resize(lw, lh) {
                warn!(error = %e, "Swapchain resize failed");
            } else {
                *cur_w = lw;
                *cur_h = lh;
            }
        }
    };

    while let Ok(msg) = rx.recv() {
        match msg {
            RenderMsg::Stop => break,
            RenderMsg::Resize => {
                sync_size(&mut renderer, &mut cur_w, &mut cur_h);
            }
            RenderMsg::Frame {
                mut frame,
                mut pts_us,
                mut received_at,
                mut decode_us,
                mut bytes,
            } => {
                // Smooth Video mode preserves bursts up to 6 frames (~100 ms) so 24/30/60 FPS
                // videos never drop frames across 5 GHz Wi-Fi A-MPDU bursts. Low Latency mode
                // sheds anything above 2 frames immediately.
                let max_queue = if smooth_video { 6 } else { 2 };
                let mut stop_after = false;
                while rx.len() > max_queue {
                    match rx.try_recv() {
                        Ok(RenderMsg::Stop) => {
                            stop_after = true;
                            break;
                        }
                        Ok(RenderMsg::Resize) => {}
                        Ok(RenderMsg::Frame {
                            frame: nf,
                            pts_us: npts,
                            received_at: nt,
                            decode_us: nd,
                            bytes: nb,
                        }) => {
                            bytes += nb;
                            frame = nf;
                            pts_us = npts;
                            received_at = nt;
                            decode_us = nd;
                        }
                        Err(_) => break,
                    }
                }
                if stop_after {
                    break;
                }

                // PTS-Accurate Smooth Video Pacing (Interactive-Aware):
                // During passive video playback (YouTube, Reels), uses a ~55 ms wireless jitter
                // cushion to hold steady 24/30/60 FPS with high 1% lows. During active touch/scroll/
                // keyboard input (within 320 ms), tightens cushion to <= 8 ms for instant tactile feel!
                if smooth_video {
                    let now = Instant::now();
                    let now_ms = session_epoch.elapsed().as_millis() as u64;
                    let last_in = last_input_ms.load(Ordering::Relaxed);
                    let interactive = last_in > 0 && now_ms.saturating_sub(last_in) <= 320;
                    let max_cushion = if interactive {
                        Duration::from_millis(8)
                    } else {
                        Duration::from_millis(55)
                    };
                    if let Some(pts) = pts_us {
                        let pts_jump_us = last_pts_us.map(|prev| pts.saturating_sub(prev));
                        let is_fresh_burst = match pts_jump_us {
                            None => true,
                            Some(d) => d == 0 || d > 180_000,
                        };
                        if is_fresh_burst {
                            sync_anchor = Some((now, pts));
                        } else if let Some((ref mut anchor_wall, anchor_pts)) = sync_anchor {
                            if pts >= anchor_pts {
                                let ideal = *anchor_wall + Duration::from_micros(pts - anchor_pts);
                                if now > ideal + Duration::from_millis(4) {
                                    let late = (now - ideal).min(max_cushion);
                                    *anchor_wall += late;
                                } else if ideal > now {
                                    let mut wait = (ideal - now).min(max_cushion);
                                    if rx.len() >= 4 {
                                        let trim = Duration::from_millis(2).min(wait);
                                        wait -= trim;
                                        *anchor_wall =
                                            anchor_wall.checked_sub(trim).unwrap_or(*anchor_wall);
                                    }
                                    if !wait.is_zero() {
                                        pacer.sleep(wait);
                                    }
                                }
                            } else {
                                sync_anchor = Some((now, pts));
                            }
                        } else {
                            sync_anchor = Some((now, pts));
                        }
                        last_pts_us = Some(pts);
                    } else if !rx.is_empty() && !interactive {
                        let pace = Duration::from_micros(15_000);
                        if let Some(rem) = pace.checked_sub(last_present.elapsed()) {
                            pacer.sleep(rem);
                        }
                    }
                } else {
                    sync_anchor = None;
                    last_pts_us = pts_us;
                }

                sync_size(&mut renderer, &mut cur_w, &mut cur_h);
                let hw_tag = match &frame {
                    DecodedFrame::D3D11 { .. } => "D3D11VA",
                    DecodedFrame::SoftwareNv12 { .. } => "SW",
                };
                if let Err(e) = renderer.render(&frame) {
                    warn!(error = %e, "Render error");
                    continue;
                }
                let present_now = Instant::now();
                let dt_ms = present_now.duration_since(last_present).as_secs_f64() * 1000.0;
                if dt_ms < 200.0 {
                    recent_deltas_ms.push(dt_ms);
                }
                last_present = present_now;
                frames_in_window += 1;
                bytes_in_window += bytes;
                if hud_enabled && last_hud.elapsed() >= Duration::from_millis(500) {
                    let secs = last_hud.elapsed().as_secs_f64().max(0.001);
                    let fps = frames_in_window as f64 / secs;
                    let low_1pct = if recent_deltas_ms.len() >= 5 {
                        recent_deltas_ms.sort_by(|a, b| a.total_cmp(b));
                        let idx = (((recent_deltas_ms.len() - 1) as f64) * 0.99).round() as usize;
                        1000.0 / recent_deltas_ms[idx].max(1.0)
                    } else {
                        fps
                    };
                    let kbps = (bytes_in_window as f64 * 8.0) / (secs * 1000.0);
                    let st = renderer.stats();
                    let total_ms = received_at.elapsed().as_secs_f64() * 1000.0;
                    win.set_title(format!(
                        "{base_title} | {hw_tag} {}x{} | {fps:.0} fps (1% {low_1pct:.0}) | dec {:.1}ms / tot {:.0}ms | {kbps:.0} kbps",
                        st.video_width,
                        st.video_height,
                        decode_us as f64 / 1000.0,
                        total_ms,
                    ));
                    frames_in_window = 0;
                    bytes_in_window = 0;
                    recent_deltas_ms.clear();
                    last_hud = Instant::now();
                }
            }
        }
    }
}

async fn run_audio_pump(codec: CodecId, mut stream: TcpStream) {
    let (tx, rx) = bounded::<(Vec<u8>, bool)>(32);
    let _worker = std::thread::Builder::new()
        .name("uvs-audio".into())
        .spawn(move || {
            let mut player = match AudioPlayer::new(codec) {
                Ok(p) => p,
                Err(e) => {
                    warn!(error = %e, "AudioPlayer init failed");
                    return;
                }
            };
            loop {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok((payload, config)) => {
                        if let Err(e) = player.push_packet(&payload, config) {
                            debug!(error = %e, "Audio decode packet error");
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        player.check_device_health();
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            }
        });

    let mut hdr = [0u8; 12];
    while stream.read_exact(&mut hdr).await.is_ok() {
        if let FrameHeader::Packet(p) = FrameHeader::parse(&hdr) {
            let mut payload = vec![0u8; p.len as usize];
            if p.len > 0 && stream.read_exact(&mut payload).await.is_err() {
                break;
            }
            if tx.send((payload, p.config)).is_err() {
                break;
            }
        }
    }
}

/// Headless device benchmark: decodes `target_frames` frames via D3D11VA + offscreen D3D11 render.
pub async fn run_bench(adb: &AdbClient, opts: LaunchOptions, target_frames: usize) -> Result<()> {
    let dev = resolve_device(adb, opts.serial.as_deref()).await?;
    let with_audio = std::env::var("UVS_BENCH_AUDIO").is_ok();
    let mut transport = start_server_transport(adb, &dev.serial, &opts, with_audio).await?;
    let audio_task = transport.audio_stream.take().map(|(acodec, astream)| {
        tokio::spawn(async move {
            run_audio_pump(acodec, astream).await;
        })
    });

    if let Some(pkg) = &opts.package {
        let start_bytes = ControlMsg::StartApp(pkg.clone()).to_bytes();
        transport.control_stream.write_all(&start_bytes).await?;
        transport.control_stream.flush().await?;
    }

    let d3d = D3DContext::new()?;
    let adapter = d3d.adapter_name.clone();
    let mut decoder = VideoDecoder::new(transport.video_codec, Some(&d3d))?;
    let mut renderer =
        VideoRenderer::new_offscreen(d3d, transport.initial_width, transport.initial_height)?;

    let mut latencies_us = Vec::with_capacity(target_frames);
    let mut arrival_times = Vec::with_capacity(target_frames);
    let mut pts_list_us: Vec<u64> = Vec::with_capacity(target_frames);
    let mut pkt_sizes: Vec<usize> = Vec::with_capacity(target_frames);
    let mut key_frames = 0usize;
    let mut hw_frames = 0usize;
    let mut total_bytes = 0usize;
    let t_start = Instant::now();
    let mut hdr = [0u8; 12];
    let mut ctrl = transport.control_stream;
    let mut vstream = BufReader::with_capacity(64 * 1024, transport.video_stream);

    // Drive continuous 60 Hz touch-drag motion so Android actually renders 60 fps during bench.
    let w_u16 = transport.initial_width as u16;
    let h_u16 = transport.initial_height as u16;
    let cx = (transport.initial_width / 2) as i32;
    let drag_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut tick = 0u32;
        let mut interval = tokio::time::interval(Duration::from_millis(16));
        loop {
            interval.tick().await;
            let phase = (tick % 40) as f32 / 40.0;
            let dy = ((phase * std::f32::consts::TAU).sin() * 250.0) as i32;
            let y = ((h_u16 as i32) / 2 + dy).clamp(100, h_u16 as i32 - 100);
            let action = if tick == 0 {
                uvs_proto::MotionAction::Down
            } else {
                uvs_proto::MotionAction::Move
            };
            let msg = ControlMsg::InjectTouch {
                action,
                pointer_id: uvs_proto::POINTER_ID_MOUSE,
                position: uvs_proto::Position {
                    x: cx,
                    y,
                    screen_size: uvs_proto::ScreenSize {
                        width: w_u16,
                        height: h_u16,
                    },
                },
                pressure: 1.0,
                action_button: if tick == 0 {
                    uvs_proto::BUTTON_PRIMARY
                } else {
                    0
                },
                buttons: uvs_proto::BUTTON_PRIMARY,
            }
            .to_bytes();
            if ctrl.write_all(&msg).await.is_err() {
                break;
            }
            tick = tick.wrapping_add(1);
        }
    });

    while latencies_us.len() < target_frames {
        match tokio::time::timeout(Duration::from_secs(3), vstream.read_exact(&mut hdr)).await {
            Ok(Ok(_)) => {
                let recv_at = Instant::now();
                match FrameHeader::parse(&hdr) {
                    FrameHeader::Session(s) => {
                        info!(w = s.width, h = s.height, "Bench session update");
                    }
                    FrameHeader::Packet(p) => {
                        let mut payload = vec![0u8; p.len as usize];
                        if p.len > 0 {
                            vstream.read_exact(&mut payload).await?;
                        }
                        total_bytes += payload.len();
                        if p.key_frame {
                            key_frames += 1;
                        }
                        let frames = decoder.decode_packet(&payload, p.config, p.pts_us)?;
                        for f in &frames {
                            if matches!(f, DecodedFrame::D3D11 { .. }) {
                                hw_frames += 1;
                            }
                            renderer.render(f)?;
                            latencies_us.push(recv_at.elapsed().as_micros() as u64);
                            arrival_times.push(recv_at);
                            if let Some(pts) = p.pts_us {
                                pts_list_us.push(pts);
                            }
                            pkt_sizes.push(payload.len());
                            if latencies_us.len() >= target_frames {
                                break;
                            }
                        }
                    }
                }
            }
            Ok(Err(e)) => {
                warn!(error = %e, "Video stream ended early during bench");
                break;
            }
            Err(_) => {
                warn!("Bench read timeout after {} frames", latencies_us.len());
                break;
            }
        }
    }
    drag_task.abort();
    if let Some(t) = audio_task {
        t.abort();
    }

    let steady_fps = if arrival_times.len() > 20 {
        let mid = arrival_times.len() / 3;
        let span = arrival_times
            .last()
            .unwrap()
            .duration_since(arrival_times[mid])
            .as_secs_f64()
            .max(0.001);
        (arrival_times.len() - 1 - mid) as f64 / span
    } else {
        0.0
    };
    let pts_steady_fps = if pts_list_us.len() > 20 {
        let mid = pts_list_us.len() / 3;
        let span = (pts_list_us.last().unwrap().saturating_sub(pts_list_us[mid])) as f64 / 1e6;
        if span > 0.001 {
            (pts_list_us.len() - 1 - mid) as f64 / span
        } else {
            0.0
        }
    } else {
        0.0
    };
    let mut deltas_ms: Vec<f64> = arrival_times
        .windows(2)
        .map(|w| w[1].duration_since(w[0]).as_secs_f64() * 1000.0)
        .collect();
    let mut pts_deltas_ms: Vec<f64> = pts_list_us
        .windows(2)
        .map(|w| w[1].saturating_sub(w[0]) as f64 / 1000.0)
        .collect();
    // Skip first 20 frames (initial app start settle) for steady-state gap analysis
    let skip = (deltas_ms.len() / 5).min(30);
    let mut steady_arr = deltas_ms[skip..].to_vec();
    let mut steady_pts = if pts_deltas_ms.len() > skip {
        pts_deltas_ms[skip..].to_vec()
    } else {
        pts_deltas_ms.clone()
    };
    deltas_ms.sort_by(|a, b| a.total_cmp(b));
    pts_deltas_ms.sort_by(|a, b| a.total_cmp(b));
    steady_arr.sort_by(|a, b| a.total_cmp(b));
    steady_pts.sort_by(|a, b| a.total_cmp(b));
    let spct = |v: &[f64], p: f64| -> f64 {
        if v.is_empty() {
            0.0
        } else {
            v[(((v.len() - 1) as f64) * p).round() as usize]
        }
    };
    let max_pkt_kb = pkt_sizes.iter().copied().max().unwrap_or(0) as f64 / 1024.0;
    let avg_pkt_kb = if pkt_sizes.is_empty() {
        0.0
    } else {
        (pkt_sizes.iter().sum::<usize>() as f64 / pkt_sizes.len() as f64) / 1024.0
    };

    let elapsed = t_start.elapsed().as_secs_f64().max(0.001);
    let avg_luma = renderer.readback_offscreen_luma_avg().unwrap_or(0.0);
    transport.shell_task.abort();
    if transport.local_port != 0 {
        let _ = adb.kill_forward(&dev.serial, transport.local_port).await;
    }

    latencies_us.sort_unstable();
    let pct = |p: f64| -> f64 {
        if latencies_us.is_empty() {
            return 0.0;
        }
        let idx = (((latencies_us.len() - 1) as f64) * p).round() as usize;
        latencies_us[idx] as f64 / 1000.0
    };

    // Simulate the Smooth Video PTS pacer over the recorded (arrival, pts) trace to measure
    // real paced 1% low FPS on this wireless link.
    let mut paced_deltas_ms: Vec<f64> = Vec::new();
    if arrival_times.len() == pts_list_us.len() && arrival_times.len() > skip + 5 {
        let mut anchor_pts = pts_list_us[skip];
        let mut prev_pts = anchor_pts;
        let mut prev_present_ms = arrival_times[skip]
            .duration_since(arrival_times[0])
            .as_secs_f64()
            * 1000.0;
        let mut anchor_wall_ms = prev_present_ms;
        for (&arr, &pts) in arrival_times[skip + 1..]
            .iter()
            .zip(pts_list_us[skip + 1..].iter())
        {
            let arr_ms = arr.duration_since(arrival_times[0]).as_secs_f64() * 1000.0;
            let pts_jump = pts.saturating_sub(prev_pts);
            let present_ms = if pts_jump == 0 || pts_jump > 180_000 || pts < anchor_pts {
                anchor_wall_ms = arr_ms;
                anchor_pts = pts;
                arr_ms
            } else {
                let ideal = anchor_wall_ms + (pts - anchor_pts) as f64 / 1000.0;
                if arr_ms > ideal + 4.0 {
                    anchor_wall_ms += (arr_ms - ideal).min(55.0);
                    arr_ms
                } else if ideal > arr_ms {
                    arr_ms + (ideal - arr_ms).min(55.0)
                } else {
                    arr_ms
                }
            };
            let present_ms = present_ms.max(prev_present_ms + 0.5);
            paced_deltas_ms.push(present_ms - prev_present_ms);
            prev_present_ms = present_ms;
            prev_pts = pts;
        }
        paced_deltas_ms.sort_by(|a, b| a.total_cmp(b));
    }

    let raw_1pct = {
        let p99 = spct(&steady_arr, 0.99);
        if p99 > 0.1 { 1000.0 / p99 } else { 0.0 }
    };
    let paced_1pct = {
        let p99 = spct(&paced_deltas_ms, 0.99);
        if p99 > 0.1 { 1000.0 / p99 } else { 0.0 }
    };

    let n = latencies_us.len();
    println!("=== UnstableVS Benchmark Report ===");
    println!(
        "Device         : {} ({}) | audio={with_audio}",
        transport.device_name, dev.serial
    );
    println!("GPU adapter    : {adapter}");
    println!(
        "Video          : {:?} {}x{} | keyframes={key_frames} | pkt avg={avg_pkt_kb:.1}KB max={max_pkt_kb:.1}KB",
        transport.video_codec, transport.initial_width, transport.initial_height
    );
    println!("Frames decoded : {n} / {target_frames} (D3D11VA HW: {hw_frames})");
    println!(
        "Avg / SteadyFPS: {:.1} fps / arr {:.1} fps / pts {:.1} fps (active drag)",
        n as f64 / elapsed,
        steady_fps,
        pts_steady_fps
    );
    println!(
        "Arrival delta  : p50 = {:.1} ms | p95 = {:.1} ms | p99 = {:.1} ms (raw 1% low = {:.1} fps)",
        spct(&steady_arr, 0.50),
        spct(&steady_arr, 0.95),
        spct(&steady_arr, 0.99),
        raw_1pct
    );
    println!(
        "PTS-Paced out  : p50 = {:.1} ms | p95 = {:.1} ms | p99 = {:.1} ms (1% low = {:.1} fps)",
        spct(&paced_deltas_ms, 0.50),
        spct(&paced_deltas_ms, 0.95),
        spct(&paced_deltas_ms, 0.99),
        paced_1pct
    );
    println!(
        "Encoder PTS dt : p50 = {:.1} ms | p95 = {:.1} ms | max = {:.1} ms (steady)",
        spct(&steady_pts, 0.50),
        spct(&steady_pts, 0.95),
        spct(&steady_pts, 1.0)
    );
    println!(
        "Avg bitrate    : {:.0} kbps",
        (total_bytes as f64 * 8.0) / (elapsed * 1000.0)
    );
    println!(
        "Recv->Render   : p50 = {:.2} ms | p95 = {:.2} ms | p99 = {:.2} ms",
        pct(0.50),
        pct(0.95),
        pct(0.99)
    );
    println!("Last frame luma: {avg_luma:.1} (non-zero proves non-black output)");

    Ok(())
}
