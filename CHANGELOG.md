# Changelog

All notable changes to UnstableVS are documented in this file.

## [Unreleased] — Milestones 3 & 4 (Continuity Bridge & Performance Optimization)

### Added
- **Universal Bidirectional Clipboard Sync (`uvs-win`, `uvs-app`, `android/server`):** Real-time Windows ↔ Android clipboard synchronization via a hidden `WM_CLIPBOARDUPDATE` listener with sequence-number and content-hash loop prevention, atomic `Ctrl+V` pasting for both text and Windows clipboard images (PNG / `CF_DIB` / `CF_DIBV5`), `Ctrl+C` / `Ctrl+X` + `WM_KILLFOCUS` safety sync, `Alt+C`/`Alt+X`/`Alt+V` shortcuts, and a live **Universal Clipboard Sync** toggle in Settings.
- **Windows Explorer Drag-and-Drop File Sharing (`uvs-win`, `uvs-adb`, `uvs-app`, `android/companion`):** Native OLE `IDropTarget` (with `WM_DROPFILES` fallback and top-bar drag-hover highlight) streaming files in 64 KiB chunks over ADB `sync:` into `/sdcard/Download/UnstableVS`, indexing into MediaStore (`ScanFile`), and launching Android's native `ACTION_SEND` / `ACTION_SEND_MULTIPLE` Share Sheet inside the active virtual display via `ShareFileProvider` + `ShareTrampolineActivity`.
- **Virtual Display App Switcher (`uvs-win`, `uvs-app`, `android/companion`):** Added compact `⧉` App Switcher button in the `22 DIP` nav bar (single-click opens a frosted Recent Apps overlay synced with active Android tasks; double-click or `Ctrl+Tab` toggles directly to the previous app; Mouse `XButton2` & `Alt+S` supported).
- **Live Real Phone Wallpaper Sync (`android/companion`, `android/server`):** Mirrors the connected phone's actual home wallpaper inside `UnstableVS Home` via async multi-layer loading (`WallpaperManager.getWallpaperFile`, `drawable`, live wallpaper thumbnail, background shell exporter, and `WallpaperColors` fallback) with automatic `ACTION_WALLPAPER_CHANGED` refresh.

### Fixed & Optimized
- **Auto-Healing Home Widgets:** Persists `(appWidgetId, provider ComponentName)` in both `SharedPreferences` and external storage (`home_widgets_v2.txt`) and transparently re-binds invalidated widget IDs across companion updates or phone reboots so user widgets are never cleared.
- **200 Hz Touch, Scroll & GPU Pipeline Optimizations:** Upgraded `WM_MOUSEMOVE` touch/pinch sampling from 66 Hz to 200 Hz with video-pixel deduplication, `WM_CAPTURECHANGED`/`WM_CANCELMODE` stuck-touch recovery, batched/coalesced TCP control writes, `IDXGIDevice1::SetMaximumFrameLatency(1)`, cached D3D11 constant buffer + skipped redundant backbuffer clears, zero-allocation video packet buffer recycling, interactive-aware Smooth Video PTS pacing (`<= 8 ms` cushion during touch/scroll/typing vs `55 ms` during passive video), single-command ADB companion startup, and `ViewHolder`-recycled App Drawer scrolling.

## [0.1.0] - 2026-12-19

### Added
- **Virtual Phone Mode (Physical Phone Off & Locked):** Launches an isolated off-screen Android Virtual Display (`VIRTUAL_DISPLAY_FLAG_ALWAYS_UNLOCKED | OWN_DISPLAY_GROUP`) directly into a native Windows 11 window while the physical phone stays dark and locked.
- **Direct TCP Wireless Transport & ~60 FPS Optimization:** Ephemeral Direct TCP sockets (`TCP_NODELAY` + WMM `DSCP AF41`/`EF` QoS) bypassing `adb forward` multiplexing over Wi-Fi/hotspot (with automatic `adb forward` fallback), MediaTek encoder tuning (`operating-rate=120,max-bframes=0,bitrate-mode=2`), and **PTS-accurate Smooth Video pacing** with a Settings toggle (`Smooth Video` vs `Low Latency`) and live `1% low` HUD telemetry.
- **Zero-Copy Hardware Media Pipeline (`uvs-media`):** FFmpeg `D3D11VA` hardware H.264/H.265 decoding sharing a single `ID3D11Device` with an HLSL NV12→BGRA BT.709 renderer (`<1 ms` decode+render) and Opus→WASAPI 48 kHz stereo audio output.
- **Native Windows 11 Window Craft (`uvs-win`):** Chromeless dark window (`WM_NCCALCSIZE` + DWM rounded corners), ultra-slim `19 DIP` top brand strip with 4× supersampled SDF UnstableVS logo & tiny `─ □ ✕` controls, compact `22 DIP` bottom bar (`◁ ○` + `↻ ⚙`), exact aspect-ratio-locked resizing + rotation auto-snap, and **2-finger pinch-to-zoom** (Precision Touchpad 2-finger pinch, `Ctrl+Scroll`, `Ctrl+Drag`).
- **Wireless Hotspot TCP `5555` & Android 11+ QR Pairing (`uvs-adb`, `uvs-ui`):** One-click Hotspot/Wi-Fi wireless enablement, automatic hotspot IP detection, Windows gateway auto-reconnect, mDNS discovery, and QR code wireless debugging pairing.
- **UnstableVS Home Companion (`android/companion`):** Clean real-phone virtual display launcher with full-bleed wallpaper, real Android `AppWidgetHost` widgets (auto-binding Clock/Weather + widget picker), borderless icons & floating dock, swipe-up searchable App Drawer, and swipe-down Quick Settings & Volume shade.
- **Standalone Windows 11 Installer (`desktop/uvs-installer`):** Single-file self-extracting GUI installer (`dist/UnstableVS-Setup.exe`) with Desktop/Start Menu shortcuts, Windows Installed Apps registration, and built-in uninstaller.
