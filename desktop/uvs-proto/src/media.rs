//! Media stream metadata and 12-byte packet/session header parsing (scrcpy v5.1).

use crate::ProtoError;

pub const DEVICE_NAME_FIELD_LEN: usize = 64;
pub const FRAME_HEADER_LEN: usize = 12;

const PACKET_FLAG_SESSION: u64 = 1 << 63;
const PACKET_FLAG_CONFIG: u64 = 1 << 62;
const PACKET_FLAG_KEY_FRAME: u64 = 1 << 61;
const PACKET_PTS_MASK: u64 = PACKET_FLAG_KEY_FRAME - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecId {
    H264,
    H265,
    Av1,
    Vp8,
    Vp9,
    Opus,
    Aac,
    Flac,
    Raw,
    /// Server explicitly disabled the stream (e.g. audio capture unavailable).
    Disabled,
    /// Server hit a fatal stream configuration error.
    ConfigError,
}

impl CodecId {
    pub const RAW_H264: u32 = 0x6832_3634; // "h264"
    pub const RAW_H265: u32 = 0x6832_3635; // "h265"
    pub const RAW_AV1: u32 = 0x0061_7631; // "\0av1"
    pub const RAW_VP8: u32 = 0x0076_7038;
    pub const RAW_VP9: u32 = 0x0076_7039;
    pub const RAW_OPUS: u32 = 0x6f70_7573; // "opus"
    pub const RAW_AAC: u32 = 0x0061_6163;
    pub const RAW_FLAC: u32 = 0x666c_6163;
    pub const RAW_PCM: u32 = 0x0072_6177;

    pub fn from_be_bytes(b: [u8; 4]) -> Result<Self, ProtoError> {
        let v = u32::from_be_bytes(b);
        match v {
            Self::RAW_H264 => Ok(Self::H264),
            Self::RAW_H265 => Ok(Self::H265),
            Self::RAW_AV1 => Ok(Self::Av1),
            Self::RAW_VP8 => Ok(Self::Vp8),
            Self::RAW_VP9 => Ok(Self::Vp9),
            Self::RAW_OPUS => Ok(Self::Opus),
            Self::RAW_AAC => Ok(Self::Aac),
            Self::RAW_FLAC => Ok(Self::Flac),
            Self::RAW_PCM => Ok(Self::Raw),
            0 => Ok(Self::Disabled),
            1 => Ok(Self::ConfigError),
            other => Err(ProtoError::UnknownCodecId(other)),
        }
    }

    pub fn as_u32(self) -> u32 {
        match self {
            Self::H264 => Self::RAW_H264,
            Self::H265 => Self::RAW_H265,
            Self::Av1 => Self::RAW_AV1,
            Self::Vp8 => Self::RAW_VP8,
            Self::Vp9 => Self::RAW_VP9,
            Self::Opus => Self::RAW_OPUS,
            Self::Aac => Self::RAW_AAC,
            Self::Flac => Self::RAW_FLAC,
            Self::Raw => Self::RAW_PCM,
            Self::Disabled => 0,
            Self::ConfigError => 1,
        }
    }
}

/// Video stream session metadata packet (no payload follows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionMeta {
    pub width: u32,
    pub height: u32,
    pub client_resized: bool,
}

/// Media packet metadata (followed by `len` payload bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketMeta {
    pub config: bool,
    pub key_frame: bool,
    pub pts_us: Option<u64>,
    pub len: u32,
}

/// Decoded 12-byte header on a video or audio stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameHeader {
    Session(SessionMeta),
    Packet(PacketMeta),
}

impl FrameHeader {
    /// Parse a 12-byte big-endian scrcpy v5.1 header.
    pub fn parse(buf: &[u8; FRAME_HEADER_LEN]) -> Self {
        let first_word = u64::from_be_bytes(buf[0..8].try_into().unwrap());
        if (first_word & PACKET_FLAG_SESSION) != 0 {
            let flags = u32::from_be_bytes(buf[0..4].try_into().unwrap());
            let width = u32::from_be_bytes(buf[4..8].try_into().unwrap());
            let height = u32::from_be_bytes(buf[8..12].try_into().unwrap());
            Self::Session(SessionMeta {
                width,
                height,
                client_resized: (flags & 1) != 0,
            })
        } else {
            let config = (first_word & PACKET_FLAG_CONFIG) != 0;
            let key_frame = !config && (first_word & PACKET_FLAG_KEY_FRAME) != 0;
            let pts_us = (!config).then_some(first_word & PACKET_PTS_MASK);
            let len = u32::from_be_bytes(buf[8..12].try_into().unwrap());
            Self::Packet(PacketMeta {
                config,
                key_frame,
                pts_us,
                len,
            })
        }
    }
}

/// Parse the 64-byte null-padded UTF-8 device name sent on the first socket.
pub fn parse_device_name(buf: &[u8; DEVICE_NAME_FIELD_LEN]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}
