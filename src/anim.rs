//! Clock and curves shared by everything that opens, closes or slides.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW, WM_APP,
};
use windows::core::BOOL;

/// The screen is about to be refreshed: time to draw the next frame.
pub const WM_APP_FRAME: u32 = WM_APP + 40;

thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(true) };
}

pub fn set_enabled(enabled: bool) {
    ENABLED.set(enabled);
}

/// Neither the config nor Windows ask for no animations.
pub fn enabled() -> bool {
    let mut system = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut system).cast()),
            Default::default(),
        );
    }
    ENABLED.get() && system.as_bool()
}

/// Sends `WM_APP_FRAME` at the pace of the screen until dropped. Timers do not
/// go beyond 64 per second, and not evenly.
pub struct Frames {
    stop: Arc<AtomicBool>,
    /// The previous one has not been handled: no need for another.
    pending: Arc<AtomicBool>,
}

impl Frames {
    pub fn start(hwnd: HWND) -> Frames {
        let stop = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));
        let frames = Frames {
            stop: stop.clone(),
            pending: pending.clone(),
        };
        let hwnd = hwnd.0 as isize;
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let before = Instant::now();
                let waited = unsafe { DwmFlush() }.is_ok();
                // With the screen off it may return right away.
                if !waited || before.elapsed() < Duration::from_millis(1) {
                    std::thread::sleep(Duration::from_millis(7));
                }
                if !pending.swap(true, Ordering::AcqRel) {
                    let hwnd = HWND(hwnd as *mut _);
                    let sent =
                        unsafe { PostMessageW(Some(hwnd), WM_APP_FRAME, WPARAM(0), LPARAM(0)) };
                    if sent.is_err() {
                        return;
                    }
                }
            }
        });
        frames
    }

    /// Called when handling `WM_APP_FRAME`.
    pub fn next(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Curve {
    /// Starts fast and slows down.
    Out,
    /// Starts slow and speeds up.
    In,
    /// Goes slightly past the end and comes back.
    Spring,
    /// Starts slow, slows down for longer, and never goes past the end.
    Glide,
}

/// A value on its way from one number to another. It depends on the time, not
/// on the frames: a slow one does not slow it down.
#[derive(Clone, Copy)]
pub struct Motion {
    from: f32,
    to: f32,
    start: Instant,
    time: Duration,
    curve: Curve,
}

impl Motion {
    pub fn ease(from: f32, to: f32, ms: u64) -> Motion {
        Motion {
            from,
            to,
            start: Instant::now(),
            time: Duration::from_millis(if enabled() { ms } else { 0 }),
            curve: Curve::Out,
        }
    }

    /// For what goes away: it is gone before it stops.
    pub fn leave(from: f32, to: f32, ms: u64) -> Motion {
        Motion {
            curve: Curve::In,
            ..Motion::ease(from, to, ms)
        }
    }

    pub fn spring(from: f32, to: f32, ms: u64) -> Motion {
        Motion {
            curve: Curve::Spring,
            ..Motion::ease(from, to, ms)
        }
    }

    /// For large shapes, where a sudden start or a bounce is too much.
    pub fn glide(from: f32, to: f32, ms: u64) -> Motion {
        Motion {
            curve: Curve::Glide,
            ..Motion::ease(from, to, ms)
        }
    }

    pub fn value(&self) -> f32 {
        self.at(self.start.elapsed())
    }

    pub fn done(&self) -> bool {
        self.start.elapsed() >= self.time
    }

    fn at(&self, elapsed: Duration) -> f32 {
        if elapsed >= self.time {
            return self.to;
        }
        let t = elapsed.as_secs_f32() / self.time.as_secs_f32();
        let k = match self.curve {
            Curve::Out => 1.0 - (1.0 - t).powi(4),
            Curve::In => t * t,
            Curve::Glide => {
                // A spring with just enough damping not to bounce.
                const SPEED: f32 = 9.0;
                let at = |t: f32| 1.0 - (1.0 + SPEED * t) * (-SPEED * t).exp();
                at(t) / at(1.0)
            }
            Curve::Spring => {
                // It has settled by the end.
                const DAMPING: f32 = 6.4;
                const FREQUENCY: f32 = 5.0;
                let (sin, cos) = (FREQUENCY * t).sin_cos();
                1.0 - (-DAMPING * t).exp() * (cos + DAMPING / FREQUENCY * sin)
            }
        };
        lerp(self.from, self.to, k)
    }
}

pub fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// Makes the whole image more transparent.
pub fn fade(pixmap: &mut Pixmap, opacity: f32) {
    let k = (opacity.clamp(0.0, 1.0) * 256.0) as u32;
    if k < 256 {
        for byte in pixmap.data_mut() {
            *byte = (*byte as u32 * k / 256) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motions_start_and_end_where_they_should() {
        let all = [Motion::ease, Motion::leave, Motion::spring, Motion::glide];
        for motion in all.map(|new| new(2.0, 5.0, 200)) {
            let motion = Motion {
                time: Duration::from_millis(200),
                ..motion
            };
            let at = |ms| motion.at(Duration::from_millis(ms));
            assert!((at(0) - 2.0).abs() < 0.01);
            assert!((at(199) - 5.0).abs() < 0.04);
            assert_eq!(at(200), 5.0);
            let most = (0..200).map(at).fold(0.0, f32::max);
            assert!(most < 5.3);
            assert_eq!(most > 5.05, motion.curve == Curve::Spring);
        }
    }
}
