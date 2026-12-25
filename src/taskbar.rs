use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, PROPERTYKEY};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_FileDescription, PKEY_ItemNameDisplay,
};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_READ, REG_BINARY, REG_NOTIFY_CHANGE_LAST_SET,
    REG_VALUE_TYPE, RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IShellItem, IShellItem2, IShellLinkW, SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST,
    SHCreateItemFromIDList, SHCreateItemFromParsingName, SHELLEXECUTEINFOW, SIGDN,
    SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY, ShellExecuteExW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Interface, PCWSTR, w};

use crate::AppState;
use crate::util::{self, from_wide, wide};

const TASKBAND_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband";
const FAVORITES_VALUE: &str = "Favorites";
const QUICK_LAUNCH_SUFFIX: &str = r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar";

/// Defensive cap: the blob format is undocumented, so a parse that goes off the
/// rails must not grow the dock without limit.
const MAX_PINS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinSource {
    /// Pin resolved from a Quick Launch `.lnk` (fallback).
    Lnk {
        path: PathBuf,
        target: PathBuf,
    },
    /// Pin resolved from the registry. `fs_path` only exists for classic Win32
    /// apps; non-filesystem shell items (UWP/Store) don't have one.
    Pidl {
        bytes: Vec<u8>,
        fs_path: Option<PathBuf>,
    },
    /// Open app that is not pinned. Exists only while it has windows.
    App {
        aumid: Option<String>,
        exe: Option<PathBuf>,
        /// First window seen: provides the icon if there is no other source.
        hwnd: isize,
    },
    Trash,
    ShowDesktop,
}

impl PinSource {
    /// Stable key, used both for the icon cache and to reconcile in `reload()`
    /// without losing `scale`/`windows`.
    pub fn key(&self) -> String {
        use std::fmt::Write as _;
        match self {
            PinSource::Lnk { path, .. } => format!("lnk:{}", path.display()),
            PinSource::Pidl { bytes, .. } => {
                let mut s = String::with_capacity(5 + bytes.len() * 2);
                s.push_str("pidl:");
                for b in bytes {
                    let _ = write!(s, "{b:02x}");
                }
                s
            }
            PinSource::App { aumid, exe, hwnd } => match (aumid, exe) {
                (Some(id), _) => format!("app:{id}"),
                (None, Some(exe)) => format!("app:{}", exe.display()),
                (None, None) => format!("app:hwnd:{hwnd}"),
            },
            PinSource::Trash => "builtin:trash".to_string(),
            PinSource::ShowDesktop => "builtin:desktop".to_string(),
        }
    }

    /// On-disk path of the executable, when known. Used to match the pin with a
    /// running process.
    pub fn fs_path(&self) -> Option<&Path> {
        match self {
            PinSource::Lnk { target, .. } => Some(target.as_path()),
            PinSource::Pidl { fs_path, .. } => fs_path.as_deref(),
            PinSource::App { exe, .. } => exe.as_deref(),
            _ => None,
        }
    }

    pub fn is_builtin(&self) -> bool {
        matches!(self, PinSource::Trash | PinSource::ShowDesktop)
    }

    pub fn is_app(&self) -> bool {
        matches!(self, PinSource::App { .. })
    }

    /// Equivalent shell item, the source of the name, icon and AUMID. For an
    /// unpinned app its Start menu entry is preferred.
    pub fn shell_item(&self) -> Option<IShellItem> {
        match self {
            PinSource::Pidl { bytes, .. } => {
                let pidl = AlignedPidl::new(bytes);
                unsafe { SHCreateItemFromIDList(pidl.as_ptr()) }.ok()
            }
            PinSource::Lnk { path, .. } => parse_item(&path.to_string_lossy()),
            PinSource::App { aumid, exe, .. } => aumid
                .as_ref()
                .and_then(|id| parse_item(&apps_folder_path(id)))
                .or_else(|| parse_item(&exe.as_ref()?.to_string_lossy())),
            PinSource::Trash | PinSource::ShowDesktop => None,
        }
    }
}

fn apps_folder_path(aumid: &str) -> String {
    format!(r"shell:AppsFolder\{aumid}")
}

fn parse_item(name: &str) -> Option<IShellItem> {
    let name = wide(name);
    unsafe { SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None) }.ok()
}

/// Text property of a shell item; `None` if missing or empty.
fn item_property(item: &IShellItem, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let item: IShellItem2 = item.cast().ok()?;
        let value = item.GetString(key).ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.as_ptr().cast()));
        text.filter(|s| !s.is_empty())
    }
}

/// A PIDL copied to a buffer with 2-byte alignment, which `ITEMIDLIST` requires
/// (it starts with a `u16`). A `Vec<u8>` does not guarantee it, so its pointer
/// cannot be cast directly.
pub struct AlignedPidl {
    words: Vec<u16>,
}

impl AlignedPidl {
    pub fn new(bytes: &[u8]) -> AlignedPidl {
        // One spare word: guarantees the terminator even if `bytes` lacks it.
        let mut words = vec![0u16; bytes.len().div_ceil(2) + 1];
        // SAFETY: the destination has a capacity of at least `bytes.len()`
        // bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                words.as_mut_ptr().cast::<u8>(),
                bytes.len(),
            );
        }
        AlignedPidl { words }
    }

    pub fn as_ptr(&self) -> *const ITEMIDLIST {
        self.words.as_ptr().cast()
    }
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

/// Returns the real taskbar pins, in order, plus the built-in items (Recycle
/// Bin / Desktop) the config asks for.
pub fn scan(cfg: &crate::config::Config) -> Vec<crate::DockItem> {
    let mut sources = scan_registry();
    if sources.is_empty() {
        sources = scan_quick_launch();
    }

    let mut items: Vec<crate::DockItem> = sources.into_iter().map(new_item).collect();
    if cfg.show_trash {
        items.push(new_item(PinSource::Trash));
    }
    if cfg.show_desktop {
        items.push(new_item(PinSource::ShowDesktop));
    }
    sort(&mut items, &cfg.dock_order);
    items
}

/// Applies `dock_order`. What is not in it keeps its order, after the rest and
/// before the built-in items.
pub fn sort(items: &mut [crate::DockItem], order: &[String]) {
    items.sort_by_cached_key(|item| {
        let id = order_id(item);
        let place = order.iter().position(|o| *o == id);
        (item.source.is_builtin(), place.unwrap_or(usize::MAX))
    });
}

/// `dock_order` after a move. The apps that are closed now are not in `shown`:
/// each one stays after the one it had before.
pub fn merge_order(old: &[String], shown: Vec<String>) -> Vec<String> {
    let mut merged = shown;
    for (i, id) in old.iter().enumerate() {
        if !merged.contains(id) {
            let before = old[..i].last();
            let at = before.and_then(|b| merged.iter().position(|m| m == b));
            merged.insert(at.map_or(0, |at| at + 1), id.clone());
        }
    }
    merged
}

/// How an app is remembered in `dock_order`. Only the name of the file: many
/// apps change folder with every update.
pub fn order_id(item: &crate::DockItem) -> String {
    let exe = || {
        let path = item.source.fs_path()?;
        Some(path.file_name()?.to_string_lossy().to_lowercase())
    };
    (item.aumid.clone().or_else(exe)).unwrap_or_else(|| item.display_name.clone())
}

pub fn new_item(source: PinSource) -> crate::DockItem {
    let display_name = display_name_for(&source);
    let icon_key = source.key();
    let aumid = match &source {
        PinSource::App { aumid, .. } => aumid.clone(),
        _ => source
            .shell_item()
            .and_then(|item| item_property(&item, &PKEY_AppUserModel_ID)),
    };
    util::dbg_log!(
        "ítem: {display_name} aumid={aumid:?} exe={:?}",
        source.fs_path()
    );
    crate::DockItem {
        source,
        display_name,
        icon_key,
        scale: 1.0,
        target_scale: 1.0,
        base_x: 0.0,
        aumid,
        windows: Vec::new(),
    }
}

fn display_name_for(source: &PinSource) -> String {
    match source {
        PinSource::Trash => "Papelera de reciclaje".to_string(),
        PinSource::ShowDesktop => "Mostrar escritorio".to_string(),
        // The executable's description ("Notepad") before its file name. Empty
        // = let the caller decide.
        PinSource::App { exe, .. } => source
            .shell_item()
            .and_then(|item| {
                item_property(&item, &PKEY_FileDescription)
                    .or_else(|| item_property(&item, &PKEY_ItemNameDisplay))
            })
            .or_else(|| Some(exe.as_ref()?.file_stem()?.to_string_lossy().into_owned()))
            .unwrap_or_default(),
        PinSource::Pidl { bytes, .. } => {
            let pidl = AlignedPidl::new(bytes);
            shell_display_name(&pidl, SIGDN_NORMALDISPLAY)
                .unwrap_or_else(|| "Aplicación".to_string())
        }
        PinSource::Lnk { path, target } => path
            .file_stem()
            .or_else(|| target.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Aplicación".to_string()),
    }
}

fn shell_display_name(pidl: &AlignedPidl, kind: SIGDN) -> Option<String> {
    unsafe {
        let item: IShellItem = SHCreateItemFromIDList(pidl.as_ptr()).ok()?;
        let name = item.GetDisplayName(kind).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.as_ptr().cast()));
        text
    }
}

// --- primary source: registry ---------------------------------------------

fn scan_registry() -> Vec<PinSource> {
    match read_favorites_blob() {
        Some(blob) => parse_favorites(&blob),
        None => Vec::new(),
    }
}

fn read_favorites_blob() -> Option<Vec<u8>> {
    unsafe {
        let mut hkey = HKEY::default();
        let sub = wide(TASKBAND_KEY);
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let _guard = util::RegKeyGuard(hkey);

        let name = wide(FAVORITES_VALUE);
        let mut kind = REG_VALUE_TYPE::default();
        let mut size: u32 = 0;
        if RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        ) != ERROR_SUCCESS
            || kind != REG_BINARY
            || size == 0
        {
            return None;
        }

        let mut buf = vec![0u8; size as usize];
        let mut got = size;
        if RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut got),
        ) != ERROR_SUCCESS
        {
            return None;
        }
        buf.truncate(got as usize);
        Some(buf)
    }
}

/// Parses the `Favorites` blob. The format is undocumented: there is a
/// variable-length header followed by concatenated PIDLs. Instead of assuming a
/// fixed offset, we sweep the blob trying to parse a PIDL at each position and
/// accept only those the shell can resolve: the shell itself is the validator.
/// An accepted one is skipped whole, so the inner suffixes of a valid PIDL are
/// never tried.
fn parse_favorites(blob: &[u8]) -> Vec<PinSource> {
    let mut out: Vec<PinSource> = Vec::new();
    let mut pos = 0usize;

    while pos + 2 < blob.len() && out.len() < MAX_PINS {
        let Some((bytes, end)) = parse_one_pidl(blob, pos) else {
            pos += 1;
            continue;
        };
        let pidl = AlignedPidl::new(&bytes);
        if shell_display_name(&pidl, SIGDN_NORMALDISPLAY).is_none() {
            pos += 1;
            continue;
        }
        let fs_path = shell_display_name(&pidl, SIGDN_FILESYSPATH)
            .map(PathBuf::from)
            .map(resolve_if_shortcut);
        let candidate = PinSource::Pidl { bytes, fs_path };
        util::dbg_log!(
            "pin: {} -> {:?}",
            display_name_for(&candidate),
            candidate.fs_path()
        );
        if !out.contains(&candidate) {
            out.push(candidate);
        }
        pos = end;
    }
    out
}

/// Parses an ITEMIDLIST at `pos`: SHITEMIDs with a `u16` size prefix,
/// terminated by a zero `u16`. Returns the bytes (terminator included) and the
/// next offset.
fn parse_one_pidl(blob: &[u8], pos: usize) -> Option<(Vec<u8>, usize)> {
    const MAX_SHITEMIDS: usize = 64;

    let mut p = pos;
    let mut count = 0usize;
    loop {
        if p + 2 > blob.len() {
            return None;
        }
        let cb = u16::from_le_bytes([blob[p], blob[p + 1]]) as usize;
        if cb == 0 {
            if count == 0 {
                return None; // empty PIDL: not a pin
            }
            let end = p + 2;
            return Some((blob[pos..end].to_vec(), end));
        }
        // A SHITEMID is 2 bytes of size plus at least 1 of payload.
        if cb < 3 || p + cb > blob.len() {
            return None;
        }
        p += cb;
        count += 1;
        if count > MAX_SHITEMIDS {
            return None;
        }
    }
}

// --- fallback: Quick Launch .lnk files ------------------------------------

fn quick_launch_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join(QUICK_LAUNCH_SUFFIX))
}

fn scan_quick_launch() -> Vec<PinSource> {
    let Some(dir) = quick_launch_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| is_shortcut(p))
        .collect();
    // `read_dir` does not guarantee order; without this the dock would reorder
    // itself.
    paths.sort();

    paths
        .into_iter()
        .take(MAX_PINS)
        .filter_map(|path| {
            let target = resolve_lnk(&path)?;
            // A `.lnk` whose target no longer exists is a broken pin: skip it.
            if !target.exists() {
                return None;
            }
            Some(PinSource::Lnk { path, target })
        })
        .collect()
}

fn is_shortcut(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}

/// The PIDLs in `Favorites` point to the pinned `.lnk`, not to the executable.
/// `fs_path`, which exists only to match a live process, needs the real target;
/// the original PIDL is kept separately for launching.
fn resolve_if_shortcut(path: PathBuf) -> PathBuf {
    if !is_shortcut(&path) {
        return path;
    }
    match resolve_lnk(&path) {
        Some(target) if target.exists() => target,
        _ => path,
    }
}

fn resolve_lnk(path: &Path) -> Option<PathBuf> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wpath = wide(&path.to_string_lossy());
        persist.Load(PCWSTR(wpath.as_ptr()), STGM_READ).ok()?;

        let mut buf = [0u16; 1024];
        let mut find = std::mem::zeroed();
        link.GetPath(&mut buf, &mut find, 0).ok()?;
        let target = from_wide(&buf);
        if target.is_empty() {
            return None;
        }
        Some(PathBuf::from(target))
    }
}

// ---------------------------------------------------------------------------
// Launching
// ---------------------------------------------------------------------------

fn launch_path(path: &str) -> bool {
    let file = wide(path);
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            // No error dialog: the caller has a plan B.
            fMask: SEE_MASK_FLAG_NO_UI,
            lpFile: PCWSTR(file.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info).is_ok()
    }
}

/// Asks for UAC elevation. Only makes sense for items with an executable.
pub fn launch_elevated(source: &PinSource) {
    // The `.lnk` before its target: it keeps the arguments and start folder.
    let Some(path) = (match source {
        PinSource::Lnk { path, .. } => Some(path.clone()),
        PinSource::Pidl { bytes, fs_path } => {
            shell_display_name(&AlignedPidl::new(bytes), SIGDN_FILESYSPATH)
                .map(PathBuf::from)
                .or_else(|| fs_path.clone())
        }
        _ => source.fs_path().map(Path::to_path_buf),
    }) else {
        return;
    };
    let file = wide(&path.to_string_lossy());
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let _ = ShellExecuteExW(&mut info);
    }
}

pub fn launch(source: &PinSource) {
    match source {
        PinSource::Trash => crate::shell::open_recycle_bin(),
        PinSource::ShowDesktop => crate::shell::toggle_desktop(),
        PinSource::Lnk { path, .. } => {
            launch_path(&path.to_string_lossy());
        }
        // Only if it was closed between the last refresh and the click.
        PinSource::App { aumid, exe, .. } => {
            let started = aumid
                .as_ref()
                .is_some_and(|id| launch_path(&apps_folder_path(id)));
            if !started && let Some(exe) = exe {
                launch_path(&exe.to_string_lossy());
            }
        }
        PinSource::Pidl { bytes, .. } => {
            // `SEE_MASK_INVOKEIDLIST` + `lpIDList` is the generic mechanism: it
            // works the same for file paths and for non-filesystem shell items
            // such as UWP/Store apps.
            let pidl = AlignedPidl::new(bytes);
            unsafe {
                let mut info = SHELLEXECUTEINFOW {
                    cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                    fMask: SEE_MASK_INVOKEIDLIST,
                    lpIDList: pidl.as_ptr() as *mut core::ffi::c_void,
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                let _ = ShellExecuteExW(&mut info);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Refreshing without polling
// ---------------------------------------------------------------------------

/// How many handles `Watch` may wait on.
pub const MAX_WATCHES: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WatchKind {
    Folder,
    Registry,
    /// The folder of `config.toml`.
    Config,
}

/// Optional *wait handles* feeding the same `MsgWaitForMultipleObjectsEx`
/// of the main loop: the dock reacts to pinning/unpinning and to edits of the
/// config without a single polling tick.
pub struct Watch {
    folder: Option<HANDLE>,
    config: Option<HANDLE>,
    reg_key: Option<HKEY>,
    reg_event: Option<HANDLE>,
    handles: Vec<HANDLE>,
    kinds: Vec<WatchKind>,
}

fn watch_dir(dir: &Path) -> Option<HANDLE> {
    let dir = wide(&dir.to_string_lossy());
    unsafe {
        FindFirstChangeNotificationW(
            PCWSTR(dir.as_ptr()),
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
        )
    }
    .ok()
    .filter(|h| !h.is_invalid())
}

fn rearm_dir(handle: &mut Option<HANDLE>) {
    if let Some(h) = *handle
        && unsafe { FindNextChangeNotification(h) }.is_err()
    {
        unsafe {
            let _ = FindCloseChangeNotification(h);
        }
        *handle = None;
    }
}

impl Watch {
    pub fn new() -> Watch {
        let folder = quick_launch_dir().and_then(|dir| watch_dir(&dir));
        let config = crate::config::config_path().and_then(|path| watch_dir(path.parent()?));

        let (reg_key, reg_event) = unsafe {
            let mut hkey = HKEY::default();
            let sub = wide(TASKBAND_KEY);
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(sub.as_ptr()),
                None,
                KEY_NOTIFY,
                &mut hkey,
            ) == ERROR_SUCCESS
            {
                match CreateEventW(None, true, false, PCWSTR::null()) {
                    Ok(ev) => (Some(hkey), Some(ev)),
                    Err(_) => {
                        let _ = RegCloseKey(hkey);
                        (None, None)
                    }
                }
            } else {
                (None, None)
            }
        };

        let mut watch = Watch {
            folder,
            config,
            reg_key,
            reg_event,
            handles: Vec::with_capacity(MAX_WATCHES),
            kinds: Vec::with_capacity(MAX_WATCHES),
        };
        watch.arm_registry();
        watch.rebuild();
        watch
    }

    /// Watches nothing: another dock does it.
    pub fn none() -> Watch {
        Watch {
            folder: None,
            config: None,
            reg_key: None,
            reg_event: None,
            handles: Vec::new(),
            kinds: Vec::new(),
        }
    }

    fn rebuild(&mut self) {
        self.handles.clear();
        self.kinds.clear();
        if let Some(h) = self.folder {
            self.handles.push(h);
            self.kinds.push(WatchKind::Folder);
        }
        if let Some(h) = self.reg_event {
            self.handles.push(h);
            self.kinds.push(WatchKind::Registry);
        }
        if let Some(h) = self.config {
            self.handles.push(h);
            self.kinds.push(WatchKind::Config);
        }
    }

    pub fn wait_handles(&self) -> &[HANDLE] {
        &self.handles
    }

    pub fn kind_at(&self, index: usize) -> Option<WatchKind> {
        self.kinds.get(index).copied()
    }

    fn arm_registry(&mut self) {
        let (Some(key), Some(event)) = (self.reg_key, self.reg_event) else {
            return;
        };
        unsafe {
            // `RegNotifyChangeKeyValue` is one-shot: it has to be re-armed
            // every time it is signaled.
            let _ = ResetEvent(event);
            if RegNotifyChangeKeyValue(key, false, REG_NOTIFY_CHANGE_LAST_SET, Some(event), true)
                != ERROR_SUCCESS
            {
                // Without re-arming, the event would stay signaled forever and
                // the loop would spin at 100% CPU: better to drop it and rely
                // on the folder watch plus `WM_SETTINGCHANGE`.
                let _ = CloseHandle(event);
                self.reg_event = None;
            }
        }
    }

    pub fn rearm(&mut self, kind: WatchKind) {
        match kind {
            WatchKind::Folder => rearm_dir(&mut self.folder),
            WatchKind::Config => rearm_dir(&mut self.config),
            WatchKind::Registry => self.arm_registry(),
        }
        self.rebuild();
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            for h in [self.folder.take(), self.config.take()]
                .into_iter()
                .flatten()
            {
                let _ = FindCloseChangeNotification(h);
            }
            if let Some(h) = self.reg_event.take() {
                let _ = CloseHandle(h);
            }
            if let Some(k) = self.reg_key.take() {
                let _ = RegCloseKey(k);
            }
        }
    }
}

/// Rescans the pins and reconciles them with the current ones by source,
/// preserving `scale`/`target_scale`/`windows` of unchanged items so that
/// pinning something new does not restart the whole dock's animation.
pub fn reload(state: &mut AppState) {
    util::dbg_log!("taskbar::reload");
    let fresh = scan(&state.config);
    let mut old: Vec<crate::DockItem> = std::mem::take(&mut state.items);

    state.items = fresh
        .into_iter()
        .map(|mut item| {
            if let Some(pos) = old.iter().position(|o| o.source == item.source) {
                let prev = old.remove(pos);
                item.scale = prev.scale;
                item.target_scale = prev.target_scale;
                item.base_x = prev.base_x;
                item.windows = prev.windows;
            }
            item
        })
        .collect();
    // Unpinned apps don't come from the scan: they are kept, and `refresh`
    // removes the one that was just pinned.
    old.retain(|i| i.source.is_app());
    crate::apps::insert_apps(&mut state.items, old, &state.config.dock_order);
    state.pressed = None;

    crate::icons::preload(state);
    crate::apps::refresh(state);
    state.dirty = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_apps_keep_their_place() {
        let list = |s: &str| s.chars().map(String::from).collect::<Vec<_>>();
        assert_eq!(merge_order(&[], list("ab")), list("ab"));
        assert_eq!(merge_order(&list("abc"), list("ca")), list("cab"));
        assert_eq!(merge_order(&list("xyab"), list("ba")), list("xyba"));
    }
}
