//! Windows 11 universal clipboard synchronization (text & images) with
//! sequence-number and content-hash loop prevention.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};
use parking_lot::Mutex;
use tracing::debug;
use uvs_proto::control::CLIPBOARD_TEXT_MAX_LEN;
use uvs_proto::utf8_truncate;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::core::w;

/// Maximum PNG payload accepted from the Windows clipboard (16 MiB).
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CLIPBOARD_IMAGE_DIM: u32 = 4096;

/// Clipboard update emitted by the Win32 `WM_CLIPBOARDUPDATE` listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardEvent {
    Text(String),
}

/// Shared state preventing Windows ↔ Android clipboard echo loops and allowing
/// live enable/disable from Settings without restarting streams.
#[derive(Debug)]
pub struct ClipboardSyncState {
    enabled: AtomicBool,
    has_written_seq: AtomicBool,
    last_written_seq: AtomicU32,
    last_synced_text: Mutex<Option<String>>,
}

impl Default for ClipboardSyncState {
    fn default() -> Self {
        Self::new(true)
    }
}

impl ClipboardSyncState {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            has_written_seq: AtomicBool::new(false),
            last_written_seq: AtomicU32::new(0),
            last_synced_text: Mutex::new(None),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
    }

    /// Clear cached text on new session / reconnect so the first copy always syncs.
    pub fn reset_session_cache(&self) {
        *self.last_synced_text.lock() = None;
    }

    /// Decide whether a Windows `WM_CLIPBOARDUPDATE` with `(seq, raw_text)` should be pushed
    /// to Android. Returns `Some(normalized_android_text)` if it is genuinely new.
    pub fn should_push_windows_text(&self, seq: u32, raw_windows_text: &str) -> Option<String> {
        if !self.is_enabled() {
            return None;
        }
        if self.has_written_seq.load(Ordering::SeqCst)
            && self.last_written_seq.load(Ordering::SeqCst) == seq
        {
            return None;
        }
        let norm = truncate_clipboard(&normalize_for_android(raw_windows_text));
        if norm.is_empty() {
            return None;
        }
        let mut last = self.last_synced_text.lock();
        if last.as_deref() == Some(norm.as_str()) {
            return None;
        }
        *last = Some(norm.clone());
        Some(norm)
    }

    /// Prepare Windows clipboard text for an explicit `Ctrl+V` / `Alt+V` paste into Android.
    /// Always returns `Some(normalized)` when non-empty (even if already synced) so the host
    /// sends `SetClipboard { paste: true }` atomically, while recording it to suppress echoes.
    pub fn prepare_manual_paste_to_device(&self, raw_windows_text: &str) -> Option<String> {
        if !self.is_enabled() {
            return None;
        }
        let norm = truncate_clipboard(&normalize_for_android(raw_windows_text));
        if norm.is_empty() {
            return None;
        }
        *self.last_synced_text.lock() = Some(norm.clone());
        Some(norm)
    }

    /// Decide whether a `DeviceMsg::Clipboard(device_text)` from Android should be written to
    /// the Windows clipboard. Returns `Some(normalized_android_text)` if genuinely new.
    pub fn should_apply_device_text(&self, device_text: &str) -> Option<String> {
        if !self.is_enabled() {
            return None;
        }
        let norm = truncate_clipboard(&normalize_for_android(device_text));
        if norm.is_empty() {
            return None;
        }
        let mut last = self.last_synced_text.lock();
        if last.as_deref() == Some(norm.as_str()) {
            return None;
        }
        *last = Some(norm.clone());
        Some(norm)
    }

    /// Record the Windows clipboard sequence number immediately after our own `SetClipboardData`.
    pub fn record_windows_write_seq(&self, seq: u32) {
        self.last_written_seq.store(seq, Ordering::SeqCst);
        self.has_written_seq.store(true, Ordering::SeqCst);
    }
}

/// Normalize line endings to `\n` for Android.
pub fn normalize_for_android(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Normalize line endings to `\r\n` for Windows apps (Notepad, Word, etc.) without doubling.
pub fn normalize_for_windows(text: &str) -> String {
    normalize_for_android(text).replace('\n', "\r\n")
}

fn truncate_clipboard(text: &str) -> String {
    utf8_truncate(text, CLIPBOARD_TEXT_MAX_LEN).to_owned()
}

struct OpenClipboardGuard;

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// Open the global Win32 clipboard with brief backoff retries (other apps like Chrome/Excel
/// briefly hold the clipboard lock right when `WM_CLIPBOARDUPDATE` fires).
fn open_clipboard_retry() -> Option<OpenClipboardGuard> {
    for attempt in 0..6 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Some(OpenClipboardGuard);
        }
        if attempt < 5 {
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    None
}

fn png_clipboard_format() -> u32 {
    static FMT: AtomicU32 = AtomicU32::new(0);
    let cached = FMT.load(Ordering::Relaxed);
    if cached != 0 {
        return cached;
    }
    let reg = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if reg != 0 {
        FMT.store(reg, Ordering::Relaxed);
    }
    reg
}

/// Read the current Windows clipboard sequence number.
pub fn clipboard_sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Read `CF_UNICODETEXT` from the Windows clipboard safely (bounded by `GlobalSize`).
pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_err() {
            return None;
        }
    }
    let _guard = open_clipboard_retry()?;
    unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
        let hglobal = HGLOBAL(handle.0);
        let byte_len = GlobalSize(hglobal);
        if byte_len < 2 {
            return None;
        }
        let ptr = GlobalLock(hglobal) as *const u16;
        if ptr.is_null() {
            return None;
        }
        let max_units = byte_len / 2;
        let slice = std::slice::from_raw_parts(ptr, max_units);
        let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(max_units);
        let text = String::from_utf16_lossy(&slice[..nul_pos]);
        let _ = GlobalUnlock(hglobal);
        Some(text)
    }
}

/// Write Android clipboard text into the Windows clipboard if it is genuinely new,
/// recording the resulting Windows clipboard sequence number before releasing the lock
/// so our own `WM_CLIPBOARDUPDATE` echo is guaranteed to be suppressed.
pub fn write_clipboard_text_tracked(state: &ClipboardSyncState, device_text: &str) -> bool {
    let Some(norm) = state.should_apply_device_text(device_text) else {
        return false;
    };
    let win_text = normalize_for_windows(&norm);
    let mut wide: Vec<u16> = win_text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    let Some(_guard) = open_clipboard_retry() else {
        debug!("Could not open Windows clipboard to apply Android clipboard update");
        return false;
    };

    unsafe {
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            return false;
        };
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);

        if EmptyClipboard().is_err() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }

        match SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hmem.0))) {
            Ok(_) => {
                // Sequence number increments synchronously inside SetClipboardData, BEFORE
                // CloseClipboard dispatches WM_CLIPBOARDUPDATE.
                let seq = GetClipboardSequenceNumber();
                state.record_windows_write_seq(seq);
                true
            }
            Err(_) => {
                // Ownership stays with caller only when SetClipboardData fails.
                let _ = GlobalFree(Some(hmem));
                false
            }
        }
    }
}

/// Fast non-blocking check: does the Windows clipboard hold an image (without text or file list)?
pub fn has_clipboard_image() -> bool {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok()
            || IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok()
        {
            return false;
        }
        let png_fmt = png_clipboard_format();
        (png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok())
            || IsClipboardFormatAvailable(CF_DIBV5.0 as u32).is_ok()
            || IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok()
    }
}

/// Read the current Windows clipboard image as PNG bytes (supports native `"PNG"`, `CF_DIBV5`, and `CF_DIB`).
pub fn read_clipboard_image_png() -> Option<Vec<u8>> {
    if !has_clipboard_image() {
        return None;
    }

    let png_fmt = png_clipboard_format();
    let (raw_png, raw_dib) = {
        let _guard = open_clipboard_retry()?;
        unsafe {
            if png_fmt != 0
                && IsClipboardFormatAvailable(png_fmt).is_ok()
                && let Some(bytes) = copy_clipboard_global_bytes(png_fmt)
                && bytes.len() <= MAX_CLIPBOARD_IMAGE_BYTES
                && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            {
                (Some(bytes), None)
            } else if IsClipboardFormatAvailable(CF_DIBV5.0 as u32).is_ok()
                && let Some(bytes) = copy_clipboard_global_bytes(CF_DIBV5.0 as u32)
            {
                (None, Some(bytes))
            } else if IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok()
                && let Some(bytes) = copy_clipboard_global_bytes(CF_DIB.0 as u32)
            {
                (None, Some(bytes))
            } else {
                (None, None)
            }
        }
    };

    if let Some(png) = raw_png {
        return Some(png);
    }
    let dib = raw_dib?;
    let png = dib_bytes_to_png(&dib)?;
    (png.len() <= MAX_CLIPBOARD_IMAGE_BYTES).then_some(png)
}

unsafe fn copy_clipboard_global_bytes(fmt: u32) -> Option<Vec<u8>> {
    let handle = unsafe { GetClipboardData(fmt) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 || size > 64 * 1024 * 1024 {
        return None;
    }
    let ptr = unsafe { GlobalLock(hglobal) } as *const u8;
    if ptr.is_null() {
        return None;
    }
    let out = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(out)
}

/// Convert raw Windows `CF_DIB` / `CF_DIBV5` bytes (24-bpp or 32-bpp, `BI_RGB` or `BI_BITFIELDS`,
/// bottom-up or top-down) into PNG bytes. Pure function for full unit testability.
pub fn dib_bytes_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let hdr_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if hdr_size < 40 || hdr_size > dib.len() {
        return None;
    }
    let width_i32 = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height_i32 = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?) as usize;

    if width_i32 <= 0 || height_i32 == 0 {
        return None;
    }
    let width = width_i32 as u32;
    let height = height_i32.unsigned_abs();
    let top_down = height_i32 < 0;
    if width > MAX_CLIPBOARD_IMAGE_DIM || height > MAX_CLIPBOARD_IMAGE_DIM {
        return None;
    }

    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;
    if (bit_count != 24 && bit_count != 32)
        || (compression != BI_RGB && compression != BI_BITFIELDS)
    {
        return None;
    }

    // Determine color masks (for 32-bpp BI_BITFIELDS) and pixel byte offset.
    let (r_mask, g_mask, b_mask, a_mask, pixel_offset) = if compression == BI_BITFIELDS {
        const MASK_START: usize = 40;
        if dib.len() < MASK_START + 12 {
            return None;
        }
        let rm = u32::from_le_bytes(dib[MASK_START..MASK_START + 4].try_into().ok()?);
        let gm = u32::from_le_bytes(dib[MASK_START + 4..MASK_START + 8].try_into().ok()?);
        let bm = u32::from_le_bytes(dib[MASK_START + 8..MASK_START + 12].try_into().ok()?);
        let am = if hdr_size >= 56 {
            u32::from_le_bytes(dib[52..56].try_into().ok()?)
        } else {
            0
        };
        let extra = if hdr_size == 40 { 12 } else { 0 };
        (rm, gm, bm, am, hdr_size + extra + clr_used * 4)
    } else {
        (
            0x00FF_0000u32,
            0x0000_FF00u32,
            0x0000_00FFu32,
            0xFF00_0000u32,
            hdr_size + clr_used * 4,
        )
    };

    let stride = ((width as usize * bit_count as usize).div_ceil(32)) * 4;
    let needed = pixel_offset.checked_add(stride.checked_mul(height as usize)?)?;
    if dib.len() < needed {
        return None;
    }

    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut any_nonzero_alpha = false;

    for dst_y in 0..height as usize {
        let src_y = if top_down {
            dst_y
        } else {
            (height as usize - 1) - dst_y
        };
        let row = &dib[pixel_offset + src_y * stride..pixel_offset + (src_y + 1) * stride];
        let out_row = &mut rgba[dst_y * (width as usize) * 4..(dst_y + 1) * (width as usize) * 4];

        if bit_count == 24 {
            any_nonzero_alpha = true;
            for x in 0..width as usize {
                let s = x * 3;
                let d = x * 4;
                out_row[d] = row[s + 2];
                out_row[d + 1] = row[s + 1];
                out_row[d + 2] = row[s];
                out_row[d + 3] = 255;
            }
        } else if compression == BI_RGB
            || (r_mask == 0x00FF_0000 && g_mask == 0x0000_FF00 && b_mask == 0x0000_00FF)
        {
            for x in 0..width as usize {
                let s = x * 4;
                let d = x * 4;
                let a = if a_mask == 0 { 255 } else { row[s + 3] };
                if a != 0 {
                    any_nonzero_alpha = true;
                }
                out_row[d] = row[s + 2];
                out_row[d + 1] = row[s + 1];
                out_row[d + 2] = row[s];
                out_row[d + 3] = a;
            }
        } else {
            let extract = |px: u32, mask: u32| -> u8 {
                if mask == 0 {
                    return 0;
                }
                let shift = mask.trailing_zeros();
                let max_val = mask >> shift;
                let val = (px & mask) >> shift;
                if max_val == 255 {
                    val as u8
                } else if max_val > 0 {
                    ((val as u64 * 255) / max_val as u64) as u8
                } else {
                    0
                }
            };
            for x in 0..width as usize {
                let s = x * 4;
                let d = x * 4;
                let px = u32::from_le_bytes(row[s..s + 4].try_into().ok()?);
                let a = if a_mask == 0 {
                    255
                } else {
                    extract(px, a_mask)
                };
                if a != 0 {
                    any_nonzero_alpha = true;
                }
                out_row[d] = extract(px, r_mask);
                out_row[d + 1] = extract(px, g_mask);
                out_row[d + 2] = extract(px, b_mask);
                out_row[d + 3] = a;
            }
        }
    }

    // Legacy 32-bpp BI_RGB screenshots from GDI / Snipping Tool often leave the alpha byte 0x00
    // for every pixel — promote to fully opaque so pasted images aren't invisible!
    if !any_nonzero_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    let mut out = Cursor::new(Vec::with_capacity(width as usize * height as usize));
    PngEncoder::new(&mut out)
        .write_image(&rgba, width, height, ColorType::Rgba8.into())
        .ok()?;
    Some(out.into_inner())
}
