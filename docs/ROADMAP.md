# UnstableVS Roadmap

- **Milestone 1 (Core Connectivity & Streaming):** Automated mDNS/ADB QR pairing and reconnect, vendored `uvs-server.jar` build, D3D11VA hardware-decoded single-app virtual-display window with mouse/scroll/keyboard input, Opus audio output, and `bench` diagnostics.
- **Milestone 2 (Multi-Window & App Dock):** Slint system-tray popup with app icons (`list_apps_with_icons` server patch), search and pinning, multi-window sessions (plus single-process multi-display patch for 6 GB RAM phones), and taskbar pinning (`RelaunchCommand`/`RelaunchIconResource`).
- **Milestone 3 (Continuity Bridge):** Bidirectional text + image clipboard sync (`AddClipboardFormatListener`, loop prevention via sequence numbers) and Win32 `IDropTarget` Explorer drag-and-drop onto app windows via `ShareFileProvider` + `ShareTrampolineActivity`.
- **Milestone 4 (Notifications & Polish):** Companion `NotificationListenerService` over `adb reverse` → native Windows 11 Action Center toasts with inline reply, auto-start, and MSIX/MSI installer packaging.
