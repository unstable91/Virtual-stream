//! Dedicated Win32 window thread managing chromeless Windows 11 Android streaming windows:
//! - Borderless native window (WM_NCCALCSIZE + DWM rounded corners + native resize & Aero snap)
//! - Razor-thin 22-DIP top bezel with tiny Minimize (`─`), Maximize (`□`), Close (`✕`) buttons
//! - Dedicated DXGI video canvas child with lossless AtomicU64 resize tracking
//! - Compact 32-DIP bottom nav bar (`◁ ○ ▢` + `🔔 ↻ ☾ ⚙`) + swipe-up Home & swipe-down Notifications.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use tracing::{debug, warn};
use uvs_proto::server_args::align16;
use uvs_proto::{BUTTON_PRIMARY, ControlMsg, CopyKey, KeyAction, MotionAction, POINTER_ID_MOUSE};
use windows::Win32::Foundation::{
    COLORREF, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, BeginPaint, CLEARTYPE_QUALITY, CreateFontW, CreatePen, CreateSolidBrush,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW,
    EndPaint, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FillRect, GetStockObject,
    HBRUSH, HFONT, InvalidateRect, LineTo, MoveToEx, PAINTSTRUCT, PS_SOLID, RoundRect,
    ScreenToClient, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{
    OleInitialize, OleUninitialize, RegisterDragDrop, RevokeDragDrop,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, HICON, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    HWND_MESSAGE, HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND,
    IMAGE_ICON, IsIconic, IsZoomed, KillTimer, LR_DEFAULTSIZE, LR_LOADFROMFILE, LoadCursorW,
    LoadImageW, MSG, MoveWindow, NCCALCSIZE_PARAMS, PostMessageW, PostQuitMessage,
    PostThreadMessageW, RegisterClassExW, SIZE_MINIMIZED, SM_CXPADDEDBORDER, SM_CXSIZEFRAME,
    SPI_GETWORKAREA, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, SystemParametersInfoW, TranslateMessage, WM_APP, WM_CANCELMODE, WM_CAPTURECHANGED,
    WM_CHAR, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_DESTROY, WM_DROPFILES, WM_ERASEBKGND,
    WM_EXITSIZEMOVE, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETICON, WM_SIZE,
    WM_SIZING, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT,
    WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WNDCLASSEXW,
    WS_CHILD, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::WinError;
use crate::brand::{blit_logo_bgra, create_brand_hicon, render_logo_bgra_on};
use crate::clipboard::{
    ClipboardEvent, ClipboardSyncState, clipboard_sequence_number, has_clipboard_image,
    read_clipboard_text,
};
use crate::drop_target::{FileDropTarget, extract_paths_from_hdrop};
use crate::input::{
    AKEYCODE_HOME, AndroidMeta, compute_initial_window_size, is_direct_injectable_char,
    map_client_to_video, vk_to_android_keycode,
};
use crate::single_instance::{INSTANCE_HOST_CLASS, INSTANCE_HOST_TITLE, activate_instance_msg};

const WM_UVS_WAKE: u32 = WM_APP + 1;
const WM_UVS_ACTIVATE: u32 = WM_APP + 2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const MK_CONTROL: usize = 0x0008;
const RESIZE_TIMER_ID: usize = 1;
const RESIZE_DEBOUNCE_MS: u32 = 180;
const PINCH_TIMER_ID: usize = 2;
const PINCH_RELEASE_MS: u32 = 180;
const POINTER_ID_PINCH_A: u64 = 10;
const POINTER_ID_PINCH_B: u64 = 11;
/// Ultra-slim borderless top bezel (compact logo + status + tiny min/max/close).
const TOP_BAR_DIP: i32 = 19;
/// Ultra-compact bottom navigation bar (`◁ ○ ⧉` + `↻ ⚙`).
const NAV_BAR_DIP: i32 = 22;
/// Minimum interval between consecutive touch-move events (~200 Hz silky-smooth drags).
const TOUCH_MOVE_MIN_INTERVAL_US: u128 = 5_000;
/// Double-tap window on the App Switcher button to jump straight to the previous app.
const QUICK_SWITCH_DOUBLE_TAP_MS: u128 = 420;

const AUMID_FMTID: windows::core::GUID =
    windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3);
const PKEY_APP_USER_MODEL_RELAUNCH_COMMAND: PROPERTYKEY = PROPERTYKEY {
    fmtid: AUMID_FMTID,
    pid: 2,
};
const PKEY_APP_USER_MODEL_RELAUNCH_ICON: PROPERTYKEY = PROPERTYKEY {
    fmtid: AUMID_FMTID,
    pid: 3,
};
const PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: AUMID_FMTID,
    pid: 4,
};
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: AUMID_FMTID,
    pid: 5,
};

pub fn pack_size(w: u32, h: u32) -> u64 {
    ((w as u64) << 32) | (h as u64)
}

pub fn unpack_size(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, (v & 0xffff_ffff) as u32)
}

#[derive(Debug, Clone)]
pub struct WindowConfig {
    pub title: String,
    pub aumid: String,
    pub relaunch_command: Option<String>,
    pub relaunch_display_name: Option<String>,
    pub icon_path: Option<PathBuf>,
    pub video_width: u32,
    pub video_height: u32,
    pub flex_display: bool,
    pub always_on_top: bool,
}

#[derive(Debug, Clone)]
pub enum WindowEvent {
    Control(ControlMsg),
    Resized {
        width: u32,
        height: u32,
    },
    FlexResize {
        width: u16,
        height: u16,
    },
    /// User pressed `Ctrl+V` / `Alt+V` while the Windows clipboard holds an image.
    PasteImageRequested,
    /// Safety poll asking the server for the latest Android clipboard text if it changed.
    SyncClipboardFromDevice {
        delay_ms: u64,
    },
    /// Files dropped from Windows Explorer onto the phone window.
    FilesDropped(Vec<PathBuf>),
    /// Open Recent Apps switcher (`quick_prev = false`) or toggle straight to previous app (`true`).
    AppSwitch {
        quick_prev: bool,
    },
    OpenSettings,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopButton {
    Minimize,
    Maximize,
    Close,
}

const TOP_BUTTONS: [TopButton; 3] = [TopButton::Minimize, TopButton::Maximize, TopButton::Close];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavButton {
    Back,
    Home,
    Switch,
    Rotate,
    Settings,
}

const NAV_BUTTONS: [NavButton; 5] = [
    NavButton::Back,
    NavButton::Home,
    NavButton::Switch,
    NavButton::Rotate,
    NavButton::Settings,
];

impl NavButton {
    fn label(self) -> &'static str {
        match self {
            Self::Back => "◁",
            Self::Home => "○",
            Self::Switch => "⧉",
            Self::Rotate => "↻",
            Self::Settings => "⚙",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitItem {
    Top(usize),
    Nav(usize),
}

enum WindowCmd {
    Create {
        id: u64,
        cfg: WindowConfig,
        canvas_size: Arc<AtomicU64>,
        event_tx: Sender<WindowEvent>,
        reply: Sender<Result<(isize, u32, u32), WinError>>,
    },
    SetTitle {
        id: u64,
        title: String,
    },
    UpdateVideoSize {
        id: u64,
        width: u32,
        height: u32,
    },
    SetAlwaysOnTop {
        id: u64,
        topmost: bool,
    },
    Close {
        id: u64,
    },
    Shutdown,
}

struct WheelPinchState {
    cx: f32,
    cy: f32,
    radius: f32,
    last_a: uvs_proto::Position,
    last_b: uvs_proto::Position,
}

struct PerWindowState {
    id: u64,
    parent_hwnd: HWND,
    video_hwnd: HWND,
    canvas_size: Arc<AtomicU64>,
    event_tx: Sender<WindowEvent>,
    title: String,
    outer_w: u32,
    outer_h: u32,
    canvas_w: u32,
    canvas_h: u32,
    top_h: i32,
    nav_h: i32,
    dpi: i32,
    vid_w: u32,
    vid_h: u32,
    flex_display: bool,
    left_down: bool,
    ctrl_drag_pinch: bool,
    wheel_pinch: Option<WheelPinchState>,
    last_move_sent: Instant,
    last_touch_video_pos: Option<(i32, i32)>,
    last_switch_tap: Option<Instant>,
    bottom_swipe_start: Option<(i32, i32)>,
    edge_swipe_fired: bool,
    clip_seq: u64,
    clipboard_state: Arc<ClipboardSyncState>,
    swallowed_vks: [bool; 256],
    drag_hover: Arc<AtomicBool>,
    ole_drop_registered: bool,
    hovered: Option<HitItem>,
    pressed: Option<HitItem>,
    tracking_mouse: bool,
    nav_font: HFONT,
    top_btn_font: HFONT,
    title_font: HFONT,
    brand_font: HFONT,
    logo_px: i32,
    logo_bgra: Vec<u8>,
    owned_icons: [Option<HICON>; 2],
}

impl PerWindowState {
    fn scale(&self, dip: i32) -> i32 {
        (dip * self.dpi) / 96
    }

    fn top_bar_rect(&self) -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: self.outer_w as i32,
            bottom: self.top_h,
        }
    }

    fn nav_bar_rect(&self) -> RECT {
        RECT {
            left: 0,
            top: (self.outer_h as i32 - self.nav_h).max(self.top_h),
            right: self.outer_w as i32,
            bottom: self.outer_h as i32,
        }
    }

    /// 3 very small top-right window control buttons (`─`, `□`, `✕`).
    fn top_button_rects(&self) -> [RECT; 3] {
        let btn_w = self.scale(22).max(18);
        let btn_h = (self.top_h - self.scale(3)).max(12);
        let gap = self.scale(2).max(1);
        let margin_r = self.scale(4).max(2);
        let top = (self.top_h - btn_h) / 2;
        let bottom = top + btn_h;
        let total = 3 * btn_w + 2 * gap;
        let start_x = (self.outer_w as i32 - margin_r - total).max(0);

        let mk = |i: i32| {
            let x = start_x + i * (btn_w + gap);
            RECT {
                left: x,
                top,
                right: x + btn_w,
                bottom,
            }
        };
        [mk(0), mk(1), mk(2)]
    }

    /// Ultra-compact bottom bar: small centered `◁ ○ ⧉` + right-aligned `↻ ⚙`.
    fn nav_button_rects(&self) -> [RECT; 5] {
        let bar = self.nav_bar_rect();
        let bar_w = (bar.right - bar.left).max(1);
        let pad_y = self.scale(2).max(1);
        let top = bar.top + pad_y;
        let bottom = (bar.bottom - pad_y).max(top + 8);

        let nav_w = self.scale(26).max(18);
        let nav_gap = self.scale(5).max(3);
        let util_w = self.scale(21).max(16);
        let util_gap = self.scale(2).max(1);
        let margin_r = self.scale(5).max(3);

        let util_total = 2 * util_w + util_gap;
        let util_start_x = (bar.right - margin_r - util_total).max(bar.left);

        let nav_total = 3 * nav_w + 2 * nav_gap;
        let ideal_nav_x = bar.left + (bar_w - nav_total) / 2;
        let max_nav_x = (util_start_x - self.scale(6) - nav_total).max(bar.left + self.scale(4));
        let nav_start_x = ideal_nav_x.min(max_nav_x).max(bar.left + self.scale(4));

        let mk = |x: i32, w: i32| RECT {
            left: x,
            top,
            right: x + w,
            bottom,
        };

        [
            mk(nav_start_x, nav_w),
            mk(nav_start_x + nav_w + nav_gap, nav_w),
            mk(nav_start_x + 2 * (nav_w + nav_gap), nav_w),
            mk(util_start_x, util_w),
            mk(util_start_x + util_w + util_gap, util_w),
        ]
    }

    fn hit_test_ui(&self, x: i32, y: i32) -> Option<HitItem> {
        if y < self.top_h {
            for (i, r) in self.top_button_rects().iter().enumerate() {
                if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                    return Some(HitItem::Top(i));
                }
            }
            return None;
        }
        for (i, r) in self.nav_button_rects().iter().enumerate() {
            if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                return Some(HitItem::Nav(i));
            }
        }
        None
    }

    fn invalidate_chrome(&self) {
        unsafe {
            let top = self.top_bar_rect();
            let nav = self.nav_bar_rect();
            let _ = InvalidateRect(Some(self.parent_hwnd), Some(&top), false);
            let _ = InvalidateRect(Some(self.parent_hwnd), Some(&nav), false);
        }
    }

    fn invalidate_hit_bars(&self, a: Option<HitItem>, b: Option<HitItem>) {
        let mut dirty_top = false;
        let mut dirty_nav = false;
        for item in [a, b].into_iter().flatten() {
            match item {
                HitItem::Top(_) => dirty_top = true,
                HitItem::Nav(_) => dirty_nav = true,
            }
        }
        unsafe {
            if dirty_top {
                let top = self.top_bar_rect();
                let _ = InvalidateRect(Some(self.parent_hwnd), Some(&top), false);
            }
            if dirty_nav {
                let nav = self.nav_bar_rect();
                let _ = InvalidateRect(Some(self.parent_hwnd), Some(&nav), false);
            }
        }
    }

    fn sync_layout_from_client(&mut self) {
        let mut rc = RECT::default();
        if unsafe { GetClientRect(self.parent_hwnd, &mut rc) }.is_err() {
            return;
        }
        let w = (rc.right - rc.left) as u32;
        let h = (rc.bottom - rc.top) as u32;
        if w == 0 || h == 0 {
            return;
        }
        let dpi = unsafe { GetDpiForWindow(self.parent_hwnd) }.max(96) as i32;
        self.dpi = dpi;
        self.top_h = (TOP_BAR_DIP * dpi) / 96;
        self.nav_h = (NAV_BAR_DIP * dpi) / 96;
        self.outer_w = w;
        self.outer_h = h;
        self.canvas_w = w;
        self.canvas_h = h.saturating_sub((self.top_h + self.nav_h) as u32).max(1);
        self.canvas_size
            .store(pack_size(self.canvas_w, self.canvas_h), Ordering::SeqCst);

        unsafe {
            let _ = MoveWindow(
                self.video_hwnd,
                0,
                self.top_h,
                self.canvas_w as i32,
                self.canvas_h as i32,
                true,
            );
        }
        self.invalidate_chrome();

        let _ = self.event_tx.send(WindowEvent::Resized {
            width: self.canvas_w,
            height: self.canvas_h,
        });
    }

    fn trigger_top(&self, btn: TopButton) {
        unsafe {
            match btn {
                TopButton::Minimize => {
                    let _ = ShowWindow(self.parent_hwnd, SW_MINIMIZE);
                }
                TopButton::Maximize => {
                    if IsZoomed(self.parent_hwnd).as_bool() {
                        let _ = ShowWindow(self.parent_hwnd, SW_RESTORE);
                    } else {
                        let _ = ShowWindow(self.parent_hwnd, SW_MAXIMIZE);
                    }
                }
                TopButton::Close => {
                    let _ = PostMessageW(Some(self.parent_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    fn trigger_nav(&mut self, btn: NavButton) {
        match btn {
            NavButton::Back => {
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::BackOrScreenOn {
                        action: KeyAction::Down,
                    }));
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::BackOrScreenOn {
                        action: KeyAction::Up,
                    }));
            }
            NavButton::Home => {
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                        action: KeyAction::Down,
                        keycode: AKEYCODE_HOME,
                        repeat: 0,
                        meta_state: 0,
                    }));
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                        action: KeyAction::Up,
                        keycode: AKEYCODE_HOME,
                        repeat: 0,
                        meta_state: 0,
                    }));
            }
            NavButton::Switch => {
                let now = Instant::now();
                let quick_prev = self.last_switch_tap.is_some_and(|prev| {
                    now.duration_since(prev).as_millis() <= QUICK_SWITCH_DOUBLE_TAP_MS
                });
                self.last_switch_tap = if quick_prev { None } else { Some(now) };
                let _ = self.event_tx.send(WindowEvent::AppSwitch { quick_prev });
            }
            NavButton::Rotate => {
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::RotateDevice));
            }
            NavButton::Settings => {
                let _ = self.event_tx.send(WindowEvent::OpenSettings);
            }
        }
    }
}

struct ClipboardListenerState {
    sync: Arc<ClipboardSyncState>,
    tx: Sender<ClipboardEvent>,
    activate_msg: u32,
    activate_tx: Sender<()>,
    wake_tid: u32,
}

struct ThreadRegistry {
    hwnds: HashMap<u64, HWND>,
    clipboard_state: Arc<ClipboardSyncState>,
}

pub struct WindowHandle {
    id: u64,
    pub hwnd: isize,
    pub initial_client_size: (u32, u32),
    pub canvas_size: Arc<AtomicU64>,
    pub events: Receiver<WindowEvent>,
    mgr_cmd_tx: Sender<WindowCmd>,
    mgr_tid: u32,
}

impl WindowHandle {
    pub fn set_title(&self, title: impl Into<String>) {
        let _ = self.mgr_cmd_tx.send(WindowCmd::SetTitle {
            id: self.id,
            title: title.into(),
        });
        unsafe {
            let _ = PostThreadMessageW(self.mgr_tid, WM_UVS_WAKE, WPARAM(0), LPARAM(0));
        }
    }

    pub fn update_video_size(&self, width: u32, height: u32) {
        let _ = self.mgr_cmd_tx.send(WindowCmd::UpdateVideoSize {
            id: self.id,
            width,
            height,
        });
        unsafe {
            let _ = PostThreadMessageW(self.mgr_tid, WM_UVS_WAKE, WPARAM(0), LPARAM(0));
        }
    }

    pub fn set_always_on_top(&self, topmost: bool) {
        let _ = self.mgr_cmd_tx.send(WindowCmd::SetAlwaysOnTop {
            id: self.id,
            topmost,
        });
        unsafe {
            let _ = PostThreadMessageW(self.mgr_tid, WM_UVS_WAKE, WPARAM(0), LPARAM(0));
        }
    }

    pub fn close(&self) {
        let _ = self.mgr_cmd_tx.send(WindowCmd::Close { id: self.id });
        unsafe {
            let _ = PostThreadMessageW(self.mgr_tid, WM_UVS_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

pub struct WindowManager {
    cmd_tx: Sender<WindowCmd>,
    thread_id: u32,
    next_id: AtomicU64,
    clipboard_state: Arc<ClipboardSyncState>,
    clipboard_events: Receiver<ClipboardEvent>,
    activate_events: Receiver<()>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl WindowManager {
    pub fn spawn() -> Result<Arc<Self>, WinError> {
        let (cmd_tx, cmd_rx) = unbounded::<WindowCmd>();
        let (ready_tx, ready_rx) = unbounded::<Result<u32, WinError>>();
        let (clip_tx, clip_rx) = unbounded::<ClipboardEvent>();
        let (activate_tx, activate_rx) = unbounded::<()>();
        let clipboard_state = Arc::new(ClipboardSyncState::new(true));
        let clip_state_thread = clipboard_state.clone();

        let handle = std::thread::Builder::new()
            .name("uvs-win32".into())
            .spawn(move || {
                run_win32_thread(cmd_rx, ready_tx, clip_state_thread, clip_tx, activate_tx)
            })
            .map_err(|e| WinError::Win32(e.to_string()))?;

        let thread_id = ready_rx.recv().map_err(|_| WinError::ThreadStopped)??;

        Ok(Arc::new(Self {
            cmd_tx,
            thread_id,
            next_id: AtomicU64::new(1),
            clipboard_state,
            clipboard_events: clip_rx,
            activate_events: activate_rx,
            join: Mutex::new(Some(handle)),
        }))
    }

    pub fn clipboard_state(&self) -> Arc<ClipboardSyncState> {
        self.clipboard_state.clone()
    }

    pub fn clipboard_events(&self) -> Receiver<ClipboardEvent> {
        self.clipboard_events.clone()
    }

    pub fn activate_events(&self) -> Receiver<()> {
        self.activate_events.clone()
    }

    pub fn create_window(&self, cfg: WindowConfig) -> Result<WindowHandle, WinError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (event_tx, event_rx) = unbounded();
        let (reply_tx, reply_rx) = unbounded();
        let canvas_size = Arc::new(AtomicU64::new(pack_size(1, 1)));

        self.cmd_tx
            .send(WindowCmd::Create {
                id,
                cfg,
                canvas_size: canvas_size.clone(),
                event_tx,
                reply: reply_tx,
            })
            .map_err(|_| WinError::ThreadStopped)?;

        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_UVS_WAKE, WPARAM(0), LPARAM(0));
        }

        let (hwnd, w, h) = reply_rx.recv().map_err(|_| WinError::ThreadStopped)??;
        Ok(WindowHandle {
            id,
            hwnd,
            initial_client_size: (w, h),
            canvas_size,
            events: event_rx,
            mgr_cmd_tx: self.cmd_tx.clone(),
            mgr_tid: self.thread_id,
        })
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(WindowCmd::Shutdown);
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_UVS_WAKE, WPARAM(0), LPARAM(0));
        }
        if let Some(j) = self.join.lock().take() {
            let _ = j.join();
        }
    }
}

impl Drop for WindowManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_win32_thread(
    cmd_rx: Receiver<WindowCmd>,
    ready_tx: Sender<Result<u32, WinError>>,
    clipboard_state: Arc<ClipboardSyncState>,
    clipboard_tx: Sender<ClipboardEvent>,
    activate_tx: Sender<()>,
) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let ole_ok = OleInitialize(None).is_ok();

        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(WinError::Win32(e.to_string())));
                if ole_ok {
                    OleUninitialize();
                }
                return;
            }
        };

        let parent_class = w!("UnstableVSAppWindow");
        let wc_parent = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(parent_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: parent_class,
            ..Default::default()
        };

        let video_class = w!("UnstableVSVideoCanvas");
        let wc_video = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(video_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: video_class,
            ..Default::default()
        };

        let clip_class = INSTANCE_HOST_CLASS;
        let wc_clip = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(clipboard_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: clip_class,
            ..Default::default()
        };

        if RegisterClassExW(&wc_parent) == 0
            || RegisterClassExW(&wc_video) == 0
            || RegisterClassExW(&wc_clip) == 0
        {
            let _ = ready_tx.send(Err(WinError::Win32("RegisterClassExW failed".into())));
            if ole_ok {
                OleUninitialize();
            }
            return;
        }

        let tid = GetCurrentThreadId();
        let activate_msg = activate_instance_msg();

        // Hidden message-only window subscribed to WM_CLIPBOARDUPDATE and single-instance
        // activation signals once for the entire process.
        let clip_hwnd = CreateWindowExW(
            Default::default(),
            clip_class,
            INSTANCE_HOST_TITLE,
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance.into()),
            None,
        )
        .ok();
        let clip_state_ptr = if let Some(ch) = clip_hwnd {
            let ptr = Box::into_raw(Box::new(ClipboardListenerState {
                sync: clipboard_state.clone(),
                tx: clipboard_tx,
                activate_msg,
                activate_tx,
                wake_tid: tid,
            }));
            SetWindowLongPtrW(ch, GWLP_USERDATA, ptr as isize);
            if let Err(e) = AddClipboardFormatListener(ch) {
                warn!(error = %e, "AddClipboardFormatListener failed");
            }
            Some(ptr)
        } else {
            None
        };

        let mut msg = MSG::default();
        let _ = ready_tx.send(Ok(tid));

        let mut reg = ThreadRegistry {
            hwnds: HashMap::new(),
            clipboard_state,
        };

        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret <= 0 {
                break;
            }
            if msg.hwnd.0.is_null() && msg.message == WM_UVS_WAKE {
                while let Ok(cmd) = cmd_rx.try_recv() {
                    if !handle_cmd(cmd, hinstance.into(), parent_class, video_class, &mut reg) {
                        PostQuitMessage(0);
                        break;
                    }
                }
                continue;
            }
            if msg.hwnd.0.is_null() && msg.message == WM_UVS_ACTIVATE {
                for &hwnd in reg.hwnds.values() {
                    if IsIconic(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    } else {
                        let _ = ShowWindow(hwnd, SW_SHOW);
                    }
                    let _ = BringWindowToTop(hwnd);
                    let _ = SetForegroundWindow(hwnd);
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        for (_, hwnd) in reg.hwnds.drain() {
            let _ = DestroyWindow(hwnd);
        }
        if let Some(ch) = clip_hwnd {
            let _ = RemoveClipboardFormatListener(ch);
            SetWindowLongPtrW(ch, GWLP_USERDATA, 0);
            let _ = DestroyWindow(ch);
        }
        if let Some(ptr) = clip_state_ptr {
            drop(Box::from_raw(ptr));
        }
        if ole_ok {
            OleUninitialize();
        }
    }
}

unsafe extern "system" fn clipboard_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const ClipboardListenerState;
    if !ptr.is_null() {
        let st = unsafe { &*ptr };
        if msg == WM_CLIPBOARDUPDATE {
            let seq = clipboard_sequence_number();
            if st.sync.is_enabled()
                && let Some(raw_text) = read_clipboard_text()
                && let Some(norm) = st.sync.should_push_windows_text(seq, &raw_text)
            {
                let _ = st.tx.send(ClipboardEvent::Text(norm));
            }
            return LRESULT(0);
        }
        if st.activate_msg != 0 && msg == st.activate_msg {
            unsafe {
                let _ = PostThreadMessageW(st.wake_tid, WM_UVS_ACTIVATE, WPARAM(0), LPARAM(0));
            }
            let _ = st.activate_tx.send(());
            return LRESULT(0);
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn handle_cmd(
    cmd: WindowCmd,
    hinstance: windows::Win32::Foundation::HINSTANCE,
    parent_class: PCWSTR,
    video_class: PCWSTR,
    reg: &mut ThreadRegistry,
) -> bool {
    match cmd {
        WindowCmd::Create {
            id,
            cfg,
            canvas_size,
            event_tx,
            reply,
        } => {
            let res = unsafe {
                create_native_window(
                    id,
                    &cfg,
                    canvas_size,
                    event_tx,
                    reg.clipboard_state.clone(),
                    hinstance,
                    parent_class,
                    video_class,
                )
            };
            match res {
                Ok((parent_hwnd, video_hwnd, w, h)) => {
                    reg.hwnds.insert(id, parent_hwnd);
                    let _ = reply.send(Ok((video_hwnd.0 as isize, w, h)));
                }
                Err(e) => {
                    let _ = reply.send(Err(e));
                }
            }
        }
        WindowCmd::SetTitle { id, title } => {
            if let Some(&hwnd) = reg.hwnds.get(&id) {
                let wide = HSTRING::from(&title);
                let _ = unsafe { SetWindowTextW(hwnd, &wide) };
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PerWindowState;
                if !ptr.is_null() {
                    let st = unsafe { &mut *ptr };
                    st.title = title;
                    let top = st.top_bar_rect();
                    let _ = unsafe { InvalidateRect(Some(hwnd), Some(&top), false) };
                }
            }
        }
        WindowCmd::UpdateVideoSize { id, width, height } => {
            if let Some(&hwnd) = reg.hwnds.get(&id) {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PerWindowState;
                if !ptr.is_null() {
                    let st = unsafe { &mut *ptr };
                    let old_aspect = st.vid_w as f64 / st.vid_h.max(1) as f64;
                    st.vid_w = width.max(1);
                    st.vid_h = height.max(1);
                    let new_aspect = st.vid_w as f64 / st.vid_h as f64;

                    // If orientation/aspect ratio changed (e.g., portrait <-> landscape video) and
                    // window is not maximized, smoothly snap the window to the exact new ratio!
                    if (old_aspect - new_aspect).abs() > 0.05
                        && !unsafe { IsZoomed(hwnd).as_bool() }
                    {
                        snap_window_to_video_ratio(hwnd, st);
                    }
                }
            }
        }
        WindowCmd::SetAlwaysOnTop { id, topmost } => {
            if let Some(&hwnd) = reg.hwnds.get(&id) {
                let z = if topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        Some(z),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                };
            }
        }
        WindowCmd::Close { id } => {
            if let Some(hwnd) = reg.hwnds.remove(&id) {
                let _ = unsafe { DestroyWindow(hwnd) };
            }
        }
        WindowCmd::Shutdown => {
            return false;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_native_window(
    id: u64,
    cfg: &WindowConfig,
    canvas_size: Arc<AtomicU64>,
    event_tx: Sender<WindowEvent>,
    clipboard_state: Arc<ClipboardSyncState>,
    hinstance: windows::Win32::Foundation::HINSTANCE,
    parent_class: PCWSTR,
    video_class: PCWSTR,
) -> Result<(HWND, HWND, u32, u32), WinError> {
    let mut work = RECT::default();
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let work_w = (work.right - work.left).max(800) as u32;
    let work_h = (work.bottom - work.top).max(600) as u32;
    let chrome_h = (TOP_BAR_DIP + NAV_BAR_DIP) as u32;
    let (canvas_w, canvas_h) = compute_initial_window_size(
        cfg.video_width,
        cfg.video_height,
        work_w,
        work_h.saturating_sub(chrome_h + 24),
    );
    let outer_w = canvas_w;
    let outer_h = canvas_h + chrome_h;

    let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN;
    let ex_style = WS_EX_APPWINDOW;
    let title_w = HSTRING::from(&cfg.title);
    let parent_hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            parent_class,
            &title_w,
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            outer_w as i32,
            outer_h as i32,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|e| WinError::Win32(e.to_string()))?;

    // Windows 11 rounded corners + dark mode + subtle slate border.
    let dark: i32 = 1;
    let corner = DWMWCP_ROUND;
    let border_col: u32 = 0x0036_2E2B;
    unsafe {
        let _ = DwmSetWindowAttribute(
            parent_hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            parent_hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            std::mem::size_of_val(&corner) as u32,
        );
        let _ = DwmSetWindowAttribute(
            parent_hwnd,
            DWMWA_BORDER_COLOR,
            &border_col as *const _ as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        // Trigger WM_NCCALCSIZE immediately to strip the default title bar.
        let _ = SetWindowPos(
            parent_hwnd,
            if cfg.always_on_top {
                Some(HWND_TOPMOST)
            } else {
                None
            },
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    let dpi = unsafe { GetDpiForWindow(parent_hwnd) }.max(96) as i32;
    let top_h = (TOP_BAR_DIP * dpi) / 96;
    let nav_h = (NAV_BAR_DIP * dpi) / 96;
    let mut actual = RECT::default();
    let _ = unsafe { GetClientRect(parent_hwnd, &mut actual) };
    let aw = (actual.right - actual.left).max(1) as u32;
    let ah = (actual.bottom - actual.top).max(1) as u32;
    let cw = aw;
    let ch = ah.saturating_sub((top_h + nav_h) as u32).max(1);
    canvas_size.store(pack_size(cw, ch), Ordering::SeqCst);

    let video_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            video_class,
            w!(""),
            WS_CHILD | WS_VISIBLE,
            0,
            top_h,
            cw as i32,
            ch as i32,
            Some(parent_hwnd),
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|e| {
        let _ = unsafe { DestroyWindow(parent_hwnd) };
        WinError::Win32(e.to_string())
    })?;

    let make_font = |dip: i32, weight: i32, face: PCWSTR| unsafe {
        CreateFontW(
            -((dip * dpi) / 96),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            FONT_CHARSET(0),
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            0,
            face,
        )
    };
    let nav_font = make_font(10, 400, w!("Segoe UI Symbol"));
    let top_btn_font = make_font(8, 400, w!("Segoe UI Symbol"));
    let title_font = make_font(9, 400, w!("Segoe UI"));
    let brand_font = make_font(9, 700, w!("Segoe UI"));

    let logo_px = ((12 * dpi) / 96).max(11);
    // Pre-composite logo cleanly onto top bar background (#0E0F13)
    let logo_bgra = render_logo_bgra_on(logo_px as u32, 0x0E, 0x0F, 0x13);

    let owned_icons = if cfg.icon_path.is_none() {
        unsafe { [create_brand_hicon(32), create_brand_hicon(16)] }
    } else {
        [None, None]
    };

    let drag_hover = Arc::new(AtomicBool::new(false));
    let drop_target_parent =
        FileDropTarget::create(parent_hwnd, event_tx.clone(), drag_hover.clone());
    let drop_target_video =
        FileDropTarget::create(parent_hwnd, event_tx.clone(), drag_hover.clone());
    let ole_drop_registered = unsafe {
        let p_ok = RegisterDragDrop(parent_hwnd, &drop_target_parent).is_ok();
        let v_ok = RegisterDragDrop(video_hwnd, &drop_target_video).is_ok();
        if !p_ok || !v_ok {
            DragAcceptFiles(parent_hwnd, true);
            DragAcceptFiles(video_hwnd, true);
        }
        p_ok || v_ok
    };

    let state = Box::new(PerWindowState {
        id,
        parent_hwnd,
        video_hwnd,
        canvas_size,
        event_tx,
        title: cfg.title.clone(),
        outer_w: aw,
        outer_h: ah,
        canvas_w: cw,
        canvas_h: ch,
        top_h,
        nav_h,
        dpi,
        vid_w: cfg.video_width.max(1),
        vid_h: cfg.video_height.max(1),
        flex_display: cfg.flex_display,
        left_down: false,
        ctrl_drag_pinch: false,
        wheel_pinch: None,
        last_move_sent: Instant::now(),
        last_touch_video_pos: None,
        last_switch_tap: None,
        bottom_swipe_start: None,
        edge_swipe_fired: false,
        clip_seq: 1,
        clipboard_state,
        swallowed_vks: [false; 256],
        drag_hover,
        ole_drop_registered,
        hovered: None,
        pressed: None,
        tracking_mouse: false,
        nav_font,
        top_btn_font,
        title_font,
        brand_font,
        logo_px,
        logo_bgra,
        owned_icons,
    });
    let state_ptr = Box::into_raw(state);

    unsafe {
        SetWindowLongPtrW(parent_hwnd, GWLP_USERDATA, state_ptr as isize);
        SetWindowLongPtrW(video_hwnd, GWLP_USERDATA, state_ptr as isize);

        if let Some(ico) = &cfg.icon_path {
            set_window_icon(parent_hwnd, ico);
        } else {
            let st_ref = &*state_ptr;
            if let Some(big) = st_ref.owned_icons[0] {
                SendMessageW(
                    parent_hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(big.0 as isize)),
                );
            }
            if let Some(small) = st_ref.owned_icons[1] {
                SendMessageW(
                    parent_hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small.0 as isize)),
                );
            }
        }
        if let Err(e) = set_window_shell_props(parent_hwnd, cfg) {
            debug!(error = %e, aumid = %cfg.aumid, "Could not set window AppUserModel properties");
        }
        let _ = ShowWindow(parent_hwnd, SW_SHOW);
        let _ = SetFocus(Some(parent_hwnd));
    }

    Ok((parent_hwnd, video_hwnd, cw, ch))
}

unsafe fn set_window_icon(hwnd: HWND, ico_path: &Path) {
    let wide = HSTRING::from(ico_path.as_os_str());
    if let Ok(hicon) = unsafe {
        LoadImageW(
            None,
            &wide,
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE | LR_DEFAULTSIZE,
        )
    } {
        unsafe {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(hicon.0 as isize)),
            );
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(hicon.0 as isize)),
            );
        }
    }
}

unsafe fn set_window_shell_props(hwnd: HWND, cfg: &WindowConfig) -> Result<(), String> {
    let store: IPropertyStore =
        unsafe { SHGetPropertyStoreForWindow(hwnd) }.map_err(|e| e.to_string())?;
    let aumid = PROPVARIANT::from(cfg.aumid.as_str());
    unsafe {
        store
            .SetValue(&PKEY_APP_USER_MODEL_ID, &aumid)
            .map_err(|e| e.to_string())?;
        if let Some(cmd) = &cfg.relaunch_command {
            let v = PROPVARIANT::from(cmd.as_str());
            let _ = store.SetValue(&PKEY_APP_USER_MODEL_RELAUNCH_COMMAND, &v);
        }
        if let Some(name) = &cfg.relaunch_display_name {
            let v = PROPVARIANT::from(name.as_str());
            let _ = store.SetValue(&PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME, &v);
        }
        if let Some(ico) = &cfg.icon_path
            && let Some(s) = ico.to_str()
        {
            let v = PROPVARIANT::from(s);
            let _ = store.SetValue(&PKEY_APP_USER_MODEL_RELAUNCH_ICON, &v);
        }
        store.Commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn current_android_meta() -> u32 {
    unsafe {
        let mut meta = 0u32;
        if (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 {
            meta |= AndroidMeta::SHIFT_ON | AndroidMeta::SHIFT_LEFT_ON;
        }
        if (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 {
            meta |= AndroidMeta::CTRL_ON | AndroidMeta::CTRL_LEFT_ON;
        }
        if (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 {
            meta |= AndroidMeta::ALT_ON | AndroidMeta::ALT_LEFT_ON;
        }
        meta
    }
}

fn unpack_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xffff) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
    (x, y)
}

unsafe fn paint_chrome(hwnd: HWND, st: &PerWindowState) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };

    unsafe {
        SetBkMode(hdc, TRANSPARENT);

        // ── Sleek Top Brand Strip ────────────────────────────────────
        let drag_active = st.drag_hover.load(Ordering::Relaxed);
        let top_bar = st.top_bar_rect();
        let top_bg = CreateSolidBrush(if drag_active {
            COLORREF(0x005F_3A1E)
        } else {
            COLORREF(0x0013_0F0E)
        });
        let _ = FillRect(hdc, &top_bar, top_bg);
        let _ = DeleteObject(top_bg.into());

        // Crisp 1px subtle separator under top strip
        let top_sep = CreatePen(
            PS_SOLID,
            1,
            if drag_active {
                COLORREF(0x00F6_823B)
            } else {
                COLORREF(0x0026_1F1B)
            },
        );
        let old_top_pen = SelectObject(hdc, top_sep.into());
        let _ = MoveToEx(hdc, top_bar.left, (top_bar.bottom - 1).max(0), None);
        let _ = LineTo(hdc, top_bar.right, (top_bar.bottom - 1).max(0));
        SelectObject(hdc, old_top_pen);
        let _ = DeleteObject(top_sep.into());

        let top_rects = st.top_button_rects();

        // Anti-aliased UnstableVS logo badge on the left
        let logo_x = st.scale(6);
        let logo_y = ((st.top_h - st.logo_px) / 2).max(1);
        blit_logo_bgra(hdc, logo_x, logo_y, st.logo_px, &st.logo_bgra);

        // Crisp "Virtual Stream" brand wordmark right next to the logo
        let brand_left = logo_x + st.logo_px + st.scale(5);
        let brand_w = st.scale(68);
        let max_text_right = (top_rects[0].left - st.scale(6)).max(brand_left);
        let old_font = SelectObject(hdc, st.brand_font.into());
        if brand_left + st.scale(24) < max_text_right {
            let mut brand_rc = RECT {
                left: brand_left,
                top: 0,
                right: (brand_left + brand_w).min(max_text_right),
                bottom: st.top_h - 1,
            };
            SetTextColor(hdc, COLORREF(0x00FF_F4EA));
            let mut brand_wstr: Vec<u16> = "Virtual Stream".encode_utf16().collect();
            let _ = DrawTextW(
                hdc,
                &mut brand_wstr,
                &mut brand_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        // Subtle muted status / live FPS HUD text after the brand wordmark
        let detail_left = brand_left + brand_w + st.scale(4);
        if detail_left + st.scale(20) < max_text_right {
            let display_detail = if drag_active {
                "·  Drop files to share with Android...".to_string()
            } else {
                let clean_title = st
                    .title
                    .replace(" (Virtual Stream)", "")
                    .replace(" (UnstableVS)", "");
                format!("·  {clean_title}")
            };
            let mut title_rc = RECT {
                left: detail_left,
                top: 0,
                right: max_text_right,
                bottom: st.top_h - 1,
            };
            SelectObject(hdc, st.title_font.into());
            SetTextColor(
                hdc,
                if drag_active {
                    COLORREF(0x00FF_E5B4)
                } else {
                    COLORREF(0x009B_9088)
                },
            );
            let mut title_w: Vec<u16> = display_detail.encode_utf16().collect();
            let _ = DrawTextW(
                hdc,
                &mut title_w,
                &mut title_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        // Tiny Minimize / Maximize / Close buttons
        let zoomed = IsZoomed(hwnd).as_bool();
        SelectObject(hdc, st.top_btn_font.into());
        for (i, (btn, rect)) in TOP_BUTTONS.iter().zip(top_rects.iter()).enumerate() {
            let is_pressed = st.pressed == Some(HitItem::Top(i));
            let is_hovered = st.hovered == Some(HitItem::Top(i));
            let fill = if *btn == TopButton::Close {
                if is_pressed {
                    Some(COLORREF(0x001E_22A6))
                } else if is_hovered {
                    Some(COLORREF(0x001C_2BC4)) // Windows 11 close red
                } else {
                    None
                }
            } else if is_pressed {
                Some(COLORREF(0x0042_3832))
            } else if is_hovered {
                Some(COLORREF(0x002B_2522))
            } else {
                None
            };

            if let Some(col) = fill {
                let br = CreateSolidBrush(col);
                let pen = CreatePen(PS_SOLID, 1, col);
                let ob = SelectObject(hdc, br.into());
                let op = SelectObject(hdc, pen.into());
                let _ = RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 5, 5);
                SelectObject(hdc, ob);
                SelectObject(hdc, op);
                let _ = DeleteObject(br.into());
                let _ = DeleteObject(pen.into());
            }

            SetTextColor(
                hdc,
                if is_hovered || is_pressed {
                    COLORREF(0x00FF_FFFF)
                } else {
                    COLORREF(0x009E_9A96)
                },
            );
            let sym = match btn {
                TopButton::Minimize => "─",
                TopButton::Maximize => {
                    if zoomed {
                        "❐"
                    } else {
                        "□"
                    }
                }
                TopButton::Close => "✕",
            };
            let mut r = *rect;
            let mut w: Vec<u16> = sym.encode_utf16().collect();
            let _ = DrawTextW(hdc, &mut w, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }

        // ── Compact Bottom Navigation Bar ─────────────────────────────
        let nav_bar = st.nav_bar_rect();
        let nav_bg = CreateSolidBrush(COLORREF(0x0016_1211));
        let _ = FillRect(hdc, &nav_bar, nav_bg);
        let _ = DeleteObject(nav_bg.into());

        let sep_pen = CreatePen(PS_SOLID, 1, COLORREF(0x002B_2422));
        let old_pen = SelectObject(hdc, sep_pen.into());
        let _ = MoveToEx(hdc, nav_bar.left, nav_bar.top, None);
        let _ = LineTo(hdc, nav_bar.right, nav_bar.top);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(sep_pen.into());

        SelectObject(hdc, st.nav_font.into());
        let nav_rects = st.nav_button_rects();
        for (i, (btn, rect)) in NAV_BUTTONS.iter().zip(nav_rects.iter()).enumerate() {
            let is_pressed = st.pressed == Some(HitItem::Nav(i));
            let is_hovered = st.hovered == Some(HitItem::Nav(i));

            let fill = if is_pressed {
                Some(COLORREF(0x0048_3A30))
            } else if is_hovered {
                Some(COLORREF(0x002E_2824))
            } else {
                None
            };

            if let Some(col) = fill {
                let br = CreateSolidBrush(col);
                let pen = CreatePen(PS_SOLID, 1, col);
                let ob = SelectObject(hdc, br.into());
                let op = SelectObject(hdc, pen.into());
                let _ = RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 5, 5);
                SelectObject(hdc, ob);
                SelectObject(hdc, op);
                let _ = DeleteObject(br.into());
                let _ = DeleteObject(pen.into());
            }

            let text_col = if is_hovered || is_pressed {
                COLORREF(0x00FF_FFFF)
            } else if *btn == NavButton::Settings {
                COLORREF(0x00D8_B47A)
            } else {
                COLORREF(0x00B4_B0AC)
            };
            SetTextColor(hdc, text_col);
            let mut r = *rect;
            let mut wide: Vec<u16> = btn.label().encode_utf16().collect();
            let _ = DrawTextW(
                hdc,
                &mut wide,
                &mut r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }

        SelectObject(hdc, old_font);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn parent_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Handle WM_NCCALCSIZE even before GWLP_USERDATA is set so the title bar disappears cleanly!
    if msg == WM_NCCALCSIZE && wparam.0 != 0 {
        let params = unsafe { &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS) };
        if unsafe { IsZoomed(hwnd).as_bool() } {
            let pad =
                unsafe { GetSystemMetrics(SM_CXSIZEFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER) };
            params.rgrc[0].left += pad;
            params.rgrc[0].top += pad;
            params.rgrc[0].right -= pad;
            params.rgrc[0].bottom -= pad;
        }
        return LRESULT(0);
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PerWindowState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lparam.0 & 0xffff) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
            };
            let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
            let w = st.outer_w as i32;
            let h = st.outer_h as i32;
            let border = st.scale(6).max(4);
            let zoomed = unsafe { IsZoomed(hwnd).as_bool() };

            if !zoomed {
                let left = pt.x < border;
                let right = pt.x >= w - border;
                let top = pt.y < border;
                let bottom = pt.y >= h - border;
                if top && left {
                    return LRESULT(HTTOPLEFT as isize);
                }
                if top && right {
                    return LRESULT(HTTOPRIGHT as isize);
                }
                if bottom && left {
                    return LRESULT(HTBOTTOMLEFT as isize);
                }
                if bottom && right {
                    return LRESULT(HTBOTTOMRIGHT as isize);
                }
                if left {
                    return LRESULT(HTLEFT as isize);
                }
                if right {
                    return LRESULT(HTRIGHT as isize);
                }
                if top {
                    return LRESULT(HTTOP as isize);
                }
                if bottom {
                    return LRESULT(HTBOTTOM as isize);
                }
            }

            if pt.y < st.top_h {
                if st.hit_test_ui(pt.x, pt.y).is_some() {
                    return LRESULT(HTCLIENT as isize);
                }
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe { paint_chrome(hwnd, st) };
            LRESULT(0)
        }
        WM_SIZING => {
            if !unsafe { IsZoomed(hwnd).as_bool() } && lparam.0 != 0 {
                let rect = unsafe { &mut *(lparam.0 as *mut RECT) };
                let chrome_h = st.top_h + st.nav_h;
                enforce_aspect_ratio(rect, wparam.0 as u32, st.vid_w, st.vid_h, chrome_h);
            }
            LRESULT(1)
        }
        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED as usize {
                let _ = unsafe { KillTimer(Some(hwnd), RESIZE_TIMER_ID) };
                return LRESULT(0);
            }
            let w = (lparam.0 & 0xffff) as u32;
            let h = ((lparam.0 >> 16) & 0xffff) as u32;
            if w > 0 && h > 0 {
                st.sync_layout_from_client();
                if st.flex_display {
                    unsafe {
                        SetTimer(Some(hwnd), RESIZE_TIMER_ID, RESIZE_DEBOUNCE_MS, None);
                    }
                }
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            st.sync_layout_from_client();
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == RESIZE_TIMER_ID {
                let _ = unsafe { KillTimer(Some(hwnd), RESIZE_TIMER_ID) };
                if st.flex_display && st.canvas_w >= 160 && st.canvas_h >= 160 {
                    let rw = align16(st.canvas_w).min(u16::MAX as u32) as u16;
                    let rh = align16(st.canvas_h).min(u16::MAX as u32) as u16;
                    let _ = st.event_tx.send(WindowEvent::FlexResize {
                        width: rw,
                        height: rh,
                    });
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hit_code = (lparam.0 & 0xffff) as u32;
            if hit_code == HTCLIENT
                && st.hovered.is_some()
                && let Ok(hand) = unsafe { LoadCursorW(None, IDC_HAND) }
            {
                unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(hand)) };
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            let (x, y) = unpack_xy(lparam);
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut tme) };
                st.tracking_mouse = true;
            }
            let hit = st.hit_test_ui(x, y);
            if hit != st.hovered {
                let prev = st.hovered;
                st.hovered = hit;
                st.invalidate_hit_bars(prev, hit);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            st.tracking_mouse = false;
            if st.hovered.is_some() || st.pressed.is_some() {
                let prev_h = st.hovered.take();
                let prev_p = st.pressed.take();
                st.invalidate_hit_bars(prev_h, prev_p);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = unpack_xy(lparam);
            st.pressed = st.hit_test_ui(x, y);
            if let Some(p) = st.pressed {
                st.invalidate_hit_bars(Some(p), None);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            let hit = st.hit_test_ui(x, y);
            if let Some(pressed) = st.pressed.take() {
                if hit == Some(pressed) {
                    match pressed {
                        HitItem::Top(i) => st.trigger_top(TOP_BUTTONS[i]),
                        HitItem::Nav(i) => st.trigger_nav(NAV_BUTTONS[i]),
                    }
                }
                st.invalidate_hit_bars(Some(pressed), hit);
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => unsafe {
            handle_keyboard(st, msg, wparam, lparam, hwnd)
        },
        WM_CHAR => handle_char(st, wparam),
        WM_KILLFOCUS => {
            if st.clipboard_state.is_enabled() {
                let _ = st
                    .event_tx
                    .send(WindowEvent::SyncClipboardFromDevice { delay_ms: 0 });
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            handle_drop_files(st, wparam);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = st.event_tx.send(WindowEvent::Closed);
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            debug!(window_id = st.id, "Win32 window destroyed");
            let _ = st.event_tx.send(WindowEvent::Closed);
            unsafe {
                if st.ole_drop_registered {
                    let _ = RevokeDragDrop(st.video_hwnd);
                    let _ = RevokeDragDrop(hwnd);
                }
                SetWindowLongPtrW(st.video_hwnd, GWLP_USERDATA, 0);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                for f in [st.nav_font, st.top_btn_font, st.title_font, st.brand_font] {
                    if !f.0.is_null() {
                        let _ = DeleteObject(f.into());
                    }
                }
                for ic in st.owned_icons.into_iter().flatten() {
                    let _ = DestroyIcon(ic);
                }
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn video_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PerWindowState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            unsafe {
                if GetFocus() != st.parent_hwnd {
                    let _ = SetFocus(Some(st.parent_hwnd));
                }
            }
            end_wheel_pinch(hwnd, st);
            let (x, y) = unpack_xy(lparam);
            st.edge_swipe_fired = false;
            st.bottom_swipe_start =
                (st.canvas_h > 40 && y >= (st.canvas_h as i32 - 18)).then_some((x, y));

            if let Some(pos) =
                map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
            {
                st.left_down = true;
                st.last_move_sent = Instant::now();
                st.last_touch_video_pos = Some((pos.x, pos.y));
                unsafe { SetCapture(hwnd) };
                let ctrl_held = (current_android_meta() & AndroidMeta::CTRL_ON) != 0;
                if ctrl_held {
                    // Ctrl + Left-Drag: scrcpy-style 2-finger symmetric pinch-to-zoom & rotate!
                    st.ctrl_drag_pinch = true;
                    let mirror = mirror_pos_around_center(pos, st.vid_w, st.vid_h);
                    send_finger_touch(st, MotionAction::Down, POINTER_ID_PINCH_A, pos);
                    send_finger_touch(st, MotionAction::Down, POINTER_ID_PINCH_B, mirror);
                } else {
                    st.ctrl_drag_pinch = false;
                    let _ = st
                        .event_tx
                        .send(WindowEvent::Control(ControlMsg::InjectTouch {
                            action: MotionAction::Down,
                            pointer_id: POINTER_ID_MOUSE,
                            position: pos,
                            pressure: 1.0,
                            action_button: BUTTON_PRIMARY,
                            buttons: BUTTON_PRIMARY,
                        }));
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if st.left_down {
                let (x, y) = unpack_xy(lparam);
                if st.ctrl_drag_pinch {
                    if st.last_move_sent.elapsed().as_micros() >= TOUCH_MOVE_MIN_INTERVAL_US
                        && let Some(pos) =
                            map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
                        && st.last_touch_video_pos != Some((pos.x, pos.y))
                    {
                        st.last_move_sent = Instant::now();
                        st.last_touch_video_pos = Some((pos.x, pos.y));
                        let mirror = mirror_pos_around_center(pos, st.vid_w, st.vid_h);
                        send_finger_touch(st, MotionAction::Move, POINTER_ID_PINCH_A, pos);
                        send_finger_touch(st, MotionAction::Move, POINTER_ID_PINCH_B, mirror);
                    }
                    return LRESULT(0);
                }
                if !st.edge_swipe_fired {
                    // Bottom edge swipe UP -> Home
                    if let Some((_sx, sy)) = st.bottom_swipe_start
                        && (sy - y) >= 48
                    {
                        st.edge_swipe_fired = true;
                        cancel_touch(st, x, y);
                        st.trigger_nav(NavButton::Home);
                        return LRESULT(0);
                    }
                }
                if !st.edge_swipe_fired
                    && st.last_move_sent.elapsed().as_micros() >= TOUCH_MOVE_MIN_INTERVAL_US
                    && let Some(pos) =
                        map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
                    && st.last_touch_video_pos != Some((pos.x, pos.y))
                {
                    st.last_move_sent = Instant::now();
                    st.last_touch_video_pos = Some((pos.x, pos.y));
                    let _ = st
                        .event_tx
                        .send(WindowEvent::Control(ControlMsg::InjectTouch {
                            action: MotionAction::Move,
                            pointer_id: POINTER_ID_MOUSE,
                            position: pos,
                            pressure: 1.0,
                            action_button: 0,
                            buttons: BUTTON_PRIMARY,
                        }));
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if st.left_down {
                st.left_down = false;
                st.last_touch_video_pos = None;
                st.bottom_swipe_start = None;
                let was_pinch = st.ctrl_drag_pinch;
                st.ctrl_drag_pinch = false;
                let was_gesture = st.edge_swipe_fired;
                st.edge_swipe_fired = false;
                let _ = unsafe { ReleaseCapture() };
                let (x, y) = unpack_xy(lparam);
                if was_pinch {
                    if let Some(pos) =
                        map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
                    {
                        let mirror = mirror_pos_around_center(pos, st.vid_w, st.vid_h);
                        send_finger_touch(st, MotionAction::Up, POINTER_ID_PINCH_B, mirror);
                        send_finger_touch(st, MotionAction::Up, POINTER_ID_PINCH_A, pos);
                    }
                } else if !was_gesture
                    && let Some(pos) =
                        map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
                {
                    let _ = st
                        .event_tx
                        .send(WindowEvent::Control(ControlMsg::InjectTouch {
                            action: MotionAction::Up,
                            pointer_id: POINTER_ID_MOUSE,
                            position: pos,
                            pressure: 0.0,
                            action_button: BUTTON_PRIMARY,
                            buttons: 0,
                        }));
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            end_wheel_pinch(hwnd, st);
            if st.left_down {
                st.left_down = false;
                st.bottom_swipe_start = None;
                st.edge_swipe_fired = false;
                let was_pinch = st.ctrl_drag_pinch;
                st.ctrl_drag_pinch = false;
                if let Some((vx, vy)) = st.last_touch_video_pos.take() {
                    let pos = uvs_proto::Position {
                        x: vx,
                        y: vy,
                        screen_size: uvs_proto::ScreenSize {
                            width: st.vid_w.min(u16::MAX as u32) as u16,
                            height: st.vid_h.min(u16::MAX as u32) as u16,
                        },
                    };
                    if was_pinch {
                        let mirror = mirror_pos_around_center(pos, st.vid_w, st.vid_h);
                        send_finger_touch(st, MotionAction::Cancel, POINTER_ID_PINCH_B, mirror);
                        send_finger_touch(st, MotionAction::Cancel, POINTER_ID_PINCH_A, pos);
                    } else {
                        let _ = st
                            .event_tx
                            .send(WindowEvent::Control(ControlMsg::InjectTouch {
                                action: MotionAction::Cancel,
                                pointer_id: POINTER_ID_MOUSE,
                                position: pos,
                                pressure: 0.0,
                                action_button: 0,
                                buttons: 0,
                            }));
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let _ = st
                .event_tx
                .send(WindowEvent::Control(ControlMsg::BackOrScreenOn {
                    action: KeyAction::Down,
                }));
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let _ = st
                .event_tx
                .send(WindowEvent::Control(ControlMsg::BackOrScreenOn {
                    action: KeyAction::Up,
                }));
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            let _ = st
                .event_tx
                .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                    action: KeyAction::Down,
                    keycode: AKEYCODE_HOME,
                    repeat: 0,
                    meta_state: 0,
                }));
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let _ = st
                .event_tx
                .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                    action: KeyAction::Up,
                    keycode: AKEYCODE_HOME,
                    repeat: 0,
                    meta_state: 0,
                }));
            LRESULT(0)
        }
        WM_XBUTTONDOWN => {
            let xbtn = ((wparam.0 >> 16) & 0xffff) as u16;
            if xbtn == 1 {
                st.trigger_nav(NavButton::Back);
            } else if xbtn == 2 {
                st.trigger_nav(NavButton::Switch);
            }
            LRESULT(1)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
            let mut pt = POINT {
                x: (lparam.0 & 0xffff) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
            };
            let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
            let ctrl_wheel = msg == WM_MOUSEWHEEL
                && (((wparam.0 & MK_CONTROL) != 0)
                    || (current_android_meta() & AndroidMeta::CTRL_ON) != 0);
            if let Some(pos) =
                map_client_to_video(pt.x, pt.y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
            {
                if ctrl_wheel && delta.abs() > 0.001 {
                    // Laptop 2-finger touchpad pinch (Windows sends MK_CONTROL + WM_MOUSEWHEEL)
                    // AND mouse Ctrl+Scroll -> real 2-finger Android pinch-to-zoom!
                    step_wheel_pinch(hwnd, st, pos, delta);
                } else {
                    let scaled = (delta * 1.35).clamp(-16.0, 16.0);
                    let (hscroll, vscroll) = if msg == WM_MOUSEWHEEL {
                        (0.0, scaled)
                    } else {
                        (-scaled, 0.0)
                    };
                    let _ = st
                        .event_tx
                        .send(WindowEvent::Control(ControlMsg::InjectScroll {
                            position: pos,
                            hscroll,
                            vscroll,
                            buttons: 0,
                        }));
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == PINCH_TIMER_ID {
                end_wheel_pinch(hwnd, st);
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => unsafe {
            handle_keyboard(st, msg, wparam, lparam, hwnd)
        },
        WM_CHAR => handle_char(st, wparam),
        WM_DROPFILES => {
            handle_drop_files(st, wparam);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn cancel_touch(st: &PerWindowState, x: i32, y: i32) {
    if let Some(pos) = map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h) {
        let _ = st
            .event_tx
            .send(WindowEvent::Control(ControlMsg::InjectTouch {
                action: MotionAction::Cancel,
                pointer_id: POINTER_ID_MOUSE,
                position: pos,
                pressure: 0.0,
                action_button: 0,
                buttons: 0,
            }));
    }
}

/// Lock the chromeless Win32 window resize `RECT` to the exact `vid_w : vid_h` video ratio
/// (accounting for the top bezel + bottom nav bar height) so dragging any edge or corner
/// never creates black bars or squashes the phone frame.
pub fn enforce_aspect_ratio(rect: &mut RECT, edge: u32, vid_w: u32, vid_h: u32, chrome_h: i32) {
    let vw = vid_w.max(1) as f64;
    let vh = vid_h.max(1) as f64;
    let aspect = vw / vh;
    let chrome = chrome_h.max(0);

    let cur_w = (rect.right - rect.left).max(1);
    let cur_canvas_h = (rect.bottom - rect.top - chrome).max(1);

    let min_canvas = 220i32;
    let (min_w, min_ch) = if aspect < 1.0 {
        (min_canvas, ((min_canvas as f64) / aspect).round() as i32)
    } else {
        (((min_canvas as f64) * aspect).round() as i32, min_canvas)
    };

    let (new_w, new_ch) = match edge {
        WMSZ_LEFT | WMSZ_RIGHT => {
            let w = cur_w.max(min_w);
            let ch = ((w as f64) / aspect).round() as i32;
            (w, ch.max(min_ch))
        }
        WMSZ_TOP | WMSZ_BOTTOM => {
            let ch = cur_canvas_h.max(min_ch);
            let w = ((ch as f64) * aspect).round() as i32;
            (w.max(min_w), ch)
        }
        _ => {
            let w_from_h = ((cur_canvas_h as f64) * aspect).round() as i32;
            if (cur_w - w_from_h).abs() > 0 && cur_w as f64 / cur_canvas_h as f64 > aspect {
                let w = cur_w.max(min_w);
                let ch = ((w as f64) / aspect).round() as i32;
                (w, ch.max(min_ch))
            } else {
                let ch = cur_canvas_h.max(min_ch);
                let w = ((ch as f64) * aspect).round() as i32;
                (w.max(min_w), ch)
            }
        }
    };

    let new_h = new_ch + chrome;
    match edge {
        WMSZ_LEFT => {
            rect.left = rect.right - new_w;
            rect.bottom = rect.top + new_h;
        }
        WMSZ_RIGHT => {
            rect.right = rect.left + new_w;
            rect.bottom = rect.top + new_h;
        }
        WMSZ_TOP => {
            rect.top = rect.bottom - new_h;
            rect.right = rect.left + new_w;
        }
        WMSZ_BOTTOM => {
            rect.bottom = rect.top + new_h;
            rect.right = rect.left + new_w;
        }
        WMSZ_TOPLEFT => {
            rect.left = rect.right - new_w;
            rect.top = rect.bottom - new_h;
        }
        WMSZ_TOPRIGHT => {
            rect.right = rect.left + new_w;
            rect.top = rect.bottom - new_h;
        }
        WMSZ_BOTTOMLEFT => {
            rect.left = rect.right - new_w;
            rect.bottom = rect.top + new_h;
        }
        WMSZ_BOTTOMRIGHT => {
            rect.right = rect.left + new_w;
            rect.bottom = rect.top + new_h;
        }
        _ => {
            rect.right = rect.left + new_w;
            rect.bottom = rect.top + new_h;
        }
    }
}

fn snap_window_to_video_ratio(hwnd: HWND, st: &PerWindowState) {
    let mut cur = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut cur) }.is_err() {
        return;
    }
    let mut wa = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut RECT as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    let wa_w = (wa.right - wa.left).max(400);
    let wa_h = (wa.bottom - wa.top).max(400);
    let chrome = st.top_h + st.nav_h;

    let max_cw = ((wa_w as f64) * 0.85) as i32;
    let max_ch = (((wa_h - chrome).max(240) as f64) * 0.88) as i32;

    let old_cw = (cur.right - cur.left).max(220) as f64;
    let old_ch = (cur.bottom - cur.top - chrome).max(220) as f64;
    let area = old_cw * old_ch;
    let aspect = st.vid_w as f64 / st.vid_h.max(1) as f64;

    let mut cw = (area * aspect).sqrt().round() as i32;
    let mut ch = (area / aspect).sqrt().round() as i32;
    if cw > max_cw {
        cw = max_cw;
        ch = ((cw as f64) / aspect).round() as i32;
    }
    if ch > max_ch {
        ch = max_ch;
        cw = ((ch as f64) * aspect).round() as i32;
    }
    let new_w = cw.max(220);
    let new_h = ch.max(220) + chrome;

    let cx = (cur.left + cur.right) / 2;
    let cy = (cur.top + cur.bottom) / 2;
    let x = (cx - new_w / 2).clamp(wa.left, (wa.right - new_w).max(wa.left));
    let y = (cy - new_h / 2).clamp(wa.top, (wa.bottom - new_h).max(wa.top));

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            new_w,
            new_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn send_finger_touch(
    st: &PerWindowState,
    action: MotionAction,
    pointer_id: u64,
    pos: uvs_proto::Position,
) {
    let pressure = if action == MotionAction::Up || action == MotionAction::Cancel {
        0.0
    } else {
        1.0
    };
    let _ = st
        .event_tx
        .send(WindowEvent::Control(ControlMsg::InjectTouch {
            action,
            pointer_id,
            position: pos,
            pressure,
            action_button: 0,
            buttons: 0,
        }));
}

fn mirror_pos_around_center(
    pos: uvs_proto::Position,
    vid_w: u32,
    vid_h: u32,
) -> uvs_proto::Position {
    let mx = (vid_w as i32 - pos.x).clamp(1, (vid_w as i32 - 1).max(1));
    let my = (vid_h as i32 - pos.y).clamp(1, (vid_h as i32 - 1).max(1));
    uvs_proto::Position {
        x: mx,
        y: my,
        screen_size: pos.screen_size,
    }
}

fn pinch_positions(
    cx: f32,
    cy: f32,
    radius: f32,
    vid_w: u32,
    vid_h: u32,
) -> (uvs_proto::Position, uvs_proto::Position) {
    let d = radius * std::f32::consts::FRAC_1_SQRT_2;
    let max_x = (vid_w as i32 - 2).max(2);
    let max_y = (vid_h as i32 - 2).max(2);
    let screen_size = uvs_proto::ScreenSize {
        width: vid_w as u16,
        height: vid_h as u16,
    };
    let a = uvs_proto::Position {
        x: ((cx - d).round() as i32).clamp(2, max_x),
        y: ((cy - d).round() as i32).clamp(2, max_y),
        screen_size,
    };
    let b = uvs_proto::Position {
        x: ((cx + d).round() as i32).clamp(2, max_x),
        y: ((cy + d).round() as i32).clamp(2, max_y),
        screen_size,
    };
    (a, b)
}

fn step_wheel_pinch(
    video_hwnd: HWND,
    st: &mut PerWindowState,
    cursor_pos: uvs_proto::Position,
    delta: f32,
) {
    let min_dim = st.vid_w.min(st.vid_h).max(100) as f32;
    let min_r = (min_dim * 0.05).max(28.0);
    let max_r = (min_dim * 0.44).max(min_r + 40.0);
    let start_r = if delta > 0.0 {
        min_dim * 0.16
    } else {
        min_dim * 0.36
    };

    let margin = min_dim * 0.14;
    let cx = (cursor_pos.x as f32).clamp(margin, (st.vid_w as f32 - margin).max(margin));
    let cy = (cursor_pos.y as f32).clamp(margin, (st.vid_h as f32 - margin).max(margin));

    let need_reanchor = match &st.wheel_pinch {
        None => true,
        Some(p) => {
            (p.cx - cx).hypot(p.cy - cy) > min_dim * 0.25
                || (delta > 0.0 && p.radius >= max_r - 2.0)
                || (delta < 0.0 && p.radius <= min_r + 2.0)
        }
    };
    if need_reanchor {
        if let Some(prev) = st.wheel_pinch.take() {
            send_finger_touch(st, MotionAction::Up, POINTER_ID_PINCH_B, prev.last_b);
            send_finger_touch(st, MotionAction::Up, POINTER_ID_PINCH_A, prev.last_a);
        }
        let (a0, b0) = pinch_positions(cx, cy, start_r, st.vid_w, st.vid_h);
        send_finger_touch(st, MotionAction::Down, POINTER_ID_PINCH_A, a0);
        send_finger_touch(st, MotionAction::Down, POINTER_ID_PINCH_B, b0);
        st.wheel_pinch = Some(WheelPinchState {
            cx,
            cy,
            radius: start_r,
            last_a: a0,
            last_b: b0,
        });
    }

    if let Some(p) = &mut st.wheel_pinch {
        let factor = (1.0 + delta.clamp(-3.0, 3.0) * 0.22).clamp(0.45, 1.85);
        p.radius = (p.radius * factor).clamp(min_r, max_r);
        let (a, b) = pinch_positions(p.cx, p.cy, p.radius, st.vid_w, st.vid_h);
        p.last_a = a;
        p.last_b = b;
        send_finger_touch(st, MotionAction::Move, POINTER_ID_PINCH_A, a);
        send_finger_touch(st, MotionAction::Move, POINTER_ID_PINCH_B, b);
    }

    unsafe {
        SetTimer(Some(video_hwnd), PINCH_TIMER_ID, PINCH_RELEASE_MS, None);
    }
}

fn end_wheel_pinch(video_hwnd: HWND, st: &mut PerWindowState) {
    let _ = unsafe { KillTimer(Some(video_hwnd), PINCH_TIMER_ID) };
    if let Some(prev) = st.wheel_pinch.take() {
        send_finger_touch(st, MotionAction::Up, POINTER_ID_PINCH_B, prev.last_b);
        send_finger_touch(st, MotionAction::Up, POINTER_ID_PINCH_A, prev.last_a);
    }
}

fn handle_drop_files(st: &PerWindowState, wparam: WPARAM) {
    let hdrop = HDROP(wparam.0 as *mut c_void);
    let paths = extract_paths_from_hdrop(hdrop);
    unsafe {
        DragFinish(hdrop);
    }
    if !paths.is_empty() {
        let _ = st.event_tx.send(WindowEvent::FilesDropped(paths));
    }
}

fn try_paste_windows_clipboard(st: &mut PerWindowState) -> bool {
    if !st.clipboard_state.is_enabled() {
        return false;
    }
    if let Some(raw) = read_clipboard_text()
        && let Some(text) = st.clipboard_state.prepare_manual_paste_to_device(&raw)
    {
        st.clip_seq = st.clip_seq.wrapping_add(1);
        let _ = st
            .event_tx
            .send(WindowEvent::Control(ControlMsg::SetClipboard {
                sequence: st.clip_seq,
                paste: true,
                text,
            }));
        return true;
    }
    if has_clipboard_image() {
        let _ = st.event_tx.send(WindowEvent::PasteImageRequested);
        return true;
    }
    false
}

unsafe fn handle_keyboard(
    st: &mut PerWindowState,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    hwnd: HWND,
) -> LRESULT {
    let vk = wparam.0 as u16;
    let action = if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
        KeyAction::Down
    } else {
        KeyAction::Up
    };

    // Swallow the matching KeyUp for any key whose KeyDown we intercepted (e.g. Ctrl+V / Alt+V),
    // even if the user released Ctrl/Alt before releasing the letter key.
    if action == KeyAction::Up
        && (vk as usize) < st.swallowed_vks.len()
        && st.swallowed_vks[vk as usize]
    {
        st.swallowed_vks[vk as usize] = false;
        return LRESULT(0);
    }

    let meta = current_android_meta();
    let alt = (meta & AndroidMeta::ALT_ON) != 0;
    let ctrl = (meta & AndroidMeta::CTRL_ON) != 0;
    let shift = (meta & AndroidMeta::SHIFT_ON) != 0;

    if alt && !ctrl {
        match vk {
            0x25 => {
                let _ = st
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::BackOrScreenOn { action }));
                return LRESULT(0);
            }
            0x48 => {
                let _ = st
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                        action,
                        keycode: AKEYCODE_HOME,
                        repeat: 0,
                        meta_state: 0,
                    }));
                return LRESULT(0);
            }
            0x53 if action == KeyAction::Down => {
                st.swallowed_vks[0x53] = true;
                let _ = st
                    .event_tx
                    .send(WindowEvent::AppSwitch { quick_prev: false });
                return LRESULT(0);
            }
            0x52 if action == KeyAction::Down => {
                st.trigger_nav(NavButton::Rotate);
                return LRESULT(0);
            }
            // Alt+C / Alt+X: explicit Android KEYCODE_COPY / KEYCODE_CUT + immediate sync.
            0x43 if action == KeyAction::Down => {
                st.swallowed_vks[0x43] = true;
                let _ = st
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::GetClipboard {
                        copy_key: CopyKey::Copy,
                    }));
                return LRESULT(0);
            }
            0x58 if action == KeyAction::Down => {
                st.swallowed_vks[0x58] = true;
                let _ = st
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::GetClipboard {
                        copy_key: CopyKey::Cut,
                    }));
                return LRESULT(0);
            }
            // Alt+V: force-paste current Windows clipboard text or image.
            0x56 if action == KeyAction::Down && try_paste_windows_clipboard(st) => {
                st.swallowed_vks[0x56] = true;
                return LRESULT(0);
            }
            _ => {}
        }
    }

    // Ctrl+Tab: instant quick-switch to previous Android app!
    if ctrl && !alt && vk == 0x09 && action == KeyAction::Down {
        st.swallowed_vks[0x09] = true;
        let _ = st
            .event_tx
            .send(WindowEvent::AppSwitch { quick_prev: true });
        return LRESULT(0);
    }

    // Ctrl+V: atomically sync Windows clipboard (text or image) and paste into Android.
    // Falls back to standard Ctrl+V keycode if Windows clipboard is empty or sync is disabled.
    if ctrl && !alt && vk == 0x56 && action == KeyAction::Down && try_paste_windows_clipboard(st) {
        st.swallowed_vks[0x56] = true;
        return LRESULT(0);
    }

    if let Some(keycode) = vk_to_android_keycode(vk, ctrl || alt) {
        let repeat = if action == KeyAction::Down && (lparam.0 & (1 << 30)) != 0 {
            1
        } else {
            0
        };
        let _ = st
            .event_tx
            .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                action,
                keycode,
                repeat,
                meta_state: meta,
            }));

        // After Ctrl+C / Ctrl+X on Android, schedule a zero-cost fallback sync poll in case an
        // OEM / screen-off quirk delayed Android's OnPrimaryClipChangedListener.
        if ctrl
            && !alt
            && !shift
            && action == KeyAction::Down
            && (vk == 0x43 || vk == 0x58)
            && st.clipboard_state.is_enabled()
        {
            let _ = st
                .event_tx
                .send(WindowEvent::SyncClipboardFromDevice { delay_ms: 140 });
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn handle_char(st: &mut PerWindowState, wparam: WPARAM) -> LRESULT {
    let meta = current_android_meta();
    if (meta & (AndroidMeta::CTRL_ON | AndroidMeta::ALT_ON)) != 0 {
        return LRESULT(0);
    }
    if let Some(ch) = char::from_u32(wparam.0 as u32) {
        if is_direct_injectable_char(ch) {
            let _ = st
                .event_tx
                .send(WindowEvent::Control(ControlMsg::InjectText(ch.to_string())));
        } else if !ch.is_control() {
            st.clip_seq = st.clip_seq.wrapping_add(1);
            let _ = st
                .event_tx
                .send(WindowEvent::Control(ControlMsg::SetClipboard {
                    sequence: st.clip_seq,
                    paste: true,
                    text: ch.to_string(),
                }));
        }
    }
    LRESULT(0)
}
