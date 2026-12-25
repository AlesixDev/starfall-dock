use std::cell::RefCell;

use tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Rect, Transform};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY,
    VK_ESCAPE, VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::Shell::{ABE_TOP, ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, HWND_BOTTOM, HWND_TOPMOST, IDC_ARROW, KillTimer,
    LoadCursorW, PostMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SetTimer,
    SetWindowLongPtrW, ShowWindow, WM_APP, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCDESTROY, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::anim::{Frames, Motion, WM_APP_FRAME, lerp};
use crate::appbar::{self, WM_APP_APPBAR};
use crate::backdrop::Backdrop;
use crate::config::{self, Config, Module, TopbarStyle};
use crate::equalizer::{self, WM_APP_LEVELS};
use crate::highlight::{ANIM_MS, Highlight, Spot, hover_color};
use crate::media::{self, Track, WM_APP_MEDIA};
use crate::player;
use crate::render::{
    WHITE, bar_color, clear_rect, corner_radius, draw_rounded, fill_rect, fill_rounded,
    stroke_rounded,
};
use crate::sysinfo::{Battery, Network, Sampler, Snapshot, Volume};
use crate::text::{Font, TextRenderer};
use crate::tray;
use crate::util::{pack, set_z, unpack_point, wide};
use crate::window::DibSection;

/// Explorer restarted: the appbar has to be registered again.
const WM_APP_REREGISTER: u32 = WM_APP + 11;

const TIMER_TICK: usize = 1;
const TIMER_TOOLTIP: usize = 2;
const TICK_MS: u32 = 1_000;
/// A tray change shows up right away without every message repainting.
const TIMER_TRAY: usize = 3;
const TRAY_MS: u32 = 100;

/// Runs only while the panel is open: the window never takes focus, so nobody
/// tells us about a click outside.
const TIMER_PANEL: usize = 4;
const PANEL_MS: u32 = 40;

/// Runs only while the highlight is moving or fading.
const TIMER_ANIM: usize = 5;

const TIP_H: f32 = 26.0;
const TIP_GAP: f32 = 6.0;
const ICON: f32 = 16.0;
/// Tray panel cell and how many fit per row.
const CELL: f32 = 36.0;
const PANEL_COLUMNS: i32 = 5;
const GLYPH_GAP: f32 = 9.0;
/// Song cover, and maximum width of its title.
const COVER: f32 = 20.0;
const TITLE_MAX: f32 = 280.0;
/// Equalizer bars.
const EQ_BAR: f32 = 3.0;
const EQ_GAP: f32 = 2.0;
const EQ_H: f32 = 16.0;
/// Musical note, for media without a cover.
const NOTE: &str = "\u{E8D6}";
const VOLUME_STEP: f32 = 0.02;

thread_local! {
    /// One per monitor. The first one gets what is meant for all of them.
    static BARS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    /// Those that are showing a song that plays.
    static PLAYING: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Item(Module),
    /// Panel icon: index into the `tray` list.
    Icon(usize),
}

struct Segment {
    kind: Kind,
    /// Index in `config::ZONES`.
    zone: usize,
    left: i32,
    right: i32,
    glyphs: Vec<char>,
    text: String,
}

/// Open panel, in window coordinates.
#[derive(Default)]
struct Panel {
    rect: RECT,
    cells: Vec<(usize, RECT)>,
}

fn contains(rect: &RECT, x: i32, y: i32) -> bool {
    (rect.left..rect.right).contains(&x) && (rect.top..rect.bottom).contains(&y)
}

fn to_rect(r: &RECT) -> Option<Rect> {
    Rect::from_ltrb(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
}

struct Topbar {
    hwnd: HWND,
    monitor: RECT,
    /// Dock window, which owns the app menu.
    dock: HWND,
    config: Config,
    backdrop: Backdrop,
    /// Height of the bar itself, in pixels.
    bar_h: i32,
    scale: f32,
    width: i32,
    top: i32,
    pixmap: Pixmap,
    dib: Option<DibSection>,
    text: Option<TextRenderer>,
    sampler: Sampler,
    info: Snapshot,
    track: Option<Track>,
    levels: [u8; equalizer::BANDS],
    segments: Vec<Segment>,
    /// `Some` while the panel is open.
    panel: Option<Panel>,
    /// Active window when it was opened: if it changes, the panel closes.
    panel_foreground: HWND,
    /// Opening or closing of the panel, from 0 to 1.
    panel_motion: Motion,
    /// Last image of the panel, while it closes.
    ghost: Option<(Pixmap, RECT)>,
    /// Runs only while `panel_motion` does.
    frames: Option<Frames>,
    hovered: Option<Kind>,
    highlight: Option<Highlight>,
    /// `TIMER_ANIM` is armed.
    animating: bool,
    /// The power button was pressed and not yet released.
    power_down: bool,
    tooltip: bool,
    tracking: bool,
    fullscreen: bool,
    /// Game being played on this monitor: the bar is not shown.
    game: Option<HWND>,
    registered: bool,
    /// `ABM_SETPOS` may send us back an `ABN_POSCHANGED`.
    laying_out: bool,
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

fn lead() -> HWND {
    BARS.with_borrow(|bars| bars.first().copied().unwrap_or_default())
}

fn each(mut f: impl FnMut(&mut Topbar)) {
    // A copy: `f` may end up here again.
    for hwnd in BARS.with_borrow(Vec::clone) {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Topbar;
        // SAFETY: same thread and same pointer the `WndProc` uses; it is null
        // when the window is gone.
        if let Some(bar) = unsafe { ptr.as_mut() } {
            f(bar);
        }
    }
}

pub fn is_open() -> bool {
    !lead().is_invalid()
}

/// Opens, moves, closes or updates the bars, so that they match the config.
pub fn apply(dock: HWND, config: &Config) {
    if !config.show_topbar {
        if is_open() {
            close();
        }
        return;
    }
    let monitors = appbar::pick(&config.topbar_monitor);
    let mut current = Vec::new();
    each(|bar| current.push(bar.monitor));
    if current == monitors {
        each(|bar| bar.configure(config));
        return;
    }
    if is_open() {
        close();
    }
    for monitor in monitors {
        open(dock, config, monitor);
    }
    if is_open() {
        media::start(lead());
        tray::start();
    }
}

fn open(dock: HWND, config: &Config, monitor: RECT) {
    let Some(pixmap) = Pixmap::new(1, 1) else {
        return;
    };
    unsafe {
        let class = wide("StarfallTopbarWindow");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        // Fails if it was already opened in this process: the class is still
        // there.
        RegisterClassW(&wc);
        let title = wide("starfall-topbar");
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            monitor.left,
            monitor.top,
            1,
            1,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };

        let mut bar = Box::new(Topbar {
            hwnd,
            monitor,
            dock,
            config: config.clone(),
            backdrop: Backdrop::default(),
            bar_h: 1,
            scale: 1.0,
            width: 1,
            top: 0,
            pixmap,
            dib: None,
            text: None,
            sampler: Sampler::default(),
            info: Snapshot::default(),
            track: media::current(),
            levels: [0; equalizer::BANDS],
            segments: Vec::new(),
            panel: None,
            panel_foreground: HWND::default(),
            panel_motion: Motion::ease(1.0, 1.0, 0),
            ghost: None,
            frames: None,
            hovered: None,
            highlight: None,
            animating: false,
            power_down: false,
            tooltip: false,
            tracking: false,
            fullscreen: false,
            game: None,
            registered: appbar::add(hwnd, ABE_TOP),
            laying_out: false,
        });
        bar.info = bar.sampler.sample(config);
        bar.relayout();
        bar.sync_equalizer();
        BARS.with_borrow_mut(|bars| bars.push(hwnd));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(bar) as isize);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), TIMER_TICK, TICK_MS, None);
    }
}

/// Takes the bars off the screen without closing them: the space they reserve
/// stays, so that no window changes size when entering or leaving a game.
/// `game_on` gets a bar and the game it had.
pub fn sync_games(game_on: impl Fn(HWND, Option<HWND>) -> Option<HWND>) {
    each(|bar| {
        let game = game_on(bar.hwnd, bar.game);
        bar.set_game(game);
    });
}

/// The card is gone: the song goes back to its place.
pub fn song_back(owner: HWND) {
    each(|bar| {
        if bar.hwnd == owner {
            bar.redraw();
        }
    });
}

/// Another window was activated: its title must not wait for the next tick.
pub fn window_changed() {
    each(|bar| {
        if bar.config.zone_of(Module::Window).is_some() {
            bar.refresh();
        }
    });
}

pub fn close() {
    player::destroy();
    tray::stop();
    media::stop();
    equalizer::stop();
    PLAYING.take();
    for hwnd in BARS.take() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Reports that the tray changed. Safe from anywhere on the thread: it only
/// arms a timer.
pub fn tray_changed() {
    if is_open() {
        unsafe { SetTimer(Some(lead()), TIMER_TRAY, TRAY_MS, None) };
    }
}

// ---------------------------------------------------------------------------
// Layout and drawing
// ---------------------------------------------------------------------------

fn network_glyph(net: &Network) -> char {
    match (&net.name, net.wifi_bars) {
        (None, _) => '\u{F384}',
        (_, None) => '\u{E839}',
        (_, Some(0..=1)) => '\u{E872}',
        (_, Some(2)) => '\u{E873}',
        (_, Some(3)) => '\u{E874}',
        (_, Some(_)) => '\u{E701}',
    }
}

fn volume_glyph(v: &Volume) -> char {
    match (v.muted, v.percent) {
        (true, _) => '\u{E74F}',
        (_, 0) => '\u{E992}',
        (_, 1..=33) => '\u{E993}',
        (_, 34..=66) => '\u{E994}',
        _ => '\u{E995}',
    }
}

fn battery_glyph(b: &Battery) -> char {
    const PLAIN: [char; 11] = [
        '\u{E850}', '\u{E851}', '\u{E852}', '\u{E853}', '\u{E854}', '\u{E855}', '\u{E856}',
        '\u{E857}', '\u{E858}', '\u{E859}', '\u{E83F}',
    ];
    const PLUGGED: [char; 11] = [
        '\u{E85A}', '\u{E85B}', '\u{E85C}', '\u{E85D}', '\u{E85E}', '\u{E85F}', '\u{E860}',
        '\u{E861}', '\u{E862}', '\u{E83E}', '\u{EA93}',
    ];
    let level = (b.percent.min(100) / 10) as usize;
    if b.plugged {
        PLUGGED[level]
    } else {
        PLAIN[level]
    }
}

impl Topbar {
    /// Applies the settings that can change while it is open.
    fn configure(&mut self, config: &Config) {
        let old = std::mem::replace(&mut self.config, config.clone());
        self.info = self.sampler.sample(config);
        self.sync_equalizer();
        if old.topbar_text_size != config.topbar_text_size {
            self.text = None;
        }
        let size = |c: &Config| {
            (
                c.topbar_height,
                c.topbar_gap,
                c.topbar_text_size,
                c.topbar_style,
            )
        };
        if size(&old) != size(config) {
            self.relayout();
        } else {
            self.redraw();
        }
    }

    fn set_game(&mut self, game: Option<HWND>) {
        let hidden = game.is_some();
        if std::mem::replace(&mut self.game, game).is_some() == hidden {
            return;
        }
        if hidden {
            self.hide_tooltip();
            self.close_panel();
            self.ghost = None;
            self.drop_card();
        }
        let show = if hidden { SW_HIDE } else { SW_SHOWNOACTIVATE };
        unsafe {
            let _ = ShowWindow(self.hwnd, show);
        }
        self.sync_backdrop();
        self.sync_equalizer();
    }

    /// Closes the song card if it came out of this bar.
    fn drop_card(&mut self) {
        if player::is_active(self.hwnd) {
            player::destroy();
            self.redraw();
        }
    }

    fn px(&self, logical: f32) -> i32 {
        (logical * self.scale).round() as i32
    }

    /// Space above the bar, and below it when reserving.
    fn gap(&self) -> i32 {
        match self.config.topbar_style {
            TopbarStyle::Full => 0,
            _ => self.px(self.config.topbar_gap_logical()),
        }
    }

    fn bar_bottom(&self) -> i32 {
        self.gap() + self.bar_h
    }

    fn color(&self) -> Color {
        bar_color(
            self.config.color("topbar_color"),
            config::alpha(self.config.topbar_opacity),
        )
    }

    /// Text and icons.
    fn ink(&self) -> [u8; 3] {
        self.config.color("text_color")
    }

    /// The same, for what is paused.
    fn faded(&self) -> [u8; 3] {
        self.ink().map(|c| (c as u32 * 16 / 25) as u8)
    }

    /// The pieces of background, in window coordinates.
    fn shapes(&self) -> Vec<RECT> {
        let (gap, pad) = (self.gap(), self.px(6.0));
        let shape = |left, right| RECT {
            left,
            top: gap,
            right,
            bottom: gap + self.bar_h,
        };
        if self.config.topbar_style != TopbarStyle::Islands {
            return vec![shape(gap, self.width - gap)];
        }
        (0..config::ZONES.len())
            .filter_map(|zone| {
                let group = || self.segments.iter().filter(|s| s.zone == zone);
                let left = group().map(|s| s.left).min()?;
                let right = group().map(|s| s.right).max()?;
                Some(shape(left - pad, right + pad))
            })
            .collect()
    }

    fn radius(&self) -> i32 {
        match self.config.topbar_style {
            TopbarStyle::Full => 0,
            _ => self
                .px(corner_radius(
                    self.config.topbar_effect,
                    self.config.topbar_radius,
                ))
                .min(self.bar_h / 2),
        }
    }

    fn relayout(&mut self) {
        if self.laying_out {
            return;
        }
        self.laying_out = true;
        let dpi = crate::window::window_dpi(self.hwnd);
        let scale = dpi as f32 / 96.0;
        let monitor = self.monitor;
        let bar_h = (self.config.topbar_height_logical() * scale).round() as i32;
        let width = monitor.right - monitor.left;
        if scale != self.scale || width != self.width || bar_h != self.bar_h || self.text.is_none()
        {
            self.scale = scale;
            self.width = width;
            self.bar_h = bar_h;
            self.text = TextRenderer::new(
                width,
                bar_h.max(self.px(TIP_H)),
                scale * self.config.text_scale(),
            );
            media::set_cover_size(self.px(COVER) as u32);
        }
        let rect = if self.registered {
            appbar::reserve_edge(self.hwnd, ABE_TOP, bar_h + self.gap() * 2, monitor)
        } else {
            monitor
        };
        self.top = rect.top;
        self.set_z();
        self.laying_out = false;
        self.redraw();
    }

    /// The height depends on whether the panel is open and how many rows it
    /// has.
    fn ensure_surface(&mut self) {
        let below = self.px(TIP_GAP) + self.px(TIP_H);
        let height = below
            + self
                .panel
                .as_ref()
                .map(|p| p.rect.bottom)
                .or(self.ghost.as_ref().map(|(_, r)| r.bottom))
                .unwrap_or(self.bar_bottom());
        let dpi = (self.scale * 96.0).round() as u32;
        if self
            .dib
            .as_ref()
            .is_some_and(|d| d.matches(self.width, height, dpi))
        {
            return;
        }
        if let Some(pixmap) = Pixmap::new(self.width as u32, height as u32) {
            self.pixmap = pixmap;
        }
        self.dib = DibSection::new(self.width, height, dpi);
    }

    fn set_z(&self) {
        let after = if self.fullscreen {
            HWND_BOTTOM
        } else {
            HWND_TOPMOST
        };
        set_z(self.hwnd, after);
        if !self.fullscreen {
            player::raise();
        }
    }

    /// Each zone keeps its place: the left one grows to the right, the right one
    /// to the left and the center one to both sides.
    fn build_segments(&mut self) {
        let Some(text) = &self.text else {
            return;
        };
        let pad = self.px(8.0);
        let margin = self.gap() + self.px(6.0);
        let tray = tray::with_icons(|icons| icons.iter().any(|i| i.shown()));
        let playing = self.track.is_some();
        let percentages = self.config.topbar_percentages;
        let segment = |module: Module, zone: usize| {
            let mut glyphs = Vec::new();
            let mut label = String::new();
            match module {
                Module::Media | Module::Previous | Module::Next if !playing => return None,
                Module::Tray if !tray => return None,
                Module::Media => {}
                Module::Previous => glyphs.push('\u{E892}'),
                Module::Next => glyphs.push('\u{E893}'),
                Module::Start => glyphs.push('\u{F0E2}'),
                Module::Search => glyphs.push('\u{E721}'),
                Module::Desktop => glyphs.push('\u{E7F4}'),
                Module::Settings => glyphs.push('\u{E713}'),
                Module::Power => glyphs.push('\u{E7E8}'),
                Module::Tray if self.panel.is_some() => glyphs.push('\u{E70E}'),
                Module::Tray => glyphs.push('\u{E70D}'),
                Module::Window => {
                    let room = self.px(TITLE_MAX).min(self.width / 6);
                    let title = self.info.window.as_deref()?;
                    label = ellipsize(title, |s| text.measure(Font::Text, s).0 <= room);
                }
                Module::Cpu => label = format!("CPU {} %", self.info.cpu?),
                Module::Memory => label = format!("RAM {} %", self.info.memory?),
                Module::Clock => label.clone_from(&self.info.clock),
                Module::Network => glyphs.push(network_glyph(&self.info.network)),
                Module::Volume => {
                    let volume = self.info.volume.as_ref()?;
                    glyphs.push(volume_glyph(volume));
                    if percentages {
                        label = format!("{} %", volume.percent);
                    }
                }
                Module::Battery => {
                    let battery = self.info.battery.as_ref()?;
                    glyphs.push(battery_glyph(battery));
                    if percentages {
                        label = format!("{} %", battery.percent);
                    }
                }
                Module::Status => {
                    glyphs.push(network_glyph(&self.info.network));
                    glyphs.extend(self.info.volume.as_ref().map(volume_glyph));
                    glyphs.extend(self.info.battery.as_ref().map(battery_glyph));
                }
            }
            let kind = Kind::Item(module);
            let mut width = pad * 2;
            if module == Module::Media {
                // Everything but the title, which takes what is left.
                width += self.px(COVER) + pad * 2 + self.eq_width();
            }
            let pieces = glyphs.len() as i32 + i32::from(!label.is_empty());
            width += self.px(GLYPH_GAP) * (pieces - 1).max(0);
            for g in &glyphs {
                width += text.measure(Font::Icon, g.encode_utf8(&mut [0; 4])).0;
            }
            if !label.is_empty() {
                width += text.measure(Font::Text, &label).0;
            }
            Some(Segment {
                kind,
                zone,
                left: 0,
                right: width,
                glyphs,
                text: label,
            })
        };
        let mut zones: Vec<Vec<Segment>> = (self.config.zones().iter().enumerate())
            .map(|(zone, modules)| modules.iter().filter_map(|&m| segment(m, zone)).collect())
            .collect();
        let widths: Vec<i32> = (zones.iter())
            .map(|zone| zone.iter().map(|s| s.right).sum())
            .collect();

        let media_zone = (zones.iter()).position(|zone| {
            zone.iter()
                .any(|segment| segment.kind == Kind::Item(Module::Media))
        });
        if let (Some(zone), Some(track)) = (media_zone, &self.track) {
            let room = title_room(self.width - margin * 2, &widths, zone, pad);
            let room = room.min(self.px(TITLE_MAX));
            if room > 0 {
                let label = ellipsize(&track.title, |s| text.measure(Font::Text, s).0 <= room);
                let width = text.measure(Font::Text, &label).0;
                for segment in &mut zones[zone] {
                    if segment.kind == Kind::Item(Module::Media) {
                        segment.right += width;
                        segment.text.clone_from(&label);
                    }
                }
            } else {
                zones[zone].retain(|segment| segment.kind != Kind::Item(Module::Media));
            }
        }

        for (index, zone) in zones.iter_mut().enumerate() {
            let width: i32 = zone.iter().map(|s| s.right).sum();
            let mut x = match index {
                0 => margin,
                1 => (self.width - width) / 2,
                _ => self.width - margin - width,
            };
            for segment in zone {
                let width = segment.right;
                segment.left = x;
                x += width;
                segment.right = x;
            }
        }
        self.segments = zones.into_iter().flatten().collect();
    }

    fn eq_width(&self) -> i32 {
        let bands = equalizer::BANDS as i32;
        bands * self.px(EQ_BAR) + (bands - 1) * self.px(EQ_GAP)
    }

    /// Where the bars go: at the end of the song segment.
    fn eq_rect(&self) -> Option<RECT> {
        let seg = self
            .segments
            .iter()
            .find(|s| s.kind == Kind::Item(Module::Media))?;
        let right = seg.right - self.px(8.0);
        let top = self.gap() + (self.bar_h - self.px(EQ_H)) / 2;
        Some(RECT {
            left: right - self.eq_width(),
            top,
            right,
            bottom: top + self.px(EQ_H),
        })
    }

    /// Measures only while there is something to see.
    fn sync_equalizer(&self) {
        let shown = self.config.zone_of(Module::Media).is_some()
            && self.track.as_ref().is_some_and(|t| t.playing)
            && !self.fullscreen
            && self.game.is_none();
        let any = PLAYING.with_borrow_mut(|playing| {
            playing.retain(|&bar| bar != self.hwnd);
            if shown {
                playing.push(self.hwnd);
            }
            !playing.is_empty()
        });
        if any {
            let lead = lead();
            equalizer::start(if lead.is_invalid() { self.hwnd } else { lead });
        } else {
            equalizer::stop();
        }
    }

    /// Repaints only the bars: called up to 30 times per second.
    fn animate_equalizer(&mut self) {
        self.levels = equalizer::levels();
        player::set_levels(self.levels);
        if self.animating || self.frames.is_some() || player::is_active(self.hwnd) {
            // The next highlight frame repaints everything, bars included.
            return;
        }
        let Some(area) = self.eq_rect() else {
            return;
        };
        let hovered = self.hovered == Some(Kind::Item(Module::Media));
        let Some(rect) = to_rect(&area) else {
            return;
        };
        let color = self.color();
        clear_rect(&mut self.pixmap, rect, color);
        if hovered {
            fill_rect(&mut self.pixmap, rect, hover_color(1.0));
        }
        self.draw_equalizer(&area);
        if let Some(dib) = &mut self.dib {
            dib.blit_rows(&self.pixmap, area.top, area.bottom);
            dib.push_part(self.hwnd, &area);
        }
    }

    fn draw_equalizer(&mut self, area: &RECT) {
        let (bar, gap) = (self.px(EQ_BAR), self.px(EQ_GAP));
        let playing = self.track.as_ref().is_some_and(|t| t.playing);
        let [r, g, b] = if playing { self.ink() } else { self.faded() };
        let color = Color::from_rgba8(r, g, b, 255);
        let full = (area.bottom - area.top) as f32;
        let mid = (area.top + area.bottom) as f32 / 2.0;
        for (level, i) in self.levels.iter().zip(0..) {
            // In silence a dot remains.
            let level = *level as f32 / equalizer::FULL as f32;
            let half = (bar as f32 + (full - bar as f32) * level) / 2.0;
            let x = (area.left + i * (bar + gap)) as f32;
            if let Some(rect) = Rect::from_ltrb(x, mid - half, x + bar as f32, mid + half) {
                fill_rounded(&mut self.pixmap, rect, bar as f32 / 2.0, color);
            }
        }
    }

    fn chevron(&self) -> Option<RECT> {
        let seg = self
            .segments
            .iter()
            .find(|s| s.kind == Kind::Item(Module::Tray))?;
        Some(RECT {
            left: seg.left,
            top: self.gap(),
            right: seg.right,
            bottom: self.bar_bottom(),
        })
    }

    /// Places the panel under the arrow and tells `tray` where each icon ended
    /// up.
    fn build_panel(&mut self) {
        let shown: Vec<usize> =
            tray::with_icons(|icons| (0..icons.len()).filter(|&i| icons[i].shown()).collect());
        let Some(anchor) = self.chevron() else {
            // The last icon is gone.
            self.panel = None;
            return;
        };
        if self.panel.is_some() {
            let (cell, pad) = (self.px(CELL), self.px(6.0));
            let count = shown.len() as i32;
            let columns = count.min(PANEL_COLUMNS);
            let rows = (count + columns - 1) / columns;
            let width = columns * cell + pad * 2;
            let left = ((anchor.left + anchor.right - width) / 2)
                .min(self.width - width - pad)
                .max(pad);
            let top = anchor.bottom + self.px(TIP_GAP);
            let cells = shown
                .iter()
                .zip(0..)
                .map(|(&index, n)| {
                    let x = left + pad + (n % columns) * cell;
                    let y = top + pad + (n / columns) * cell;
                    let rect = RECT {
                        left: x,
                        top: y,
                        right: x + cell,
                        bottom: y + cell,
                    };
                    (index, rect)
                })
                .collect();
            self.panel = Some(Panel {
                rect: RECT {
                    left,
                    top,
                    right: left + width,
                    bottom: top + rows * cell + pad * 2,
                },
                cells,
            });
        }
        // When folded, they are all "at" the arrow: their popups anchor there.
        tray::with_icons(|icons| {
            for icon in icons.iter_mut() {
                icon.rect = anchor;
            }
            for (index, rect) in self.panel.iter().flat_map(|p| &p.cells) {
                icons[*index].rect = *rect;
            }
            for icon in icons.iter_mut() {
                icon.rect.left += self.monitor.left;
                icon.rect.right += self.monitor.left;
                icon.rect.top += self.top;
                icon.rect.bottom += self.top;
            }
        });
    }

    fn open_panel(&mut self) {
        self.panel = Some(Panel::default());
        self.ghost = None;
        self.panel_motion = Motion::spring(0.0, 1.0, 380);
        self.frames = Some(Frames::start(self.hwnd));
        self.panel_foreground = unsafe { GetForegroundWindow() };
        // Discards clicks from before it opened.
        pressed_since_last_call();
        unsafe { SetTimer(Some(self.hwnd), TIMER_PANEL, PANEL_MS, None) };
        self.redraw();
    }

    fn close_panel(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_PANEL);
        }
        if let Some(panel) = &self.panel {
            let image = self.draw_panel(panel);
            self.ghost = image.map(|image| (image, panel.rect));
            let from = self.panel_motion.value().min(1.0);
            self.panel_motion = Motion::ease(from, 0.0, 160);
            self.frames = Some(Frames::start(self.hwnd));
        }
        if self.panel.take().is_some() {
            if matches!(self.hovered, Some(Kind::Icon(_))) {
                self.hovered = None;
            }
            self.redraw();
        }
    }

    /// Closes the panel on Escape, a click outside or another window
    /// activating.
    fn check_panel(&mut self) {
        let (clicked, escape) = pressed_since_last_call();
        let mut pt = POINT::default();
        let foreground = unsafe {
            let _ = GetCursorPos(&mut pt);
            GetForegroundWindow()
        };
        let (x, y) = (pt.x - self.monitor.left, pt.y - self.top);
        let inside = self.panel.as_ref().is_some_and(|p| contains(&p.rect, x, y))
            || self.chevron().is_some_and(|r| contains(&r, x, y));
        let switched = !foreground.is_invalid() && foreground != self.panel_foreground;
        if self.panel.is_none() || escape || switched || (clicked && !inside) {
            self.close_panel();
        }
    }

    fn tooltip_text(&self, kind: Kind) -> String {
        match kind {
            Kind::Item(Module::Clock) => self.info.date.clone(),
            Kind::Item(Module::Power) => "Bloquear, suspender o apagar".to_string(),
            Kind::Item(Module::Media) if player::is_open() => String::new(),
            Kind::Item(Module::Media) => self.track.as_ref().map_or(String::new(), |t| {
                let mut parts = vec![t.title.as_str()];
                parts.extend(Some(t.artist.as_str()).filter(|a| !a.is_empty()));
                parts.extend((!t.playing).then_some("En pausa"));
                let room = self.width - self.px(8.0) * 4;
                ellipsize(&parts.join("  ·  "), |s| {
                    self.text
                        .as_ref()
                        .is_none_or(|r| r.measure(Font::Text, s).0 <= room)
                })
            }),
            Kind::Item(Module::Tray) if self.panel.is_some() => String::new(),
            Kind::Item(Module::Tray) => "Aplicaciones en segundo plano".to_string(),
            Kind::Icon(index) => tray::with_icons(|icons| {
                // Some apps use several lines; there is room for one here.
                icons
                    .get(index)
                    .map(|i| i.tip.lines().collect::<Vec<_>>().join(" · "))
                    .unwrap_or_default()
            }),
            Kind::Item(Module::Status) => {
                let parts = [self.network_text(), self.volume_text(), self.battery_text()];
                let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
                parts.join("  ·  ")
            }
            Kind::Item(Module::Network) => self.network_text(),
            Kind::Item(Module::Volume) => self.volume_text(),
            Kind::Item(Module::Battery) => self.battery_text(),
            Kind::Item(Module::Start) => "Inicio".to_string(),
            Kind::Item(Module::Search) => "Buscar".to_string(),
            Kind::Item(Module::Previous) => "Canción anterior".to_string(),
            Kind::Item(Module::Next) => "Canción siguiente".to_string(),
            Kind::Item(Module::Cpu) => "Uso del procesador".to_string(),
            Kind::Item(Module::Memory) => "Memoria en uso".to_string(),
            Kind::Item(Module::Desktop) => "Mostrar escritorio".to_string(),
            Kind::Item(Module::Settings) => "Ajustes del dock".to_string(),
            Kind::Item(Module::Window) => String::new(),
        }
    }

    fn network_text(&self) -> String {
        let net = &self.info.network;
        match (&net.name, net.internet) {
            (None, _) => "Sin conexión".to_string(),
            (Some(name), true) => name.clone(),
            (Some(name), false) => format!("{name} (sin Internet)"),
        }
    }

    fn volume_text(&self) -> String {
        match self.info.volume {
            None => String::new(),
            Some(v) if v.muted => "Silenciado".to_string(),
            Some(v) => format!("Volumen {}%", v.percent),
        }
    }

    fn battery_text(&self) -> String {
        let Some(b) = self.info.battery else {
            return String::new();
        };
        match b.minutes_left {
            _ if b.plugged => format!("Batería {}%, enchufada", b.percent),
            Some(m) => format!("Batería {}%, {} h {:02} min", b.percent, m / 60, m % 60),
            None => format!("Batería {}%", b.percent),
        }
    }

    /// The button under the mouse, which is where the highlight goes.
    fn highlight_target(&self) -> Option<Spot> {
        let kind = self.hovered?;
        if kind == Kind::Item(Module::Media) && player::is_active(self.hwnd) {
            return None;
        }
        if let Kind::Icon(index) = kind {
            let mut cells = self.panel.iter().flat_map(|p| &p.cells);
            return cells
                .find(|(i, _)| *i == index)
                .map(|(_, r)| Spot::new(true, r));
        }
        let seg = self.segments.iter().find(|s| s.kind == kind)?;
        let inset = self.px(3.0);
        let rect = RECT {
            left: seg.left,
            top: self.gap() + inset,
            right: seg.right,
            bottom: self.bar_bottom() - inset,
        };
        Some(Spot::new(false, &rect))
    }

    /// Advances the highlight one frame, and arms or kills its timer as needed.
    fn step_highlight(&mut self) {
        let (next, moving) = Highlight::step(self.highlight, self.highlight_target());
        self.highlight = next;
        if moving != self.animating {
            self.animating = moving;
            unsafe {
                if moving {
                    SetTimer(Some(self.hwnd), TIMER_ANIM, ANIM_MS, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ANIM);
                }
            }
        }
    }

    fn redraw(&mut self) {
        self.build_segments();
        self.build_panel();
        if !self.animating {
            // When still, it follows the button if it moved or changed width.
            self.highlight = self
                .highlight_target()
                .map(|spot| Highlight { spot, opacity: 1.0 });
        } else if self.panel.is_none() {
            self.highlight = self.highlight.filter(|h| !h.spot.in_panel);
        }
        self.ensure_surface();

        let (bar_top, bar_bottom) = (self.gap(), self.bar_bottom());
        let mid = (bar_top + bar_bottom) / 2;
        let (color, shapes, round) = (self.color(), self.shapes(), self.radius());
        let (full, scale) = (self.config.topbar_style == TopbarStyle::Full, self.scale);
        let (ink, faded, borders) = (self.ink(), self.faded(), self.config.borders);
        let pad = self.px(8.0);
        let cover_px = self.px(COVER);
        let (glyph_gap, inset, radius) = (self.px(GLYPH_GAP), self.px(3.0), 6.0 * self.scale);
        let tip = self
            .hovered
            .filter(|_| self.tooltip)
            .map(|kind| (kind, self.tooltip_text(kind)))
            .filter(|(_, text)| !text.is_empty());
        let (tip_gap, tip_h) = (self.px(TIP_GAP) / 2, self.px(TIP_H));
        let highlight = self.highlight;
        let panel = match (&self.panel, &self.ghost) {
            (Some(panel), _) => self.draw_panel(panel).map(|image| (image, panel.rect)),
            (None, ghost) => ghost.clone(),
        };
        let panel_shown = self.panel_motion.value();
        let Some(text) = &self.text else {
            return;
        };
        let pixmap = &mut self.pixmap;

        pixmap.fill(Color::TRANSPARENT);
        for shape in &shapes {
            let Some(rect) = to_rect(shape) else {
                continue;
            };
            if full {
                fill_rect(pixmap, rect, color);
                let line = Rect::from_ltrb(
                    rect.left(),
                    rect.bottom() - 1.0,
                    rect.right(),
                    rect.bottom(),
                );
                if let Some(line) = line.filter(|_| borders) {
                    fill_rect(pixmap, line, Color::from_rgba8(255, 255, 255, 28));
                }
                continue;
            }
            // The buttons can still be reached from the very edge.
            if let Some(gap) = Rect::from_ltrb(rect.left(), 0.0, rect.right(), rect.top()) {
                fill_rect(pixmap, gap, Color::from_rgba8(0, 0, 0, 1));
            }
            fill_rounded(pixmap, rect, round as f32, color);
            if let Some(inner) = rect.inset(0.5, 0.5).filter(|_| borders) {
                let line = Color::from_rgba8(255, 255, 255, 28);
                stroke_rounded(pixmap, inner, round as f32, line, scale);
            }
        }

        if let Some(h) = highlight.filter(|h| !h.spot.in_panel) {
            h.draw(pixmap, radius);
        }
        let song_away = player::is_active(self.hwnd);
        for seg in &self.segments {
            if song_away && seg.kind == Kind::Item(Module::Media) {
                continue;
            }
            // With the panel open the arrow stays marked; what the highlight
            // already lightens is subtracted so they don't add up.
            if seg.kind == Kind::Item(Module::Tray)
                && self.panel.is_some()
                && let Some(rect) = to_rect(&RECT {
                    left: seg.left,
                    top: bar_top + inset,
                    right: seg.right,
                    bottom: bar_bottom - inset,
                })
            {
                let covered = highlight
                    .filter(|h| !h.spot.in_panel)
                    .map_or(0.0, |h| h.coverage(seg.left, seg.right));
                fill_rounded(pixmap, rect, radius, hover_color(1.0 - covered));
            }
            let mut x = seg.left + pad;
            for glyph in &seg.glyphs {
                let mut buf = [0; 4];
                let glyph = glyph.encode_utf8(&mut buf);
                text.draw(pixmap, Font::Icon, glyph, x, mid, ink);
                x += text.measure(Font::Icon, glyph).0 + glyph_gap;
            }
            let mut color = ink;
            if let (Kind::Item(Module::Media), Some(track)) = (seg.kind, &self.track) {
                if !track.playing {
                    color = faded;
                }
                if let Some(cover) = &track.cover {
                    let y = mid - cover.height() as i32 / 2;
                    draw_rounded(pixmap, cover, x, y, radius * 0.6);
                } else {
                    let w = text.measure(Font::Icon, NOTE).0;
                    text.draw(pixmap, Font::Icon, NOTE, x + (cover_px - w) / 2, mid, color);
                }
                x += cover_px + pad;
            }
            if !seg.text.is_empty() {
                text.draw(pixmap, Font::Text, &seg.text, x, mid, color);
            }
        }

        if let Some((image, r)) = panel {
            // It unfolds from the arrow.
            let k = lerp(0.8, 1.0, panel_shown);
            let x = (r.left + r.right) as f32 / 2.0 - image.width() as f32 * k / 2.0;
            let paint = PixmapPaint {
                opacity: panel_shown.clamp(0.0, 1.0),
                quality: if k == 1.0 {
                    FilterQuality::Nearest
                } else {
                    FilterQuality::Bilinear
                },
                ..Default::default()
            };
            let place = Transform::from_row(k, 0.0, 0.0, k, x, r.top as f32);
            pixmap.draw_pixmap(0, 0, image.as_ref(), &paint, place, None);
        }

        if let Some((kind, label)) = tip {
            // Below the bar or, if open, below the panel: never covers it.
            let top = self.panel.as_ref().map_or(bar_bottom, |p| p.rect.bottom) + tip_gap;
            let center = match kind {
                Kind::Icon(index) => self
                    .panel
                    .iter()
                    .flat_map(|p| &p.cells)
                    .find(|(i, _)| *i == index)
                    .map(|(_, r)| (r.left + r.right) / 2),
                _ => self
                    .segments
                    .iter()
                    .find(|s| s.kind == kind)
                    .map(|s| (s.left + s.right) / 2),
            };
            if let Some(center) = center {
                let w = text.measure(Font::Text, &label).0 + pad * 2;
                let x = (center - w / 2).min(self.width - w - pad).max(pad / 2);
                if let Some(rect) = Rect::from_xywh(x as f32, top as f32, w as f32, tip_h as f32) {
                    fill_rounded(pixmap, rect, radius, Color::from_rgba8(32, 32, 38, 255));
                }
                text.draw(pixmap, Font::Text, &label, x + pad, top + tip_h / 2, WHITE);
            }
        }

        if let Some(area) = self.eq_rect().filter(|_| !song_away) {
            self.draw_equalizer(&area);
        }

        if let Some(dib) = &mut self.dib {
            dib.blit(&self.pixmap);
            dib.push_to(self.hwnd, self.monitor.left, self.top);
        }
        self.sync_backdrop();
    }

    /// The panel on its own, to be able to scale it.
    fn draw_panel(&self, panel: &Panel) -> Option<Pixmap> {
        let r = panel.rect;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut image = Pixmap::new(w.max(1) as u32, h.max(1) as u32)?;
        let radius = 6.0 * self.scale;
        // 1px border: the inner fill covers the rest.
        let whole = Rect::from_xywh(0.0, 0.0, w as f32, h as f32)?;
        let border = Color::from_rgba8(70, 70, 78, 255);
        fill_rounded(&mut image, whole, radius * 1.5, border);
        if let Some(inner) = whole.inset(1.0, 1.0) {
            let back = Color::from_rgba8(32, 32, 38, 255);
            fill_rounded(&mut image, inner, radius * 1.5, back);
        }
        if let Some(mut h) = self.highlight.filter(|h| h.spot.in_panel) {
            let origin = [r.left, r.top, r.left, r.top];
            for (edge, by) in h.spot.edges.iter_mut().zip(origin) {
                *edge -= by as f32;
            }
            h.draw(&mut image, radius);
        }
        let icon = self.px(ICON);
        for (index, cell) in &panel.cells {
            let x = (cell.left + cell.right - icon) / 2 - r.left;
            let y = (cell.top + cell.bottom - icon) / 2 - r.top;
            tray::with_icons(|icons| {
                let Some(source) = icons.get(*index).and_then(|i| i.icon.as_ref()) else {
                    return;
                };
                let k = icon as f32 / source.width() as f32;
                image.draw_pixmap(
                    0,
                    0,
                    source.as_ref(),
                    &PixmapPaint {
                        quality: FilterQuality::Bicubic,
                        ..Default::default()
                    },
                    Transform::from_row(k, 0.0, 0.0, k, x as f32, y as f32),
                    None,
                );
            });
        }
        Some(image)
    }

    /// Moves the background effect to where the bar is now.
    fn sync_backdrop(&mut self) {
        let mut shapes = self.shapes();
        if self.fullscreen || self.game.is_some() {
            shapes.clear();
        }
        for shape in &mut shapes {
            shape.left += self.monitor.left;
            shape.right += self.monitor.left;
            shape.top += self.top;
            shape.bottom += self.top;
        }
        let rounded = self.radius() > 0;
        self.backdrop.update(
            self.hwnd,
            &self.monitor,
            self.config.topbar_effect,
            &shapes,
            rounded,
        );
    }

    /// Rereads the state and repaints only if something visible changed.
    fn refresh(&mut self) {
        let info = self.sampler.sample(&self.config);
        if info != self.info {
            self.info = info;
            self.redraw();
        }
    }

    // --- mouse -------------------------------------------------------------

    fn hit(&self, lparam: LPARAM) -> Option<Kind> {
        let (x, y) = unpack_point(lparam);
        if y >= self.bar_bottom() {
            return self
                .panel
                .iter()
                .flat_map(|p| &p.cells)
                .find(|(_, r)| contains(r, x, y))
                .map(|(index, _)| Kind::Icon(*index));
        }
        self.segments
            .iter()
            .find(|s| (s.left..s.right).contains(&x))
            .map(|s| s.kind)
    }

    fn set_hovered(&mut self, hovered: Option<Kind>) {
        if hovered == self.hovered {
            return;
        }
        self.hovered = hovered;
        self.hide_tooltip();
        if hovered.is_some() {
            unsafe {
                SetTimer(
                    Some(self.hwnd),
                    TIMER_TOOLTIP,
                    self.config.tooltip_delay().max(1),
                    None,
                )
            };
        }
        self.step_highlight();
        self.redraw();
    }

    fn hide_tooltip(&mut self) {
        self.tooltip = false;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_TOOLTIP);
        }
    }

    fn on_click(&mut self, module: Module) {
        match module {
            Module::Tray if self.panel.is_some() => self.close_panel(),
            Module::Tray => self.open_panel(),
            Module::Clock => press_win_and(Some(b'N')),
            Module::Status | Module::Network | Module::Volume | Module::Battery => {
                press_win_and(Some(b'A'));
            }
            Module::Start => press_win_and(None),
            Module::Search => press_win_and(Some(b'S')),
            Module::Media => {
                let segment = self.segments.iter().find(|s| s.kind == Kind::Item(module));
                if let Some(s) = segment {
                    let inset = self.px(3.0);
                    let anchor = RECT {
                        left: self.monitor.left + s.left,
                        top: self.top + self.gap() + inset,
                        right: self.monitor.left + s.right,
                        bottom: self.top + self.bar_bottom() - inset,
                    };
                    let dpi = (self.scale * 96.0).round() as u32;
                    player::toggle(self.hwnd, anchor, dpi, self.config.text_scale());
                    // The song leaves the bar.
                    self.redraw();
                }
            }
            Module::Previous => media::previous(),
            Module::Next => media::next(),
            Module::Desktop => crate::shell::toggle_desktop(),
            // Posted: opening it here would use the topbar again.
            Module::Settings => unsafe {
                let _ = PostMessageW(
                    Some(self.dock),
                    crate::window::WM_APP_TRAYICON,
                    WPARAM(0),
                    LPARAM(WM_LBUTTONUP as isize),
                );
            },
            // Handled apart: it needs the press too.
            Module::Power | Module::Window | Module::Cpu | Module::Memory => {}
        }
    }

    fn on_button(&mut self, msg: u32, lparam: LPARAM) {
        self.hide_tooltip();
        self.redraw();
        let in_bar = unpack_point(lparam).1 < self.bar_bottom();
        let hit = self.hit(lparam);
        // The click that closes the menu is pressed on it but may be released
        // here: without this it would open it again.
        let power_down = std::mem::replace(
            &mut self.power_down,
            hit == Some(Kind::Item(Module::Power))
                && matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK),
        );
        match (hit, msg) {
            (Some(Kind::Icon(index)), _) => tray::send_mouse(index, msg),
            (_, WM_RBUTTONUP) if in_bar => unsafe {
                let _ = PostMessageW(
                    Some(self.dock),
                    crate::window::WM_APP_MENU,
                    WPARAM(0),
                    LPARAM(0),
                );
            },
            (Some(Kind::Item(Module::Power)), WM_LBUTTONUP) if power_down => unsafe {
                let _ = PostMessageW(
                    Some(self.dock),
                    crate::window::WM_APP_POWER,
                    WPARAM(0),
                    LPARAM(0),
                );
            },
            (Some(Kind::Item(module)), WM_LBUTTONUP) => self.on_click(module),
            (Some(Kind::Item(Module::Media)), WM_MBUTTONUP) => media::toggle_play(),
            (Some(Kind::Item(Module::Status | Module::Volume)), WM_MBUTTONUP) => {
                self.sampler.toggle_mute();
                self.refresh();
            }
            _ => {}
        }
    }
}

/// Room left for the title of the song, which is in `zone`, without any zone
/// touching another. `widths` are those of the zones without the title.
fn title_room(width: i32, widths: &[i32], zone: usize, pad: i32) -> i32 {
    let [left, center, right] = [widths[0], widths[1], widths[2]];
    if zone == 1 {
        // It grows to both sides: the busiest one is what limits it.
        return width - (left.max(right) + pad) * 2 - center;
    }
    if center == 0 {
        return width - left - right - pad;
    }
    (width - center) / 2 - pad - widths[zone]
}

/// Trims `text` with an ellipsis until `fits` accepts it.
pub fn ellipsize(text: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return text.to_string();
    }
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let cut = |n: usize| format!("{}…", text[..ends[n]].trim_end());
    let keep = ends.partition_point(|&end| fits(&format!("{}…", text[..end].trim_end())));
    cut(keep.saturating_sub(1))
}

/// `(mouse button, Escape)` pressed since the previous call, even if already
/// released.
pub fn pressed_since_last_call() -> (bool, bool) {
    let pressed = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0 as i32) != 0 };
    // No short-circuiting: all of them must be queried to clear their state.
    let clicked = pressed(VK_LBUTTON) | pressed(VK_RBUTTON) | pressed(VK_MBUTTON);
    (clicked, pressed(VK_ESCAPE))
}

/// Win+N opens the calendar and notifications; Win+A, quick settings: the same
/// panels the taskbar opened.
/// `None` presses the Windows key alone: the Start menu.
fn press_win_and(key: Option<u8>) {
    let input = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let keys: Vec<VIRTUAL_KEY> = std::iter::once(VK_LWIN)
        .chain(key.map(|k| VIRTUAL_KEY(k as u16)))
        .collect();
    let down = keys.iter().map(|&k| input(k, KEYBD_EVENT_FLAGS(0)));
    let up = keys.iter().rev().map(|&k| input(k, KEYEVENTF_KEYUP));
    let inputs: Vec<INPUT> = down.chain(up).collect();
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

// ---------------------------------------------------------------------------
// WndProc
// ---------------------------------------------------------------------------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Topbar;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let bar = &mut *ptr;
        match msg {
            WM_MOUSEMOVE => {
                if !bar.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    bar.tracking = TrackMouseEvent(&mut tme).is_ok();
                }
                let hit = bar.hit(lparam);
                bar.set_hovered(hit);
            }
            WM_MOUSELEAVE => {
                bar.tracking = false;
                bar.set_hovered(None);
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP
            | WM_MBUTTONDOWN | WM_MBUTTONUP => bar.on_button(msg, lparam),
            WM_MOUSEWHEEL => {
                // Unlike the others, it carries screen coordinates.
                let (x, y) = unpack_point(lparam);
                let local = LPARAM(pack(x - bar.monitor.left, y - bar.top));
                if let Some(Kind::Item(Module::Status | Module::Volume)) = bar.hit(local) {
                    let notches = (wparam.0 >> 16) as u16 as i16 as f32 / 120.0;
                    bar.sampler.change_volume(notches * VOLUME_STEP);
                    // The percentage can only be read in the tooltip: show it
                    // now.
                    bar.tooltip = true;
                    bar.info = bar.sampler.sample(&bar.config);
                    bar.redraw();
                }
            }
            WM_TIMER => match wparam.0 {
                TIMER_TICK => {
                    bar.refresh();
                    if hwnd == lead() && tray::tick() {
                        each(Topbar::redraw);
                    }
                }
                TIMER_PANEL => bar.check_panel(),
                TIMER_ANIM => {
                    bar.step_highlight();
                    bar.redraw();
                }
                TIMER_TRAY => {
                    let _ = KillTimer(Some(hwnd), TIMER_TRAY);
                    if tray::take_changed() {
                        each(Topbar::redraw);
                    }
                }
                TIMER_TOOLTIP => {
                    let _ = KillTimer(Some(hwnd), TIMER_TOOLTIP);
                    bar.tooltip = bar.hovered.is_some();
                    bar.redraw();
                }
                _ => {}
            },
            WM_APP_APPBAR => match wparam.0 as u32 {
                ABN_FULLSCREENAPP => {
                    bar.fullscreen = lparam.0 != 0;
                    if bar.fullscreen {
                        bar.drop_card();
                    }
                    bar.set_z();
                    bar.sync_backdrop();
                    bar.sync_equalizer();
                }
                ABN_POSCHANGED => bar.relayout(),
                _ => {}
            },
            WM_APP_MEDIA => {
                let track = media::current();
                player::update(track.as_ref());
                each(|bar| {
                    bar.track.clone_from(&track);
                    bar.sync_equalizer();
                    bar.redraw();
                });
            }
            WM_APP_FRAME => {
                if let Some(frames) = &bar.frames {
                    frames.next();
                }
                if bar.panel_motion.done() {
                    bar.frames = None;
                    bar.ghost = None;
                }
                bar.redraw();
            }
            WM_APP_LEVELS => each(Topbar::animate_equalizer),
            WM_APP_REREGISTER => {
                bar.registered = appbar::add(hwnd, ABE_TOP);
                bar.relayout();
                if hwnd == lead() {
                    tray::start();
                }
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE => bar.relayout(),
            WM_DESTROY => {
                if bar.registered {
                    appbar::remove(hwnd);
                }
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                // SAFETY: it came from `Box::into_raw` in `open`, and with
                // `GWLP_USERDATA` zeroed nobody else can reach it.
                drop(Box::from_raw(ptr));
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        LRESULT(0)
    }
}

/// The new Explorer knows neither our appbar nor the icons.
pub fn explorer_restarted() {
    for hwnd in BARS.with_borrow(Vec::clone) {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_REREGISTER, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ellipsize, title_room};

    #[test]
    fn the_title_never_pushes_other_zones() {
        assert_eq!(title_room(1000, &[0, 100, 200], 1, 10), 480);
        assert_eq!(title_room(1000, &[100, 0, 200], 0, 10), 690);
        assert_eq!(title_room(1000, &[100, 300, 200], 0, 10), 240);
        assert!(title_room(300, &[0, 100, 200], 1, 10) < 0);
    }

    #[test]
    fn long_titles_are_cut() {
        let fits = |s: &str| s.chars().count() <= 6;
        assert_eq!(ellipsize("Corto", fits), "Corto");
        assert_eq!(ellipsize("Canción larga", fits), "Canci…");
        assert_eq!(ellipsize("日本語の歌です!", fits), "日本語の歌…");
        assert_eq!(ellipsize("Nada", |_| false), "…");
    }
}
