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

## Planned
- **Milestone 4 — Polish & Distribution:**
  - Single-process multi-display multiplexing for lower RAM usage when popping out multiple independent app windows simultaneously.
  - Code-signed GitHub Releases & optional MSIX packaging.
