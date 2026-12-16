//! Low-latency Opus audio decoder (FFmpeg) -> WASAPI output (`cpal`) with drift-capped ring buffer.

use std::collections::VecDeque;
use std::ptr;
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ffmpeg_next::ffi;
use parking_lot::Mutex;
use tracing::{info, warn};
use uvs_proto::CodecId;

use crate::MediaError;
use crate::decoder::ensure_ffmpeg_init;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// Target steady-state buffer (~40 ms stereo f32 samples).
const TARGET_SAMPLES: usize = (SAMPLE_RATE as usize * CHANNELS * 40) / 1000;
/// Cap before dropping excess buffered samples (~120 ms).
const MAX_SAMPLES: usize = (SAMPLE_RATE as usize * CHANNELS * 120) / 1000;

pub struct AudioPlayer {
    ctx: *mut ffi::AVCodecContext,
    pkt: *mut ffi::AVPacket,
    frame: *mut ffi::AVFrame,
    opened: bool,
    ring: Arc<Mutex<VecDeque<f32>>>,
    _stream: Option<cpal::Stream>,
}

unsafe impl Send for AudioPlayer {}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        unsafe {
            if !self.frame.is_null() {
                ffi::av_frame_free(&mut self.frame);
            }
            if !self.pkt.is_null() {
                ffi::av_packet_free(&mut self.pkt);
            }
            if !self.ctx.is_null() {
                ffi::avcodec_free_context(&mut self.ctx);
            }
        }
    }
}

impl AudioPlayer {
    pub fn new(codec_id: CodecId) -> Result<Self, MediaError> {
        ensure_ffmpeg_init();
        let av_id = match codec_id {
            CodecId::Opus => ffi::AVCodecID::AV_CODEC_ID_OPUS,
            CodecId::Aac => ffi::AVCodecID::AV_CODEC_ID_AAC,
            CodecId::Flac => ffi::AVCodecID::AV_CODEC_ID_FLAC,
            other => return Err(MediaError::UnsupportedCodec(other)),
        };

        unsafe {
            let codec = ffi::avcodec_find_decoder(av_id);
            if codec.is_null() {
                return Err(MediaError::Audio(format!(
                    "audio decoder not found for {codec_id:?}"
                )));
            }
            let ctx = ffi::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(MediaError::Audio("avcodec_alloc_context3 failed".into()));
            }
            (*ctx).sample_rate = SAMPLE_RATE as i32;
            ffi::av_channel_layout_default(&mut (*ctx).ch_layout, CHANNELS as i32);

            let pkt = ffi::av_packet_alloc();
            let frame = ffi::av_frame_alloc();
            if pkt.is_null() || frame.is_null() {
                return Err(MediaError::Audio("packet/frame alloc failed".into()));
            }

            let ring = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_SAMPLES)));
            let stream = start_wasapi_stream(ring.clone());

            Ok(Self {
                ctx,
                pkt,
                frame,
                opened: false,
                ring,
                _stream: stream,
            })
        }
    }

    pub fn push_packet(&mut self, data: &[u8], config: bool) -> Result<(), MediaError> {
        unsafe {
            if config {
                if !self.opened {
                    let extra =
                        ffi::av_mallocz(data.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
                            as *mut u8;
                    if extra.is_null() {
                        return Err(MediaError::Audio("extradata alloc failed".into()));
                    }
                    ptr::copy_nonoverlapping(data.as_ptr(), extra, data.len());
                    (*self.ctx).extradata = extra;
                    (*self.ctx).extradata_size = data.len() as i32;
                    let codec = ffi::avcodec_find_decoder((*self.ctx).codec_id);
                    let ret = ffi::avcodec_open2(self.ctx, codec, ptr::null_mut());
                    if ret < 0 {
                        return Err(MediaError::Audio(format!("audio open2 failed: {ret}")));
                    }
                    self.opened = true;
                }
                return Ok(());
            }

            if !self.opened {
                let codec = ffi::avcodec_find_decoder((*self.ctx).codec_id);
                let ret = ffi::avcodec_open2(self.ctx, codec, ptr::null_mut());
                if ret < 0 {
                    return Err(MediaError::Audio(format!("audio open2 failed: {ret}")));
                }
                self.opened = true;
            }

            ffi::av_packet_unref(self.pkt);
            let ret = ffi::av_new_packet(self.pkt, data.len() as i32);
            if ret < 0 {
                return Err(MediaError::Audio(format!("av_new_packet failed: {ret}")));
            }
            ptr::copy_nonoverlapping(data.as_ptr(), (*self.pkt).data, data.len());
            let ret = ffi::avcodec_send_packet(self.ctx, self.pkt);
            ffi::av_packet_unref(self.pkt);
            if ret < 0 {
                return Ok(());
            }

            loop {
                let ret = ffi::avcodec_receive_frame(self.ctx, self.frame);
                if ret == ffi::AVERROR(ffi::EAGAIN) || ret == ffi::AVERROR_EOF {
                    break;
                }
                if ret < 0 {
                    break;
                }

                let nb = (*self.frame).nb_samples as usize;
                let ch = ((*self.frame).ch_layout.nb_channels as usize).max(1);
                let fmt = (*self.frame).format;
                let mut q = self.ring.lock();

                if fmt == ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP as i32 {
                    let left = std::slice::from_raw_parts((*self.frame).data[0] as *const f32, nb);
                    let right = if ch >= 2 {
                        std::slice::from_raw_parts((*self.frame).data[1] as *const f32, nb)
                    } else {
                        left
                    };
                    for i in 0..nb {
                        q.push_back(left[i]);
                        q.push_back(right[i]);
                    }
                } else if fmt == ffi::AVSampleFormat::AV_SAMPLE_FMT_FLT as i32 {
                    let s =
                        std::slice::from_raw_parts((*self.frame).data[0] as *const f32, nb * ch);
                    for i in 0..nb {
                        let l = s[i * ch];
                        let r = if ch >= 2 { s[i * ch + 1] } else { l };
                        q.push_back(l);
                        q.push_back(r);
                    }
                } else if fmt == ffi::AVSampleFormat::AV_SAMPLE_FMT_S16 as i32 {
                    let s =
                        std::slice::from_raw_parts((*self.frame).data[0] as *const i16, nb * ch);
                    for i in 0..nb {
                        let l = s[i * ch] as f32 / 32768.0;
                        let r = if ch >= 2 {
                            s[i * ch + 1] as f32 / 32768.0
                        } else {
                            l
                        };
                        q.push_back(l);
                        q.push_back(r);
                    }
                }

                // Cap latency by trimming oldest samples when buffer drifts above MAX_SAMPLES.
                if q.len() > MAX_SAMPLES {
                    let drop_n = (q.len() - TARGET_SAMPLES) & !1;
                    q.drain(..drop_n);
                }
                ffi::av_frame_unref(self.frame);
            }
            Ok(())
        }
    }
}

fn start_wasapi_stream(ring: Arc<Mutex<VecDeque<f32>>>) -> Option<cpal::Stream> {
    let host = cpal::default_host();
    let device = match host.default_output_device() {
        Some(d) => d,
        None => {
            warn!("No default audio output device; audio muted");
            return None;
        }
    };
    let config = cpal::StreamConfig {
        channels: CHANNELS as u16,
        sample_rate: SAMPLE_RATE,
        buffer_size: cpal::BufferSize::Default,
    };
    let err_fn = |err| warn!(error = %err, "WASAPI audio stream error");
    match device.build_output_stream(
        config,
        move |out: &mut [f32], _| {
            let mut q = ring.lock();
            for sample in out.iter_mut() {
                *sample = q.pop_front().unwrap_or(0.0);
            }
        },
        err_fn,
        None,
    ) {
        Ok(stream) => {
            if let Err(e) = stream.play() {
                warn!(error = %e, "Failed to start WASAPI playback");
                return None;
            }
            info!("WASAPI 48kHz stereo audio output started");
            Some(stream)
        }
        Err(e) => {
            warn!(error = %e, "Could not open 48kHz stereo WASAPI stream");
            None
        }
    }
}
