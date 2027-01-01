# Publishing & Selling Virtual Stream on the Microsoft Store

This guide walks through registering on Microsoft Partner Center, building the Store-ready `.msix` package, passing the Windows App Certification Kit (WACK), and submitting **Virtual Stream — Mirror & Control Phone** without violating any Microsoft Store or open-source license policy.

---

## 1. Compliance Built Into UnstableVS

Every technical and legal requirement for selling on the Microsoft Store is already handled in the codebase:

1. **Android SDK License Agreement (`adb.exe`):**
   - `scripts/build-msix.ps1` **never bundles** Google's prebuilt `adb.exe`, `AdbWinApi.dll`, or `AdbWinUsbApi.dll` (and enforces a hard build check to prevent accidental inclusion).
   - On first run, if `adb.exe` is not already installed on the PC, UnstableVS shows a clean consent banner allowing the user to download official Platform-Tools directly from Google (`https://dl.google.com/android/repository/platform-tools-latest-windows.zip`) into `%LOCALAPPDATA%\UnstableVS\platform-tools\` or locate an existing `adb.exe`.
   - All `adb.exe` subprocesses execute with a writable working directory (`%LOCALAPPDATA%\UnstableVS\`), avoiding `Access Denied` errors inside the read-only `WindowsApps` package folder.
2. **FFmpeg LGPL-3.0 §4 Compliance Inside Sealed MSIX:**
   - UnstableVS dynamically links unmodified `lgpl-shared` builds (`avcodec-63.dll`, `avutil-61.dll`, `swresample-7.dll`) with zero GPL components.
   - `desktop/uvs-app/build.rs` configures MSVC `/DELAYLOAD:avcodec-63.dll` and `/DELAYLOAD:avutil-61.dll`, and `main()` preloads user-provided replacement DLLs from `%LOCALAPPDATA%\UnstableVS\ffmpeg\` before first FFmpeg use — so users can freely swap LGPL FFmpeg builds even inside a signed Microsoft Store package.
   - **Settings → About** exposes the FFmpeg LGPL notice, source code link (`https://git.ffmpeg.org/ffmpeg.git`), and a one-click **Open FFmpeg Folder** button.
3. **Slint Royalty-Free Desktop License 2.0:**
   - Permits commercial/paid Windows desktop distribution at **$0 royalty** with visible `"Powered by Slint"` attribution (displayed in the app footer and **Settings → About**).
4. **Store Certification VM Resilience:**
   - `D3DContext::new()` automatically falls back from hardware D3D11 + `VIDEO_SUPPORT` → standard hardware D3D11 → software **WARP**, so UnstableVS launches cleanly on headless/Hyper-V Store certification VMs without physical GPUs.
   - Closing the onboarding window cleanly shuts down the app with zero background processes left behind.
5. **Local-First Privacy Policy:**
   - Included at `PRIVACY_POLICY.md` and linked inside **Settings → About**.

---

## 2. Register & Reserve App Name in Microsoft Partner Center

1. Sign up as an **Individual Developer** at https://partner.microsoft.com/dashboard (free for individual developers; complete identity verification and payout/tax profile to enable paid apps).
2. Go to **Apps and games → New product → MSIX or PWA app**.
3. Reserve your app name: **`Virtual Stream — Mirror & Control Phone`**.
4. Open **Product management → Product Identity** and note the exact three values assigned by Microsoft:
   - `Package/Identity/Name` (e.g. `12345RupeshRanjan.VirtualStream`)
   - `Package/Identity/Publisher` (e.g. `CN=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX`)
   - `Package/Properties/PublisherDisplayName` (e.g. `Rupesh Ranjan`)

---

## 3. Build the Store MSIX Package

Run from PowerShell in the repo root using your exact Partner Center values:

```powershell
.\scripts\build-msix.ps1 `
    -IdentityName "YOUR_PARTNER_CENTER_IDENTITY_NAME" `
    -Publisher "CN=YOUR_PARTNER_CENTER_PUBLISHER_GUID" `
    -PublisherDisplayName "Rupesh Ranjan" `
    -DisplayName "Virtual Stream — Mirror & Control Phone" `
    -ShortName "Virtual Stream"
```

This builds `dist\VirtualStream_<version>_x64.msix` (unsigned — **do NOT pass `-TestSign` for Partner Center upload**, because Microsoft Store signs MSIX packages automatically on ingestion).

### Optional: Local WACK Validation Before Upload

To run Microsoft's official **Windows App Certification Kit (WACK)** locally first:

```powershell
.\scripts\build-msix.ps1 -TestSign
```

Then install the self-signed test certificate into `LocalMachine\TrustedPeople` (Admin PowerShell), install the `.msix`, and run **Windows App Cert Kit** (`C:\Program Files (x86)\Windows Kits\10\App Certification Kit\appcertui.exe`) against UnstableVS.

---

## 4. Partner Center Submission Fields (Ready to Copy-Paste)

### Pricing & Availability (Recommended Model)
- **Pricing:** Paid upfront (e.g., $4.99–$9.99) **with Free Trial enabled** (e.g., 7-day or 14-day free trial via Microsoft Store Commerce).
  - Microsoft enforces the trial and paid license automatically before app launch (zero custom billing server required), collects global VAT/sales tax, and pays you **85%** of net sales.
- **Alternative (0% Store Commission):** Set the app as Free and use your own external license-key checkout (Stripe / Lemon Squeezy / Paddle), and check *"This product allows users to make purchases, but does not use the Microsoft Store commerce system"* under Product Declarations.

### Restricted Capability Justification (`runFullTrust`)
Paste into **Submission options → Notes for certification**:

> **Why `runFullTrust` is required:**
> Virtual Stream is a native Rust/Win32 desktop application that renders hardware-accelerated Direct3D 11 (`D3D11VA`) video streams from the user's locally connected Android device, integrates native Win32 clipboard/OLE drag-and-drop continuity, and communicates with the local Android Debug Bridge (`adb.exe`) daemon over USB or local Wi-Fi.
>
> **How to test without an Android phone:**
> 1. Launch Virtual Stream. If Android SDK Platform-Tools (`adb.exe`) are not present on the test machine, the app displays the "One-Time Setup: Android Platform-Tools (ADB)" onboarding panel with consent to download official Platform-Tools from Google (`dl.google.com`) or locate an existing `adb.exe`.
> 2. You can inspect all tabs (**Settings**, **Wireless**, **Apps**, **About**) and verify local-first privacy, license disclosures, and clean shutdown without connecting a phone.
> 3. Live screen/app streaming requires an Android 11+ device connected over USB Debugging or Wireless Debugging on the same local network.

### Privacy Policy URL
Publish `PRIVACY_POLICY.md` (already in your GitHub repo) and enter:
`https://github.com/unstable91/Virtual-stream/blob/main/PRIVACY_POLICY.md`

### Store Listing Assets
- **App Logo (300×300 PNG):** `packaging/msix/Assets/StoreListing_300x300.png`
- **Desktop Screenshots:** Use your existing high-resolution Windows 11 screenshots in `docs/screenshots/` (16:9 PNG/JPG, 1366×768 or higher).
- **Age Rating:** Complete the IARC questionnaire (Utility / Productivity, no user-generated public content, no location sharing, no third-party social network) → **Everyone / PEGI 3**.
