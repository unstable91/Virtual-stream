//! Native Windows OLE `IDropTarget` + `WM_DROPFILES` fallback for dragging files
//! from Windows Explorer directly onto UnstableVS Android windows.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::Sender;
use windows::Win32::Foundation::{HWND, POINTL, RECT};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl,
    ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::core::{Ref, Result as WinResult, implement};

use crate::WindowEvent;

#[implement(IDropTarget)]
pub struct FileDropTarget {
    parent_hwnd: isize,
    event_tx: Sender<WindowEvent>,
    drag_hover: Arc<AtomicBool>,
    has_files: AtomicBool,
}

impl FileDropTarget {
    pub fn create(
        parent_hwnd: HWND,
        event_tx: Sender<WindowEvent>,
        drag_hover: Arc<AtomicBool>,
    ) -> IDropTarget {
        Self {
            parent_hwnd: parent_hwnd.0 as isize,
            event_tx,
            drag_hover,
            has_files: AtomicBool::new(false),
        }
        .into()
    }

    fn set_hover(&self, active: bool) {
        let prev = self.drag_hover.swap(active, Ordering::SeqCst);
        if prev != active {
            unsafe {
                let top = RECT {
                    left: 0,
                    top: 0,
                    right: 4096,
                    bottom: 64,
                };
                let hwnd = HWND(self.parent_hwnd as *mut c_void);
                let _ = InvalidateRect(Some(hwnd), Some(&top), false);
            }
        }
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl IDropTarget_Impl for FileDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let ok = pdataobj.as_ref().is_some_and(data_object_has_hdrop);
        self.has_files.store(ok, Ordering::SeqCst);
        self.set_hover(ok);
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
            }
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if self.has_files.load(Ordering::SeqCst) {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> WinResult<()> {
        self.has_files.store(false, Ordering::SeqCst);
        self.set_hover(false);
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        self.has_files.store(false, Ordering::SeqCst);
        self.set_hover(false);
        let paths = pdataobj
            .as_ref()
            .map(extract_hdrop_paths)
            .unwrap_or_default();
        let accepted = !paths.is_empty();
        if accepted {
            let _ = self.event_tx.send(WindowEvent::FilesDropped(paths));
        }
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if accepted {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        Ok(())
    }
}

fn hdrop_formatetc() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn data_object_has_hdrop(obj: &IDataObject) -> bool {
    let fmt = hdrop_formatetc();
    unsafe { obj.QueryGetData(&fmt).is_ok() }
}

fn extract_hdrop_paths(obj: &IDataObject) -> Vec<PathBuf> {
    let fmt = hdrop_formatetc();
    let Ok(mut medium) = (unsafe { obj.GetData(&fmt) }) else {
        return Vec::new();
    };
    let hdrop = HDROP(unsafe { medium.u.hGlobal.0 });
    let paths = extract_paths_from_hdrop(hdrop);
    unsafe {
        ReleaseStgMedium(&mut medium);
    }
    paths
}

/// Extract regular file paths from a Win32 `HDROP` handle (used by both `IDropTarget` and `WM_DROPFILES`).
pub fn extract_paths_from_hdrop(hdrop: HDROP) -> Vec<PathBuf> {
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, idx, None) };
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let written = unsafe { DragQueryFileW(hdrop, idx, Some(&mut buf)) };
        if written > 0 {
            let s = String::from_utf16_lossy(&buf[..written as usize]);
            let p = PathBuf::from(s);
            if p.is_file() {
                out.push(p);
            }
        }
    }
    out
}
