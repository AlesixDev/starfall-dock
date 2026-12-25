use std::cell::Cell;

use tiny_skia::{Color, Pixmap, Rect};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, EndPaint, InvalidateRect, PAINTSTRUCT, SRCCOPY, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowRect, IDC_ARROW,
    KillTimer, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOCOPYBITS, SWP_NOZORDER, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TranslateMessage, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, s, w};

use crate::anim::{Frames, Motion, WM_APP_FRAME, fade, lerp};
use crate::highlight::{ANIM_MS, Highlight, Spot};
use crate::render::{WHITE, fill_rect};
use crate::text::{Font, TextRenderer};
use crate::util::{unpack_point, wide};
use crate::window::DibSection;

const ROW_H: f32 = 32.0;
const SEPARATOR_H: f32 = 9.0;
const PAD: f32 = 5.0;
/// Check mark column, only present if some entry is checked.
const CHECK_W: f32 = 24.0;
const TEXT_PAD: f32 = 12.0;
const MIN_W: f32 = 190.0;
/// Gap to the dock.
const GAP: f32 = 6.0;
/// Tiles: square buttons in a row, with the icon above the text.
const TILE: f32 = 100.0;
const TILE_PAD: f32 = 10.0;
const TILE_ICON_SCALE: f32 = 1.9;
const CHECK: &str = "\u{E73E}";

const OPEN_MS: u64 = 220;
const CLOSE_MS: u64 = 120;

const TIMER_WATCH: usize = 1;
const WATCH_MS: u32 = 40;
/// Runs only while the highlight is moving.
const TIMER_ANIM: usize = 2;

pub enum MenuEntry {
    Item {
        id: usize,
        text: String,
        checked: bool,
    },
    Tile {
        id: usize,
        glyph: char,
        text: String,
    },
    Separator,
}

impl MenuEntry {
    pub fn item(id: usize, text: impl Into<String>) -> MenuEntry {
        MenuEntry::check(id, text, false)
    }

    pub fn tile(id: usize, glyph: char, text: impl Into<String>) -> MenuEntry {
        MenuEntry::Tile {
            id,
            glyph,
            text: text.into(),
        }
    }

    pub fn check(id: usize, text: impl Into<String>, checked: bool) -> MenuEntry {
        MenuEntry::Item {
            id,
            text: text.into(),
            checked,
        }
    }
}

struct Menu<'a> {
    entries: &'a [MenuEntry],
    /// Monitor it opens on.
    screen: RECT,
    /// Position of each entry.
    rects: Vec<RECT>,
    width: i32,
    height: i32,
    scale: f32,
    check_w: i32,
    pixmap: Pixmap,
    dib: DibSection,
    text: TextRenderer,
    /// Large icons, only if there are tiles.
    big: Option<TextRenderer>,
    /// If blur is not available, we paint the background ourselves.
    acrylic: bool,
    hovered: Option<usize>,
    highlight: Option<Highlight>,
    /// `TIMER_ANIM` is armed.
    animating: bool,
    activated: bool,
    done: bool,
    chosen: Option<usize>,
    /// From folded (0) to open (1).
    motion: Motion,
    /// Runs only while `motion` does.
    frames: Option<Frames>,
    closing: bool,
    /// Where it goes once open, and which part stays still while it unfolds:
    /// from 0, the top, to 1, the bottom.
    origin: (i32, i32),
    pivot: f32,
    /// Part of the content that is cut off, on the left and on top.
    offset: (i32, i32),
}

enum Place {
    Cursor,
    /// Centered above that point.
    Above(POINT),
    ScreenCenter,
}

thread_local! {
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Shows the menu and waits. With `anchor` it opens centered above that point;
/// without it, next to the cursor.
pub fn popup(owner: HWND, entries: &[MenuEntry], anchor: Option<POINT>) -> Option<usize> {
    open(owner, entries, anchor.map_or(Place::Cursor, Place::Above))
}

/// Like `popup`, with a row of tiles in the center of the screen.
pub fn tiles(owner: HWND, entries: &[MenuEntry]) -> Option<usize> {
    open(owner, entries, Place::ScreenCenter)
}

fn open(owner: HWND, entries: &[MenuEntry], place: Place) -> Option<usize> {
    if OPEN.replace(true) {
        return None;
    }
    let previous = unsafe { GetForegroundWindow() };
    let chosen = run(owner, entries, place, previous);
    OPEN.set(false);
    chosen
}

fn run(owner: HWND, entries: &[MenuEntry], place: Place, previous: HWND) -> Option<usize> {
    let screen = match &place {
        Place::Above(pt) => crate::appbar::monitor_at(*pt),
        Place::Cursor | Place::ScreenCenter => crate::appbar::monitor_at_cursor(),
    };
    let mut menu = Menu::new(screen, entries)?;
    let (x, y) = menu.place(&place);
    menu.origin = (x, y);
    menu.pivot = menu.pivot(&place);
    unsafe {
        let class = w!("StarfallMenuWindow");
        let wc = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        // Fails from the second menu on: the class already exists.
        RegisterClassW(&wc);
        let title = wide("starfall-dock");
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            x,
            y,
            menu.width,
            menu.height,
            None,
            None,
            None,
            None,
        )
        .ok()?;

        menu.acrylic = decorate(hwnd);
        menu.draw();

        // Raw pointer rather than `&mut`: the `WndProc` accesses the same state
        // while this loop runs.
        menu.frames = Some(Frames::start(hwnd));
        menu.frame(hwnd);
        let menu = &raw mut menu;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, menu as isize);
        // Discards the click that opened the menu.
        crate::topbar::pressed_since_last_call();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        SetCapture(hwnd);
        SetTimer(Some(hwnd), TIMER_WATCH, WATCH_MS, None);

        let mut msg = MSG::default();
        loop {
            // `done` is changed by the `WndProc`, through the same pointer.
            if (*menu).done && !(*menu).leave(hwnd) {
                break;
            }
            match GetMessageW(&mut msg, None, 0, 0).0 {
                0 => {
                    // The `WM_QUIT` is meant for the main loop.
                    PostQuitMessage(msg.wParam.0 as i32);
                    break;
                }
                -1 => break,
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        let _ = ReleaseCapture();
        let chosen = (*menu).chosen;
        // Focus is handed over before destroying the window: afterwards Windows
        // would decide, and we would lose the right to activate another one.
        if GetForegroundWindow() == hwnd {
            if chosen.is_some() {
                let _ = SetForegroundWindow(owner);
            } else if previous != owner && !previous.is_invalid() {
                let _ = SetForegroundWindow(previous);
            } else {
                crate::apps::release_focus(&[]);
            }
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        chosen
    }
}

/// Rounded corners, border and acrylic background. `false` if the latter is not
/// available.
pub fn decorate(hwnd: HWND) -> bool {
    unsafe {
        let corners = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corners).cast(),
            size_of_val(&corners) as u32,
        );
        let border = 0x004E_4646u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border).cast(),
            size_of_val(&border) as u32,
        );
    }
    enable_acrylic(hwnd)
}

/// Acrylic blur tinted with the black of the bars.
fn enable_acrylic(hwnd: HWND) -> bool {
    const ACRYLIC_BLUR_BEHIND: u32 = 4;
    set_accent(hwnd, ACRYLIC_BLUR_BEHIND, 0xB41C_1818)
}

/// `color` is `0xAABBGGRR`. The function is undocumented, so it is looked up at
/// runtime and may be missing.
pub fn set_accent(hwnd: HWND, state: u32, color: u32) -> bool {
    #[repr(C)]
    struct AccentPolicy {
        state: u32,
        flags: u32,
        color: u32,
        animation: u32,
    }
    #[repr(C)]
    struct AttributeData {
        attribute: u32,
        data: *mut core::ffi::c_void,
        size: usize,
    }
    type SetAttribute = unsafe extern "system" fn(HWND, *mut AttributeData) -> i32;
    const ACCENT_POLICY: u32 = 19;

    unsafe {
        let Some(address) = GetModuleHandleW(w!("user32.dll"))
            .ok()
            .and_then(|user32| GetProcAddress(user32, s!("SetWindowCompositionAttribute")))
        else {
            return false;
        };
        // SAFETY: the signature has been stable since Windows 10 1803.
        let set: SetAttribute = std::mem::transmute(address);
        let mut policy = AccentPolicy {
            state,
            flags: 0,
            color,
            animation: 0,
        };
        let mut data = AttributeData {
            attribute: ACCENT_POLICY,
            data: (&raw mut policy).cast(),
            size: size_of::<AccentPolicy>(),
        };
        set(hwnd, &mut data) != 0
    }
}

impl<'a> Menu<'a> {
    fn new(screen: RECT, entries: &'a [MenuEntry]) -> Option<Menu<'a>> {
        let dpi = crate::appbar::dpi_of(&screen);
        let scale = dpi as f32 / 96.0;
        let px = |logical: f32| (logical * scale).round() as i32;
        let text = TextRenderer::new(screen.right - screen.left, px(ROW_H), scale)?;

        let any_checked = entries
            .iter()
            .any(|e| matches!(e, MenuEntry::Item { checked: true, .. }));
        let check_w = if any_checked { px(CHECK_W) } else { 0 };
        let mut width = px(MIN_W);
        let mut y = px(PAD);
        let mut rects = Vec::with_capacity(entries.len());
        let mut tiles = 0;
        for entry in entries {
            let h = match entry {
                MenuEntry::Tile { .. } => {
                    let left = px(TILE_PAD) + tiles * px(TILE);
                    tiles += 1;
                    rects.push(RECT {
                        left,
                        top: px(TILE_PAD),
                        right: left + px(TILE),
                        bottom: px(TILE_PAD) + px(TILE),
                    });
                    continue;
                }
                MenuEntry::Item { text: label, .. } => {
                    let w = text.measure(Font::Text, label).0;
                    width = width.max(w + check_w + px(TEXT_PAD) * 2 + px(PAD) * 2);
                    px(ROW_H)
                }
                MenuEntry::Separator => px(SEPARATOR_H),
            };
            // The width is only known at the end.
            rects.push(RECT {
                left: px(PAD),
                top: y,
                right: 0,
                bottom: y + h,
            });
            y += h;
        }
        let mut height = y + px(PAD);
        let mut big = None;
        if tiles > 0 {
            width = tiles * px(TILE) + px(TILE_PAD) * 2;
            height = px(TILE) + px(TILE_PAD) * 2;
            big = Some(TextRenderer::new(
                px(TILE),
                px(TILE),
                scale * TILE_ICON_SCALE,
            )?);
        } else {
            for rect in &mut rects {
                rect.right = width - px(PAD);
            }
        }
        Some(Menu {
            entries,
            screen,
            rects,
            width,
            height,
            scale,
            check_w,
            pixmap: Pixmap::new(width as u32, height as u32)?,
            dib: DibSection::new(width, height, dpi)?,
            text,
            big,
            acrylic: false,
            hovered: None,
            highlight: None,
            animating: false,
            activated: false,
            done: false,
            chosen: None,
            motion: Motion::ease(0.0, 1.0, OPEN_MS),
            frames: None,
            closing: false,
            origin: (0, 0),
            pivot: 0.0,
            offset: (0, 0),
        })
    }

    fn px(&self, logical: f32) -> i32 {
        (logical * self.scale).round() as i32
    }

    fn pivot(&self, place: &Place) -> f32 {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        match place {
            Place::ScreenCenter => 0.5,
            Place::Above(_) => 1.0,
            // The side the mouse is on.
            Place::Cursor if pt.y > self.origin.1 + self.height / 2 => 1.0,
            Place::Cursor => 0.0,
        }
    }

    /// Advances the opening or the closing. `false` when it is over.
    fn frame(&mut self, hwnd: HWND) -> bool {
        if let Some(frames) = &self.frames {
            frames.next();
        }
        let p = self.motion.value();
        let moving = !self.motion.done();
        let size = |full: i32, least: f32| (full as f32 * lerp(least, 1.0, p)).round() as i32;
        let centered = self.pivot == 0.5;
        let w = size(self.width, 0.92);
        let h = size(self.height, if centered { 0.85 } else { 0.45 });
        self.offset = (
            (self.width - w) / 2,
            ((self.height - h) as f32 * self.pivot).round() as i32,
        );
        self.present();
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                self.origin.0 + self.offset.0,
                self.origin.1 + self.offset.1,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS,
            );
            let _ = InvalidateRect(Some(hwnd), None, false);
            let _ = UpdateWindow(hwnd);
        }
        if !moving {
            self.frames = None;
        }
        moving
    }

    /// Called once `done`. `false` when there is nothing left to see.
    fn leave(&mut self, hwnd: HWND) -> bool {
        if !self.closing {
            self.closing = true;
            self.motion = Motion::leave(self.motion.value(), 0.0, CLOSE_MS);
            self.frames = Some(Frames::start(hwnd));
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        !self.motion.done()
    }

    /// From window coordinates to those of the open menu.
    fn local(&self, (x, y): (i32, i32)) -> (i32, i32) {
        (x + self.offset.0, y + self.offset.1)
    }

    fn present(&mut self) {
        let p = self.motion.value();
        // Without blur the background is part of the image.
        if self.acrylic && p < 1.0 {
            let mut faded = self.pixmap.clone();
            fade(&mut faded, p);
            self.dib.blit(&faded);
        } else {
            self.dib.blit(&self.pixmap);
        }
    }

    fn place(&self, place: &Place) -> (i32, i32) {
        let screen = self.screen;
        let gap = self.px(GAP);
        let (x, y) = match place {
            Place::ScreenCenter => (
                (screen.left + screen.right - self.width) / 2,
                (screen.top + screen.bottom - self.height) / 2,
            ),
            &Place::Above(pt) => (pt.x - self.width / 2, pt.y - gap - self.height),
            Place::Cursor => {
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                }
                // Towards where there is room: up from the dock, down from the
                // topbar.
                if pt.y > (screen.top + screen.bottom) / 2 {
                    (pt.x, pt.y - self.height)
                } else {
                    (pt.x, pt.y)
                }
            }
        };
        (
            x.min(screen.right - self.width - gap)
                .max(screen.left + gap),
            y.min(screen.bottom - self.height - gap)
                .max(screen.top + gap),
        )
    }

    fn draw(&mut self) {
        let text_pad = self.px(TEXT_PAD);
        let (icon_dy, label_dy) = (self.px(14.0), self.px(24.0));
        let radius = 5.0 * self.scale;
        let pixmap = &mut self.pixmap;
        pixmap.fill(if self.acrylic {
            Color::TRANSPARENT
        } else {
            Color::from_rgba8(24, 24, 28, 255)
        });
        if let Some(highlight) = self.highlight {
            highlight.draw(pixmap, radius);
        }
        for (entry, r) in self.entries.iter().zip(&self.rects) {
            let mid = (r.top + r.bottom) / 2;
            let (left, right) = (r.left as f32, r.right as f32);
            match entry {
                MenuEntry::Separator => {
                    let inset = text_pad as f32 / 2.0;
                    if let Some(rect) = Rect::from_ltrb(
                        left + inset,
                        mid as f32,
                        right - inset,
                        mid as f32 + self.scale.max(1.0).round(),
                    ) {
                        fill_rect(pixmap, rect, Color::from_rgba8(255, 255, 255, 36));
                    }
                }
                MenuEntry::Tile { glyph, text, .. } => {
                    let center = (r.left + r.right) / 2;
                    if let Some(big) = &self.big {
                        let mut buf = [0; 4];
                        let glyph = glyph.encode_utf8(&mut buf);
                        let x = center - big.measure(Font::Icon, glyph).0 / 2;
                        big.draw(pixmap, Font::Icon, glyph, x, mid - icon_dy, WHITE);
                    }
                    let x = center - self.text.measure(Font::Text, text).0 / 2;
                    self.text
                        .draw(pixmap, Font::Text, text, x, mid + label_dy, WHITE);
                }
                MenuEntry::Item { text, checked, .. } => {
                    let x = r.left + text_pad;
                    if *checked {
                        self.text.draw(pixmap, Font::Icon, CHECK, x, mid, WHITE);
                    }
                    self.text
                        .draw(pixmap, Font::Text, text, x + self.check_w, mid, WHITE);
                }
            }
        }
        self.present();
    }

    fn selectable(&self, index: usize) -> bool {
        matches!(
            self.entries.get(index),
            Some(MenuEntry::Item { .. } | MenuEntry::Tile { .. })
        )
    }

    fn hit(&self, lparam: LPARAM) -> Option<usize> {
        let (x, y) = self.local(unpack_point(lparam));
        self.rects
            .iter()
            .position(|r| (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y))
            .filter(|&i| self.selectable(i))
    }

    fn contains(&self, at: (i32, i32)) -> bool {
        let (x, y) = self.local(at);
        (0..self.width).contains(&x) && (0..self.height).contains(&y)
    }

    fn hover(&mut self, hwnd: HWND, index: Option<usize>) {
        if index != self.hovered {
            self.hovered = index;
            self.animate(hwnd);
        }
    }

    /// Advances the highlight one frame, and arms or kills its timer as needed.
    fn animate(&mut self, hwnd: HWND) {
        let target = self.hovered.map(|i| Spot::new(false, &self.rects[i]));
        let (next, moving) = Highlight::step(self.highlight, target);
        self.highlight = next;
        self.draw();
        unsafe {
            if moving && !self.animating {
                SetTimer(Some(hwnd), TIMER_ANIM, ANIM_MS, None);
            } else if !moving && self.animating {
                let _ = KillTimer(Some(hwnd), TIMER_ANIM);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        self.animating = moving;
    }

    fn choose(&mut self, index: usize) {
        if let Some(MenuEntry::Item { id, .. } | MenuEntry::Tile { id, .. }) =
            self.entries.get(index)
        {
            self.chosen = Some(*id);
            self.done = true;
        }
    }

    fn on_key(&mut self, hwnd: HWND, key: VIRTUAL_KEY) {
        match key {
            VK_ESCAPE => self.done = true,
            VK_RETURN | VK_SPACE => {
                if let Some(index) = self.hovered {
                    self.choose(index);
                }
            }
            VK_DOWN | VK_RIGHT => self.move_hover(hwnd, self.hovered, 1),
            VK_UP | VK_LEFT => self.move_hover(hwnd, self.hovered, -1),
            VK_HOME => self.move_hover(hwnd, None, 1),
            VK_END => self.move_hover(hwnd, None, -1),
            _ => {}
        }
    }

    fn move_hover(&mut self, hwnd: HWND, from: Option<usize>, by: isize) {
        let next = step(from, by, self.rects.len(), |i| self.selectable(i));
        self.hover(hwnd, next);
    }

    /// Clicks on windows of other processes never reach us: they are detected
    /// because they take our focus or because the button was pressed outside.
    fn watch(&mut self, hwnd: HWND, cursor: (i32, i32)) {
        let (clicked, escape) = crate::topbar::pressed_since_last_call();
        let active = unsafe { GetForegroundWindow() } == hwnd;
        let lost = self.activated && !active;
        self.activated |= active;
        if lost || escape || (clicked && !self.contains(cursor)) {
            self.done = true;
        }
    }
}

/// Next selectable entry in direction `by`, wrapping around.
pub fn step(
    from: Option<usize>,
    by: isize,
    len: usize,
    selectable: impl Fn(usize) -> bool,
) -> Option<usize> {
    let len = len as isize;
    let start = match from {
        Some(i) => i as isize,
        None if by > 0 => -1,
        None => len,
    };
    (1..=len)
        .map(|n| (start + by * n).rem_euclid(len) as usize)
        .find(|&i| selectable(i))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Menu;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let menu = &mut *ptr;
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let _ = BitBlt(
                    hdc,
                    0,
                    0,
                    menu.width,
                    menu.height,
                    Some(menu.dib.hdc),
                    menu.offset.0,
                    menu.offset.1,
                    SRCCOPY,
                );
                let _ = EndPaint(hwnd, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_APP_FRAME => {
                menu.frame(hwnd);
            }
            // It is on its way out.
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP
            | WM_KEYDOWN
                if menu.done => {}
            WM_MOUSEMOVE => {
                let hit = menu.hit(lparam);
                menu.hover(hwnd, hit);
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                if !menu.contains(unpack_point(lparam)) {
                    menu.done = true;
                }
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if let Some(index) = menu.hit(lparam) {
                    menu.choose(index);
                }
                // Windows releases the capture when the button goes up.
                SetCapture(hwnd);
            }
            WM_KEYDOWN => menu.on_key(hwnd, VIRTUAL_KEY(wparam.0 as u16)),
            WM_TIMER if wparam.0 == TIMER_ANIM => menu.animate(hwnd),
            WM_TIMER => {
                let mut pt = POINT::default();
                let mut rect = RECT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = GetWindowRect(hwnd, &mut rect);
                menu.watch(hwnd, (pt.x - rect.left, pt.y - rect.top));
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::step;

    #[test]
    fn arrows_skip_separators_and_wrap() {
        // Item, separator, item.
        let ok = |i: usize| i != 1;
        assert_eq!(step(None, 1, 3, ok), Some(0));
        assert_eq!(step(Some(0), 1, 3, ok), Some(2));
        assert_eq!(step(Some(2), 1, 3, ok), Some(0));
        assert_eq!(step(None, -1, 3, ok), Some(2));
        assert_eq!(step(Some(2), -1, 3, ok), Some(0));
        assert_eq!(step(None, 1, 1, |_| false), None);
    }
}
