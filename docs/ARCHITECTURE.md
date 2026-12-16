# UnstableVS Architecture

UnstableVS streams individual Android apps into independent, resizable Win32 windows on Windows 11 without mirroring the physical phone screen.

## Components

- **`desktop/uvs-proto`** — Pure-Rust binary wire protocol compatible with our vendored `scrcpy-server` v5.1 fork (`uvs-5.1`). Handles 12-byte media/session frame headers, control messages (touch, scroll, key, text, clipboard, resize, start_app), and device messages.
- **`desktop/uvs-adb`** — Native ADB host-protocol client (`127.0.0.1:5037`: `track-devices-l`, `sync:` push, `shell,v2,raw`, `forward`/`killforward`), mDNS auto-discovery (`_adb-tls-connect._tcp` and `_adb-tls-pairing._tcp`), and QR/code wireless pairing.
- **`desktop/uvs-media`** — Hardware-accelerated video decoding (`FFmpeg` + `D3D11VA` sharing our render `ID3D11Device` for zero-copy NV12→BGRA shader rendering on a flip-discard swapchain) plus Opus audio decoding to WASAPI (`cpal`).
- **`desktop/uvs-win`** — Dedicated Win32 window thread (per-monitor DPI v2, per-app `AppUserModelID`, aspect-preserving letterboxing, debounced flex-display resize, mouse/scroll/keyboard/Unicode-fallback input mapping).
- **`desktop/uvs-app`** — Binary `unstablevs.exe`: CLI, config store (`%APPDATA%\UnstableVS\config.toml`), and async `SessionManager` with auto-reconnect.
- **`android/server`** — Vendored fork of `scrcpy-server` v5.1 (`uvs-5.1`), run via `adb shell app_process` as `shell` (no root).
- **`android/companion`** — Lightweight Kotlin APK (Milestone 3/4) for `NotificationListenerService`, `ShareFileProvider`, and `ShareTrampolineActivity`.

## Transport Security

All traffic (video, audio, control, and M3/M4 companion traffic) runs over ADB tunnels (`adb forward` / `adb reverse`). On Wireless debugging (Android 11+), ADB itself uses mutually authenticated TLS established during QR/code pairing, so no extra LAN port is opened on the phone.
