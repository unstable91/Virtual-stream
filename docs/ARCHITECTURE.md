# UnstableVS Architecture

UnstableVS streams an isolated Android Virtual Display into a native, hardware-accelerated Windows 11 desktop window while keeping the physical phone screen off and locked.

## High-Level Data Flow

```text
┌─────────────────────────────────────────────┐       ┌───────────────────────────────────────────────────┐
│               Android Device                │       │                Windows 11 Desktop                 │
│                                             │       │                                                   │
│  VirtualDisplay (720x1600/300, unlocked)    │       │  uvs-adb (ADB protocol / mDNS / QR / TCP 5555)    │
│    └─ UnstableVS Home (AppWidgetHost)       │       │  uvs-app (SessionHost & reconnect manager)        │
│    └─ Any launched Android App              │       │    ├─ Direct TCP (Wi-Fi) / adb forward (USB)      │
│           │                                 │       │    ├─ uvs-media: FFmpeg D3D11VA HW Decoder        │
│  SurfaceEncoder (MediaCodec H.264/H.265) ───┼─TCP──►│    ├─ PTS-Accurate Smooth Video Pacer (HighRes)   │
│  AudioEncoder (Opus 48 kHz stereo) ─────────┼─TCP──►│    ├─ uvs-media: D3D11 NV12→BGRA Shader SwapChain │
│  Controller (Multi-touch, Keys, StartApp) ◄─┼─TCP───┤    ├─ uvs-media: Opus → WASAPI (cpal)             │
│                                             │       │    └─ uvs-win: Chromeless Win32 Window + Input    │
│  uvs-server.jar (scrcpy v5.1 fork, no root) │       │  uvs-ui: Slint Settings/Wireless/Apps + Tray      │
└─────────────────────────────────────────────┘       └───────────────────────────────────────────────────┘
```

## Workspace Crates & Android Modules

| Module | Role |
|---|---|
| **`desktop/uvs-proto`** | Pure-Rust `uvs-5.1` wire protocol (12-byte session/packet headers, `ControlMsg`, `DeviceMsg`, `ServerArgs` with MediaTek-safe alignment & encoder hints). |
| **`desktop/uvs-adb`** | Native ADB host-protocol client (`127.0.0.1:5037`: `track-devices-l`, streaming 64 KiB `sync:` push, `shell,v2,raw`, `forward`/`killforward`, `tcpip:5555`, `usb:`), hotspot IP parser, Windows gateway probe, `mdns-sd` discovery, and QR pairing. |
| **`desktop/uvs-media`** | Shared multithread-protected `ID3D11Device`, FFmpeg `AV_HWDEVICE_TYPE_D3D11VA` decoder (`AV_CODEC_FLAG_LOW_DELAY`), zero-copy GPU NV12→BGRA BT.709 HLSL shader on a triple-buffered `DXGI_SWAP_EFFECT_FLIP_DISCARD` swapchain, Windows `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` frame pacer, and Opus→WASAPI audio playback. |
| **`desktop/uvs-win`** | Dedicated Win32 GUI thread: chromeless borderless window (`WM_NCCALCSIZE` + DWM rounded corners), `19 DIP` top brand bezel with 4× supersampled SDF logo (`brand.rs`), `22 DIP` bottom nav bar (`◁ ○ ↻ ⚙`), exact aspect-ratio-locked `WM_SIZING` + rotation auto-snap, 2-finger pinch-to-zoom (`TOOL_TYPE_FINGER`), bidirectional `WM_CLIPBOARDUPDATE` text/DIB/PNG clipboard sync (`clipboard.rs`), OLE `IDropTarget` + `WM_DROPFILES` Explorer drag-and-drop (`drop_target.rs`), lossless `AtomicU64` resize tracking, and Win11 taskbar `AppUserModelID` properties. |
| **`desktop/uvs-ui`** | Slint popup (`Settings`, `Wireless`, `Apps`) and Windows 11 system tray (`tray-icon`). |
| **`desktop/uvs-app`** | Main GUI/CLI binary (`unstablevs.exe`), persistent `%APPDATA%\UnstableVS\config.toml`, auto-deployment of embedded `uvs-server.jar` and `uvs-companion.apk`, streaming file/image transfer (`transfer.rs`), PTS-accurate Smooth Video render loop, and `bench` diagnostics. |
| **`desktop/uvs-installer`** | Standalone self-extracting Windows 11 GUI installer & uninstaller (`UnstableVS-Setup.exe`). |
| **`android/server`** | Vendored fork of `scrcpy-server` v5.1 (`uvs-5.1`) executed via `adb shell app_process` as `shell` (no root). Patched for `uvs` socket namespace, `list_apps_with_icons`, `direct_tcp_port` wireless transport, and clipboard echo suppression / fallback sync (see [`android/server/PATCHES.md`](../android/server/PATCHES.md)). |
| **`android/companion`** | Lightweight Kotlin APK (`com.unstablevs.companion`) providing `HomeActivity` (clean virtual-display home screen with real Android `AppWidgetHost` widgets, wallpaper, swipe-up App Drawer, and swipe-down Quick Settings/Volume menu), plus `ShareFileProvider` (`OpenableColumns` + MIME detection) & `ShareTrampolineActivity` (virtual-display `ACTION_SEND`/`ACTION_SEND_MULTIPLE` chooser and clipboard image paste). |

## Transport & Performance Design

- **USB Connections:** Video, audio, and control streams run over local `adb forward tcp:0 localabstract:uvs_<scid>` tunnels.
- **Wireless Connections (`IP:PORT`):** UnstableVS automatically opens an ephemeral Direct TCP listener (`direct_tcp_port`) on the phone, accepts the session's video/audio/control sockets with `TCP_NODELAY` and WMM QoS (`DSCP AF41` Video / `DSCP EF` Audio & Control), and closes the listening socket immediately after accepting. This eliminates `adbd` ↔ `adb.exe` single-socket multiplexing stalls and sustains ~60 FPS over 5 GHz Wi-Fi/hotspot (with automatic fallback to `adb forward` if direct TCP is blocked by AP isolation).
- **PTS-Accurate Smooth Video Pacing:** Frames carry their original Android MediaCodec presentation timestamps (`pts_us`). A zero-drift playout anchor absorbs 5 GHz Wi-Fi A-MPDU radio bursts into a bounded ~50 ms cushion so 24 / 30 / 60 FPS video plays evenly without stutter, while idle-to-active clicks render immediately with 0 ms wait.
