use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tiny_skia::{IntSize, Pixmap};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::IRandomAccessStreamReference;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPRGBA, IWICImagingFactory,
    WICBitmapInterpolationModeFant, WICConvertBitmapSource, WICDecodeMetadataCacheOnDemand,
    WICRect,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IStream,
};
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::Result;

/// Sent to the topbar window when `current()` changes.
pub const WM_APP_MEDIA: u32 = WM_APP + 12;

/// A song change brings several notifications in a row, and the first ones tend
/// to carry incomplete data.
const SETTLE: Duration = Duration::from_millis(120);

#[derive(Clone, PartialEq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub cover: Option<Arc<Pixmap>>,
    /// The same cover, for the card.
    pub art: Option<Arc<Pixmap>>,
}

/// Where the song was when the app last said so.
#[derive(Clone, Copy)]
struct Timeline {
    position: f64,
    length: f64,
    at: Instant,
    playing: bool,
}

enum Event {
    /// Something changed in a session.
    Changed,
    /// An app that plays media was opened or closed.
    Sessions,
    /// The song jumped, or the app reports where it is.
    Moved,
    TogglePlay,
    /// In seconds.
    Seek(f64),
    Previous,
    Next,
}

static WORKER: OnceLock<Sender<Event>> = OnceLock::new();
static CURRENT: Mutex<Option<Track>> = Mutex::new(None);
static TIMELINE: Mutex<Option<Timeline>> = Mutex::new(None);
/// Side of the cover in the card, compared to the one in the bar.
const ART_RATIO: f32 = 72.0 / 20.0;
/// Window to notify; 0 if the topbar is closed.
static TARGET: AtomicIsize = AtomicIsize::new(0);
/// Side of the cover in physical pixels. It is scaled just once, here and with
/// a good filter, and then drawn as is.
static COVER_PX: AtomicU32 = AtomicU32::new(20);

pub fn start(hwnd: HWND) {
    TARGET.store(hwnd.0 as isize, Ordering::Release);
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = channel();
        let events = tx.clone();
        std::thread::spawn(move || {
            if let Err(e) = run(&events, &rx) {
                crate::util::dbg_log!("multimedia: {e}");
            }
        });
        tx
    });
    let _ = worker.send(Event::Sessions);
}

pub fn set_cover_size(px: u32) {
    if COVER_PX.swap(px.max(1), Ordering::AcqRel) != px
        && let Some(worker) = WORKER.get()
    {
        let _ = worker.send(Event::Changed);
    }
}

pub fn stop() {
    TARGET.store(0, Ordering::Release);
}

pub fn current() -> Option<Track> {
    CURRENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Position and length of the song, in seconds. `None` if the app does not say.
pub fn timeline() -> Option<(f64, f64)> {
    let timeline = *TIMELINE.lock().unwrap_or_else(PoisonError::into_inner);
    timeline.map(|t| {
        let since = if t.playing {
            t.at.elapsed().as_secs_f64()
        } else {
            0.0
        };
        ((t.position + since).clamp(0.0, t.length), t.length)
    })
}

pub fn seek(seconds: f64) {
    // Shown right away: the app takes a while to confirm it.
    if let Some(t) = &mut *TIMELINE.lock().unwrap_or_else(PoisonError::into_inner) {
        t.position = seconds;
        t.at = Instant::now();
    }
    if let Some(worker) = WORKER.get() {
        let _ = worker.send(Event::Seek(seconds));
    }
}

/// Pauses or resumes what is being shown.
pub fn toggle_play() {
    if let Some(worker) = WORKER.get() {
        let _ = worker.send(Event::TogglePlay);
    }
}

pub fn previous() {
    if let Some(worker) = WORKER.get() {
        let _ = worker.send(Event::Previous);
    }
}

pub fn next() {
    if let Some(worker) = WORKER.get() {
        let _ = worker.send(Event::Next);
    }
}

/// Session we are subscribed to. Dropping it cancels the notifications.
struct Watched {
    session: Session,
    properties: Option<i64>,
    playback: Option<i64>,
    timeline: Option<i64>,
}

impl Watched {
    fn new(session: Session, events: &Sender<Event>) -> Watched {
        let tx = events.clone();
        let properties = session
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = tx.send(Event::Changed);
                Ok(())
            }))
            .ok();
        let tx = events.clone();
        let playback = session
            .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                let _ = tx.send(Event::Changed);
                Ok(())
            }))
            .ok();
        let tx = events.clone();
        let timeline = session
            .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = tx.send(Event::Moved);
                Ok(())
            }))
            .ok();
        Watched {
            session,
            properties,
            playback,
            timeline,
        }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        if let Some(token) = self.properties {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.timeline {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }
}

fn run(events: &Sender<Event>, inbox: &Receiver<Event>) -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let manager = Manager::RequestAsync()?.join()?;
    let tx = events.clone();
    manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
        let _ = tx.send(Event::Sessions);
        Ok(())
    }))?;
    let tx = events.clone();
    manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
        let _ = tx.send(Event::Changed);
        Ok(())
    }))?;

    let mut watched: Vec<Watched> = Vec::new();
    let mut shown: Option<Session> = None;
    while let Ok(first) = inbox.recv() {
        // Reading the song again brings its cover: not needed if it only moved.
        let mut only_moved = true;
        let mut handle = |event| {
            only_moved &= matches!(event, Event::Moved | Event::Seek(_));
            match event {
                Event::Changed | Event::Moved => {}
                Event::Sessions => {
                    watched.clear();
                    if let Ok(sessions) = manager.GetSessions() {
                        watched.extend(sessions.into_iter().map(|s| Watched::new(s, events)));
                    }
                }
                Event::TogglePlay => {
                    if let Some(session) = &shown {
                        let _ = session.TryTogglePlayPauseAsync();
                    }
                }
                Event::Seek(seconds) => {
                    if let Some(session) = &shown {
                        let ticks = (seconds * TICKS) as i64;
                        let _ = session.TryChangePlaybackPositionAsync(ticks);
                    }
                }
                Event::Previous => {
                    if let Some(session) = &shown {
                        let _ = session.TrySkipPreviousAsync();
                    }
                }
                Event::Next => {
                    if let Some(session) = &shown {
                        let _ = session.TrySkipNextAsync();
                    }
                }
            }
        };
        handle(first);
        std::thread::sleep(SETTLE);
        inbox.try_iter().for_each(&mut handle);

        if !only_moved {
            shown = pick(&manager, &watched);
        }
        *TIMELINE.lock().unwrap_or_else(PoisonError::into_inner) =
            shown.as_ref().and_then(read_timeline);
        if only_moved {
            continue;
        }
        publish(shown.as_ref().and_then(|s| read(s).ok().flatten()));
    }
    Ok(())
}

fn status(session: &Session) -> Option<Status> {
    session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()
}

/// Units per second of the times Windows gives.
const TICKS: f64 = 10_000_000.0;

fn read_timeline(session: &Session) -> Option<Timeline> {
    let timeline = session.GetTimelineProperties().ok()?;
    let start = timeline.StartTime().ok()?.duration;
    let length = (timeline.EndTime().ok()?.duration - start) as f64 / TICKS;
    if length < 1.0 {
        return None;
    }
    let position = (timeline.Position().ok()?.duration - start) as f64 / TICKS;
    // Counted from 1601, like the clock of Windows.
    let updated = timeline.LastUpdatedTime().ok()?.universal_time as f64 / TICKS;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let age = now.as_secs_f64() + 11_644_473_600.0 - updated;
    let playing = status(session) == Some(Status::Playing);
    // Some apps never fill it in.
    let age = if playing && (0.0..length).contains(&age) {
        age
    } else {
        0.0
    };
    Some(Timeline {
        position: position + age,
        length,
        at: Instant::now(),
        playing,
    })
}

/// The one Windows considers current, unless it is paused and another is
/// playing.
fn pick(manager: &Manager, watched: &[Watched]) -> Option<Session> {
    let current = manager.GetCurrentSession().ok();
    let playing = |s: &Session| status(s) == Some(Status::Playing);
    if current.as_ref().is_some_and(playing) {
        return current;
    }
    watched
        .iter()
        .map(|w| &w.session)
        .find(|s| playing(s))
        .cloned()
        .or(current)
}

fn read(session: &Session) -> Result<Option<Track>> {
    let status = status(session);
    if !matches!(
        status,
        Some(Status::Playing | Status::Paused | Status::Changing)
    ) {
        return Ok(None);
    }
    let media = session.TryGetMediaPropertiesAsync()?.join()?;
    let title = one_line(&media.Title()?.to_string_lossy());
    if title.is_empty() {
        return Ok(None);
    }
    let covers = media.Thumbnail().and_then(|t| decode(&t));
    let [cover, art] = covers.unwrap_or_default();
    Ok(Some(Track {
        title,
        artist: one_line(&media.Artist().unwrap_or_default().to_string_lossy()),
        playing: status != Some(Status::Paused),
        cover: cover.map(Arc::new),
        art: art.map(Arc::new),
    }))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn publish(track: Option<Track>) {
    {
        let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
        if *current == track {
            return;
        }
        *current = track;
    }
    let hwnd = HWND(TARGET.load(Ordering::Acquire) as *mut _);
    if !hwnd.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_MEDIA, WPARAM(0), LPARAM(0));
        }
    }
}

/// The cover for the bar and the one for the card.
fn decode(thumbnail: &IRandomAccessStreamReference) -> Result<[Option<Pixmap>; 2]> {
    let side = COVER_PX.load(Ordering::Acquire);
    let sides = [side, (side as f32 * ART_RATIO).round() as u32];
    let stream = thumbnail.OpenReadAsync()?.join()?;
    unsafe {
        let stream: IStream = CreateStreamOverRandomAccessStream(&stream)?;
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let frame = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        let square = wic.CreateBitmapClipper()?;
        square.Initialize(&frame, &center_square(w, h))?;
        let scaled = |side: u32| -> Result<Option<Pixmap>> {
            let scaled = wic.CreateBitmapScaler()?;
            scaled.Initialize(&square, side, side, WICBitmapInterpolationModeFant)?;
            let rgba = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPRGBA, &scaled)?;
            let mut pixels = vec![0; (side * side * 4) as usize];
            rgba.CopyPixels(std::ptr::null(), side * 4, &mut pixels)?;
            Ok(IntSize::from_wh(side, side).and_then(|size| Pixmap::from_vec(pixels, size)))
        };
        Ok([scaled(sides[0])?, scaled(sides[1])?])
    }
}

/// Videos have landscape thumbnails: the center is used.
fn center_square(width: u32, height: u32) -> WICRect {
    let side = width.min(height);
    WICRect {
        X: ((width - side) / 2) as i32,
        Y: ((height - side) / 2) as i32,
        Width: side as i32,
        Height: side as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_the_center() {
        let r = center_square(480, 360);
        assert_eq!((r.X, r.Y, r.Width, r.Height), (60, 0, 360, 360));
        let r = center_square(300, 300);
        assert_eq!((r.X, r.Y, r.Width, r.Height), (0, 0, 300, 300));
    }

    #[test]
    fn titles_fit_in_one_line() {
        assert_eq!(one_line("  Hola\r\n mundo "), "Hola mundo");
    }
}
