//! Shell integration: tray icon, app menu, Recycle Bin and "Show desktop".

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    IShellDispatch4, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    SHEmptyRecycleBinW, Shell, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW, SW_SHOWNORMAL};
use windows::core::PCWSTR;

use crate::menu::{MenuEntry, popup};
use crate::util::wide;

pub const TRAY_UID: u32 = 1;
pub const MENU_EXIT: usize = 1001;
pub const MENU_TOGGLE_TASKBAR: usize = 1002;
pub const MENU_TOGGLE_TOPBAR: usize = 1003;
pub const MENU_TOGGLE_AUTOHIDE: usize = 1004;
pub const MENU_TOGGLE_AUTOSTART: usize = 1005;
pub const MENU_SETTINGS: usize = 1006;

pub fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: crate::window::WM_APP_TRAYICON,
            ..Default::default()
        };
        // `build.rs` embeds the logo as resource 1.
        let logo = GetModuleHandleW(None)
            .and_then(|exe| LoadIconW(Some(exe.into()), PCWSTR(std::ptr::without_provenance(1))));
        if let Ok(icon) = logo.or_else(|_| LoadIconW(None, IDI_APPLICATION)) {
            data.hIcon = icon;
        }
        let tip = wide("starfall-dock");
        let n = tip.len().min(data.szTip.len());
        data.szTip[..n].copy_from_slice(&tip[..n]);

        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

/// Counterpart of `add_tray_icon`: without it a ghost icon stays in the tray
/// until the user hovers over it.
pub fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

/// Dock menu, shared by the tray, the topbar and right-clicking outside the
/// icons: with the taskbar hidden the tray is not visible, and without the
/// others there would be no way to quit. Returns the chosen id.
pub fn show_dock_menu(hwnd: HWND, autohide: bool) -> Option<usize> {
    popup(
        hwnd,
        &[
            MenuEntry::check(
                MENU_TOGGLE_AUTOHIDE,
                "Ocultar el dock automáticamente",
                autohide,
            ),
            MenuEntry::check(
                MENU_TOGGLE_TOPBAR,
                "Mostrar la barra superior",
                crate::topbar::is_open(),
            ),
            MenuEntry::check(
                MENU_TOGGLE_TASKBAR,
                "Ocultar la barra de tareas de Windows",
                crate::winbar::is_hidden(),
            ),
            MenuEntry::check(
                MENU_TOGGLE_AUTOSTART,
                "Iniciar con Windows",
                crate::autostart::is_enabled(),
            ),
            MenuEntry::Separator,
            MenuEntry::item(MENU_SETTINGS, "Ajustes…"),
            MenuEntry::item(MENU_EXIT, "Salir"),
        ],
        None,
    )
}

/// Windows asks for confirmation on its own.
pub fn empty_recycle_bin(hwnd: HWND) {
    unsafe {
        let _ = SHEmptyRecycleBinW(Some(hwnd), PCWSTR::null(), 0);
    }
}

/// Opens the folder containing the file, with the file selected.
pub fn reveal_in_explorer(path: &std::path::Path) {
    use std::os::windows::process::CommandExt as _;
    // `raw_arg`: Explorer does not understand standard argument escaping.
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
}

pub fn open_recycle_bin() {
    unsafe {
        let target = wide("shell:RecycleBinFolder");
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            PCWSTR::null(),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn toggle_desktop() {
    unsafe {
        if let Ok(shell) = CoCreateInstance::<_, IShellDispatch4>(&Shell, None, CLSCTX_SERVER) {
            let _ = shell.ToggleDesktop();
        }
    }
}
