# UnstableVS

[![License](https://img.shields.io/github/license/unstable91/Virtual-stream?color=007ec6)](LICENSE)
[![Release](https://img.shields.io/github/v/release/unstable91/Virtual-stream?label=release&color=e05d44)](https://github.com/unstable91/Virtual-stream/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/unstable91/Virtual-stream/total?color=4c1)](https://github.com/unstable91/Virtual-stream/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/unstable91/Virtual-stream/ci.yml?branch=main&label=CI)](https://github.com/unstable91/Virtual-stream/actions/workflows/ci.yml)
[![Platform](https://img.shields.io/badge/Windows%2011%20%2B%20Android-11%2B-3DDC84?logo=android&logoColor=white)](#quick-start)
[![Rust](https://img.shields.io/badge/Rust-D3D11VA%20%2B%20Slint-000000?logo=rust&logoColor=white)](#repository-structure)

**Native Android-to-Windows 11 Virtual Phone & Continuity Engine**

UnstableVS streams an isolated off-screen Android Virtual Display directly into a sleek, hardware-accelerated Windows 11 desktop window over local Wi-Fi, mobile hotspot, or USB — **while your physical phone stays locked, dark, and untouched**.

No x86 emulators. No OEM lock-in. No root. No cloud relays.

---

## Screenshots

| Streaming YouTube on Windows 11 (D3D11VA Hardware Decode) | Real Android Device Inside an Isolated Virtual Display |
| :---: | :---: |
| ![UnstableVS streaming YouTube in a native Windows 11 window](docs/screenshots/virtual-phone-youtube.jpg) | ![UnstableVS running Android Settings on RMX5003 over Windows 11](docs/screenshots/virtual-phone-device.png) |

*Running live on Windows 11 with a realme NARZO 70 Turbo 5G (`RMX5003`, realme UI 7.0) — physical phone screen locked and off.*

---

## Key Features

- **Virtual Phone Mode (Physical Phone Off & Locked)** — Creates an isolated off-screen Android Virtual Display (`VIRTUAL_DISPLAY_FLAG_ALWAYS_UNLOCKED | OWN_DISPLAY_GROUP`) so you can open, switch, and use your real Android apps on Windows while your phone stays dark in your pocket.
- **Clean Real-Phone Launcher, Live Phone Wallpaper & Auto-Healing Widgets** — Includes a lightweight Kotlin companion (`UnstableVS Home`) that mirrors your phone's exact home wallpaper, hosts real Android `AppWidgetHost` widgets (auto-healing bindings across updates and reboots so widgets are never cleared), borderless app icons, a floating dock, a ViewHolder-recycled 60 FPS searchable App Drawer, a frosted **Recent Apps / App Switcher**, and a swipe-down Quick Settings & Volume menu.
- **Smooth ~60 FPS Wireless Streaming & Ultra-Low-Latency Input** — Uses a custom **Direct TCP** transport (`TCP_NODELAY` + WMM `DSCP AF41`/`EF` QoS), MediaTek/Qualcomm encoder tuning, DXGI frame-latency cap (`SetMaximumFrameLatency(1)`), zero-allocation video packet recycling, 200 Hz coalesced touch/drag input, and an **interactive-aware PTS Smooth Video pacer** (`<= 8 ms` tactile response while interacting, `55 ms` jitter cushion for steady 24/30/60 FPS video).
- **Zero-Copy Hardware Video & Audio** — FFmpeg `D3D11VA` hardware decoding shares a single `ID3D11Device` with an HLSL NV12→BGRA shader renderer (`<1 ms` decode+render on integrated Intel UHD / NVIDIA GPUs) plus 48 kHz Opus → Windows WASAPI audio playback.
- **Native Windows 11 Window Craft** — Chromeless dark window (`WM_NCCALCSIZE` + DWM rounded corners), ultra-slim `19 DIP` top bezel with custom UnstableVS emblem & tiny `─ □ ✕` buttons, compact `22 DIP` bottom bar (`◁ ○ ⧉` + `↻ ⚙`), **exact aspect-ratio-locked resizing** (with auto-snap on portrait ↔ landscape rotation), and **2-finger pinch-to-zoom** (Precision Touchpad 2-finger pinch, `Ctrl + Scroll`, and `Ctrl + Drag`).
- **Universal Bidirectional Clipboard Sync** — Real-time Windows ↔ Android copy & paste for text, OTPs, and clipboard images (`Win+Shift+S` screenshots / copied images via `Ctrl + V`) with sequence-number & content echo suppression and a live Settings toggle.
- **Drag-and-Drop File Sharing** — Drag one or multiple files directly from Windows Explorer onto the phone window to stream them into `/sdcard/Download/UnstableVS`, index them into Android Gallery/MediaStore, and open Android's native Share Sheet right inside the virtual display window.
- **Zero-Config Wireless Connectivity** — Supports USB, Android 11+ **Wireless debugging** (mDNS + QR code pairing), and one-click **Mobile Hotspot / Wi-Fi TCP `5555`** mode with automatic hotspot gateway discovery and auto-reconnect.
- **Single-File Windows 11 Installer** — Standalone `UnstableVS-Setup.exe` installs cleanly to `%LOCALAPPDATA%\UnstableVS` (no admin/UAC prompt), creates Desktop & Start Menu shortcuts, and registers in Windows Installed Apps with full uninstall support.
- **Local-First Privacy** — 100% of video, audio, and input traffic stays on your local USB cable, Wi-Fi LAN, or personal hotspot. Zero cloud accounts or external servers.

---

## Quick Start

### 1. Prepare Your Android Phone (One-Time Setup)
1. Enable **Developer options** (*Settings → About phone → tap Build number 7 times*).
2. Enable **USB debugging** (and **Wireless debugging** on Android 11+ if pairing over Wi-Fi).
3. **realme UI / ColorOS / OnePlus users:** Turn **ON** *"Disable permission monitoring"* and *"Disable ADB authorization timeout"* in Developer options (see [`docs/TROUBLESHOOTING.md`](docs/TROUBLESHOOTING.md)).

### 2. Install & Run on Windows 11
- Download **`UnstableVS-Setup.exe`** from the [Latest GitHub Release](https://github.com/unstable91/Virtual-stream/releases/latest) (or build it via `.\scripts\build-installer.ps1`) and double-click to install — no admin rights needed.
- Launch **UnstableVS** from your Desktop or Start Menu.
- Connect via USB (or pair wirelessly in `⚙ Settings → Wireless`). Your Virtual Phone opens automatically.

### 3. Wireless Over Mobile Hotspot (`ADB TCP 5555`)
1. Plug in USB once and open **`⚙ → Wireless`**.
2. Click **Enable Wireless (5555)** — UnstableVS automatically switches `adbd` to TCP mode, detects your phone's hotspot IP, and connects wirelessly.
3. Unplug USB. On future launches, UnstableVS auto-reconnects to your hotspot automatically.

---

## Controls & Gestures

| Action | Input |
|---|---|
| **Tap / Drag / Scroll** | Left-click, drag, mouse wheel |
| **Back** | Right-click, Mouse Back (`XButton1`), `Alt + ←`, or `◁` button |
| **Home (UnstableVS Home)** | Middle-click, `Alt + H`, bottom-edge swipe up, or `○` button |
| **App Switcher / Previous App** | **`⧉`** button, `Alt + S`, Mouse Forward (`XButton2`) — **double-click `⧉`** or **`Ctrl + Tab`** to jump straight to the previous app |
| **2-Finger Pinch-to-Zoom** | Laptop touchpad **2-finger pinch**, **`Ctrl + Mouse Wheel`**, or **`Ctrl + Left-Drag`** (zoom & rotate) |
| **Copy / Cut / Paste (PC ↔ Phone)** | **`Ctrl + C`** / **`Ctrl + X`** / **`Ctrl + V`** (text & clipboard images; also `Alt + C` / `Alt + X` / `Alt + V` for Android hardware copy/cut/paste) |
| **Share Files to Phone** | **Drag & drop** one or more files from Windows Explorer directly onto the phone window |
| **Rotate Screen** | `Alt + R` or `↻` button (window auto-snaps aspect ratio) |
| **Open App Drawer** | Swipe up on Home screen (or tap `⌃`) |
| **Quick Settings & Volume** | Swipe down from top of Home screen (or tap status bar) |
| **Add Real Android Widgets** | Long-press empty wallpaper on Home screen → **Add Android Widget** |
| **Stream Settings / Wireless / Apps** | Click `⚙` on the bottom bar (or system tray icon) |

---

## Building From Source

### Prerequisites (Windows 11 x64)
- **Rust** (`rustup` — toolchain pinned in `rust-toolchain.toml`)
- **Visual Studio 2022 Build Tools** (Desktop development with C++)
- **LLVM / libclang** (`C:\Program Files\LLVM\bin` for `ffmpeg-next` bindings)
- **JDK 17 or 21** + **Android SDK** (`ANDROID_HOME` with `platform-tools` & `android-35`)

### Build Steps (PowerShell)

```powershell
# 1. Fetch LGPL FFmpeg shared DLLs and official Android Platform-Tools (into third_party/)
.\scripts\fetch-deps.ps1

# 2. Build Android server (uvs-server.jar), companion (uvs-companion.apk), and Rust host
.\scripts\build-all.ps1 -Release

# 3. (Optional) Build standalone single-file Windows 11 installer -> dist\UnstableVS-Setup.exe
.\scripts\build-installer.ps1
```

### Running Tests & Lints

```powershell
. .\scripts\dev-env.ps1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

---

## Repository Structure

```text
UnstableVS/
├── android/
│   ├── server/          # Vendored scrcpy-server v5.1 fork (uvs-5.1; see PATCHES.md)
│   └── companion/       # Lightweight Kotlin APK: UnstableVS Home (AppWidgetHost + App Drawer)
├── desktop/
│   ├── uvs-proto/       # scrcpy v5.1 binary wire protocol & ServerArgs builder
│   ├── uvs-adb/         # Native ADB host-protocol client, mDNS discovery & QR pairing
│   ├── uvs-media/       # FFmpeg D3D11VA HW decoder, zero-copy NV12→BGRA renderer, Opus WASAPI
│   ├── uvs-win/         # Chromeless Win32 window, aspect-ratio lock, pinch-to-zoom, SDF logo
│   ├── uvs-ui/          # Slint Settings / Wireless / Apps popup & Windows System Tray
│   ├── uvs-app/         # Main executable (unstablevs.exe) & PTS Smooth Video render loop
│   └── uvs-installer/   # Standalone Windows 11 GUI installer & uninstaller (UnstableVS-Setup.exe)
├── docs/                # Architecture, Wire Protocol, Roadmap, and OEM Troubleshooting
└── scripts/             # Dependency fetcher, full build, and SFX installer packaging scripts
```

---

## Documentation

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — System design, media pipeline, and transport modes
- [`docs/PROTOCOL.md`](docs/PROTOCOL.md) — Wire protocol (`uvs-5.1`) and Direct TCP details
- [`docs/TROUBLESHOOTING.md`](docs/TROUBLESHOOTING.md) — OEM notes (realme UI / ColorOS / MediaTek) & tips
- [`docs/ROADMAP.md`](docs/ROADMAP.md) — Completed milestones and upcoming features
- [`CHANGELOG.md`](CHANGELOG.md) — Release history
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — How to build, test, and contribute
- [`SECURITY.md`](SECURITY.md) — Local-first security model & vulnerability reporting

---

## License & Attributions

UnstableVS is licensed under the **Apache License, Version 2.0** — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

Third-party components (including the vendored `scrcpy-server` fork, dynamically linked LGPL-2.1 FFmpeg libraries, Android SDK Platform-Tools, Slint UI toolkit, and Rust crates) are fully documented in [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md).
