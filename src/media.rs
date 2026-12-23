//! Music: follows the current media session of Windows and controls it.
//!
//! One thread does all the work. It sleeps until a handler or a click sends it a
//! `Msg`; the handlers do nothing else.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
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
use windows::Win32::Foundation::{
    E_NOINTERFACE, E_NOTIMPL, REGDB_E_CLASSNOTREG, WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapInterpolationModeFant, WICConvertBitmapSource, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::{HRESULT, HSTRING, Interface, Result};

use crate::backoff::Backoff;
use crate::log;
use crate::state::{Cover, Event, MediaCommand, MediaInfo, Timeline};
use crate::window::{EventSink, clock};

/// Longest side of a cover in pixels.
const COVER_SIDE: u32 = 128;
/// Larger thumbnails count as no cover, to bound the memory use.
const MAX_THUMBNAIL: u64 = 8 << 20;
const MAX_PIXELS: u64 = 4096 * 4096;
/// How long the worker waits for one answer. Later answers are used when they
/// arrive, so this only has to be long enough for players that respond.
const PLAYER_TIMEOUT: Duration = Duration::from_secs(1);
/// Errors that mean that this Windows has no media sessions.
const UNAVAILABLE: [HRESULT; 3] = [REGDB_E_CLASSNOTREG, E_NOINTERFACE, E_NOTIMPL];

#[derive(Debug, PartialEq)]
pub enum Msg {
    Refresh,
    /// A command got no answer from the player, so the connection may be dead.
    CommandFailed,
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

    /// Checks the session again, in case Windows did not report a change.
    pub fn refresh(&self) {
        let _ = self.worker.send(Msg::Refresh);
    }
}

/// Starts following the current media session. Does not wait for Windows, and
/// the thread ends with the process.
pub fn start(sink: EventSink) -> MediaHandle {
    let (worker, messages) = channel();
    let refresh = worker.clone();
    // Without the thread, the pill shows that there is no music.
    let thread = std::thread::Builder::new()
        .name("media".into())
        .spawn(move || {
            if let Err(error) = follow(&sink, refresh, &messages) {
                log::failed("Mengikuti musik", error);
                sink.send(Event::Media(None));
            }
        });
    if let Err(error) = thread {
        log::failed("Memulai musik", error);
    }
    MediaHandle { worker }
}

/// Runs the worker. Returns early only if Windows offers no media sessions.
fn follow(sink: &EventSink, refresh: Sender<Msg>, messages: &Receiver<Msg>) -> Result<()> {
    init_com()?;
    let mut backoff = Backoff::default();
    let mut connection = connect(&refresh, &mut backoff, &UNAVAILABLE)?;
    // Clicks from before this point come in the same batch, without a session to
    // act on.
    let _ = refresh.send(Msg::Refresh);

    let mut current: Option<Followed> = None;
    while let Ok(first) = messages.recv() {
        let batch = coalesce(first, messages);
        // Commands were meant for the session on screen, so they go first.
        if let Some(followed) = &mut current {
            for command in batch.commands {
                followed.perform(command, &refresh);
            }
        }
        if batch.reconnect {
            // Windows does not report that its media service restarted. One attempt per
            // failed click; if the player is the cause, the old connection stays.
            if let Some(next) = log::checked("Menyambung ulang musik", open(&refresh)) {
                release(current.take());
                release(Some(std::mem::replace(&mut connection, next)));
            }
        }
        if batch.refresh || batch.reconnect {
            let session = match optional(connection.manager.GetCurrentSession()) {
                Ok(session) => session,
                Err(error) => {
                    log::failed("Membaca sesi musik", error);
                    // The old session went with the connection.
                    release(current.take());
                    sink.send(Event::Media(None));
                    std::thread::sleep(backoff.pause());
                    // Windows has media sessions, so no error is final.
                    let next = connect(&refresh, &mut backoff, &[])?;
                    release(Some(std::mem::replace(&mut connection, next)));
                    // Clicks from the meantime are dropped, as at the start.
                    let _ = refresh.send(Msg::Refresh);
                    continue;
                }
            };
            log::solved("Membaca sesi musik");
            // Only now: a connection that gives no answer must not cause a fast loop.
            backoff.reset();
            if current.as_ref().map(|f| &f.session) != session.as_ref() {
                let next = session.map(|session| Followed::new(session, &refresh));
                release(std::mem::replace(&mut current, next));
            }
            sink.send(Event::Media(current.as_mut().map(|f| f.read(&refresh))));
        }
    }
    Ok(())
}

/// Tells "nothing there" from an error: the `windows` crate turns a null result into
/// an error whose code is a success.
fn optional<T>(answer: Result<T>) -> Result<Option<T>> {
    match answer {
        Err(error) if error.code().is_ok() => Ok(None),
        answer => answer.map(Some),
    }
}

/// The session manager with its handler, which is removed on drop.
struct Connection {
    manager: Manager,
    session_changed: i64,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self
            .manager
            .RemoveCurrentSessionChanged(self.session_changed);
    }
}

/// Windows refuses this while any player hangs, so it goes on until it works or
/// fails with one of the `last` errors.
fn connect(refresh: &Sender<Msg>, backoff: &mut Backoff, last: &[HRESULT]) -> Result<Connection> {
    retry(backoff, last, || open(refresh), std::thread::sleep)
}

fn open(refresh: &Sender<Msg>) -> Result<Connection> {
    let manager = Manager::RequestAsync()?.join()?;
    let session_changed = manager.CurrentSessionChanged(&on_change(refresh, || {}))?;
    Ok(Connection {
        manager,
        session_changed,
    })
}

/// Repeats `attempt` until it succeeds or fails with one of the `last` errors.
/// The caller resets `backoff`.
fn retry<T>(
    backoff: &mut Backoff,
    last: &[HRESULT],
    mut attempt: impl FnMut() -> Result<T>,
    mut sleep: impl FnMut(Duration),
) -> Result<T> {
    loop {
        match attempt() {
            Err(error) if !last.contains(&error.code()) => {
                log::failed("Menghubungi pemutar musik", error);
                sleep(backoff.pause());
            }
            result => {
                if result.is_ok() {
                    log::solved("Menghubungi pemutar musik");
                }
                return result;
            }
        }
    }
}

/// Drops a session or connection on a thread of its own: Windows can block the
/// release of the session of a hung player for 10 seconds.
fn release<T: Send + 'static>(old: Option<T>) {
    if let Some(old) = old {
        let _ = std::thread::Builder::new().spawn(move || drop(old));
    }
}

/// What a number of messages ask for together.
#[derive(Debug, Default, PartialEq)]
pub struct Batch {
    pub refresh: bool,
    pub reconnect: bool,
    /// In order.
    pub commands: Vec<MediaCommand>,
}

/// Takes everything that is waiting in `rx`. However many changes there were, only
/// the last state is read.
pub fn coalesce(first: Msg, rx: &Receiver<Msg>) -> Batch {
    let mut batch = Batch::default();
    for msg in std::iter::once(first).chain(rx.try_iter()) {
        match msg {
            Msg::Refresh => batch.refresh = true,
            Msg::CommandFailed => batch.reconnect = true,
            Msg::Command(command) => batch.commands.push(command),
        }
    }
    batch
}

fn init_com() -> Result<()> {
    // SAFETY: no pointers. The thread keeps COM until it ends.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
}

/// A handler that calls `count` and asks for a refresh.
fn on_change<S, A>(
    refresh: &Sender<Msg>,
    count: impl Fn() + Send + Sync + 'static,
) -> TypedEventHandler<S, A>
where
    S: windows::core::RuntimeType + 'static,
    A: windows::core::RuntimeType + 'static,
{
    let refresh = refresh.clone();
    TypedEventHandler::new(move |_, _| {
        count();
        let _ = refresh.send(Msg::Refresh);
        Ok(())
    })
}

/// Counts the changes that a session reported.
#[derive(Default)]
struct Changes {
    song: AtomicU64,
    playback: AtomicU64,
}

impl Changes {
    fn song(&self) {
        self.song.fetch_add(1, Ordering::SeqCst);
    }

    fn playback(&self) {
        self.playback.fetch_add(1, Ordering::SeqCst);
    }

    /// Song changes and playback changes.
    fn counts(&self) -> (u64, u64) {
        (
            self.song.load(Ordering::SeqCst),
            self.playback.load(Ordering::SeqCst),
        )
    }
}

/// A session with its handlers, which are removed on drop.
struct Followed {
    session: Session,
    properties_changed: Option<i64>,
    playback_changed: Option<i64>,
    timeline_changed: Option<i64>,
    timeline: TimelineReader,
    changes: Arc<Changes>,
    reader: SongReader,
}

impl Followed {
    /// Adds the handlers. The caller reads afterwards, so no change is missed.
    fn new(session: Session, refresh: &Sender<Msg>) -> Self {
        let changes = Arc::new(Changes::default());
        let (song, playback) = (changes.clone(), changes.clone());
        Self {
            properties_changed: log::checked(
                "Mengikuti pergantian lagu",
                session.MediaPropertiesChanged(&on_change(refresh, move || song.song())),
            ),
            playback_changed: log::checked(
                "Mengikuti status pemutar",
                session.PlaybackInfoChanged(&on_change(refresh, move || playback.playback())),
            ),
            timeline_changed: log::checked(
                "Mengikuti posisi lagu",
                session.TimelinePropertiesChanged(&on_change(refresh, || {})),
            ),
            timeline: TimelineReader::default(),
            session,
            changes,
            reader: SongReader::default(),
        }
    }

    /// Reads the session. Whatever fails is left empty or disabled.
    fn read(&mut self, refresh: &Sender<Msg>) -> MediaInfo {
        self.reader
            .update(&self.changes, PLAYER_TIMEOUT, refresh, || {
                request_song(&self.session)
            });
        // Read after the wait, so that it is up to date.
        let playback = log::checked("Membaca status pemutar", self.session.GetPlaybackInfo());
        let controls = playback.as_ref().and_then(|p| p.Controls().ok());
        let can = |enabled: fn(&Controls) -> Result<bool>| {
            controls
                .as_ref()
                .is_some_and(|c| enabled(c).unwrap_or(false))
        };
        let playing = playback.as_ref().and_then(|p| p.PlaybackStatus().ok())
            == Some(PlaybackStatus::Playing);
        // Most players do not tell their speed.
        let rate = playback.and_then(|p| p.PlaybackRate().ok()?.Value().ok());
        let rate = match rate {
            _ if !playing => 0.0,
            Some(rate) if (0.1..=10.0).contains(&rate) => rate,
            _ => 1.0,
        };
        let report = log::checked("Membaca posisi lagu", Report::read(&self.session));
        let timeline = report.and_then(|report| self.timeline.update(report, rate, clock()));
        let song = self.reader.song.as_ref();
        MediaInfo {
            title: song.map(|s| s.name.title.clone()).unwrap_or_default(),
            artist: song.map(|s| s.name.artist.clone()).unwrap_or_default(),
            cover: song.and_then(|s| s.cover.clone()),
            playing,
            can_prev: can(Controls::IsPreviousEnabled),
            can_toggle: can(Controls::IsPlayPauseToggleEnabled),
            can_next: can(Controls::IsNextEnabled),
            timeline: timeline.map(|timeline| Timeline {
                can_seek: can(Controls::IsPlaybackPositionEnabled),
                ..timeline
            }),
        }
    }

    /// Does not wait for the player: its reaction arrives as a change.
    fn perform(&mut self, command: MediaCommand, refresh: &Sender<Msg>) {
        let request = match command {
            MediaCommand::Prev => self.session.TrySkipPreviousAsync(),
            MediaCommand::Toggle => self.session.TryTogglePlayPauseAsync(),
            MediaCommand::Next => self.session.TrySkipNextAsync(),
            MediaCommand::Seek(to) => match self.timeline.seek(to, clock()) {
                Some(position) => self.session.TryChangePlaybackPositionAsync(position),
                None => return,
            },
        };
        let worker = refresh.clone();
        let answered = move |answer| finish_command(answer, &worker);
        if let Err(error) = request.and_then(|request| request.when(answered)) {
            finish_command(Err(error), refresh);
        }
    }
}

/// Logs the answer of a player to a command: whether it was accepted. Reports an
/// error to the worker. Runs on a thread of Windows.
fn finish_command(answer: Result<bool>, worker: &Sender<Msg>) {
    if answer.is_err() {
        let _ = worker.send(Msg::CommandFailed);
    }
    let answer = answer.map_err(io::Error::from).and_then(|accepted| {
        accepted
            .then_some(())
            .ok_or_else(|| io::Error::other("ditolak pemutar"))
    });
    log::checked("Mengirim perintah musik", answer);
}

impl Drop for Followed {
    fn drop(&mut self) {
        if let Some(token) = self.properties_changed {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback_changed {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.timeline_changed {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }
}

/// What a player last told about its position, in units of 100 ns.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Report {
    start: i64,
    end: i64,
    position: i64,
    /// When, counted like a `FILETIME`.
    updated: i64,
}

impl Report {
    fn read(session: &Session) -> Result<Report> {
        let timeline = session.GetTimelineProperties()?;
        Ok(Report {
            start: timeline.StartTime()?.duration,
            end: timeline.EndTime()?.duration,
            position: timeline.Position()?.duration,
            updated: timeline.LastUpdatedTime()?.universal_time,
        })
    }

    /// How long ago it was. Zero if the player gives no plausible time.
    fn age(&self) -> Duration {
        // SAFETY: no arguments.
        let now = unsafe { GetSystemTimeAsFileTime() };
        let now = i64::from(now.dwHighDateTime) << 32 | i64::from(now.dwLowDateTime);
        let age = ticks(now.saturating_sub(self.updated));
        if age < MAX_LENGTH {
            age
        } else {
            Duration::ZERO
        }
    }
}

/// Longer ones are live streams.
const MAX_LENGTH: Duration = Duration::from_secs(24 * 60 * 60);

/// Zero for negative values.
fn ticks(count: i64) -> Duration {
    Duration::from_nanos(u64::try_from(count).unwrap_or(0).saturating_mul(100))
}

/// Follows the position. Players only report it now and then, and many do not after a
/// pause, so the time of the pause must not count.
#[derive(Default)]
struct TimelineReader {
    last: Option<(Report, Timeline)>,
}

impl TimelineReader {
    /// `rate` is 0 while paused. `None` if there is no length.
    fn update(&mut self, report: Report, rate: f64, now: Duration) -> Option<Timeline> {
        let length = ticks(report.end.saturating_sub(report.start));
        if length.is_zero() || length > MAX_LENGTH {
            self.last = None;
            return None;
        }
        let timeline = match self.last {
            Some((old, timeline)) if old == report => {
                if timeline.rate == rate {
                    timeline
                } else {
                    Timeline {
                        position: timeline.position(now),
                        at: now,
                        rate,
                        ..timeline
                    }
                }
            }
            _ => Timeline {
                length,
                position: ticks(report.position.saturating_sub(report.start)).min(length),
                at: now.saturating_sub(report.age()),
                rate,
                can_seek: false,
            },
        };
        self.last = Some((report, timeline));
        Some(timeline)
    }

    /// Goes to a part of the length. Returns the position for the player.
    fn seek(&mut self, to: f32, now: Duration) -> Option<i64> {
        let (report, timeline) = self.last.as_mut()?;
        timeline.position = timeline.length.mul_f32(to);
        timeline.at = now;
        Some(report.start + (timeline.position.as_nanos() / 100) as i64)
    }
}

/// Something the player still has to answer.
type Answer<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;
/// A song and its thumbnail, which is empty if the song has none.
type Found = (Name, Answer<Vec<u8>>);

/// Reads songs from players that may answer late. An answer that misses the
/// deadline is kept: its arrival asks for a refresh, which then uses it.
#[derive(Default)]
struct SongReader {
    /// The last song read. It stays until the next one arrives.
    song: Option<Song>,
    reading: Option<Reading>,
    /// `Changes::counts` at the last update.
    seen: Option<(u64, u64)>,
}

struct Reading {
    stage: Stage,
    deadline: Instant,
}

enum Stage {
    Song(Answer<Found>),
    Thumbnail(Name, Answer<Vec<u8>>),
}

impl SongReader {
    /// Waits for at most `timeout`. Sends a request only after a change; a change
    /// of playback alone leaves a request that is still open as it is.
    fn update(
        &mut self,
        changes: &Changes,
        timeout: Duration,
        refresh: &Sender<Msg>,
        mut request: impl FnMut() -> Answer<Found>,
    ) {
        let deadline = Instant::now() + timeout;
        let mut start = match self.seen {
            None => true,
            Some(seen) => {
                let now = changes.counts();
                now.0 != seen.0 || (now.1 != seen.1 && self.reading.is_none())
            }
        };
        loop {
            // Counted before the request, so that a change in between is not lost.
            let seen = changes.counts();
            if start {
                self.reading = Some(Reading {
                    stage: Stage::Song(request()),
                    deadline,
                });
                self.seen = Some(seen);
            } else if let Some(last) = &mut self.seen {
                last.1 = seen.1;
            }
            start = !self.advance(changes, refresh);
            if !start {
                return;
            }
        }
    }

    /// Takes the answers that arrive in time. `false` if the song changed since
    /// the request, which makes its answer worthless.
    fn advance(&mut self, changes: &Changes, refresh: &Sender<Msg>) -> bool {
        while let Some(Reading { stage, deadline }) = &mut self.reading {
            let outdated = || self.seen.is_none_or(|seen| seen.0 != changes.counts().0);
            match stage {
                Stage::Song(answer) => {
                    let Some(result) = wait(answer, *deadline, refresh) else {
                        return true;
                    };
                    if outdated() {
                        return false;
                    }
                    match log::checked("Meminta lagu", result) {
                        Some((name, thumbnail)) => *stage = Stage::Thumbnail(name, thumbnail),
                        None => self.reading = None,
                    }
                }
                Stage::Thumbnail(name, answer) => {
                    let result = wait(answer, *deadline, refresh);
                    if outdated() {
                        return false;
                    }
                    let late = result.is_none();
                    let thumbnail = result.and_then(|r| log::checked("Membaca sampul", r));
                    // Until the thumbnail arrives, the title shows without it.
                    self.song = Some(Song::new(
                        name.clone(),
                        thumbnail.as_deref(),
                        self.song.as_ref(),
                    ));
                    if late {
                        return true;
                    }
                    self.reading = None;
                }
            }
        }
        true
    }
}

/// What tells songs apart.
#[derive(Clone, PartialEq)]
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
    /// `thumbnail` is empty if the song has none, and `None` if it is not known.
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

// Only the requests are kept in an answer, not the objects they came from: most
// of those may not move to another thread, and `release` needs that.

fn request_song(session: &Session) -> Answer<Found> {
    let request = session.TryGetMediaPropertiesAsync();
    Box::pin(async move {
        let properties = request?.await?;
        Ok((Name::new(&properties), read_thumbnail(&properties)))
    })
}

fn read_thumbnail(properties: &Properties) -> Answer<Vec<u8>> {
    // Fails if there is no thumbnail.
    let request = properties.Thumbnail().ok().map(|t| t.OpenReadAsync());
    Box::pin(async move {
        let Some(request) = request else {
            return Ok(vec![]);
        };
        let bytes = read_all(&request?.await?.cast()?);
        bytes.await
    })
}

/// Reads a whole stream; one that is too large counts as empty.
fn read_all(stream: &IRandomAccessStream) -> Answer<Vec<u8>> {
    let start = || {
        let size = stream.Size()?;
        if size == 0 || size > MAX_THUMBNAIL {
            return Ok(None);
        }
        let size = size as u32;
        let input = stream.GetInputStreamAt(0)?;
        input
            .ReadAsync(&Buffer::Create(size)?, size, InputStreamOptions::None)
            .map(Some)
    };
    let request = start();
    Box::pin(async move {
        let Some(request) = request? else {
            return Ok(vec![]);
        };
        let buffer = request.await?;
        let mut bytes = vec![0; buffer.Length()? as usize];
        DataReader::FromBuffer(&buffer)?.ReadBytes(&mut bytes)?;
        Ok(bytes)
    })
}

/// Waits until `deadline`. `None` if there is no answer by then; when it arrives,
/// it asks for a refresh, and waiting again returns it.
fn wait<T>(answer: &mut Answer<T>, deadline: Instant, refresh: &Sender<Msg>) -> Option<Result<T>> {
    let signal = Arc::new(Signal {
        state: Mutex::new(State::Waiting),
        changed: Condvar::new(),
        refresh: refresh.clone(),
    });
    let waker = Waker::from(signal.clone());
    loop {
        if let Poll::Ready(result) = answer.as_mut().poll(&mut Context::from_waker(&waker)) {
            return Some(result);
        }
        let left = deadline.saturating_duration_since(Instant::now());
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
    log::checked("Membuka gambar sampul", try_decode(bytes))
}

fn try_decode(bytes: &[u8]) -> Result<Cover> {
    // SAFETY: `stream` reads `bytes` in place, and everything that uses it is
    // dropped before this function returns. The other pointers refer to locals.
    unsafe {
        let factory = wic_factory()?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let frame = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .and_then(|decoder| decoder.GetFrame(0))?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        let (width, height) = fit(width, height).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
        // Converted first: transparent pixels must not bleed into the others.
        let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &frame)?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&source, width, height, WICBitmapInterpolationModeFant)?;
        let mut bgra = vec![0; (width * height * 4) as usize];
        scaler.CopyPixels(std::ptr::null(), width * 4, &mut bgra)?;
        Ok(Cover {
            width,
            height,
            bgra,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::future::{pending, poll_fn};
    use std::sync::mpsc::channel;

    use windows::Storage::Streams::InMemoryRandomAccessStream;
    use windows::Win32::Foundation::{E_FAIL, RPC_E_CALL_CANCELED};
    use windows::Win32::Graphics::Imaging::{
        GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, WICBitmapEncoderNoCache,
    };
    use windows::Win32::System::Com::IStream;
    use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
    use windows::core::Error;

    use super::*;

    /// Waits for something that does not depend on a player.
    fn ready<T>(mut answer: Answer<T>) -> Result<T> {
        let (tx, _rx) = channel();
        let deadline = Instant::now() + Duration::from_secs(10);
        wait(&mut answer, deadline, &tx).expect("no answer")
    }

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
        ready(read_all(&memory.cast().unwrap())).unwrap()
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
        assert_eq!(ready(read_all(&memory.cast().unwrap())).unwrap(), []);
    }

    #[test]
    fn position_does_not_count_pauses() {
        let s = Duration::from_secs;
        const SECOND: i64 = 10_000_000;
        // Without a plausible time, a report counts from when it is read.
        let report = |position: i64| Report {
            start: 5 * SECOND,
            end: 205 * SECOND,
            position: position * SECOND,
            updated: 0,
        };
        let mut reader = TimelineReader::default();
        let mut at = |report, rate, now| {
            let timeline = reader.update(report, rate, s(now)).unwrap();
            assert_eq!(timeline.length, s(200));
            timeline.position(s(now)).as_secs()
        };
        assert_eq!(at(report(15), 1.0, 100), 10);
        assert_eq!(at(report(15), 1.0, 120), 30);
        assert_eq!(at(report(15), 0.0, 130), 40);
        assert_eq!(at(report(15), 0.0, 500), 40);
        assert_eq!(at(report(15), 1.0, 600), 40);
        assert_eq!(at(report(15), 2.0, 610), 50);
        assert_eq!(at(report(15), 2.0, 620), 70);
        assert_eq!(at(report(105), 1.0, 630), 100);
        assert_eq!(reader.seek(0.25, s(640)), Some(55 * SECOND));
        let timeline = reader.update(report(105), 1.0, s(641)).unwrap();
        assert_eq!(timeline.position(s(641)), s(51));

        let live = Report {
            end: 0,
            ..report(9)
        };
        assert_eq!(reader.update(live, 1.0, s(650)), None);
        assert_eq!(reader.seek(0.5, s(650)), None);
    }

    #[test]
    fn report_has_an_age() {
        // SAFETY: no arguments.
        let now = unsafe { GetSystemTimeAsFileTime() };
        let now = i64::from(now.dwHighDateTime) << 32 | i64::from(now.dwLowDateTime);
        let report = |updated| Report {
            start: 0,
            end: 1,
            position: 0,
            updated,
        };
        assert_eq!(report(now - 50_000_000).age().as_secs(), 5);
        assert_eq!(report(now + 50_000_000).age(), Duration::ZERO);
        assert_eq!(report(0).age(), Duration::ZERO);
    }

    #[test]
    fn refreshes_coalesce() {
        let (tx, rx) = channel();
        tx.send(Msg::Refresh).unwrap();
        tx.send(Msg::Command(MediaCommand::Next)).unwrap();
        tx.send(Msg::Refresh).unwrap();
        assert_eq!(
            coalesce(Msg::Refresh, &rx),
            Batch {
                refresh: true,
                commands: vec![MediaCommand::Next],
                ..Default::default()
            }
        );
        assert_eq!(
            coalesce(Msg::Command(MediaCommand::Prev), &rx),
            Batch {
                commands: vec![MediaCommand::Prev],
                ..Default::default()
            }
        );
    }

    #[test]
    fn only_a_command_without_an_answer_reconnects() {
        let (tx, rx) = channel();
        finish_command(Ok(true), &tx);
        // The player declined, so the connection works.
        finish_command(Ok(false), &tx);
        assert!(rx.try_recv().is_err());
        finish_command(Err(E_NOTIMPL.into()), &tx);
        let batch = coalesce(rx.try_recv().unwrap(), &rx);
        assert!(batch.reconnect && !batch.refresh && batch.commands.is_empty());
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

    /// An answer that arrives after `delay`, from another thread.
    fn after<T: Send + 'static>(delay: Duration, value: Result<T>) -> Answer<T> {
        let slot = Arc::new(Mutex::new((None, None::<Waker>)));
        let shared = slot.clone();
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            let waker = {
                let mut slot = slot.lock().unwrap();
                slot.0 = Some(value);
                slot.1.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        });
        Box::pin(poll_fn(move |cx| {
            let mut slot = shared.lock().unwrap();
            match slot.0.take() {
                Some(value) => Poll::Ready(value),
                None => {
                    slot.1 = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        }))
    }

    const LIMIT: Duration = Duration::from_millis(20);
    const SLOW: Duration = Duration::from_millis(80);
    /// Long enough to be sure that nothing more comes.
    const QUIET: Duration = Duration::from_millis(400);

    /// A player for `SongReader`, with the worker loop around it.
    struct Player {
        reader: SongReader,
        changes: Changes,
        refresh: Sender<Msg>,
        messages: Receiver<Msg>,
        requests: Cell<usize>,
        /// Title and whether there is a cover, after each refresh.
        shown: Vec<(String, bool)>,
    }

    impl Player {
        fn new() -> Self {
            init_com().unwrap();
            let (refresh, messages) = channel();
            Self {
                reader: SongReader::default(),
                changes: Changes::default(),
                refresh,
                messages,
                requests: Cell::new(0),
                shown: vec![],
            }
        }

        /// One refresh; the player answers with `title` after `delay`, and with the
        /// thumbnail after the same time again.
        fn refresh(&mut self, title: &'static str, delay: Duration) {
            self.reader.update(&self.changes, LIMIT, &self.refresh, || {
                self.requests.set(self.requests.get() + 1);
                let song = after(delay, Ok(()));
                Box::pin(async move {
                    song.await?;
                    let cover = png(8, 8, [0, 0, 255, 255]);
                    Ok((named(title), after(delay, Ok(cover))))
                })
            });
            let song = self.reader.song.as_ref();
            self.shown.push((
                song.map(|s| s.name.title.clone()).unwrap_or_default(),
                song.is_some_and(|s| s.cover.is_some()),
            ));
        }

        /// Handles refreshes until none comes for a while.
        fn settle(&mut self, title: &'static str, delay: Duration) {
            while self.messages.recv_timeout(QUIET).is_ok() {
                self.refresh(title, delay);
            }
        }

        fn last(&self) -> (&str, bool) {
            let (title, cover) = self.shown.last().unwrap();
            (title, *cover)
        }
    }

    #[test]
    fn late_answers_are_used_without_asking_again() {
        let mut player = Player::new();
        player.refresh("A", SLOW);
        assert_eq!(player.last(), ("", false));
        player.settle("A", SLOW);
        assert_eq!(player.last(), ("A", true));
        assert_eq!(player.requests.get(), 1);
        // The title did not wait for the late thumbnail.
        assert!(player.shown.contains(&("A".into(), false)));
        // One refresh per late answer.
        assert_eq!(player.shown.len(), 3);
    }

    #[test]
    fn late_failure_is_not_repeated() {
        let mut player = Player::new();
        let fail = || -> Answer<Found> { after(SLOW, Err(Error::from_hresult(E_FAIL))) };
        let mut requests = 0;
        let mut refreshes = 0;
        loop {
            let refresh = player.refresh.clone();
            player.reader.update(&player.changes, LIMIT, &refresh, || {
                requests += 1;
                fail()
            });
            refreshes += 1;
            if player.messages.recv_timeout(QUIET).is_err() {
                break;
            }
        }
        assert_eq!((requests, refreshes), (1, 2));
        // The next change tries again.
        player.changes.playback();
        player.refresh("A", Duration::ZERO);
        assert_eq!(player.requests.get(), 1);
        player.settle("A", Duration::ZERO);
        assert_eq!(player.last(), ("A", true));
    }

    #[test]
    fn outdated_answer_is_not_shown() {
        let mut player = Player::new();
        player.refresh("A", SLOW);
        // The song changes while the answer is on its way.
        player.changes.song();
        player.refresh("B", SLOW);
        player.settle("B", SLOW);
        assert_eq!(player.last(), ("B", true));
        assert_eq!(player.requests.get(), 2);
        assert!(player.shown.iter().all(|(title, _)| title != "A"));
    }

    #[test]
    fn change_during_the_wait_is_read_at_once() {
        let mut player = Player::new();
        let changes = Changes::default();
        let refresh = player.refresh.clone();
        let mut requests = 0;
        player
            .reader
            .update(&changes, Duration::from_secs(5), &refresh, || {
                requests += 1;
                let title = if requests == 1 { "A" } else { "B" };
                // As if the event came just after the player took the request.
                if requests == 1 {
                    changes.song();
                }
                Box::pin(async move { Ok((named(title), after(Duration::ZERO, Ok(vec![])))) })
            });
        assert_eq!(requests, 2);
        assert_eq!(player.reader.song.unwrap().name.title, "B");
    }

    #[test]
    fn play_and_pause_do_not_restart_a_slow_read() {
        let mut player = Player::new();
        player.refresh("A", SLOW);
        for _ in 0..5 {
            player.changes.playback();
            player.refresh("A", SLOW);
        }
        player.settle("A", SLOW);
        assert_eq!(player.last(), ("A", true));
        assert_eq!(player.requests.get(), 1);
    }

    #[test]
    fn expired_wait_does_not_block() {
        let (tx, _rx) = channel();
        let mut never: Answer<()> = Box::pin(pending());
        let start = Instant::now();
        assert!(wait(&mut never, start, &tx).is_none());
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn answer_during_the_wait_is_used() {
        let (tx, rx) = channel();
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = wait(&mut after(LIMIT, Ok(7)), deadline, &tx);
        assert_eq!(result.unwrap().unwrap(), 7);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn connecting_goes_on_with_growing_pauses() {
        let mut pauses = vec![];
        let mut attempts = 0;
        let connected = retry(
            &mut Backoff::default(),
            &UNAVAILABLE,
            || {
                attempts += 1;
                if attempts <= 7 {
                    Err(Error::from_hresult(RPC_E_CALL_CANCELED))
                } else {
                    Ok(attempts)
                }
            },
            |pause| pauses.push(pause.as_secs()),
        );
        assert_eq!(connected.unwrap(), 8);
        assert_eq!(pauses, [5, 10, 20, 40, 60, 60, 60]);
    }

    #[test]
    fn connecting_stops_if_the_api_is_missing() {
        for code in UNAVAILABLE {
            let mut attempts = 0;
            let result = retry(
                &mut Backoff::default(),
                &UNAVAILABLE,
                || -> Result<()> {
                    attempts += 1;
                    Err(Error::from_hresult(code))
                },
                |_| panic!("no pause expected"),
            );
            assert_eq!(result.unwrap_err().code(), code);
            assert_eq!(attempts, 1);
        }
    }

    #[test]
    fn no_session_is_not_an_error() {
        // How the `windows` crate reports a null session.
        assert_eq!(optional(Err::<(), _>(Error::empty())), Ok(None));
        assert_eq!(optional(Ok(1)), Ok(Some(1)));
        for code in [RPC_E_CALL_CANCELED, E_FAIL, E_NOINTERFACE] {
            let error = optional(Err::<(), _>(Error::from_hresult(code))).unwrap_err();
            assert_eq!(error.code(), code);
        }
    }

    #[test]
    fn reconnecting_never_gives_up_or_speeds_up() {
        let mut backoff = Backoff::default();
        // The pause before reconnecting.
        assert_eq!(backoff.pause().as_secs(), 5);
        let mut errors = UNAVAILABLE.into_iter();
        let mut pauses = vec![];
        let attempt = || errors.next().map_or(Ok(()), |code| Err(code.into()));
        let sleep = |pause: Duration| pauses.push(pause.as_secs());
        retry(&mut backoff, &[], attempt, sleep).unwrap();
        assert_eq!(pauses, [10, 20, 40]);
        // A connection alone is no success: without a session answer, the next
        // pause is longer still.
        assert_eq!(backoff.pause().as_secs(), 60);
    }

    #[test]
    fn song_errors_are_logged() {
        let mut player = Player::new();
        let refresh = player.refresh.clone();
        let mut answer = |answer: fn() -> Answer<Found>| {
            player.changes.song();
            let timeout = Duration::from_secs(5);
            player
                .reader
                .update(&player.changes, timeout, &refresh, answer);
            log::recorded()
        };
        // The text of the player stays out.
        let failed = answer(|| after(Duration::ZERO, Err(Error::new(E_FAIL, "Lagu rahasia"))));
        assert_eq!(
            failed,
            ["Meminta lagu gagal: Unspecified error (0x80004005)"]
        );
        let failed = answer(|| {
            let thumbnail = after(Duration::ZERO, Err(Error::new(E_FAIL, "Lagu rahasia")));
            Box::pin(async { Ok((named("A"), thumbnail)) })
        });
        assert_eq!(
            failed,
            [
                "Meminta lagu beres",
                "Membaca sampul gagal: Unspecified error (0x80004005)"
            ]
        );
        // No thumbnail is not an error.
        let solved = answer(|| {
            let thumbnail = after(Duration::ZERO, Ok(vec![]));
            Box::pin(async { Ok((named("A"), thumbnail)) })
        });
        assert_eq!(solved, ["Meminta lagu beres", "Membaca sampul beres"]);
    }

    #[test]
    fn damaged_covers_are_logged() {
        init_com().unwrap();
        assert_eq!(decode_cover(&[]), None);
        assert!(log::recorded().is_empty());
        assert_eq!(decode_cover(b"rusak"), None);
        let logged = log::recorded();
        assert_eq!(logged.len(), 1);
        assert!(logged[0].starts_with("Membuka gambar sampul gagal: "));
        let good = png(8, 8, [0, 0, 255, 255]);
        assert!(decode_cover(&good).is_some());
        assert_eq!(log::recorded(), ["Membuka gambar sampul beres"]);
    }

    #[test]
    fn command_errors_are_logged() {
        let log = |result| {
            finish_command(result, &channel().0);
            log::recorded()
        };
        assert_eq!(log(Ok(true)), ["Mengirim perintah musik beres"]);
        assert_eq!(
            log(Ok(false)),
            ["Mengirim perintah musik gagal: ditolak pemutar"]
        );
        let failed = ["Mengirim perintah musik gagal: Unspecified error (0x80004005)"];
        assert_eq!(log(Err(Error::new(E_FAIL, "rahasia"))), failed);
    }

    #[test]
    fn connecting_is_logged() {
        let mut attempts = 0;
        let attempt = || {
            attempts += 1;
            if attempts == 1 {
                Err(Error::from_hresult(E_FAIL))
            } else {
                Ok(())
            }
        };
        retry(&mut Backoff::default(), &UNAVAILABLE, attempt, |_| {}).unwrap();
        let expected = [
            "Menghubungi pemutar musik gagal: Unspecified error (0x80004005)",
            "Menghubungi pemutar musik beres",
        ];
        assert_eq!(log::recorded(), expected);
    }
}
