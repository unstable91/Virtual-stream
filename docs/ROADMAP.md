# UnstableVS Roadmap

## Completed
- **Milestone 1 — Core Connectivity & Hardware Streaming:** Native ADB protocol client, mDNS + QR pairing, vendored `uvs-server.jar` (`uvs-5.1`), FFmpeg `D3D11VA` zero-copy GPU NV12→BGRA rendering, Opus→WASAPI audio, and headless `bench` diagnostics.
- **Milestone 2 — Virtual Phone UX, 60 FPS Wireless & Installer:**
  - Direct Virtual Phone streaming on launch while the physical phone stays off and locked.
  - One-click **Hotspot / Wi-Fi ADB TCP `5555`** mode with automatic hotspot IP detection and gateway auto-reconnect.
  - **Direct TCP wireless transport** (`TCP_NODELAY` + WMM QoS) + MediaTek encoder tuning + **PTS-accurate Smooth Video pacing** for ~60 FPS wireless playback.
  - Ultra-slim chromeless Win32 window with unified procedural UnstableVS logo, aspect-ratio-locked resizing + rotation auto-snap, and 2-finger pinch-to-zoom (touchpad pinch, `Ctrl+Scroll`, `Ctrl+Drag`).
  - Clean `UnstableVS Home` companion launcher with real Android `AppWidgetHost` widgets, wallpaper, swipe-up App Drawer, and swipe-down Quick Settings.
  - Standalone Windows 11 GUI installer (`UnstableVS-Setup.exe`) with Desktop/Start Menu shortcuts and Windows Installed Apps uninstaller registration.
- **Milestone 3 — Continuity Bridge:**
  - Real-time bidirectional text & image clipboard synchronization (`AddClipboardFormatListener` / `WM_CLIPBOARDUPDATE` with sequence-number + content loop suppression, atomic `Ctrl+V` paste for text & PNG/DIB screenshots, `Ctrl+C` / `Ctrl+X` + `WM_KILLFOCUS` safety sync, `Alt+C`/`Alt+X`/`Alt+V` shortcuts, and live Settings toggle).
  - Windows Explorer drag-and-drop file sharing directly onto the phone window via OLE `IDropTarget` (with `WM_DROPFILES` fallback), streaming 64 KiB ADB `sync:` push with top-bar progress, MediaStore indexing, and `ShareFileProvider` + `ShareTrampolineActivity` chooser on the active virtual display.
- **Milestone 4 — Optimization, Virtual App Switcher & Home Continuity:**
  - **Auto-Healing Android Widgets:** Persists `(appWidgetId, provider ComponentName)` in both `SharedPreferences` and external storage backup (`home_widgets_v2.txt`) with automatic re-binding after companion APK updates or reboots so user home widgets are never cleared.
  - **Live Real Phone Wallpaper Sync:** Mirrors the phone's exact home wallpaper inside `UnstableVS Home` via multi-layer async loading (`WallpaperManager.getWallpaperFile`, `drawable`, live wallpaper thumbnail, shell wallpaper exporter, and `WallpaperColors` fallback) with automatic `ACTION_WALLPAPER_CHANGED` refresh.
  - **Virtual Display App Switcher:** Compact `⧉` button in the `22 DIP` nav bar (single-click opens frosted Recent Apps switcher with live tasks & one-tap resume/close; double-click or `Ctrl+Tab` jumps straight to the previous app).
  - **End-to-End Latency & Throughput Optimizations:** 200 Hz deduplicated touch/drag & pinch input with `WM_CAPTURECHANGED`/`WM_CANCELMODE` stuck-touch recovery, batched/coalesced TCP control writes, `IDXGIDevice1::SetMaximumFrameLatency(1)` low-latency flip queue, cached D3D11 constant buffer & zero-redundant backbuffer clears, zero-allocation H.264/H.265 packet buffer pool, interactive-aware Smooth Video PTS pacer (`<= 8 ms` cushion during touch/scroll/typing vs `55 ms` during passive video), single-command ADB companion startup, and `ViewHolder`-recycled 60 FPS App Drawer scrolling.

## Future Ideas
- Single-process multi-display multiplexing for lower RAM usage when popping out multiple independent app windows simultaneously.
- Code-signed GitHub Releases & optional MSIX packaging.
