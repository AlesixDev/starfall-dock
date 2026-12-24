//! The hover highlight, shared by the topbar and the menus: a single one that
//! slides from one button to another instead of jumping.

use tiny_skia::{Color, Pixmap, Rect};
use windows::Win32::Foundation::RECT;

use crate::render::fill_rounded;

pub const ANIM_MS: u32 = 16;
/// Fraction of the remaining distance covered per frame.
const SMOOTHING: f32 = 0.28;

/// `opacity` goes from 0 to 1.
pub fn hover_color(opacity: f32) -> Color {
    Color::from_rgba8(255, 255, 255, (30.0 * opacity).round() as u8)
}

/// Where a highlight is drawn: `[left, top, right, bottom]` in the window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spot {
    /// In the tray panel, or in the bar.
    pub in_panel: bool,
    pub edges: [f32; 4],
}

impl Spot {
    pub fn new(in_panel: bool, r: &RECT) -> Self {
        Spot {
            in_panel,
            edges: [r.left, r.top, r.right, r.bottom].map(|v| v as f32),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Highlight {
    pub spot: Spot,
    pub opacity: f32,
}

impl Highlight {
    /// Advances one frame towards `target`; `None` fades it out in place. The
    /// `bool` tells whether there is still some way to go.
    pub fn step(current: Option<Self>, target: Option<Spot>) -> (Option<Self>, bool) {
        let Some(target) = target else {
            let next = current
                .map(|h| Highlight {
                    opacity: h.opacity * (1.0 - SMOOTHING),
                    ..h
                })
                .filter(|h| h.opacity > 0.03);
            return (next, next.is_some());
        };
        // There is no path to slide along between the bar and the panel: it
        // just appears there.
        let mut next = current
            .filter(|h| h.spot.in_panel == target.in_panel)
            .unwrap_or(Highlight {
                spot: target,
                opacity: 0.0,
            });
        let mut moving = false;
        let mut ease = |value: &mut f32, to: f32, epsilon: f32| {
            *value += (to - *value) * SMOOTHING;
            if (to - *value).abs() <= epsilon {
                *value = to;
            } else {
                moving = true;
            }
        };
        for (edge, to) in next.spot.edges.iter_mut().zip(target.edges) {
            ease(edge, to, 0.25);
        }
        ease(&mut next.opacity, 1.0, 0.03);
        (Some(next), moving)
    }

    /// How much of a button's width it covers, taking its opacity into account.
    pub fn coverage(&self, from: i32, to: i32) -> f32 {
        let [left, _, right, _] = self.spot.edges;
        let overlap = right.min(to as f32) - left.max(from as f32);
        let width = (to - from).max(1) as f32;
        (overlap / width).clamp(0.0, 1.0) * self.opacity
    }

    pub fn draw(&self, pixmap: &mut Pixmap, radius: f32) {
        let [left, top, right, bottom] = self.spot.edges;
        if let Some(rect) = Rect::from_ltrb(left, top, right, bottom) {
            fill_rounded(pixmap, rect, radius, hover_color(self.opacity));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Highlight, Spot};

    fn settle(mut h: Option<Highlight>, target: Option<Spot>) -> Option<Highlight> {
        for _ in 0..60 {
            let (next, moving) = Highlight::step(h, target);
            h = next;
            if !moving {
                return h;
            }
        }
        panic!("el resaltado nunca se asienta");
    }

    #[test]
    fn highlight_slides_between_neighbours() {
        let spot = |in_panel, left, right| Spot {
            in_panel,
            edges: [left, 3.0, right, 27.0],
        };
        let (a, b) = (spot(false, 100.0, 150.0), spot(false, 150.0, 260.0));
        let on_a = settle(None, Some(a));
        assert_eq!(
            on_a,
            Some(Highlight {
                spot: a,
                opacity: 1.0
            })
        );

        // Halfway it is between the two, without losing opacity.
        let mid = Highlight::step(on_a, Some(b)).0.unwrap();
        assert!(mid.spot.edges[0] > 100.0 && mid.spot.edges[0] < 150.0);
        assert_eq!(mid.opacity, 1.0);
        assert_eq!(settle(on_a, Some(b)).unwrap().spot, b);

        // It does not slide to the panel: it appears in place.
        let cell = spot(true, 90.0, 126.0);
        assert_eq!(Highlight::step(on_a, Some(cell)).0.unwrap().spot, cell);

        assert_eq!(settle(on_a, None), None);
    }
}
