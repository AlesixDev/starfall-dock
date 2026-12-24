//! Magnification and sliding, both as exponential smoothing towards a target.
//! There is no thread or runtime: the 16ms timer is armed only while something
//! is moving and killed as soon as everything settles (see
//! `window::ensure_anim_timer`), which is what keeps idle CPU at 0%.

use crate::render::{INFLUENCE_ICONS, MAX_MAG, Metrics};
use crate::{AppState, AutohidePhase};

/// Fraction of the remaining distance covered per frame.
const SMOOTHING: f32 = 0.33;
/// Below this we count as arrived and snap to the exact value; without a
/// threshold exponential smoothing never converges and the timer never dies.
const EPSILON: f32 = 0.002;

/// Recomputes each icon's `target_scale` from the cursor position, with a
/// cosine falloff over the horizontal distance.
pub fn update_targets(state: &mut AppState) {
    let m = Metrics::new(state);
    let influence = m.icon * INFLUENCE_ICONS;

    match state.cursor_x {
        Some(cx) => {
            for item in &mut state.items {
                let t = ((cx - item.base_x) / influence).clamp(-1.0, 1.0);
                // Cosine bell: 1.0 under the cursor, 0.0 at the edge of the
                // influence radius, with zero slope at both ends.
                let falloff = 0.5 * (1.0 + (std::f32::consts::PI * t).cos());
                item.target_scale = 1.0 + (MAX_MAG - 1.0) * falloff;
            }
        }
        None => {
            for item in &mut state.items {
                item.target_scale = 1.0;
            }
        }
    }
}

/// Advances one frame. Returns `true` if something is still moving, which is
/// the signal to keep the animation timer alive.
pub fn step(state: &mut AppState) -> bool {
    let mut moving = false;

    for item in &mut state.items {
        let diff = item.target_scale - item.scale;
        if diff.abs() <= EPSILON {
            if item.scale != item.target_scale {
                item.scale = item.target_scale;
                state.dirty = true;
            }
        } else {
            item.scale += diff * SMOOTHING;
            state.dirty = true;
            moving = true;
        }
    }

    let diff = state.autohide.target - state.autohide.offset;
    if diff.abs() <= 0.5 {
        if state.autohide.offset != state.autohide.target {
            state.autohide.offset = state.autohide.target;
            state.dirty = true;
        }
        // Even if nothing moved: returning to the dock before it starts hiding
        // must also end in `Shown`.
        let settled = match state.autohide.phase {
            AutohidePhase::SlidingOut => AutohidePhase::Hidden,
            AutohidePhase::SlidingIn => AutohidePhase::Shown,
            other => other,
        };
        if settled != state.autohide.phase {
            state.autohide.phase = settled;
            state.dirty = true;
        }
    } else {
        state.autohide.offset += diff * SMOOTHING;
        state.dirty = true;
        moving = true;
    }

    if state.dirty {
        crate::render::relayout(state);
    }
    moving
}
