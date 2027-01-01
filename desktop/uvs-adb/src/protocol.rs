//! ADB host-protocol framing, device tracking, forwarding, and `shell,v2` execution.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::AdbError;
use crate::downloader::managed_platform_tools_dir;
use crate::sync;

pub const DEFAULT_ADB_ADDR: &str = "127.0.0.1:5037";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Writable working directory for spawned `adb.exe` subprocesses.
/// Essential for Microsoft Store MSIX packages where the app install directory is read-only.
pub fn writable_adb_workdir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("UnstableVS");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn adb_cmd(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.current_dir(writable_adb_workdir());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    Device,
    Offline,
    Unauthorized,
    Authorizing,
    Other(String),
}

impl DeviceState {
    pub fn parse(s: &str) -> Self {
        match s {
            "device" => Self::Device,
            "offline" => Self::Offline,
            "unauthorized" => Self::Unauthorized,
            "authorizing" => Self::Authorizing,
            other => Self::Other(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub serial: String,
    pub state: DeviceState,
    pub model: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
}

impl DeviceInfo {
    pub fn is_wireless(&self) -> bool {
        self.serial.contains(':') || self.serial.contains("_adb-tls-connect")
    }
}

#[derive(Debug, Clone)]
pub struct ShellOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

/// Live handle to a long-running `shell,v2,raw:` process (such as `uvs-server.jar`).
pub struct ShellStream {
    stream: TcpStream,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellPacket {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit(i32),
}

impl ShellStream {
    /// Read the next `shell,v2` packet (`id: u8`, `len: u32 LE`, `payload`).
    pub async fn read_packet(&mut self) -> Result<Option<ShellPacket>, AdbError> {
        let mut hdr = [0u8; 5];
        match self.stream.read_exact(&mut hdr).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let id = hdr[0];
        let len = u32::from_le_bytes(hdr[1..5].try_into().unwrap()) as usize;
        let mut payload = vec![0u8; len];
        if len > 0 {
            self.stream.read_exact(&mut payload).await?;
        }
        match id {
            1 => Ok(Some(ShellPacket::Stdout(payload))),
            2 => Ok(Some(ShellPacket::Stderr(payload))),
            3 => {
                let code = payload.first().copied().unwrap_or(0) as i32;
                Ok(Some(ShellPacket::Exit(code)))
            }
            _ => Ok(Some(ShellPacket::Stdout(Vec::new()))),
        }
    }

    pub async fn shutdown(mut self) {
        let _ = self.stream.shutdown().await;
    }
}

/// Client talking to the local ADB daemon (`127.0.0.1:5037`).
#[derive(Debug, Clone)]
pub struct AdbClient {
    addr: String,
    adb_bin: Arc<RwLock<Option<PathBuf>>>,
}

impl Default for AdbClient {
    fn default() -> Self {
        Self::new()
    }
}

impl AdbClient {
    pub fn new() -> Self {
        Self {
            addr: DEFAULT_ADB_ADDR.to_string(),
            adb_bin: Arc::new(RwLock::new(find_adb_binary())),
        }
    }

    pub fn with_addr(addr: impl Into<String>) -> Self {
        Self {
            addr: addr.into(),
            adb_bin: Arc::new(RwLock::new(find_adb_binary())),
        }
    }

    /// Explicitly point this client at a user-selected or freshly downloaded `adb.exe`.
    pub fn set_adb_binary(&self, path: Option<PathBuf>) {
        *self.adb_bin.write() = path.filter(|p| p.is_file());
    }

    /// Re-scan standard locations (managed `%LOCALAPPDATA%`, exe dir, SDK, `PATH`) for `adb.exe`.
    pub fn refresh_adb_binary(&self) -> Option<PathBuf> {
        let found = find_adb_binary();
        *self.adb_bin.write() = found.clone();
        found
    }

    /// Return the currently resolved `adb.exe` path if present (re-probing if previously missing).
    pub fn resolved_adb_path(&self) -> Option<PathBuf> {
        if let Some(p) = self.adb_bin.read().clone()
            && p.is_file()
        {
            return Some(p);
        }
        self.refresh_adb_binary()
    }

    pub fn is_adb_available(&self) -> bool {
        self.resolved_adb_path().is_some()
    }

    pub fn adb_binary(&self) -> Result<PathBuf, AdbError> {
        self.resolved_adb_path().ok_or(AdbError::AdbBinaryNotFound)
    }

    /// Connect to the ADB daemon, automatically starting it with `adb start-server` if needed.
    pub async fn ensure_server(&self) -> Result<(), AdbError> {
        if TcpStream::connect(&self.addr).await.is_ok() {
            return Ok(());
        }
        info!(
            "ADB daemon not reachable on {}, starting server...",
            self.addr
        );
        let bin = self.adb_binary()?;
        let out = adb_cmd(&bin)
            .arg("start-server")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(AdbError::CommandFailed(format!(
                "adb start-server failed: {}",
                err.trim()
            )));
        }
        for _ in 0..20 {
            if TcpStream::connect(&self.addr).await.is_ok() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(AdbError::Protocol(format!(
            "ADB server still unreachable on {}",
            self.addr
        )))
    }

    async fn open_stream(&self) -> Result<TcpStream, AdbError> {
        match TcpStream::connect(&self.addr).await {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                Ok(s)
            }
            Err(_) => {
                self.ensure_server().await?;
                let s = TcpStream::connect(&self.addr).await?;
                let _ = s.set_nodelay(true);
                Ok(s)
            }
        }
    }

    pub async fn host_version(&self) -> Result<u32, AdbError> {
        let mut s = self.open_stream().await?;
        send_request(&mut s, "host:version").await?;
        let resp = read_length_prefixed_string(&mut s).await?;
        u32::from_str_radix(resp.trim(), 16)
            .map_err(|e| AdbError::Protocol(format!("invalid host:version '{resp}': {e}")))
    }

    pub async fn list_devices(&self) -> Result<Vec<DeviceInfo>, AdbError> {
        let mut s = self.open_stream().await?;
        send_request(&mut s, "host:devices-l").await?;
        let body = read_length_prefixed_string(&mut s).await?;
        Ok(parse_devices_l(&body))
    }

    /// Stream live snapshots from `host:track-devices-l` into `tx`.
    pub async fn track_devices(
        &self,
        tx: tokio::sync::mpsc::Sender<Vec<DeviceInfo>>,
    ) -> Result<(), AdbError> {
        let mut s = self.open_stream().await?;
        send_request(&mut s, "host:track-devices-l").await?;
        loop {
            let body = read_length_prefixed_string(&mut s).await?;
            let devices = parse_devices_l(&body);
            if tx.send(devices).await.is_err() {
                return Ok(());
            }
        }
    }

    /// Ask the ADB daemon to connect to a wireless debugging or TCP/IP 5555 endpoint (`ip:port`).
    pub async fn connect_wireless(&self, target: &str) -> Result<String, AdbError> {
        let bin = self.adb_binary()?;
        let out = adb_cmd(&bin)
            .args(["connect", target])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success()
            && (stdout.contains("connected to") || stdout.contains("already connected"))
        {
            Ok(stdout)
        } else {
            Err(AdbError::CommandFailed(format!(
                "adb connect {target}: {stdout} {stderr}"
            )))
        }
    }

    /// Disconnect a wireless ADB endpoint (`ip:port`).
    pub async fn disconnect_wireless(&self, target: &str) -> Result<(), AdbError> {
        let bin = self.adb_binary()?;
        let _ = adb_cmd(&bin)
            .args(["disconnect", target])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;
        Ok(())
    }

    /// Switch `adbd` on `serial` (typically USB) to listen on TCP port `port` (default 5555)
    /// across all interfaces including mobile hotspot (`ap0`) and Wi-Fi (`wlan0`).
    pub async fn enable_tcpip(&self, serial: &str, port: u16) -> Result<String, AdbError> {
        let mut s = self.open_transport(serial).await?;
        send_request(&mut s, &format!("tcpip:{port}")).await?;
        let mut buf = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), s.read_to_end(&mut buf)).await;
        Ok(String::from_utf8_lossy(&buf).trim().to_string())
    }

    /// Switch `adbd` on `serial` back to USB-only mode (closes TCP port 5555).
    pub async fn disable_tcpip_usb(&self, serial: &str) -> Result<String, AdbError> {
        let mut s = self.open_transport(serial).await?;
        send_request(&mut s, "usb:").await?;
        let mut buf = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), s.read_to_end(&mut buf)).await;
        Ok(String::from_utf8_lossy(&buf).trim().to_string())
    }

    /// Detect prioritized local IPv4 addresses on the phone (mobile hotspot `ap0`/`swlan0`
    /// and Wi-Fi `wlan0`), skipping loopback and cellular CGNAT interfaces (`ccmni*`/`rmnet*`).
    pub async fn detect_device_wireless_ips(
        &self,
        serial: &str,
    ) -> Result<Vec<(String, String)>, AdbError> {
        let out = self.shell_exec(serial, "ip -4 -o addr show").await?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(parse_ip_addr_show(&text))
    }

    /// Pair with an Android wireless debugging pairing endpoint (`ip:port` + 6-digit code).
    pub async fn pair_wireless(&self, target: &str, code: &str) -> Result<String, AdbError> {
        let bin = self.adb_binary()?;
        let out = adb_cmd(&bin)
            .args(["pair", target, code])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success() && stdout.to_lowercase().contains("successfully paired") {
            Ok(stdout)
        } else {
            Err(AdbError::CommandFailed(format!(
                "adb pair {target}: {stdout} {stderr}"
            )))
        }
    }

    /// Forward an ephemeral local TCP port (`tcp:0`) to `remote` (e.g. `localabstract:uvs_12345678`).
    /// Returns the assigned local TCP port.
    pub async fn forward_ephemeral(&self, serial: &str, remote: &str) -> Result<u16, AdbError> {
        let mut s = self.open_stream().await?;
        let req = format!("host-serial:{serial}:forward:tcp:0;{remote}");
        send_request(&mut s, &req).await?;
        // ADB sends a second OKAY for the forward command, then a length-prefixed port string.
        read_status(&mut s).await?;
        let port_str = read_length_prefixed_string(&mut s).await?;
        port_str
            .trim()
            .parse::<u16>()
            .map_err(|e| AdbError::Protocol(format!("invalid forwarded port '{port_str}': {e}")))
    }

    /// Remove a previously created local TCP forward.
    pub async fn kill_forward(&self, serial: &str, local_port: u16) -> Result<(), AdbError> {
        let mut s = self.open_stream().await?;
        let req = format!("host-serial:{serial}:killforward:tcp:{local_port}");
        send_request(&mut s, &req).await?;
        // Some adb versions send a second OKAY; tolerate EOF.
        let _ = read_status(&mut s).await;
        Ok(())
    }

    /// Open a transport-bound stream to `serial`.
    pub async fn open_transport(&self, serial: &str) -> Result<TcpStream, AdbError> {
        let mut s = self.open_stream().await?;
        send_request(&mut s, &format!("host:transport:{serial}")).await?;
        Ok(s)
    }

    /// Spawn a `shell,v2,raw:` command and return a streaming handle.
    pub async fn shell_spawn(&self, serial: &str, cmd: &str) -> Result<ShellStream, AdbError> {
        let mut s = self.open_transport(serial).await?;
        debug!(serial, cmd, "adb shell,v2,raw");
        send_request(&mut s, &format!("shell,v2,raw:{cmd}")).await?;
        Ok(ShellStream { stream: s })
    }

    /// Run a `shell,v2,raw:` command to completion and collect stdout, stderr, and exit code.
    pub async fn shell_exec(&self, serial: &str, cmd: &str) -> Result<ShellOutput, AdbError> {
        let mut stream = self.shell_spawn(serial, cmd).await?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut exit_code = 0;
        while let Some(pkt) = stream.read_packet().await? {
            match pkt {
                ShellPacket::Stdout(b) => stdout.extend_from_slice(&b),
                ShellPacket::Stderr(b) => stderr.extend_from_slice(&b),
                ShellPacket::Exit(c) => {
                    exit_code = c;
                    break;
                }
            }
        }
        Ok(ShellOutput {
            stdout,
            stderr,
            exit_code,
        })
    }

    /// Push raw bytes to `remote_path` on the device via ADB `sync:` protocol (mode `0o644`).
    pub async fn push_bytes(
        &self,
        serial: &str,
        remote_path: &str,
        data: &[u8],
    ) -> Result<(), AdbError> {
        let mut s = self.open_transport(serial).await?;
        send_request(&mut s, "sync:").await?;
        sync::send_file(&mut s, remote_path, 0o100644, data).await
    }

    /// Stream a local file to `remote_path` in 64 KiB chunks via ADB `sync:` protocol (`0o644`).
    pub async fn push_file<F>(
        &self,
        serial: &str,
        local_path: &Path,
        remote_path: &str,
        on_progress: F,
    ) -> Result<u64, AdbError>
    where
        F: FnMut(u64, u64),
    {
        let mut s = self.open_transport(serial).await?;
        send_request(&mut s, "sync:").await?;
        sync::send_file_streaming(&mut s, local_path, remote_path, 0o100644, on_progress).await
    }

    /// Query `adb mdns services` as a fallback when port 5353 is contended on Windows.
    pub async fn mdns_services_cli(&self) -> Result<Vec<(String, String, String)>, AdbError> {
        let bin = self.adb_binary()?;
        let out = adb_cmd(&bin)
            .args(["mdns", "services"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut res = Vec::new();
        for line in stdout.lines().skip(1) {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                res.push((
                    parts[0].to_string(),
                    parts[1].to_string(),
                    parts[2].to_string(),
                ));
            }
        }
        Ok(res)
    }
}

/// Format an ADB host request with its 4-hex-digit length prefix.
pub fn encode_request(payload: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(4 + payload.len());
    let header = format!("{:04x}", payload.len());
    buf.extend_from_slice(header.as_bytes());
    buf.extend_from_slice(payload.as_bytes());
    buf
}

pub async fn send_request(stream: &mut TcpStream, payload: &str) -> Result<(), AdbError> {
    let encoded = encode_request(payload);
    stream.write_all(&encoded).await?;
    read_status(stream).await
}

pub async fn read_status(stream: &mut TcpStream) -> Result<(), AdbError> {
    let mut status = [0u8; 4];
    stream.read_exact(&mut status).await?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let msg = read_length_prefixed_string(stream).await?;
            Err(AdbError::DaemonFail(msg))
        }
        other => Err(AdbError::Protocol(format!(
            "expected OKAY/FAIL, got {:?}",
            String::from_utf8_lossy(other)
        ))),
    }
}

pub async fn read_length_prefixed_string(stream: &mut TcpStream) -> Result<String, AdbError> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await?;
    let len_hex = std::str::from_utf8(&len_buf)
        .map_err(|_| AdbError::Protocol("non-UTF8 length prefix".into()))?;
    let len = usize::from_str_radix(len_hex, 16)
        .map_err(|_| AdbError::Protocol(format!("invalid hex length '{len_hex}'")))?;
    let mut data = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut data).await?;
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// Parse the output of `host:devices-l` / `host:track-devices-l`.
pub fn parse_devices_l(text: &str) -> Vec<DeviceInfo> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else { continue };
        let Some(state_str) = parts.next() else {
            continue;
        };
        let mut model = None;
        let mut device = None;
        let mut transport_id = None;
        for kv in parts {
            if let Some((k, v)) = kv.split_once(':') {
                match k {
                    "model" => model = Some(v.to_string()),
                    "device" => device = Some(v.to_string()),
                    "transport_id" => transport_id = Some(v.to_string()),
                    _ => {}
                }
            }
        }
        out.push(DeviceInfo {
            serial: serial.to_string(),
            state: DeviceState::parse(state_str),
            model,
            device,
            transport_id,
        });
    }
    out
}

/// Parse `ip -4 -o addr show` from Android, returning prioritized `(interface, ipv4)` pairs
/// (hotspot `ap0`/`swlan0`/`softap0`/`wlan1` first, then `wlan0`/`eth0`, skipping loopback & cellular).
pub fn parse_ip_addr_show(text: &str) -> Vec<(String, String)> {
    let mut found: Vec<(u8, String, String)> = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 || parts[2] != "inet" {
            continue;
        }
        let iface = parts[1].trim_end_matches(':');
        let ip = parts[3].split('/').next().unwrap_or("");
        if ip.is_empty() || ip.starts_with("127.") {
            continue;
        }
        if iface == "lo"
            || iface.starts_with("ccmni")
            || iface.starts_with("rmnet")
            || iface.starts_with("tun")
            || iface.starts_with("dummy")
            || iface.starts_with("p2p")
        {
            continue;
        }
        let prio = if iface.starts_with("ap")
            || iface.starts_with("swlan")
            || iface.starts_with("softap")
            || iface == "wlan1"
        {
            0
        } else if iface.starts_with("wlan") {
            1
        } else if iface.starts_with("rndis") || iface.starts_with("eth") {
            2
        } else {
            3
        };
        found.push((prio, iface.to_string(), ip.to_string()));
    }
    found.sort_by_key(|(p, _, _)| *p);
    found.into_iter().map(|(_, i, ip)| (i, ip)).collect()
}

/// Detect local IPv4 default gateway addresses on Windows (e.g., phone mobile hotspot IP).
pub async fn detect_windows_gateway_ips() -> Vec<String> {
    let mut cmd = Command::new("ipconfig");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let Ok(out) = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut gateways = Vec::new();
    for line in text.lines() {
        if line.contains("Default Gateway")
            && let Some((_, rhs)) = line.split_once(':')
        {
            let ip = rhs.trim();
            if ip.parse::<std::net::Ipv4Addr>().is_ok() && !gateways.iter().any(|g| g == ip) {
                gateways.push(ip.to_string());
            }
        }
    }
    gateways
}

/// Fast non-blocking check whether a TCP endpoint (`ip:5555`) is listening before calling `adb connect`.
pub async fn probe_tcp_endpoint(endpoint: &str, timeout: Duration) -> bool {
    tokio::time::timeout(timeout, TcpStream::connect(endpoint))
        .await
        .is_ok_and(|r| r.is_ok())
}

/// Locate user-downloaded, bundled, or system `adb.exe`.
pub fn find_adb_binary() -> Option<PathBuf> {
    // 1. User-managed Platform-Tools directory (Store MSIX consent download location)
    let managed = managed_platform_tools_dir().join("adb.exe");
    if managed.is_file() {
        return Some(managed);
    }
    // 2. Next to current exe (standalone / portable builds)
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("adb.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    // 3. Repo-local third_party/adb/adb.exe (dev builds)
    if let Ok(cwd) = std::env::current_dir() {
        let p = cwd.join("third_party").join("adb").join("adb.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    // 4. ANDROID_HOME / ANDROID_SDK_ROOT / LOCALAPPDATA Android SDK
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(sdk) = std::env::var(var) {
            let p = PathBuf::from(sdk).join("platform-tools").join("adb.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("Android")
            .join("Sdk")
            .join("platform-tools")
            .join("adb.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    // 5. PATH lookup
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join("adb.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    warn!("Could not find adb.exe in managed dir, exe dir, third_party/adb, SDK, or PATH");
    None
}
