# UnstableVS Wire Protocol (`uvs-5.1`)

The desktop host communicates with `uvs-server.jar` over local TCP ports forwarded via `adb forward tcp:0 localabstract:uvs_<scid8hex>`.

## Socket Opening Order (`tunnel_forward=true`)

1. Video socket (first socket): server writes a 1-byte dummy `0x00`, then 64-byte UTF-8 zero-padded device name (`send_device_meta=true`), then 4-byte BE video `codec_id` (`0x68323634` = `h264`, `0x68323635` = `h265`, `0x00617631` = `av1`).
2. Audio socket (if `audio=true`): server writes 4-byte BE audio `codec_id` (`0x6f707573` = `opus`, `0x00000000` = disabled, `0x00000001` = config error).
3. Control socket (if `control=true`): bidirectional binary messages.

## Media Frame / Session Header (12 bytes, big-endian)

In scrcpy v5.1, every video/audio packet is preceded by a 12-byte header:

- **Session packet (video only, bit 63 = 1):**
  - Bytes `0..4`: `0x8000_0000 | (client_resized ? 1 : 0)`
  - Bytes `4..8`: `width: u32`
  - Bytes `8..12`: `height: u32`
  - No payload follows. Sent initially and whenever the virtual display resizes/rotates.
- **Media packet (bit 63 = 0):**
  - Bit 62 (`1 << 62`): `PACKET_FLAG_CONFIG` (codec extradata: SPS/PPS or OpusHead)
  - Bit 61 (`1 << 61`): `PACKET_FLAG_KEY_FRAME`
  - Bits `0..61`: `pts_us`
  - Bytes `8..12`: `payload_len: u32`, followed by `payload_len` raw codec bytes.

## Control Messages (Host → Device)

See `desktop/uvs-proto/src/control.rs` for all message types (identical to scrcpy v5.1 `ControlMessageReader.java`), including `InjectKeycode` (0), `InjectText` (1), `InjectTouch` (2), `InjectScroll` (3), `BackOrScreenOn` (4), `SetClipboard` (9), `SetDisplayPower` (10), `StartApp` (16), and `ResizeDisplay` (21).

## Device Messages (Device → Host)

- `0`: `Clipboard(String)` — `u32` BE length + UTF-8 bytes
- `1`: `AckClipboard(u64)` — `u64` BE sequence
- `2`: `UhidOutput { id: u16, data: Vec<u8> }`
