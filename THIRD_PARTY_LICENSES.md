# Third-Party Licenses & Attribution

UnstableVS itself is licensed under the **Apache License, Version 2.0** (see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE)).

This document lists every vendored component, redistributed runtime binary, and direct Rust dependency used by UnstableVS, along with its license and compliance notes.

---

## 1. Vendored Source Code

| Component | Path | Upstream | License | Notes |
|---|---|---|---|---|
| **scrcpy-server** (v5.1 base) | `android/server/` | https://github.com/Genymobile/scrcpy | Apache-2.0 | Modified fork (`uvs-5.1`); all patches listed in [`android/server/PATCHES.md`](android/server/PATCHES.md). Copyright (C) 2018 Genymobile, 2018–2026 Romain Vimont. |

---

## 2. Redistributed Runtime Binaries

| Component | Files | Upstream | License | Compliance Notes |
|---|---|---|---|---|
| **FFmpeg** (n9.1 `lgpl-shared`) | `avcodec-63.dll`, `avutil-61.dll`, `swresample-7.dll` | https://ffmpeg.org/ ([BtbN builds](https://github.com/BtbN/FFmpeg-Builds)) | **LGPL-3.0** ([text](LICENSES/FFMPEG-LGPL-3.0.txt)) | Dynamically linked and delay-loaded unmodified LGPL-only build (zero GPL libraries linked). Users can freely replace these DLLs by dropping ABI-compatible FFmpeg DLLs into `%LOCALAPPDATA%\UnstableVS\ffmpeg\` (supported in both Microsoft Store MSIX and standalone builds per LGPL v3 §4). Source: https://git.ffmpeg.org/ffmpeg.git |
| **Android SDK Platform-Tools** | `adb.exe`, `AdbWinApi.dll`, `AdbWinUsbApi.dll` | https://developer.android.com/tools/releases/platform-tools | Android SDK License Agreement | **Not bundled in Microsoft Store MSIX builds.** On first run, users may locate an existing `adb.exe` or explicitly consent to download official Platform-Tools directly from Google (`dl.google.com`) into `%LOCALAPPDATA%\UnstableVS\platform-tools\`. |

> **Note:** Runtime binaries in `third_party/` and generated build outputs in `dist/` and `target/` are **not committed** to the Git repository; contributors fetch them cleanly via `scripts/fetch-deps.ps1`.

---

## 3. UI Toolkit Licensing Note (Slint)

UnstableVS uses [**Slint**](https://github.com/slint-ui/slint) (`slint` / `slint-build` 1.19) for the Settings popup (`uvs-ui`) and the Windows 11 Setup wizard (`uvs-installer`).

Slint is triple-licensed by SixtyFPS GmbH under:
- **GPL-3.0-only**, OR
- **Slint Royalty-Free Desktop/Mobile/Web License 2.0** (`LicenseRef-Slint-Royalty-free-2.0`, free for desktop apps with attribution), OR
- **Slint Commercial License 3.0** (`LicenseRef-Slint-Software-3.0`).

Prebuilt Windows binaries of UnstableVS use Slint under the **Slint Royalty-Free Desktop/Mobile/Web License 2.0** and display the required `"Powered by Slint"` attribution in both the Setup wizard and Settings popup (see https://slint.dev/licensing).

---

## 4. Direct Rust Dependencies (`Cargo.toml`)

All direct Rust dependencies from crates.io:

| Crate | Version | License (SPDX) | Purpose |
|---|---|---|---|
| `anyhow` | 1.x | `MIT OR Apache-2.0` | Application error handling |
| `base64` | 0.23 | `MIT OR Apache-2.0` | App icon transport decoding |
| `bytes` | 1.x | `MIT` | Protocol buffer framing |
| `clap` | 4.x | `MIT OR Apache-2.0` | CLI argument parsing |
| `cpal` | 0.18 | `Apache-2.0` | Low-latency Windows WASAPI audio playback |
| `crossbeam-channel` | 0.5 | `MIT OR Apache-2.0` | Lock-free render & UI channels |
| `ffmpeg-next` | 9.1 | `WTFPL` | Safe/FFI bindings to dynamically linked FFmpeg LGPL DLLs |
| `flate2` | 1.x | `MIT OR Apache-2.0` | GZip decompression for self-extracting installer |
| `hex` | 0.4 | `MIT OR Apache-2.0` | SHA-256 hex digest encoding |
| `image` | 0.25 | `MIT OR Apache-2.0` | PNG & Windows `.ico` generation |
| `mdns-sd` | 0.23 | `Apache-2.0 OR MIT` | Zero-config `_adb-tls-connect._tcp` mDNS discovery |
| `parking_lot` | 0.13 | `MIT OR Apache-2.0` | Fast mutexes for window/session registries |
| `qrcode` | 0.15 | `MIT OR Apache-2.0` | Android 11+ Wireless debugging QR pairing generator |
| `rand` | 0.10 | `MIT OR Apache-2.0` | Random session IDs & ephemeral Direct TCP port selection |
| `serde` | 1.x | `MIT OR Apache-2.0` | Configuration serialization |
| `sha2` | 0.11 | `MIT OR Apache-2.0` | Server JAR & companion APK deployment caching |
| `slint` / `slint-build` | 1.19 | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | Settings & Installer GUI |
| `thiserror` | 2.x | `MIT OR Apache-2.0` | Library error types |
| `tokio` | 1.x | `MIT` | Async TCP, ADB protocol & media I/O |
| `toml` | 1.x | `MIT OR Apache-2.0` | Persistent `%APPDATA%\UnstableVS\config.toml` |
| `tracing` / `tracing-subscriber` | 0.1 / 0.3 | `MIT` | Structured logging |
| `tray-icon` | 0.28 | `MIT OR Apache-2.0` | Windows 11 system tray integration |
| `windows` | 0.101 | `MIT OR Apache-2.0` | Official Microsoft Win32, D3D11, DXGI, DWM & Shell bindings |
