# UnstableVS Installer (Milestone 4)

Packaging options under evaluation for Milestone 4:

- **MSIX** (preferred for Windows 11): provides package identity so WinRT Action Center toasts with inline reply work without manual Start Menu shortcut/COM activator hacks, and cleanly bundles `unstablevs.exe`, FFmpeg LGPL DLLs, and `adb.exe`.
- **WiX v4 MSI**: fallback for sideloading without a code-signing certificate; requires creating a Start Menu shortcut with `System.AppUserModel.ID` and `ToastActivatorCLSID`.
