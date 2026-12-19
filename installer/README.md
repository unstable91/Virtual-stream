# UnstableVS Windows 11 Installer

UnstableVS ships a standalone, single-file native Windows 11 GUI installer (`dist/UnstableVS-Setup.exe`) built from [`desktop/uvs-installer`](../desktop/uvs-installer/).

## How It Works

1. **`desktop/uvs-installer`** is a lightweight Rust + Slint Win32 GUI application (`windows_subsystem = "windows"`, zero console window).
2. **`scripts/build-installer.ps1`** builds release binaries of `uvs-app` and `uvs-installer`, compresses the minimal runtime payload (`unstablevs.exe`, `avcodec-63.dll`, `avutil-61.dll`, `swresample-7.dll`, `adb.exe`, `AdbWinApi.dll`, `AdbWinUsbApi.dll`, plus `LICENSE.txt`, `NOTICE.txt`, and `THIRD_PARTY_LICENSES.md`) with GZip, and appends a verified self-extracting trailer (`UVSSFX01`) to produce `dist\UnstableVS-Setup.exe`.
3. Running `UnstableVS-Setup.exe`:
   - Installs cleanly into `%LOCALAPPDATA%\UnstableVS` (no admin / UAC prompt required).
   - Generates a high-resolution `unstablevs.ico` brand icon and creates optional **Desktop** and **Start Menu** shortcuts.
   - Registers UnstableVS in `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\UnstableVS` with an embedded uninstaller (`Uninstall-UnstableVS.exe --uninstall`) so **Windows Settings → Apps → Installed Apps** uninstalls cleanly.
   - Supports one-click **Update / Reinstall** when an existing installation is detected.

## Building the Installer

```powershell
.\scripts\build-all.ps1 -Release
.\scripts\build-installer.ps1
```

Output: `dist\UnstableVS-Setup.exe`.
