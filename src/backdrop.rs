//! Blur behind the bars. A layered window cannot have it, so it goes in a
//! window of its own, right below the bar.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{BLACKNESS, BeginPaint, EndPaint, PAINTSTRUCT, PatBlt};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SW_HIDE, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use crate::config::Effect;

/// Almost none of its own: the bar already paints it.
const TINT: u32 = 0x0100_0000;

/// Radius Windows rounds its corners with, at 96 DPI. Its effects ignore any
/// other shape, so the bars take this one while they have an effect.
pub const RADIUS: f32 = 8.0;

#[derive(Default)]
pub struct Backdrop {
    /// One window per piece of bar: the effect always fills the whole window.
    panes: Vec<Pane>,
    effect: Effect,
}

struct Pane {
    hwnd: HWND,
    /// Where it is; `None` if hidden.
    area: Option<RECT>,
}

impl Backdrop {
    /// Puts the effect under `bar`, in the given screen rects.
    pub fn update(
        &mut self,
        bar: HWND,
        screen: &RECT,
        effect: Effect,
        shapes: &[RECT],
        rounded: bool,
    ) {
        let Some(accent) = effect.accent() else {
            self.panes.clear();
            self.effect = effect;
            return;
        };
        while self.panes.len() < shapes.len() {
            let Some(hwnd) = create() else {
                return;
            };
            crate::menu::set_accent(hwnd, accent, TINT);
            self.panes.push(Pane { hwnd, area: None });
        }
        if self.effect != effect {
            for pane in &self.panes {
                crate::menu::set_accent(pane.hwnd, accent, TINT);
            }
            self.effect = effect;
        }
        // Never past the screen: there may be another monitor there.
        for (i, pane) in self.panes.iter_mut().enumerate() {
            let area = shapes.get(i).map(|r| RECT {
                left: r.left.max(screen.left),
                top: r.top.max(screen.top),
                right: r.right.min(screen.right),
                bottom: r.bottom.min(screen.bottom),
            });
            pane.place(bar, area, rounded);
        }
    }
}

impl Pane {
    fn place(&mut self, bar: HWND, area: Option<RECT>, rounded: bool) {
        if area == self.area {
            return;
        }
        self.area = area;
        unsafe {
            let Some(r) = area else {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                return;
            };
            let corners = if rounded {
                DWMWCP_ROUND
            } else {
                DWMWCP_DONOTROUND
            };
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corners).cast(),
                size_of_val(&corners) as u32,
            );
            let _ = SetWindowPos(
                self.hwnd,
                Some(bar),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn create() -> Option<HWND> {
    unsafe {
        let class = w!("StarfallBackdropWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: class,
            ..Default::default()
        };
        // Fails from the second one on: the class already exists.
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class,
            w!("starfall-backdrop"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
        .ok()?;
        let border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border).cast(),
            size_of_val(&border) as u32,
        );
        Some(hwnd)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                // Zeroes, alpha included: only the effect is seen.
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let r = ps.rcPaint;
                let _ = PatBlt(
                    hdc,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    BLACKNESS,
                );
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
