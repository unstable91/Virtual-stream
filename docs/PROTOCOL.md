# UnstableVS Wire Protocol (`uvs-5.1`)

The desktop host communicates with `uvs-server.jar` using either:
- **USB / Fallback:** `adb forward tcp:0 localabstract:uvs_<scid8hex>` (`tunnel_forward=true`), or
- **Wireless Direct TCP:** `direct_tcp_port=<ephemeral_port>` where the server binds an ephemeral `ServerSocket` on the device, accepts the session's video, audio, and control sockets with `TCP_NODELAY` and DSCP QoS (`0x88` `AF41` for video, `0xB8` `EF` for audio/control), and immediately closes the listening socket.

## Socket Opening Order

All enabled sockets are connected before reading stream headers (matching `DesktopConnection` accept order):

1. **Video socket (first socket):** server writes a 1-byte dummy `0x00`, then 64-byte UTF-8 zero-padded device name (`send_device_meta=true`), then 4-byte big-endian video `codec_id` (`0x68323634` = `h264`, `0x68323635` = `h265`, `0x00617631` = `av1`).
2. **Audio socket (if `audio=true`):** server writes 4-byte big-endian audio `codec_id` (`0x6f707573` = `opus`, `0x00000000` = disabled, `0x00000001` = config error).
3. **Control socket (if `control=true`):** bidirectional binary control/device messages.

## Media Frame / Session Header (12 bytes, big-endian)

Every video/audio packet is preceded by a 12-byte header (scrcpy v5.1 framing):

- **Session packet (video only, bit 63 = 1):**
  - Bytes `0..4`: `0x8000_0000 | (client_resized ? 1 : 0)`
  - Bytes `4..8`: `width: u32`
  - Bytes `8..12`: `height: u32`
  - No payload follows. Emitted initially and whenever the virtual display resizes or rotates.
- **Media packet (bit 63 = 0):**
  - Bit 62 (`1 << 62`): `PACKET_FLAG_CONFIG` (codec extradata: SPS/PPS/VPS or `OpusHead`)
  - Bit 61 (`1 << 61`): `PACKET_FLAG_KEY_FRAME`
  - Bits `0..61`: `pts_us` (Android presentation timestamp in microseconds)
  - Bytes `8..12`: `payload_len: u32`, followed by `payload_len` raw codec bytes.

## Control Messages (Host → Device)

Implemented in `desktop/uvs-proto/src/control.rs` (compatible with scrcpy v5.1 `ControlMessageReader.java`), including:
- `InjectKeycode` (`0`), `InjectText` (`1`), `InjectTouch` (`2`, including multi-touch finger IDs `10` & `11` for 2-finger pinch-to-zoom), `InjectScroll` (`3`), `BackOrScreenOn` (`4`), `SetClipboard` (`9`), `SetDisplayPower` (`10`), `RotateDevice` (`11`), `StartApp` (`16`), and `ResizeDisplay` (`21`).

## Device Messages (Device → Host)

- `0`: `Clipboard(String)` — `u32` BE length + UTF-8 bytes
- `1`: `AckClipboard(u64)` — `u64` BE sequence
- `2`: `UhidOutput { id: u16, data: Vec<u8> }`
