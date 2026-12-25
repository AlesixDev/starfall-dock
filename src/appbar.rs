use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, MonitorFromRect,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_WINDOWPOSCHANGED,
    APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, WM_APP};
use windows::core::BOOL;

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

fn info(monitor: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let found = unsafe { GetMonitorInfoW(monitor, &mut info) };
    found.as_bool().then_some(info)
}

/// Rects of the monitors: the primary one first and the rest from left to right.
fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        // SAFETY: it is the `Vec` passed below, alive during the whole call.
        unsafe { (*(found.0 as *mut Vec<HMONITOR>)).push(monitor) };
        true.into()
    }
    let mut found: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut found as isize));
    }
    let mut rects: Vec<RECT> = found
        .into_iter()
        .filter_map(|m| Some(info(m)?.rcMonitor))
        .collect();
    // The top left corner of the primary one is the origin.
    rects.sort_by_key(|r| ((r.left, r.top) != (0, 0), r.left, r.top));
    rects
}

/// The monitors one of the `*_monitor` keys asks for. Never empty: without the
/// one it wants, it is the primary.
pub fn pick(choice: &str) -> Vec<RECT> {
    let all = monitors();
    let index = picked(choice, all.len());
    let rects = match index {
        Some(index) => all.get(index).copied().into_iter().collect(),
        None => all,
    };
    if rects.is_empty() {
        return vec![monitor_at(POINT::default())];
    }
    rects
}

/// Position in `monitors`, or `None` for all of them.
fn picked(choice: &str, count: usize) -> Option<usize> {
    let index = match choice {
        "all" => return None,
        "secondary" => 1,
        number => number.parse().map_or(0, |n: usize| n.saturating_sub(1)),
    };
    Some(if index < count { index } else { 0 })
}

pub fn monitor_at(pt: POINT) -> RECT {
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    info(monitor).map_or(
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        },
        |i| i.rcMonitor,
    )
}

/// The one the user is working on.
pub fn monitor_at_cursor() -> RECT {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    monitor_at(pt)
}

/// What the bars leave free on a monitor.
pub fn work_area(monitor: &RECT) -> RECT {
    let handle = unsafe { MonitorFromRect(monitor, MONITOR_DEFAULTTONEAREST) };
    info(handle).map_or(*monitor, |i| i.rcWork)
}

pub fn dpi_of(monitor: &RECT) -> u32 {
    let (mut x, mut y) = (0, 0);
    unsafe {
        let handle = MonitorFromRect(monitor, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    if x == 0 { 96 } else { x }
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

    Some(reserve_edge(
        state.hwnd,
        ABE_BOTTOM,
        thickness,
        state.monitor,
    ))
}

pub fn add(hwnd: HWND, edge: u32) -> bool {
    let mut abd = data(hwnd, edge);
    send(ABM_NEW, &mut abd) != 0
}

pub fn remove(hwnd: HWND) {
    let mut abd = data(hwnd, ABE_BOTTOM);
    send(ABM_REMOVE, &mut abd);
}

/// Reserves `thickness` pixels at the top or bottom edge of `monitor` and returns the rect
/// the shell granted.
pub fn reserve_edge(hwnd: HWND, edge: u32, thickness: i32, monitor: RECT) -> RECT {
    // The shell expects the full monitor width: only the thickness determines
    // how much is reserved.
    let mut abd = data(hwnd, edge);
    abd.rc = monitor;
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

#[cfg(test)]
mod tests {
    use super::picked;

    #[test]
    fn a_missing_monitor_falls_back_to_the_primary() {
        assert_eq!(picked("all", 2), None);
        assert_eq!(picked("primary", 2), Some(0));
        assert_eq!(picked("secondary", 2), Some(1));
        assert_eq!(picked("secondary", 1), Some(0));
        assert_eq!(picked("3", 3), Some(2));
        assert_eq!(picked("3", 2), Some(0));
        assert_eq!(picked("0", 2), Some(0));
        assert_eq!(picked("nonsense", 2), Some(0));
    }
}
