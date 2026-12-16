//! Device → Host messages (`DeviceMessageWriter.java`).

use crate::ProtoError;

const MESSAGE_MAX_SIZE: usize = 1 << 18; // 256 KiB

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceMsg {
    Clipboard(String),
    AckClipboard(u64),
    UhidOutput { id: u16, data: Vec<u8> },
}

/// Try to parse one `DeviceMsg` from the front of `buf`.
///
/// Returns `Ok(None)` if more bytes are needed, or `Ok(Some((msg, consumed_bytes)))`.
pub fn parse_device_msg(buf: &[u8]) -> Result<Option<(DeviceMsg, usize)>, ProtoError> {
    if buf.is_empty() {
        return Ok(None);
    }
    match buf[0] {
        0 => {
            if buf.len() < 5 {
                return Ok(None);
            }
            let len = u32::from_be_bytes(buf[1..5].try_into().unwrap()) as usize;
            if len > MESSAGE_MAX_SIZE {
                return Err(ProtoError::PayloadTooLarge(len));
            }
            let total = 5 + len;
            if buf.len() < total {
                return Ok(None);
            }
            let text = std::str::from_utf8(&buf[5..total])
                .map_err(|_| ProtoError::InvalidUtf8)?
                .to_owned();
            Ok(Some((DeviceMsg::Clipboard(text), total)))
        }
        1 => {
            if buf.len() < 9 {
                return Ok(None);
            }
            let seq = u64::from_be_bytes(buf[1..9].try_into().unwrap());
            Ok(Some((DeviceMsg::AckClipboard(seq), 9)))
        }
        2 => {
            if buf.len() < 5 {
                return Ok(None);
            }
            let id = u16::from_be_bytes(buf[1..3].try_into().unwrap());
            let len = u16::from_be_bytes(buf[3..5].try_into().unwrap()) as usize;
            let total = 5 + len;
            if buf.len() < total {
                return Ok(None);
            }
            Ok(Some((
                DeviceMsg::UhidOutput {
                    id,
                    data: buf[5..total].to_vec(),
                },
                total,
            )))
        }
        other => Err(ProtoError::UnknownDeviceMessageType(other)),
    }
}
