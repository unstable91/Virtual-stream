//! Host → Device control messages (`ControlMessageReader.java` / `control_msg.c`).

use crate::utf8_truncate;

pub const CONTROL_MSG_MAX_SIZE: usize = 1 << 18; // 256 KiB
pub const INJECT_TEXT_MAX_LEN: usize = 300;
pub const CLIPBOARD_TEXT_MAX_LEN: usize = CONTROL_MSG_MAX_SIZE - 14;
pub const SCAN_FILE_PATH_MAX_LEN: usize = 256;

/// Pointer IDs recognized by scrcpy-server (`ControlMessage` / `control_msg.h`).
pub const POINTER_ID_MOUSE: u64 = u64::MAX; // -1
pub const POINTER_ID_GENERIC_FINGER: u64 = u64::MAX - 1; // -2
pub const POINTER_ID_VIRTUAL_FINGER: u64 = u64::MAX - 2; // -3

/// Android `MotionEvent.BUTTON_*` bitmasks.
pub const BUTTON_PRIMARY: u32 = 1 << 0;
pub const BUTTON_SECONDARY: u32 = 1 << 1;
pub const BUTTON_TERTIARY: u32 = 1 << 2;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Down = 0,
    Up = 1,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionAction {
    Down = 0,
    Up = 1,
    Move = 2,
    Cancel = 3,
    HoverMove = 7,
    ButtonPress = 11,
    ButtonRelease = 12,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyKey {
    None = 0,
    Copy = 1,
    Cut = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenSize {
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub x: i32,
    pub y: i32,
    pub screen_size: ScreenSize,
}

/// Messages sent from Windows host to `uvs-server.jar` over the control socket.
#[derive(Debug, Clone, PartialEq)]
pub enum ControlMsg {
    InjectKeycode {
        action: KeyAction,
        keycode: u32,
        repeat: u32,
        meta_state: u32,
    },
    InjectText(String),
    InjectTouch {
        action: MotionAction,
        pointer_id: u64,
        position: Position,
        pressure: f32,
        action_button: u32,
        buttons: u32,
    },
    InjectScroll {
        position: Position,
        /// Horizontal scroll in `[-16.0, 16.0]`.
        hscroll: f32,
        /// Vertical scroll in `[-16.0, 16.0]` (positive = scroll up).
        vscroll: f32,
        buttons: u32,
    },
    BackOrScreenOn {
        action: KeyAction,
    },
    ExpandNotificationPanel,
    ExpandSettingsPanel,
    CollapsePanels,
    GetClipboard {
        copy_key: CopyKey,
    },
    SetClipboard {
        sequence: u64,
        paste: bool,
        text: String,
    },
    SetDisplayPower {
        on: bool,
    },
    RotateDevice,
    OpenHardKeyboardSettings,
    /// Launch an Android app on the virtual display (`+pkg` force-stops first, `?query` searches by name).
    StartApp(String),
    ResetVideo,
    /// Request a flex-display resize on the server.
    ResizeDisplay {
        width: u16,
        height: u16,
    },
    ScanFile(String),
}

impl ControlMsg {
    pub fn serialize(&self, out: &mut Vec<u8>) {
        match self {
            Self::InjectKeycode {
                action,
                keycode,
                repeat,
                meta_state,
            } => {
                out.push(0);
                out.push(*action as u8);
                out.extend_from_slice(&keycode.to_be_bytes());
                out.extend_from_slice(&repeat.to_be_bytes());
                out.extend_from_slice(&meta_state.to_be_bytes());
            }
            Self::InjectText(text) => {
                out.push(1);
                write_string_u32(out, text, INJECT_TEXT_MAX_LEN);
            }
            Self::InjectTouch {
                action,
                pointer_id,
                position,
                pressure,
                action_button,
                buttons,
            } => {
                out.push(2);
                out.push(*action as u8);
                out.extend_from_slice(&pointer_id.to_be_bytes());
                write_position(out, *position);
                out.extend_from_slice(&float_to_u16fp(*pressure).to_be_bytes());
                out.extend_from_slice(&action_button.to_be_bytes());
                out.extend_from_slice(&buttons.to_be_bytes());
            }
            Self::InjectScroll {
                position,
                hscroll,
                vscroll,
                buttons,
            } => {
                out.push(3);
                write_position(out, *position);
                let h = float_to_i16fp((*hscroll / 16.0).clamp(-1.0, 1.0));
                let v = float_to_i16fp((*vscroll / 16.0).clamp(-1.0, 1.0));
                out.extend_from_slice(&h.to_be_bytes());
                out.extend_from_slice(&v.to_be_bytes());
                out.extend_from_slice(&buttons.to_be_bytes());
            }
            Self::BackOrScreenOn { action } => {
                out.push(4);
                out.push(*action as u8);
            }
            Self::ExpandNotificationPanel => out.push(5),
            Self::ExpandSettingsPanel => out.push(6),
            Self::CollapsePanels => out.push(7),
            Self::GetClipboard { copy_key } => {
                out.push(8);
                out.push(*copy_key as u8);
            }
            Self::SetClipboard {
                sequence,
                paste,
                text,
            } => {
                out.push(9);
                out.extend_from_slice(&sequence.to_be_bytes());
                out.push(u8::from(*paste));
                write_string_u32(out, text, CLIPBOARD_TEXT_MAX_LEN);
            }
            Self::SetDisplayPower { on } => {
                out.push(10);
                out.push(u8::from(*on));
            }
            Self::RotateDevice => out.push(11),
            Self::OpenHardKeyboardSettings => out.push(15),
            Self::StartApp(name) => {
                out.push(16);
                let trunc = utf8_truncate(name, 255);
                out.push(trunc.len() as u8);
                out.extend_from_slice(trunc.as_bytes());
            }
            Self::ResetVideo => out.push(17),
            Self::ResizeDisplay { width, height } => {
                out.push(21);
                out.extend_from_slice(&width.to_be_bytes());
                out.extend_from_slice(&height.to_be_bytes());
            }
            Self::ScanFile(path) => {
                out.push(22);
                write_string_u32(out, path, SCAN_FILE_PATH_MAX_LEN);
            }
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(32);
        self.serialize(&mut buf);
        buf
    }
}

fn write_position(out: &mut Vec<u8>, p: Position) {
    out.extend_from_slice(&p.x.to_be_bytes());
    out.extend_from_slice(&p.y.to_be_bytes());
    out.extend_from_slice(&p.screen_size.width.to_be_bytes());
    out.extend_from_slice(&p.screen_size.height.to_be_bytes());
}

fn write_string_u32(out: &mut Vec<u8>, text: &str, max_len: usize) {
    let trunc = utf8_truncate(text, max_len);
    out.extend_from_slice(&(trunc.len() as u32).to_be_bytes());
    out.extend_from_slice(trunc.as_bytes());
}

/// Convert float in `[0.0, 1.0]` to unsigned 16-bit fixed point (`sc_float_to_u16fp`).
pub fn float_to_u16fp(f: f32) -> u16 {
    let clamped = f.clamp(0.0, 1.0);
    let u = (clamped * 65536.0) as u32;
    u.min(0xffff) as u16
}

/// Convert float in `[-1.0, 1.0]` to signed 16-bit fixed point (`sc_float_to_i16fp`).
pub fn float_to_i16fp(f: f32) -> i16 {
    let clamped = f.clamp(-1.0, 1.0);
    let i = (clamped * 32768.0) as i32;
    i.clamp(-0x8000, 0x7fff) as i16
}
