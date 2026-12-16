//! Android Wireless Debugging QR pairing (`WIFI:T:ADB;S:<service>;P:<password>;;`).

use std::time::Duration;

use qrcode::QrCode;
use qrcode::render::unicode;
use rand::RngExt;
use tracing::info;

use crate::AdbError;
use crate::discovery::{DiscoveryHandle, ServiceKind};
use crate::protocol::AdbClient;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingQr {
    pub service_name: String,
    pub password: String,
    pub payload: String,
}

impl PairingQr {
    /// Generate a fresh random QR pairing session compatible with Android's
    /// "Pair device with QR code" scanner.
    pub fn generate() -> Self {
        let mut rng = rand::rng();
        let id: u32 = rng.random_range(100_000..999_999);
        let pass: u32 = rng.random_range(100_000..999_999);
        Self::from_parts(format!("uvs-{id}"), format!("{pass:06}"))
    }

    pub fn from_parts(service_name: String, password: String) -> Self {
        let payload = format!("WIFI:T:ADB;S:{service_name};P:{password};;");
        Self {
            service_name,
            password,
            payload,
        }
    }

    /// Render the QR code as compact Unicode half-blocks for terminal display.
    pub fn render_terminal(&self) -> Result<String, AdbError> {
        let code = QrCode::new(self.payload.as_bytes())
            .map_err(|e| AdbError::Protocol(format!("QR encode failed: {e}")))?;
        Ok(code
            .render::<unicode::Dense1x2>()
            .dark_color(unicode::Dense1x2::Light)
            .light_color(unicode::Dense1x2::Dark)
            .quiet_zone(true)
            .build())
    }
}

pub struct PairingSession {
    pub qr: PairingQr,
}

impl PairingSession {
    pub fn new() -> Self {
        Self {
            qr: PairingQr::generate(),
        }
    }

    /// Wait for the phone to scan `self.qr` and advertise `_adb-tls-pairing._tcp`
    /// with instance name `self.qr.service_name`, then run `adb pair` and connect
    /// once `_adb-tls-connect._tcp` appears.
    pub async fn wait_and_pair(
        &self,
        adb: &AdbClient,
        timeout: Duration,
    ) -> Result<String, AdbError> {
        adb.ensure_server().await?;
        let mut disc = DiscoveryHandle::start()?;
        let deadline = tokio::time::Instant::now() + timeout;

        let paired_ip = loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                disc.shutdown();
                return Err(AdbError::PairingTimeout(timeout.as_secs()));
            }
            match tokio::time::timeout(remaining, disc.rx.recv()).await {
                Ok(Some(svc))
                    if svc.kind == ServiceKind::Pairing && svc.instance == self.qr.service_name =>
                {
                    let ep = svc.endpoint();
                    info!(endpoint = %ep, "Found pairing target via mDNS, running adb pair...");
                    adb.pair_wireless(&ep, &self.qr.password).await?;
                    break svc.ip;
                }
                Ok(Some(_)) => continue,
                Ok(None) => {
                    disc.shutdown();
                    return Err(AdbError::Mdns("discovery channel closed".into()));
                }
                Err(_) => {
                    disc.shutdown();
                    return Err(AdbError::PairingTimeout(timeout.as_secs()));
                }
            }
        };

        // Wait briefly for the newly paired device to advertise its connect port.
        let connect_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while let Ok(Some(svc)) = tokio::time::timeout(
            connect_deadline.saturating_duration_since(tokio::time::Instant::now()),
            disc.rx.recv(),
        )
        .await
        {
            if svc.kind == ServiceKind::Connect && svc.ip == paired_ip {
                let ep = svc.endpoint();
                info!(endpoint = %ep, "Auto-connecting newly paired device...");
                let _ = adb.connect_wireless(&ep).await;
                disc.shutdown();
                return Ok(ep);
            }
        }

        disc.shutdown();
        Ok(paired_ip.to_string())
    }
}

impl Default for PairingSession {
    fn default() -> Self {
        Self::new()
    }
}
