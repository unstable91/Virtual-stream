# Security Policy

## Local-First Architecture

UnstableVS is designed to keep all device traffic strictly local:
- **Zero cloud relays or third-party accounts.** All video, audio, and input stays on your local USB cable, Wi-Fi LAN, or personal mobile hotspot.
- **USB & Android 11+ Wireless Debugging:** Authenticated via your PC's ADB RSA key (and mutually authenticated TLS for Android 11+ Wireless debugging).
- **Direct TCP Wireless Transport:** When streaming wirelessly, `uvs-server` binds a single-use ephemeral TCP port (`27200–27950`) on the phone, accepts only the session's video/audio/control sockets, and immediately closes the listening socket. Use Wireless TCP `5555` / Direct TCP only on trusted private networks or a WPA2/WPA3-protected personal hotspot — avoid untrusted public Wi-Fi networks, and switch back to **USB Only** in `⚙ Settings → Wireless` when finished if desired.

## Reporting a Vulnerability

If you discover a security vulnerability in UnstableVS:
1. **Do not** open a public issue with exploit details.
2. Open a private GitHub Security Advisory on the repository (or contact the maintainers privately) with reproduction steps and affected versions.
3. We will acknowledge receipt and coordinate a fix before public disclosure.
