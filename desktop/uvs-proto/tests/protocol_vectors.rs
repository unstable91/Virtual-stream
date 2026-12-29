use uvs_proto::control::{float_to_i16fp, float_to_u16fp};
use uvs_proto::device_msg::parse_device_msg;
use uvs_proto::media::{CodecId, FrameHeader, PacketMeta, SessionMeta, parse_device_name};
use uvs_proto::{
    BUTTON_PRIMARY, ControlMsg, CopyKey, DeviceMsg, KeyAction, MotionAction, POINTER_ID_MOUSE,
    Position, ProtoError, ScreenSize, ServerArgs, socket_name, utf8_truncate,
};

#[test]
fn golden_inject_keycode() {
    // Matches ControlMessageReaderTest.testParseKeycodeEvent
    let msg = ControlMsg::InjectKeycode {
        action: KeyAction::Up,
        keycode: 66, // KEYCODE_ENTER
        repeat: 5,
        meta_state: 0x1000, // META_CTRL_ON
    };
    let expected: &[u8] = &[
        0x00, // TYPE_INJECT_KEYCODE
        0x01, // ACTION_UP
        0x00, 0x00, 0x00, 0x42, // keycode 66
        0x00, 0x00, 0x00, 0x05, // repeat 5
        0x00, 0x00, 0x10, 0x00, // meta
    ];
    assert_eq!(msg.to_bytes(), expected);
}

#[test]
fn golden_inject_text_utf8() {
    let msg = ControlMsg::InjectText("testé".to_string());
    let mut expected = vec![0x01, 0x00, 0x00, 0x00, 0x06];
    expected.extend_from_slice("testé".as_bytes());
    assert_eq!(msg.to_bytes(), expected);
}

#[test]
fn golden_inject_touch() {
    // Matches ControlMessageReaderTest.testParseTouchEvent
    let msg = ControlMsg::InjectTouch {
        action: MotionAction::Down,
        pointer_id: (-42i64) as u64,
        position: Position {
            x: 100,
            y: 200,
            screen_size: ScreenSize {
                width: 1080,
                height: 1920,
            },
        },
        pressure: 1.0,
        action_button: BUTTON_PRIMARY,
        buttons: BUTTON_PRIMARY,
    };
    let bytes = msg.to_bytes();
    assert_eq!(bytes.len(), 32);
    assert_eq!(bytes[0], 2);
    assert_eq!(bytes[1], 0);
    assert_eq!(&bytes[2..10], &(-42i64).to_be_bytes());
    assert_eq!(&bytes[10..14], &100i32.to_be_bytes());
    assert_eq!(&bytes[14..18], &200i32.to_be_bytes());
    assert_eq!(&bytes[18..20], &1080u16.to_be_bytes());
    assert_eq!(&bytes[20..22], &1920u16.to_be_bytes());
    assert_eq!(&bytes[22..24], &[0xff, 0xff]);
    assert_eq!(&bytes[24..28], &1u32.to_be_bytes());
    assert_eq!(&bytes[28..32], &1u32.to_be_bytes());
}

#[test]
fn golden_inject_scroll() {
    let msg = ControlMsg::InjectScroll {
        position: Position {
            x: 50,
            y: 60,
            screen_size: ScreenSize {
                width: 1080,
                height: 2400,
            },
        },
        hscroll: 0.0,
        vscroll: -16.0,
        buttons: 0,
    };
    let bytes = msg.to_bytes();
    assert_eq!(bytes.len(), 21);
    assert_eq!(bytes[0], 3);
    assert_eq!(&bytes[13..15], &0i16.to_be_bytes());
    assert_eq!(&bytes[15..17], &(-32768i16).to_be_bytes());
}

#[test]
fn golden_start_app_and_resize() {
    let start = ControlMsg::StartApp("com.android.settings".to_string()).to_bytes();
    assert_eq!(start[0], 16);
    assert_eq!(start[1], 20);
    assert_eq!(&start[2..], b"com.android.settings");

    let resize = ControlMsg::ResizeDisplay {
        width: 1088,
        height: 2400,
    }
    .to_bytes();
    assert_eq!(resize, &[21, 0x04, 0x40, 0x09, 0x60]);

    let clip = ControlMsg::SetClipboard {
        sequence: 0x0102_0304_0506_0708,
        paste: true,
        text: "otp 123456".to_string(),
    }
    .to_bytes();
    assert_eq!(clip[0], 9);
    assert_eq!(&clip[1..9], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(clip[9], 1);
    assert_eq!(&clip[10..14], &10u32.to_be_bytes());
    assert_eq!(&clip[14..], b"otp 123456");

    assert_eq!(
        ControlMsg::GetClipboard {
            copy_key: CopyKey::Copy
        }
        .to_bytes(),
        &[8, 1]
    );
    assert_eq!(POINTER_ID_MOUSE, u64::MAX);
}

#[test]
fn frame_header_session_and_packets() {
    // Session meta packet (v5.1): bit 63 = 1, bit 32 = client_resized
    let mut sess = [0u8; 12];
    sess[0..4].copy_from_slice(&0x8000_0001u32.to_be_bytes());
    sess[4..8].copy_from_slice(&1088u32.to_be_bytes());
    sess[8..12].copy_from_slice(&2400u32.to_be_bytes());
    assert_eq!(
        FrameHeader::parse(&sess),
        FrameHeader::Session(SessionMeta {
            width: 1088,
            height: 2400,
            client_resized: true,
        })
    );

    // Config packet: bit 62 = 1
    let mut cfg = [0u8; 12];
    cfg[0..8].copy_from_slice(&(1u64 << 62).to_be_bytes());
    cfg[8..12].copy_from_slice(&42u32.to_be_bytes());
    assert_eq!(
        FrameHeader::parse(&cfg),
        FrameHeader::Packet(PacketMeta {
            config: true,
            key_frame: false,
            pts_us: None,
            len: 42,
        })
    );

    // Keyframe media packet: bit 61 = 1 + PTS
    let mut kf = [0u8; 12];
    kf[0..8].copy_from_slice(&((1u64 << 61) | 123_456).to_be_bytes());
    kf[8..12].copy_from_slice(&9001u32.to_be_bytes());
    assert_eq!(
        FrameHeader::parse(&kf),
        FrameHeader::Packet(PacketMeta {
            config: false,
            key_frame: true,
            pts_us: Some(123_456),
            len: 9001,
        })
    );
}

#[test]
fn device_messages_roundtrip_and_partial() {
    // Clipboard message
    let mut buf = vec![0u8];
    buf.extend_from_slice(&5u32.to_be_bytes());
    buf.extend_from_slice(b"hello");
    assert_eq!(parse_device_msg(&buf[..4]), Ok(None));
    assert_eq!(parse_device_msg(&buf[..8]), Ok(None));
    assert_eq!(
        parse_device_msg(&buf),
        Ok(Some((DeviceMsg::Clipboard("hello".to_string()), 10)))
    );

    // AckClipboard
    let mut ack = vec![1u8];
    ack.extend_from_slice(&99u64.to_be_bytes());
    assert_eq!(
        parse_device_msg(&ack),
        Ok(Some((DeviceMsg::AckClipboard(99), 9)))
    );

    // Unknown type
    assert_eq!(
        parse_device_msg(&[99]),
        Err(ProtoError::UnknownDeviceMessageType(99))
    );
}

#[test]
fn helpers_and_codec_ids() {
    assert_eq!(CodecId::from_be_bytes(*b"h264"), Ok(CodecId::H264));
    assert_eq!(CodecId::from_be_bytes(*b"opus"), Ok(CodecId::Opus));
    assert_eq!(CodecId::from_be_bytes([0, 0, 0, 0]), Ok(CodecId::Disabled));
    assert_eq!(
        CodecId::from_be_bytes([0, 0, 0, 1]),
        Ok(CodecId::ConfigError)
    );

    let mut name = [0u8; 64];
    name[..7].copy_from_slice(b"RMX5003");
    assert_eq!(parse_device_name(&name), "RMX5003");

    assert_eq!(socket_name(Some(0x1234abcd)), "uvs_1234abcd");
    assert_eq!(socket_name(None), "uvs");

    assert_eq!(utf8_truncate("héllo", 2), "h");
    assert_eq!(utf8_truncate("héllo", 3), "hé");

    assert_eq!(float_to_u16fp(0.0), 0);
    assert_eq!(float_to_u16fp(1.0), 0xffff);
    assert_eq!(float_to_i16fp(1.0), 0x7fff);
    assert_eq!(float_to_i16fp(-1.0), -0x8000);

    // MediaTek 16-px alignment & AudioPolicy loopback audio routing in ServerArgs
    let args = ServerArgs::for_virtual_app(0xdeadbeef, 1080, 2340, 440).to_args();
    assert!(args.iter().any(|a| a == "new_display=1088x2336/440"));
    assert!(args.iter().any(|a| a == "min_size_alignment=16"));
    assert!(args.iter().any(|a| a == "flex_display=true"));
    assert!(args.iter().any(|a| a == "audio_source=playback"));
    assert!(args.iter().any(|a| a == "audio_dup=false"));
}
