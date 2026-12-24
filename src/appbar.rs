//! Registration as a shell AppBar.
//!
//! Without this the dock is just a `WS_EX_TOPMOST` window: it floats on top,
//! but a maximized window still takes the whole work area and the dock covers
//! its bottom strip. Registering with `ABM_NEW` + `ABM_SETPOS` makes Windows
//! shrink the work area, so maximized windows stop at the top edge of the bar.
//! That is what makes the dock the system bar rather than something stuck on
//! top.
//!
//! The reserved rect is computed against the **monitor rect**, never against
//! `SPI_GETWORKAREA`: the work area already includes our own reservation, and
//! feeding it back would make the dock climb a bit more on every recalculation.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_WINDOWPOSCHANGED,
    APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, WM_APP};

use crate::AppState;

/// Callback message the shell sends us with the `ABN_*` notifications.
pub const WM_APP_APPBAR: u32 = WM_APP + 2;

/// Every `SHAppBarMessage` call goes through here (see `tray::bypass`).
pub fn send(msg: u32, abd: &mut APPBARDATA) -> usize {
    crate::tray::bypass(|| unsafe { SHAppBarMessage(msg, abd) })
}

fn data(hwnd: HWND, edge: u32) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: WM_APP_APPBAR,
        uEdge: edge,
        rc: RECT::default(),
        lParam: Default::default(),
    }
}

/// Rect of the primary monitor. The dock lives only there, so `SM_CXSCREEN` and
/// `SM_CYSCREEN` are enough and avoid enumerating monitors.
pub fn monitor_rect() -> RECT {
    unsafe {
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN).max(1),
            bottom: GetSystemMetrics(SM_CYSCREEN).max(1),
        }
    }
}

/// `ABM_NEW`. Idempotent from the outside: `AppState.appbar_registered`
/// prevents registering twice.
pub fn register(state: &mut AppState) {
    if state.appbar_registered {
        return;
    }
    state.appbar_registered = add(state.hwnd, ABE_BOTTOM);
}

/// `ABM_REMOVE`. Must be symmetric: if the process dies without it, the shell
/// still believes there is a bar and leaves the work area shrunk until Explorer
/// restarts.
pub fn unregister(state: &mut AppState) {
    if !state.appbar_registered {
        return;
    }
    remove(state.hwnd);
    state.appbar_registered = false;
}

/// Negotiates the strip to reserve with the shell and returns the final rect.
///
/// Only `bar_h` (the visible bar) is reserved, not the full window height: the
/// top ~55px are room for the tooltip and for magnified icons to grow.
/// Overlapping a maximized window there is exactly what the macOS dock does.
///
/// With `autohide` on nothing is reserved: the dock is hidden most of the time,
/// and permanently taking a strip from other windows for something invisible
/// would be the opposite of what the user asked for.
pub fn reserve(state: &mut AppState, thickness: i32) -> Option<RECT> {
    if !state.appbar_registered || thickness <= 0 {
        return None;
    }

    Some(reserve_edge(state.hwnd, ABE_BOTTOM, thickness))
}

pub fn add(hwnd: HWND, edge: u32) -> bool {
    let mut abd = data(hwnd, edge);
    send(ABM_NEW, &mut abd) != 0
}

pub fn remove(hwnd: HWND) {
    let mut abd = data(hwnd, ABE_BOTTOM);
    send(ABM_REMOVE, &mut abd);
}

/// Reserves `thickness` pixels at the top or bottom edge and returns the rect
/// the shell granted.
pub fn reserve_edge(hwnd: HWND, edge: u32, thickness: i32) -> RECT {
    // The shell expects the full monitor width: only the thickness determines
    // how much is reserved.
    let mut abd = data(hwnd, edge);
    abd.rc = monitor_rect();
    // QUERYPOS moves the outer edge to avoid other appbars but does not
    // preserve the thickness: the opposite edge has to be derived again.
    let fit = |rc: &mut RECT| {
        if edge == ABE_TOP {
            rc.bottom = rc.top + thickness;
        } else {
            rc.top = rc.bottom - thickness;
        }
    };
    fit(&mut abd.rc);
    send(ABM_QUERYPOS, &mut abd);
    fit(&mut abd.rc);
    send(ABM_SETPOS, &mut abd);
    abd.rc
}

/// Tells the shell we moved. Without this, other appbars may keep a stale idea
/// of where we are.
pub fn notify_pos_changed(state: &AppState) {
    if !state.appbar_registered {
        return;
    }
    let mut abd = data(state.hwnd, ABE_BOTTOM);
    send(ABM_WINDOWPOSCHANGED, &mut abd);
}
