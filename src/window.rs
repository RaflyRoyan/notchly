//! The pill window: message loop, mouse, position and wake-ups.
//!
//! Window procedures are re-entered: calls such as `SetWindowPos` send messages
//! before they return. So every message only queues an `Input`, and `pump` hands
//! the inputs one by one to `Ui`, which it takes out of `UI` meanwhile.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use windows::Win32::Foundation::{
    GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SYSTEMTIME, SetLastError, WPARAM,
};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, DeleteObject, HRGN, InvalidateRect, ScreenToClient, SetWindowRgn,
    ValidateRect,
};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::WindowsProgramming::QueryInterruptTime;
use windows::Win32::UI::Accessibility::HWINEVENTHOOK;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EVENT_SYSTEM_FOREGROUND, EndMenu, GetCursorPos, GetMessageW, HWND_TOPMOST, IDC_ARROW,
    KillTimer, LoadCursorW, MA_NOACTIVATE, MSG, OBJID_WINDOW, PBT_APMRESUMEAUTOMATIC, PostMessageW,
    PostQuitMessage, RegisterClassExW, SPI_GETCLIENTAREAANIMATION, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, WHEEL_DELTA, WM_APP,
    WM_CAPTURECHANGED, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_POWERBROADCAST, WM_TIMECHANGE,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WindowFromPoint,
};
use windows::core::{BOOL, Error, Result, w};

use crate::config::{self, Config};
pub use crate::fullscreen::is_fullscreen;
use crate::fullscreen::{Recheck, Watcher};
use crate::log;
use crate::prayer::{self, Moment};
use crate::render::Renderer;
use crate::screen::{self, Screen};
use crate::state::{App, Effect, Event};
use crate::stats::Sampler;
use crate::tray::{self, MenuState, Tray, WM_MENU};
use crate::ui::{self, Hit, Reveal, Wake, to_px};

const WM_EVENTS: u32 = WM_APP + 1;
const TIMER_ID: usize = 1;
/// How long the pill stays open after a timer finishes or a prayer begins.
const ANNOUNCEMENT: Duration = Duration::from_secs(5);
/// Time between two readings of the CPU and memory use.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
/// Wait before trying again to set up graphics.
const RENDERER_RETRY: Duration = Duration::from_secs(1);

/// Window rectangle for `size` in DIP: centred on the top edge of `monitor`.
pub fn pill_rect(monitor: RECT, dpi: u32, size: (f32, f32)) -> RECT {
    let width = to_px(size.0, dpi);
    let left = monitor.left + (monitor.right - monitor.left - width) / 2;
    RECT {
        left,
        top: monitor.top,
        right: left + width,
        bottom: monitor.top + to_px(size.1, dpi),
    }
}

/// The number of seconds that the timer label shows.
fn whole_seconds(left: Duration) -> u64 {
    left.as_nanos().div_ceil(1_000_000_000) as u64
}

/// Whether the timer needs an `Event::Tick`: at the deadline, and while visible
/// also when the label no longer shows `shown` seconds.
fn tick_due(left: Option<Duration>, shown: Option<u64>, visible: bool) -> bool {
    left.is_some_and(|left| left.is_zero() || (visible && shown != Some(whole_seconds(left))))
}

/// `local` to the minute. `utc` is the same time in UTC.
fn moment(local: &SYSTEMTIME, utc: &SYSTEMTIME) -> Moment {
    let day = |t: &SYSTEMTIME| prayer::day_number(t.wYear.into(), t.wMonth.into(), t.wDay.into());
    let minute = |t: &SYSTEMTIME| i32::from(t.wHour) * 60 + i32::from(t.wMinute);
    // In seconds and rounded, because the clock goes on between the two readings.
    let seconds = |t: &SYSTEMTIME| minute(t) * 60 + i32::from(t.wSecond);
    let ahead = (day(local) - day(utc)) * 86_400 + seconds(local) - seconds(utc);
    Moment {
        day: day(local),
        minute: minute(local) as u32,
        utc_offset: (ahead + 30).div_euclid(60),
    }
}

/// The window area without the transparent bottom corners, so that they do not
/// take clicks. Its curve runs just outside the drawn one, to keep the smooth edge.
/// All sizes are in pixels.
unsafe fn pill_region(width: i32, height: i32, radius: f32) -> HRGN {
    // GDI rounds inwards, so the rectangle is one pixel larger on each side.
    let diameter = (radius * 2.0).round() as i32;
    // The right and bottom coordinates are exclusive.
    // SAFETY: no pointers; the caller owns the region.
    unsafe { CreateRoundRectRgn(-1, -diameter, width + 2, height + 2, diameter, diameter) }
}

/// Sends events to the UI thread from anywhere.
#[derive(Clone)]
pub struct EventSink {
    events: Sender<Event>,
    hwnd: isize,
}

impl EventSink {
    pub fn send(&self, event: Event) {
        if self.events.send(event).is_ok() {
            // SAFETY: posting to a window that is gone only fails.
            let _ = unsafe {
                PostMessageW(Some(HWND(self.hwnd as _)), WM_EVENTS, WPARAM(0), LPARAM(0))
            };
        }
    }
}

/// The open pill window.
pub struct Window {
    hwnd: HWND,
    sink: EventSink,
}

impl Window {
    /// Creates and shows the pill. Renders in software (WARP) to stay within the
    /// RAM limit; `--hardware` on the command line uses the GPU. See
    /// `docs/measurements.md`.
    pub fn open(config: Config) -> Result<Window> {
        let warp = !std::env::args_os().any(|arg| arg == "--hardware");

        // SAFETY: plain Win32 calls on the UI thread; every pointer passed refers
        // to a local that outlives the call.
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;

            let screen = Screen::find(config.monitor.as_deref())?;
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: w!("NotchlyPill"),
                ..Default::default()
            };
            if RegisterClassExW(&class) == 0 {
                return Err(Error::from_thread());
            }
            // `Ui::update` gives it its size and shows it.
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.lpszClassName,
                w!("Notchly"),
                WS_POPUP,
                screen.area.left,
                screen.area.top,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;

            let mut animate = BOOL(1);
            let _ = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut animate).cast()),
                Default::default(),
            );
            let (events, receiver) = channel();
            UI.set(Some(Box::new(Ui {
                hwnd,
                warp,
                renderer: Some(Renderer::new(hwnd, screen.dpi, warp)?),
                screen,
                watcher: Watcher::new(Some(on_win_event)),
                recheck: Recheck::default(),
                events: receiver,
                outside: Box::new(|_| {}),
                app: App::new(config),
                reveal: Reveal::new(animate.as_bool()),
                shown: false,
                size: None,
                second: None,
                sampler: Sampler::default(),
                sample_at: Duration::ZERO,
                retry: None,
                song_second: None,
                drawn: 0.0,
                dirty: true,
                pointer: None,
                tracking: false,
                pressed: None,
                dragging: false,
            })));
            queue(Input::Foreground);
            match Tray::new(hwnd) {
                Ok(tray) => {
                    TRAY.with(|slot| drop(slot.set(tray)));
                    with_tray(Tray::add);
                }
                Err(error) => log::failed("Menyiapkan tray", error),
            }
            let sink = EventSink {
                events,
                hwnd: hwnd.0 as isize,
            };
            Ok(Window { hwnd, sink })
        }
    }

    pub fn event_sink(&self) -> EventSink {
        self.sink.clone()
    }

    /// Runs the message loop until the window closes. Media and volume effects go
    /// to `outside`, on this thread; it must not wait for anything.
    pub fn run(self, outside: impl FnMut(Effect) + 'static) -> Result<()> {
        if let Some(mut ui) = UI.take() {
            ui.outside = Box::new(outside);
            UI.set(Some(ui));
        }
        let mut msg = MSG::default();
        let result = loop {
            // SAFETY: `msg` outlives both calls.
            unsafe {
                match GetMessageW(&mut msg, None, 0, 0).0 {
                    0 => break Ok(()),
                    -1 => break Err(Error::from_thread()),
                    // Only here is `UI` certain to be free. Opened from the menu's own
                    // loop, it would be a second menu; there `wnd_proc` ignores it.
                    _ if msg.message == WM_MENU => open_menu(&self.sink),
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        };
        // After an error the window still exists, and with it the tray icon.
        // SAFETY: no pointers.
        let _ = unsafe { DestroyWindow(self.hwnd) };
        // Release hooks and graphics here rather than during thread exit.
        drop(UI.take());
        result
    }
}

/// Time since boot, including sleep. The only source of `now`.
pub(crate) fn clock() -> Duration {
    // SAFETY: no arguments. The unit is 100 ns.
    let ticks = unsafe { QueryInterruptTime() };
    Duration::from_micros(ticks / 10)
}

enum Input {
    Paint,
    Timer,
    Resumed,
    TimeChanged,
    Events,
    /// Another window became the foreground window.
    Foreground,
    /// A window moved, appeared or went away.
    WindowChanged(HWND),
    ScreenChanged,
    Dpi(u32),
    /// Client coordinates in pixels.
    MouseMove(i32, i32),
    MouseDown(i32, i32),
    MouseUp(i32, i32),
    MouseLeave,
    /// In notches, up is positive.
    Wheel(f32),
    CaptureLost,
}

thread_local! {
    static INPUTS: RefCell<VecDeque<Input>> = const { RefCell::new(VecDeque::new()) };
    /// Empty while an input is being handled.
    static UI: Cell<Option<Box<Ui>>> = const { Cell::new(None) };
    static TRAY: OnceCell<Tray> = const { OnceCell::new() };
}

/// Queues `input` and handles it now, or right after the one being handled. Leaves
/// the last error of the thread as it was, because the loop of the tray menu can be
/// the caller, and `tray` reads its error afterwards.
fn queue(input: Input) {
    // SAFETY: no pointers.
    let error = unsafe { GetLastError() };
    INPUTS.with_borrow_mut(|inputs| inputs.push_back(input));
    if let Some(mut ui) = UI.take() {
        while let Some(input) = INPUTS.with_borrow_mut(VecDeque::pop_front) {
            ui.handle(input);
        }
        UI.set(Some(ui));
    }
    // SAFETY: no pointers.
    unsafe { SetLastError(error) };
}

/// Runs the tray menu. `UI` stays available, so everything else goes on meanwhile.
fn open_menu(sink: &EventSink) {
    let Some(ui) = UI.take() else { return };
    let state = MenuState {
        hidden: ui.app.hidden(),
        autostart: tray::autostart(),
        config: ui.app.config().clone(),
        monitors: screen::choices(),
    };
    UI.set(Some(ui));
    with_tray(|tray| tray.open_menu(&state, sink));
}

/// `None` without a tray.
fn with_tray<T>(use_tray: impl FnOnce(&Tray) -> T) -> Option<T> {
    TRAY.with(|tray| tray.get().map(use_tray))
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let x = lparam.0 as i16 as i32;
    let y = (lparam.0 >> 16) as i16 as i32;
    let input = match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            // SAFETY: called by the system with a valid window handle.
            let _ = unsafe { ValidateRect(Some(hwnd), None) };
            Input::Paint
        }
        WM_TIMER => Input::Timer,
        WM_EVENTS => Input::Events,
        WM_MOUSEMOVE => Input::MouseMove(x, y),
        WM_LBUTTONDOWN => Input::MouseDown(x, y),
        WM_LBUTTONUP => Input::MouseUp(x, y),
        WM_MOUSELEAVE => Input::MouseLeave,
        // Windows sends it to the window under the pointer.
        WM_MOUSEWHEEL => Input::Wheel((wparam.0 >> 16) as i16 as f32 / WHEEL_DELTA as f32),
        WM_CAPTURECHANGED => Input::CaptureLost,
        WM_DPICHANGED => Input::Dpi(wparam.0 as u32 & 0xFFFF),
        WM_DISPLAYCHANGE => Input::ScreenChanged,
        WM_TIMECHANGE => Input::TimeChanged,
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_APMRESUMEAUTOMATIC {
                queue(Input::Resumed);
            }
            return LRESULT(1);
        }
        WM_DESTROY => {
            with_tray(Tray::remove);
            // SAFETY: no pointers.
            unsafe {
                // An open menu would keep the message loop waiting.
                let _ = EndMenu();
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        _ if with_tray(|tray| tray.on_message(msg, lparam)) == Some(true) => return LRESULT(0),
        // SAFETY: called by the system with a valid window handle.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    };
    queue(input);
    LRESULT(0)
}

/// Receives the events that `Watcher` asked for.
unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        queue(Input::Foreground);
    } else if object == OBJID_WINDOW.0 && child == CHILDID_SELF as i32 {
        queue(Input::WindowChanged(hwnd));
    }
}

/// Everything the UI thread owns.
struct Ui {
    hwnd: HWND,
    warp: bool,
    screen: Screen,
    /// `None` after a failure; the next frame or `retry` tries again.
    renderer: Option<Renderer>,
    watcher: Watcher,
    recheck: Recheck,
    events: Receiver<Event>,
    /// Carries out the effects that do not concern the window.
    outside: Box<dyn FnMut(Effect)>,
    app: App,
    reveal: Reveal,
    shown: bool,
    /// Current window size in DIP; `None` if it has to be set again.
    size: Option<(f32, f32)>,
    /// Seconds left at the last tick of a running timer.
    second: Option<u64>,
    sampler: Sampler,
    /// When to read the CPU and memory use, while they show.
    sample_at: Duration,
    /// When to redraw after the renderer failed.
    retry: Option<Duration>,
    /// Position of the song in the last frame.
    song_second: Option<u64>,
    /// Progress of the last frame.
    drawn: f32,
    /// The content changed since the last frame.
    dirty: bool,
    /// Pointer in DIP, from the middle of the top edge, which stays in place when
    /// the window changes size.
    pointer: Option<(f32, f32)>,
    /// A `WM_MOUSELEAVE` is due.
    tracking: bool,
    /// Button under the last mouse press.
    pressed: Option<Hit>,
    /// The volume slider is being dragged, with the mouse captured.
    dragging: bool,
}

impl Ui {
    fn handle(&mut self, input: Input) {
        if let Input::WindowChanged(window) = input
            && !self.watcher.is_watched(window)
        {
            return;
        }
        let now = clock();
        let paint = matches!(input, Input::Paint);
        match input {
            // The pill may have grown under a resting pointer.
            Input::Paint => self.hover(now),
            // `catch_up` does the work.
            Input::Timer => {}
            Input::Resumed => self.apply(Event::Resumed, now),
            Input::TimeChanged => self.dirty = true,
            Input::Events => {
                while let Ok(event) = self.events.try_recv() {
                    self.apply(event, now);
                }
            }
            Input::Foreground | Input::WindowChanged(_) => {
                self.check_fullscreen(now);
                self.recheck.changed(now);
            }
            Input::ScreenChanged => self.find_screen(now),
            Input::Dpi(dpi) => self.set_dpi(dpi),
            Input::MouseMove(x, y) => {
                self.point_at(x, y, now);
                if self.dragging {
                    self.drag(now);
                }
            }
            Input::MouseDown(x, y) => {
                self.point_at(x, y, now);
                self.pressed = self.control(now);
                if matches!(self.pressed, Some(Hit::Volume(_))) {
                    self.pressed = None;
                    self.dragging = true;
                    self.reveal.hold(true, now);
                    // SAFETY: the window belongs to this thread.
                    unsafe { SetCapture(self.hwnd) };
                    self.drag(now);
                } else if let Some(hit @ Hit::Seek(_)) = self.pressed {
                    // At once: until the release the mouse can move on the bar.
                    self.pressed = None;
                    self.apply(Event::Click(hit), now);
                }
            }
            Input::MouseUp(x, y) => {
                self.point_at(x, y, now);
                if self.dragging {
                    self.drag(now);
                    // SAFETY: no arguments.
                    let _ = unsafe { ReleaseCapture() };
                    self.end_drag(now);
                } else if let Some(hit) = self.pressed.take()
                    && self.control(now) == Some(hit)
                {
                    self.apply(Event::Click(hit), now);
                }
            }
            Input::MouseLeave => {
                self.tracking = false;
                // During a drag the captured mouse still reports its position.
                if !self.dragging {
                    self.pointer = None;
                    self.pressed = None;
                    self.hover(now);
                }
            }
            Input::Wheel(notches) => {
                // During a drag the pointer decides.
                if !self.dragging {
                    let event = match self.control(now) {
                        Some(Hit::TimerPreset) => Event::ScrollTimer(notches),
                        _ => Event::Scroll(notches),
                    };
                    self.apply(event, now);
                }
            }
            Input::CaptureLost => {
                if self.dragging {
                    self.pointer = self.find_pointer();
                    self.hover(now);
                    self.end_drag(now);
                }
            }
        }
        // One reading for both, so that a minute change in between is not lost.
        // SAFETY: no arguments.
        let time = unsafe { GetLocalTime() };
        self.catch_up(now, &time);
        self.update(now, &time, paint);
    }

    /// Does everything that has fallen due. Runs after every input, because input
    /// goes before `WM_TIMER` and each update replaces the timer.
    fn catch_up(&mut self, now: Duration, time: &SYSTEMTIME) {
        if self.recheck.take(now) {
            self.check_fullscreen(now);
        }
        let left = self.app.timer_left(now);
        if tick_due(left, self.second, self.app.visible()) {
            self.apply(Event::Tick, now);
            self.second = left.map(whole_seconds);
        }
        // SAFETY: no arguments.
        let utc = unsafe { GetSystemTime() };
        self.apply(Event::Time(moment(time, &utc)), now);
        if self.shows_stats() && self.sample_at <= now {
            self.sample_at = now + SAMPLE_INTERVAL;
            if let Some(Some(stats)) = log::checked("Membaca CPU dan RAM", self.sampler.sample()) {
                self.apply(Event::Stats(stats), now);
            }
        }
        if self.retry.is_some_and(|at| at <= now) {
            self.retry = None;
            self.dirty = true;
        }
    }

    fn shows_stats(&self) -> bool {
        self.app.visible() && self.app.config().show_stats
    }

    fn closed_size(&self) -> (f32, f32) {
        ui::closed_size(self.app.config().show_stats)
    }

    fn apply(&mut self, event: Event, now: Duration) {
        for effect in self.app.apply(event, now) {
            self.perform(effect, now);
        }
    }

    /// Carries out what `App` asks for.
    fn perform(&mut self, effect: Effect, now: Duration) {
        match effect {
            Effect::Redraw => self.dirty = true,
            // `update` follows `App::visible`.
            Effect::Visibility => {}
            Effect::SaveSettings => {
                let saved = config::save(&config::dir(), self.app.config());
                log::checked("Menyimpan pengaturan", saved);
            }
            Effect::MoveToMonitor => self.find_screen(now),
            Effect::TimerFinished | Effect::PrayerReminder { .. } => {
                if effect != (Effect::PrayerReminder { sound: false }) {
                    // SAFETY: the alias is a static string.
                    let _ = unsafe {
                        PlaySoundW(w!("SystemNotification"), None, SND_ALIAS | SND_ASYNC)
                    };
                }
                if self.app.visible() {
                    self.reveal.open_for(now, ANNOUNCEMENT);
                }
            }
            Effect::Media(_)
            | Effect::RefreshMedia
            | Effect::SetVolume(_)
            | Effect::SetMute(_)
            | Effect::RebindVolume
            | Effect::SetMicMute(_)
            | Effect::RefreshMic
            | Effect::RebindMic => (self.outside)(effect),
        }
    }

    /// Brings the window in line with the state, and plans the next wake-up. Runs
    /// after every input.
    fn update(&mut self, now: Duration, time: &SYSTEMTIME, paint: bool) {
        let recheck = self.recheck.due().map(|at| at.saturating_sub(now));
        let into_minute =
            Duration::from_millis(u64::from(time.wSecond) * 1000 + u64::from(time.wMilliseconds));
        if !self.app.visible() {
            if self.shown {
                self.hide(now);
            }
            // Only the timer, the prayers and the fullscreen check matter now.
            let prayer = self.app.minutes_to_prayer().map(|minutes| {
                Duration::from_secs(u64::from(minutes) * 60).saturating_sub(into_minute)
            });
            let next = [self.app.timer_left(now), prayer, recheck];
            self.wake_in(next.into_iter().flatten().min());
            return;
        }

        let progress = self.reveal.progress(now);
        let wake = self.reveal.next_wake(now);
        let size = if progress > 0.0 || wake == Wake::Frame {
            ui::EXPANDED
        } else {
            self.closed_size()
        };
        let resized = self.size != Some(size);
        if resized {
            self.place(size);
        }
        if paint || resized || !self.shown {
            self.draw(progress, size.0, now);
        }
        if !self.shown {
            self.shown = true;
            // SAFETY: the window belongs to this thread.
            let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
        }
        // The position of the song only shows while the pill is open.
        let open = size == ui::EXPANDED;
        let song_second = self.app.song_position(now).map(|at| at.as_secs());
        if open && song_second != self.song_second {
            self.dirty = true;
        }
        // Each frame asks for the next one. `Present` waits for the display, and
        // `WM_PAINT` lets input go first.
        if self.dirty || wake == Wake::Frame || progress != self.drawn {
            // SAFETY: the window belongs to this thread.
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }

        let mut next = Duration::from_secs(60).saturating_sub(into_minute);
        if let Wake::At(at) = wake {
            next = next.min(at.saturating_sub(now));
        }
        if let Some(left) = self.app.timer_left(now) {
            // The label changes at whole seconds.
            let part = Duration::from_nanos(left.subsec_nanos().into());
            next = next.min(if part.is_zero() {
                Duration::from_secs(1).min(left)
            } else {
                part
            });
        }
        let retry = self.retry.map(|at| at.saturating_sub(now));
        let sample = self
            .shows_stats()
            .then(|| self.sample_at.saturating_sub(now));
        let song = self.app.song_wait(now).filter(|_| open);
        for delay in [recheck, retry, sample, song].into_iter().flatten() {
            next = next.min(delay);
        }
        self.wake_in(Some(next));
    }

    /// Sets the one-shot timer; each update replaces it. Windows waits for at
    /// least 10 ms, so an overdue time cannot cause a busy loop.
    fn wake_in(&self, delay: Option<Duration>) {
        // SAFETY: the window belongs to this thread.
        unsafe {
            match delay {
                Some(delay) => {
                    // Rounded up, to not wake just before the time.
                    let ms = (delay.as_millis() + 1).min(i32::MAX as u128) as u32;
                    SetTimer(Some(self.hwnd), TIMER_ID, ms, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID);
                }
            }
        }
    }

    fn draw(&mut self, progress: f32, width: f32, now: Duration) {
        let scene = self.app.scene(now);
        // Drawing fails when the graphics device is lost (`DXGI_ERROR_DEVICE_REMOVED`,
        // `DXGI_ERROR_DEVICE_RESET`, `D2DERR_RECREATE_TARGET`). Any failure gets
        // one new renderer right away, then one per frame or `RENDERER_RETRY`.
        for _ in 0..2 {
            if self.renderer.is_none() {
                self.renderer = Renderer::new(self.hwnd, self.screen.dpi, self.warp)
                    .map_err(|error| log::failed("Menyiapkan grafis", error))
                    .ok();
            }
            let Some(renderer) = &mut self.renderer else {
                break;
            };
            match renderer.draw(&scene, progress, width) {
                Ok(()) => {
                    log::solved("Menyiapkan grafis");
                    log::solved("Menggambar");
                    break;
                }
                Err(error) => log::failed("Menggambar", error),
            }
            self.renderer = None;
        }
        self.retry = self.renderer.is_none().then_some(now + RENDERER_RETRY);
        self.song_second = self.app.song_position(now).map(|at| at.as_secs());
        self.drawn = progress;
        self.dirty = false;
    }

    fn place(&mut self, size: (f32, f32)) {
        self.size = Some(size);
        let dpi = self.screen.dpi;
        let rect = pill_rect(self.screen.area, dpi, size);
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let progress = if size == ui::EXPANDED { 1.0 } else { 0.0 };
        let radius = ui::corner_radius(progress) * dpi as f32 / 96.0;
        // SAFETY: the window belongs to this thread.
        unsafe {
            // Just after a composed frame, the resize and the shifted content of the
            // following `draw` appear together in the next one.
            if self.shown {
                let _ = DwmFlush();
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                width,
                height,
                SWP_NOACTIVATE,
            );
            let region = pill_region(width, height, radius);
            // The window owns the region from here on, unless the call fails.
            if SetWindowRgn(self.hwnd, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }

    fn hide(&mut self, now: Duration) {
        self.shown = false;
        self.pointer = None;
        self.pressed = None;
        self.hover(now);
        // SAFETY: the window belongs to this thread.
        unsafe {
            if self.dragging {
                let _ = ReleaseCapture();
                self.end_drag(now);
            }
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        // `WM_MOUSELEAVE` may not come for a hidden window. Last, because
        // `end_drag` starts tracking.
        self.tracking = false;
    }

    /// Goes to the chosen monitor.
    fn find_screen(&mut self, now: Duration) {
        if let Ok(screen) = Screen::find(self.app.config().monitor.as_deref()) {
            self.set_dpi(screen.dpi);
            self.screen = screen;
        }
        self.check_fullscreen(now);
    }

    fn set_dpi(&mut self, dpi: u32) {
        if dpi != self.screen.dpi || self.renderer.is_none() {
            self.screen.dpi = dpi;
            // The buffers have a fixed size and scale.
            self.renderer = None;
        }
        self.size = None;
    }

    fn check_fullscreen(&mut self, now: Duration) {
        let fullscreen = self.watcher.check(self.screen.monitor, self.screen.area);
        self.apply(Event::Fullscreen(fullscreen), now);
    }

    /// Converts client pixels to a position like `pointer`.
    fn to_pill(&self, x: i32, y: i32) -> (f32, f32) {
        let scale = 96.0 / self.screen.dpi as f32;
        let width = self.size.unwrap_or_else(|| self.closed_size()).0;
        (x as f32 * scale - width / 2.0, y as f32 * scale)
    }

    /// Handles the position of a mouse message.
    fn point_at(&mut self, x: i32, y: i32, now: Duration) {
        self.pointer = Some(self.to_pill(x, y));
        self.hover(now);
        if !self.dragging && !self.tracking {
            self.track();
        }
    }

    /// Where the pointer is, if it is over the window.
    fn find_pointer(&self) -> Option<(f32, f32)> {
        let mut point = POINT::default();
        // SAFETY: `point` outlives the calls.
        unsafe {
            GetCursorPos(&mut point).ok()?;
            if WindowFromPoint(point) != self.hwnd {
                return None;
            }
            ScreenToClient(self.hwnd, &mut point).ok().ok()?;
        }
        Some(self.to_pill(point.x, point.y))
    }

    /// Tells `Reveal` whether the pointer is on the pill. The window is larger
    /// than the pill during the animation.
    fn hover(&mut self, now: Duration) {
        let (width, height) = ui::pill_size(self.closed_size(), self.reveal.progress(now));
        let inside = self
            .pointer
            .is_some_and(|(x, y)| x.abs() <= width / 2.0 && (0.0..height).contains(&y));
        if inside {
            self.reveal.enter(now);
        } else {
            self.reveal.leave(now);
        }
    }

    /// The control under the pointer, once the open content shows.
    fn control(&mut self, now: Duration) -> Option<Hit> {
        let (x, y) = self.pointer?;
        if self.reveal.progress(now) < 0.5 {
            return None;
        }
        ui::hit_test(x + ui::EXPANDED.0 / 2.0, y)
    }

    fn drag(&mut self, now: Duration) {
        if let Some((x, _)) = self.pointer {
            let level = ui::slider_value(x + ui::EXPANDED.0 / 2.0);
            self.apply(Event::Click(Hit::Volume(level)), now);
        }
    }

    /// Expects an up-to-date hover state and a released mouse. The `CaptureLost`
    /// that follows a release does nothing.
    fn end_drag(&mut self, now: Duration) {
        self.dragging = false;
        self.reveal.hold(false, now);
        // `WM_MOUSELEAVE` was not sent during the capture. If the pointer is
        // already elsewhere, this sends it now.
        self.track();
    }

    fn track(&mut self) {
        let mut event = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: `event` outlives the call.
        self.tracking = unsafe { TrackMouseEvent(&mut event) }.is_ok();
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Gdi::PtInRegion;

    use super::*;

    #[test]
    fn pill_rect_is_centred_on_the_top_edge() {
        let monitor = RECT {
            left: -1920,
            top: 100,
            right: 0,
            bottom: 1180,
        };
        let rect = pill_rect(monitor, 144, ui::COLLAPSED);
        assert_eq!(
            (rect.left, rect.top, rect.right, rect.bottom),
            (-1110, 100, -810, 148)
        );
    }

    #[test]
    fn fullscreen_rules() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let part = RECT {
            bottom: 1040,
            ..mon
        };
        assert!(is_fullscreen(mon, mon, false, false));
        assert!(!is_fullscreen(part, mon, false, false));
        assert!(!is_fullscreen(mon, mon, true, true)); // maximized, taskbar auto-hide
        let second = RECT {
            left: 1920,
            right: 3840,
            ..mon
        };
        assert!(!is_fullscreen(second, mon, false, false));
    }

    #[test]
    fn centers_with_offset_and_dpi() {
        let mon = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        assert_eq!(
            pill_rect(mon, 144, (200.0, 32.0)),
            RECT {
                left: 2730,
                top: 0,
                right: 3030,
                bottom: 48
            }
        );
    }

    #[test]
    fn ticks_once_per_displayed_second() {
        let ms = Duration::from_millis;
        assert!(!tick_due(None, None, true));
        assert!(!tick_due(None, Some(5), true));
        // 4.001 s and 5 s both read "00:05".
        assert!(!tick_due(Some(ms(5000)), Some(5), true));
        assert!(!tick_due(Some(ms(4001)), Some(5), true));
        assert!(tick_due(Some(ms(4000)), Some(5), true));
        assert!(tick_due(Some(ms(1200)), Some(5), true));
        assert!(tick_due(Some(ms(4000)), None, true));
        assert!(tick_due(Some(ms(0)), Some(1), true));
    }

    #[test]
    fn moment_knows_the_offset_across_midnight() {
        let time = |day, hour, minute, second| SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDay: day,
            wHour: hour,
            wMinute: minute,
            wSecond: second,
            ..Default::default()
        };
        let expected = |day, minute, utc_offset| Moment {
            day,
            minute,
            utc_offset,
        };
        // The clock went on by a second between the readings.
        let early = moment(&time(23, 3, 48, 59), &time(22, 20, 49, 0));
        assert_eq!(early, expected(20_810, 228, 420));
        let west = moment(&time(22, 22, 0, 0), &time(23, 3, 30, 0));
        assert_eq!(west, expected(20_809, 1320, -330));
    }

    #[test]
    fn hidden_timer_only_ticks_at_its_deadline() {
        let ms = Duration::from_millis;
        assert!(!tick_due(Some(ms(4000)), Some(5), false));
        assert!(!tick_due(Some(ms(1)), None, false));
        assert!(tick_due(Some(ms(0)), Some(5), false));
    }

    #[test]
    fn frequent_input_does_not_delay_ticks() {
        let mut shown = None;
        let mut ticks = vec![];
        for t in (0..=5500).step_by(8) {
            let left = Duration::from_millis(5500 - t);
            if tick_due(Some(left), shown, true) {
                shown = Some(whole_seconds(left));
                ticks.push((t, shown.unwrap()));
            }
        }
        let expected = [(0, 6), (504, 5), (1504, 4), (2504, 3), (3504, 2), (4504, 1)];
        assert_eq!(ticks, expected);
        assert!(tick_due(Some(Duration::ZERO), shown, true));
    }

    #[test]
    fn region_frees_only_the_corners() {
        for dpi in [96, 144, 192] {
            let (width, height) = (to_px(420.0, dpi), to_px(150.0, dpi));
            let radius = ui::corner_radius(1.0) * dpi as f32 / 96.0;
            // SAFETY: the region is created, queried and freed here.
            unsafe {
                let region = pill_region(width, height, radius);
                let inside = |x, y| PtInRegion(region, x, y).as_bool();
                assert!(inside(0, 0) && inside(width - 1, 0));
                assert!(inside(width / 2, height - 1) && inside(0, height / 2));
                assert!(!inside(0, height - 1) && !inside(width - 1, height - 1));
                // Every pixel that the curve touches stays inside.
                for x in 0..radius as i32 {
                    for y in 0..radius as i32 {
                        let dx = radius - (x + 1) as f32;
                        let dy = radius - (y + 1) as f32;
                        if dx.hypot(dy) < radius {
                            assert!(inside(x, height - 1 - y), "left {x} {y}");
                            assert!(inside(width - 1 - x, height - 1 - y), "right {x} {y}");
                        }
                    }
                }
                let _ = DeleteObject(region.into());
            }
        }
    }
}
