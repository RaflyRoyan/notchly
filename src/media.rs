//! Music: follows the current media session of Windows and controls it.
//!
//! One thread does all the work. It sleeps until a handler or a click sends it a
//! `Msg`; the handlers do nothing else.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::pin::pin;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as Properties,
    GlobalSystemMediaTransportControlsSessionPlaybackControls as Controls,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Storage::Streams::{Buffer, DataReader, IRandomAccessStream, InputStreamOptions};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapInterpolationModeFant, WICConvertBitmapSource, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::{HSTRING, Interface, Result};

use crate::state::{Cover, Event, MediaCommand, MediaInfo};
use crate::window::EventSink;

/// Longest side of a cover in pixels.
const COVER_SIDE: u32 = 128;
/// Larger thumbnails count as no cover, to bound the memory use.
const MAX_THUMBNAIL: u64 = 8 << 20;
const MAX_PIXELS: u64 = 4096 * 4096;
/// How long one refresh may wait for the player. A later answer starts a new
/// refresh, so this only has to be long enough for players that respond.
const PLAYER_TIMEOUT: Duration = Duration::from_secs(1);
/// Together with the time that Windows takes to fail, about two minutes.
const CONNECT_RETRIES: u32 = 5;
const CONNECT_PAUSE: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq)]
pub enum Msg {
    Refresh,
    Command(MediaCommand),
}

/// Controls the current media session.
pub struct MediaHandle {
    worker: Sender<Msg>,
}

impl MediaHandle {
    pub fn send(&self, command: MediaCommand) {
        // Without a worker there is no music to control.
        let _ = self.worker.send(Msg::Command(command));
    }
}

/// Starts following the current media session. Does not wait for Windows, and
/// the thread ends with the process.
pub fn start(sink: EventSink) -> MediaHandle {
    let (worker, messages) = channel();
    let refresh = worker.clone();
    // Without the thread, the pill shows that there is no music.
    let _ = std::thread::Builder::new()
        .name("media".into())
        .spawn(move || {
            if follow(&sink, refresh, &messages).is_err() {
                sink.send(Event::Media(None));
            }
        });
    MediaHandle { worker }
}

/// Runs the worker. Returns early only if Windows offers no media sessions.
fn follow(sink: &EventSink, refresh: Sender<Msg>, messages: &Receiver<Msg>) -> Result<()> {
    init_com()?;
    let manager = connect(&refresh)?;
    let _ = refresh.send(Msg::Refresh);

    let mut current: Option<Followed> = None;
    while let Ok(first) = messages.recv() {
        let (changed, commands) = coalesce(first, messages);
        // Commands were meant for the session on screen, so they go first.
        if let Some(followed) = &current {
            for command in commands {
                followed.perform(command);
            }
        }
        if changed {
            // Fails if there is no session.
            let session = manager.GetCurrentSession().ok();
            if current.as_ref().map(|f| &f.session) != session.as_ref() {
                let next = session.map(|session| Followed::new(session, &refresh));
                release(std::mem::replace(&mut current, next));
            }
            let waiter = Waiter::new(refresh.clone());
            sink.send(Event::Media(current.as_mut().map(|f| f.read(&waiter))));
        }
    }
    Ok(())
}

/// Fails while any player hangs, so this tries again a few times.
fn connect(refresh: &Sender<Msg>) -> Result<Manager> {
    let connect = || {
        let manager = Manager::RequestAsync()?.join()?;
        manager.CurrentSessionChanged(&on_change(refresh))?;
        Ok(manager)
    };
    for _ in 0..CONNECT_RETRIES {
        if let Ok(manager) = connect() {
            return Ok(manager);
        }
        std::thread::sleep(CONNECT_PAUSE);
    }
    connect()
}

/// Drops a session on a thread of its own: Windows can block the release of the
/// session of a hung player for 10 seconds.
fn release(followed: Option<Followed>) {
    if let Some(followed) = followed {
        let _ = std::thread::Builder::new().spawn(move || drop(followed));
    }
}

/// Takes everything that is waiting in `rx`: whether to refresh, and the commands
/// in order. However many changes there were, only the last state is read.
pub fn coalesce(first: Msg, rx: &Receiver<Msg>) -> (bool, Vec<MediaCommand>) {
    let mut refresh = false;
    let mut commands = vec![];
    for msg in std::iter::once(first).chain(rx.try_iter()) {
        match msg {
            Msg::Refresh => refresh = true,
            Msg::Command(command) => commands.push(command),
        }
    }
    (refresh, commands)
}

fn init_com() -> Result<()> {
    // SAFETY: no pointers. The thread keeps COM until it ends.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
}

/// A handler that only asks for a refresh.
fn on_change<S, A>(refresh: &Sender<Msg>) -> TypedEventHandler<S, A>
where
    S: windows::core::RuntimeType + 'static,
    A: windows::core::RuntimeType + 'static,
{
    let refresh = refresh.clone();
    TypedEventHandler::new(move |_, _| {
        let _ = refresh.send(Msg::Refresh);
        Ok(())
    })
}

/// A session with its handlers, which are removed on drop.
struct Followed {
    session: Session,
    properties_changed: Option<i64>,
    playback_changed: Option<i64>,
    /// The last song read.
    song: Option<Song>,
}

impl Followed {
    /// Adds the handlers. The caller reads afterwards, so no change is missed.
    fn new(session: Session, refresh: &Sender<Msg>) -> Self {
        Self {
            properties_changed: session.MediaPropertiesChanged(&on_change(refresh)).ok(),
            playback_changed: session.PlaybackInfoChanged(&on_change(refresh)).ok(),
            session,
            song: None,
        }
    }

    /// Reads the session. Whatever fails is left empty or disabled.
    fn read(&mut self, waiter: &Waiter) -> MediaInfo {
        // If the player does not answer, the last song stays: title and cover
        // still belong together, and a late answer starts a new refresh.
        if let Some(properties) = waiter.wait(self.session.TryGetMediaPropertiesAsync()) {
            let thumbnail = read_thumbnail(&properties, waiter);
            let name = Name::new(&properties);
            self.song = Some(Song::new(name, thumbnail.as_deref(), self.song.as_ref()));
        }
        // Read after the wait, so that it is up to date.
        let playback = self.session.GetPlaybackInfo().ok();
        let controls = playback.as_ref().and_then(|p| p.Controls().ok());
        let can = |enabled: fn(&Controls) -> Result<bool>| {
            controls
                .as_ref()
                .is_some_and(|c| enabled(c).unwrap_or(false))
        };
        let song = self.song.as_ref();
        MediaInfo {
            title: song.map(|s| s.name.title.clone()).unwrap_or_default(),
            artist: song.map(|s| s.name.artist.clone()).unwrap_or_default(),
            cover: song.and_then(|s| s.cover.clone()),
            playing: playback.and_then(|p| p.PlaybackStatus().ok())
                == Some(PlaybackStatus::Playing),
            can_prev: can(Controls::IsPreviousEnabled),
            can_toggle: can(Controls::IsPlayPauseToggleEnabled),
            can_next: can(Controls::IsNextEnabled),
        }
    }

    /// Does not wait for the player: its reaction arrives as a change.
    fn perform(&self, command: MediaCommand) {
        let _ = match command {
            MediaCommand::Prev => self.session.TrySkipPreviousAsync(),
            MediaCommand::Toggle => self.session.TryTogglePlayPauseAsync(),
            MediaCommand::Next => self.session.TrySkipNextAsync(),
        };
    }
}

impl Drop for Followed {
    fn drop(&mut self) {
        if let Some(token) = self.properties_changed {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback_changed {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
    }
}

/// What tells songs apart.
#[derive(PartialEq)]
struct Name {
    title: String,
    artist: String,
    album: String,
    track: i32,
}

impl Name {
    fn new(properties: &Properties) -> Self {
        let text = |value: Result<HSTRING>| {
            value
                .map(|v| String::from_utf16_lossy(&v))
                .unwrap_or_default()
        };
        Self {
            title: text(properties.Title()),
            artist: text(properties.Artist()),
            album: text(properties.AlbumTitle()),
            track: properties.TrackNumber().unwrap_or(0),
        }
    }
}

struct Song {
    name: Name,
    cover: Option<Arc<Cover>>,
    /// Hash of the thumbnail that `cover` was made from.
    source: Option<u64>,
}

impl Song {
    /// `thumbnail` is empty if the song has none, and `None` if reading it failed.
    /// Keeps the cover of `last` if it is the same one.
    fn new(name: Name, thumbnail: Option<&[u8]>, last: Option<&Song>) -> Self {
        let source = thumbnail.map(|bytes| {
            let mut hasher = DefaultHasher::new();
            bytes.hash(&mut hasher);
            hasher.finish()
        });
        let known = last.filter(|last| match source {
            Some(_) => last.source == source,
            None => last.name == name && !name.title.trim().is_empty(),
        });
        match known {
            Some(last) => Self {
                name,
                cover: last.cover.clone(),
                source: last.source,
            },
            None => Self {
                name,
                cover: thumbnail.and_then(decode_cover).map(Arc::new),
                source,
            },
        }
    }
}

/// The result is as described at `Song::new`.
fn read_thumbnail(properties: &Properties, waiter: &Waiter) -> Option<Vec<u8>> {
    // Fails if there is no thumbnail.
    let Ok(thumbnail) = properties.Thumbnail() else {
        return Some(vec![]);
    };
    let stream = waiter.wait(thumbnail.OpenReadAsync())?;
    read_all(&stream.cast().ok()?, waiter)
}

/// Reads a whole stream; one that is too large counts as empty.
fn read_all(stream: &IRandomAccessStream, waiter: &Waiter) -> Option<Vec<u8>> {
    let size = stream.Size().ok()?;
    if size == 0 || size > MAX_THUMBNAIL {
        return Some(vec![]);
    }
    let size = size as u32;
    let buffer = Buffer::Create(size).ok()?;
    let input = stream.GetInputStreamAt(0).ok()?;
    let buffer = waiter.wait(input.ReadAsync(&buffer, size, InputStreamOptions::None))?;
    let mut bytes = vec![0; buffer.Length().ok()? as usize];
    DataReader::FromBuffer(&buffer)
        .and_then(|reader| reader.ReadBytes(&mut bytes))
        .ok()?;
    Some(bytes)
}

/// Waits for the player, until a deadline shared by all waits of one refresh.
struct Waiter {
    deadline: Instant,
    refresh: Sender<Msg>,
}

impl Waiter {
    fn new(refresh: Sender<Msg>) -> Self {
        Self {
            deadline: Instant::now() + PLAYER_TIMEOUT,
            refresh,
        }
    }

    /// `None` on failure and at the deadline. If the operation completes after
    /// the deadline, it asks for a refresh.
    fn wait<T>(&self, operation: Result<impl IntoFuture<Output = Result<T>>>) -> Option<T> {
        let mut future = pin!(operation.ok()?.into_future());
        let signal = Arc::new(Signal {
            state: Mutex::new(State::Waiting),
            changed: Condvar::new(),
            refresh: self.refresh.clone(),
        });
        let waker = Waker::from(signal.clone());
        loop {
            if let Poll::Ready(result) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
                return result.ok();
            }
            let left = self.deadline.saturating_duration_since(Instant::now());
            let state = signal.state.lock().unwrap_or_else(PoisonError::into_inner);
            let (mut state, _) = signal
                .changed
                .wait_timeout_while(state, left, |state| *state == State::Waiting)
                .unwrap_or_else(PoisonError::into_inner);
            if *state == State::Waiting {
                *state = State::GaveUp;
                return None;
            }
            *state = State::Waiting;
        }
    }
}

#[derive(PartialEq)]
enum State {
    Waiting,
    Woken,
    GaveUp,
}

/// Wakes the worker, or asks for a refresh if it no longer waits.
struct Signal {
    state: Mutex<State>,
    changed: Condvar,
    refresh: Sender<Msg>,
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if *state == State::GaveUp {
            let _ = self.refresh.send(Msg::Refresh);
        } else {
            *state = State::Woken;
            self.changed.notify_one();
        }
    }
}

/// The size of a cover made from an image of this size; `None` if the image is
/// empty or too large.
fn fit(width: u32, height: u32) -> Option<(u32, u32)> {
    let longest = width.max(height);
    if width.min(height) == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let scale = f64::from(COVER_SIDE) / f64::from(longest);
    if scale >= 1.0 {
        return Some((width, height));
    }
    let side = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);
    Some((side(width), side(height)))
}

fn wic_factory() -> Result<IWICImagingFactory> {
    // SAFETY: the class id is static.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// Decodes an image and shrinks it to at most `COVER_SIDE` pixels per side.
/// `None` if it is damaged. Needs COM on this thread.
pub fn decode_cover(bytes: &[u8]) -> Option<Cover> {
    if bytes.is_empty() {
        return None;
    }
    // SAFETY: `stream` reads `bytes` in place, and everything that uses it is
    // dropped before this function returns. The other pointers refer to locals.
    unsafe {
        let factory = wic_factory().ok()?;
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let frame = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .and_then(|decoder| decoder.GetFrame(0))
            .ok()?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height).ok()?;
        let (width, height) = fit(width, height)?;
        // Converted first: transparent pixels must not bleed into the others.
        let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &frame).ok()?;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&source, width, height, WICBitmapInterpolationModeFant)
            .ok()?;
        let mut bgra = vec![0; (width * height * 4) as usize];
        scaler
            .CopyPixels(std::ptr::null(), width * 4, &mut bgra)
            .ok()?;
        Some(Cover {
            width,
            height,
            bgra,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, poll_fn};
    use std::sync::mpsc::channel;
    use std::task::Poll;

    use windows::Storage::Streams::InMemoryRandomAccessStream;
    use windows::Win32::Graphics::Imaging::{
        GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, WICBitmapEncoderNoCache,
    };
    use windows::Win32::System::Com::IStream;
    use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;

    use super::*;

    /// A one-colour PNG, made by WIC. The colour is straight BGRA.
    fn png(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
        init_com().unwrap();
        let pixels = colour.repeat((width * height) as usize);
        let memory = InMemoryRandomAccessStream::new().unwrap();
        // SAFETY: every pointer passed refers to a local that outlives the call.
        unsafe {
            let stream: IStream = CreateStreamOverRandomAccessStream(&memory).unwrap();
            let factory = wic_factory().unwrap();
            let bitmap = factory
                .CreateBitmapFromMemory(
                    width,
                    height,
                    &GUID_WICPixelFormat32bppBGRA,
                    width * 4,
                    &pixels,
                )
                .unwrap();
            let encoder = factory
                .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                .unwrap();
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .unwrap();
            let mut frame = None;
            encoder
                .CreateNewFrame(&mut frame, std::ptr::null_mut())
                .unwrap();
            let frame = frame.unwrap();
            frame.Initialize(None).unwrap();
            frame.WriteSource(&bitmap, std::ptr::null()).unwrap();
            frame.Commit().unwrap();
            encoder.Commit().unwrap();
        }
        let (tx, _rx) = channel();
        read_all(&memory.cast().unwrap(), &Waiter::new(tx)).unwrap()
    }

    #[test]
    fn bad_cover_is_none() {
        init_com().unwrap();
        assert_eq!(decode_cover(b"rusak"), None);
        assert_eq!(decode_cover(&[]), None);
        // Cut off after the header, so only the pixels are missing.
        let whole = png(300, 200, [1, 2, 3, 255]);
        assert_eq!(decode_cover(&whole[..60]), None);
    }

    #[test]
    fn cover_is_shrunk() {
        let cover = decode_cover(&png(300, 200, [200, 100, 50, 128])).unwrap();
        assert_eq!((cover.width, cover.height), (128, 85));
        assert_eq!(cover.bgra.len(), 128 * 85 * 4);
        // Premultiplied, with some room for rounding.
        for (value, expected) in cover.bgra[..4].iter().zip([100, 50, 25, 128]) {
            assert!(value.abs_diff(expected) <= 1, "{:?}", &cover.bgra[..4]);
        }
    }

    #[test]
    fn cover_size_limits() {
        assert_eq!(fit(300, 200), Some((128, 85)));
        assert_eq!(fit(200, 300), Some((85, 128)));
        // Never enlarged.
        assert_eq!(fit(64, 32), Some((64, 32)));
        assert_eq!(fit(2000, 1), Some((128, 1)));
        assert_eq!(fit(0, 5), None);
        assert_eq!(fit(100_000, 100_000), None);
    }

    #[test]
    fn huge_thumbnail_is_not_read() {
        init_com().unwrap();
        let memory = InMemoryRandomAccessStream::new().unwrap();
        memory.SetSize(MAX_THUMBNAIL + 1).unwrap();
        let (tx, _rx) = channel();
        let bytes = read_all(&memory.cast().unwrap(), &Waiter::new(tx));
        assert_eq!(bytes, Some(vec![]));
    }

    #[test]
    fn refreshes_coalesce() {
        let (tx, rx) = channel();
        tx.send(Msg::Refresh).unwrap();
        tx.send(Msg::Command(MediaCommand::Next)).unwrap();
        tx.send(Msg::Refresh).unwrap();
        assert_eq!(
            coalesce(Msg::Refresh, &rx),
            (true, vec![MediaCommand::Next])
        );
        assert_eq!(
            coalesce(Msg::Command(MediaCommand::Prev), &rx),
            (false, vec![MediaCommand::Prev])
        );
    }

    fn named(title: &str) -> Name {
        Name {
            title: title.into(),
            artist: "Penyanyi".into(),
            album: String::new(),
            track: 0,
        }
    }

    #[test]
    fn cover_is_kept_while_it_is_the_same() {
        let (red, blue) = (png(8, 8, [0, 0, 255, 255]), png(8, 8, [255, 0, 0, 255]));
        let first = Song::new(named("A"), Some(&red), None);
        let cover = first.cover.clone().unwrap();
        let is_kept = |song: Song| song.cover.is_some_and(|c| Arc::ptr_eq(&c, &cover));

        assert!(is_kept(Song::new(named("A"), Some(&red), Some(&first))));
        // The thumbnail could not be read this time.
        assert!(is_kept(Song::new(named("A"), None, Some(&first))));
        // Another song of the same album.
        assert!(is_kept(Song::new(named("B"), Some(&red), Some(&first))));

        let changed = Song::new(named("A"), Some(&blue), Some(&first));
        assert_eq!(changed.cover.unwrap().bgra[..4], [255, 0, 0, 255]);
        // A damaged or removed thumbnail.
        for bytes in [&b"rusak"[..], &[]] {
            assert_eq!(Song::new(named("A"), Some(bytes), Some(&first)).cover, None);
        }
    }

    #[test]
    fn new_song_never_shows_the_old_cover() {
        let red = png(8, 8, [0, 0, 255, 255]);
        let first = Song::new(named("A"), Some(&red), None);
        let second = Song::new(named("B"), None, Some(&first));
        assert_eq!(second.cover, None);
        // The thumbnail arrives later.
        let late = Song::new(named("B"), Some(&red), Some(&second));
        assert!(late.cover.is_some());
        // Without a title there is no telling whether the song is the same.
        let untitled = Song::new(named(" "), Some(&red), None);
        assert_eq!(Song::new(named(" "), None, Some(&untitled)).cover, None);
    }

    #[test]
    fn late_result_asks_for_a_refresh() {
        let (tx, rx) = channel();
        let waiter = Waiter::new(tx.clone());
        assert_eq!(waiter.wait(Ok(async { Ok(5) })), Some(5));

        let mut waker = None;
        let waiter = Waiter {
            deadline: Instant::now() + Duration::from_millis(20),
            refresh: tx,
        };
        let slow = poll_fn(|cx| {
            waker = Some(cx.waker().clone());
            Poll::<windows::core::Result<()>>::Pending
        });
        assert_eq!(waiter.wait(Ok(slow)), None);
        assert!(rx.try_recv().is_err());
        waker.unwrap().wake();
        assert_eq!(rx.try_recv(), Ok(Msg::Refresh));

        // The deadline covers all waits together.
        assert_eq!(
            waiter.wait(Ok(pending::<windows::core::Result<()>>())),
            None
        );
    }

    #[test]
    fn result_during_the_wait_is_used() {
        let (tx, rx) = channel();
        let mut polls = 0;
        let op = poll_fn(|cx| {
            polls += 1;
            if polls == 2 {
                return Poll::Ready(Ok(7));
            }
            let waker = cx.waker().clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                waker.wake();
            });
            Poll::Pending
        });
        assert_eq!(Waiter::new(tx).wait(Ok(op)), Some(7));
        assert!(rx.try_recv().is_err());
    }
}
