use std::cell::RefCell;
use std::sync::OnceLock;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP,
    HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MonitorFromWindow, ReleaseDC, SelectObject,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED, ABN_WINDOWARRANGE};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
    DeregisterShellHookWindow, DestroyWindow, GWLP_USERDATA, GetCursorPos, GetForegroundWindow,
    GetWindowLongPtrW, HSHELL_HIGHBIT, HSHELL_WINDOWACTIVATED, HSHELL_WINDOWCREATED,
    HSHELL_WINDOWDESTROYED, HWND_BOTTOM, HWND_TOPMOST, IDC_ARROW, IsIconic, IsWindowVisible,
    KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW, RegisterShellHookWindow,
    RegisterWindowMessageW, SPI_SETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOZORDER, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, ULW_ALPHA,
    UPDATELAYEREDWINDOWINFO, UpdateLayeredWindow, UpdateLayeredWindowIndirect, WM_APP,
    WM_CAPTURECHANGED, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ENDSESSION, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WM_WINDOWPOSCHANGED, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WindowFromPoint,
};
use windows::core::PCWSTR;

use crate::appbar::WM_APP_APPBAR;
use crate::config::Config;
use crate::render::{Metrics, REVEAL_PX};
use crate::taskbar::PinSource;
use crate::util::{pack, set_z, unpack_point, wide};
use crate::{AppState, AutohidePhase};

pub const WM_APP_TRAYICON: u32 = WM_APP + 1;
/// The topbar asks to open the app menu.
pub const WM_APP_MENU: u32 = WM_APP + 3;
/// From the topbar: show the power menu.
pub const WM_APP_POWER: u32 = WM_APP + 4;

const TIMER_ANIM: usize = 1;
const TIMER_TOOLTIP: usize = 2;
const TIMER_AUTOHIDE: usize = 3;
const TIMER_PROCS: usize = 4;
const TIMER_WINDOWS: usize = 5;
const TIMER_DRAG: usize = 6;
const TIMER_CONFIG: usize = 7;
const TIMER_SCREENS: usize = 8;

/// ~60fps. `SetTimer` has a minimum of ~10ms and is not deterministic under
/// load, so there is no point in aiming higher.
const ANIM_INTERVAL_MS: u32 = 16;
const AUTOHIDE_DELAY_MS: u32 = 600;
/// How long a drag must linger over an icon for its app to come to the front.
const DRAG_DELAY_MS: u32 = 500;
/// Backup for what the shell hook does not report (e.g. a window that gets its
/// title late).
const PROC_SCAN_MS: u32 = 2_000;
/// Groups bursts from the shell hook and gives a new window time to finish
/// initializing.
const WINDOWS_DEBOUNCE_MS: u32 = 100;

/// Editors save in several steps: wait until they finish.
const CONFIG_DEBOUNCE_MS: u32 = 150;

/// Connecting a monitor moves windows around for a while.
const SCREENS_DEBOUNCE_MS: u32 = 400;

const CLASS_NAME: &str = "StarfallDockWindow";

/// `"TaskbarCreated"` is broadcast when Explorer restarts; without adding the
/// icon again the app would be left with no way to quit.
fn taskbar_created_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| {
        let name = wide("TaskbarCreated");
        unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
    })
}

/// Message the shell uses to report that a window was opened, closed or
/// activated.
fn shell_hook_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| {
        let name = wide("SHELLHOOK");
        unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
    })
}

// ---------------------------------------------------------------------------
// Presentation surface
// ---------------------------------------------------------------------------

const PER_PIXEL_ALPHA: BLENDFUNCTION = BLENDFUNCTION {
    BlendOp: AC_SRC_OVER as u8,
    BlendFlags: 0,
    SourceConstantAlpha: 255,
    AlphaFormat: AC_SRC_ALPHA as u8,
};

/// A single 32bpp BGRA `CreateDIBSection` plus the memory DC it lives in.
/// Recreated only when the window dimensions change (pin reload or DPI change),
/// never per frame.
pub struct DibSection {
    pub hdc: HDC,
    hbm: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
    /// DPI it was created for, to detect when it has to be recreated.
    dpi: u32,
}

impl DibSection {
    pub fn new(width: i32, height: i32, dpi: u32) -> Option<DibSection> {
        let width = width.max(1);
        let height = height.max(1);
        unsafe {
            let screen = GetDC(None);
            let hdc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if hdc.is_invalid() {
                return None;
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Top-down: row 0 is the top one, as in `Pixmap`.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(hdc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(hbm.into());
                let _ = DeleteDC(hdc);
                return None;
            }

            let old_bitmap = SelectObject(hdc, hbm.into());

            Some(DibSection {
                hdc,
                hbm,
                old_bitmap,
                bits: bits.cast(),
                width,
                height,
                dpi,
            })
        }
    }

    pub fn matches(&self, width: i32, height: i32, dpi: u32) -> bool {
        self.width == width.max(1) && self.height == height.max(1) && self.dpi == dpi
    }

    /// Copies the `Pixmap` (premultiplied RGBA) to the DIB, swizzling to BGRA,
    /// which is what `UpdateLayeredWindow` expects with `AC_SRC_ALPHA`. No
    /// allocation: writes directly to the section's bits.
    pub fn blit(&mut self, pixmap: &tiny_skia::Pixmap) {
        self.blit_rows(pixmap, 0, self.height);
    }

    /// Like `blit`, only for rows `top..bottom`.
    pub fn blit_rows(&mut self, pixmap: &tiny_skia::Pixmap, top: i32, bottom: i32) {
        let w = (pixmap.width() as i32).min(self.width) as usize;
        let h = (pixmap.height() as i32).min(self.height).min(bottom).max(0) as usize;
        let top = top.max(0) as usize;
        let src = pixmap.data();
        let src_stride = pixmap.width() as usize * 4;
        let dst_stride = self.width as usize * 4;

        for y in top..h {
            // SAFETY: `bits` points to `width * height * 4` bytes and both `y`
            // and `w` are bounded by those dimensions.
            let dst_row =
                unsafe { std::slice::from_raw_parts_mut(self.bits.add(y * dst_stride), w * 4) };
            let src_row = &src[y * src_stride..y * src_stride + w * 4];
            for (d, s) in dst_row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0)
            {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
    }

    /// Presents only `dirty`, without moving or resizing the window. For
    /// animating a detail without recomposing it all every frame.
    pub fn push_part(&self, hwnd: HWND, dirty: &RECT) {
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let origin = POINT::default();
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            psize: &size,
            hdcSrc: self.hdc,
            pptSrc: &origin,
            pblend: &PER_PIXEL_ALPHA,
            dwFlags: ULW_ALPHA,
            prcDirty: dirty,
            ..Default::default()
        };
        unsafe {
            let _ = UpdateLayeredWindowIndirect(hwnd, &info);
        }
    }

    /// Presents the whole surface as the content of a layered window.
    pub fn push_to(&self, hwnd: HWND, x: i32, y: i32) {
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE {
                    cx: self.width,
                    cy: self.height,
                }),
                Some(self.hdc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&PER_PIXEL_ALPHA),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for DibSection {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_bitmap);
            let _ = DeleteObject(self.hbm.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

// ---------------------------------------------------------------------------
// Creation
// ---------------------------------------------------------------------------

pub fn init_dpi_awareness() {
    unsafe {
        // Must come before creating any window, otherwise Windows applies
        // bitmap scaling and the dock looks blurry.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn window_dpi(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

/// Should the dock reserve space from the shell? Not with `autohide` on: it is
/// hidden most of the time, and permanently taking a strip from other windows
/// for something invisible would be the opposite of what was asked.
pub fn should_reserve(state: &AppState) -> bool {
    state.config.reserve_space && !state.config.autohide
}

/// Window rect: horizontally centered and anchored to the bottom edge.
///
/// When we reserve space as an AppBar, the anchor is computed against the rect
/// returned by the shell, which derives from the **monitor**, not from
/// `SPI_GETWORKAREA`. The work area already includes our own reservation, and
/// feeding it back would make the dock climb a bit more on every recalculation.
pub fn compute_dock_rect(state: &mut AppState) -> (i32, i32, i32, i32) {
    let m = Metrics::new(state);
    let h = m.window_height().max(1);

    let anchor = if should_reserve(state) {
        // Only the visible bar is reserved, not the full height: the top ~55px
        // are room for the tooltip and for magnified icons to grow. Overlapping
        // a maximized window there is exactly how the macOS dock behaves.
        crate::appbar::reserve(state, (m.bar_h + m.margin).ceil() as i32)
    } else {
        None
    };

    let area = match anchor {
        Some(reserved) => reserved,
        // With the taskbar hidden the usable edge is the screen's; the work
        // area may still include a reservation of ours that was just released.
        None if crate::winbar::is_hidden() => state.monitor,
        None => crate::appbar::work_area(&state.monitor),
    };
    let area_w = (area.right - area.left).max(1);

    let w = m
        .window_width(
            state.items.len(),
            crate::render::separator_index(state).is_some(),
        )
        .min(area_w);
    let x = area.left + (area_w - w) / 2;
    let y = area.bottom - h;
    (x, y, w, h)
}

pub fn create_window(state: *mut AppState) -> Option<HWND> {
    unsafe {
        let class = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        // Fails from the second dock on: the class already exists.
        RegisterClassW(&wc);

        let (x, y, w, h) = compute_dock_rect(&mut *state);
        (*state).win_x = x;
        (*state).win_y = y;
        (*state).win_w = w;
        (*state).win_h = h;

        let name = wide("starfall-dock");
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            PCWSTR(class.as_ptr()),
            PCWSTR(name.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            None,
            Some(state.cast()),
        )
        .ok()
    }
}

/// Shows the window without activating it and starts the only permanent timer.
pub fn show(state: &mut AppState) {
    unsafe {
        let _ = ShowWindow(state.hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(state.hwnd), TIMER_PROCS, PROC_SCAN_MS, None);
        let _ = RegisterShellHookWindow(state.hwnd);
    }
    crate::drag::register(state.hwnd);
    if state.config.autohide {
        start_hide_delay(state);
    }
}

// ---------------------------------------------------------------------------
// Presentation
// ---------------------------------------------------------------------------

pub fn present(state: &mut AppState) {
    if !state.dirty {
        return;
    }
    crate::render::draw(state);

    let AppState {
        hwnd,
        pixmap,
        dib,
        win_x,
        win_y,
        ..
    } = state;
    let Some(dib) = dib.as_mut() else {
        return;
    };

    dib.blit(pixmap);
    dib.push_to(*hwnd, *win_x, *win_y);
    state.dirty = false;
    sync_backdrop(state);
}

/// Moves the background effect to where the bar is now.
fn sync_backdrop(state: &mut AppState) {
    let bar = state
        .bar
        .filter(|_| !state.fullscreen_app && state.game.is_none())
        .map(|r| RECT {
            left: state.win_x + r.left().round() as i32,
            top: state.win_y + r.top().round() as i32,
            right: state.win_x + r.right().round() as i32,
            bottom: state.win_y + r.bottom().round() as i32,
        });
    let effect = state.config.dock_effect;
    state.backdrop.update(
        state.hwnd,
        &state.monitor,
        effect,
        bar.as_slice(),
        state.config.dock_radius > 0,
    );
}

/// The game being played on the monitor of `bar`, if any. `current` is the one
/// there was.
fn game_on(bar: HWND, current: Option<HWND>, foreground: HWND, config: &Config) -> Option<HWND> {
    if !config.hide_in_games {
        return None;
    }
    let here = |window: HWND| unsafe {
        MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST)
            == MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST)
    };
    let window = if here(foreground) {
        foreground
    } else {
        // Using another monitor does not take the game off this one.
        current.filter(|&game| {
            here(game) && unsafe { IsWindowVisible(game).as_bool() && !IsIconic(game).as_bool() }
        })?
    };
    let exe = crate::apps::window_exe(window)?;
    crate::games::is_game(&exe, config).then_some(window)
}

/// Hides the dock and the topbar while a game is the active window. Fullscreen
/// ones are announced by the shell, but not those in a window.
fn sync_game(state: &mut AppState) {
    let foreground = unsafe { GetForegroundWindow() };
    // There is none for a moment when switching windows.
    if foreground.is_invalid() {
        return;
    }
    if state.main.is_invalid() {
        let config = &state.config;
        crate::topbar::sync_games(|bar, current| game_on(bar, current, foreground, config));
    }
    let game = game_on(state.hwnd, state.game, foreground, &state.config);
    let in_game = game.is_some();
    if std::mem::replace(&mut state.game, game).is_some() == in_game {
        return;
    }
    if in_game {
        cancel_tooltip(state);
    }
    let show = if in_game { SW_HIDE } else { SW_SHOWNOACTIVATE };
    unsafe {
        let _ = ShowWindow(state.hwnd, show);
    }
    sync_backdrop(state);
}

/// On top of everything, unless there is a fullscreen app.
fn z_order(state: &AppState) -> HWND {
    if state.fullscreen_app {
        HWND_BOTTOM
    } else {
        HWND_TOPMOST
    }
}

/// Recomputes the rect, moves the window and recreates pixmap + DIB if the size
/// changed. Called after reloading pins or a DPI or work area change.
pub fn relayout_window(state: &mut AppState) {
    // `ABM_SETPOS` changes the work area, and Windows answers with a
    // `WM_SETTINGCHANGE` that comes back in here. The reservation is
    // idempotent, so it converges by itself, but this guard keeps a shell that
    // always broadcasts the change from sending us into infinite recursion and
    // hanging the thread.
    if state.relayout_guard {
        return;
    }
    state.relayout_guard = true;

    let (x, y, w, h) = compute_dock_rect(state);
    let resized = w != state.win_w || h != state.win_h;
    let moved = x != state.win_x || y != state.win_y;

    state.win_x = x;
    state.win_y = y;
    state.win_w = w;
    state.win_h = h;

    if resized {
        state.resize_surface();
    }
    if resized || moved {
        unsafe {
            // The dock changes size as apps open: it must not jump above one
            // that is fullscreen.
            let after = z_order(state);
            let _ = SetWindowPos(state.hwnd, Some(after), x, y, w, h, SWP_NOACTIVATE);
        }
        crate::appbar::notify_pos_changed(state);
    }
    // The base icon size depends on the DPI and the config; if it changed, the
    // prescaled icons must be regenerated before the next frame.
    let base_px = Metrics::new(state).icon.round() as u32;
    crate::icons::ensure_base(state, base_px);

    // The autohide offset is measured against the bar height, which may have
    // changed.
    sync_autohide_target(state);
    crate::render::relayout(state);
    state.dirty = true;
    state.relayout_guard = false;
}

// ---------------------------------------------------------------------------
// Timers
// ---------------------------------------------------------------------------

/// Arms the animation timer only if needed, and kills it as soon as everything
/// settles. This is what makes idle CPU really 0%.
pub fn ensure_anim_timer(state: &mut AppState, needed: bool) {
    unsafe {
        if needed && !state.anim_timer {
            SetTimer(Some(state.hwnd), TIMER_ANIM, ANIM_INTERVAL_MS, None);
            state.anim_timer = true;
        } else if !needed && state.anim_timer {
            let _ = KillTimer(Some(state.hwnd), TIMER_ANIM);
            state.anim_timer = false;
        }
    }
}

fn start_tooltip_timer(state: &mut AppState) {
    unsafe {
        let _ = KillTimer(Some(state.hwnd), TIMER_TOOLTIP);
        SetTimer(
            Some(state.hwnd),
            TIMER_TOOLTIP,
            state.config.tooltip_delay().max(1),
            None,
        );
    }
}

fn cancel_tooltip(state: &mut AppState) {
    unsafe {
        let _ = KillTimer(Some(state.hwnd), TIMER_TOOLTIP);
    }
    if state.tooltip.visible {
        state.tooltip.visible = false;
        state.dirty = true;
    }
    state.tooltip.hovered = None;
}

// ---------------------------------------------------------------------------
// Auto-hide
// ---------------------------------------------------------------------------

/// Offset that leaves exactly `REVEAL_PX` of the bar peeking over the bottom
/// edge. Measured against `bar_h`, not the window height: the bar starts at
/// `win_h - bar_h`, so shifting it by the full height would take it out of the
/// window and leave the strip at alpha 0: invisible and, worse, unable to
/// receive the `WM_MOUSEMOVE` that shows the dock again.
fn hidden_offset(state: &AppState) -> f32 {
    let m = Metrics::new(state);
    (m.bar_h + m.margin - REVEAL_PX).max(0.0)
}

fn sync_autohide_target(state: &mut AppState) {
    state.autohide.target = match state.autohide.phase {
        AutohidePhase::Hidden | AutohidePhase::SlidingOut => hidden_offset(state),
        _ => 0.0,
    };
}

fn start_hide_delay(state: &mut AppState) {
    if !state.config.autohide {
        return;
    }
    // Don't hide with a tooltip showing or a click in progress: the user is
    // clearly interacting.
    if state.tooltip.visible || state.lbutton_down || state.menu_open || state.pinned {
        return;
    }
    // Already hidden or on its way.
    if matches!(
        state.autohide.phase,
        AutohidePhase::Hidden | AutohidePhase::SlidingOut
    ) {
        return;
    }
    state.autohide.phase = AutohidePhase::HidingDelay;
    unsafe {
        let _ = KillTimer(Some(state.hwnd), TIMER_AUTOHIDE);
        SetTimer(Some(state.hwnd), TIMER_AUTOHIDE, AUTOHIDE_DELAY_MS, None);
    }
}

/// Cursor position in client coordinates, if it is over the dock.
fn cursor_over(state: &AppState) -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    let over = unsafe { GetCursorPos(&mut pt).is_ok() && WindowFromPoint(pt) == state.hwnd };
    over.then_some((pt.x - state.win_x, pt.y - state.win_y))
}

/// Applies the autohide change without restarting, including the space
/// reservation.
fn set_autohide(state: &mut AppState, on: bool) {
    if !on {
        cancel_hide(state);
    }
    state.config.autohide = on;
    if on {
        // Registering again releases the reserved strip.
        crate::appbar::unregister(state);
        crate::appbar::register(state);
        start_hide_delay(state);
    }
    relayout_window(state);
    present(state);
}

// ---------------------------------------------------------------------------
// Several monitors
// ---------------------------------------------------------------------------

thread_local! {
    /// The docks that are not the main one.
    static EXTRAS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` with each extra dock. The caller may hold the main one, which is
/// never among them.
fn each_extra(mut f: impl FnMut(&mut AppState)) {
    for hwnd in EXTRAS.with_borrow(Vec::clone) {
        // SAFETY: called from the main dock or from the message loop.
        if let Some(extra) = unsafe { state_of(hwnd) } {
            f(extra);
        }
    }
}

/// The dock that owns the config.
fn main_dock(state: &AppState) -> HWND {
    if state.main.is_invalid() {
        state.hwnd
    } else {
        state.main
    }
}

fn close_extras() {
    for hwnd in EXTRAS.take() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Puts a dock and a topbar on each of the monitors the config asks for.
pub fn sync_screens(state: &mut AppState) {
    let mut monitors = crate::appbar::pick(&state.config.dock_monitor).into_iter();
    let own = monitors.next().unwrap_or(state.monitor);
    let others: Vec<RECT> = monitors.collect();
    let mut current = Vec::new();
    each_extra(|extra| current.push(extra.monitor));
    if current != others {
        close_extras();
    }
    if state.monitor != own {
        state.monitor = own;
        state.dpi = crate::appbar::dpi_of(&own);
        // The strip of the previous monitor is released.
        crate::appbar::unregister(state);
        crate::appbar::register(state);
        relayout_window(state);
        state.dirty = true;
        present(state);
    }
    if current != others {
        for monitor in others {
            let extra = AppState::open_extra(state.hwnd, state.config.clone(), monitor);
            EXTRAS.with_borrow_mut(|extras| extras.extend(extra));
        }
    }
    crate::topbar::apply(state.hwnd, &state.config);
}

/// The pinned apps changed.
pub fn reload_pins(state: &mut AppState) {
    let reload = |state: &mut AppState| {
        crate::taskbar::reload(state);
        relayout_window(state);
        present(state);
    };
    reload(state);
    each_extra(reload);
}

/// State of the dock window; `None` before it exists and after it is destroyed.
///
/// # Safety
/// Only from the UI thread, and without another borrow of the state alive.
unsafe fn state_of<'a>(dock: HWND) -> Option<&'a mut AppState> {
    unsafe { (GetWindowLongPtrW(dock, GWLP_USERDATA) as *mut AppState).as_mut() }
}

pub fn config(dock: HWND) -> Option<Config> {
    // SAFETY: called from the settings `WndProc`; the borrow ends here.
    unsafe { state_of(dock) }.map(|state| state.config.clone())
}

/// A change made in the settings.
pub fn change_config(dock: HWND, next: Config) {
    // SAFETY: called from the settings `WndProc`.
    if let Some(state) = unsafe { state_of(dock) } {
        apply_config(state, next);
    }
}

/// Keeps the docks in view, or lets them hide again.
pub fn set_pinned(dock: HWND, pinned: bool) {
    let pin = |state: &mut AppState| {
        state.pinned = pinned;
        if pinned {
            cancel_hide(state);
        } else {
            start_hide_delay(state);
        }
    };
    // SAFETY: called when the settings open and close.
    if let Some(state) = unsafe { state_of(dock) } {
        pin(state);
    }
    each_extra(pin);
}

/// Something changed in the config folder.
pub fn config_changed(state: &AppState) {
    unsafe { SetTimer(Some(state.hwnd), TIMER_CONFIG, CONFIG_DEBOUNCE_MS, None) };
}

/// Applies an edited config without restarting. Only for the main dock, which
/// passes it on to the others.
fn apply_config(state: &mut AppState, next: Config) {
    if next == state.config {
        return;
    }
    crate::util::dbg_log!("config: {next:?}");
    crate::anim::set_enabled(next.animations);
    crate::settings::refresh();
    if next.hide_taskbar != state.config.hide_taskbar {
        if next.hide_taskbar {
            crate::winbar::hide();
        } else {
            crate::winbar::restore();
        }
    }
    let moved = (&next.dock_monitor, &next.topbar_monitor)
        != (&state.config.dock_monitor, &state.config.topbar_monitor);
    if moved {
        // Later: this may come from the menu of one of the docks to close.
        unsafe { SetTimer(Some(state.hwnd), TIMER_SCREENS, 10, None) };
    } else {
        crate::topbar::apply(state.hwnd, &next);
    }
    each_extra(|extra| apply_looks(extra, next.clone()));
    apply_looks(state, next);
}

/// The part of `apply_config` that each dock does on its own.
fn apply_looks(state: &mut AppState, next: Config) {
    let geometry = |c: &Config| {
        let sizes = [c.icon_size, c.dock_gap, c.dock_zoom, c.dock_margin];
        let windows = [c.autohide, c.reserve_space, c.hide_taskbar, c.show_topbar];
        (
            sizes,
            windows,
            [c.show_trash, c.show_desktop],
            c.dock_order.clone(),
        )
    };
    let only_looks = geometry(&next) == geometry(&state.config);
    if only_looks {
        // Dragging the slider: no need to negotiate the space again.
        state.config = next;
        state.dirty = true;
        present(state);
        return;
    }
    let reserved = should_reserve(state);
    let autohide = next.autohide;
    // `set_autohide` needs to see the old value.
    let next = Config {
        autohide: state.config.autohide,
        ..next
    };
    let old = std::mem::replace(&mut state.config, next);

    if reserved && !should_reserve(state) {
        // Registering again releases the reserved strip.
        crate::appbar::unregister(state);
        crate::appbar::register(state);
    }
    if (state.config.show_trash, state.config.show_desktop) != (old.show_trash, old.show_desktop)
        || state.config.dock_order != old.dock_order
    {
        crate::taskbar::reload(state);
    }
    if autohide != old.autohide {
        set_autohide(state, autohide);
    }
    relayout_window(state);
    state.dirty = true;
    present(state);
}

/// Runs a menu while keeping the dock in view.
///
/// # Safety
/// `ptr` must be the window's live `AppState`.
unsafe fn hold_open<R>(ptr: *mut AppState, menu: impl FnOnce() -> R) -> R {
    unsafe {
        (*ptr).menu_open = true;
        let result = menu();
        (*ptr).menu_open = false;
        start_hide_delay(&mut *ptr);
        result
    }
}

fn cancel_hide(state: &mut AppState) {
    unsafe {
        let _ = KillTimer(Some(state.hwnd), TIMER_AUTOHIDE);
    }
    if !state.config.autohide {
        return;
    }
    if !matches!(state.autohide.phase, AutohidePhase::Shown) {
        state.autohide.phase = AutohidePhase::SlidingIn;
        state.autohide.target = 0.0;
        ensure_anim_timer(state, true);
    }
}

// ---------------------------------------------------------------------------
// WndProc
// ---------------------------------------------------------------------------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            let state = cs.lpCreateParams as *mut AppState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
            if !state.is_null() {
                (*state).hwnd = hwnd;
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &mut *ptr;

        let is_main = state.main.is_invalid();

        if msg == taskbar_created_msg() {
            // The main dock takes care of all of them.
            if !is_main {
                return LRESULT(0);
            }
            // It may be the one `tray` broadcasts, with the same Explorer as
            // before.
            if !crate::winbar::explorer_changed() {
                // Our own icon goes in the topbar panel like any other.
                crate::shell::add_tray_icon(hwnd);
                return LRESULT(0);
            }
            crate::topbar::explorer_restarted();
            crate::shell::add_tray_icon(hwnd);
            // The new Explorer brings its taskbar visible and knows nothing
            // about our appbar: both have to be redone.
            if crate::winbar::is_hidden() {
                crate::winbar::hide();
            }
            let register = |state: &mut AppState| {
                state.appbar_registered = false;
                crate::appbar::register(state);
                relayout_window(state);
                present(state);
            };
            register(state);
            each_extra(register);
            return LRESULT(0);
        }

        if msg == shell_hook_msg() {
            let event = wparam.0 as u32 & !HSHELL_HIGHBIT;
            if matches!(
                event,
                HSHELL_WINDOWCREATED | HSHELL_WINDOWDESTROYED | HSHELL_WINDOWACTIVATED
            ) {
                SetTimer(Some(hwnd), TIMER_WINDOWS, WINDOWS_DEBOUNCE_MS, None);
                if is_main {
                    crate::topbar::window_changed();
                }
            }
            return LRESULT(0);
        }

        match msg {
            WM_MOUSEMOVE => {
                on_mouse_move(state, lparam);
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                state.tracking_mouse = false;
                // During a drag, `drag_leave` decides.
                if !state.dragging && !state.moving {
                    on_mouse_leave(state);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                state.lbutton_down = true;
                let (x, y) = client_point(lparam);
                state.pressed = crate::render::hit_test(state, x, y)
                    .filter(|&i| is_movable(state, i))
                    .map(|i| (i, x));
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                state.lbutton_down = false;
                state.pressed = None;
                if state.moving {
                    // Saves the order in `WM_CAPTURECHANGED`.
                    let _ = ReleaseCapture();
                } else {
                    on_left_click(state, lparam);
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if std::mem::take(&mut state.moving) {
                    state.pressed = None;
                    state.lbutton_down = false;
                    save_order(state);
                    if cursor_over(state).is_none() {
                        on_mouse_leave(state);
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                on_timer(state, wparam.0);
                LRESULT(0)
            }
            WM_APP_TRAYICON => {
                let event = (lparam.0 & 0xFFFF) as u32;
                match event {
                    WM_LBUTTONUP => crate::settings::open(hwnd),
                    WM_RBUTTONUP => run_menu(ptr),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_APP_POWER => {
                // Runs its own message loop: `state` is not used afterwards.
                let chosen = crate::power::show(hwnd);
                if GetForegroundWindow() == hwnd {
                    crate::apps::release_focus(&[]);
                }
                if let Some(action) = chosen {
                    crate::power::run(hwnd, action);
                }
                LRESULT(0)
            }
            WM_APP_MENU => {
                run_menu(ptr);
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let (x, y) = client_point(lparam);
                cancel_tooltip(state);
                present(state);
                match crate::render::hit_test(state, x, y) {
                    Some(index) if !matches!(state.items[index].source, PinSource::ShowDesktop) => {
                        run_item_menu(ptr, index)
                    }
                    _ => run_menu(ptr),
                }
                LRESULT(0)
            }
            WM_ENDSESSION => {
                // `WM_DESTROY` does not arrive on sign-out.
                if wparam.0 != 0 {
                    crate::winbar::restore();
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                if (wparam.0 & 0xFFFF) == crate::shell::MENU_EXIT {
                    let _ = DestroyWindow(main_dock(state));
                }
                LRESULT(0)
            }
            // Whoever asks may have found any of the docks.
            WM_CLOSE => {
                let _ = DestroyWindow(main_dock(state));
                LRESULT(0)
            }
            WM_APP_APPBAR => {
                on_appbar_notify(state, wparam.0 as u32, lparam.0 != 0);
                LRESULT(0)
            }
            WM_WINDOWPOSCHANGED => {
                crate::appbar::notify_pos_changed(state);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_SETTINGCHANGE => {
                crate::util::dbg_log!("WM_SETTINGCHANGE wparam={:#x}", wparam.0);
                // A work area change is usually **our own** `ABM_SETPOS`
                // bouncing back: rescanning pins there would cost ~25ms of COM
                // per bounce and no pin can have changed.
                if wparam.0 as u32 != SPI_SETWORKAREA.0 {
                    // Secondary trigger for refreshing the pins.
                    crate::taskbar::reload(state);
                }
                relayout_window(state);
                present(state);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as u32;
                state.dpi = if dpi == 0 { window_dpi(hwnd) } else { dpi };
                // Icons stay cached at `icons::SOURCE_PX`; only the factor
                // tiny-skia rescales them by changes.
                relayout_window(state);
                present(state);
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                if is_main {
                    SetTimer(Some(hwnd), TIMER_SCREENS, SCREENS_DEBOUNCE_MS, None);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DESTROY if !is_main => {
                crate::drag::unregister(hwnd);
                crate::appbar::unregister(state);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DESTROY => {
                close_extras();
                // `ABM_REMOVE` while the window still exists. If the shell does
                // not get this, it leaves the work area shrunk until Explorer
                // restarts: a dead strip on the screen.
                crate::settings::close();
                crate::drag::unregister(hwnd);
                crate::topbar::close();
                crate::appbar::unregister(state);
                crate::winbar::restore();
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCDESTROY => {
                let _ = DeregisterShellHookWindow(hwnd);
                let _ = KillTimer(Some(hwnd), TIMER_PROCS);
                let _ = KillTimer(Some(hwnd), TIMER_WINDOWS);
                let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                let _ = KillTimer(Some(hwnd), TIMER_TOOLTIP);
                let _ = KillTimer(Some(hwnd), TIMER_AUTOHIDE);
                let _ = KillTimer(Some(hwnd), TIMER_DRAG);
                let _ = KillTimer(Some(hwnd), TIMER_CONFIG);
                let _ = KillTimer(Some(hwnd), TIMER_SCREENS);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if is_main {
                    crate::shell::remove_tray_icon(hwnd);
                    PostQuitMessage(0);
                } else {
                    // SAFETY: it came from `Box::into_raw` in `open_extra`, and
                    // with `GWLP_USERDATA` zeroed nobody else can reach it.
                    drop(Box::from_raw(ptr));
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Shows the dock menu and carries out the choice. Takes the pointer rather
/// than a `&mut` because the menu runs its own message loop, which re-enters
/// the `WndProc`; and `DestroyWindow` does the same.
///
/// # Safety
/// `ptr` must be the window's live `AppState`.
unsafe fn run_menu(ptr: *mut AppState) {
    unsafe {
        let hwnd = (*ptr).hwnd;
        let main = main_dock(&*ptr);
        let autohide = (*ptr).config.autohide;
        let set = |key: &str, field: fn(&mut Config) -> &mut bool, on: bool| {
            if let Some(mut next) = config(main) {
                *field(&mut next) = on;
                change_config(main, next);
                crate::config::save(key, on);
            }
        };
        match hold_open(ptr, || crate::shell::show_dock_menu(hwnd, autohide)) {
            Some(crate::shell::MENU_TOGGLE_AUTOHIDE) => {
                set("autohide", |c| &mut c.autohide, !autohide);
            }
            Some(crate::shell::MENU_EXIT) => {
                let _ = DestroyWindow(main);
            }
            Some(crate::shell::MENU_SETTINGS) => crate::settings::open(main),
            Some(crate::shell::MENU_TOGGLE_TOPBAR) => {
                let show = !crate::topbar::is_open();
                set("show_topbar", |c| &mut c.show_topbar, show);
            }
            Some(crate::shell::MENU_TOGGLE_AUTOSTART) => {
                let enable = !crate::autostart::is_enabled();
                if let Err(e) = crate::autostart::set_enabled(enable) {
                    crate::util::dbg_log!("inicio con Windows: {e}");
                }
            }
            Some(crate::shell::MENU_TOGGLE_TASKBAR) => {
                let hide = !crate::winbar::is_hidden();
                set("hide_taskbar", |c| &mut c.hide_taskbar, hide);
            }
            _ => {}
        }
        crate::settings::refresh();
        // The toggles open nothing that takes focus: it has to be given back.
        if GetForegroundWindow() == hwnd {
            crate::apps::release_focus(&[]);
        }
    }
}

/// Menu of an icon: its open windows and what can be done with the app.
///
/// # Safety
/// `ptr` must be the window's live `AppState`, and `index` a valid item.
unsafe fn run_item_menu(ptr: *mut AppState, index: usize) {
    use crate::menu::MenuEntry;

    const LAUNCH: usize = 1;
    const ELEVATED: usize = 2;
    const REVEAL: usize = 3;
    const CLOSE: usize = 4;
    const EMPTY_TRASH: usize = 5;
    const GAME: usize = 6;
    const FIRST_WINDOW: usize = 100;

    // Copies: the list may change while the menu is open.
    let (hwnd, main, source, name, windows, anchor) = {
        // SAFETY: guaranteed by the caller, and the borrow ends here.
        let state = unsafe { &*ptr };
        let item = &state.items[index];
        let m = Metrics::new(state);
        let anchor = POINT {
            x: state.win_x + item.base_x as i32,
            y: state.win_y + m.bar_top(state.win_h as f32) as i32,
        };
        (
            state.hwnd,
            main_dock(state),
            item.source.clone(),
            item.display_name.clone(),
            item.windows.clone(),
            anchor,
        )
    };

    // Only open apps say for sure which executable they are.
    let game = windows
        .first()
        .and_then(|&window| crate::apps::window_exe(window))
        .zip(config(hwnd).filter(|c| c.hide_in_games))
        .map(|(exe, config)| (crate::games::is_game(&exe, &config), exe));

    let mut entries = Vec::new();
    if source == PinSource::Trash {
        entries.push(MenuEntry::item(LAUNCH, "Abrir"));
        entries.push(MenuEntry::item(EMPTY_TRASH, "Vaciar Papelera de reciclaje"));
    } else {
        let foreground = unsafe { GetForegroundWindow() };
        for (i, &window) in windows.iter().enumerate() {
            entries.push(MenuEntry::check(
                FIRST_WINDOW + i,
                shorten(&crate::apps::window_title(window)),
                window == foreground,
            ));
        }
        if !windows.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        // As in the taskbar: the app's name opens it again.
        entries.push(MenuEntry::item(LAUNCH, shorten(&name)));
        if let Some(path) = source.fs_path() {
            entries.push(MenuEntry::item(ELEVATED, "Ejecutar como administrador"));
            // The Store apps folder cannot be opened.
            let path = path.to_string_lossy().to_lowercase();
            if !path.contains(r"\windowsapps\") {
                entries.push(MenuEntry::item(REVEAL, "Abrir ubicación del archivo"));
            }
        }
        if let Some((is_game, _)) = game {
            let label = "Es un juego: ocultar el dock y la barra";
            entries.push(MenuEntry::check(GAME, label, is_game));
        }
        if !windows.is_empty() {
            entries.push(MenuEntry::Separator);
            entries.push(MenuEntry::item(
                CLOSE,
                if windows.len() == 1 {
                    "Cerrar ventana"
                } else {
                    "Cerrar todas las ventanas"
                },
            ));
        }
    }

    let chosen = unsafe { hold_open(ptr, || crate::menu::popup(hwnd, &entries, Some(anchor))) };
    match chosen {
        Some(LAUNCH) => crate::taskbar::launch(&source),
        Some(ELEVATED) => crate::taskbar::launch_elevated(&source),
        Some(REVEAL) => {
            if let Some(path) = source.fs_path() {
                crate::shell::reveal_in_explorer(path);
            }
        }
        Some(CLOSE) => {
            crate::apps::release_focus(&windows);
            windows.iter().copied().for_each(crate::apps::close);
        }
        Some(GAME) => {
            if let (Some((is_game, exe)), Some(mut config)) = (game, config(main)) {
                crate::games::mark(&exe, !is_game, &mut config);
                for (key, list) in [("games", &config.games), ("not_games", &config.not_games)] {
                    let names: toml_edit::Value = list.iter().map(String::as_str).collect();
                    crate::config::save(key, names);
                }
                change_config(main, config);
            }
        }
        Some(EMPTY_TRASH) => crate::shell::empty_recycle_bin(hwnd),
        Some(id) => {
            if let Some(&window) = windows.get(id.wrapping_sub(FIRST_WINDOW)) {
                crate::apps::bring_to_front(window);
            }
        }
        None => {}
    }
}

fn shorten(text: &str) -> String {
    const MAX: usize = 60;
    if text.chars().count() <= MAX {
        return text.to_string();
    }
    let cut: String = text.chars().take(MAX - 1).collect();
    format!("{}…", cut.trim_end())
}

/// Notifications the shell sends to a registered AppBar. `entering` only makes
/// sense for `ABN_FULLSCREENAPP`: the shell sends `TRUE` when an app goes
/// fullscreen and `FALSE` when it leaves.
fn on_appbar_notify(state: &mut AppState, notify: u32, entering: bool) {
    match notify {
        // Another appbar changed size or position (typically the real taskbar,
        // entering or leaving auto-hide): negotiate again.
        ABN_POSCHANGED | ABN_WINDOWARRANGE => {
            relayout_window(state);
            present(state);
        }
        // An app went fullscreen. Staying topmost here would cover games and
        // video with a strip of dock.
        ABN_FULLSCREENAPP => {
            state.fullscreen_app = entering;
            set_z(state.hwnd, z_order(state));
            sync_backdrop(state);
        }
        _ => {}
    }
}

fn client_point(lparam: LPARAM) -> (f32, f32) {
    let (x, y) = unpack_point(lparam);
    (x as f32, y as f32)
}

fn on_mouse_move(state: &mut AppState, lparam: LPARAM) {
    let (x, y) = client_point(lparam);

    // With the mouse captured by a drag, requesting it would trigger an
    // immediate `WM_MOUSELEAVE`.
    if !state.tracking_mouse && !state.dragging {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: state.hwnd,
            dwHoverTime: 0,
        };
        if unsafe { TrackMouseEvent(&mut tme) }.is_ok() {
            state.tracking_mouse = true;
        }
    }

    cancel_hide(state);

    state.cursor_x = Some(x);
    crate::animation::update_targets(state);
    ensure_anim_timer(state, true);
    if move_item(state, x) {
        cancel_tooltip(state);
        present(state);
        return;
    }

    // The tooltip is re-armed only when the icon changes; moving within the
    // same one does not restart the countdown.
    let hovered = crate::render::hit_test(state, x, y);
    if hovered != state.tooltip.hovered {
        cancel_tooltip(state);
        state.tooltip.hovered = hovered;
        if hovered.is_some() {
            start_tooltip_timer(state);
        }
    }

    present(state);
}

/// The built-in items always go last.
fn is_movable(state: &AppState, index: usize) -> bool {
    let item = state.items.get(index);
    item.is_some_and(|i| !i.source.is_builtin())
}

/// Takes the pressed icon to where the mouse is. `false` if none is being moved.
fn move_item(state: &mut AppState, x: f32) -> bool {
    let Some((index, from)) = state.pressed else {
        return false;
    };
    if !state.moving {
        if (x - from).abs() < 8.0 * state.dpi as f32 / 96.0 {
            return false;
        }
        state.moving = true;
        unsafe { SetCapture(state.hwnd) };
    }
    let past = |i: usize, left: bool| {
        is_movable(state, i)
            && (if left {
                x < state.items[i].base_x
            } else {
                x > state.items[i].base_x
            })
    };
    let to = if index > 0 && past(index - 1, true) {
        index - 1
    } else if past(index + 1, false) {
        index + 1
    } else {
        return true;
    };
    state.items.swap(index, to);
    state.pressed = Some((to, from));
    crate::render::relayout(state);
    state.dirty = true;
    true
}

fn save_order(state: &AppState) {
    let order: Vec<String> = (0..state.items.len())
        .filter(|&i| is_movable(state, i))
        .map(|i| crate::taskbar::order_id(&state.items[i]))
        .collect();
    let order = crate::taskbar::merge_order(&state.config.dock_order, order);
    let value: toml_edit::Value = order.iter().map(String::as_str).collect();
    // The change in the file brings it to every dock.
    crate::config::save("dock_order", value);
}

fn on_mouse_leave(state: &mut AppState) {
    // If the button is released outside, that `WM_LBUTTONUP` never arrives.
    state.lbutton_down = false;
    state.pressed = None;
    state.cursor_x = None;
    crate::animation::update_targets(state);
    ensure_anim_timer(state, true);
    cancel_tooltip(state);
    start_hide_delay(state);
}

/// Something dragged is passing over `pt`, in screen coordinates.
pub fn drag_over(hwnd: HWND, pt: POINT) {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    // SAFETY: same thread and same pointer the `WndProc` uses; it is null
    // before the window is created and after it is destroyed.
    let Some(state) = (unsafe { ptr.as_mut() }) else {
        return;
    };
    let entering = !std::mem::replace(&mut state.dragging, true);
    let before = state.tooltip.hovered;
    let (x, y) = (pt.x - state.win_x, pt.y - state.win_y);
    on_mouse_move(state, LPARAM(pack(x, y)));
    let hovered = state.tooltip.hovered;
    if entering || hovered != before {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_DRAG);
            if hovered.is_some() {
                SetTimer(Some(hwnd), TIMER_DRAG, DRAG_DELAY_MS, None);
            }
        }
    }
}

/// The drag left the dock, was dropped or was cancelled.
pub fn drag_leave(hwnd: HWND) {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    // SAFETY: same as in `drag_over`.
    let Some(state) = (unsafe { ptr.as_mut() }) else {
        return;
    };
    state.dragging = false;
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_DRAG);
    }
    on_mouse_leave(state);
}

fn on_left_click(state: &mut AppState, lparam: LPARAM) {
    let (x, y) = client_point(lparam);
    cancel_tooltip(state);

    // Click on the reveal strip: it only brings the dock out, it launches
    // nothing. Almost fully out counts as visible: quick clicks must not be
    // lost.
    if state.config.autohide && state.autohide.offset > hidden_offset(state) / 2.0 {
        cancel_hide(state);
        present(state);
        return;
    }

    let Some(idx) = crate::render::hit_test(state, x, y) else {
        present(state);
        return;
    };

    let source = state.items[idx].source.clone();
    let windows = state.items[idx].windows.clone();

    if !source.is_builtin() && !windows.is_empty() && crate::apps::activate_or_toggle(&windows) {
        present(state);
        return;
    }
    crate::taskbar::launch(&source);
    present(state);
}

fn any_menu(state: &AppState) -> bool {
    let mut open = state.menu_open;
    each_extra(|extra| open |= extra.menu_open);
    open
}

fn on_timer(state: &mut AppState, id: usize) {
    match id {
        TIMER_ANIM => {
            let moving = crate::animation::step(state);
            present(state);
            ensure_anim_timer(state, moving);
        }
        TIMER_TOOLTIP => {
            unsafe {
                let _ = KillTimer(Some(state.hwnd), TIMER_TOOLTIP);
            }
            if state.tooltip.hovered.is_some() {
                state.tooltip.visible = true;
                state.dirty = true;
                present(state);
            }
        }
        TIMER_AUTOHIDE => {
            if state.menu_open {
                return;
            }
            // The dock may have appeared under a still cursor, with no mouse
            // message arriving: treat it as if it had moved.
            if let Some((x, y)) = cursor_over(state) {
                on_mouse_move(state, LPARAM(pack(x, y)));
                return;
            }
            unsafe {
                let _ = KillTimer(Some(state.hwnd), TIMER_AUTOHIDE);
            }
            if matches!(state.autohide.phase, AutohidePhase::HidingDelay) {
                state.autohide.phase = AutohidePhase::SlidingOut;
                state.autohide.target = hidden_offset(state);
                ensure_anim_timer(state, true);
            }
        }
        TIMER_DRAG => {
            unsafe {
                let _ = KillTimer(Some(state.hwnd), TIMER_DRAG);
            }
            let item = state.tooltip.hovered.and_then(|i| state.items.get(i));
            if let Some(item) = item.filter(|_| state.dragging) {
                if item.source == PinSource::ShowDesktop {
                    crate::shell::toggle_desktop();
                } else {
                    crate::apps::raise(&item.windows);
                }
            }
        }
        TIMER_CONFIG => {
            // It stays armed and tries again once the menu closes.
            if any_menu(state) {
                return;
            }
            unsafe {
                let _ = KillTimer(Some(state.hwnd), TIMER_CONFIG);
            }
            if let Some(config) = crate::config::read() {
                apply_config(state, config);
            }
        }
        TIMER_SCREENS => {
            // Closing the dock that shows the menu would pull it from under it.
            if any_menu(state) {
                return;
            }
            unsafe {
                let _ = KillTimer(Some(state.hwnd), TIMER_SCREENS);
            }
            sync_screens(state);
        }
        TIMER_PROCS | TIMER_WINDOWS => {
            if id == TIMER_WINDOWS {
                unsafe {
                    let _ = KillTimer(Some(state.hwnd), TIMER_WINDOWS);
                }
            }
            if crate::apps::refresh(state) {
                relayout_window(state);
            }
            sync_game(state);
            present(state);
        }
        _ => {}
    }
}

/// Repositions the window without changing its size. Used at startup to make
/// sure it ends up above the taskbar.
pub fn raise(state: &AppState) {
    unsafe {
        let _ = SetWindowPos(
            state.hwnd,
            Some(HWND_TOPMOST),
            state.win_x,
            state.win_y,
            state.win_w,
            state.win_h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}
