# Privacy Policy — Virtual Stream (UnstableVS)

**Effective Date:** January 1, 2027  
**App Name:** Virtual Stream — Mirror & Control Phone (UnstableVS)  
**Publisher:** Rupesh Ranjan  
**Contact:** rupeshranjan.off@gmail.com  

## 1. Summary

**Virtual Stream** is a **local-first** Windows 11 desktop application for mirroring and controlling your personal Android device over USB or your local Wi-Fi/hotspot network.

**Virtual Stream does not collect, store, sell, or transmit your personal data to any external server.**

## 2. Data Handled Strictly Locally

While you use UnstableVS, the following data is processed **strictly in memory and over your direct local USB or local Wi-Fi/hotspot connection** between your Android phone and your Windows PC:

- **Screen video & app audio streams:** Encoded on your Android device and decoded/rendered locally on your Windows PC. Never recorded or uploaded.
- **Touch, mouse, and keyboard input:** Sent directly from your Windows PC to your Android device.
- **Clipboard sync (optional, toggleable in Settings):** Synchronizes copied text and images directly between your Windows clipboard and your Android device over your local connection. Never uploaded to any cloud service.
- **Drag-and-drop files:** Transferred directly from your Windows PC to your Android device over local ADB sync.
- **Local configuration & icon cache:** Stored strictly on your PC in `%APPDATA%\UnstableVS\config.toml` and `%LOCALAPPDATA%\UnstableVS\` (app settings, pinned app list, and cached app icons). You can delete these folders at any time.

## 3. Optional External Network Request (User-Initiated Only)

UnstableVS makes **zero background internet connections** and includes **zero analytics, ads, crash-reporting trackers, or third-party SDK telemetry**.

The only optional outbound HTTPS request occurs **only when you explicitly click "Download Official ADB"** during first-time setup or in **Settings → About**:

- UnstableVS downloads the official Android SDK Platform-Tools ZIP archive directly from Google (`https://dl.google.com/android/repository/platform-tools-latest-windows.zip`) to `%LOCALAPPDATA%\UnstableVS\platform-tools\`.
- That download is subject to Google's Privacy Policy and the Android SDK License Agreement (`https://developer.android.com/studio/terms`).
- You may instead point UnstableVS to an existing local `adb.exe` installation with zero internet access required.

## 4. Payments & Licensing (Microsoft Store)

When purchased through the Microsoft Store, payment processing, billing details, and license verification are handled entirely by Microsoft under the Microsoft Privacy Statement. UnstableVS never sees or stores your credit card or billing information.

## 5. Children's Privacy

UnstableVS does not knowingly collect personal information from anyone, including children under 13.

## 6. Changes & Contact

If this Privacy Policy is updated, the effective date above will be revised and the updated policy will be published in this repository and linked from the app's **About** tab.

Questions or requests? Email **rupeshranjan.off@gmail.com**.
