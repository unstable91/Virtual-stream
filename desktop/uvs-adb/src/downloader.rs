//! Consent-based downloader for official Google Android SDK Platform-Tools (`adb.exe`).
//!
//! Microsoft Store MSIX packages must not redistribute Google's prebuilt `platform-tools`
//! binaries directly under the Android SDK License Agreement. Instead, UnstableVS either uses
//! an existing `adb.exe` on the user's PC or, with explicit user consent, downloads the
//! official archive directly from Google (`dl.google.com`) over Windows Schannel HTTPS
//! (`WinHTTP`) and extracts only the required ADB files into `%LOCALAPPDATA%\UnstableVS\platform-tools\`.

use std::ffi::c_void;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::Crc;
use flate2::read::DeflateDecoder;
use tracing::info;
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_FLAG_NUMBER64,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest,
};
use windows::core::{PCWSTR, w};

use crate::AdbError;

/// Official Google Android SDK Platform-Tools (Windows) download URL.
pub const PLATFORM_TOOLS_URL: &str =
    "https://dl.google.com/android/repository/platform-tools-latest-windows.zip";
/// Android SDK Terms & Conditions URL displayed before downloading.
pub const ANDROID_SDK_TERMS_URL: &str = "https://developer.android.com/studio/terms";

const HOST_W: PCWSTR = w!("dl.google.com");
const PATH_W: PCWSTR = w!("/android/repository/platform-tools-latest-windows.zip");
const USER_AGENT_W: PCWSTR = w!("UnstableVS/0.1 (Windows NT 10.0; Win64; x64)");

/// Maximum accepted ZIP size (64 MiB) to guard against malformed responses.
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum uncompressed single file size (32 MiB) to prevent zip bombs.
const MAX_SINGLE_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// Strictly allowlisted leaf filenames extracted from `platform-tools/`.
const ALLOWED_FILES: [&str; 5] = [
    "adb.exe",
    "AdbWinApi.dll",
    "AdbWinUsbApi.dll",
    "NOTICE.txt",
    "source.properties",
];

/// Required files that must exist after extraction for ADB to function.
const REQUIRED_FILES: [&str; 3] = ["adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll"];

/// Writable per-user directory where downloaded Platform-Tools are installed.
pub fn managed_platform_tools_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("UnstableVS").join("platform-tools")
}

/// Download official Google Android SDK Platform-Tools directly from `dl.google.com`
/// over HTTPS and extract `adb.exe` + WinUSB DLLs into `dest_dir`.
///
/// Calls `on_progress(downloaded_bytes, total_bytes_opt)` as bytes arrive.
/// Returns the full path to the extracted `adb.exe`.
pub fn download_and_install_platform_tools<F>(
    dest_dir: &Path,
    mut on_progress: F,
) -> Result<PathBuf, AdbError>
where
    F: FnMut(u64, Option<u64>),
{
    info!(url = PLATFORM_TOOLS_URL, dest = %dest_dir.display(), "Downloading official Android SDK Platform-Tools");
    let zip_bytes = download_https_google_platform_tools(&mut on_progress)?;
    extract_platform_tools_zip(&zip_bytes, dest_dir)
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn download_https_google_platform_tools<F>(on_progress: &mut F) -> Result<Vec<u8>, AdbError>
where
    F: FnMut(u64, Option<u64>),
{
    unsafe {
        let session = WinHttpHandle(WinHttpOpen(
            USER_AGENT_W,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(AdbError::CommandFailed(
                "WinHttpOpen failed (check Windows network settings)".into(),
            ));
        }

        let connect = WinHttpHandle(WinHttpConnect(
            session.0,
            HOST_W,
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connect.0.is_null() {
            return Err(AdbError::CommandFailed(
                "WinHttpConnect to dl.google.com failed".into(),
            ));
        }

        let request = WinHttpHandle(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            PATH_W,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(AdbError::CommandFailed("WinHttpOpenRequest failed".into()));
        }

        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .map_err(|e| AdbError::CommandFailed(format!("HTTPS request failed: {e}")))?;

        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| AdbError::CommandFailed(format!("HTTPS response failed: {e}")))?;

        let mut status_code: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        let mut idx: u32 = 0;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status_code as *mut u32).cast()),
            &mut status_len,
            &mut idx,
        )
        .map_err(|e| AdbError::CommandFailed(format!("Failed reading HTTP status: {e}")))?;

        if status_code != 200 {
            return Err(AdbError::CommandFailed(format!(
                "Google download server returned HTTP {status_code}"
            )));
        }

        let mut content_len: u64 = 0;
        let mut cl_size: u32 = std::mem::size_of::<u64>() as u32;
        let mut cl_idx: u32 = 0;
        let total_opt = if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
            PCWSTR::null(),
            Some((&mut content_len as *mut u64).cast()),
            &mut cl_size,
            &mut cl_idx,
        )
        .is_ok()
            && content_len > 0
        {
            if content_len as usize > MAX_ARCHIVE_BYTES {
                return Err(AdbError::CommandFailed(format!(
                    "Platform-Tools archive unexpectedly large ({content_len} bytes)"
                )));
            }
            Some(content_len)
        } else {
            None
        };

        let mut data = Vec::with_capacity(total_opt.unwrap_or(8 * 1024 * 1024) as usize);
        on_progress(0, total_opt);

        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &mut avail)
                .map_err(|e| AdbError::CommandFailed(format!("WinHttpQueryDataAvailable: {e}")))?;
            if avail == 0 {
                break;
            }
            let chunk_len = (avail as usize).min(64 * 1024);
            if data.len().saturating_add(chunk_len) > MAX_ARCHIVE_BYTES {
                return Err(AdbError::CommandFailed(
                    "Download exceeded maximum allowed Platform-Tools archive size".into(),
                ));
            }
            let old_len = data.len();
            data.resize(old_len + chunk_len, 0);
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                data[old_len..].as_mut_ptr().cast(),
                chunk_len as u32,
                &mut read,
            )
            .map_err(|e| AdbError::CommandFailed(format!("WinHttpReadData failed: {e}")))?;
            data.truncate(old_len + read as usize);
            if read == 0 {
                break;
            }
            on_progress(data.len() as u64, total_opt);
        }

        if data.is_empty() {
            return Err(AdbError::CommandFailed(
                "Downloaded Platform-Tools archive was empty".into(),
            ));
        }
        Ok(data)
    }
}

/// Extract allowlisted `platform-tools/` ADB files from a ZIP archive with CRC-32 validation
/// and Zip-Slip path traversal protection.
pub fn extract_platform_tools_zip(zip_bytes: &[u8], dest_dir: &Path) -> Result<PathBuf, AdbError> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    const LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];

    if zip_bytes.len() < 22 {
        return Err(AdbError::CommandFailed(
            "Invalid ZIP archive (too small)".into(),
        ));
    }

    // Locate End of Central Directory record (may have a trailing comment up to 65535 bytes).
    let search_start = zip_bytes.len().saturating_sub(22 + 65535);
    let mut eocd_pos = None;
    for i in (search_start..=zip_bytes.len() - 22).rev() {
        if zip_bytes[i..i + 4] == EOCD_SIG {
            let comment_len = read_u16(zip_bytes, i + 20) as usize;
            if i + 22 + comment_len == zip_bytes.len() {
                eocd_pos = Some(i);
                break;
            }
        }
    }
    let eocd = eocd_pos.ok_or_else(|| {
        AdbError::CommandFailed("Invalid ZIP archive (missing End of Central Directory)".into())
    })?;

    let entry_count = read_u16(zip_bytes, eocd + 10) as usize;
    let cd_size = read_u32(zip_bytes, eocd + 12) as usize;
    let cd_offset = read_u32(zip_bytes, eocd + 16) as usize;
    if cd_offset.saturating_add(cd_size) > zip_bytes.len() {
        return Err(AdbError::CommandFailed(
            "Corrupted ZIP central directory bounds".into(),
        ));
    }

    std::fs::create_dir_all(dest_dir)?;

    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos + 46 > cd_offset + cd_size || zip_bytes[pos..pos + 4] != CD_SIG {
            return Err(AdbError::CommandFailed(
                "Corrupted ZIP central directory header".into(),
            ));
        }

        let method = read_u16(zip_bytes, pos + 10);
        let expected_crc = read_u32(zip_bytes, pos + 16);
        let comp_size = read_u32(zip_bytes, pos + 20) as usize;
        let uncomp_size = read_u32(zip_bytes, pos + 24) as u64;
        let name_len = read_u16(zip_bytes, pos + 28) as usize;
        let extra_len = read_u16(zip_bytes, pos + 30) as usize;
        let comment_len = read_u16(zip_bytes, pos + 32) as usize;
        let lfh_offset = read_u32(zip_bytes, pos + 42) as usize;

        let name_end = pos + 46 + name_len;
        if name_end > cd_offset + cd_size {
            return Err(AdbError::CommandFailed("Truncated ZIP entry name".into()));
        }
        let raw_name = String::from_utf8_lossy(&zip_bytes[pos + 46..name_end]);
        pos = name_end + extra_len + comment_len;

        let Some(canonical_leaf) = match_allowlisted_leaf(&raw_name) else {
            continue;
        };

        if uncomp_size > MAX_SINGLE_FILE_BYTES {
            return Err(AdbError::CommandFailed(format!(
                "ZIP entry {canonical_leaf} exceeds safety limit"
            )));
        }

        // Read corresponding Local File Header to locate exact payload start.
        if lfh_offset + 30 > zip_bytes.len() || zip_bytes[lfh_offset..lfh_offset + 4] != LFH_SIG {
            return Err(AdbError::CommandFailed(format!(
                "Corrupted ZIP local header for {canonical_leaf}"
            )));
        }
        let lfh_name_len = read_u16(zip_bytes, lfh_offset + 26) as usize;
        let lfh_extra_len = read_u16(zip_bytes, lfh_offset + 28) as usize;
        let data_start = lfh_offset + 30 + lfh_name_len + lfh_extra_len;
        let data_end = data_start.saturating_add(comp_size);
        if data_end > zip_bytes.len() {
            return Err(AdbError::CommandFailed(format!(
                "Truncated ZIP payload for {canonical_leaf}"
            )));
        }
        let comp_slice = &zip_bytes[data_start..data_end];

        let decoded: Vec<u8> = match method {
            0 => comp_slice.to_vec(),
            8 => {
                let mut decoder = DeflateDecoder::new(comp_slice);
                let mut out = Vec::with_capacity(uncomp_size as usize);
                let mut limited = decoder.by_ref().take(MAX_SINGLE_FILE_BYTES + 1);
                limited.read_to_end(&mut out)?;
                out
            }
            other => {
                return Err(AdbError::CommandFailed(format!(
                    "Unsupported ZIP compression method {other} for {canonical_leaf}"
                )));
            }
        };

        if decoded.len() as u64 != uncomp_size {
            return Err(AdbError::CommandFailed(format!(
                "Size mismatch extracting {canonical_leaf} (expected {uncomp_size}, got {})",
                decoded.len()
            )));
        }

        let mut crc = Crc::new();
        crc.update(&decoded);
        if crc.sum() != expected_crc {
            return Err(AdbError::CommandFailed(format!(
                "CRC-32 mismatch extracting {canonical_leaf} (archive corrupted)"
            )));
        }

        let target = dest_dir.join(canonical_leaf);
        write_atomic_file(&target, &decoded)?;
    }

    for req in REQUIRED_FILES {
        let p = dest_dir.join(req);
        if !p.is_file() {
            return Err(AdbError::CommandFailed(format!(
                "Downloaded Platform-Tools archive was missing required file '{req}'"
            )));
        }
    }

    let adb_exe = dest_dir.join("adb.exe");
    info!(path = %adb_exe.display(), "Official Android SDK Platform-Tools installed");
    Ok(adb_exe)
}

fn match_allowlisted_leaf(raw_name: &str) -> Option<&'static str> {
    let norm = raw_name.replace('\\', "/");
    if norm.starts_with('/') || norm.contains("..") || norm.contains(':') {
        return None;
    }
    let leaf = norm.strip_prefix("platform-tools/")?;
    if leaf.contains('/') || leaf.is_empty() {
        return None;
    }
    ALLOWED_FILES
        .iter()
        .copied()
        .find(|allowed| allowed.eq_ignore_ascii_case(leaf))
}

fn write_atomic_file(target: &Path, bytes: &[u8]) -> Result<(), AdbError> {
    let tmp = target.with_extension("uvs.tmp");
    std::fs::write(&tmp, bytes)?;
    if std::fs::rename(&tmp, target).is_err() {
        // On Windows, rename over an existing file can fail if present; replace cleanly.
        let _ = std::fs::remove_file(target);
        if let Err(e) = std::fs::rename(&tmp, target) {
            let _ = std::fs::remove_file(&tmp);
            return Err(AdbError::Io(e));
        }
    }
    Ok(())
}

#[inline]
fn read_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    /// Build a minimal valid standard ZIP archive in memory for testing extraction & validation.
    fn build_test_zip(entries: &[(&str, &[u8], bool, bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();

        for &(name, data, deflate, corrupt_crc) in entries {
            let lfh_offset = out.len() as u32;
            let mut crc_calc = Crc::new();
            crc_calc.update(data);
            let crc = if corrupt_crc {
                crc_calc.sum() ^ 0xDEAD_BEEF
            } else {
                crc_calc.sum()
            };

            let (method, payload): (u16, Vec<u8>) = if deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
                enc.write_all(data).unwrap();
                (8, enc.finish().unwrap())
            } else {
                (0, data.to_vec())
            };

            let name_bytes = name.as_bytes();
            // Local file header
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&payload);

            // Central directory header
            cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&lfh_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        // End of central directory
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn extracts_only_allowlisted_files_and_blocks_zip_slip() {
        let zip = build_test_zip(&[
            ("platform-tools/adb.exe", b"MZ_FAKE_ADB_BINARY", true, false),
            (
                "platform-tools/AdbWinApi.dll",
                b"FAKE_WINAPI_DLL",
                false,
                false,
            ),
            (
                "platform-tools/AdbWinUsbApi.dll",
                b"FAKE_WINUSB_DLL",
                true,
                false,
            ),
            (
                "platform-tools/fastboot.exe",
                b"SHOULD_BE_SKIPPED",
                true,
                false,
            ),
            ("../evil.exe", b"ZIP_SLIP_PAYLOAD", false, false),
            ("platform-tools/../escape.dll", b"ESCAPE", false, false),
        ]);

        let tmp = std::env::temp_dir().join(format!(
            "uvs_zip_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let adb_path = extract_platform_tools_zip(&zip, &tmp).expect("valid zip extracts cleanly");
        assert_eq!(adb_path, tmp.join("adb.exe"));
        assert_eq!(std::fs::read(&adb_path).unwrap(), b"MZ_FAKE_ADB_BINARY");
        assert_eq!(
            std::fs::read(tmp.join("AdbWinApi.dll")).unwrap(),
            b"FAKE_WINAPI_DLL"
        );
        assert_eq!(
            std::fs::read(tmp.join("AdbWinUsbApi.dll")).unwrap(),
            b"FAKE_WINUSB_DLL"
        );
        assert!(!tmp.join("fastboot.exe").exists());
        assert!(!tmp.parent().unwrap().join("evil.exe").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_corrupted_crc32() {
        let zip = build_test_zip(&[
            ("platform-tools/adb.exe", b"MZ_FAKE_ADB", true, true),
            ("platform-tools/AdbWinApi.dll", b"A", false, false),
            ("platform-tools/AdbWinUsbApi.dll", b"B", false, false),
        ]);
        let tmp = std::env::temp_dir().join(format!("uvs_zip_crc_{}", std::process::id()));
        let err = extract_platform_tools_zip(&zip, &tmp).unwrap_err();
        assert!(err.to_string().contains("CRC-32"), "unexpected err: {err}");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
