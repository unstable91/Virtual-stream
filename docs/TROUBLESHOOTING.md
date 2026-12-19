# Troubleshooting & OEM Notes

## realme UI / ColorOS / OnePlus (e.g., realme Narzo 70 Turbo 5G / Dimensity 7300)

One-time setup in **Settings → Developer options**:

1. **Turn ON "Disable permission monitoring"** — required on ColorOS/realme UI so ADB shell can inject mouse/touch/keyboard events. Without it, clicks fail with `SecurityException: INJECT_EVENTS`.
2. **Turn ON "Disable ADB authorization timeout"** — prevents wireless pairing from expiring silently after 7 days.
3. **If an app refuses to open on the Virtual Display** (or opens on the physical screen instead), enable **"Force activities to be resizable"** and **"Enable freeform windows"** in Developer options, then reboot the phone.
4. **MediaTek hardware encoders (`c2.mtk.avc.encoder`)**:
   - UnstableVS rounds dimensions to multiples of 16, clamps the `1080p` preset to `960x2112` (within MediaTek's `2176` max height), and defaults to **720p + H.264 + 4 Mbps + 60 fps + Smooth Video**.
   - Avoid setting **30 fps** when watching 24–30 fps YouTube videos: Android's 30 fps frame-drop gate can discard alternating frames and drop playback to ~15 fps. Keep **Frame Rate = 60 fps** and **Codec = H.264** in `⚙ Settings`.

## Wireless Hotspot & Smooth 60 FPS Tips

- **Use 5 GHz Hotspot Band:** In your phone's Personal Hotspot settings, set **AP Band** to **5 GHz** for low jitter and steady ~60 FPS.
- **Direct TCP Fallback:** Wireless sessions automatically use Direct TCP (`TCP_NODELAY` + WMM Video QoS) for maximum smoothness. If your Wi-Fi router enforces AP client isolation, UnstableVS automatically falls back to `adb forward`.
- **Smooth Video vs Low Latency:** In `⚙ Settings → Video Pacing`, keep **Smooth Video** ON for watching YouTube/Instagram/movies (PTS-accurate pacing dramatically raises 1% low FPS), or switch to **Low Latency** for minimum input delay while typing or gaming.

## Locked Phone Behavior (Android 14–16)

- Virtual displays request `VIRTUAL_DISPLAY_FLAG_ALWAYS_UNLOCKED | OWN_DISPLAY_GROUP | TRUSTED` so your Virtual Phone remains usable while the physical phone screen stays off and locked.
- If your phone's OEM build blocks virtual display rendering while locked, disable Virtual Phone Mode in `⚙ Settings` and enable **Turn Physical Phone Screen Off** instead.

## Black Window on Banking / DRM Streaming Apps

Apps that set Android's `FLAG_SECURE` prevent capture on virtual displays. This is enforced by Android's SurfaceFlinger for security/DRM and cannot be bypassed without root.

## Real Android Widgets Not Appearing on Home Screen

UnstableVS automatically grants widget binding via `adb shell appwidget grantbind --package com.unstablevs.companion --user 0`. If you installed `UnstableVS Home` manually without ADB, run that command once or long-press the empty wallpaper → **Add Android Widget** to approve binding interactively.
