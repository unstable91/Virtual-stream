# Contributing to UnstableVS

Thank you for your interest in contributing to **UnstableVS**!

## Development Environment (Windows 11 x64)

1. Install **Rust** (`rustup`), **Visual Studio 2022 Build Tools** (C++ workload), **LLVM/libclang**, **JDK 17/21**, and **Android SDK** (`platform-tools` + API 35).
2. Fetch third-party runtime dependencies into `third_party/` (gitignored):
   ```powershell
   .\scripts\fetch-deps.ps1
   ```
3. Configure your PowerShell session:
   ```powershell
   . .\scripts\dev-env.ps1
   ```
4. Build Android + Rust artifacts:
   ```powershell
   .\scripts\build-all.ps1
   ```

## Quality Checks Before Opening a Pull Request

Every PR should pass:

```powershell
. .\scripts\dev-env.ps1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If you modify `android/server` or `android/companion`:
- Run `.\gradlew.bat :server:assembleRelease :companion:assembleDebug --no-daemon` inside `android/`.
- Document every change to `android/server/` in [`android/server/PATCHES.md`](android/server/PATCHES.md) so the vendored `scrcpy-server` fork stays cleanly rebaseable onto future upstream tags.

## Licensing

By contributing to UnstableVS, you agree that your contributions will be licensed under the **Apache License, Version 2.0** (see [`LICENSE`](LICENSE)). Please ensure any new dependency is compatible with Apache-2.0 and update [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) accordingly.
