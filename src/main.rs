#![windows_subsystem = "windows"]

mod anim;
mod animation;
mod appbar;
mod apps;
mod autostart;
mod backdrop;
mod config;
mod drag;
mod equalizer;
mod games;
mod highlight;
mod icons;
mod media;
mod menu;
mod player;
mod power;
mod render;
mod settings;
mod shell;
mod sysinfo;
mod taskbar;
mod text;
mod topbar;
mod tray;
mod util;
mod winbar;
mod window;

use tiny_skia::Pixmap;

use windows::Win32::Foundation::{HANDLE, HWND, RECT, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
};

pub struct DockItem {
    pub source: taskbar::PinSource,
    pub display_name: String,
    /// Key in `IconCache`. Same as `source.key()`, cached to avoid rebuilding
    /// the string every frame.
    pub icon_key: String,
    pub scale: f32,
    pub target_scale: f32,
    /// Horizontal center in client coordinates, recomputed every frame.
    pub base_x: f32,
    /// AppUserModelID of the item, if any: the most reliable way to match it
    /// with its windows.
    pub aumid: Option<String>,
    /// Open windows of this app. Empty = not open.
    pub windows: Vec<HWND>,
}

#[derive(Default)]
pub struct TooltipState {
    pub hovered: Option<usize>,
    pub visible: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum AutohidePhase {
    #[default]
    Shown,
    HidingDelay,
    SlidingOut,
    Hidden,
    SlidingIn,
}

#[derive(Default)]
pub struct AutohideState {
    pub phase: AutohidePhase,
    /// Vertical offset of the content inside the window. The window never
    /// moves: sliding the content leaves the rest at alpha 0, and in a
    /// `WS_EX_LAYERED` window without `WS_EX_TRANSPARENT` those areas let the
    /// mouse through.
    pub offset: f32,
    pub target: f32,
}

/// The app's only state. It lives on the heap (`Box::into_raw` in `main`) and
/// its pointer is kept in `GWLP_USERDATA`; the `WndProc` retrieves it and
/// mutates it directly. Everything runs on a single thread, so `Rc<RefCell<>>`
/// is not needed.
pub struct AppState {
    pub hwnd: HWND,
    /// The dock that owns the config, the topbar and the tray icon; invalid if
    /// it is this one.
    pub main: HWND,
    /// The one it is on.
    pub monitor: RECT,
    pub config: config::Config,
    pub items: Vec<DockItem>,
    pub icon_cache: icons::IconCache,
    pub cursor_x: Option<f32>,
    pub tooltip: TooltipState,
    pub autohide: AutohideState,
    pub pin_watch: taskbar::Watch,
    pub dirty: bool,
    pub pixmap: Pixmap,
    pub dib: Option<window::DibSection>,
    pub text: Option<text::TextRenderer>,
    /// Visible bar in window coordinates, as last drawn.
    pub bar: Option<tiny_skia::Rect>,
    pub backdrop: backdrop::Backdrop,
    pub dpi: u32,
    pub win_x: i32,
    pub win_y: i32,
    pub win_w: i32,
    pub win_h: i32,
    pub anim_timer: bool,
    pub tracking_mouse: bool,
    pub lbutton_down: bool,
    /// Icon pressed and where, in case it gets dragged.
    pub pressed: Option<(usize, f32)>,
    /// The pressed icon is being moved to another place.
    pub moving: bool,
    /// Something is being dragged over the dock.
    pub dragging: bool,
    /// One of our menus is open: the dock must not hide underneath it.
    pub menu_open: bool,
    /// The settings are open: the dock stays in view.
    pub pinned: bool,
    /// `true` between `ABM_NEW` and `ABM_REMOVE`. If the process died without
    /// the remove, the shell would leave the work area shrunk.
    pub appbar_registered: bool,
    /// A fullscreen app asked for the front: while it lasts, the dock gives up
    /// topmost so as not to cover it.
    pub fullscreen_app: bool,
    /// Window of the game being played: the dock and the topbar are not shown.
    pub game: Option<HWND>,
    /// Keeps `ABM_SETPOS` → `WM_SETTINGCHANGE` → `relayout_window` from
    /// recursing.
    pub relayout_guard: bool,
}

impl AppState {
    fn new(config: config::Config, monitor: RECT, pin_watch: taskbar::Watch) -> Option<AppState> {
        let items = taskbar::scan(&config);
        Some(AppState {
            hwnd: HWND::default(),
            main: HWND::default(),
            monitor,
            config,
            items,
            icon_cache: icons::IconCache::default(),
            cursor_x: None,
            tooltip: TooltipState::default(),
            autohide: AutohideState::default(),
            pin_watch,
            dirty: true,
            pixmap: Pixmap::new(1, 1)?,
            dib: None,
            text: None,
            bar: None,
            backdrop: backdrop::Backdrop::default(),
            dpi: appbar::dpi_of(&monitor),
            win_x: 0,
            win_y: 0,
            win_w: 1,
            win_h: 1,
            anim_timer: false,
            tracking_mouse: false,
            lbutton_down: false,
            pressed: None,
            moving: false,
            dragging: false,
            menu_open: false,
            pinned: false,
            appbar_registered: false,
            fullscreen_app: false,
            game: None,
            relayout_guard: false,
        })
    }

    /// Icons, open apps and surface, once there is a window.
    fn prepare(&mut self) {
        icons::ensure_base(self, render::Metrics::new(self).icon.round() as u32);
        icons::preload(self);
        apps::refresh(self);
        self.resize_surface();
        render::relayout(self);
    }

    fn appear(&mut self) {
        // The dock becomes a shell bar, not a window floating on top:
        // `ABM_QUERYPOS` already accounts for where the taskbar is. Done even
        // if no space is reserved: once registered, Windows tells it when
        // something goes fullscreen.
        appbar::register(self);
        window::relayout_window(self);
        window::show(self);
        window::raise(self);
        window::present(self);
    }

    /// A dock for another monitor, which follows the one in `main`. Its window
    /// frees it.
    pub fn open_extra(main: HWND, config: config::Config, monitor: RECT) -> Option<HWND> {
        let mut state = AppState::new(config, monitor, taskbar::Watch::none())?;
        state.main = main;
        let state = Box::into_raw(Box::new(state));
        let Some(hwnd) = window::create_window(state) else {
            // SAFETY: nobody else took the pointer: the window never came to
            // exist.
            drop(unsafe { Box::from_raw(state) });
            return None;
        };
        // SAFETY: same as in `main`.
        let app = unsafe { &mut *state };
        app.prepare();
        app.appear();
        Some(hwnd)
    }

    /// Recreates the pixmap and DIB at the current window size. Only happens at
    /// startup, when pins are reloaded or when the DPI changes, never per
    /// frame.
    pub fn resize_surface(&mut self) {
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        let current = self
            .dib
            .as_ref()
            .is_some_and(|d| d.matches(self.win_w, self.win_h, self.dpi));
        if current && self.pixmap.width() == w && self.pixmap.height() == h {
            return;
        }
        if let Some(pixmap) = Pixmap::new(w, h) {
            self.pixmap = pixmap;
        }
        self.dib = window::DibSection::new(self.win_w, self.win_h, self.dpi);
        let scale = self.dpi as f32 / 96.0;
        self.text = text::TextRenderer::new(self.win_w, (22.0 * scale) as i32, scale);
        self.dirty = true;
    }
}

fn main() {
    if winbar::run_cli() {
        return;
    }
    // When it starts with Windows it is easy to open it again by hand: two
    // docks would fight over the taskbar and the reserved space.
    let Some(_instance) = util::single_instance() else {
        return;
    };
    unsafe {
        // STA: the shell objects we use (IShellLinkW, IShellDispatch) expect
        // it. `Ole` rather than `Co` because dragging (`drag`) requires it.
        let _ = OleInitialize(None);
    }
    window::init_dpi_awareness();

    let config = config::load();
    anim::set_enabled(config.animations);
    let monitor = appbar::pick(&config.dock_monitor)[0];

    let Some(state) = AppState::new(config, monitor, taskbar::Watch::new()) else {
        unsafe { OleUninitialize() };
        return;
    };
    let state = Box::into_raw(Box::new(state));

    if window::create_window(state).is_none() {
        // SAFETY: nobody else took the pointer: the window never came to exist.
        drop(unsafe { Box::from_raw(state) });
        unsafe { OleUninitialize() };
        return;
    }

    {
        // SAFETY: `state` is the only live pointer to the `AppState` and all
        // access happens on this thread. The borrow ends before the loop:
        // inside it the `WndProc` accesses the same pointer, so no long-lived
        // `&mut` may coexist with those reentrant calls.
        let app = unsafe { &mut *state };
        app.prepare();
        shell::add_tray_icon(app.hwnd);

        // Before reserving space: with the taskbar gone, `ABM_QUERYPOS` gives
        // us the real screen edge. If it should not be hidden, `restore` cleans
        // up whatever a previous run left behind.
        if app.config.hide_taskbar {
            winbar::hide();
        } else {
            winbar::restore();
        }
        winbar::spawn_guard();
        winbar::explorer_changed();
        app.appear();
        window::sync_screens(app);
    }

    run_message_loop(state);

    // SAFETY: the loop ended, the window no longer exists and nothing else
    // references the pointer. `ABM_REMOVE` already happened in `WM_DESTROY`,
    // while the window existed: by now the work area is back to its original
    // size.
    drop(unsafe { Box::from_raw(state) });
    unsafe { OleUninitialize() };
}

/// A single wait point for messages *and* for the watch handles. `WM_TIMER`
/// (animation, tooltip, autohide, process scan) comes in through the same door
/// as everything else, so neither a background thread nor polling is needed.
fn run_message_loop(state: *mut AppState) {
    // The watches fit in a fixed buffer, so waiting allocates nothing per
    // iteration.
    let mut handles = [HANDLE::default(); taskbar::MAX_WATCHES];

    loop {
        // SAFETY: short borrow, ended before dispatching any message.
        let count = unsafe {
            let watch = (*state).pin_watch.wait_handles();
            handles[..watch.len()].copy_from_slice(watch);
            watch.len()
        };

        let wait = unsafe {
            MsgWaitForMultipleObjectsEx(
                (count > 0).then_some(&handles[..count]),
                u32::MAX, // INFINITE
                QS_ALLINPUT,
                MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS(MWMO_INPUTAVAILABLE.0),
            )
        };
        if wait == WAIT_FAILED {
            // Without waiting there is no way to avoid a busy loop: better to
            // quit than to burn a core.
            return;
        }

        let index = wait.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
        if index == count {
            if pump_messages() {
                return;
            }
            continue;
        }

        // SAFETY: same as above, nothing here dispatches messages.
        let kind = unsafe { (*state).pin_watch.kind_at(index) };
        match kind {
            Some(taskbar::WatchKind::Config) => unsafe {
                let app = &mut *state;
                window::config_changed(app);
                app.pin_watch.rearm(taskbar::WatchKind::Config);
            },
            Some(kind) => unsafe {
                util::dbg_log!(
                    "watch disparado: {}",
                    match kind {
                        taskbar::WatchKind::Folder => "carpeta .lnk",
                        _ => "registro Taskband",
                    }
                );
                let app = &mut *state;
                window::reload_pins(app);
                app.pin_watch.rearm(kind);
            },
            // Abandoned wait: nothing safe to do except wait again, draining
            // the queue just in case.
            None => {
                if pump_messages() {
                    return;
                }
            }
        }
    }
}

/// Drains the queue. Returns `true` if `WM_QUIT` arrived.
fn pump_messages() -> bool {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return true;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    false
}
