//! Wire protocol for UnstableVS (compatible with vendored scrcpy-server `uvs-5.1`).
//!
//! Pure Rust, zero I/O, heavily unit-tested against upstream Java/C packet formats.

pub mod control;
pub mod device_msg;
pub mod media;
pub mod server_args;

pub use control::{
    BUTTON_PRIMARY, BUTTON_SECONDARY, BUTTON_TERTIARY, ControlMsg, CopyKey, KeyAction,
    MotionAction, POINTER_ID_GENERIC_FINGER, POINTER_ID_MOUSE, POINTER_ID_VIRTUAL_FINGER, Position,
    ScreenSize,
};
pub use device_msg::DeviceMsg;
pub use media::{CodecId, DEVICE_NAME_FIELD_LEN, FrameHeader, PacketMeta, SessionMeta};
pub use server_args::{AudioCodecArg, DisplayImePolicy, ServerArgs, VideoCodecArg};

/// Server version string expected by our vendored `android/server/build.gradle`.
pub const SERVER_VERSION: &str = "uvs-5.1";

/// Abstract local socket prefix configured in `DesktopConnection.java`.
pub const SOCKET_NAME_PREFIX: &str = "uvs";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtoError {
    #[error("unknown device message type: {0}")]
    UnknownDeviceMessageType(u8),
    #[error("device message payload exceeds max size ({0} bytes)")]
    PayloadTooLarge(usize),
    #[error("invalid UTF-8 in protocol string")]
    InvalidUtf8,
    #[error("unknown codec id: 0x{0:08x}")]
    UnknownCodecId(u32),
}

/// Format the Android `localabstract:` socket name for a 31-bit non-negative `scid`.
pub fn socket_name(scid: Option<u32>) -> String {
    match scid {
        None => SOCKET_NAME_PREFIX.to_string(),
        Some(id) => format!("{SOCKET_NAME_PREFIX}_{:08x}", id & 0x7fff_ffff),
    }
}

/// Truncate `s` to at most `max_bytes` without splitting a UTF-8 codepoint.
pub fn utf8_truncate(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
