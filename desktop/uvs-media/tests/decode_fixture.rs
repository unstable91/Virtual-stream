use std::path::PathBuf;
use std::process::Command;

use uvs_media::{D3DContext, VideoDecoder, VideoRenderer};
use uvs_proto::CodecId;

/// Split an Annex-B H.264 byte stream into access units (starting at AUD/SPS/IDR/slice start codes).
fn split_annex_b_nalus(data: &[u8]) -> Vec<&[u8]> {
    let mut offsets = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
            offsets.push(i);
            i += 4;
        } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            offsets.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nalus = Vec::with_capacity(offsets.len());
    for idx in 0..offsets.len() {
        let start = offsets[idx];
        let end = offsets.get(idx + 1).copied().unwrap_or(data.len());
        nalus.push(&data[start..end]);
    }
    nalus
}

fn ensure_fixture() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture_dir = manifest.join("tests").join("fixtures");
    std::fs::create_dir_all(&fixture_dir).expect("create fixtures dir");
    let fixture = fixture_dir.join("testsrc_640x360_30fps.h264");
    if fixture.exists() {
        return fixture;
    }

    let root = manifest.parent().unwrap().parent().unwrap();
    let ffmpeg = root
        .join("third_party")
        .join("ffmpeg")
        .join("bin")
        .join("ffmpeg.exe");
    let bin = if ffmpeg.exists() {
        ffmpeg
    } else {
        PathBuf::from("ffmpeg")
    };

    // Note: LGPL FFmpeg includes libopenh264 or mediafoundation h264_mf; try h264_mf first on Windows.
    let status = Command::new(&bin)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=30:duration=2",
            "-c:v",
            "h264_mf",
            "-pix_fmt",
            "nv12",
            "-f",
            "h264",
        ])
        .arg(&fixture)
        .status()
        .expect("invoke ffmpeg to generate H.264 fixture");
    assert!(
        status.success(),
        "ffmpeg failed to generate H.264 test fixture"
    );
    fixture
}

#[test]
#[ignore = "requires GPU + third_party/ffmpeg"]
fn decode_fixture() {
    let fixture = ensure_fixture();
    let raw = std::fs::read(&fixture).expect("read fixture");
    let d3d = D3DContext::new().expect("create D3DContext");
    let mut dec = VideoDecoder::new(CodecId::H264, Some(&d3d)).expect("create VideoDecoder");
    let mut renderer =
        VideoRenderer::new_offscreen(d3d, 640, 360).expect("create offscreen renderer");

    // Feed NALUs grouped by non-VCL (SPS/PPS) + VCL slice.
    let nalus = split_annex_b_nalus(&raw);
    assert!(!nalus.is_empty(), "fixture had no NALUs");

    let mut packet = Vec::new();
    let mut decoded_count = 0usize;
    let mut hw_frames = 0usize;

    for nalu in nalus {
        let sc_len = if nalu.starts_with(&[0, 0, 0, 1]) {
            4
        } else {
            3
        };
        let nal_type = nalu[sc_len] & 0x1f;
        packet.extend_from_slice(nalu);
        // VCL slices are NAL types 1 (non-IDR) and 5 (IDR).
        if nal_type == 1 || nal_type == 5 {
            let frames = dec
                .decode_packet(&packet, false, None)
                .expect("decode_packet");
            for f in &frames {
                if matches!(f, uvs_media::DecodedFrame::D3D11 { .. }) {
                    hw_frames += 1;
                }
                renderer.render(f).expect("render frame");
                decoded_count += 1;
            }
            packet.clear();
        }
    }

    for f in &dec.flush().expect("flush") {
        if matches!(f, uvs_media::DecodedFrame::D3D11 { .. }) {
            hw_frames += 1;
        }
        renderer.render(f).expect("render flushed frame");
        decoded_count += 1;
    }

    let avg_luma = renderer
        .readback_offscreen_luma_avg()
        .expect("readback offscreen");
    eprintln!(
        "decode_fixture: decoded={decoded_count} hw_frames={hw_frames} avg_luma={avg_luma:.1}"
    );
    assert!(
        decoded_count >= 50,
        "expected >= 50 frames, got {decoded_count}"
    );
    assert!(
        avg_luma > 20.0,
        "rendered frame looks black (avg_luma={avg_luma})"
    );
}
