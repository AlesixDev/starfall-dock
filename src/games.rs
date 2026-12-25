//! Tells games apart from the other apps, to get out of their way.

use std::path::Path;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::config::Config;
use crate::util::{RegKeyGuard, from_wide, wide};

/// Where the Game Bar writes down every game it sees running.
const STORE: &str = r"System\GameConfigStore\Children";

/// Folders where the stores install the games, for the ones Windows does not
/// know yet.
const FOLDERS: [&str; 8] = [
    r"\steamapps\common\",
    r"\epic games\",
    r"\riot games\",
    r"\xboxgames\",
    r"\gog games\",
    r"\gog galaxy\games\",
    r"\ubisoft game launcher\games\",
    r"\ea games\",
];

/// The stores themselves, which live among their games.
const LAUNCHERS: [&str; 2] = [r"\epic games\launcher\", r"\riot games\riot client\"];

pub fn is_game(exe: &Path, config: &Config) -> bool {
    let name = file_name(exe);
    let listed = |list: &[String]| list.iter().any(|n| n.eq_ignore_ascii_case(&name));
    // What the user says goes first.
    !listed(&config.not_games) && (listed(&config.games) || detected(exe))
}

/// Notes down in the config whether an app is a game. Nothing is written if it
/// is what would have been detected anyway.
pub fn mark(exe: &Path, game: bool, config: &mut Config) {
    let name = file_name(exe);
    for list in [&mut config.games, &mut config.not_games] {
        list.retain(|n| !n.eq_ignore_ascii_case(&name));
    }
    if detected(exe) != game {
        if game {
            config.games.push(name);
        } else {
            config.not_games.push(name);
        }
    }
}

fn file_name(exe: &Path) -> String {
    let name = exe.file_name().unwrap_or_default();
    name.to_string_lossy().to_lowercase()
}

fn detected(exe: &Path) -> bool {
    let path = exe.to_string_lossy().to_lowercase();
    in_game_folder(&path) || registered(STORE, &path)
}

/// `path` in lowercase.
fn in_game_folder(path: &str) -> bool {
    let inside = |folders: &[&str]| folders.iter().any(|f| path.contains(f));
    inside(&FOLDERS) && !inside(&LAUNCHERS)
}

/// `path` in lowercase.
fn registered(store: &str, path: &str) -> bool {
    let store = wide(store);
    let mut key = HKEY::default();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(store.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if opened != ERROR_SUCCESS {
        return false;
    }
    let key = RegKeyGuard(key);
    let mut name = [0u16; 256];
    let mut exe = [0u16; 1024];
    for index in 0.. {
        let mut len = name.len() as u32;
        let found = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if found != ERROR_SUCCESS {
            break;
        }
        let mut size = size_of_val(&exe) as u32;
        let read = unsafe {
            RegGetValueW(
                key.0,
                PCWSTR(name.as_ptr()),
                w!("MatchedExeFullPath"),
                RRF_RT_REG_SZ,
                None,
                Some(exe.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if read == ERROR_SUCCESS && from_wide(&exe).to_lowercase() == path {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{REG_SZ, RegDeleteTreeW, RegSetKeyValueW};

    #[test]
    fn store_folders_hold_games() {
        assert!(in_game_folder(
            r"f:\steamlibrary\steamapps\common\rust\rust.exe"
        ));
        assert!(in_game_folder(r"c:\program files\epic games\a\b.exe"));
        assert!(!in_game_folder(r"c:\program files (x86)\steam\steam.exe"));
        assert!(!in_game_folder(
            r"f:\riot games\riot client\riotclientux.exe"
        ));
    }

    #[test]
    fn the_user_has_the_last_word() {
        let game = Path::new(r"C:\steamapps\common\Tool\Tool.exe");
        let app = Path::new(r"C:\apps\Emulator.exe");
        let mut config = Config::default();
        assert!(is_game(game, &config) && !is_game(app, &config));
        mark(game, false, &mut config);
        mark(app, true, &mut config);
        assert!(!is_game(game, &config) && is_game(app, &config));
        mark(game, true, &mut config);
        mark(app, false, &mut config);
        assert_eq!(config, Config::default());
    }

    /// Uses its own key, to leave the real list alone.
    #[test]
    fn reads_the_games_windows_knows() {
        let root = format!(r"Software\starfall-dock-games-{}", std::process::id());
        assert!(!registered(&root, r"d:\juegos\uno.exe"));
        for (id, exe) in [("a", r"D:\Juegos\Uno.exe"), ("b", r"D:\Juegos\Dos.exe")] {
            let (key, exe) = (wide(&format!(r"{root}\{id}")), wide(exe));
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(key.as_ptr()),
                    w!("MatchedExeFullPath"),
                    REG_SZ.0,
                    Some(exe.as_ptr().cast()),
                    size_of_val(&exe[..]) as u32,
                )
            }
            .ok()
            .unwrap();
        }
        assert!(registered(&root, r"d:\juegos\uno.exe"));
        assert!(registered(&root, r"d:\juegos\dos.exe"));
        assert!(!registered(&root, r"d:\juegos\tres.exe"));
        let root = wide(&root);
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(root.as_ptr())) };
    }
}
