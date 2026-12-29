# Patches applied on top of upstream scrcpy-server

Upstream: https://github.com/Genymobile/scrcpy, tag **v5.1** (`server/` directory), Apache-2.0.

The first commit touching this directory ("Vendor scrcpy-server v5.1 ...") is a pristine copy.
Every later change is listed here so the fork can be rebased onto new upstream tags.

| # | File | Change | Reason |
|---|------|--------|--------|
| 1 | `src/main/java/com/genymobile/scrcpy/device/DesktopConnection.java` | `SOCKET_NAME_PREFIX` `"scrcpy"` → `"uvs"` | Own abstract-socket namespace (`uvs_<scid>`), no collision with a concurrently running upstream scrcpy |
| 2 | `build.gradle` | `versionName "5.1"` → `"uvs-5.1"` | The server verifies the client version string; makes the fork's protocol identity explicit |
| 3 | `meson.build`, `build_without_gradle.sh`, `scripts/build-wrapper.sh` | removed | Only used by scrcpy's meson build; we build with Gradle |
| 4 | `Options.java`, `Device.java`, `Server.java` | Added `list_apps_with_icons=true\|meta` option | Emits structured `UVS_APP\t<sys>\t<pkg>\t<label>\t<base64_png_96x96>` lines for the Windows GUI app dock and taskbar `.ico` caching |
| 5 | `Options.java`, `Server.java`, `DesktopConnection.java`, `ControlChannel.java` | Added `direct_tcp_port=<port>` option with `TCP_NODELAY` and DSCP `AF41`/`EF` QoS | Bypasses `adbd`/`adb.exe` single-socket multiplexing for wireless devices, raising steady wireless throughput to ~60 FPS and eliminating 1s ADB tunnel stalls |
| 6 | `control/Controller.java` | Added `lastSyncedClipboard` echo suppression and allowed `getClipboard(COPY_KEY_NONE)` fallback poll when `clipboardAutosync=true` | Eliminates async `OnPrimaryClipChangedListener` echo back to Windows (preventing clipboard loops & non-ASCII typing clobber) while ensuring `GetClipboard` reliably catches OEM/screen-off listener misses |
| 7 | `device/Device.java`, `Server.java` | Added non-blocking `exportWallpaperForCompanionAsync()` on virtual display startup | Mirrors the phone's exact home wallpaper to `UnstableVS Home` on Android 13–16 ROMs that restrict normal apps from reading `WallpaperManager` |
| 8 | `audio/AudioPlaybackCapture.java`, `audio/FallbackAudioCapture.java`, `Server.java` | Retries `AudioPolicy` without `USAGE_VOICE_COMMUNICATION` if restricted, and wraps `playback` capture with automatic fallback to `REMOTE_SUBMIX` on Android < 13 | Routes 100% of phone audio exclusively to the PC and silences the phone speaker even on Android 14–16 OEM ROMs where `REMOTE_SUBMIX` leaks to speaker when Bluetooth disconnects |

## Planned (M2+)

- `list_apps` variant that also emits icons (PNG, base64) for the tray dock.
- Multi-display mode: one server process driving several virtual displays over a multiplexed connection (6 GB RAM devices).
- Share trampoline support (`am start --display <id>` helper) for drag-and-drop.

## Rebasing onto a new upstream tag

```powershell
git clone --depth 1 --branch vX.Y https://github.com/Genymobile/scrcpy.git $env:TEMP\scrcpy
# replace android/server with the new upstream copy, commit as "Vendor scrcpy-server vX.Y"
# then re-apply the patches above and bump UVS_SERVER_VERSION in desktop/uvs-app/build.rs
```
