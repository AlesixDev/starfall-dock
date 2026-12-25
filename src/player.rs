//! Card with the current song. It grows out of the title in the top bar.

use std::cell::Cell;

use tiny_skia::{Color, Pixmap, Rect, Transform};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, IDC_ARROW, LoadCursorW, RegisterClassW,
    SW_SHOWNOACTIVATE, SetTimer, SetWindowLongPtrW, ShowWindow, WM_CAPTURECHANGED, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use crate::anim::{Frames, Motion, WM_APP_FRAME, lerp};
use crate::equalizer;
use crate::media::{self, Track};
use crate::render::{WHITE, draw_image, fill_rounded, stroke_rounded};
use crate::text::{Font, TextRenderer};
use crate::topbar::{ellipsize, pressed_since_last_call};
use crate::util::unpack_point;
use crate::window::DibSection;

const WIDTH: f32 = 360.0;
const HEIGHT: f32 = 178.0;
const PAD: f32 = 18.0;
const RADIUS: f32 = 26.0;
const ART: f32 = 72.0;
/// Gap to the bar.
const GAP: f32 = 8.0;
/// Around the card, for the shadow and for growing past its size.
const MARGIN: f32 = 28.0;
const PROGRESS_Y: f32 = 110.0;
const TIME_W: f32 = 42.0;
const BUTTONS_Y: f32 = 147.0;
const BUTTON_GAP: f32 = 64.0;
const BUTTON: f32 = 40.0;
const DIMMED: [u8; 3] = [165, 165, 172];
const NOTE: &str = "\u{E8D6}";

const TIMER_WATCH: usize = 1;
const WATCH_MS: u32 = 40;
const OPEN_MS: u64 = 520;
const CLOSE_MS: u64 = 240;

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
}

#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Previous,
    Play,
    Next,
    Progress,
}

struct Player {
    hwnd: HWND,
    scale: f32,
    /// The song in the bar and the open card, in window coordinates.
    anchor: RECT,
    card: RECT,
    /// Position of the window on the screen.
    origin: (i32, i32),
    canvas: Pixmap,
    dib: DibSection,
    /// The card at full size, without its background.
    content: Pixmap,
    text: TextRenderer,
    title: TextRenderer,
    icons: TextRenderer,
    track: Track,
    levels: [u8; equalizer::BANDS],
    /// From the title (0) to the card (1).
    motion: Motion,
    frames: Option<Frames>,
    closing: bool,
    hovered: Option<Spot>,
    pressed: Option<Spot>,
    /// Where the song is being dragged to, from 0 to 1.
    seek: Option<f32>,
    /// What the progress showed last: seconds and pixels.
    shown: (i64, i32),
    foreground: HWND,
}

fn with_player<R>(f: impl FnOnce(&mut Player) -> R) -> Option<R> {
    let ptr = unsafe { GetWindowLongPtrW(WINDOW.get(), GWLP_USERDATA) } as *mut Player;
    // SAFETY: same thread and same pointer the `WndProc` uses; it is null when
    // the card is closed.
    unsafe { ptr.as_mut() }.map(f)
}

pub fn is_open() -> bool {
    with_player(|p| !p.closing).unwrap_or(false)
}

/// Opens the card from `anchor`, the song in the bar in screen coordinates, or
/// closes it.
pub fn toggle(anchor: RECT, dpi: u32) {
    let open = with_player(|p| {
        p.close(!p.closing);
    });
    if open.is_none()
        && let Some(track) = media::current()
    {
        create(anchor, dpi, track);
    }
}

/// Right away, without animation.
pub fn destroy() {
    let hwnd = WINDOW.replace(HWND::default());
    if !hwnd.is_invalid() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// The song or its state changed.
pub fn update(track: Option<&Track>) {
    with_player(|p| match track {
        Some(track) => {
            p.track = track.clone();
            p.redraw();
        }
        None => p.close(true),
    });
}

pub fn set_levels(levels: [u8; equalizer::BANDS]) {
    with_player(|p| {
        p.levels = levels;
        // The next frame draws them anyway.
        if p.frames.is_none() {
            p.redraw();
        }
    });
}

fn create(anchor: RECT, dpi: u32, track: Track) {
    let Some(mut player) = Player::new(anchor, dpi, track) else {
        return;
    };
    unsafe {
        let class = w!("StarfallPlayerWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        // Fails from the second time on: the class already exists.
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class,
            w!("starfall-player"),
            WS_POPUP,
            player.origin.0,
            player.origin.1,
            1,
            1,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        player.hwnd = hwnd;
        player.frames = Some(Frames::start(hwnd));
        player.redraw();
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            Box::into_raw(Box::new(player)) as isize,
        );
        WINDOW.set(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // Discards the click that opened it.
        pressed_since_last_call();
        SetTimer(Some(hwnd), TIMER_WATCH, WATCH_MS, None);
    }
}

fn contains(r: &RECT, (x, y): (i32, i32)) -> bool {
    (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
}

fn minutes(seconds: i64) -> String {
    let (m, s) = (seconds / 60, seconds % 60);
    if m >= 60 {
        format!("{}:{:02}:{s:02}", m / 60, m % 60)
    } else {
        format!("{m}:{s:02}")
    }
}

/// Black with a touch of the cover.
fn tint(art: Option<&Pixmap>) -> [u8; 3] {
    let mut sum = [0u32; 3];
    let pixels = art.map_or(&[][..], |a| a.pixels());
    for p in pixels {
        for (s, c) in sum.iter_mut().zip([p.red(), p.green(), p.blue()]) {
            *s += c as u32;
        }
    }
    let count = pixels.len().max(1) as u32;
    sum.map(|s| (14 + s / count / 5) as u8)
}

impl Player {
    fn new(anchor: RECT, dpi: u32, track: Track) -> Option<Player> {
        let scale = dpi as f32 / 96.0;
        let px = |logical: f32| (logical * scale).round() as i32;
        let screen = crate::appbar::monitor_rect();
        let (width, height, margin) = (px(WIDTH), px(HEIGHT), px(MARGIN));
        let gap = px(GAP);
        let left = ((anchor.left + anchor.right - width) / 2)
            .min(screen.right - width - gap)
            .max(screen.left + gap);
        let top = anchor.bottom + gap;
        let origin = (left.min(anchor.left) - margin, anchor.top - margin);
        let local = |r: RECT| RECT {
            left: r.left - origin.0,
            top: r.top - origin.1,
            right: r.right - origin.0,
            bottom: r.bottom - origin.1,
        };
        let right = (left + width).max(anchor.right) + margin;
        let (w, h) = (right - origin.0, top + height + margin - origin.1);
        Some(Player {
            hwnd: HWND::default(),
            scale,
            anchor: local(anchor),
            card: local(RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            }),
            origin,
            canvas: Pixmap::new(w as u32, h as u32)?,
            dib: DibSection::new(w, h, dpi)?,
            content: Pixmap::new(width as u32, height as u32)?,
            text: TextRenderer::new(width, px(30.0), scale * 0.94)?,
            title: TextRenderer::new(width, px(30.0), scale * 1.16)?,
            icons: TextRenderer::new(px(BUTTON), px(BUTTON), scale * 1.5)?,
            track,
            levels: [0; equalizer::BANDS],
            motion: Motion::spring(0.0, 1.0, OPEN_MS),
            frames: None,
            closing: false,
            hovered: None,
            pressed: None,
            seek: None,
            shown: (0, 0),
            foreground: unsafe { GetForegroundWindow() },
        })
    }

    fn px(&self, logical: f32) -> i32 {
        (logical * self.scale).round() as i32
    }

    fn close(&mut self, closing: bool) {
        if closing == self.closing {
            return;
        }
        self.closing = closing;
        let from = self.motion.value();
        self.motion = if closing {
            Motion::ease(from, 0.0, CLOSE_MS)
        } else {
            Motion::spring(from, 1.0, OPEN_MS)
        };
        self.frames = Some(Frames::start(self.hwnd));
    }

    /// `false` if it finished closing.
    fn frame(&mut self) -> bool {
        if let Some(frames) = &self.frames {
            frames.next();
        }
        if self.motion.done() {
            self.frames = None;
            if self.closing {
                return false;
            }
        }
        self.present();
        true
    }

    // --- geometry, inside the card -----------------------------------------

    fn button(&self, spot: Spot) -> RECT {
        let side = self.px(BUTTON);
        let step = match spot {
            Spot::Previous => -1.0,
            Spot::Next => 1.0,
            _ => 0.0,
        };
        let x = self.px(WIDTH / 2.0 + step * BUTTON_GAP) - side / 2;
        let y = self.px(BUTTONS_Y) - side / 2;
        RECT {
            left: x,
            top: y,
            right: x + side,
            bottom: y + side,
        }
    }

    /// Left and right ends of the progress.
    fn track_ends(&self) -> (i32, i32) {
        let side = PAD + TIME_W;
        (self.px(side), self.px(WIDTH - side))
    }

    fn hit(&self, lparam: LPARAM) -> Option<Spot> {
        let (x, y) = unpack_point(lparam);
        let at = (x - self.card.left, y - self.card.top);
        let button = [Spot::Previous, Spot::Play, Spot::Next]
            .into_iter()
            .find(|&spot| contains(&self.button(spot), at));
        let (left, right) = self.track_ends();
        let progress = RECT {
            left: left - self.px(6.0),
            top: self.px(PROGRESS_Y - 11.0),
            right: right + self.px(6.0),
            bottom: self.px(PROGRESS_Y + 11.0),
        };
        let seekable = media::timeline().is_some() && contains(&progress, at);
        button.or(seekable.then_some(Spot::Progress))
    }

    fn fraction(&self, lparam: LPARAM) -> f32 {
        let (left, right) = self.track_ends();
        let x = unpack_point(lparam).0 - self.card.left - left;
        (x as f32 / (right - left) as f32).clamp(0.0, 1.0)
    }

    // --- input -------------------------------------------------------------

    fn on_move(&mut self, lparam: LPARAM) {
        if self.seek.is_some() {
            self.seek = Some(self.fraction(lparam));
            self.redraw();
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
        self.hover(self.hit(lparam));
    }

    fn hover(&mut self, spot: Option<Spot>) {
        if spot != self.hovered {
            self.hovered = spot;
            self.redraw();
        }
    }

    fn on_press(&mut self, lparam: LPARAM) {
        self.pressed = self.hit(lparam);
        if self.pressed == Some(Spot::Progress) {
            self.seek = Some(self.fraction(lparam));
            unsafe { SetCapture(self.hwnd) };
        }
        self.redraw();
    }

    fn on_release(&mut self, lparam: LPARAM) {
        let pressed = self.pressed.take();
        if let (Some(to), Some((_, length))) = (self.seek.take(), media::timeline()) {
            media::seek(to as f64 * length);
            unsafe {
                let _ = ReleaseCapture();
            }
        } else if pressed == self.hit(lparam) {
            match pressed {
                Some(Spot::Previous) => media::previous(),
                Some(Spot::Play) => media::toggle_play(),
                Some(Spot::Next) => media::next(),
                _ => {}
            }
        }
        self.redraw();
    }

    /// It never takes the focus, so nobody tells it about a click outside.
    fn watch(&mut self) {
        let (clicked, escape) = pressed_since_last_call();
        let mut pt = POINT::default();
        let foreground = unsafe {
            let _ = GetCursorPos(&mut pt);
            GetForegroundWindow()
        };
        let at = (pt.x - self.origin.0, pt.y - self.origin.1);
        // A click on the title closes it too, but from the bar.
        let inside = contains(&self.card, at) || contains(&self.anchor, at);
        let switched = !foreground.is_invalid() && foreground != self.foreground;
        if escape || switched || (clicked && !inside && self.seek.is_none()) {
            self.close(true);
        } else if self.progress() != self.shown {
            self.redraw();
        }
    }

    // --- drawing -----------------------------------------------------------

    /// Elapsed seconds and length of the filled part.
    fn progress(&self) -> (i64, i32) {
        let Some((position, length)) = media::timeline() else {
            return (0, 0);
        };
        let done = self.seek.map_or(position / length, f64::from);
        let (left, right) = self.track_ends();
        let filled = (right - left) as f64 * done;
        ((length * done) as i64, filled.round() as i32)
    }

    fn redraw(&mut self) {
        self.draw_content();
        self.present();
    }

    fn draw_content(&mut self) {
        self.shown = self.progress();
        let (seconds, filled) = self.shown;
        let s = self.scale;
        let (pad, art) = (self.px(PAD), self.px(ART));
        let playing = self.track.playing;
        let buttons = [Spot::Previous, Spot::Play, Spot::Next].map(|b| (b, self.button(b)));
        let (left, right) = self.track_ends();
        let (mid, width) = (self.px(PROGRESS_Y), self.px(WIDTH));
        let (title_y, artist_y) = (pad + art / 2 - self.px(10.0), pad + art / 2 + self.px(12.0));
        let eq_x = width - pad - self.px(23.0);
        let length = media::timeline().map(|(_, length)| length as i64);
        let x = pad + art + self.px(14.0);
        let room = eq_x - x - self.px(10.0);
        let fit = |r: &TextRenderer, t: &str| ellipsize(t, |s| r.measure(Font::Text, s).0 <= room);
        let name = fit(&self.title, &self.track.title);
        let artist = fit(&self.text, &self.track.artist);
        let c = &mut self.content;
        c.fill(Color::TRANSPARENT);
        if artist.is_empty() {
            let y = (title_y + artist_y) / 2;
            self.title.draw(c, Font::Text, &name, x, y, WHITE);
        } else {
            self.title.draw(c, Font::Text, &name, x, title_y, WHITE);
            self.text.draw(c, Font::Text, &artist, x, artist_y, DIMMED);
        }

        let (bar, step, full) = (3.0 * s, 5.0 * s, 18.0 * s);
        for (level, i) in self.levels.iter().zip(0..) {
            let level = if playing { *level as f32 } else { 0.0 };
            let h = lerp(bar, full, level / equalizer::FULL as f32);
            let (x, y) = (eq_x as f32 + i as f32 * step, title_y as f32 - h / 2.0);
            let color = white(if playing { 255 } else { 110 });
            fill(c, x, y, bar, h, bar / 2.0, color);
        }

        // It gets thicker under the mouse, as if to be grabbed.
        let grabbed = self.seek.is_some() || self.hovered == Some(Spot::Progress);
        let thick = if grabbed { 8.0 } else { 5.0 } * s;
        let (x, y) = (left as f32, mid as f32 - thick / 2.0);
        let whole = (right - left) as f32;
        fill(c, x, y, whole, thick, thick / 2.0, white(48));
        if filled > 0 {
            let filled = (filled as f32).max(thick);
            fill(c, x, y, filled, thick, thick / 2.0, white(235));
        }
        if let Some(length) = length {
            let rest = format!("-{}", minutes((length - seconds).max(0)));
            let x = width - pad - self.text.measure(Font::Text, &rest).0;
            let now = minutes(seconds);
            self.text.draw(c, Font::Text, &now, pad, mid, DIMMED);
            self.text.draw(c, Font::Text, &rest, x, mid, DIMMED);
        }

        for (spot, r) in buttons {
            let side = (r.right - r.left) as f32;
            if self.hovered == Some(spot) {
                let color = white(if self.pressed == Some(spot) { 60 } else { 28 });
                let (x, y) = (r.left as f32, r.top as f32);
                fill(c, x, y, side, side, side / 2.0, color);
            }
            let glyph = match spot {
                Spot::Previous => "\u{E892}",
                Spot::Next => "\u{E893}",
                _ if playing => "\u{E769}",
                _ => "\u{E768}",
            };
            let x = (r.left + r.right - self.icons.measure(Font::Icon, glyph).0) / 2;
            let y = (r.top + r.bottom) / 2;
            self.icons.draw(c, Font::Icon, glyph, x, y, WHITE);
        }
    }

    /// Puts the card on the screen at its current size.
    fn present(&mut self) {
        let p = self.motion.value();
        let s = self.scale;
        let edges = |r: &RECT| [r.left, r.top, r.right, r.bottom].map(|v| v as f32);
        let (from, to) = (edges(&self.anchor), edges(&self.card));
        let shape: [f32; 4] = std::array::from_fn(|i| lerp(from[i], to[i], p));
        let [l, t, r, b] = shape;
        let Some(rect) = Rect::from_ltrb(l, t, r, b) else {
            return;
        };
        let radius = lerp((from[3] - from[1]) / 2.0, RADIUS * s, p.min(1.0));
        // It comes out of the bar already formed, and melts into it.
        let solid = (p * 5.0).clamp(0.0, 1.0);
        let content = ((p - 0.35) / 0.5).clamp(0.0, 1.0);
        let canvas = &mut self.canvas;
        canvas.fill(Color::TRANSPARENT);

        for i in 1..=6 {
            let out = i as f32 * 3.0 * s;
            let drop = 6.0 * s;
            if let Some(shadow) = Rect::from_ltrb(l - out, t - out + drop, r + out, b + out + drop)
            {
                let color = Color::from_rgba8(0, 0, 0, (9.0 * p.clamp(0.0, 1.0)) as u8);
                fill_rounded(canvas, shadow, radius + out, color);
            }
        }
        let [cr, cg, cb] = tint(self.track.art.as_deref());
        let back = Color::from_rgba8(cr, cg, cb, (250.0 * solid) as u8);
        fill_rounded(canvas, rect, radius, back);
        if let Some(inner) = rect.inset(0.5, 0.5) {
            stroke_rounded(canvas, inner, radius, white((30.0 * solid) as u8), s);
        }

        // Everything grows with the card, and what does not fit is cut off.
        let k = rect.width() / (to[2] - to[0]);
        let place = Transform::from_row(k, 0.0, 0.0, k, l, t);
        draw_image(canvas, &self.content, rect, radius, place, content);

        // The cover flies from the bar to its place.
        let bar_h = from[3] - from[1];
        let small = 20.0 * s;
        let start = [from[0] + 8.0 * s, from[1] + (bar_h - small) / 2.0];
        let end = [to[0] + PAD * s, to[1] + PAD * s];
        let side = lerp(small, ART * s, p);
        let (x, y) = (lerp(start[0], end[0], p), lerp(start[1], end[1], p));
        let Some(spot) = Rect::from_xywh(x, y, side, side) else {
            return;
        };
        let corner = lerp(4.0, 12.0, p.min(1.0)) * s;
        if let Some(art) = &self.track.art {
            let k = side / art.width() as f32;
            let place = Transform::from_row(k, 0.0, 0.0, k, x, y);
            draw_image(canvas, art, spot, corner, place, solid);
        } else {
            fill_rounded(canvas, spot, corner, white((26.0 * solid) as u8));
            if p > 0.9 {
                let w = self.icons.measure(Font::Icon, NOTE).0;
                let (x, y) = ((x + side / 2.0) as i32 - w / 2, (y + side / 2.0) as i32);
                self.icons.draw(canvas, Font::Icon, NOTE, x, y, DIMMED);
            }
        }
        self.dib.blit(&self.canvas);
        self.dib.push_to(self.hwnd, self.origin.0, self.origin.1);
    }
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
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Player;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let player = &mut *ptr;
        match msg {
            WM_APP_FRAME => {
                if !player.frame() {
                    // `player` is gone afterwards.
                    destroy();
                }
            }
            WM_TIMER => player.watch(),
            WM_MOUSEMOVE => player.on_move(lparam),
            WM_MOUSELEAVE => player.hover(None),
            WM_LBUTTONDOWN if !player.closing => player.on_press(lparam),
            WM_LBUTTONUP if !player.closing => player.on_release(lparam),
            WM_CAPTURECHANGED => player.seek = None,
            WM_NCDESTROY => {
                WINDOW.set(HWND::default());
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                // SAFETY: it came from `Box::into_raw` in `create`, and nobody
                // else can reach it anymore.
                drop(Box::from_raw(ptr));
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
    fn times_are_readable() {
        assert_eq!(minutes(0), "0:00");
        assert_eq!(minutes(187), "3:07");
        assert_eq!(minutes(3_725), "1:02:05");
    }

    #[test]
    fn the_background_stays_dark() {
        assert_eq!(tint(None), [14; 3]);
        let mut art = Pixmap::new(4, 4).unwrap();
        art.fill(Color::WHITE);
        assert_eq!(tint(Some(&art)), [65; 3]);
    }
}
