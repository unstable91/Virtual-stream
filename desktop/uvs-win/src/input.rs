//! Pure-Rust Win32 → Android input coordinate & keycode translation (unit-tested).

use uvs_proto::{Position, ScreenSize};

// Android KeyEvent.KEYCODE_* constants
pub const AKEYCODE_HOME: u32 = 3;
pub const AKEYCODE_BACK: u32 = 4;
pub const AKEYCODE_DPAD_UP: u32 = 19;
pub const AKEYCODE_DPAD_DOWN: u32 = 20;
pub const AKEYCODE_DPAD_LEFT: u32 = 21;
pub const AKEYCODE_DPAD_RIGHT: u32 = 22;
pub const AKEYCODE_VOLUME_UP: u32 = 24;
pub const AKEYCODE_VOLUME_DOWN: u32 = 25;
pub const AKEYCODE_A: u32 = 29;
pub const AKEYCODE_0: u32 = 7;
pub const AKEYCODE_TAB: u32 = 61;
pub const AKEYCODE_SPACE: u32 = 62;
pub const AKEYCODE_ENTER: u32 = 66;
pub const AKEYCODE_DEL: u32 = 67; // Backspace
pub const AKEYCODE_ESCAPE: u32 = 111;
pub const AKEYCODE_FORWARD_DEL: u32 = 112; // Delete
pub const AKEYCODE_PAGE_UP: u32 = 92;
pub const AKEYCODE_PAGE_DOWN: u32 = 93;
pub const AKEYCODE_MOVE_HOME: u32 = 122;
pub const AKEYCODE_MOVE_END: u32 = 123;
pub const AKEYCODE_INSERT: u32 = 124;
pub const AKEYCODE_F1: u32 = 131;
pub const AKEYCODE_APP_SWITCH: u32 = 187;

/// Android `KeyEvent.META_*` flags.
pub struct AndroidMeta;
impl AndroidMeta {
    pub const SHIFT_ON: u32 = 0x01;
    pub const ALT_ON: u32 = 0x02;
    pub const ALT_LEFT_ON: u32 = 0x10;
    pub const SHIFT_LEFT_ON: u32 = 0x40;
    pub const CTRL_ON: u32 = 0x1000;
    pub const CTRL_LEFT_ON: u32 = 0x2000;
}

/// Map a client-area pixel `(cx, cy)` inside `(win_w, win_h)` to a clamped video-space
/// `Position` given the aspect-preserving letterboxed video dimensions `(vid_w, vid_h)`.
pub fn map_client_to_video(
    cx: i32,
    cy: i32,
    win_w: u32,
    win_h: u32,
    vid_w: u32,
    vid_h: u32,
) -> Option<Position> {
    if win_w == 0 || win_h == 0 || vid_w == 0 || vid_h == 0 {
        return None;
    }
    let ww = win_w as f32;
    let wh = win_h as f32;
    let vw = vid_w as f32;
    let vh = vid_h as f32;

    let scale = (ww / vw).min(wh / vh);
    let dw = (vw * scale).round().max(1.0);
    let dh = (vh * scale).round().max(1.0);
    let ox = ((ww - dw) * 0.5).floor();
    let oy = ((wh - dh) * 0.5).floor();

    let nx = ((cx as f32 - ox) / dw).clamp(0.0, 1.0);
    let ny = ((cy as f32 - oy) / dh).clamp(0.0, 1.0);

    let x = (nx * vw).round().clamp(0.0, (vid_w - 1) as f32) as i32;
    let y = (ny * vh).round().clamp(0.0, (vid_h - 1) as f32) as i32;

    Some(Position {
        x,
        y,
        screen_size: ScreenSize {
            width: vid_w.min(u16::MAX as u32) as u16,
            height: vid_h.min(u16::MAX as u32) as u16,
        },
    })
}

/// Compute a comfortable initial client size (~80% of monitor work area, aspect-preserving).
pub fn compute_initial_window_size(vid_w: u32, vid_h: u32, work_w: u32, work_h: u32) -> (u32, u32) {
    let max_w = ((work_w as f32) * 0.80).max(320.0);
    let max_h = ((work_h as f32) * 0.80).max(320.0);
    let vw = vid_w.max(1) as f32;
    let vh = vid_h.max(1) as f32;
    let scale = (max_w / vw).min(max_h / vh).min(1.0);
    (
        (vw * scale).round().max(240.0) as u32,
        (vh * scale).round().max(240.0) as u32,
    )
}

/// Map a Win32 Virtual-Key code (`VK_*`) to an Android `KeyEvent.KEYCODE_*`.
///
/// Only maps navigation/control/shortcut keys when `with_ctrl_or_alt` is false;
/// when `with_ctrl_or_alt` is true, also maps `A..Z` and `0..9` so `Ctrl+A/C/V/X/Z` work.
pub fn vk_to_android_keycode(vk: u16, with_ctrl_or_alt: bool) -> Option<u32> {
    match vk {
        0x08 => Some(AKEYCODE_DEL),                            // VK_BACK
        0x09 => Some(AKEYCODE_TAB),                            // VK_TAB
        0x0D => Some(AKEYCODE_ENTER),                          // VK_RETURN
        0x1B => Some(AKEYCODE_ESCAPE),                         // VK_ESCAPE
        0x21 => Some(AKEYCODE_PAGE_UP),                        // VK_PRIOR
        0x22 => Some(AKEYCODE_PAGE_DOWN),                      // VK_NEXT
        0x23 => Some(AKEYCODE_MOVE_END),                       // VK_END
        0x24 => Some(AKEYCODE_MOVE_HOME),                      // VK_HOME
        0x25 => Some(AKEYCODE_DPAD_LEFT),                      // VK_LEFT
        0x26 => Some(AKEYCODE_DPAD_UP),                        // VK_UP
        0x27 => Some(AKEYCODE_DPAD_RIGHT),                     // VK_RIGHT
        0x28 => Some(AKEYCODE_DPAD_DOWN),                      // VK_DOWN
        0x2D => Some(AKEYCODE_INSERT),                         // VK_INSERT
        0x2E => Some(AKEYCODE_FORWARD_DEL),                    // VK_DELETE
        0x70..=0x7B => Some(AKEYCODE_F1 + (vk - 0x70) as u32), // VK_F1..VK_F12
        0xAF => Some(AKEYCODE_VOLUME_UP),                      // VK_VOLUME_UP
        0xAE => Some(AKEYCODE_VOLUME_DOWN),                    // VK_VOLUME_DOWN
        0x20 if with_ctrl_or_alt => Some(AKEYCODE_SPACE),
        0x30..=0x39 if with_ctrl_or_alt => Some(AKEYCODE_0 + (vk - 0x30) as u32),
        0x41..=0x5A if with_ctrl_or_alt => Some(AKEYCODE_A + (vk - 0x41) as u32),
        _ => None,
    }
}

/// Returns true if `c` can be sent directly with `ControlMsg::InjectText` (printable ASCII).
/// Non-ASCII Unicode characters (emoji, accented/Indic scripts) use `SetClipboard { paste: true }`.
pub fn is_direct_injectable_char(c: char) -> bool {
    c.is_ascii_graphic() || c == ' '
}
