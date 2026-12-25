use std::f32::consts::PI;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient,
    IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole,
    eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::Result;

/// Sent to the topbar when `levels()` changes.
pub const WM_APP_LEVELS: u32 = WM_APP + 13;

pub const BANDS: usize = 5;
/// Maximum value of each level. Few steps, so a change that would not be
/// visible is not repainted either.
pub const FULL: u8 = 32;

const RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const WINDOW: usize = 2048;
/// Band limits, in Hz.
const EDGES: [f32; BANDS + 1] = [40.0, 150.0, 400.0, 1_000.0, 3_000.0, 10_000.0];
const FRAME: Duration = Duration::from_millis(33);
/// How much of its height a bar keeps per frame when falling; rising is
/// immediate.
const FALL: f32 = 0.82;
/// How much each band's volume reference keeps per frame.
const PEAK_FALL: f32 = 0.997;
/// Below this is silence.
const FLOOR: f32 = 0.0005;
/// How often to check whether the output changed (headphones, speakers…).
const DEVICE_CHECK: Duration = Duration::from_secs(2);

enum Command {
    Start,
    Stop,
}

static WORKER: OnceLock<Sender<Command>> = OnceLock::new();
static TARGET: AtomicIsize = AtomicIsize::new(0);
static LEVELS: [AtomicU8; BANDS] = [const { AtomicU8::new(0) }; BANDS];
/// There is an unhandled notification: no need for another.
static POSTED: AtomicBool = AtomicBool::new(false);

pub fn start(hwnd: HWND) {
    aim(hwnd);
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || run(&rx));
        tx
    });
    let _ = worker.send(Command::Start);
}

fn aim(hwnd: HWND) {
    if TARGET.swap(hwnd.0 as isize, Ordering::AcqRel) != hwnd.0 as isize {
        // One sent to a window that was destroyed is never handled.
        POSTED.store(false, Ordering::Release);
    }
}

/// The bars fall on their own until they settle, and then the thread sleeps.
pub fn stop() {
    if let Some(worker) = WORKER.get() {
        let _ = worker.send(Command::Stop);
    }
}

/// Current levels, from 0 to `FULL`.
pub fn levels() -> [u8; BANDS] {
    POSTED.store(false, Ordering::Release);
    std::array::from_fn(|i| LEVELS[i].load(Ordering::Acquire))
}

fn publish(levels: &[f32; BANDS]) {
    let mut changed = false;
    for (slot, level) in LEVELS.iter().zip(levels) {
        let value = (level.clamp(0.0, 1.0) * FULL as f32).round() as u8;
        changed |= slot.swap(value, Ordering::AcqRel) != value;
    }
    if changed && !POSTED.swap(true, Ordering::AcqRel) {
        let hwnd = HWND(TARGET.load(Ordering::Acquire) as *mut _);
        let sent = unsafe { PostMessageW(Some(hwnd), WM_APP_LEVELS, WPARAM(0), LPARAM(0)) };
        if sent.is_err() {
            POSTED.store(false, Ordering::Release);
        }
    }
}

fn run(inbox: &Receiver<Command>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut meter = Meter::new();
    while let Ok(command) = inbox.recv() {
        if matches!(command, Command::Start) {
            animate(inbox, &mut meter);
        }
    }
}

/// Measures and publishes until `Stop` arrives and the bars finish falling.
fn animate(inbox: &Receiver<Command>, meter: &mut Meter) {
    let mut capture = Capture::open().ok();
    let mut checked = Instant::now();
    let mut stopping = false;
    loop {
        match inbox.recv_timeout(FRAME) {
            Ok(Command::Start) => stopping = false,
            Ok(Command::Stop) => stopping = true,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let heard = match capture.as_ref().map(|c| c.drain(&mut meter.samples)) {
            Some(Ok(heard)) => heard,
            // It stops working for good when the format of the device changes:
            // the next check opens it again.
            Some(Err(_)) => {
                capture = None;
                false
            }
            None => false,
        };
        // With nothing playing Windows delivers no data: don't keep measuring
        // the last samples.
        if stopping || !heard {
            meter.idle();
        } else {
            meter.measure();
        }
        publish(&meter.levels);
        if stopping && meter.levels.iter().all(|&l| l == 0.0) {
            return;
        }
        if checked.elapsed() >= DEVICE_CHECK {
            checked = Instant::now();
            let current = default_device().and_then(|d| device_id(&d)).ok();
            if capture.as_ref().map(|c| &c.device) != current.as_ref() {
                capture = Capture::open().ok();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Capture
// ---------------------------------------------------------------------------

fn default_device() -> Result<IMMDevice> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices.GetDefaultAudioEndpoint(eRender, eConsole)
    }
}

fn device_id(device: &IMMDevice) -> Result<Vec<u16>> {
    unsafe {
        let id = device.GetId()?;
        let owned = id.as_wide().to_vec();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(owned)
    }
}

struct Capture {
    device: Vec<u16>,
    client: IAudioClient,
    packets: IAudioCaptureClient,
}

impl Capture {
    fn open() -> Result<Capture> {
        const BITS: u16 = 32;
        const IEEE_FLOAT: u16 = 3;
        let block = CHANNELS as u16 * BITS / 8;
        // Fixed format: Windows converts from whatever the device uses.
        let format = WAVEFORMATEX {
            wFormatTag: IEEE_FLOAT,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * block as u32,
            nBlockAlign: block,
            wBitsPerSample: BITS,
            cbSize: 0,
        };
        /// 200 ms, in units of 100 ns.
        const BUFFER: i64 = 2_000_000;
        let device = default_device()?;
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER,
                0,
                &format,
                None,
            )?;
            let packets = client.GetService()?;
            client.Start()?;
            Ok(Capture {
                device: device_id(&device)?,
                client,
                packets,
            })
        }
    }

    /// Moves what was captured into `samples`, in mono. Returns whether there
    /// was anything.
    fn drain(&self, samples: &mut Vec<f32>) -> Result<bool> {
        let mut heard = false;
        unsafe {
            while self.packets.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0, 0);
                self.packets
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let count = frames as usize;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    samples.resize(samples.len() + count, 0.0);
                } else {
                    // SAFETY: WASAPI delivers `frames` frames in the format we
                    // asked for, valid until `ReleaseBuffer`.
                    let pcm = std::slice::from_raw_parts(data.cast::<f32>(), count * CHANNELS);
                    samples.extend(
                        pcm.as_chunks::<CHANNELS>()
                            .0
                            .iter()
                            .map(|c| c.iter().sum::<f32>() / CHANNELS as f32),
                    );
                }
                self.packets.ReleaseBuffer(frames)?;
                heard = true;
            }
        }
        let extra = samples.len().saturating_sub(WINDOW);
        samples.drain(..extra);
        Ok(heard)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

// ---------------------------------------------------------------------------
// Measurement
// ---------------------------------------------------------------------------

struct Meter {
    /// Last `WINDOW` samples.
    samples: Vec<f32>,
    levels: [f32; BANDS],
    /// The loudest each band has been recently. Measuring against this makes
    /// the bars move the same at low volume, and keeps the treble, which always
    /// has less energy, from being flattened.
    peaks: [f32; BANDS],
}

impl Meter {
    fn new() -> Meter {
        Meter {
            samples: Vec::with_capacity(WINDOW * 2),
            levels: [0.0; BANDS],
            peaks: [FLOOR; BANDS],
        }
    }

    fn idle(&mut self) {
        self.samples.clear();
        self.settle([0.0; BANDS]);
    }

    fn measure(&mut self) {
        let mut re = vec![0.0; WINDOW];
        let start = WINDOW - self.samples.len().min(WINDOW);
        for (i, (out, sample)) in re[start..].iter_mut().zip(&self.samples).enumerate() {
            // Hann window: without it every tone leaks into all the bands.
            let phase = 2.0 * PI * (start + i) as f32 / WINDOW as f32;
            *out = sample * (0.5 - 0.5 * phase.cos());
        }
        let mut im = vec![0.0; WINDOW];
        fft(&mut re, &mut im);

        let bin = |hz: f32| (hz * WINDOW as f32 / RATE as f32).round() as usize;
        let target = std::array::from_fn(|band| {
            let energy: f32 = (bin(EDGES[band])..bin(EDGES[band + 1]))
                .map(|k| re[k] * re[k] + im[k] * im[k])
                .sum();
            let loudness = energy.sqrt() * 2.0 / WINDOW as f32;
            self.peaks[band] = (self.peaks[band] * PEAK_FALL).max(loudness).max(FLOOR);
            if loudness < FLOOR {
                0.0
            } else {
                loudness / self.peaks[band]
            }
        });
        self.settle(target);
    }

    fn settle(&mut self, target: [f32; BANDS]) {
        for (level, target) in self.levels.iter_mut().zip(target) {
            *level = target.max(*level * FALL);
            if *level < 0.01 {
                *level = 0.0;
            }
        }
    }
}

/// In-place radix-2 FFT. The length must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    let shift = usize::BITS - n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> shift;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut half = 1;
    while half < n {
        for k in 0..half {
            let (sin, cos) = (-PI * k as f32 / half as f32).sin_cos();
            for a in (k..n).step_by(half * 2) {
                let b = a + half;
                let (x, y) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                re[a] += x;
                im[a] += y;
            }
        }
        half *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, volume: f32) -> Vec<f32> {
        (0..WINDOW)
            .map(|i| volume * (2.0 * PI * hz * i as f32 / RATE as f32).sin())
            .collect()
    }

    #[test]
    fn each_tone_lights_its_band() {
        for (band, hz) in [90.0, 250.0, 700.0, 2_000.0, 6_000.0]
            .into_iter()
            .enumerate()
        {
            let mut meter = Meter::new();
            meter.peaks = [0.5; BANDS];
            meter.samples = tone(hz, 0.5);
            meter.measure();
            for (i, level) in meter.levels.iter().enumerate() {
                assert!((*level > 0.3) == (i == band), "{hz} Hz: {:?}", meter.levels);
            }
        }
    }

    #[test]
    fn a_lost_notification_does_not_silence_the_next_window() {
        aim(HWND(2 as *mut _));
        POSTED.store(true, Ordering::Release);
        aim(HWND(2 as *mut _));
        assert!(POSTED.load(Ordering::Acquire));
        aim(HWND(3 as *mut _));
        assert!(!POSTED.load(Ordering::Acquire));
    }

    #[test]
    fn bars_fall_to_zero_in_silence() {
        let mut meter = Meter::new();
        meter.samples = tone(700.0, 0.5);
        meter.measure();
        assert!(meter.levels[2] > 0.9);
        for _ in 0..30 {
            meter.idle();
        }
        assert_eq!(meter.levels, [0.0; BANDS]);
        meter.samples = vec![0.0; WINDOW];
        meter.measure();
        assert_eq!(meter.levels, [0.0; BANDS]);
    }
}
