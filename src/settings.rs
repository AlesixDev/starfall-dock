//! Settings window: every change is applied to the bars as it is made.

use std::cell::Cell;

use tiny_skia::{Color, Pixmap, Rect};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, EndPaint, InvalidateRect, PAINTSTRUCT, SRCCOPY, ScreenToClient,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_DOWN,
    VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, HTCAPTION, HTCLIENT, IDC_ARROW, LoadCursorW, RegisterClassW, SW_SHOW,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, WM_CAPTURECHANGED, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use crate::config::{self, Config, Module, ZONES};
use crate::highlight::hover_color;
use crate::render::{WHITE, fill_rounded};
use crate::text::{Font, TextRenderer};
use crate::util::unpack_point;
use crate::window::DibSection;

const WIDTH: f32 = 380.0;
const PAD: f32 = 18.0;
const HEADER_H: f32 = 44.0;
const TABS_H: f32 = 40.0;
const CHOICE_H: f32 = 72.0;
const SLIDER_H: f32 = 54.0;
const TOGGLE_H: f32 = 36.0;
/// Buttons of a `Place` row: order, and then zone.
const PLACES: [&str; 6] = ["‹", "›", "Izq.", "Centro", "Der.", "No"];
const PLACE_WIDTHS: [f32; 6] = [24.0, 24.0, 44.0, 58.0, 44.0, 36.0];
const CLOSE: &str = "\u{E8BB}";
const DIMMED: [u8; 3] = [150, 150, 158];

enum Row {
    Slider {
        label: &'static str,
        key: &'static str,
        unit: &'static str,
        min: u32,
        max: u32,
        step: u32,
        field: fn(&mut Config) -> &mut u32,
    },
    Toggle {
        label: &'static str,
        key: &'static str,
        field: fn(&mut Config) -> &mut bool,
    },
    Choice {
        label: &'static str,
        key: &'static str,
        /// Label and value in the config.
        options: &'static [(&'static str, &'static str)],
    },
    Colors {
        label: &'static str,
        key: &'static str,
        options: &'static [&'static str],
    },
    /// Zone and order of something in the top bar.
    Place { label: &'static str, module: Module },
    /// Lives in the registry rather than in the config.
    Autostart,
}

static TABS: [(&str, &[Row]); 5] = [
    (
        "Dock",
        &[
            Row::Slider {
                label: "Tamaño de los iconos",
                key: "icon_size",
                unit: " px",
                min: 24,
                max: 96,
                step: 4,
                field: |c| &mut c.icon_size,
            },
            Row::Slider {
                label: "Separación del borde",
                key: "dock_margin",
                unit: " px",
                min: 0,
                max: 60,
                step: 2,
                field: |c| &mut c.dock_margin,
            },
            Row::Slider {
                label: "Opacidad del fondo",
                key: "dock_opacity",
                unit: " %",
                min: 0,
                max: 100,
                step: 1,
                field: |c| &mut c.dock_opacity,
            },
            Row::Toggle {
                label: "Ocultar automáticamente",
                key: "autohide",
                field: |c| &mut c.autohide,
            },
            Row::Toggle {
                label: "Reservar su espacio en la pantalla",
                key: "reserve_space",
                field: |c| &mut c.reserve_space,
            },
            Row::Toggle {
                label: "Papelera de reciclaje",
                key: "show_trash",
                field: |c| &mut c.show_trash,
            },
            Row::Toggle {
                label: "Botón Mostrar escritorio",
                key: "show_desktop",
                field: |c| &mut c.show_desktop,
            },
        ],
    ),
    (
        "Barra",
        &[
            Row::Toggle {
                label: "Mostrar la barra superior",
                key: "show_topbar",
                field: |c| &mut c.show_topbar,
            },
            Row::Choice {
                label: "Forma",
                key: "topbar_style",
                options: &[
                    ("Completa", "full"),
                    ("Flotante", "floating"),
                    ("Bloques", "islands"),
                ],
            },
            Row::Slider {
                label: "Altura",
                key: "topbar_height",
                unit: " px",
                min: 24,
                max: 48,
                step: 2,
                field: |c| &mut c.topbar_height,
            },
            Row::Slider {
                label: "Opacidad del fondo",
                key: "topbar_opacity",
                unit: " %",
                min: 0,
                max: 100,
                step: 1,
                field: |c| &mut c.topbar_opacity,
            },
        ],
    ),
    (
        "Elementos",
        &[
            Row::Place {
                label: "Canción",
                module: Module::Media,
            },
            Row::Place {
                label: "Bandeja",
                module: Module::Tray,
            },
            Row::Place {
                label: "Estado",
                module: Module::Status,
            },
            Row::Place {
                label: "Reloj",
                module: Module::Clock,
            },
            Row::Place {
                label: "Apagar",
                module: Module::Power,
            },
            Row::Choice {
                label: "Fecha del reloj",
                key: "clock_date",
                options: &[
                    ("Texto", "ddd d MMM"),
                    ("Números", "dd/MM"),
                    ("Sin fecha", ""),
                ],
            },
            Row::Toggle {
                label: "Mostrar los segundos",
                key: "clock_seconds",
                field: |c| &mut c.clock_seconds,
            },
        ],
    ),
    (
        "Fondo",
        &[
            Row::Choice {
                label: "Efecto",
                key: "effect",
                options: &[
                    ("Ninguno", "none"),
                    ("Desenfoque", "blur"),
                    ("Acrílico", "acrylic"),
                ],
            },
            Row::Colors {
                label: "Color",
                key: "color",
                options: &[
                    "#18181c", "#000000", "#3a3a40", "#14284a", "#2e1a4a", "#12382a", "#4a1820",
                    "#4a2f14",
                ],
            },
        ],
    ),
    (
        "Windows",
        &[
            Row::Toggle {
                label: "Ocultar la barra de tareas",
                key: "hide_taskbar",
                field: |c| &mut c.hide_taskbar,
            },
            Row::Autostart,
        ],
    ),
];

impl Row {
    fn height(&self) -> f32 {
        match self {
            Row::Choice { .. } | Row::Colors { .. } => CHOICE_H,
            Row::Slider { .. } => SLIDER_H,
            Row::Toggle { .. } | Row::Place { .. } | Row::Autostart => TOGGLE_H,
        }
    }

    /// Key and values of the rows with several options.
    fn options(&self) -> Option<(&'static str, Vec<&'static str>)> {
        match self {
            Row::Choice { key, options, .. } => {
                Some((key, options.iter().map(|(_, value)| *value).collect()))
            }
            Row::Colors { key, options, .. } => Some((key, options.to_vec())),
            _ => None,
        }
    }

    /// With auto-hide on no space is ever reserved.
    fn enabled(&self, config: &Config) -> bool {
        match self {
            Row::Toggle { key, .. } => *key != "reserve_space" || !config.autohide,
            _ => true,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Close,
    Tab(usize),
    Row(usize),
}

struct Settings {
    hwnd: HWND,
    /// Dock window, which owns the config.
    dock: HWND,
    scale: f32,
    width: i32,
    height: i32,
    tab: usize,
    /// Of the rows of the open tab.
    rects: Vec<RECT>,
    pixmap: Pixmap,
    dib: DibSection,
    text: TextRenderer,
    acrylic: bool,
    /// Under the mouse, or chosen with the arrow keys.
    active: Option<Spot>,
    /// Slider being dragged.
    dragging: Option<usize>,
}

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
}

/// Opens the window, or brings it to the front if it already was.
pub fn open(dock: HWND) {
    let current = WINDOW.get();
    if !current.is_invalid() {
        unsafe {
            let _ = SetForegroundWindow(current);
        }
        return;
    }
    let Some(mut settings) = Settings::new(dock) else {
        return;
    };
    let screen = crate::appbar::monitor_rect();
    unsafe {
        let class = w!("StarfallSettingsWindow");
        let wc = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        // Fails from the second time on: the class already exists.
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("starfall-settings"),
            WS_POPUP,
            (screen.left + screen.right - settings.width) / 2,
            (screen.top + screen.bottom - settings.height) / 2,
            settings.width,
            settings.height,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        settings.hwnd = hwnd;
        settings.acrylic = crate::menu::decorate(hwnd);
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            Box::into_raw(Box::new(settings)) as isize,
        );
        WINDOW.set(hwnd);
        // The dock must be in view to see what changes.
        crate::window::set_pinned(dock, true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn close() {
    let hwnd = WINDOW.replace(HWND::default());
    if !hwnd.is_invalid() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// The config changed from elsewhere: the menu or the file.
pub fn refresh() {
    let hwnd = WINDOW.get();
    if !hwnd.is_invalid() {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

fn contains(r: &RECT, x: i32, y: i32) -> bool {
    (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
}

/// Value of a slider for a position from 0 to 1.
fn value_at(t: f32, min: u32, max: u32, step: u32) -> u32 {
    let steps = (t.clamp(0.0, 1.0) * (max - min) as f32 / step as f32).round() as u32;
    (min + steps * step).min(max)
}

fn row_rects(rows: &[Row], scale: f32, width: i32) -> Vec<RECT> {
    let px = |logical: f32| (logical * scale).round() as i32;
    let mut y = px(HEADER_H) + px(TABS_H);
    rows.iter()
        .map(|row| {
            let top = y;
            y += px(row.height());
            RECT {
                left: 0,
                top,
                right: width,
                bottom: y,
            }
        })
        .collect()
}

impl Settings {
    fn new(dock: HWND) -> Option<Settings> {
        let dpi = crate::window::window_dpi(dock);
        let scale = dpi as f32 / 96.0;
        let px = |logical: f32| (logical * scale).round() as i32;
        let width = px(WIDTH);
        // The tallest tab sets the height: the window does not change size.
        let tallest = TABS
            .iter()
            .filter_map(|(_, rows)| Some(row_rects(rows, scale, width).last()?.bottom))
            .max()?;
        let height = tallest + px(PAD) / 2;
        Some(Settings {
            hwnd: HWND::default(),
            dock,
            scale,
            width,
            height,
            tab: 0,
            rects: row_rects(TABS[0].1, scale, width),
            pixmap: Pixmap::new(width as u32, height as u32)?,
            dib: DibSection::new(width, height, dpi)?,
            text: TextRenderer::new(width, px(TOGGLE_H), scale)?,
            acrylic: false,
            active: None,
            dragging: None,
        })
    }

    fn px(&self, logical: f32) -> i32 {
        (logical * self.scale).round() as i32
    }

    fn close_rect(&self) -> RECT {
        let side = self.px(HEADER_H);
        RECT {
            left: self.width - side,
            top: 0,
            right: self.width,
            bottom: side,
        }
    }

    fn rows(&self) -> &'static [Row] {
        TABS[self.tab].1
    }

    /// Column `index` of `count`, between the side margins.
    fn column(&self, index: usize, count: usize, top: i32, height: i32) -> RECT {
        let pad = self.px(PAD);
        let width = self.width - pad * 2;
        let at = |i: usize| pad + width * i as i32 / count as i32;
        RECT {
            left: at(index),
            top,
            right: at(index + 1),
            bottom: top + height,
        }
    }

    fn tab_rect(&self, index: usize) -> RECT {
        self.column(index, TABS.len(), self.px(HEADER_H), self.px(30.0))
    }

    fn option_rect(&self, row: usize, index: usize, count: usize) -> RECT {
        let top = self.rects[row].top + self.px(32.0);
        self.column(index, count, top, self.px(30.0))
    }

    fn place_rects(&self, row: usize) -> [RECT; 6] {
        let r = self.rects[row];
        let inset = self.px(4.0);
        let mut x = self.width - self.px(PAD) - self.px(PLACE_WIDTHS.iter().sum());
        PLACE_WIDTHS.map(|width| {
            let left = x;
            x += self.px(width);
            RECT {
                left,
                top: r.top + inset,
                right: x,
                bottom: r.bottom - inset,
            }
        })
    }

    /// One of the `PLACES` buttons.
    fn arrange(&self, module: Module, button: usize) {
        let Some(mut config) = crate::window::config(self.dock) else {
            return;
        };
        match button {
            0 => config.shift(module, -1),
            1 => config.shift(module, 1),
            _ => config.move_to(module, Some(button - 2).filter(|&zone| zone < ZONES.len())),
        }
        let zones = config.zones();
        crate::window::change_config(self.dock, config);
        for (key, zone) in ZONES.iter().zip(zones) {
            let names: toml_edit::Value = zone.iter().map(|m| m.name()).collect();
            config::save(key, names);
        }
    }

    fn open_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.rects = row_rects(self.rows(), self.scale, self.width);
        refresh();
    }

    fn hit(&self, x: i32, y: i32) -> Option<Spot> {
        if contains(&self.close_rect(), x, y) {
            return Some(Spot::Close);
        }
        if let Some(tab) = (0..TABS.len()).find(|&i| contains(&self.tab_rect(i), x, y)) {
            return Some(Spot::Tab(tab));
        }
        let config = crate::window::config(self.dock)?;
        let index = self.rects.iter().position(|r| contains(r, x, y))?;
        self.rows()[index]
            .enabled(&config)
            .then_some(Spot::Row(index))
    }

    // --- changes -----------------------------------------------------------

    fn set_slider(&self, index: usize, new: impl Fn(u32) -> u32) {
        let Some(mut config) = crate::window::config(self.dock) else {
            return;
        };
        if let Row::Slider { field, .. } = &self.rows()[index] {
            let value = field(&mut config);
            *value = new(*value);
            crate::window::change_config(self.dock, config);
        }
    }

    fn drag_to(&self, index: usize, x: i32) {
        if let Row::Slider { min, max, step, .. } = &self.rows()[index] {
            let pad = self.px(PAD) as f32;
            let t = (x as f32 - pad) / (self.width as f32 - pad * 2.0);
            self.set_slider(index, |_| value_at(t, *min, *max, *step));
        }
    }

    /// Writes the slider to the file. Not done while dragging.
    fn save_slider(&self, index: usize) {
        if let (Row::Slider { key, field, .. }, Some(mut config)) =
            (&self.rows()[index], crate::window::config(self.dock))
        {
            config::save(key, i64::from(*field(&mut config)));
        }
    }

    fn choose(&self, index: usize, value: &str) {
        let Some((key, _)) = self.rows()[index].options() else {
            return;
        };
        let next = crate::window::config(self.dock).and_then(|c| c.with(key, value.into()));
        if let Some(next) = next {
            crate::window::change_config(self.dock, next);
            config::save(key, value);
        }
    }

    /// Click on a row, or Enter with `x` as `None`.
    fn press_row(&self, index: usize, at: Option<(i32, i32)>) {
        if let (Row::Place { module, .. }, Some((x, y))) = (&self.rows()[index], at) {
            let rects = self.place_rects(index);
            if let Some(button) = rects.iter().position(|r| contains(r, x, y)) {
                self.arrange(*module, button);
            }
            return;
        }
        let Some((_, values)) = self.rows()[index].options() else {
            self.toggle(index);
            return;
        };
        let count = values.len();
        let option = at.and_then(|(x, y)| {
            (0..count).find(|&i| contains(&self.option_rect(index, i, count), x, y))
        });
        if let Some(option) = option {
            self.choose(index, values[option]);
        }
    }

    /// Previous or next option, from the keyboard.
    fn cycle(&self, index: usize, by: isize) {
        if let Row::Place { module, .. } = &self.rows()[index] {
            self.arrange(*module, usize::from(by > 0));
            return;
        }
        let (Some((key, values)), Some(config)) = (
            self.rows()[index].options(),
            crate::window::config(self.dock),
        ) else {
            return;
        };
        let current = config.text(key);
        let from = values.iter().position(|v| Some(*v) == current.as_deref());
        if let Some(next) = crate::menu::step(from, by, values.len(), |_| true) {
            self.choose(index, values[next]);
        }
    }

    fn toggle(&self, index: usize) {
        match &self.rows()[index] {
            Row::Toggle { key, field, .. } => {
                let Some(mut config) = crate::window::config(self.dock) else {
                    return;
                };
                let value = field(&mut config);
                *value = !*value;
                let value = *value;
                crate::window::change_config(self.dock, config);
                config::save(key, value);
            }
            Row::Autostart => {
                if let Err(e) = crate::autostart::set_enabled(!crate::autostart::is_enabled()) {
                    crate::util::dbg_log!("inicio con Windows: {e}");
                }
                refresh();
            }
            _ => {}
        }
    }

    // --- input -------------------------------------------------------------

    fn set_active(&mut self, active: Option<Spot>) {
        if active != self.active {
            self.active = active;
            refresh();
        }
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) {
        if let Some(index) = self.dragging {
            self.drag_to(index, x);
            return;
        }
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        unsafe {
            let _ = TrackMouseEvent(&mut tme);
        }
        self.set_active(self.hit(x, y));
    }

    fn on_press(&mut self, x: i32, y: i32) {
        if let Some(Spot::Row(index)) = self.hit(x, y)
            && matches!(self.rows()[index], Row::Slider { .. })
        {
            self.dragging = Some(index);
            unsafe { SetCapture(self.hwnd) };
            self.drag_to(index, x);
        }
    }

    fn end_drag(&mut self) -> bool {
        let dragged = self.dragging.take();
        if let Some(index) = dragged {
            self.save_slider(index);
        }
        dragged.is_some()
    }

    fn on_key(&mut self, key: VIRTUAL_KEY) {
        let row = match self.active {
            Some(Spot::Row(index)) => Some(index),
            _ => None,
        };
        match (key, row) {
            (VK_UP, _) => self.move_active(-1),
            (VK_DOWN, _) => self.move_active(1),
            (VK_TAB, _) => {
                self.active = None;
                self.open_tab((self.tab + 1) % TABS.len());
            }
            (VK_LEFT | VK_RIGHT, Some(index)) => {
                self.cycle(index, if key == VK_LEFT { -1 } else { 1 });
                if let Row::Slider { min, max, step, .. } = &self.rows()[index] {
                    self.set_slider(index, |v| {
                        let v = if key == VK_LEFT {
                            v.saturating_sub(*step)
                        } else {
                            v.saturating_add(*step)
                        };
                        v.clamp(*min, *max)
                    });
                    self.save_slider(index);
                }
            }
            (VK_SPACE | VK_RETURN, Some(index)) => self.press_row(index, None),
            _ => {}
        }
    }

    fn move_active(&mut self, by: isize) {
        let Some(config) = crate::window::config(self.dock) else {
            return;
        };
        let from = match self.active {
            Some(Spot::Row(index)) => Some(index),
            _ => None,
        };
        let next = crate::menu::step(from, by, self.rows().len(), |i| {
            self.rows()[i].enabled(&config)
        });
        self.set_active(next.map(Spot::Row));
    }

    // --- drawing -----------------------------------------------------------

    fn draw(&mut self) {
        let Some(mut config) = crate::window::config(self.dock) else {
            return;
        };
        let scale = self.scale;
        let pad = self.px(PAD);
        let (header, close) = (self.px(HEADER_H), self.close_rect());
        let (label_dy, track_dy) = (self.px(17.0), self.px(38.0));
        let (switch_w, switch_h) = (34.0 * scale, 18.0 * scale);
        let tabs: Vec<RECT> = (0..TABS.len()).map(|i| self.tab_rect(i)).collect();
        // Buttons of the rows with several options.
        let options: Vec<Vec<RECT>> = (self.rows().iter().enumerate())
            .map(|(i, row)| {
                let count = row.options().map_or(0, |(_, values)| values.len());
                (0..count).map(|n| self.option_rect(i, n, count)).collect()
            })
            .collect();
        let places: Vec<_> = (0..self.rows().len())
            .map(|i| self.place_rects(i))
            .collect();
        let rows = self.rows();
        let dark = Color::from_rgba8(24, 24, 28, 255);
        let (text, pixmap) = (&self.text, &mut self.pixmap);
        let white = |alpha| Color::from_rgba8(255, 255, 255, alpha);
        let solid = Color::from_rgba8(WHITE[0], WHITE[1], WHITE[2], 255);
        let fill = |pixmap: &mut Pixmap, l: f32, t: f32, w: f32, h: f32, r: f32, color| {
            if let Some(rect) = Rect::from_xywh(l, t, w, h) {
                fill_rounded(pixmap, rect, r, color);
            }
        };

        pixmap.fill(if self.acrylic {
            Color::TRANSPARENT
        } else {
            Color::from_rgba8(24, 24, 28, 255)
        });
        text.draw(pixmap, Font::Text, "Ajustes", pad, header / 2, WHITE);
        if self.active == Some(Spot::Close) {
            let inset = 7.0 * scale;
            let side = header as f32 - inset * 2.0;
            let left = close.left as f32 + inset;
            fill(
                pixmap,
                left,
                inset,
                side,
                side,
                5.0 * scale,
                hover_color(1.0),
            );
        }
        let glyph_x = (close.left + close.right - text.measure(Font::Icon, CLOSE).0) / 2;
        text.draw(pixmap, Font::Icon, CLOSE, glyph_x, header / 2, WHITE);

        let centered = |pixmap: &mut Pixmap, r: &RECT, label: &str, color| {
            let x = (r.left + r.right - text.measure(Font::Text, label).0) / 2;
            text.draw(pixmap, Font::Text, label, x, (r.top + r.bottom) / 2, color);
        };
        let button = |pixmap: &mut Pixmap, r: &RECT, color| {
            let (l, t) = (r.left as f32 + 2.0 * scale, r.top as f32);
            let (w, h) = (
                (r.right - r.left) as f32 - 4.0 * scale,
                (r.bottom - r.top) as f32,
            );
            fill(pixmap, l, t, w, h, 6.0 * scale, color);
        };
        for (i, ((label, _), r)) in TABS.iter().zip(&tabs).enumerate() {
            if i == self.tab {
                button(pixmap, r, white(40));
            } else if self.active == Some(Spot::Tab(i)) {
                button(pixmap, r, hover_color(0.6));
            }
            centered(pixmap, r, label, if i == self.tab { WHITE } else { DIMMED });
        }

        for (index, (row, r)) in rows.iter().zip(&self.rects).enumerate() {
            let enabled = row.enabled(&config);
            let color = if enabled { WHITE } else { DIMMED };
            let mid = (r.top + r.bottom) / 2;
            let right = self.width - pad;
            if enabled && self.active == Some(Spot::Row(index)) {
                let inset = pad as f32 / 2.0;
                let (w, h) = (self.width as f32 - inset * 2.0, (r.bottom - r.top) as f32);
                fill(
                    pixmap,
                    inset,
                    r.top as f32,
                    w,
                    h,
                    5.0 * scale,
                    hover_color(0.6),
                );
            }
            let (label, on) = match row {
                Row::Choice {
                    label,
                    key,
                    options: names,
                } => {
                    text.draw(pixmap, Font::Text, label, pad, r.top + label_dy, WHITE);
                    let current = config.text(key);
                    for ((name, value), r) in names.iter().zip(&options[index]) {
                        let on = current.as_deref() == Some(*value);
                        button(pixmap, r, if on { solid } else { white(24) });
                        centered(pixmap, r, name, if on { [24, 24, 28] } else { WHITE });
                    }
                    continue;
                }
                Row::Place { label, module } => {
                    let zone = config.zone_of(*module);
                    let color = if zone.is_some() { WHITE } else { DIMMED };
                    text.draw(pixmap, Font::Text, label, pad, mid, color);
                    for (i, (name, r)) in PLACES.iter().zip(&places[index]).enumerate() {
                        let on = i >= 2 && zone.unwrap_or(ZONES.len()) == i - 2;
                        button(pixmap, r, if on { solid } else { white(24) });
                        centered(pixmap, r, name, if on { [24, 24, 28] } else { WHITE });
                    }
                    continue;
                }
                Row::Colors {
                    label,
                    options: colors,
                    ..
                } => {
                    text.draw(pixmap, Font::Text, label, pad, r.top + label_dy, WHITE);
                    for (value, r) in colors.iter().zip(&options[index]) {
                        let [red, green, blue] = config::parse_color(value).unwrap_or_default();
                        let on = config.rgb() == [red, green, blue];
                        // A ring around the current one.
                        button(pixmap, r, if on { solid } else { white(60) });
                        let ring = (if on { 2.0 } else { 1.0 }) * scale;
                        let (l, t) = (r.left as f32 + 2.0 * scale + ring, r.top as f32 + ring);
                        let w = (r.right - r.left) as f32 - 4.0 * scale - ring * 2.0;
                        let h = (r.bottom - r.top) as f32 - ring * 2.0;
                        let color = Color::from_rgba8(red, green, blue, 255);
                        fill(pixmap, l, t, w, h, 6.0 * scale - ring, color);
                    }
                    continue;
                }
                Row::Slider {
                    label,
                    unit,
                    min,
                    max,
                    field,
                    ..
                } => {
                    let value = *field(&mut config);
                    let shown = format!("{value}{unit}");
                    let label_y = r.top + label_dy;
                    text.draw(pixmap, Font::Text, label, pad, label_y, WHITE);
                    let x = right - text.measure(Font::Text, &shown).0;
                    text.draw(pixmap, Font::Text, &shown, x, label_y, DIMMED);

                    let t = (value.clamp(*min, *max) - min) as f32 / (max - min) as f32;
                    let (left, width) = (pad as f32, (right - pad) as f32);
                    let y = (r.top + track_dy) as f32;
                    let (track, knob) = (4.0 * scale, 14.0 * scale);
                    let top = y - track / 2.0;
                    fill(pixmap, left, top, width, track, track / 2.0, white(50));
                    fill(pixmap, left, top, width * t, track, track / 2.0, solid);
                    let x = left + (width - knob) * t;
                    fill(pixmap, x, y - knob / 2.0, knob, knob, knob / 2.0, solid);
                    continue;
                }
                Row::Toggle { label, field, .. } => (*label, *field(&mut config)),
                Row::Autostart => ("Iniciar con Windows", crate::autostart::is_enabled()),
            };
            text.draw(pixmap, Font::Text, label, pad, mid, color);
            let (x, y) = (right as f32 - switch_w, mid as f32 - switch_h / 2.0);
            let on = on && enabled;
            let back = if on { solid } else { white(50) };
            fill(pixmap, x, y, switch_w, switch_h, switch_h / 2.0, back);
            let gap = 3.0 * scale;
            let knob = switch_h - gap * 2.0;
            let (x, color) = if on {
                (x + switch_w - knob - gap, dark)
            } else {
                (x + gap, white(if enabled { 220 } else { 90 }))
            };
            fill(pixmap, x, y + gap, knob, knob, knob / 2.0, color);
        }
        self.dib.blit(&self.pixmap);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Settings;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let settings = &mut *ptr;
        let (x, y) = unpack_point(lparam);
        match msg {
            WM_PAINT => {
                settings.draw();
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let (w, h) = (settings.width, settings.height);
                let _ = BitBlt(hdc, 0, 0, w, h, Some(settings.dib.hdc), 0, 0, SRCCOPY);
                let _ = EndPaint(hwnd, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            // The header moves the window.
            WM_NCHITTEST => {
                let mut pt = POINT { x, y };
                let _ = ScreenToClient(hwnd, &mut pt);
                let header = pt.y < settings.px(HEADER_H);
                let on_close = contains(&settings.close_rect(), pt.x, pt.y);
                let area = if header && !on_close {
                    HTCAPTION
                } else {
                    HTCLIENT
                };
                return LRESULT(area as isize);
            }
            WM_MOUSEMOVE => settings.on_mouse_move(x, y),
            WM_MOUSELEAVE => settings.set_active(None),
            WM_LBUTTONDOWN => settings.on_press(x, y),
            WM_LBUTTONUP => {
                if settings.end_drag() {
                    let _ = ReleaseCapture();
                    return LRESULT(0);
                }
                match settings.hit(x, y) {
                    // `settings` is gone afterwards.
                    Some(Spot::Close) => close(),
                    Some(Spot::Tab(tab)) => settings.open_tab(tab),
                    Some(Spot::Row(index)) => settings.press_row(index, Some((x, y))),
                    None => {}
                }
            }
            WM_CAPTURECHANGED => {
                settings.end_drag();
            }
            WM_KEYDOWN => match VIRTUAL_KEY(wparam.0 as u16) {
                VK_ESCAPE => close(),
                key => settings.on_key(key),
            },
            WM_NCDESTROY => {
                let dock = settings.dock;
                WINDOW.set(HWND::default());
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                // SAFETY: it came from `Box::into_raw` in `open`, and nobody
                // else can reach it anymore.
                drop(Box::from_raw(ptr));
                crate::window::set_pinned(dock, false);
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliders_snap_to_their_steps() {
        assert_eq!(value_at(-1.0, 24, 96, 4), 24);
        assert_eq!(value_at(0.5, 24, 96, 4), 60);
        assert_eq!(value_at(0.51, 24, 96, 4), 60);
        assert_eq!(value_at(2.0, 24, 96, 4), 96);
    }

    /// Otherwise the change would be written under a key nobody reads.
    #[test]
    fn every_row_matches_its_key() {
        for row in TABS.iter().flat_map(|(_, rows)| *rows) {
            if let Some((key, values)) = row.options() {
                for value in values {
                    let config = Config::default().with(key, value.into()).unwrap();
                    assert_eq!(config.text(key).as_deref(), Some(value));
                }
            }
            let mut config = Config::default();
            let (key, expected) = match row {
                Row::Slider { key, field, .. } => {
                    *field(&mut config) = 77;
                    (key, toml::Value::from(77))
                }
                Row::Toggle { key, field, .. } => {
                    let value = field(&mut config);
                    *value = !*value;
                    (key, toml::Value::from(*value))
                }
                _ => continue,
            };
            let table = toml::Table::try_from(&config).unwrap();
            assert_eq!(table.get(*key), Some(&expected), "{key}");
        }
    }
}
