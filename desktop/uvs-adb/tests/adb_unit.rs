use uvs_adb::discovery::{parse_instance_serial, short_instance_name};
use uvs_adb::pairing::PairingQr;
use uvs_adb::protocol::{DeviceState, encode_request, parse_devices_l, parse_ip_addr_show};
use uvs_adb::sync::{encode_data_chunk, encode_done, encode_send_header};

#[test]
fn request_framing() {
    assert_eq!(encode_request("host:version"), b"000chost:version");
    assert_eq!(
        encode_request("host:track-devices-l"),
        b"0014host:track-devices-l"
    );
}

#[test]
fn parse_devices_long_format() {
    let sample = "\
192.168.1.42:37841     device product:RMX5003IN model:RMX5003 device:RE5CAEL1 transport_id:4\n\
R5CR1234567            unauthorized usb:1-2 transport_id:5\n\
adb-XYZ123-abc._adb-tls-connect._tcp offline transport_id:6\n";

    let devs = parse_devices_l(sample);
    assert_eq!(devs.len(), 3);
    assert_eq!(devs[0].serial, "192.168.1.42:37841");
    assert_eq!(devs[0].state, DeviceState::Device);
    assert_eq!(devs[0].model.as_deref(), Some("RMX5003"));
    assert_eq!(devs[0].transport_id.as_deref(), Some("4"));
    assert!(devs[0].is_wireless());

    assert_eq!(devs[1].state, DeviceState::Unauthorized);
    assert!(!devs[1].is_wireless());

    assert_eq!(devs[2].state, DeviceState::Offline);
    assert!(devs[2].is_wireless());
}

#[test]
fn sync_packets() {
    let hdr = encode_send_header("/data/local/tmp/uvs.jar", 0o100644);
    assert_eq!(&hdr[0..4], b"SEND");
    let spec = "/data/local/tmp/uvs.jar,33188";
    assert_eq!(&hdr[4..8], &(spec.len() as u32).to_le_bytes());
    assert_eq!(&hdr[8..], spec.as_bytes());

    let chunk = encode_data_chunk(b"abcd");
    assert_eq!(&chunk[0..4], b"DATA");
    assert_eq!(&chunk[4..8], &4u32.to_le_bytes());
    assert_eq!(&chunk[8..], b"abcd");

    let done = encode_done(1_700_000_000);
    assert_eq!(&done[0..4], b"DONE");
    assert_eq!(&done[4..8], &1_700_000_000u32.to_le_bytes());
}

#[test]
fn mdns_and_qr_helpers() {
    assert_eq!(
        short_instance_name("adb-ABC123-xyz._adb-tls-connect._tcp.local."),
        "adb-ABC123-xyz"
    );
    assert_eq!(
        parse_instance_serial("adb-RMX5003-9f2a1"),
        Some("RMX5003".to_string())
    );
    assert_eq!(parse_instance_serial("uvs-123456"), None);

    let qr = PairingQr::from_parts("uvs-424242".into(), "654321".into());
    assert_eq!(qr.payload, "WIFI:T:ADB;S:uvs-424242;P:654321;;");
    let rendered = qr.render_terminal().expect("QR render");
    assert!(rendered.lines().count() > 10);
}

#[test]
fn parse_android_ip_addr_prioritizes_hotspot_and_skips_cellular() {
    let sample = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever\n\
16: ccmni2    inet 100.106.108.214/8 scope global ccmni2\\       valid_lft forever\n\
22: wlan0    inet 192.168.1.44/24 brd 192.168.1.255 scope global wlan0\\       valid_lft forever\n\
147: ap0    inet 192.168.43.1/24 brd 192.168.43.255 scope global ap0\\       valid_lft forever\n";
    let ips = parse_ip_addr_show(sample);
    assert_eq!(
        ips,
        vec![
            ("ap0".to_string(), "192.168.43.1".to_string()),
            ("wlan0".to_string(), "192.168.1.44".to_string()),
        ]
    );
}
