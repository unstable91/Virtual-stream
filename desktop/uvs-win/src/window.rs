//! Dedicated Win32 window thread managing all native Android app windows.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use tracing::debug;
use uvs_proto::server_args::align16;
use uvs_proto::{BUTTON_PRIMARY, ControlMsg, KeyAction, MotionAction, POINTER_ID_MOUSE};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, PROPERTYKEY, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, BeginPaint, EndPaint, FillRect, GetStockObject, HBRUSH, PAINTSTRUCT,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW,
    IDC_ARROW, KillTimer, LoadCursorW, MSG, PostQuitMessage, PostThreadMessageW, RegisterClassExW,
    SPI_GETWORKAREA, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetTimer, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage, WM_APP, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SIZE,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::WinError;
use crate::input::{
    AKEYCODE_APP_SWITCH, AKEYCODE_HOME, AndroidMeta, compute_initial_window_size,
    is_direct_injectable_char, map_client_to_video, vk_to_android_keycode,
};

const WM_UVS_WAKE: u32 = WM_APP + 1;
const RESIZE_TIMER_ID: usize = 1;
const RESIZE_DEBOUNCE_MS: u32 = 150;

// System.AppUserModel.ID = {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, pid 5
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

#[derive(Debug, Clone)]
pub struct WindowConfig {
    pub title: String,
    /// Per-app AppUserModelID (`UnstableVS.App.<package>`) so Windows 11 groups each app separately.
    pub aumid: String,
    /// Initial virtual display dimensions.
    pub video_width: u32,
    pub video_height: u32,
    /// Whether dragging the window border should request `ResizeDisplay` from the server.
    pub flex_display: bool,
}

#[derive(Debug, Clone)]
pub enum WindowEvent {
    Control(ControlMsg),
    /// Client area resized (renderer should call `ResizeBuffers`).
    Resized {
        width: u32,
        height: u32,
    },
    /// Debounced flex-display resize request (aligned to 16px for MediaTek).
    FlexResize {
        width: u16,
        height: u16,
    },
    Closed,
}

enum WindowCmd {
    Create {
        id: u64,
        cfg: WindowConfig,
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
    Close {
        id: u64,
    },
    Shutdown,
}

struct PerWindowState {
    id: u64,
    event_tx: Sender<WindowEvent>,
    win_w: u32,
    win_h: u32,
    vid_w: u32,
    vid_h: u32,
    flex_display: bool,
    left_down: bool,
    clip_seq: u64,
}

struct ThreadRegistry {
    hwnds: HashMap<u64, HWND>,
}

pub struct WindowHandle {
    id: u64,
    pub hwnd: isize,
    pub initial_client_size: (u32, u32),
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
    /// Start the dedicated Win32 GUI message-pump thread.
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

        self.cmd_tx
            .send(WindowCmd::Create {
                id,
                cfg,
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

        let class_name = w!("UnstableVSAppWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: class_name,
            ..Default::default()
        };

        if RegisterClassExW(&wc) == 0 {
            let _ = ready_tx.send(Err(WinError::Win32("RegisterClassExW failed".into())));
            CoUninitialize();
            return;
        }

        // Force a message queue to exist before advertising our thread ID.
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
                    if !handle_cmd(cmd, hinstance.into(), class_name, &mut reg) {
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
    class_name: PCWSTR,
    reg: &mut ThreadRegistry,
) -> bool {
    match cmd {
        WindowCmd::Create {
            id,
            cfg,
            event_tx,
            reply,
        } => {
            let res = unsafe { create_native_window(id, &cfg, event_tx, hinstance, class_name) };
            match res {
                Ok((hwnd, w, h)) => {
                    reg.hwnds.insert(id, hwnd);
                    let _ = reply.send(Ok((hwnd.0 as isize, w, h)));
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
    event_tx: Sender<WindowEvent>,
    hinstance: windows::Win32::Foundation::HINSTANCE,
    class_name: PCWSTR,
) -> Result<(HWND, u32, u32), WinError> {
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
    let (client_w, client_h) =
        compute_initial_window_size(cfg.video_width, cfg.video_height, work_w, work_h);

    let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
    let ex_style = WS_EX_APPWINDOW;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: client_w as i32,
        bottom: client_h as i32,
    };
    let _ = unsafe { AdjustWindowRectEx(&mut rect, style, false, ex_style) };

    let title_w = HSTRING::from(&cfg.title);
    let state = Box::new(PerWindowState {
        id,
        event_tx,
        win_w: client_w,
        win_h: client_h,
        vid_w: cfg.video_width.max(1),
        vid_h: cfg.video_height.max(1),
        flex_display: cfg.flex_display,
        left_down: false,
        clip_seq: 1,
    });
    let state_ptr = Box::into_raw(state);

    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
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
    .map_err(|e| {
        unsafe { drop(Box::from_raw(state_ptr)) };
        WinError::Win32(e.to_string())
    })?;

    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        if let Err(e) = set_window_aumid(hwnd, &cfg.aumid) {
            debug!(error = %e, aumid = %cfg.aumid, "Could not set window AppUserModelID");
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
    }

    let mut actual = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut actual) };
    let aw = (actual.right - actual.left).max(1) as u32;
    let ah = (actual.bottom - actual.top).max(1) as u32;
    unsafe {
        (*state_ptr).win_w = aw;
        (*state_ptr).win_h = ah;
    }

    Ok((hwnd, aw, ah))
}

unsafe fn set_window_aumid(hwnd: HWND, aumid: &str) -> Result<(), String> {
    let store: IPropertyStore =
        unsafe { SHGetPropertyStoreForWindow(hwnd) }.map_err(|e| e.to_string())?;
    let prop = PROPVARIANT::from(aumid);
    unsafe {
        store
            .SetValue(&PKEY_APP_USER_MODEL_ID, &prop)
            .map_err(|e| e.to_string())?;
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

unsafe extern "system" fn wnd_proc(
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
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let _ = unsafe { FillRect(hdc, &ps.rcPaint, HBRUSH(GetStockObject(BLACK_BRUSH).0)) };
            let _ = unsafe { EndPaint(hwnd, &ps) };
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xffff) as u32;
            let h = ((lparam.0 >> 16) & 0xffff) as u32;
            if w > 0 && h > 0 {
                st.win_w = w;
                st.win_h = h;
                let _ = st.event_tx.send(WindowEvent::Resized {
                    width: w,
                    height: h,
                });
                if st.flex_display {
                    unsafe {
                        SetTimer(Some(hwnd), RESIZE_TIMER_ID, RESIZE_DEBOUNCE_MS, None);
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == RESIZE_TIMER_ID {
                let _ = unsafe { KillTimer(Some(hwnd), RESIZE_TIMER_ID) };
                if st.flex_display && st.win_w >= 160 && st.win_h >= 160 {
                    // Preserve high enough resolution while aligning to 16px for MediaTek encoders.
                    let rw = align16(st.win_w).min(u16::MAX as u32) as u16;
                    let rh = align16(st.win_h).min(u16::MAX as u32) as u16;
                    let _ = st.event_tx.send(WindowEvent::FlexResize {
                        width: rw,
                        height: rh,
                    });
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = unpack_xy(lparam);
            if let Some(pos) = map_client_to_video(x, y, st.win_w, st.win_h, st.vid_w, st.vid_h) {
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
                if let Some(pos) = map_client_to_video(x, y, st.win_w, st.win_h, st.vid_w, st.vid_h)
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
                let _ = unsafe { ReleaseCapture() };
                let (x, y) = unpack_xy(lparam);
                if let Some(pos) = map_client_to_video(x, y, st.win_w, st.win_h, st.vid_w, st.vid_h)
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
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
            // Screen coords -> client coords
            let mut pt = windows::Win32::Foundation::POINT {
                x: (lparam.0 & 0xffff) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
            };
            let _ = unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt) };
            if let Some(pos) =
                map_client_to_video(pt.x, pt.y, st.win_w, st.win_h, st.vid_w, st.vid_h)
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
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let vk = wparam.0 as u16;
            let action = if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                KeyAction::Down
            } else {
                KeyAction::Up
            };
            let meta = current_android_meta();
            let alt = (meta & AndroidMeta::ALT_ON) != 0;
            let ctrl = (meta & AndroidMeta::CTRL_ON) != 0;

            // Built-in navigation shortcuts: Alt+Left = Back, Alt+H = Home, Alt+S = App Switch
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
        WM_CHAR => {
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
                    // Unicode fallback (accented, Indic, emoji): set clipboard + paste.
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
        WM_CLOSE => {
            let _ = st.event_tx.send(WindowEvent::Closed);
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            debug!(window_id = st.id, "Win32 window destroyed");
            let _ = st.event_tx.send(WindowEvent::Closed);
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
