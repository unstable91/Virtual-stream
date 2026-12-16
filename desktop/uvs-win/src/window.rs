//! Dedicated Win32 window thread managing native Android streaming windows:
//! - Dedicated DXGI video canvas child window with lossless AtomicU64 resize tracking
//!   (fixes maximize/minimize/restore disorientation completely)
//! - Compact dark bottom navigation bar: smaller Back/Home/Recents + Rotate, Screen Off, Settings (⚙)
//! - Swipe-up gesture, mouse side buttons, keyboard shortcuts, dark Win11 titlebar, taskbar pinning.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use tracing::debug;
use uvs_proto::server_args::align16;
use uvs_proto::{BUTTON_PRIMARY, ControlMsg, KeyAction, MotionAction, POINTER_ID_MOUSE};
use windows::Win32::Foundation::{
    COLORREF, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, BeginPaint, CLEARTYPE_QUALITY, CreateFontW, CreatePen, CreateSolidBrush,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FONT_CHARSET,
    FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FillRect, GetStockObject, HBRUSH, HFONT,
    InvalidateRect, LineTo, MoveToEx, PAINTSTRUCT, PS_SOLID, RoundRect, ScreenToClient,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW,
    HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, IMAGE_ICON, KillTimer,
    LR_DEFAULTSIZE, LR_LOADFROMFILE, LoadCursorW, LoadImageW, MSG, MoveWindow, PostQuitMessage,
    PostThreadMessageW, RegisterClassExW, SIZE_MINIMIZED, SPI_GETWORKAREA, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetTimer,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW,
    TranslateMessage, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_EXITSIZEMOVE,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SETICON, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN,
    WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::WinError;
use crate::input::{
    AKEYCODE_APP_SWITCH, AKEYCODE_HOME, AndroidMeta, compute_initial_window_size,
    is_direct_injectable_char, map_client_to_video, vk_to_android_keycode,
};

const WM_UVS_WAKE: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const RESIZE_TIMER_ID: usize = 1;
const RESIZE_DEBOUNCE_MS: u32 = 180;
/// Compact slim bottom navigation bar height in DIPs.
const NAV_BAR_DIP: i32 = 34;

// Windows Shell AppUserModel property keys ({9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3})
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
    /// Video canvas resized (renderer reads latest dimensions from `canvas_size` atomic).
    Resized {
        width: u32,
        height: u32,
    },
    /// Debounced flex-display resize request (only when `flex_display` is explicitly enabled).
    FlexResize {
        width: u16,
        height: u16,
    },
    /// User clicked the small Settings (⚙) icon in the navigation bar.
    OpenSettings,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavButton {
    Back,
    Home,
    Recents,
    Rotate,
    ScreenPower,
    Settings,
}

const NAV_BUTTONS: [NavButton; 6] = [
    NavButton::Back,
    NavButton::Home,
    NavButton::Recents,
    NavButton::Rotate,
    NavButton::ScreenPower,
    NavButton::Settings,
];

impl NavButton {
    fn label(self, screen_off: bool) -> &'static str {
        match self {
            Self::Back => "◁",
            Self::Home => "○",
            Self::Recents => "▢",
            Self::Rotate => "↻",
            Self::ScreenPower => {
                if screen_off {
                    "☀"
                } else {
                    "☾"
                }
            }
            Self::Settings => "⚙",
        }
    }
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

struct PerWindowState {
    id: u64,
    parent_hwnd: HWND,
    video_hwnd: HWND,
    canvas_size: Arc<AtomicU64>,
    event_tx: Sender<WindowEvent>,
    outer_w: u32,
    outer_h: u32,
    canvas_w: u32,
    canvas_h: u32,
    nav_h: i32,
    dpi: i32,
    vid_w: u32,
    vid_h: u32,
    flex_display: bool,
    left_down: bool,
    bottom_swipe_start: Option<(i32, i32)>,
    bottom_swipe_fired: bool,
    clip_seq: u64,
    hovered_btn: Option<usize>,
    pressed_btn: Option<usize>,
    tracking_mouse: bool,
    phone_screen_off: bool,
    nav_font: HFONT,
}

impl PerWindowState {
    fn nav_bar_rect(&self) -> RECT {
        RECT {
            left: 0,
            top: (self.outer_h as i32 - self.nav_h).max(0),
            right: self.outer_w as i32,
            bottom: self.outer_h as i32,
        }
    }

    /// Compact layout: 3 smaller nav buttons (Back, Home, Recents) centered,
    /// and 3 compact utility icons (Rotate, Screen Off, Settings) neatly aligned on the right.
    fn button_rects(&self) -> [RECT; 6] {
        let bar = self.nav_bar_rect();
        let bar_w = (bar.right - bar.left).max(1);
        let scale = |dip: i32| (dip * self.dpi) / 96;

        let pad_y = scale(4).max(2);
        let top = bar.top + pad_y;
        let bottom = (bar.bottom - pad_y).max(top + 8);

        let nav_w = scale(34).max(24);
        let nav_gap = scale(6).max(3);
        let util_w = scale(26).max(20);
        let util_gap = scale(3).max(2);
        let margin_r = scale(8).max(4);

        // Right utility cluster: Rotate [3], ScreenPower [4], Settings [5]
        let util_total = 3 * util_w + 2 * util_gap;
        let util_start_x = (bar.right - margin_r - util_total).max(bar.left);

        // Center nav cluster: Back [0], Home [1], Recents [2]
        // Keep clear of the right utility cluster on very narrow windows.
        let nav_total = 3 * nav_w + 2 * nav_gap;
        let ideal_nav_x = bar.left + (bar_w - nav_total) / 2;
        let max_nav_x = (util_start_x - scale(8) - nav_total).max(bar.left + scale(6));
        let nav_start_x = ideal_nav_x.min(max_nav_x).max(bar.left + scale(4));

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
            mk(util_start_x + 2 * (util_w + util_gap), util_w),
        ]
    }

    fn hit_test_nav(&self, x: i32, y: i32) -> Option<usize> {
        let rects = self.button_rects();
        for (i, r) in rects.iter().enumerate() {
            if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                return Some(i);
            }
        }
        None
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
        self.nav_h = (NAV_BAR_DIP * dpi) / 96;
        self.outer_w = w;
        self.outer_h = h;
        self.canvas_w = w;
        self.canvas_h = h.saturating_sub(self.nav_h as u32).max(1);
        self.canvas_size
            .store(pack_size(self.canvas_w, self.canvas_h), Ordering::SeqCst);

        unsafe {
            let _ = MoveWindow(
                self.video_hwnd,
                0,
                0,
                self.canvas_w as i32,
                self.canvas_h as i32,
                true,
            );
            let bar = self.nav_bar_rect();
            let _ = InvalidateRect(Some(self.parent_hwnd), Some(&bar), false);
        }

        let _ = self.event_tx.send(WindowEvent::Resized {
            width: self.canvas_w,
            height: self.canvas_h,
        });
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
            NavButton::Recents => {
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                        action: KeyAction::Down,
                        keycode: AKEYCODE_APP_SWITCH,
                        repeat: 0,
                        meta_state: 0,
                    }));
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                        action: KeyAction::Up,
                        keycode: AKEYCODE_APP_SWITCH,
                        repeat: 0,
                        meta_state: 0,
                    }));
            }
            NavButton::Rotate => {
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::RotateDevice));
            }
            NavButton::ScreenPower => {
                self.phone_screen_off = !self.phone_screen_off;
                let _ = self
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::SetDisplayPower {
                        on: !self.phone_screen_off,
                    }));
                unsafe {
                    let bar = self.nav_bar_rect();
                    let _ = InvalidateRect(Some(self.parent_hwnd), Some(&bar), false);
                }
            }
            NavButton::Settings => {
                let _ = self.event_tx.send(WindowEvent::OpenSettings);
            }
        }
    }
}

struct ThreadRegistry {
    hwnds: HashMap<u64, HWND>,
}

pub struct WindowHandle {
    id: u64,
    /// `HWND` of the video canvas child window (bind DXGI swapchain here).
    pub hwnd: isize,
    pub initial_client_size: (u32, u32),
    /// Always holds the latest non-minimized `(width << 32) | height` of the video canvas.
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
    join: Mutex<Option<JoinHandle<()>>>,
}

impl WindowManager {
    pub fn spawn() -> Result<Arc<Self>, WinError> {
        let (cmd_tx, cmd_rx) = unbounded::<WindowCmd>();
        let (ready_tx, ready_rx) = unbounded::<Result<u32, WinError>>();

        let handle = std::thread::Builder::new()
            .name("uvs-win32".into())
            .spawn(move || run_win32_thread(cmd_rx, ready_tx))
            .map_err(|e| WinError::Win32(e.to_string()))?;

        let thread_id = ready_rx.recv().map_err(|_| WinError::ThreadStopped)??;

        Ok(Arc::new(Self {
            cmd_tx,
            thread_id,
            next_id: AtomicU64::new(1),
            join: Mutex::new(Some(handle)),
        }))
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

fn run_win32_thread(cmd_rx: Receiver<WindowCmd>, ready_tx: Sender<Result<u32, WinError>>) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(WinError::Win32(e.to_string())));
                return;
            }
        };

        let parent_class = w!("UnstableVSAppWindow");
        let wc_parent = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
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

        if RegisterClassExW(&wc_parent) == 0 || RegisterClassExW(&wc_video) == 0 {
            let _ = ready_tx.send(Err(WinError::Win32("RegisterClassExW failed".into())));
            CoUninitialize();
            return;
        }

        let mut msg = MSG::default();
        let tid = GetCurrentThreadId();
        let _ = ready_tx.send(Ok(tid));

        let mut reg = ThreadRegistry {
            hwnds: HashMap::new(),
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
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        for (_, hwnd) in reg.hwnds.drain() {
            let _ = DestroyWindow(hwnd);
        }
        CoUninitialize();
    }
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
            }
        }
        WindowCmd::UpdateVideoSize { id, width, height } => {
            if let Some(&hwnd) = reg.hwnds.get(&id) {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PerWindowState;
                if !ptr.is_null() {
                    let st = unsafe { &mut *ptr };
                    st.vid_w = width.max(1);
                    st.vid_h = height.max(1);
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

unsafe fn create_native_window(
    id: u64,
    cfg: &WindowConfig,
    canvas_size: Arc<AtomicU64>,
    event_tx: Sender<WindowEvent>,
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
    let (canvas_w, canvas_h) = compute_initial_window_size(
        cfg.video_width,
        cfg.video_height,
        work_w,
        work_h.saturating_sub(NAV_BAR_DIP as u32 + 40),
    );
    let outer_w = canvas_w;
    let outer_h = canvas_h + NAV_BAR_DIP as u32;

    let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN;
    let ex_style = WS_EX_APPWINDOW;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: outer_w as i32,
        bottom: outer_h as i32,
    };
    let _ = unsafe { AdjustWindowRectEx(&mut rect, style, false, ex_style) };

    let title_w = HSTRING::from(&cfg.title);
    let parent_hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            parent_class,
            &title_w,
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|e| WinError::Win32(e.to_string()))?;

    let dark: i32 = 1;
    let _ = unsafe {
        DwmSetWindowAttribute(
            parent_hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };

    if cfg.always_on_top {
        let _ = unsafe {
            SetWindowPos(
                parent_hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
    }

    let dpi = unsafe { GetDpiForWindow(parent_hwnd) }.max(96) as i32;
    let scaled_nav_h = (NAV_BAR_DIP * dpi) / 96;
    let mut actual = RECT::default();
    let _ = unsafe { GetClientRect(parent_hwnd, &mut actual) };
    let aw = (actual.right - actual.left).max(1) as u32;
    let ah = (actual.bottom - actual.top).max(1) as u32;
    let cw = aw;
    let ch = ah.saturating_sub(scaled_nav_h as u32).max(1);
    canvas_size.store(pack_size(cw, ch), Ordering::SeqCst);

    let video_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            video_class,
            w!(""),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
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

    // Smaller, crisper symbol font (~13 DIPs) for sleek nav & utility icons.
    let font_h = -((13 * dpi) / 96);
    let nav_font = unsafe {
        CreateFontW(
            font_h,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            FONT_CHARSET(0),
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI Symbol"),
        )
    };

    let state = Box::new(PerWindowState {
        id,
        parent_hwnd,
        video_hwnd,
        canvas_size,
        event_tx,
        outer_w: aw,
        outer_h: ah,
        canvas_w: cw,
        canvas_h: ch,
        nav_h: scaled_nav_h,
        dpi,
        vid_w: cfg.video_width.max(1),
        vid_h: cfg.video_height.max(1),
        flex_display: cfg.flex_display,
        left_down: false,
        bottom_swipe_start: None,
        bottom_swipe_fired: false,
        clip_seq: 1,
        hovered_btn: None,
        pressed_btn: None,
        tracking_mouse: false,
        phone_screen_off: false,
        nav_font,
    });
    let state_ptr = Box::into_raw(state);

    unsafe {
        SetWindowLongPtrW(parent_hwnd, GWLP_USERDATA, state_ptr as isize);
        SetWindowLongPtrW(video_hwnd, GWLP_USERDATA, state_ptr as isize);

        if let Some(ico) = &cfg.icon_path {
            set_window_icon(parent_hwnd, ico);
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
            meta |= AndroidMeta::SHIFT_ON;
        }
        if (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 {
            meta |= AndroidMeta::CTRL_ON;
        }
        if (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 {
            meta |= AndroidMeta::ALT_ON;
        }
        meta
    }
}

fn unpack_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xffff) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
    (x, y)
}

unsafe fn paint_nav_bar(hwnd: HWND, st: &PerWindowState) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let bar = st.nav_bar_rect();

    unsafe {
        // Dark surface (#141418)
        let bg = CreateSolidBrush(COLORREF(0x0018_1414));
        let _ = FillRect(hdc, &bar, bg);
        let _ = DeleteObject(bg.into());

        // Subtle 1px top separator (#26262E)
        let sep_pen = CreatePen(PS_SOLID, 1, COLORREF(0x002E_2626));
        let old_pen = SelectObject(hdc, sep_pen.into());
        let _ = MoveToEx(hdc, bar.left, bar.top, None);
        let _ = LineTo(hdc, bar.right, bar.top);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(sep_pen.into());

        let old_font = SelectObject(hdc, st.nav_font.into());
        SetBkMode(hdc, TRANSPARENT);

        let rects = st.button_rects();
        for (i, (btn, rect)) in NAV_BUTTONS.iter().zip(rects.iter()).enumerate() {
            let is_pressed = st.pressed_btn == Some(i);
            let is_hovered = st.hovered_btn == Some(i);
            let is_active = *btn == NavButton::ScreenPower && st.phone_screen_off;

            let fill_col = if is_pressed {
                Some(COLORREF(0x0048_3A30))
            } else if is_active {
                Some(COLORREF(0x0090_5222))
            } else if is_hovered {
                Some(COLORREF(0x002E_2824))
            } else {
                None
            };

            if let Some(col) = fill_col {
                let br = CreateSolidBrush(col);
                let pen = CreatePen(PS_SOLID, 1, col);
                let ob = SelectObject(hdc, br.into());
                let op = SelectObject(hdc, pen.into());
                let _ = RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 8, 8);
                SelectObject(hdc, ob);
                SelectObject(hdc, op);
                let _ = DeleteObject(br.into());
                let _ = DeleteObject(pen.into());
            }

            let text_col = if is_active || is_hovered || is_pressed {
                COLORREF(0x00FF_FFFF)
            } else if *btn == NavButton::Settings {
                COLORREF(0x00D8_B47A) // subtle warm highlight for Settings icon
            } else {
                COLORREF(0x00B8_B4B0)
            };
            SetTextColor(hdc, text_col);
            let mut r = *rect;
            let mut wide: Vec<u16> = btn.label(st.phone_screen_off).encode_utf16().collect();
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
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PerWindowState;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe { paint_nav_bar(hwnd, st) };
            LRESULT(0)
        }
        WM_SIZE => {
            // Completely ignore minimize so the swapchain & layout never get zeroed or scrambled.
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
            // Guarantee exact client geometry sync after a drag-resize or aero-snap ends.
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
            if st.hovered_btn.is_some()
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
            let hit = st.hit_test_nav(x, y);
            if hit != st.hovered_btn {
                st.hovered_btn = hit;
                let bar = st.nav_bar_rect();
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), Some(&bar), false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            st.tracking_mouse = false;
            if st.hovered_btn.is_some() || st.pressed_btn.is_some() {
                st.hovered_btn = None;
                st.pressed_btn = None;
                let bar = st.nav_bar_rect();
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), Some(&bar), false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = unpack_xy(lparam);
            st.pressed_btn = st.hit_test_nav(x, y);
            if st.pressed_btn.is_some() {
                let bar = st.nav_bar_rect();
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), Some(&bar), false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_xy(lparam);
            let hit = st.hit_test_nav(x, y);
            if let Some(idx) = st.pressed_btn.take() {
                if hit == Some(idx) {
                    st.trigger_nav(NAV_BUTTONS[idx]);
                }
                let bar = st.nav_bar_rect();
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), Some(&bar), false);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => unsafe {
            handle_keyboard(st, msg, wparam, lparam, hwnd)
        },
        WM_CHAR => handle_char(st, wparam),
        WM_CLOSE => {
            let _ = st.event_tx.send(WindowEvent::Closed);
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            debug!(window_id = st.id, "Win32 window destroyed");
            let _ = st.event_tx.send(WindowEvent::Closed);
            unsafe {
                SetWindowLongPtrW(st.video_hwnd, GWLP_USERDATA, 0);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !st.nav_font.0.is_null() {
                    let _ = DeleteObject(st.nav_font.into());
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
            let _ = unsafe { SetFocus(Some(st.parent_hwnd)) };
            let (x, y) = unpack_xy(lparam);
            if st.canvas_h > 40 && y >= (st.canvas_h as i32 - 18) {
                st.bottom_swipe_start = Some((x, y));
                st.bottom_swipe_fired = false;
            } else {
                st.bottom_swipe_start = None;
                st.bottom_swipe_fired = false;
            }
            if let Some(pos) =
                map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
            {
                st.left_down = true;
                unsafe { SetCapture(hwnd) };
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
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if st.left_down {
                let (x, y) = unpack_xy(lparam);
                if let Some((_sx, sy)) = st.bottom_swipe_start
                    && !st.bottom_swipe_fired
                    && (sy - y) >= 48
                {
                    st.bottom_swipe_fired = true;
                    if let Some(pos) =
                        map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
                    {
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
                    st.trigger_nav(NavButton::Home);
                    return LRESULT(0);
                }
                if !st.bottom_swipe_fired
                    && let Some(pos) =
                        map_client_to_video(x, y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
                {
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
                st.bottom_swipe_start = None;
                let was_gesture = st.bottom_swipe_fired;
                st.bottom_swipe_fired = false;
                let _ = unsafe { ReleaseCapture() };
                if !was_gesture {
                    let (x, y) = unpack_xy(lparam);
                    if let Some(pos) =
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
                st.trigger_nav(NavButton::Recents);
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
            if let Some(pos) =
                map_client_to_video(pt.x, pt.y, st.canvas_w, st.canvas_h, st.vid_w, st.vid_h)
            {
                let (hscroll, vscroll) = if msg == WM_MOUSEWHEEL {
                    (0.0, delta)
                } else {
                    (-delta, 0.0)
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
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => unsafe {
            handle_keyboard(st, msg, wparam, lparam, hwnd)
        },
        WM_CHAR => handle_char(st, wparam),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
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
    let meta = current_android_meta();
    let alt = (meta & AndroidMeta::ALT_ON) != 0;
    let ctrl = (meta & AndroidMeta::CTRL_ON) != 0;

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
            0x53 => {
                let _ = st
                    .event_tx
                    .send(WindowEvent::Control(ControlMsg::InjectKeycode {
                        action,
                        keycode: AKEYCODE_APP_SWITCH,
                        repeat: 0,
                        meta_state: 0,
                    }));
                return LRESULT(0);
            }
            0x52 if action == KeyAction::Down => {
                st.trigger_nav(NavButton::Rotate);
                return LRESULT(0);
            }
            0x4F if action == KeyAction::Down => {
                st.trigger_nav(NavButton::ScreenPower);
                return LRESULT(0);
            }
            _ => {}
        }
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
