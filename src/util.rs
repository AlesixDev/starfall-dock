//! Minimal shared utilities: UTF-16 strings, coordinates packed in messages and
//! RAII guards for system handles, so that no error path leaks.

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM};
use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
use windows::Win32::System::Registry::{HKEY, RegCloseKey};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, HICON, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
};

/// Logs to `%TEMP%\starfall-dock.log`, only if `STARFALL_DEBUG` is set in the
/// environment. The app has no console (`windows_subsystem = "windows"`), so
/// without this there is no way to see why the loop wakes up.
pub fn debug_log(args: std::fmt::Arguments<'_>) {
    use std::io::Write as _;
    use std::sync::OnceLock;

    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var_os("STARFALL_DEBUG").is_some()) {
        return;
    }
    let Some(tmp) = std::env::var_os("TEMP") else {
        return;
    };
    let path = std::path::PathBuf::from(tmp).join("starfall-dock.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() % 1_000_000)
            .unwrap_or(0);
        let _ = writeln!(f, "[{ms:>10}] {args}");
    }
}

macro_rules! dbg_log {
    ($($arg:tt)*) => { $crate::util::debug_log(format_args!($($arg)*)) };
}
pub(crate) use dbg_log;

/// NUL-terminated UTF-16, ready to pass as `PCWSTR`.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Reads a UTF-16 buffer up to the first NUL.
pub fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Signed `(x, y)` coordinates of a mouse message.
pub fn unpack_point(lparam: LPARAM) -> (i32, i32) {
    (
        (lparam.0 & 0xFFFF) as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

/// Two 16-bit values in one message parameter.
pub fn pack(low: i32, high: i32) -> isize {
    (((high as u32 & 0xFFFF) << 16) | (low as u32 & 0xFFFF)) as i32 as isize
}

/// Changes only the Z order, without moving, resizing or activating.
pub fn set_z(hwnd: HWND, after: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(after),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
}

pub struct RegKeyGuard(pub HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

pub struct HandleGuard(pub HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// `None` if there is already another dock in this session. The guard must be
/// kept: the name is released when it is closed.
pub fn single_instance() -> Option<HandleGuard> {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::w;

    unsafe {
        let mutex = HandleGuard(CreateMutexW(None, false, w!("Local\\starfall-dock")).ok()?);
        (GetLastError() != ERROR_ALREADY_EXISTS).then_some(mutex)
    }
}

pub struct IconGuard(pub HICON);

impl Drop for IconGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

pub struct GdiObjGuard(pub HGDIOBJ);

impl Drop for GdiObjGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{pack, unpack_point};
    use windows::Win32::Foundation::LPARAM;

    #[test]
    fn packs_negative_coordinates() {
        assert_eq!(pack(-1, 0), 0xFFFF);
        assert_eq!(pack(3, 2), 0x0002_0003);
    }

    #[test]
    fn points_survive_the_round_trip() {
        for (x, y) in [(0, 0), (1919, 1079), (-5, 30), (40, -7), (-1, -1)] {
            assert_eq!(unpack_point(LPARAM(pack(x, y))), (x, y));
        }
    }
}
