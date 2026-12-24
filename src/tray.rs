//! System tray icons.
//!
//! Windows 11 has no API to read them, but there is a point they all go
//! through: `Shell_NotifyIcon` looks for the `Shell_TrayWnd` window and sends
//! it a `WM_COPYDATA`. Here we create a window of that same class, above the
//! real one in Z order so that `FindWindow` finds it first; each message is
//! recorded and **forwarded** to Explorer, which keeps working as usual. It is
//! the technique used by YASB and Zebar, and it injects nothing.
//!
//! Icons that already existed don't announce themselves again: broadcasting
//! `TaskbarCreated` asks the apps to register once more.
//!
//! The spy window receives messages in the middle of our own `SHAppBarMessage`
//! calls, so it never touches `AppState`: its state is separate.

use std::cell::{Cell, RefCell};

use tiny_skia::Pixmap;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Shell::NIN_SELECT;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW,
    DestroyWindow, FindWindowW, GetCursorPos, GetWindowThreadProcessId, HICON, HWND_BOTTOM,
    HWND_BROADCAST, HWND_TOPMOST, IsWindow, KillTimer, MSGFLT_ALLOW, PostMessageW, RegisterClassW,
    RegisterWindowMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SetTimer, WM_APP, WM_COMMAND,
    WM_CONTEXTMENU, WM_COPYDATA, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WM_USER, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::util::{HandleGuard, pack, set_z, wide};

/// Title of our window, to tell it apart from the real taskbar.
pub const SPY_TITLE: &str = "starfall-dock-tray";
const WM_APP_EXPLORER_GONE: u32 = WM_APP + 10;

const TIMER_SETTLE: usize = 1;
const SETTLE_MS: u32 = 15;
/// `settle` steps: when to repeat the announcement and when to finish.
const SETTLE_ANNOUNCE: u32 = 40;
const SETTLE_END: u32 = 130;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;

const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_STATE: u32 = 0x08;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x01;

/// An app's icon, as the app registered it.
pub struct TrayIcon {
    hwnd: isize,
    uid: u32,
    guid: Option<[u8; 16]>,
    callback: u32,
    version: u32,
    hidden: bool,
    pub tip: String,
    pub icon: Option<Pixmap>,
    /// Where the topbar draws it, on screen. Some apps ask for it to anchor
    /// their popup.
    pub rect: RECT,
}

impl TrayIcon {
    pub fn shown(&self) -> bool {
        !self.hidden && self.icon.is_some()
    }
}

thread_local! {
    static ICONS: RefCell<Vec<TrayIcon>> = const { RefCell::new(Vec::new()) };
    static SPY: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static CHANGED: Cell<bool> = const { Cell::new(false) };
    static SETTLE_STEP: Cell<u32> = const { Cell::new(0) };
    static MISSED: Cell<bool> = const { Cell::new(false) };
}

/// Access to the icons. The borrow must not span any call that dispatches
/// messages.
pub fn with_icons<R>(f: impl FnOnce(&mut Vec<TrayIcon>) -> R) -> R {
    ICONS.with(|icons| f(&mut icons.borrow_mut()))
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

pub fn start() {
    stop();
    let Some(explorer) = crate::winbar::primary() else {
        return;
    };
    unsafe {
        let class = wide("Shell_TrayWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        // Fails if it was registered by an earlier start: that is expected.
        RegisterClassW(&wc);

        let title = wide(SPY_TITLE);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        SPY.set(hwnd);
        // Lets lower-integrity apps register too.
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        keep_on_top();
        watch_explorer(explorer, hwnd);
        announce();
        settle(false);
    }
}

/// Asks all apps to register their icon again.
fn announce() {
    let name = wide("TaskbarCreated");
    unsafe {
        let msg = RegisterWindowMessageW(PCWSTR(name.as_ptr()));
        let _ = PostMessageW(Some(HWND_BROADCAST), msg, WPARAM(0), LPARAM(0));
    }
}

/// Watches the Z order closely for a couple of seconds. Explorer responds to
/// the announcement by putting its taskbar in front, and whatever apps register
/// until we fix that does not go through us. `missed` means something was
/// already lost and we need to announce again.
fn settle(missed: bool) {
    MISSED.set(missed);
    SETTLE_STEP.set(0);
    unsafe { SetTimer(Some(SPY.get()), TIMER_SETTLE, SETTLE_MS, None) };
}

fn settle_step() {
    if keep_on_top() {
        MISSED.set(true);
    }
    let step = SETTLE_STEP.get() + 1;
    SETTLE_STEP.set(step);
    // A single extra announcement per cycle: if each could trigger another, it
    // would never end.
    if step == SETTLE_ANNOUNCE && MISSED.take() {
        announce();
    }
    if step >= SETTLE_END {
        unsafe {
            let _ = KillTimer(Some(SPY.get()), TIMER_SETTLE);
        }
        with_icons(|icons| {
            let tips: Vec<&str> = icons.iter().map(|i| i.tip.as_str()).collect();
            crate::util::dbg_log!("bandeja lista: {tips:?}");
        });
    }
}

pub fn stop() {
    let hwnd = SPY.replace(HWND::default());
    if !hwnd.is_invalid() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    with_icons(Vec::clear);
    mark_changed();
}

/// Periodic maintenance: stay the first `Shell_TrayWnd` and drop the icons of
/// apps that died without saying goodbye. `true` if a repaint is needed.
pub fn tick() -> bool {
    if keep_on_top() {
        settle(true);
    }
    with_icons(|icons| {
        let before = icons.len();
        icons.retain(|i| {
            let alive = unsafe { IsWindow(Some(HWND(i.hwnd as *mut _))) }.as_bool();
            if !alive {
                crate::util::dbg_log!("bandeja: ventana muerta de {:?}", i.tip);
            }
            alive
        });
        if icons.len() != before {
            mark_changed();
        }
    });
    take_changed()
}

fn mark_changed() {
    CHANGED.set(true);
    crate::topbar::tray_changed();
}

pub fn take_changed() -> bool {
    CHANGED.replace(false)
}

/// Runs `f` with the real taskbar in front of our window.
///
/// For our own `SHAppBarMessage` calls: those from other processes work fine
/// when forwarded, but when the caller is the same process that receives them,
/// Explorer says yes and does not apply the reservation.
pub fn bypass<R>(f: impl FnOnce() -> R) -> R {
    let place = |after: HWND| {
        let spy = SPY.get();
        if !spy.is_invalid() {
            set_z(spy, after);
        }
    };
    place(HWND_BOTTOM);
    let result = f();
    place(HWND_TOPMOST);
    result
}

/// `true` if another `Shell_TrayWnd` had moved in front.
fn keep_on_top() -> bool {
    let spy = SPY.get();
    if spy.is_invalid() {
        return false;
    }
    let class = wide("Shell_TrayWnd");
    unsafe {
        if FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()).is_ok_and(|first| first != spy) {
            crate::util::dbg_log!("bandeja: desplazada");
            set_z(spy, HWND_TOPMOST);
            return true;
        }
    }
    false
}

/// If Explorer dies the window must be removed at once: when it starts again it
/// must not find a `Shell_TrayWnd` and think there is already a shell. This is
/// a thread that sleeps until then.
fn watch_explorer(tray: HWND, spy: HWND) {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(tray, Some(&mut pid)) };
    let spy = spy.0 as isize;
    let _ = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                let process = HandleGuard(process);
                WaitForSingleObject(process.0, INFINITE);
                let _ = PostMessageW(
                    Some(HWND(spy as *mut _)),
                    WM_APP_EXPLORER_GONE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
}

// ---------------------------------------------------------------------------
// Spy window
// ---------------------------------------------------------------------------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            // SAFETY: the system guarantees the structure and its buffer for
            // the duration of the message.
            let (kind, data) = unsafe {
                let cds = &*(lparam.0 as *const COPYDATASTRUCT);
                let data = if cds.lpData.is_null() {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(cds.lpData.cast::<u8>(), cds.cbData as usize)
                };
                (cds.dwData, data)
            };
            if kind == 3
                && let Some(result) = icon_rect(data)
            {
                return result;
            }
            let result = forward(msg, wparam, lparam);
            if kind == 1 && on_notify(data, result.0 != 0) {
                return LRESULT(1);
            }
            result
        }
        WM_TIMER if wparam.0 == TIMER_SETTLE => {
            settle_step();
            LRESULT(0)
        }
        WM_APP_EXPLORER_GONE => {
            if SPY.get() == hwnd {
                stop();
            }
            LRESULT(0)
        }
        // Private taskbar protocol. From 0xC000 on they are broadcast messages,
        // which the real one already receives on its own.
        WM_COMMAND | WM_USER..0xC000 => forward(msg, wparam, lparam),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn forward(msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(real) = crate::winbar::primary() else {
        return LRESULT(0);
    };
    let mut result = 0usize;
    unsafe {
        SendMessageTimeoutW(
            real,
            msg,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG,
            2_000,
            Some(&mut result),
        );
    }
    LRESULT(result as isize)
}

fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// `NOTIFYICONDATAW` as it travels in the message: always with the 32-bit
/// layout, preceded by a signature and the operation.
#[derive(Debug, Default, PartialEq)]
struct Notify {
    op: u32,
    hwnd: isize,
    uid: u32,
    flags: u32,
    callback: u32,
    hicon: u32,
    tip: String,
    state: u32,
    state_mask: u32,
    version: u32,
    guid: Option<[u8; 16]>,
}

fn parse_notify(data: &[u8]) -> Option<Notify> {
    const SIGNATURE: u32 = 0x3475_3423;
    if read_u32(data, 0)? != SIGNATURE {
        return None;
    }
    let op = read_u32(data, 4)?;
    let nid = data.get(8..)?;
    let flags = read_u32(nid, 12)?;
    let tip: Vec<u16> = nid
        .get(24..280)
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some(Notify {
        op,
        // Window handles are 32 bits, sign-extended.
        hwnd: read_u32(nid, 4)? as i32 as isize,
        uid: read_u32(nid, 8)?,
        flags,
        callback: read_u32(nid, 16)?,
        hicon: read_u32(nid, 20)?,
        tip: crate::util::from_wide(&tip),
        state: read_u32(nid, 280).unwrap_or(0),
        state_mask: read_u32(nid, 284).unwrap_or(0),
        version: read_u32(nid, 800).unwrap_or(0),
        guid: (flags & NIF_GUID != 0)
            .then(|| nid.get(936..952)?.try_into().ok())
            .flatten(),
    })
}

/// Network, volume and battery icons registered by Explorer itself: the topbar
/// already shows them on its own. GUIDs `7820AE73`–`7820AE77`; the next one is
/// "Safely Remove Hardware", which has nowhere else to be seen.
fn is_system_icon(guid: &[u8; 16]) -> bool {
    (0x7820_AE73..=0x7820_AE77).contains(&u32::from_le_bytes([guid[0], guid[1], guid[2], guid[3]]))
}

/// Applies the change to our copy. `true` if the app must be told it succeeded,
/// whatever Explorer says: to Explorer, re-registering an icon it already had
/// is an error.
fn on_notify(data: &[u8], accepted: bool) -> bool {
    let Some(n) = parse_notify(data) else {
        return false;
    };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(HWND(n.hwnd as *mut _), Some(&mut pid)) };
    crate::util::dbg_log!(
        "bandeja: op={} pid={pid} uid={} flags={:#x} hicon={:#x} estado={:#x}/{:#x} aceptado={accepted} guid={:08x?} tip={:?}",
        n.op,
        n.uid,
        n.flags,
        n.hicon,
        n.state,
        n.state_mask,
        n.guid.map(|g| u32::from_le_bytes([g[0], g[1], g[2], g[3]])),
        n.tip
    );
    // The dock itself already has its menu in both bars.
    if pid == std::process::id() || n.guid.as_ref().is_some_and(is_system_icon) {
        return false;
    }
    // Before taking the borrow: it talks to GDI.
    let pixmap = (n.flags & NIF_ICON != 0 && n.hicon != 0)
        .then(|| crate::icons::hicon_to_pixmap(HICON(n.hicon as i32 as isize as *mut _)))
        .flatten();

    with_icons(|icons| {
        let index = icons.iter().position(|i| match (&n.guid, &i.guid) {
            (Some(a), Some(b)) => a == b,
            _ => i.hwnd == n.hwnd && i.uid == n.uid,
        });
        match n.op {
            NIM_DELETE => {
                if let Some(index) = index {
                    icons.remove(index);
                    mark_changed();
                }
                false
            }
            NIM_SETVERSION => {
                if let Some(index) = index {
                    icons[index].version = n.version;
                }
                false
            }
            NIM_ADD | NIM_MODIFY => {
                if index.is_none() && n.op == NIM_MODIFY && !accepted {
                    return false;
                }
                let index = index.unwrap_or_else(|| {
                    icons.push(TrayIcon {
                        hwnd: n.hwnd,
                        uid: n.uid,
                        guid: n.guid,
                        callback: 0,
                        version: 0,
                        hidden: false,
                        tip: String::new(),
                        icon: None,
                        rect: RECT::default(),
                    });
                    icons.len() - 1
                });
                let icon = &mut icons[index];
                icon.hwnd = n.hwnd;
                icon.uid = n.uid;
                if n.flags & NIF_MESSAGE != 0 {
                    icon.callback = n.callback;
                }
                if n.flags & NIF_TIP != 0 {
                    icon.tip = n.tip;
                }
                if n.flags & NIF_STATE != 0 && n.state_mask & NIS_HIDDEN != 0 {
                    icon.hidden = n.state & NIS_HIDDEN != 0;
                }
                if pixmap.is_some() {
                    icon.icon = pixmap;
                }
                mark_changed();
                true
            }
            _ => false,
        }
    })
}

/// `Shell_NotifyIconGetRect`: answered with the position in the topbar.
/// Otherwise popups would open where the hidden tray was.
fn icon_rect(data: &[u8]) -> Option<LRESULT> {
    let part = read_u32(data, 4)?;
    let hwnd = read_u32(data, 16)? as i32 as isize;
    let uid = read_u32(data, 20)?;
    let guid: [u8; 16] = data.get(24..40)?.try_into().ok()?;
    let rect = with_icons(|icons| {
        icons
            .iter()
            .find(|i| match &i.guid {
                Some(g) if guid != [0; 16] => *g == guid,
                _ => i.hwnd == hwnd && i.uid == uid,
            })
            .filter(|i| i.shown() && i.rect.right > i.rect.left)
            .map(|i| i.rect)
    })?;
    let (x, y) = match part {
        1 => (rect.left, rect.top),
        2 => (rect.right - rect.left, rect.bottom - rect.top),
        _ => return None,
    };
    Some(LRESULT(pack(x, y)))
}

// ---------------------------------------------------------------------------
// Clicks
// ---------------------------------------------------------------------------

/// Delivers a mouse event on its icon to the app, as Explorer would.
pub fn send_mouse(index: usize, msg: u32) {
    let Some((hwnd, uid, callback, version)) = with_icons(|icons| {
        icons
            .get(index)
            .map(|i| (HWND(i.hwnd as *mut _), i.uid, i.callback, i.version))
    }) else {
        return;
    };
    if callback == 0 {
        return;
    }
    unsafe {
        // Without this permission the app's menu does not take focus and does
        // not close when clicking outside.
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);

        let post = |event: u32| {
            let (w, l) = if version >= 4 {
                let mut pt = Default::default();
                let _ = GetCursorPos(&mut pt);
                (pack(pt.x, pt.y) as usize, pack(event as i32, uid as i32))
            } else {
                (uid as usize, event as isize)
            };
            let _ = PostMessageW(Some(hwnd), callback, WPARAM(w), LPARAM(l));
        };
        post(msg);
        if version >= 3 {
            match msg {
                WM_LBUTTONUP => post(NIN_SELECT),
                WM_RBUTTONUP => post(WM_CONTEXTMENU),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn parses_the_wire_layout() {
        let mut data = vec![0u8; 8 + 956];
        put(&mut data, 0, 0x3475_3423);
        put(&mut data, 4, NIM_ADD);
        put(&mut data, 8 + 4, 0x1234);
        put(&mut data, 8 + 8, 7);
        put(&mut data, 8 + 12, NIF_MESSAGE | NIF_TIP | NIF_GUID);
        put(&mut data, 8 + 16, 0x8001);
        data[8 + 24] = b'h';
        data[8 + 26] = b'i';
        put(&mut data, 8 + 936, 0x7820_AE74);

        let n = parse_notify(&data).unwrap();
        assert_eq!((n.hwnd, n.uid, n.callback), (0x1234, 7, 0x8001));
        assert_eq!(n.tip, "hi");
        assert!(is_system_icon(&n.guid.unwrap()));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse_notify(&[]), None);
        assert_eq!(parse_notify(&[0; 64]), None);
        assert_eq!(parse_notify(&0x3475_3423u32.to_le_bytes()), None);
    }
}
