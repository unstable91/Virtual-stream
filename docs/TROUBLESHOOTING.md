# Troubleshooting & OEM Notes

## realme UI 7.0 / ColorOS (e.g., realme Narzo 70 Turbo 5G / RMX5003)

One-time setup in **Settings → Developer options**:

1. **Turn ON "Disable permission monitoring"** — required on ColorOS/realme UI so ADB shell can inject mouse/keyboard events. Without it, clicks fail with `SecurityException: INJECT_EVENTS`.
2. **Turn ON "Disable ADB authorization timeout"** — prevents wireless pairing from expiring silently after 7 days.
3. **Wireless debugging → Always allow on this network** when pairing.
4. **If an app refuses to open on a virtual display** (or opens on the phone screen instead), enable **"Force activities to be resizable"** and **"Enable freeform windows"** in Developer options, then reboot the phone.
5. **MediaTek encoders (`c2.mtk.avc.encoder`)**: UnstableVS automatically rounds virtual-display dimensions to multiples of 16 and defaults to H.264 to avoid MediaTek green/corrupt frame glitches. Use `--video-encoder <name>` if you need to select a specific encoder from `unstablevs encoders`.

## Locked Phone Behavior (Android 15/16)

- Virtual displays request `VIRTUAL_DISPLAY_FLAG_ALWAYS_UNLOCKED | OWN_DISPLAY_GROUP | TRUSTED`.
- If your OEM/Android 16 build obscures the virtual display when locked, use `--turn-screen-off` so the physical panel turns off without engaging the keyguard.

## Black Window on Banking / Streaming Apps

Apps that set Android's `FLAG_SECURE` prevent capture on virtual displays. This is enforced by Android's SurfaceFlinger and cannot be bypassed without root.
