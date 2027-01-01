//! Hardware-accelerated video decoding (FFmpeg + D3D11VA), zero-copy GPU NV12→BGRA
//! rendering (`ID3D11Device`), and Opus→WASAPI low-latency audio playback.

pub mod audio;
pub mod d3d;
pub mod decoder;
pub mod renderer;

pub use audio::AudioPlayer;
pub use d3d::D3DContext;
pub use decoder::{
    DecodedFrame, FFMPEG_OVERRIDE_DLLS, VideoDecoder, ffmpeg_override_dir, preload_ffmpeg_overrides,
};
pub use renderer::{HighResPacer, RenderStats, VideoRenderer};

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("FFmpeg error: {0}")]
    Ffmpeg(String),
    #[error("D3D11/DXGI error: {0}")]
    D3D(String),
    #[error("audio error: {0}")]
    Audio(String),
    #[error("unsupported codec: {0:?}")]
    UnsupportedCodec(uvs_proto::CodecId),
}

impl From<windows::core::Error> for MediaError {
    fn from(e: windows::core::Error) -> Self {
        Self::D3D(e.to_string())
    }
}
