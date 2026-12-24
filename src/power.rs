//! Power menu: lock, sleep, shut down… in the center of the screen.

use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Power::{
    GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES, SetSuspendState,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Shutdown::{
    EWX_HYBRID_SHUTDOWN, EWX_LOGOFF, EWX_POWEROFF, EWX_REBOOT, EXIT_WINDOWS_FLAGS, ExitWindowsEx,
    LockWorkStation, SHTDN_REASON_FLAG_PLANNED,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SC_MONITORPOWER, WM_SYSCOMMAND};
use windows::core::{Result, w};

use crate::menu::{MenuEntry, tiles};
use crate::util::HandleGuard;

const LOCK: usize = 1;
const SLEEP: usize = 2;
const HIBERNATE: usize = 3;
const SIGN_OUT: usize = 4;
const RESTART: usize = 5;
const SHUT_DOWN: usize = 6;

/// Between choosing sleep and turning the screen off: the mouse, still moving,
/// would turn it back on.
const SETTLE: Duration = Duration::from_millis(500);

/// Shows the menu and returns the choice, for `run`.
pub fn show(owner: HWND) -> Option<usize> {
    let caps = capabilities();
    let mut entries = vec![MenuEntry::tile(LOCK, '\u{E72E}', "Bloquear")];
    if can_sleep(&caps) {
        entries.push(MenuEntry::tile(SLEEP, '\u{E708}', "Suspender"));
    }
    if caps.SystemS4 != 0 && caps.HiberFilePresent != 0 {
        entries.push(MenuEntry::tile(HIBERNATE, '\u{E823}', "Hibernar"));
    }
    entries.push(MenuEntry::tile(SIGN_OUT, '\u{F3B1}', "Cerrar sesión"));
    entries.push(MenuEntry::tile(RESTART, '\u{E777}', "Reiniciar"));
    entries.push(MenuEntry::tile(SHUT_DOWN, '\u{E7E8}', "Apagar"));
    tiles(owner, &entries)
}

pub fn run(hwnd: HWND, action: usize) {
    let result = match action {
        LOCK => unsafe { LockWorkStation() },
        SLEEP => {
            sleep(hwnd);
            Ok(())
        }
        HIBERNATE => {
            suspend(true);
            Ok(())
        }
        SIGN_OUT => exit_windows(EWX_LOGOFF),
        RESTART => exit_windows(EWX_REBOOT),
        SHUT_DOWN if fast_startup() => exit_windows(EWX_POWEROFF | EWX_HYBRID_SHUTDOWN),
        SHUT_DOWN => exit_windows(EWX_POWEROFF),
        _ => Ok(()),
    };
    if let Err(e) = result {
        crate::util::dbg_log!("energía, acción {action}: {e}");
    }
}

fn capabilities() -> SYSTEM_POWER_CAPABILITIES {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    unsafe { GetPwrCapabilities(&mut caps) };
    caps
}

fn can_sleep(caps: &SYSTEM_POWER_CAPABILITIES) -> bool {
    [caps.SystemS1, caps.SystemS2, caps.SystemS3, caps.AoAc]
        .iter()
        .any(|&s| s != 0)
}

fn sleep(hwnd: HWND) {
    if capabilities().AoAc == 0 {
        suspend(false);
        return;
    }
    // `SetSuspendState` is not supported with Modern Standby: the machine goes
    // to sleep when the screen turns off.
    let hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        std::thread::sleep(SETTLE);
        const OFF: isize = 2;
        let _ = unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut _)),
                WM_SYSCOMMAND,
                WPARAM(SC_MONITORPOWER as usize),
                LPARAM(OFF),
            )
        };
    });
}

/// On another thread: it does not return until the machine wakes up, and
/// meanwhile Windows expects our windows to respond.
fn suspend(hibernate: bool) {
    std::thread::spawn(move || {
        let done =
            allow_shutdown().is_ok() && unsafe { SetSuspendState(hibernate as u8, 0, 0) } != 0;
        if !done {
            let e = windows::core::Error::from_thread();
            crate::util::dbg_log!("suspender (hibernar: {hibernate}): {e}");
        }
    });
}

/// Not forced: if some app has unsaved work, Windows warns and waits.
fn exit_windows(how: EXIT_WINDOWS_FLAGS) -> Result<()> {
    allow_shutdown()?;
    unsafe { ExitWindowsEx(how, SHTDN_REASON_FLAG_PLANNED) }
}

/// Every user has the shutdown privilege, but it is disabled by default.
fn allow_shutdown() -> Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )?;
        let token = HandleGuard(token);
        let mut wanted = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Attributes: SE_PRIVILEGE_ENABLED,
                ..Default::default()
            }],
        };
        LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut wanted.Privileges[0].Luid)?;
        AdjustTokenPrivileges(token.0, false, Some(&wanted), 0, None, None)
    }
}

/// "Fast startup" in the power options: shutting down from the Start menu
/// honors it, and so does this.
fn fast_startup() -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Power"),
            w!("HiberbootEnabled"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    read.is_ok() && value != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_privilege_is_available() {
        allow_shutdown().unwrap();
    }

    #[test]
    fn modern_standby_counts_as_sleep() {
        let mut caps = SYSTEM_POWER_CAPABILITIES::default();
        assert!(!can_sleep(&caps));
        caps.AoAc = 1;
        assert!(can_sleep(&caps));
    }
}
