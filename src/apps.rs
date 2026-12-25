use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindow,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsWindowVisible, PostMessageW, SC_CLOSE, SW_MINIMIZE,
    SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow,
    SetWindowPos, ShowWindowAsync, WM_SYSCOMMAND, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows::core::{BOOL, PWSTR};

use crate::taskbar::PinSource;
use crate::util::{HandleGuard, from_wide};
use crate::{AppState, DockItem};

const EXPLORER_AUMID: &str = "Microsoft.Windows.Explorer";

/// Which application a window belongs to.
#[derive(Debug, Clone, Default)]
pub struct Identity {
    pub aumid: Option<String>,
    pub exe: Option<PathBuf>,
}

impl Identity {
    fn of_window(hwnd: HWND) -> Identity {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let (process_aumid, exe) = process_identity(pid);
        let aumid = window_aumid(hwnd).or(process_aumid);

        match exe.as_deref().map(file_name_lower).as_deref() {
            // Just the UWP frame: its path is the same for all of them.
            Some("applicationframehost.exe") => Identity { aumid, exe: None },
            // Folder windows declare no AUMID, but their pin does.
            Some("explorer.exe") => Identity {
                aumid: aumid.or_else(|| Some(EXPLORER_AUMID.to_string())),
                exe,
            },
            _ => Identity { aumid, exe },
        }
    }

    fn same_aumid(&self, item: &DockItem) -> bool {
        matches!((&self.aumid, &item.aumid), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
    }

    fn same_exe(&self, item: &DockItem) -> bool {
        let (Some(exe), Some(target)) = (self.exe.as_deref(), item.source.fs_path()) else {
            return false;
        };
        same_program(&lower(exe), &lower(target))
    }
}

/// Is `exe` the program opened by a pin whose target is `target`? Both paths in
/// lowercase.
///
/// Equality is not enough: for self-updating apps (Discord, Slack…) the
/// shortcut points to a fixed launcher, `<app>\Update.exe` or
/// `<app>\<app>.exe`, and the real binary lives in a per-version subfolder.
fn same_program(exe: &str, target: &str) -> bool {
    if exe == target {
        return true;
    }
    let (Some((dir, launcher)), Some((exe_dir, exe_name))) =
        (target.rsplit_once('\\'), exe.rsplit_once('\\'))
    else {
        return false;
    };
    let nested = exe_dir
        .strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('\\'));
    nested && (launcher == "update.exe" || launcher == exe_name)
}

fn lower(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Package AUMID (Store apps with their own window) and executable path. Both
/// `None` if the process is protected.
fn process_identity(pid: u32) -> (Option<String>, Option<PathBuf>) {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (None, None);
        };
        let handle = HandleGuard(handle);

        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let aumid = (GetApplicationUserModelId(handle.0, &mut len, Some(PWSTR(buf.as_mut_ptr())))
            == ERROR_SUCCESS)
            .then(|| from_wide(&buf))
            .filter(|s| !s.is_empty());

        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let exe = QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()
        .map(|_| from_wide(&buf))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

        (aumid, exe)
    }
}

/// AUMID declared by the window itself, if any.
fn window_aumid(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let mut value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let text = PropVariantToStringAlloc(&value).ok().and_then(|p| {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.as_ptr().cast()));
            s
        });
        let _ = PropVariantClear(&mut value);
        text.filter(|s| !s.is_empty())
    }
}

/// The windows the taskbar would show, in Z order (topmost first).
fn app_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            if is_app_window(hwnd) {
                (*(lparam.0 as *mut Vec<HWND>)).push(hwnd);
            }
            BOOL::from(true)
        }
    }

    let mut found: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&raw mut found as isize));
    }
    found
}

fn is_app_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        // `WS_EX_APPWINDOW` is an explicit request to appear in the taskbar: it
        // wins over the hints that the window is auxiliary.
        if ex & WS_EX_APPWINDOW.0 == 0 {
            let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if owned || ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0 {
                return false;
            }
        }
        // Suspended UWP apps and windows on other virtual desktops: they exist
        // and claim to be visible, but DWM does not draw them.
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return false;
        }
        // Shell surfaces (Start, Search). Real UWP apps are seen through their
        // `ApplicationFrameWindow`.
        let mut buf = [0u16; 64];
        GetClassNameW(hwnd, &mut buf);
        from_wide(&buf) != "Windows.UI.Core.CoreWindow"
    }
}

pub fn window_exe(hwnd: HWND) -> Option<PathBuf> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    process_identity(pid).1
}

/// Title of the active window; `None` if it is not an app. `Err` while it is one
/// of ours, which should not count.
pub fn active_title() -> Result<Option<String>, ()> {
    let hwnd = unsafe { GetForegroundWindow() };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == std::process::id() {
        return Err(());
    }
    Ok(is_app_window(hwnd).then(|| window_title(hwnd)))
}

pub fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    unsafe { GetWindowTextW(hwnd, &mut buf) };
    from_wide(&buf)
}

/// Reassigns open windows to items, adding unpinned apps and removing those
/// already closed. Sets `dirty` only if something visible changed.
///
/// Returns `true` if the **list** of items changed, in which case the caller
/// must redo the window layout.
pub fn refresh(state: &mut AppState) -> bool {
    let was_open: Vec<bool> = state.items.iter().map(|i| !i.windows.is_empty()).collect();
    for item in &mut state.items {
        item.windows.clear();
    }

    let mut added = Vec::new();
    for hwnd in app_windows() {
        let id = Identity::of_window(hwnd);
        if let Some(item) = find_item(&mut state.items, &id) {
            item.windows.push(hwnd);
        } else if let Some(item) = find_item(&mut added, &id) {
            item.windows.push(hwnd);
        } else {
            crate::util::dbg_log!("app sin pin: {id:?}");
            let source = PinSource::App {
                aumid: id.aumid,
                exe: id.exe,
                hwnd: hwnd.0 as isize,
            };
            let mut item = crate::taskbar::new_item(source);
            if item.display_name.is_empty() {
                item.display_name = window_title(hwnd);
            }
            item.windows.push(hwnd);
            added.push(item);
        }
    }

    if state
        .items
        .iter()
        .zip(&was_open)
        .any(|(item, was)| item.windows.is_empty() == *was)
    {
        state.dirty = true;
    }

    let before = state.items.len();
    state
        .items
        .retain(|i| !i.source.is_app() || !i.windows.is_empty());
    let changed = !added.is_empty() || state.items.len() != before;
    if changed {
        insert_apps(&mut state.items, added, &state.config.dock_order);
        // The indices shifted.
        state.pressed = None;
        crate::icons::preload(state);
        // The indices shifted: the tooltip would point at another item.
        state.tooltip.hovered = None;
        state.tooltip.visible = false;
        state.dirty = true;
    }
    changed
}

/// Unpinned apps go after the pins and before the built-in items, unless the
/// user gave them another place.
pub fn insert_apps(items: &mut Vec<DockItem>, apps: Vec<DockItem>, order: &[String]) {
    let at = items
        .iter()
        .position(|i| i.source.is_builtin())
        .unwrap_or(items.len());
    items.splice(at..at, apps);
    crate::taskbar::sort(items, order);
}

/// The AUMID is looked up in *all* items first: two installed web apps share
/// the browser executable and only the AUMID tells them apart.
fn find_item<'a>(items: &'a mut [DockItem], id: &Identity) -> Option<&'a mut DockItem> {
    let index = items.iter().position(|i| id.same_aumid(i)).or_else(|| {
        items.iter().position(|i| {
            // Among unpinned apps, two different AUMIDs are two different apps
            // even if the executable matches.
            let distinct = i.source.is_app() && i.aumid.is_some() && id.aumid.is_some();
            !distinct && id.same_exe(i)
        })
    })?;
    items.get_mut(index)
}

/// With one window: restore it, bring it to the front or, if already there,
/// minimize it. With several, each click while in front moves on to the next.
/// Returns `false` if none is left, in which case the caller should launch the
/// app.
pub fn activate_or_toggle(windows: &[HWND]) -> bool {
    // Enumerating again gives the current Z order and drops closed windows.
    let windows: Vec<HWND> = app_windows()
        .into_iter()
        .filter(|h| windows.contains(h))
        .collect();
    let (Some(&top), Some(&bottom)) = (windows.first(), windows.last()) else {
        return false;
    };

    unsafe {
        if GetForegroundWindow() != top {
            bring_to_front(top);
        } else if windows.len() > 1 {
            bring_to_front(bottom);
        } else {
            let _ = ShowWindowAsync(top, SW_MINIMIZE);
        }
    }
    true
}

/// Raises the most recent window above the others without focusing it: during a
/// drag the focus belongs to the source app and Windows won't let us take it.
pub fn raise(windows: &[HWND]) {
    let Some(top) = app_windows().into_iter().find(|h| windows.contains(h)) else {
        return;
    };
    unsafe {
        if IsIconic(top).as_bool() {
            let _ = ShowWindowAsync(top, SW_RESTORE);
        }
        if GetWindowLongPtrW(top, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 {
            return;
        }
        // Going topmost and back is what leaves it first among normal windows.
        for after in [HWND_TOPMOST, HWND_NOTOPMOST] {
            let _ = SetWindowPos(
                top,
                Some(after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

/// Same as the close button: the app may ask or refuse.
pub fn close(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(
            Some(hwnd),
            WM_SYSCOMMAND,
            WPARAM(SC_CLOSE as usize),
            LPARAM(0),
        );
    }
}

/// Gives focus to the topmost visible window, not counting `closing`. The dock
/// takes focus to show a menu, and if it kept it the keyboard would type
/// nowhere.
pub fn release_focus(closing: &[HWND]) {
    let next = app_windows()
        .into_iter()
        .find(|h| !closing.contains(h) && !unsafe { IsIconic(*h) }.as_bool());
    if let Some(hwnd) = next {
        bring_to_front(hwnd);
    }
}

pub fn bring_to_front(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            // Without waiting: a hung app would hang the dock.
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        // Windows may deny this because of the foreground lock, but we come
        // from a user click, which is precisely the case it allows.
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::same_program;

    #[test]
    fn matches_the_same_path() {
        assert!(same_program(r"c:\a\app.exe", r"c:\a\app.exe"));
        assert!(!same_program(r"c:\a\app.exe", r"c:\b\app.exe"));
    }

    #[test]
    fn matches_versioned_binary_behind_a_launcher() {
        let real = r"c:\l\discord\app-1.0.9275\discord.exe";
        assert!(same_program(real, r"c:\l\discord\discord.exe"));
        assert!(same_program(real, r"c:\l\discord\update.exe"));
    }

    #[test]
    fn rejects_unrelated_programs() {
        // Folder with the same prefix, but another app.
        assert!(!same_program(
            r"c:\l\discordptb\app-1\discord.exe",
            r"c:\l\discord\discord.exe"
        ));
        // Another program inside the pin's folder.
        assert!(!same_program(
            r"c:\windows\system32\calc.exe",
            r"c:\windows\explorer.exe"
        ));
    }
}
