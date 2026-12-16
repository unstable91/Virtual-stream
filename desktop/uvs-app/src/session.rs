//! End-to-end virtual-display app session orchestration:
//! server jar deployment, ADB forwarding, `app_process` lifecycle, media streaming,
//! control forwarding, bench mode, and auto-reconnect.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use rand::RngExt;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};
use uvs_adb::discovery::{DiscoveryHandle, ServiceKind};
use uvs_adb::protocol::ShellPacket;
use uvs_adb::{AdbClient, DeviceInfo, DeviceState};
use uvs_media::{AudioPlayer, D3DContext, DecodedFrame, VideoDecoder, VideoRenderer};
use uvs_proto::device_msg::parse_device_msg;
use uvs_proto::media::{CodecId, DEVICE_NAME_FIELD_LEN, FrameHeader, parse_device_name};
use uvs_proto::server_args::{ServerArgs, VideoCodecArg, align16};
use uvs_proto::{ControlMsg, DeviceMsg, socket_name};
use uvs_win::{WindowConfig, WindowEvent, WindowHandle, WindowManager};

const REMOTE_SERVER_PATH: &str = "/data/local/tmp/uvs-server.jar";
const REMOTE_HASH_PATH: &str = "/data/local/tmp/uvs-server.sha256";

/// Embedded `uvs-server.jar` built from `android/server/`.
pub const SERVER_JAR_BYTES: &[u8] = include_bytes!("../assets/uvs-server.jar");

pub fn server_jar_sha256() -> String {
    let mut hasher = Sha256::new();
    hasher.update(SERVER_JAR_BYTES);
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub serial: Option<String>,
    pub package: String,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub codec: VideoCodecArg,
    pub bit_rate: u32,
    pub max_fps: u32,
    pub video_encoder: Option<String>,
    pub audio: bool,
    pub flex_display: bool,
    pub turn_screen_off: bool,
    pub debug_hud: bool,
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
            // Also verify the jar itself is still present (scrcpy cleanup=true unlinks it on start).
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

/// Resolve an online ADB device serial, attempting mDNS auto-connect if no device is online yet.
pub async fn resolve_device(adb: &AdbClient, requested: Option<&str>) -> Result<DeviceInfo> {
    adb.ensure_server().await?;
    let devices = adb.list_devices().await?;
    if let Some(dev) = pick_online_device(&devices, requested) {
        return Ok(dev);
    }

    // Try auto-connecting via mDNS `_adb-tls-connect._tcp` for up to 5 seconds.
    info!("No matching online ADB device yet; scanning mDNS for wireless debugging...");
    if let Ok(mut disc) = DiscoveryHandle::start() {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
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

    // Fallback: ask `adb mdns services` in case port 5353 was contended on Windows.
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

    bail!(
        "No online Android device found. Pair via `unstablevs pair` or connect over USB/Wireless debugging."
    )
}

fn pick_online_device(devices: &[DeviceInfo], requested: Option<&str>) -> Option<DeviceInfo> {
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

/// Run a one-shot server info command (`list_apps=true` or `list_encoders=true`).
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

/// Connected server transport handles for one streaming attempt.
struct ActiveTransport {
    local_port: u16,
    device_name: String,
    video_codec: CodecId,
    initial_width: u32,
    initial_height: u32,
    video_stream: TcpStream,
    audio_stream: Option<(CodecId, TcpStream)>,
    control_stream: TcpStream,
    shell_task: tokio::task::JoinHandle<()>,
}

async fn start_server_transport(
    adb: &AdbClient,
    serial: &str,
    opts: &LaunchOptions,
    with_audio: bool,
) -> Result<ActiveTransport> {
    ensure_server_deployed(adb, serial).await?;

    let mut rng = rand::rng();
    let scid: u32 = rng.random_range(1..0x7fff_ffff);
    let remote = format!("localabstract:{}", socket_name(Some(scid)));
    let local_port = adb
        .forward_ephemeral(serial, &remote)
        .await
        .context("adb forward")?;
    debug!(serial, local_port, %remote, "Established ADB forward");

    let mut sargs = ServerArgs::for_virtual_app(scid, opts.width, opts.height, opts.dpi);
    sargs.video_codec = opts.codec;
    sargs.video_bit_rate = opts.bit_rate;
    sargs.max_fps = Some(opts.max_fps);
    sargs.video_encoder = opts.video_encoder.clone();
    sargs.audio = with_audio;
    sargs.flex_display = opts.flex_display;
    // Keep the jar on disk between reconnects so we don't re-push 734 KB every reconnect.
    sargs.cleanup = false;

    let cmd = format!(
        "CLASSPATH={REMOTE_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {}",
        sargs.to_args().join(" ")
    );
    let mut shell = adb.shell_spawn(serial, &cmd).await?;

    // Pipe server stdout/stderr to logs in the background.
    let shell_task = tokio::spawn(async move {
        while let Ok(Some(pkt)) = shell.read_packet().await {
            match pkt {
                ShellPacket::Stdout(b) => {
                    let s = String::from_utf8_lossy(&b);
                    for line in s.lines() {
                        if !line.trim().is_empty() {
                            info!(target: "uvs_server", "{line}");
                        }
                    }
                }
                ShellPacket::Stderr(b) => {
                    let s = String::from_utf8_lossy(&b);
                    for line in s.lines() {
                        if !line.trim().is_empty() {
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

    // Connect video socket with retry: the server takes ~150-400 ms to bind its LocalServerSocket.
    // On tunnel_forward=true, adb accepts TCP immediately and closes if the Android socket isn't ready;
    // the 1-byte dummy handshake proves the Android server actually accepted us!
    let addr = format!("127.0.0.1:{local_port}");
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
                        let _ = adb.kill_forward(serial, local_port).await;
                        shell_task.abort();
                        bail!("Timed out waiting for uvs-server video handshake on {addr}");
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut video_stream = video_stream.ok_or_else(|| anyhow!("Failed to connect video socket"))?;

    // Connect audio socket (if requested) and control socket in exact server accept() order
    // BEFORE reading any metadata: DesktopConnection.open() blocks in accept() for all enabled
    // sockets before Server starts writing device/codec metadata!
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

    // Now that all sockets are accepted, read 64-byte device name + 4-byte video codec id.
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
        let _ = adb.kill_forward(serial, local_port).await;
        shell_task.abort();
        bail!("Server aborted video stream ({video_codec:?})");
    }

    // Read audio codec id (written by the server's audio thread after DesktopConnection.open()).
    let audio_stream = if let Some(mut s) = raw_audio_stream {
        let mut codec_buf = [0u8; 4];
        match tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut codec_buf)).await {
            Ok(Ok(_)) => match CodecId::from_be_bytes(codec_buf)? {
                CodecId::Disabled => {
                    warn!(
                        "Device disabled audio stream (capture unavailable); continuing video-only"
                    );
                    None
                }
                CodecId::ConfigError => {
                    warn!("Device reported audio config error; continuing video-only");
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

    // Read initial 12-byte session header to get actual negotiated video dimensions.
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
        video_stream,
        audio_stream,
        control_stream,
        shell_task,
    })
}

enum RenderMsg {
    Frame {
        frame: DecodedFrame,
        received_at: Instant,
        decode_us: u64,
        bytes: usize,
    },
    Resize {
        width: u32,
        height: u32,
    },
    Stop,
}

/// Interactive single-app virtual-display session with native Win32 window and auto-reconnect.
pub async fn run_interactive_launch(adb: &AdbClient, opts: LaunchOptions) -> Result<()> {
    let d3d = D3DContext::new().context("init shared D3D11 context")?;
    let win_mgr = WindowManager::spawn().context("start Win32 window thread")?;

    let mut dev = resolve_device(adb, opts.serial.as_deref()).await?;
    let mut transport = start_server_transport(adb, &dev.serial, &opts, opts.audio).await?;

    // Create the Win32 window once; it persists across automatic reconnects.
    let base_title = format!("{} — {} (UnstableVS)", opts.package, transport.device_name);
    let win = Arc::new(win_mgr.create_window(WindowConfig {
        title: base_title.clone(),
        aumid: format!("UnstableVS.App.{}", opts.package),
        video_width: transport.initial_width,
        video_height: transport.initial_height,
        flex_display: opts.flex_display,
    })?);

    // Bridge Win32 events (crossbeam) into a tokio channel shared across reconnects.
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

    // Spawn the dedicated renderer thread owning the DXGI swapchain for this HWND.
    let (render_tx, render_rx) = bounded::<RenderMsg>(4);
    let render_win = win.clone();
    let hud_enabled = opts.debug_hud;
    let hud_base_title = base_title.clone();
    let init_size = win.initial_client_size;
    let hwnd = win.hwnd;
    let d3d_render = d3d.clone();
    let render_thread = std::thread::Builder::new()
        .name("uvs-render".into())
        .spawn(move || {
            run_render_loop(
                d3d_render,
                hwnd,
                init_size.0,
                init_size.1,
                render_rx,
                render_win,
                hud_enabled,
                hud_base_title,
            );
        })?;

    loop {
        let active_serial = dev.serial.clone();
        let local_port = transport.local_port;
        let shell_task = transport.shell_task;

        // Send initial StartApp (and optional turn-screen-off) over control socket.
        let (mut ctrl_read, mut ctrl_write) = transport.control_stream.into_split();
        let start_bytes = ControlMsg::StartApp(opts.package.clone()).to_bytes();
        ctrl_write.write_all(&start_bytes).await?;
        if opts.turn_screen_off {
            let off = ControlMsg::SetDisplayPower { on: false }.to_bytes();
            ctrl_write.write_all(&off).await?;
        }
        ctrl_write.flush().await?;

        // Audio pump task (if audio active).
        let audio_task = transport.audio_stream.map(|(acodec, astream)| {
            tokio::spawn(async move {
                run_audio_pump(acodec, astream).await;
            })
        });

        // Device-message reader task (logs clipboard / ack messages in M1).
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
                                    debug!(len = text.len(), "Device clipboard update received");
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

        // Video read + decode loop in a dedicated blocking task.
        let vcodec = transport.video_codec;
        let d3d_dec = d3d.clone();
        let rtx = render_tx.clone();
        let vwin = win.clone();
        let video_task = tokio::spawn(async move {
            run_video_pump(vcodec, d3d_dec, transport.video_stream, rtx, vwin).await
        });

        // Forward Win32 input & resize events until either window closes or video stream drops.
        let mut video_task = video_task;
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
                    match ev {
                        None | Some(WindowEvent::Closed) => break true,
                        Some(WindowEvent::Resized { width, height }) => {
                            let _ = render_tx.try_send(RenderMsg::Resize { width, height });
                        }
                        Some(WindowEvent::FlexResize { width, height }) => {
                            let bytes = ControlMsg::ResizeDisplay { width, height }.to_bytes();
                            if ctrl_write.write_all(&bytes).await.is_err() {
                                break false;
                            }
                        }
                        Some(WindowEvent::Control(msg)) => {
                            let bytes = msg.to_bytes();
                            if ctrl_write.write_all(&bytes).await.is_err() {
                                break false;
                            }
                        }
                    }
                }
            }
        };

        // Clean up this transport attempt.
        dev_msg_task.abort();
        if let Some(t) = audio_task {
            t.abort();
        }
        shell_task.abort();
        let _ = adb.kill_forward(&active_serial, local_port).await;

        if user_closed || closed_flag.load(Ordering::SeqCst) {
            break;
        }

        // Auto-reconnect loop with backoff (1s -> 10s cap).
        win.set_title(format!("{} — Reconnecting...", opts.package));
        let mut delay = Duration::from_secs(1);
        let reconnected = loop {
            if closed_flag.load(Ordering::SeqCst) {
                break None;
            }
            // Drain any pending window close/resize while reconnecting.
            while let Ok(ev) = ui_rx.try_recv() {
                match ev {
                    WindowEvent::Closed => {
                        closed_flag.store(true, Ordering::SeqCst);
                    }
                    WindowEvent::Resized { width, height } => {
                        let _ = render_tx.try_send(RenderMsg::Resize { width, height });
                    }
                    _ => {}
                }
            }
            if closed_flag.load(Ordering::SeqCst) {
                break None;
            }

            if let Ok(new_dev) = resolve_device(adb, opts.serial.as_deref()).await
                && let Ok(new_tr) =
                    start_server_transport(adb, &new_dev.serial, &opts, opts.audio).await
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
    win_mgr.shutdown();
    Ok(())
}

async fn run_video_pump(
    codec: CodecId,
    d3d: D3DContext,
    mut stream: TcpStream,
    render_tx: Sender<RenderMsg>,
    win: Arc<WindowHandle>,
) -> Result<()> {
    // Packet channel into a dedicated decoder OS thread so FFmpeg never blocks Tokio workers.
    let (pkt_tx, pkt_rx) = bounded::<(Vec<u8>, bool, Option<u64>, Instant)>(16);
    let dec_thread = std::thread::Builder::new()
        .name("uvs-decode".into())
        .spawn(move || -> Result<()> {
            let mut decoder = VideoDecoder::new(codec, Some(&d3d))?;
            while let Ok((payload, config, pts, recv_at)) = pkt_rx.recv() {
                let len = payload.len();
                let t0 = Instant::now();
                let frames = decoder.decode_packet(&payload, config, pts)?;
                let decode_us = t0.elapsed().as_micros() as u64;
                for frame in frames {
                    let _ = render_tx.send(RenderMsg::Frame {
                        frame,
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
        stream.read_exact(&mut hdr).await?;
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
                let mut payload = vec![0u8; p.len as usize];
                if p.len > 0 {
                    stream.read_exact(&mut payload).await?;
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
    rx: Receiver<RenderMsg>,
    win: Arc<WindowHandle>,
    hud_enabled: bool,
    base_title: String,
) {
    let mut renderer = match VideoRenderer::for_hwnd(d3d, hwnd, init_w, init_h) {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "Failed to create D3D11 swapchain renderer");
            return;
        }
    };

    let mut last_hud = Instant::now();
    let mut frames_in_window = 0u64;
    let mut bytes_in_window = 0usize;

    while let Ok(msg) = rx.recv() {
        match msg {
            RenderMsg::Stop => break,
            RenderMsg::Resize { width, height } => {
                if let Err(e) = renderer.resize(width, height) {
                    warn!(error = %e, "Swapchain resize failed");
                }
            }
            RenderMsg::Frame {
                frame,
                received_at,
                decode_us,
                bytes,
            } => {
                let hw_tag = match &frame {
                    DecodedFrame::D3D11 { .. } => "D3D11VA",
                    DecodedFrame::SoftwareNv12 { .. } => "SW",
                };
                if let Err(e) = renderer.render(&frame) {
                    warn!(error = %e, "Render error");
                    continue;
                }
                frames_in_window += 1;
                bytes_in_window += bytes;
                if hud_enabled && last_hud.elapsed() >= Duration::from_millis(500) {
                    let secs = last_hud.elapsed().as_secs_f64().max(0.001);
                    let fps = frames_in_window as f64 / secs;
                    let kbps = (bytes_in_window as f64 * 8.0) / (secs * 1000.0);
                    let st = renderer.stats();
                    let total_ms = received_at.elapsed().as_secs_f64() * 1000.0;
                    win.set_title(format!(
                        "{base_title} | {hw_tag} {}x{} | {fps:.1} fps | dec {:.2}ms / tot {:.2}ms | {kbps:.0} kbps",
                        st.video_width,
                        st.video_height,
                        decode_us as f64 / 1000.0,
                        total_ms,
                    ));
                    frames_in_window = 0;
                    bytes_in_window = 0;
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
            while let Ok((payload, config)) = rx.recv() {
                if let Err(e) = player.push_packet(&payload, config) {
                    debug!(error = %e, "Audio decode packet error");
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

/// Headless device benchmark: decodes `target_frames` frames via D3D11VA + offscreen D3D11 render
/// and reports p50/p95/p99 latency, FPS, HW/SW count, and bitrate.
pub async fn run_bench(adb: &AdbClient, opts: LaunchOptions, target_frames: usize) -> Result<()> {
    let dev = resolve_device(adb, opts.serial.as_deref()).await?;
    let mut transport = start_server_transport(adb, &dev.serial, &opts, false).await?;

    // Start the requested app on the virtual display.
    let start_bytes = ControlMsg::StartApp(opts.package.clone()).to_bytes();
    transport.control_stream.write_all(&start_bytes).await?;
    transport.control_stream.flush().await?;

    let d3d = D3DContext::new()?;
    let adapter = d3d.adapter_name.clone();
    let mut decoder = VideoDecoder::new(transport.video_codec, Some(&d3d))?;
    let mut renderer =
        VideoRenderer::new_offscreen(d3d, transport.initial_width, transport.initial_height)?;

    let mut latencies_us = Vec::with_capacity(target_frames);
    let mut hw_frames = 0usize;
    let mut total_bytes = 0usize;
    let t_start = Instant::now();
    let mut hdr = [0u8; 12];

    // Send occasional tiny pointer moves if the UI is completely static so MediaCodec keeps emitting frames.
    let mut idle_ticks = 0u32;
    let mut ctrl = transport.control_stream;
    let mut vstream = transport.video_stream;

    while latencies_us.len() < target_frames {
        match tokio::time::timeout(Duration::from_millis(500), vstream.read_exact(&mut hdr)).await {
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
                        let frames = decoder.decode_packet(&payload, p.config, p.pts_us)?;
                        for f in &frames {
                            if matches!(f, DecodedFrame::D3D11 { .. }) {
                                hw_frames += 1;
                            }
                            renderer.render(f)?;
                            latencies_us.push(recv_at.elapsed().as_micros() as u64);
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
                idle_ticks += 1;
                if idle_ticks > 20 {
                    warn!(
                        "Stream stalled with static UI after {} frames",
                        latencies_us.len()
                    );
                    break;
                }
                // Gentle vertical scroll nudge to keep UI animating during benchmark.
                let scroll = ControlMsg::InjectScroll {
                    position: uvs_proto::Position {
                        x: (transport.initial_width / 2) as i32,
                        y: (transport.initial_height / 2) as i32,
                        screen_size: uvs_proto::ScreenSize {
                            width: transport.initial_width as u16,
                            height: transport.initial_height as u16,
                        },
                    },
                    hscroll: 0.0,
                    vscroll: if idle_ticks.is_multiple_of(2) {
                        -2.0
                    } else {
                        2.0
                    },
                    buttons: 0,
                }
                .to_bytes();
                let _ = ctrl.write_all(&scroll).await;
            }
        }
    }

    let elapsed = t_start.elapsed().as_secs_f64().max(0.001);
    let avg_luma = renderer.readback_offscreen_luma_avg().unwrap_or(0.0);
    transport.shell_task.abort();
    let _ = adb.kill_forward(&dev.serial, transport.local_port).await;

    latencies_us.sort_unstable();
    let pct = |p: f64| -> f64 {
        if latencies_us.is_empty() {
            return 0.0;
        }
        let idx = (((latencies_us.len() - 1) as f64) * p).round() as usize;
        latencies_us[idx] as f64 / 1000.0
    };

    let n = latencies_us.len();
    println!("=== UnstableVS Benchmark Report ===");
    println!(
        "Device         : {} ({})",
        transport.device_name, dev.serial
    );
    println!("GPU adapter    : {adapter}");
    println!(
        "Video          : {:?} {}x{}",
        transport.video_codec, transport.initial_width, transport.initial_height
    );
    println!("Frames decoded : {n} / {target_frames} (D3D11VA HW: {hw_frames})");
    println!("Avg FPS        : {:.1}", n as f64 / elapsed);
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
