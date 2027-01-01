//! Native ADB host-protocol client (`127.0.0.1:5037`), mDNS wireless discovery,
//! and QR/code wireless debugging pairing.

pub mod discovery;
pub mod downloader;
pub mod pairing;
pub mod protocol;
pub mod sync;

pub use discovery::{DiscoveredService, DiscoveryHandle, ServiceKind};
pub use downloader::{
    ANDROID_SDK_TERMS_URL, PLATFORM_TOOLS_URL, download_and_install_platform_tools,
    managed_platform_tools_dir,
};
pub use pairing::{PairingQr, PairingSession};
pub use protocol::{AdbClient, DeviceInfo, DeviceState, ShellOutput, ShellStream};

#[derive(Debug, thiserror::Error)]
pub enum AdbError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ADB daemon returned FAIL: {0}")]
    DaemonFail(String),
    #[error("unexpected ADB protocol response: {0}")]
    Protocol(String),
    #[error("adb executable not found (checked third_party/adb and PATH)")]
    AdbBinaryNotFound,
    #[error("adb command failed: {0}")]
    CommandFailed(String),
    #[error("pairing timed out after {0}s")]
    PairingTimeout(u64),
    #[error("mDNS error: {0}")]
    Mdns(String),
}
