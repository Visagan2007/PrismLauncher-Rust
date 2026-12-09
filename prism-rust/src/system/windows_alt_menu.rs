use std::cell::Cell;

use eframe::egui::Context;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_LMENU, VK_MENU, VK_RMENU},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{WM_KEYUP, WM_SYSKEYUP},
    },
};

const ALT_MENU_SUBCLASS: usize = 1;

struct AltRelease {
    pending_toggle: Cell<bool>,
    ctx: Context,
}

pub(crate) struct AltMenuListener {
    window: HWND,
    release: Box<AltRelease>,
}

impl AltMenuListener {
    pub(crate) fn install(frame: &eframe::Frame, ctx: &Context) -> Option<Self> {
        let RawWindowHandle::Win32(handle) = frame.window_handle().ok()?.as_raw() else {
            return None;
        };
        let window = HWND(handle.hwnd.get() as _);
        let release = Box::new(AltRelease {
            pending_toggle: Cell::new(false),
            ctx: ctx.clone(),
        });
        // The window and its callback run on the UI thread. The Box stays pinned
        // at a stable address until Drop removes the subclass.
        let installed = unsafe {
            SetWindowSubclass(
                window,
                Some(on_window_message),
                ALT_MENU_SUBCLASS,
                (&*release as *const AltRelease) as usize,
            )
        };
        installed.as_bool().then(|| Self { window, release })
    }

    pub(crate) fn take_toggle(&self) -> bool {
        self.release.pending_toggle.replace(false)
    }
}

impl Drop for AltMenuListener {
    fn drop(&mut self) {
        // Remove the callback before releasing its data.
        let _ = unsafe {
            RemoveWindowSubclass(self.window, Some(on_window_message), ALT_MENU_SUBCLASS)
        };
    }
}

unsafe extern "system" fn on_window_message(
    window: HWND,
    message: u32,
    key: WPARAM,
    flags: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    if matches!(message, WM_KEYUP | WM_SYSKEYUP)
        && [VK_MENU, VK_LMENU, VK_RMENU]
            .into_iter()
            .any(|alt| usize::from(alt.0) == key.0)
        && unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } >= 0
    {
        // The registered listener owns this data and outlives the callback.
        let release = unsafe { &*(data as *const AltRelease) };
        release.pending_toggle.set(!release.pending_toggle.get());
        release.ctx.request_repaint();
    }
    unsafe { DefSubclassProc(window, message, key, flags) }
}
