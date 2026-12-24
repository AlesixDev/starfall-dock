//! Start with Windows: a value in the user's `Run` key, no administrator rights
//! needed. The registry is the only source of truth; it is not copied to the
//! config so the two can never disagree.

use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::core::{PCWSTR, Result};

use crate::util::{from_wide, wide};

const ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion";
const RUN: &str = "Run";
/// Where Task Manager records what was disabled from it: the `Run` value is
/// still there, but Windows ignores it.
const APPROVED: &str = r"Explorer\StartupApproved\Run";
const NAME: &str = "starfall-dock";

/// Will Windows start *this* executable?
pub fn is_enabled() -> bool {
    std::env::current_exe().is_ok_and(|exe| enabled_in(ROOT, &exe))
}

pub fn set_enabled(enabled: bool) -> Result<()> {
    if enabled {
        enable_in(ROOT, &std::env::current_exe()?)
    } else {
        delete(ROOT, RUN)
    }
}

/// Quoted: the path may contain spaces.
fn command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

fn enabled_in(root: &str, exe: &Path) -> bool {
    let (key, name) = (wide(&format!(r"{root}\{RUN}")), wide(NAME));
    let mut buf = [0u16; 1024];
    let mut size = size_of_val(&buf) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    read == ERROR_SUCCESS
        && from_wide(&buf).to_lowercase() == command(exe).to_lowercase()
        && !vetoed(root)
}

/// Odd first byte: disabled from Task Manager.
fn vetoed(root: &str) -> bool {
    let (key, name) = (wide(&format!(r"{root}\{APPROVED}")), wide(NAME));
    let mut buf = [0u8; 64];
    let mut size = buf.len() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    read == ERROR_SUCCESS && size > 0 && buf[0] & 1 == 1
}

fn enable_in(root: &str, exe: &Path) -> Result<()> {
    let (key, name) = (wide(&format!(r"{root}\{RUN}")), wide(NAME));
    let value = wide(&command(exe));
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            size_of_val(value.as_slice()) as u32,
        )
    }
    .ok()?;
    delete(root, APPROVED)
}

/// Already being gone is not an error.
fn delete(root: &str, key: &str) -> Result<()> {
    let (key, name) = (wide(&format!(r"{root}\{key}")), wide(NAME));
    let result = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    result.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{REG_BINARY, RegDeleteTreeW};

    /// Uses its own key, to leave the user's real startup entry alone.
    #[test]
    fn toggles_and_respects_the_task_manager() {
        let root = format!(r"Software\starfall-dock-test-{}", std::process::id());
        let exe = Path::new(r"C:\Una carpeta\starfall-dock.exe");
        assert!(!enabled_in(&root, exe));

        enable_in(&root, exe).unwrap();
        assert!(enabled_in(&root, exe));
        assert!(!enabled_in(&root, Path::new(r"C:\otra\starfall-dock.exe")));

        let (key, name) = (wide(&format!(r"{root}\{APPROVED}")), wide(NAME));
        let veto = [3u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
                REG_BINARY.0,
                Some(veto.as_ptr().cast()),
                veto.len() as u32,
            )
        }
        .ok()
        .unwrap();
        assert!(!enabled_in(&root, exe));
        enable_in(&root, exe).unwrap();
        assert!(enabled_in(&root, exe));

        delete(&root, RUN).unwrap();
        delete(&root, RUN).unwrap();
        assert!(!enabled_in(&root, exe));

        let root = wide(&root);
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(root.as_ptr())) };
    }
}
