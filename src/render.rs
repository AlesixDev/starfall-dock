//! Dock composition with tiny-skia.

use tiny_skia::{
    Color, FillRule, FilterQuality, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Shader,
    Transform,
};

use crate::AppState;
use crate::config::Effect;
use crate::text::Font;

/// Cursor influence radius, in multiples of an icon's base width.
pub const INFLUENCE_ICONS: f32 = 2.0;
/// Height of the strip that still receives the mouse while the dock is hidden.
pub const REVEAL_PX: f32 = 2.0;

/// Text and glyphs, in both bars and the menus.
pub const WHITE: [u8; 3] = [235, 235, 240];

/// Background of both bars.
pub fn bar_color([r, g, b]: [u8; 3], alpha: u8) -> Color {
    Color::from_rgba8(r, g, b, alpha)
}

/// Of both bars, at 96 DPI.
pub fn corner_radius(effect: Effect, wanted: u32) -> f32 {
    match effect {
        Effect::None => wanted.min(100) as f32,
        _ if wanted == 0 => 0.0,
        _ => crate::backdrop::RADIUS,
    }
}

/// Geometry derived from config + DPI + item count. Cheap to compute, so it is
/// rebuilt every frame instead of cached.
#[derive(Clone, Copy)]
pub struct Metrics {
    pub scale: f32,
    pub icon: f32,
    pub gap: f32,
    /// Maximum magnification of an icon under the cursor.
    pub zoom: f32,
    pub pad: f32,
    pub dot: f32,
    pub sep: f32,
    pub radius: f32,
    pub tip_h: f32,
    pub tip_gap: f32,
    pub bar_h: f32,
    pub headroom: f32,
    /// Gap below the bar.
    pub margin: f32,
}

impl Metrics {
    pub fn new(state: &AppState) -> Metrics {
        let scale = state.dpi as f32 / 96.0;
        let icon = state.config.icon_size_logical() * scale;
        Metrics {
            scale,
            icon,
            gap: (state.config.dock_gap_logical() * scale).round(),
            zoom: state.config.zoom(),
            pad: (8.0 * scale).round(),
            dot: (6.0 * scale).round(),
            sep: (1.0 * scale).max(1.0).round(),
            radius: (corner_radius(state.config.dock_effect, state.config.dock_radius) * scale)
                .round(),
            tip_h: (22.0 * scale).round(),
            tip_gap: (6.0 * scale).round(),
            bar_h: 0.0,
            headroom: 0.0,
            margin: (state.config.dock_margin_logical() * scale).round(),
        }
        .finish()
    }

    fn finish(mut self) -> Metrics {
        self.bar_h = self.pad * 2.0 + self.icon + self.dot;
        self.headroom = self.icon * (self.zoom - 1.0);
        self
    }

    pub fn window_height(&self) -> i32 {
        (self.tip_h + self.tip_gap + self.headroom + self.bar_h + self.margin).ceil() as i32
    }

    /// Window width: the base layout plus slack so the magnification fits
    /// without resizing every frame.
    pub fn window_width(&self, item_count: usize, has_separator: bool) -> i32 {
        let base = self.content_width(item_count, has_separator, item_count as f32);
        (base + self.icon * 2.5).ceil() as i32
    }

    fn content_width(&self, item_count: usize, has_separator: bool, scale_sum: f32) -> f32 {
        if item_count == 0 {
            return self.pad * 2.0;
        }
        let gaps = self.gap * (item_count - 1) as f32;
        let sep_extra = if has_separator {
            self.sep + self.gap
        } else {
            0.0
        };
        self.icon * scale_sum + gaps + self.pad * 2.0 + sep_extra
    }

    /// Y of the icons' bottom edge (they grow upwards from here).
    pub fn icon_baseline(&self, window_height: f32) -> f32 {
        window_height - self.margin - self.pad - self.dot
    }

    pub fn bar_top(&self, window_height: f32) -> f32 {
        window_height - self.margin - self.bar_h
    }
}

/// Index of the first built-in item (Recycle Bin/Desktop), which is where the
/// separator goes. `None` if there is none.
pub fn separator_index(state: &AppState) -> Option<usize> {
    let idx = state.items.iter().position(|i| i.source.is_builtin())?;
    // Without pins on its left, a leading separator separates nothing.
    (idx > 0).then_some(idx)
}

/// Recomputes `base_x` (horizontal center) of each item for the current scales.
/// The content is re-centered in the window, which never moves.
pub fn relayout(state: &mut AppState) {
    let m = Metrics::new(state);
    let n = state.items.len();
    if n == 0 {
        return;
    }
    let sep_index = separator_index(state);
    let scale_sum: f32 = state.items.iter().map(|i| i.scale).sum();
    let total = m.content_width(n, sep_index.is_some(), scale_sum);

    let mut x = (state.win_w as f32 - total) / 2.0 + m.pad;
    for i in 0..n {
        if sep_index == Some(i) {
            x += m.sep + m.gap;
        }
        let w = m.icon * state.items[i].scale;
        state.items[i].base_x = x + w / 2.0;
        x += w + m.gap;
    }
}

/// Item under the given point, in client coordinates. The sensitive band
/// reaches the bottom edge of the window, so the bottom padding also counts as
/// part of the icon, as on macOS.
pub fn hit_test(state: &AppState, x: f32, y: f32) -> Option<usize> {
    let m = Metrics::new(state);
    let h = state.win_h as f32;
    let baseline = m.icon_baseline(h) + state.autohide.offset;
    if y > h || y < baseline - m.icon * m.zoom {
        return None;
    }
    state.items.iter().position(|item| {
        let w = m.icon * item.scale;
        x >= item.base_x - w / 2.0 && x <= item.base_x + w / 2.0 && y >= baseline - w
    })
}

pub fn draw(state: &mut AppState) {
    relayout(state);

    let m = Metrics::new(state);
    let h = state.win_h as f32;
    let offset = state.autohide.offset;
    let baseline = m.icon_baseline(h) + offset;
    let bar_top = m.bar_top(h) + offset;
    let sep_index = separator_index(state);
    let alpha = crate::config::alpha(state.config.dock_opacity);
    let color = bar_color(state.config.color("dock_color"), alpha);
    let autohide = state.config.autohide;
    let borders = state.config.borders;
    let hidden = state.autohide.phase == crate::AutohidePhase::Hidden;

    // Disjoint fields: we have to destructure to paint on `pixmap` while
    // reading `items` and `icon_cache`.
    let AppState {
        pixmap,
        items,
        icon_cache,
        tooltip,
        text: text_renderer,
        bar,
        win_w,
        ..
    } = state;
    let win_w = *win_w as f32;

    pixmap.fill(Color::TRANSPARENT);
    *bar = None;
    let (Some(first), Some(last)) = (items.first(), items.last()) else {
        return;
    };

    // --- background bar ---------------------------------------------------
    let left = (first.base_x - m.icon * first.scale / 2.0 - m.pad).max(0.0);
    let right = (last.base_x + m.icon * last.scale / 2.0 + m.pad).min(win_w);

    if hidden {
        // Fully hidden, but with alpha 1 rather than 0: invisible to the eye
        // and enough for Windows to keep sending it the mouse.
        if let Some(rect) = Rect::from_ltrb(left, h - REVEAL_PX, right, h) {
            fill_rect(pixmap, rect, Color::from_rgba8(0, 0, 0, 1));
        }
        return;
    }

    let bottom = bar_top + m.bar_h;
    // The mouse has to be able to cross the gap without the dock hiding again.
    if autohide && let Some(rect) = Rect::from_ltrb(left, bottom, right, h) {
        fill_rect(pixmap, rect, Color::from_rgba8(0, 0, 0, 1));
    }
    if let Some(rect) = Rect::from_ltrb(left, bar_top, right, bottom) {
        *bar = Some(rect);
        fill_rounded(pixmap, rect, m.radius, color);
        // 1px inner border: gives it the relief of the macOS dock without
        // needing blur or shadows.
        // Against the screen edge the bottom line stays out of sight.
        let line = if m.margin > 0.0 { bottom - 1.0 } else { bottom };
        if borders
            && let Some(inner) = Rect::from_ltrb(left + 1.0, bar_top + 1.0, right - 1.0, line)
        {
            stroke_rounded(
                pixmap,
                inner,
                m.radius,
                Color::from_rgba8(255, 255, 255, 28),
                m.scale,
            );
        }
    }

    // --- separator --------------------------------------------------------
    if let Some(idx) = sep_index
        && let Some(item) = items.get(idx)
    {
        // `relayout` reserves `sep + gap` before this item, so the separator's
        // slot starts one `gap` to the left of its edge.
        let sx = item.base_x - m.icon * item.scale / 2.0 - m.gap - m.sep;
        if let Some(rect) = Rect::from_ltrb(
            sx,
            bar_top + m.pad,
            sx + m.sep,
            bar_top + m.bar_h - m.pad * 0.5,
        ) {
            fill_rect(pixmap, rect, Color::from_rgba8(255, 255, 255, 36));
        }
    }

    // --- icons and "open" dots --------------------------------------------
    for item in items.iter() {
        let w = m.icon * item.scale;
        let Some(icon) = icon_cache.get(&item.icon_key) else {
            continue;
        };
        let px = item.base_x - w / 2.0;
        let py = baseline - w;

        // At rest the copy comes straight from the prescaled icon, unfiltered.
        // Bilinear filtering, and the 128px original, are reserved for the two
        // or three neighbors that are actually magnified, which keeps hovering
        // cheap even if the dock has many pins.
        match icon
            .base
            .as_ref()
            .filter(|_| (item.scale - 1.0).abs() < 0.01)
        {
            Some(base) => pixmap.draw_pixmap(
                px.round() as i32,
                py.round() as i32,
                base.as_ref(),
                &PixmapPaint {
                    quality: FilterQuality::Nearest,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            ),
            None => {
                let k = w / icon.source.width() as f32;
                pixmap.draw_pixmap(
                    0,
                    0,
                    icon.source.as_ref(),
                    &PixmapPaint {
                        quality: FilterQuality::Bilinear,
                        ..Default::default()
                    },
                    Transform::from_row(k, 0.0, 0.0, k, px, py),
                    None,
                );
            }
        }

        if !item.windows.is_empty() {
            let r = (1.8 * m.scale).max(1.5);
            let cy = baseline + m.dot / 2.0;
            let mut pb = PathBuilder::new();
            pb.push_circle(item.base_x, cy, r);
            if let Some(path) = pb.finish() {
                pixmap.fill_path(
                    &path,
                    &solid(Color::from_rgba8(235, 235, 245, 230)),
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
    }

    // --- tooltip ----------------------------------------------------------
    if tooltip.visible
        && let Some(idx) = tooltip.hovered
        && let Some(item) = items.get(idx)
        && let Some(renderer) = text_renderer
    {
        let text = &item.display_name;
        let pad = 10.0 * m.scale;
        let w = (renderer.measure(Font::Text, text).0 as f32 + pad * 2.0).min(win_w - 4.0);
        let x = (item.base_x - w / 2.0).clamp(2.0, (win_w - w - 2.0).max(2.0));
        let y = offset;

        if let Some(rect) = Rect::from_ltrb(x, y, x + w, y + m.tip_h) {
            fill_rounded(
                pixmap,
                rect,
                (m.tip_h / 2.0).min(m.radius),
                Color::from_rgba8(32, 32, 38, 255),
            );
            renderer.draw(
                pixmap,
                Font::Text,
                text,
                (x + pad) as i32,
                (y + m.tip_h / 2.0) as i32,
                WHITE,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

fn solid(color: Color) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(color),
        anti_alias: true,
        ..Default::default()
    }
}

/// Replaces what was there instead of compositing on top.
pub fn clear_rect(pixmap: &mut Pixmap, rect: Rect, color: Color) {
    let paint = Paint {
        blend_mode: tiny_skia::BlendMode::Source,
        ..solid(color)
    };
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

pub fn fill_rect(pixmap: &mut Pixmap, rect: Rect, color: Color) {
    pixmap.fill_rect(rect, &solid(color), Transform::identity(), None);
}

fn rounded_path(rect: Rect, radius: f32) -> Option<tiny_skia::Path> {
    let r = radius
        .min(rect.width() / 2.0)
        .min(rect.height() / 2.0)
        .max(0.0);
    let (l, t, rt, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    // Bézier factor that approximates a quarter circle.
    let c = r * 0.5523;

    let mut pb = PathBuilder::new();
    pb.move_to(l + r, t);
    pb.line_to(rt - r, t);
    pb.cubic_to(rt - r + c, t, rt, t + r - c, rt, t + r);
    pb.line_to(rt, b - r);
    pb.cubic_to(rt, b - r + c, rt - r + c, b, rt - r, b);
    pb.line_to(l + r, b);
    pb.cubic_to(l + r - c, b, l, b - r + c, l, b - r);
    pb.line_to(l, t + r);
    pb.cubic_to(l, t + r - c, l + r - c, t, l + r, t);
    pb.close();
    pb.finish()
}

pub fn fill_rounded(pixmap: &mut Pixmap, rect: Rect, radius: f32, color: Color) {
    if let Some(path) = rounded_path(rect, radius) {
        pixmap.fill_path(
            &path,
            &solid(color),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// Image at its natural size with rounded corners.
pub fn draw_rounded(pixmap: &mut Pixmap, image: &Pixmap, x: i32, y: i32, radius: f32) {
    let (w, h) = (image.width() as f32, image.height() as f32);
    let path = Rect::from_xywh(x as f32, y as f32, w, h).and_then(|r| rounded_path(r, radius));
    if let Some(path) = path {
        let paint = Paint {
            shader: tiny_skia::Pattern::new(
                image.as_ref(),
                tiny_skia::SpreadMode::Pad,
                FilterQuality::Nearest,
                1.0,
                Transform::from_translate(x as f32, y as f32),
            ),
            anti_alias: true,
            ..Default::default()
        };
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// Image cut to a rounded rect. `place` says where it goes and at what size.
pub fn draw_image(
    pixmap: &mut Pixmap,
    image: &Pixmap,
    rect: Rect,
    radius: f32,
    place: Transform,
    opacity: f32,
) {
    let Some(path) = rounded_path(rect, radius) else {
        return;
    };
    let quality = if place.is_translate() {
        FilterQuality::Nearest
    } else {
        FilterQuality::Bilinear
    };
    let paint = Paint {
        shader: tiny_skia::Pattern::new(
            image.as_ref(),
            tiny_skia::SpreadMode::Pad,
            quality,
            opacity,
            place,
        ),
        anti_alias: true,
        ..Default::default()
    };
    let whole = Transform::identity();
    pixmap.fill_path(&path, &paint, FillRule::Winding, whole, None);
}

/// Thin stroke along the rounded outline.
pub fn stroke_rounded(pixmap: &mut Pixmap, rect: Rect, radius: f32, color: Color, scale: f32) {
    if let Some(path) = rounded_path(rect, radius) {
        let stroke = tiny_skia::Stroke {
            width: (1.0 * scale).max(1.0),
            ..Default::default()
        };
        pixmap.stroke_path(&path, &solid(color), &stroke, Transform::identity(), None);
    }
}
