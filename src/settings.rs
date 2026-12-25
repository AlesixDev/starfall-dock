//! Settings window: every change is applied to the bars as it is made.

use std::cell::Cell;

use tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Rect, Transform};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, EndPaint, InvalidateRect, PAINTSTRUCT, SRCCOPY, ScreenToClient,
    UpdateWindow,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_DOWN,
    VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, GetWindowRect, HTCAPTION, HTCLIENT, IDC_ARROW, LoadCursorW, RegisterClassW,
    SW_SHOW, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WM_CAPTURECHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use crate::anim::{Frames, Motion, WM_APP_FRAME, fade, lerp};
use crate::config::{self, Config, Module, ZONES};
use crate::highlight::hover_color;
use crate::render::{WHITE, fill_rounded};
use crate::text::{Font, TextRenderer};
use crate::util::unpack_point;
use crate::window::DibSection;

const WIDTH: f32 = 460.0;
const PAD: f32 = 18.0;
const HEADER_H: f32 = 44.0;
const TABS_H: f32 = 42.0;
const ROW_H: f32 = 34.0;
const ELEMENTS_H: f32 = 480.0;
/// Where the controls start; the labels go before.
const CONTROL_X: f32 = 190.0;
const VALUE_W: f32 = 54.0;
/// Pieces of the elements editor.
const CAPTION_H: f32 = 26.0;
const CHIP_H: f32 = 28.0;
const CHIP_GAP: f32 = 6.0;
const CLOSE: &str = "\u{E8BB}";
const OPEN_MS: u64 = 220;
const CLOSE_MS: u64 = 130;
const SLIDE_MS: u64 = 260;
const DIMMED: [u8; 3] = [150, 150, 158];
const DARK: [u8; 3] = [24, 24, 28];

static BACKGROUNDS: &[&str] = &[
    "#18181c", "#000000", "#3a3a40", "#14284a", "#2e1a4a", "#12382a", "#4a1820", "#4a2f14",
];
static INKS: &[&str] = &[
    "#ebebf0", "#ffffff", "#9fc5ff", "#c9b0ff", "#9be8c0", "#ffb3ba", "#ffd9a0", "#18181c",
];
static MONITORS: &[(&str, &str)] = &[
    ("Principal", "primary"),
    ("Secundaria", "secondary"),
    ("Todas", "all"),
];
static ZONE_NAMES: [&str; ZONES.len() + 1] = ["Izquierda", "Centro", "Derecha", "Sin usar"];

enum Row {
    Title(&'static str),
    Slider {
        label: &'static str,
        key: &'static str,
        unit: &'static str,
        min: u32,
        max: u32,
        step: u32,
        field: fn(&mut Config) -> &mut u32,
    },
    /// Hue, saturation or value of a color.
    Hsv {
        label: &'static str,
        key: &'static str,
        channel: usize,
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
    /// Editor of what the top bar shows.
    Elements,
    /// Lives in the registry rather than in the config.
    Autostart,
    Reset,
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
                label: "Aumento al pasar",
                key: "dock_zoom",
                unit: " %",
                min: 100,
                max: 200,
                step: 5,
                field: |c| &mut c.dock_zoom,
            },
            Row::Slider {
                label: "Espacio entre iconos",
                key: "dock_gap",
                unit: " px",
                min: 0,
                max: 24,
                step: 1,
                field: |c| &mut c.dock_gap,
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
                label: "Esquinas",
                key: "dock_radius",
                unit: " px",
                min: 0,
                max: 30,
                step: 1,
                field: |c| &mut c.dock_radius,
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
                label: "Separación del borde",
                key: "topbar_gap",
                unit: " px",
                min: 0,
                max: 24,
                step: 1,
                field: |c| &mut c.topbar_gap,
            },
            Row::Slider {
                label: "Esquinas",
                key: "topbar_radius",
                unit: " px",
                min: 0,
                max: 24,
                step: 1,
                field: |c| &mut c.topbar_radius,
            },
            Row::Slider {
                label: "Tamaño del texto",
                key: "topbar_text_size",
                unit: " %",
                min: 80,
                max: 140,
                step: 5,
                field: |c| &mut c.topbar_text_size,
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
                label: "Segundos en el reloj",
                key: "clock_seconds",
                field: |c| &mut c.clock_seconds,
            },
            Row::Toggle {
                label: "Porcentajes de volumen y batería",
                key: "topbar_percentages",
                field: |c| &mut c.topbar_percentages,
            },
        ],
    ),
    ("Elementos", &[Row::Elements]),
    (
        "Colores",
        &[
            Row::Title("Dock"),
            Row::Slider {
                label: "Opacidad",
                key: "dock_opacity",
                unit: " %",
                min: 0,
                max: 100,
                step: 1,
                field: |c| &mut c.dock_opacity,
            },
            Row::Choice {
                label: "Efecto",
                key: "dock_effect",
                options: &[
                    ("Ninguno", "none"),
                    ("Desenfoque", "blur"),
                    ("Acrílico", "acrylic"),
                ],
            },
            Row::Colors {
                label: "Color",
                key: "dock_color",
                options: BACKGROUNDS,
            },
            Row::Hsv {
                label: "Tono",
                key: "dock_color",
                channel: 0,
            },
            Row::Hsv {
                label: "Saturación",
                key: "dock_color",
                channel: 1,
            },
            Row::Hsv {
                label: "Brillo",
                key: "dock_color",
                channel: 2,
            },
            Row::Title("Barra superior"),
            Row::Slider {
                label: "Opacidad",
                key: "topbar_opacity",
                unit: " %",
                min: 0,
                max: 100,
                step: 1,
                field: |c| &mut c.topbar_opacity,
            },
            Row::Choice {
                label: "Efecto",
                key: "topbar_effect",
                options: &[
                    ("Ninguno", "none"),
                    ("Desenfoque", "blur"),
                    ("Acrílico", "acrylic"),
                ],
            },
            Row::Colors {
                label: "Color",
                key: "topbar_color",
                options: BACKGROUNDS,
            },
            Row::Hsv {
                label: "Tono",
                key: "topbar_color",
                channel: 0,
            },
            Row::Hsv {
                label: "Saturación",
                key: "topbar_color",
                channel: 1,
            },
            Row::Hsv {
                label: "Brillo",
                key: "topbar_color",
                channel: 2,
            },
            Row::Colors {
                label: "Texto e iconos",
                key: "text_color",
                options: INKS,
            },
            Row::Toggle {
                label: "Línea en los bordes",
                key: "borders",
                field: |c| &mut c.borders,
            },
        ],
    ),
    (
        "General",
        &[
            Row::Choice {
                label: "Pantalla del dock",
                key: "dock_monitor",
                options: MONITORS,
            },
            Row::Choice {
                label: "Pantalla de la barra",
                key: "topbar_monitor",
                options: MONITORS,
            },
            Row::Toggle {
                label: "Ocultar la barra de tareas",
                key: "hide_taskbar",
                field: |c| &mut c.hide_taskbar,
            },
            Row::Toggle {
                label: "Ocultar el dock y la barra en los juegos",
                key: "hide_in_games",
                field: |c| &mut c.hide_in_games,
            },
            Row::Autostart,
            Row::Toggle {
                label: "Animaciones",
                key: "animations",
                field: |c| &mut c.animations,
            },
            Row::Reset,
        ],
    ),
];

impl Row {
    fn height(&self) -> f32 {
        match self {
            Row::Elements => ELEMENTS_H,
            _ => ROW_H,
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

    fn enabled(&self, config: &Config) -> bool {
        match self {
            Row::Title(_) | Row::Elements => false,
            // With auto-hide on no space is ever reserved.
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
    Chip(Module),
}

#[derive(Clone, Copy)]
enum Drag {
    Slider(usize),
    Chip {
        module: Module,
        /// Where it was pressed and where it is now.
        from: (i32, i32),
        at: (i32, i32),
    },
}

struct Chip {
    module: Module,
    zone: usize,
    rect: RECT,
}

/// The elements editor, laid out for the current config.
struct Board {
    /// Caption included; the last one holds what is not shown.
    zones: Vec<RECT>,
    chips: Vec<Chip>,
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
    drag: Option<Drag>,
    /// Color being edited. Greys have no hue of their own: without this it
    /// would be lost on the way.
    hsv: [f32; 3],
    /// Reset was pressed once.
    confirm: bool,
    /// From hidden (0) to open (1).
    motion: Motion,
    closing: bool,
    /// Part of the content that is cut off, on the left and on top.
    offset: (i32, i32),
    /// Change of tab, from 0 to 1, and the tab it comes from.
    slide: Motion,
    from_tab: usize,
    /// Runs only while something moves.
    frames: Option<Frames>,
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
            let ptr = GetWindowLongPtrW(current, GWLP_USERDATA) as *mut Settings;
            // SAFETY: same thread and same pointer the `WndProc` uses.
            if let Some(settings) = ptr.as_mut() {
                settings.show(true);
            }
        }
        return;
    }
    let screen = crate::appbar::monitor_at_cursor();
    let Some(mut settings) = Settings::new(dock, &screen) else {
        return;
    };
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
        settings.frames = Some(Frames::start(hwnd));
        settings.frame();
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

/// Hue in degrees; saturation and value from 0 to 100.
fn to_hsv(rgb: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|c| c as f32 / 255.0);
    let max = r.max(g).max(b);
    let range = max - r.min(g).min(b);
    let hue = if range == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / range).rem_euclid(6.0)
    } else if max == g {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    let saturation = if max == 0.0 { 0.0 } else { range / max };
    [hue * 60.0, saturation * 100.0, max * 100.0]
}

fn to_rgb([hue, saturation, value]: [f32; 3]) -> [u8; 3] {
    let (s, v) = (saturation / 100.0, value / 100.0);
    [5.0, 3.0, 1.0].map(|n| {
        let k = (n + hue / 60.0) % 6.0;
        let c = v - v * s * k.min(4.0 - k).clamp(0.0, 1.0);
        (c * 255.0).round() as u8
    })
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
    fn new(dock: HWND, screen: &RECT) -> Option<Settings> {
        let dpi = crate::appbar::dpi_of(screen);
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
            text: TextRenderer::new(width, px(ROW_H), scale)?,
            acrylic: false,
            active: None,
            drag: None,
            hsv: [0.0; 3],
            confirm: false,
            motion: Motion::ease(0.0, 1.0, OPEN_MS),
            closing: false,
            offset: (0, 0),
            slide: Motion::ease(1.0, 1.0, 0),
            from_tab: 0,
            frames: None,
        })
    }

    fn px(&self, logical: f32) -> i32 {
        (logical * self.scale).round() as i32
    }

    fn config(&self) -> Option<Config> {
        crate::window::config(self.dock)
    }

    fn rows(&self) -> &'static [Row] {
        TABS[self.tab].1
    }

    // --- geometry ----------------------------------------------------------

    fn close_rect(&self) -> RECT {
        let side = self.px(HEADER_H);
        RECT {
            left: self.width - side,
            top: 0,
            right: self.width,
            bottom: side,
        }
    }

    fn tab_rect(&self, index: usize) -> RECT {
        let pad = self.px(PAD);
        let width = self.width - pad * 2;
        let at = |i: usize| pad + width * i as i32 / TABS.len() as i32;
        let top = self.px(HEADER_H);
        RECT {
            left: at(index),
            top,
            right: at(index + 1),
            bottom: top + self.px(30.0),
        }
    }

    fn option_rect(&self, row: usize, index: usize, count: usize) -> RECT {
        let (left, r) = (self.px(CONTROL_X), self.rects[row]);
        let width = self.width - self.px(PAD) - left;
        let at = |i: usize| left + width * i as i32 / count as i32;
        let inset = self.px(4.0);
        RECT {
            left: at(index),
            top: r.top + inset,
            right: at(index + 1),
            bottom: r.bottom - inset,
        }
    }

    /// Left and right ends of the sliders.
    fn track(&self) -> (i32, i32) {
        let right = self.width - self.px(PAD) - self.px(VALUE_W);
        (self.px(CONTROL_X), right)
    }

    fn board(&self, config: &Config) -> Option<Board> {
        let row = self
            .rows()
            .iter()
            .position(|r| matches!(r, Row::Elements))?;
        let (pad, gap) = (self.px(PAD), self.px(CHIP_GAP));
        let (caption, chip_h) = (self.px(CAPTION_H), self.px(CHIP_H));
        let mut lists = config.zones().to_vec();
        lists.push(config.unused());
        let mut y = self.rects[row].top;
        let (mut zones, mut chips) = (Vec::new(), Vec::new());
        for (zone, modules) in lists.into_iter().enumerate() {
            let top = y;
            y += caption;
            let mut x = pad + gap;
            for module in modules {
                let width = self.text.measure(Font::Text, module.label()).0 + self.px(20.0);
                if x + width > self.width - pad - gap && x > pad + gap {
                    x = pad + gap;
                    y += chip_h + gap;
                }
                let rect = RECT {
                    left: x,
                    top: y,
                    right: x + width,
                    bottom: y + chip_h,
                };
                chips.push(Chip { module, zone, rect });
                x += width + gap;
            }
            y += chip_h + gap;
            zones.push(RECT {
                left: pad,
                top,
                right: self.width - pad,
                bottom: y,
            });
            y += gap;
        }
        Some(Board { zones, chips })
    }

    fn hit(&self, x: i32, y: i32) -> Option<Spot> {
        if contains(&self.close_rect(), x, y) {
            return Some(Spot::Close);
        }
        if let Some(tab) = (0..TABS.len()).find(|&i| contains(&self.tab_rect(i), x, y)) {
            return Some(Spot::Tab(tab));
        }
        let config = self.config()?;
        if let Some(board) = self.board(&config) {
            let chip = board.chips.iter().find(|c| contains(&c.rect, x, y))?;
            return Some(Spot::Chip(chip.module));
        }
        let index = self.rects.iter().position(|r| contains(r, x, y))?;
        self.rows()[index]
            .enabled(&config)
            .then_some(Spot::Row(index))
    }

    // --- changes -----------------------------------------------------------

    /// Minimum, maximum, step, value and unit of the rows with a slider.
    fn slider(&self, row: &Row, config: &mut Config) -> Option<(u32, u32, u32, u32, &'static str)> {
        match row {
            Row::Slider {
                min,
                max,
                step,
                unit,
                field,
                ..
            } => Some((*min, *max, *step, *field(config), unit)),
            Row::Hsv { key, channel, .. } => {
                let value = self.hsv_of(config, key)[*channel].round() as u32;
                let (max, unit) = if *channel == 0 {
                    (359, "°")
                } else {
                    (100, " %")
                };
                Some((0, max, 1, value.min(max), unit))
            }
            _ => None,
        }
    }

    fn hsv_of(&self, config: &Config, key: &str) -> [f32; 3] {
        let rgb = config.color(key);
        if to_rgb(self.hsv) == rgb {
            self.hsv
        } else {
            to_hsv(rgb)
        }
    }

    fn set_slider(&mut self, index: usize, value: u32) {
        let Some(mut config) = self.config() else {
            return;
        };
        match &self.rows()[index] {
            Row::Slider { field, .. } => *field(&mut config) = value,
            Row::Hsv { key, channel, .. } => {
                self.hsv = self.hsv_of(&config, key);
                self.hsv[*channel] = value as f32;
                let [r, g, b] = to_rgb(self.hsv);
                let color = format!("#{r:02x}{g:02x}{b:02x}");
                if let Some(next) = config.with(key, color.into()) {
                    config = next;
                }
                // The color may be the same, with another hue.
                refresh();
            }
            _ => return,
        }
        crate::window::change_config(self.dock, config);
    }

    fn slide_to(&mut self, index: usize, x: i32) {
        let Some(mut config) = self.config() else {
            return;
        };
        if let Some((min, max, step, ..)) = self.slider(&self.rows()[index], &mut config) {
            let (left, right) = self.track();
            let t = (x - left) as f32 / (right - left) as f32;
            self.set_slider(index, value_at(t, min, max, step));
        }
    }

    /// Writes the slider to the file. Not done while dragging.
    fn save_slider(&self, index: usize) {
        let Some(mut config) = self.config() else {
            return;
        };
        match &self.rows()[index] {
            Row::Slider { key, field, .. } => config::save(key, i64::from(*field(&mut config))),
            Row::Hsv { key, .. } => config::save(key, config.text(key).unwrap_or_default()),
            _ => {}
        }
    }

    fn choose(&self, index: usize, value: &str) {
        let Some((key, _)) = self.rows()[index].options() else {
            return;
        };
        if let Some(next) = self.config().and_then(|c| c.with(key, value.into())) {
            crate::window::change_config(self.dock, next);
            config::save(key, value);
        }
    }

    /// Click on a row, or Enter with `at` as `None`.
    fn press_row(&mut self, index: usize, at: Option<(i32, i32)>) {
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
        let (Some((key, values)), Some(config)) = (self.rows()[index].options(), self.config())
        else {
            return;
        };
        let current = config.text(key);
        let from = values.iter().position(|v| Some(*v) == current.as_deref());
        if let Some(next) = crate::menu::step(from, by, values.len(), |_| true) {
            self.choose(index, values[next]);
        }
    }

    fn toggle(&mut self, index: usize) {
        match &self.rows()[index] {
            Row::Toggle { key, field, .. } => {
                let Some(mut config) = self.config() else {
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
            Row::Reset => {
                if std::mem::replace(&mut self.confirm, true) {
                    self.confirm = false;
                    crate::window::change_config(self.dock, Config::default());
                    config::reset();
                }
                refresh();
            }
            _ => {}
        }
    }

    /// Zone and position in it where a dragged element would land.
    fn target(&self, module: Module, (x, y): (i32, i32)) -> Option<(usize, usize)> {
        let board = self.board(&self.config()?)?;
        let zone = board.zones.iter().position(|r| y < r.bottom)?;
        let before = |r: &RECT| r.bottom < y || (r.top <= y && (r.left + r.right) / 2 < x);
        let index = (board.chips.iter())
            .filter(|c| c.zone == zone && c.module != module && before(&c.rect))
            .count();
        Some((zone, index))
    }

    fn drop_chip(&self, module: Module, at: (i32, i32)) {
        let (Some((zone, index)), Some(mut config)) = (self.target(module, at), self.config())
        else {
            refresh();
            return;
        };
        config.place(module, Some(zone).filter(|&z| z < ZONES.len()), index);
        let zones = config.zones();
        crate::window::change_config(self.dock, config);
        for (key, zone) in ZONES.iter().zip(zones) {
            let names: toml_edit::Value = zone.iter().map(|m| m.name()).collect();
            config::save(key, names);
        }
        refresh();
    }

    /// Opens or closes with an animation, also halfway through the opposite.
    fn show(&mut self, open: bool) {
        if open != self.closing {
            return;
        }
        self.closing = !open;
        let (to, ms) = if open {
            (1.0, OPEN_MS)
        } else {
            (0.0, CLOSE_MS)
        };
        self.motion = if open {
            Motion::ease(self.motion.value(), to, ms)
        } else {
            Motion::leave(self.motion.value(), to, ms)
        };
        self.frames = Some(Frames::start(self.hwnd));
    }

    /// `false` if it finished closing.
    fn frame(&mut self) -> bool {
        if let Some(frames) = &self.frames {
            frames.next();
        }
        let settled = self.motion.done();
        if settled && self.closing {
            return false;
        }
        let p = self.motion.value();
        let size = |full: i32| (full as f32 * lerp(0.92, 1.0, p)).round() as i32;
        let (w, h) = (size(self.width), size(self.height));
        let offset = ((self.width - w) / 2, (self.height - h) / 2);
        let mut r = RECT::default();
        unsafe {
            if offset != self.offset || !settled {
                let _ = GetWindowRect(self.hwnd, &mut r);
                // From where it is now: it may have been moved.
                let (x, y) = if self.offset == (0, 0) && r.right - r.left == self.width {
                    (r.left, r.top)
                } else {
                    (r.left - self.offset.0, r.top - self.offset.1)
                };
                self.offset = offset;
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS;
                let _ = SetWindowPos(self.hwnd, None, x + offset.0, y + offset.1, w, h, flags);
            }
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            let _ = UpdateWindow(self.hwnd);
        }
        if settled && self.slide.done() {
            self.frames = None;
        }
        true
    }

    fn open_tab(&mut self, tab: usize) {
        if tab != self.tab {
            self.from_tab = self.tab;
            self.slide = Motion::ease(0.0, 1.0, SLIDE_MS);
            self.frames = Some(Frames::start(self.hwnd));
        }
        self.tab = tab;
        self.rects = row_rects(self.rows(), self.scale, self.width);
        self.confirm = false;
        refresh();
    }

    // --- input -------------------------------------------------------------

    fn set_active(&mut self, active: Option<Spot>) {
        if active != self.active {
            self.active = active;
            self.confirm = false;
            refresh();
        }
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) {
        match &mut self.drag {
            Some(Drag::Slider(index)) => {
                let index = *index;
                self.slide_to(index, x);
                return;
            }
            Some(Drag::Chip { at, .. }) => {
                *at = (x, y);
                refresh();
                return;
            }
            None => {}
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
        let drag = match self.hit(x, y) {
            Some(Spot::Row(index))
                if matches!(self.rows()[index], Row::Slider { .. } | Row::Hsv { .. }) =>
            {
                // The label is not part of the slider.
                if x < self.px(CONTROL_X) - self.px(8.0) {
                    return;
                }
                Drag::Slider(index)
            }
            Some(Spot::Chip(module)) => Drag::Chip {
                module,
                from: (x, y),
                at: (x, y),
            },
            _ => return,
        };
        self.drag = Some(drag);
        unsafe { SetCapture(self.hwnd) };
        if let Drag::Slider(index) = drag {
            self.slide_to(index, x);
        }
    }

    fn end_drag(&mut self) -> bool {
        let drag = self.drag.take();
        match drag {
            Some(Drag::Slider(index)) => self.save_slider(index),
            Some(Drag::Chip { module, from, at }) if from != at => self.drop_chip(module, at),
            _ => {}
        }
        drag.is_some()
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
                let back = key == VK_LEFT;
                self.cycle(index, if back { -1 } else { 1 });
                let Some(mut config) = self.config() else {
                    return;
                };
                let slider = self.slider(&self.rows()[index], &mut config);
                if let Some((min, max, step, value, _)) = slider {
                    let value = if back {
                        value.saturating_sub(step)
                    } else {
                        value.saturating_add(step)
                    };
                    self.set_slider(index, value.clamp(min, max));
                    self.save_slider(index);
                }
            }
            (VK_SPACE | VK_RETURN, Some(index)) => self.press_row(index, None),
            _ => {}
        }
    }

    fn move_active(&mut self, by: isize) {
        let Some(config) = self.config() else {
            return;
        };
        let from = match self.active {
            Some(Spot::Row(index)) => Some(index),
            _ => None,
        };
        let rows = self.rows();
        let next = crate::menu::step(from, by, rows.len(), |i| rows[i].enabled(&config));
        self.set_active(next.map(Spot::Row));
    }

    // --- drawing -----------------------------------------------------------

    fn draw(&mut self) {
        let Some(mut config) = self.config() else {
            return;
        };
        let mut pixmap = std::mem::replace(
            &mut self.pixmap,
            match Pixmap::new(1, 1) {
                Some(empty) => empty,
                None => return,
            },
        );
        pixmap.fill(if self.acrylic {
            Color::TRANSPARENT
        } else {
            rgb(DARK)
        });
        self.draw_header(&mut pixmap);
        // While changing tabs the rows come in from the side, on their own layer.
        let slide = self.slide.value();
        let mut layer = (slide < 1.0)
            .then(|| Pixmap::new(self.width as u32, self.height as u32))
            .flatten();
        let target = layer.as_mut().unwrap_or(&mut pixmap);
        for (index, row) in self.rows().iter().enumerate() {
            self.draw_row(target, index, row, &mut config);
        }
        if let Some(board) = self.board(&config) {
            self.draw_board(target, &board);
        }
        if let Some(layer) = layer {
            let side = if self.tab > self.from_tab { 1.0 } else { -1.0 };
            let x = side * (1.0 - slide) * 28.0 * self.scale;
            let paint = PixmapPaint {
                opacity: slide,
                quality: FilterQuality::Bilinear,
                ..Default::default()
            };
            let place = Transform::from_translate(x, 0.0);
            pixmap.draw_pixmap(0, 0, layer.as_ref(), &paint, place, None);
        }
        self.pixmap = pixmap;
        let shown = self.motion.value();
        if self.acrylic && shown < 1.0 {
            let mut faded = self.pixmap.clone();
            fade(&mut faded, shown);
            self.dib.blit(&faded);
        } else {
            self.dib.blit(&self.pixmap);
        }
    }

    fn label(&self, pixmap: &mut Pixmap, text: &str, x: i32, mid: i32, color: [u8; 3]) {
        self.text.draw(pixmap, Font::Text, text, x, mid, color);
    }

    fn button(&self, pixmap: &mut Pixmap, r: &RECT, color: Color) {
        let gap = 2.0 * self.scale;
        let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
        let (x, y) = (r.left as f32 + gap, r.top as f32);
        fill(pixmap, x, y, w - gap * 2.0, h, 6.0 * self.scale, color);
    }

    fn centered(&self, pixmap: &mut Pixmap, r: &RECT, text: &str, color: [u8; 3]) {
        let x = (r.left + r.right - self.text.measure(Font::Text, text).0) / 2;
        self.label(pixmap, text, x, (r.top + r.bottom) / 2, color);
    }

    fn draw_header(&self, pixmap: &mut Pixmap) {
        let mid = self.px(HEADER_H) / 2;
        self.label(pixmap, "Ajustes", self.px(PAD), mid, WHITE);
        let close = self.close_rect();
        if self.active == Some(Spot::Close) {
            let inset = 7.0 * self.scale;
            let side = close.bottom as f32 - inset * 2.0;
            let x = close.left as f32 + inset;
            fill(
                pixmap,
                x,
                inset,
                side,
                side,
                5.0 * self.scale,
                hover_color(1.0),
            );
        }
        let x = (close.left + close.right - self.text.measure(Font::Icon, CLOSE).0) / 2;
        self.text.draw(pixmap, Font::Icon, CLOSE, x, mid, WHITE);
        // The mark slides from the previous tab.
        let (from, to) = (self.tab_rect(self.from_tab), self.tab_rect(self.tab));
        let slide = self.slide.value();
        let edge = |from: i32, to: i32| lerp(from as f32, to as f32, slide).round() as i32;
        let mark = RECT {
            left: edge(from.left, to.left),
            right: edge(from.right, to.right),
            ..to
        };
        self.button(pixmap, &mark, white(40));
        for (i, (label, _)) in TABS.iter().enumerate() {
            let r = self.tab_rect(i);
            if i == self.tab {
                // Already marked.
            } else if self.active == Some(Spot::Tab(i)) {
                self.button(pixmap, &r, hover_color(0.6));
            }
            let color = if i == self.tab { WHITE } else { DIMMED };
            self.centered(pixmap, &r, label, color);
        }
    }

    fn draw_row(&self, pixmap: &mut Pixmap, index: usize, row: &Row, config: &mut Config) {
        let r = self.rects[index];
        let scale = self.scale;
        let (pad, mid) = (self.px(PAD), (r.top + r.bottom) / 2);
        let right = self.width - pad;
        let enabled = row.enabled(config);
        let ink = if enabled { WHITE } else { DIMMED };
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
        if let Some((min, max, _, value, unit)) = self.slider(row, config) {
            if let Row::Slider { label, .. } | Row::Hsv { label, .. } = row {
                self.label(pixmap, label, pad, mid, ink);
            }
            let shown = format!("{value}{unit}");
            let x = right - self.text.measure(Font::Text, &shown).0;
            self.label(pixmap, &shown, x, mid, DIMMED);
            let t = (value.clamp(min, max) - min) as f32 / (max - min) as f32;
            let (left, end) = self.track();
            let (left, width) = (left as f32, (end - left) as f32);
            let (track, knob) = (4.0 * scale, 14.0 * scale);
            let (y, round) = (mid as f32 - track / 2.0, track / 2.0);
            fill(pixmap, left, y, width, track, round, white(50));
            fill(pixmap, left, y, width * t, track, round, rgb(WHITE));
            let (x, y) = (left + (width - knob) * t, mid as f32 - knob / 2.0);
            fill(pixmap, x, y, knob, knob, knob / 2.0, rgb(WHITE));
            return;
        }
        let (label, on) = match row {
            Row::Title(label) => {
                self.label(pixmap, label, pad, mid + self.px(4.0), DIMMED);
                return;
            }
            Row::Choice {
                label,
                key,
                options,
            } => {
                self.label(pixmap, label, pad, mid, ink);
                let current = config.text(key);
                for (i, (name, value)) in options.iter().enumerate() {
                    let r = self.option_rect(index, i, options.len());
                    let on = current.as_deref() == Some(*value);
                    self.button(pixmap, &r, if on { rgb(WHITE) } else { white(24) });
                    self.centered(pixmap, &r, name, if on { DARK } else { WHITE });
                }
                return;
            }
            Row::Colors {
                label,
                key,
                options,
            } => {
                self.label(pixmap, label, pad, mid, ink);
                let current = config.color(key);
                for (i, value) in options.iter().enumerate() {
                    let r = self.option_rect(index, i, options.len());
                    let color = config::parse_color(value).unwrap_or_default();
                    // A ring around the current one.
                    let on = current == color;
                    self.button(pixmap, &r, if on { rgb(WHITE) } else { white(60) });
                    let ring = if on { 2.5 } else { 1.0 } * scale;
                    let side = 2.0 * scale + ring;
                    let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
                    let (x, y) = (r.left as f32 + side, r.top as f32 + ring);
                    let (w, h) = (w - side * 2.0, h - ring * 2.0);
                    fill(pixmap, x, y, w, h, 6.0 * scale - ring, rgb(color));
                }
                return;
            }
            Row::Reset => {
                self.label(pixmap, "Volver a los valores iniciales", pad, mid, ink);
                let r = self.option_rect(index, 1, 2);
                self.button(pixmap, &r, white(if self.confirm { 70 } else { 24 }));
                let text = if self.confirm {
                    "¿Seguro?"
                } else {
                    "Restablecer"
                };
                self.centered(pixmap, &r, text, WHITE);
                return;
            }
            Row::Toggle { label, field, .. } => (*label, *field(config)),
            Row::Autostart => ("Iniciar con Windows", crate::autostart::is_enabled()),
            _ => return,
        };
        self.label(pixmap, label, pad, mid, ink);
        let (w, h) = (34.0 * scale, 18.0 * scale);
        let (x, y) = (right as f32 - w, mid as f32 - h / 2.0);
        let on = on && enabled;
        let back = if on { rgb(WHITE) } else { white(50) };
        fill(pixmap, x, y, w, h, h / 2.0, back);
        let gap = 3.0 * scale;
        let knob = h - gap * 2.0;
        let (x, color) = if on {
            (x + w - knob - gap, rgb(DARK))
        } else {
            (x + gap, white(if enabled { 220 } else { 90 }))
        };
        fill(pixmap, x, y + gap, knob, knob, knob / 2.0, color);
    }

    fn draw_board(&self, pixmap: &mut Pixmap, board: &Board) {
        let moving = match self.drag {
            Some(Drag::Chip { module, from, at }) if from != at => Some((module, at)),
            _ => None,
        };
        let target = moving.and_then(|(module, at)| self.target(module, at));
        for (zone, (r, name)) in board.zones.iter().zip(ZONE_NAMES).enumerate() {
            let over = target.is_some_and(|(z, _)| z == zone);
            self.button(pixmap, r, white(if over { 30 } else { 12 }));
            let mid = r.top + self.px(CAPTION_H) / 2;
            self.label(pixmap, name, r.left + self.px(12.0), mid, DIMMED);
        }
        let mut position = 0;
        let mut last_zone = 0;
        for chip in &board.chips {
            if chip.zone != last_zone {
                (last_zone, position) = (chip.zone, 0);
            }
            let r = &chip.rect;
            if moving.is_some_and(|(module, _)| module == chip.module) {
                self.button(pixmap, r, white(10));
                continue;
            }
            let hovered = moving.is_none() && self.active == Some(Spot::Chip(chip.module));
            self.button(pixmap, r, white(if hovered { 60 } else { 36 }));
            self.centered(pixmap, r, chip.module.label(), WHITE);
            // Where it would be inserted.
            let bar = 2.0 * self.scale;
            let h = (r.bottom - r.top) as f32;
            if target == Some((chip.zone, position)) {
                let x = r.left as f32 - bar * 1.5;
                fill(pixmap, x, r.top as f32, bar, h, bar / 2.0, rgb(WHITE));
            } else if target == Some((chip.zone, position + 1))
                && !board.chips.iter().any(|c| {
                    c.zone == chip.zone
                        && moving.is_none_or(|(module, _)| module != c.module)
                        && (c.rect.top, c.rect.left) > (r.top, r.left)
                })
            {
                let x = r.right as f32 + bar * 0.5;
                fill(pixmap, x, r.top as f32, bar, h, bar / 2.0, rgb(WHITE));
            }
            position += 1;
        }
        if let Some((module, (x, y))) = moving {
            let w = self.text.measure(Font::Text, module.label()).0 + self.px(20.0);
            let h = self.px(CHIP_H);
            let r = RECT {
                left: x - w / 2,
                top: y - h / 2,
                right: x - w / 2 + w,
                bottom: y - h / 2 + h,
            };
            self.button(pixmap, &r, rgb(WHITE));
            self.centered(pixmap, &r, module.label(), DARK);
        }
    }
}

fn rgb([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgba8(r, g, b, 255)
}

fn white(alpha: u8) -> Color {
    Color::from_rgba8(255, 255, 255, alpha)
}

fn fill(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        fill_rounded(pixmap, rect, radius, color);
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
                let (x, y) = settings.offset;
                let _ = BitBlt(hdc, 0, 0, w, h, Some(settings.dib.hdc), x, y, SRCCOPY);
                let _ = EndPaint(hwnd, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_APP_FRAME => {
                if !settings.frame() {
                    // `settings` is gone afterwards.
                    close();
                }
            }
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
                    Some(Spot::Close) => settings.show(false),
                    Some(Spot::Tab(tab)) => settings.open_tab(tab),
                    Some(Spot::Row(index)) => settings.press_row(index, Some((x, y))),
                    _ => {}
                }
            }
            WM_CAPTURECHANGED => {
                settings.end_drag();
            }
            WM_KEYDOWN => match VIRTUAL_KEY(wparam.0 as u16) {
                VK_ESCAPE => settings.show(false),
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

    #[test]
    fn colors_survive_the_round_trip() {
        for color in BACKGROUNDS.iter().chain(INKS) {
            let color = config::parse_color(color).unwrap();
            assert_eq!(to_rgb(to_hsv(color)), color);
        }
        assert_eq!(to_rgb([120.0, 100.0, 100.0]), [0, 255, 0]);
        assert_eq!(to_rgb([240.0, 50.0, 100.0]), [128, 128, 255]);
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
