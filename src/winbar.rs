//! Hides the Windows taskbar while the dock is running.
//!
//! Nothing has to be injected into `explorer.exe`. It takes two steps that are
//! not enough on their own, but are together:
//!
//! 1. `ABM_SETSTATE(ABS_AUTOHIDE)` frees the strip of the work area, even
//!    though the XAML bar is still drawn.
//! 2. `ShowWindow(SW_HIDE)` on `Shell_TrayWnd` (and `Shell_SecondaryTrayWnd` on
//!    the other monitors) stops drawing it.
//!
//! Explorer may show it again on its own; an out-of-context `SetWinEventHook`
//! reports it and we hide it again, without polling.
//!
//! Both changes outlive our process, so they must always be undone: on exit, on
//! sign-out and, if the dock dies suddenly, from a second process (`--guard`)
//! that just waits for the first one to end. The original state is saved to
//! disk so it is never lost.

use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_SHOW, FindWindowExW, FindWindowW, GetClassNameW, GetWindowTextW,
    GetWindowThreadProcessId, OBJID_WINDOW, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindowAsync,
    WINEVENT_OUTOFCONTEXT,
};
use windows::core::PCWSTR;

use crate::appbar::send;
use crate::util::{HandleGuard, from_wide, wide};

const PRIMARY: &str = "Shell_TrayWnd";
const SECONDARY: &str = "Shell_SecondaryTrayWnd";
/// Tray flyout with the hidden icons.
const OVERFLOW: &str = "TopLevelWindowForOverflowXamlIsland";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The hook callback receives no context, so what it needs lives in statics
/// instead of `AppState`.
static HIDDEN: AtomicBool = AtomicBool::new(false);
static HOOK: AtomicIsize = AtomicIsize::new(0);
/// Last real taskbar seen, to recognize an Explorer restart.
static LAST_TRAY: AtomicIsize = AtomicIsize::new(0);

pub fn is_hidden() -> bool {
    HIDDEN.load(Ordering::Relaxed)
}

/// Hides the taskbar. Can be called again when Explorer restarts: the original
/// state already saved is not overwritten.
pub fn hide() {
    let Some(primary) = primary() else {
        return;
    };
    // Without the original state on disk there would be no way back.
    if saved_state().is_none() && save_state(get_state()).is_err() {
        return;
    }
    HIDDEN.store(true, Ordering::Relaxed);
    set_state(ABS_AUTOHIDE);
    install_hook(primary);
    for hwnd in windows() {
        show(hwnd, false);
    }
    // If the tray flyout was open it would be left floating without a bar. It
    // is closed once and neither watched nor restored: it is a popup.
    if let Some(overflow) = find(OVERFLOW) {
        show(overflow, false);
    }
}

/// Undoes `hide`. Does nothing if there is no pending hide, so it also serves
/// to clean up after an earlier process.
pub fn restore() {
    HIDDEN.store(false, Ordering::Relaxed);
    remove_hook();
    let Some(original) = saved_state() else {
        return;
    };
    let windows = windows();
    if windows.is_empty() {
        // Explorer is down: keep the file for the next attempt.
        return;
    }
    set_state(original);
    for hwnd in windows {
        show(hwnd, true);
    }
    if let Some(path) = state_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// Starts the guard process that restores the taskbar if this one dies without
/// cleaning up (crash, "End task").
pub fn spawn_guard() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .args(["--guard", &std::process::id().to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

/// Handles `--guard <pid>` and `--restore`. `true` if the process was one of
/// those and has nothing left to do.
pub fn run_cli() -> bool {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--guard") => {
            if let Some(pid) = args.next().and_then(|p| p.parse().ok()) {
                // If it cannot be opened, the dock has already ended.
                if let Ok(process) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
                    let process = HandleGuard(process);
                    unsafe { WaitForSingleObject(process.0, INFINITE) };
                }
                restore();
            }
            true
        }
        Some("--restore") => {
            restore();
            true
        }
        _ => false,
    }
}

/// `TaskbarCreated` is not enough to know: `tray` broadcasts it on purpose.
pub fn explorer_changed() -> bool {
    let current = primary().map_or(0, |h| h.0 as isize);
    LAST_TRAY.swap(current, Ordering::Relaxed) != current
}

/// The real taskbar, skipping the `tray` window that uses the same class.
pub fn primary() -> Option<HWND> {
    let class = wide(PRIMARY);
    let mut after = None;
    loop {
        let hwnd =
            unsafe { FindWindowExW(None, after, PCWSTR(class.as_ptr()), PCWSTR::null()) }.ok()?;
        let mut title = [0u16; 32];
        unsafe { GetWindowTextW(hwnd, &mut title) };
        if from_wide(&title) != crate::tray::SPY_TITLE {
            return Some(hwnd);
        }
        after = Some(hwnd);
    }
}

fn find(class: &str) -> Option<HWND> {
    let class = wide(class);
    unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) }.ok()
}

fn windows() -> Vec<HWND> {
    let mut found: Vec<HWND> = primary().into_iter().collect();
    let class = wide(SECONDARY);
    let mut after = None;
    while let Ok(hwnd) =
        unsafe { FindWindowExW(None, after, PCWSTR(class.as_ptr()), PCWSTR::null()) }
    {
        found.push(hwnd);
        after = Some(hwnd);
    }
    found
}

/// Async version: the window belongs to another process and a hung Explorer
/// must not hang us.
fn show(hwnd: HWND, visible: bool) {
    let cmd = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
    unsafe {
        let _ = ShowWindowAsync(hwnd, cmd);
    }
}

fn get_state() -> u32 {
    let mut abd = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    send(ABM_GETSTATE, &mut abd) as u32
}

fn set_state(flags: u32) {
    let mut abd = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: primary().unwrap_or_default(),
        lParam: LPARAM(flags as isize),
        ..Default::default()
    };
    send(ABM_SETSTATE, &mut abd);
}

fn state_path() -> Option<PathBuf> {
    Some(crate::config::config_path()?.with_file_name("taskbar-state"))
}

fn saved_state() -> Option<u32> {
    let text = std::fs::read_to_string(state_path()?).ok()?;
    // An unreadable file still means there is something to restore: 0 is the
    // always-visible taskbar, the Windows default.
    Some(text.trim().parse().unwrap_or(0))
}

fn save_state(flags: u32) -> std::io::Result<()> {
    let path = state_path().ok_or(std::io::ErrorKind::NotFound)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, flags.to_string())
}

/// Limited to the Explorer process so we don't wake up for every window the
/// rest of the system opens.
fn install_hook(taskbar: HWND) {
    remove_hook();
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(taskbar, Some(&mut pid));
        if pid == 0 {
            return;
        }
        let hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            None,
            Some(on_show),
            pid,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        HOOK.store(hook.0 as isize, Ordering::Relaxed);
    }
}

fn remove_hook() {
    let hook = HOOK.swap(0, Ordering::Relaxed);
    if hook != 0 {
        unsafe {
            let _ = UnhookWinEvent(HWINEVENTHOOK(hook as *mut _));
        }
    }
}

unsafe extern "system" fn on_show(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW.0 || !is_hidden() {
        return;
    }
    let mut buf = [0u16; 64];
    unsafe { GetClassNameW(hwnd, &mut buf) };
    let class = from_wide(&buf);
    if class == PRIMARY || class == SECONDARY {
        crate::util::dbg_log!("Explorer volvió a mostrar {class}: re-ocultando");
        show(hwnd, false);
    }
}
