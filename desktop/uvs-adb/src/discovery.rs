//! mDNS discovery for Android Wireless Debugging (`_adb-tls-connect._tcp` & `_adb-tls-pairing._tcp`).

use std::net::IpAddr;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::AdbError;

pub const SERVICE_CONNECT: &str = "_adb-tls-connect._tcp.local.";
pub const SERVICE_PAIRING: &str = "_adb-tls-pairing._tcp.local.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    Connect,
    Pairing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredService {
    pub kind: ServiceKind,
    /// Full mDNS instance name (e.g. `adb-SERIAL-suffix._adb-tls-connect._tcp.local.`).
    pub fullname: String,
    /// Short instance name (before `._adb-tls-...`).
    pub instance: String,
    /// Extracted device serial when instance follows `adb-<serial>-<suffix>`.
    pub serial_hint: Option<String>,
    pub ip: IpAddr,
    pub port: u16,
}

impl DiscoveredService {
    pub fn endpoint(&self) -> String {
        match self.ip {
            IpAddr::V4(v4) => format!("{v4}:{}", self.port),
            IpAddr::V6(v6) => format!("[{v6}]:{}", self.port),
        }
    }
}

/// Parse an Android mDNS instance name (`adb-<serial>-<random>` or `studio-...` or `uvs-...`).
pub fn parse_instance_serial(instance: &str) -> Option<String> {
    let rest = instance.strip_prefix("adb-")?;
    let (serial, _suffix) = rest.rsplit_once('-')?;
    if serial.is_empty() {
        None
    } else {
        Some(serial.to_string())
    }
}

/// Extract short instance name from an mDNS fullname (`foo._adb-tls-connect._tcp.local.`).
pub fn short_instance_name(fullname: &str) -> &str {
    fullname.split('.').next().unwrap_or(fullname)
}

pub struct DiscoveryHandle {
    daemon: ServiceDaemon,
    pub rx: mpsc::Receiver<DiscoveredService>,
}

impl DiscoveryHandle {
    pub fn start() -> Result<Self, AdbError> {
        let daemon = ServiceDaemon::new().map_err(|e| AdbError::Mdns(e.to_string()))?;
        let connect_rx = daemon
            .browse(SERVICE_CONNECT)
            .map_err(|e| AdbError::Mdns(e.to_string()))?;
        let pairing_rx = daemon
            .browse(SERVICE_PAIRING)
            .map_err(|e| AdbError::Mdns(e.to_string()))?;

        let (tx, rx) = mpsc::channel(64);
        spawn_pump(connect_rx, ServiceKind::Connect, tx.clone());
        spawn_pump(pairing_rx, ServiceKind::Pairing, tx);

        Ok(Self { daemon, rx })
    }

    pub fn shutdown(self) {
        let _ = self.daemon.shutdown();
    }
}

fn spawn_pump(
    mdns_rx: mdns_sd::Receiver<ServiceEvent>,
    kind: ServiceKind,
    tx: mpsc::Sender<DiscoveredService>,
) {
    std::thread::Builder::new()
        .name(format!("uvs-mdns-{kind:?}"))
        .spawn(move || {
            while let Ok(event) = mdns_rx.recv() {
                if let ServiceEvent::ServiceResolved(info) = event {
                    let fullname = info.get_fullname().to_string();
                    let instance = short_instance_name(&fullname).to_string();
                    let port = info.get_port();
                    // Prefer IPv4 addresses when available (adb connect works most reliably over IPv4).
                    let ip = info
                        .get_addresses_v4()
                        .into_iter()
                        .next()
                        .map(IpAddr::V4)
                        .or_else(|| info.get_addresses().iter().next().map(|a| a.to_ip_addr()));
                    if let Some(ip) = ip {
                        let svc = DiscoveredService {
                            kind,
                            fullname,
                            serial_hint: parse_instance_serial(&instance),
                            instance,
                            ip,
                            port,
                        };
                        debug!(?svc, "mDNS resolved");
                        if tx.blocking_send(svc).is_err() {
                            break;
                        }
                    } else {
                        warn!(fullname, "mDNS service resolved without IP address");
                    }
                }
            }
        })
        .ok();
}
