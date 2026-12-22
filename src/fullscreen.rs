//! Detects fullscreen apps on the primary monitor.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONULL, MonitorFromWindow};
use windows::Win32::UI::Accessibility::{
    HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent, WINEVENTPROC,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND,
    GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, WINEVENT_OUTOFCONTEXT,
    WS_CAPTION,
};

/// Whether a window covers the whole `monitor`. A maximized window with a title
/// bar does too when the taskbar hides itself, but that is not fullscreen.
pub fn is_fullscreen(window: RECT, monitor: RECT, zoomed: bool, caption: bool) -> bool {
    let covers = window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom;
    covers && !(zoomed && caption)
}

/// A WinEvent hook that is removed on drop.
struct Hook(HWINEVENTHOOK);

impl Hook {
    /// Watches a range of events, of one thread or of all (0).
    fn new(first: u32, last: u32, thread: u32, callback: WINEVENTPROC) -> Hook {
        // SAFETY: an out-of-context hook only calls `callback` on this thread.
        Hook(unsafe {
            SetWinEventHook(
                first,
                last,
                None,
                callback,
                0,
                thread,
                WINEVENT_OUTOFCONTEXT,
            )
        })
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the hook was set on this thread; a failed one is null, which
        // the call rejects.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

/// A window and the hooks on its thread. Hooks on all threads would also report
/// every mouse movement.
struct Watched {
    window: HWND,
    _hooks: [Hook; 2],
}

impl Watched {
    fn new(window: HWND, callback: WINEVENTPROC) -> Option<Watched> {
        // SAFETY: a plain query; it returns 0 if the window is gone.
        let thread = unsafe { GetWindowThreadProcessId(window, None) };
        let hook = |first, last| Hook::new(first, last, thread, callback);
        (thread != 0).then(|| Watched {
            window,
            _hooks: [
                hook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
                hook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            ],
        })
    }
}

/// Calls back when the foreground window changes, and on events of the watched
/// windows' threads; `is_watched` tells which of those matter.
pub struct Watcher {
    callback: WINEVENTPROC,
    _switches: Hook,
    foreground: Option<Watched>,
    /// The fullscreen window found by the last check. It can close or shrink
    /// while the user works on another monitor.
    covering: Option<Watched>,
}

impl Watcher {
    pub fn new(callback: WINEVENTPROC) -> Watcher {
        Watcher {
            callback,
            _switches: Hook::new(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                0,
                callback,
            ),
            foreground: None,
            covering: None,
        }
    }

    pub fn is_watched(&self, window: HWND) -> bool {
        [&self.foreground, &self.covering]
            .into_iter()
            .flatten()
            .any(|watched| watched.window == window)
    }

    /// Whether a fullscreen app is on `monitor`, whose rectangle is `area`.
    pub fn check(&mut self, monitor: HMONITOR, area: RECT) -> bool {
        // SAFETY: plain queries; they fail harmlessly if a window is gone.
        unsafe {
            let foreground = GetForegroundWindow();
            watch(&mut self.foreground, foreground, self.callback);
            // Working on another monitor does not end fullscreen on this one.
            let window = if MonitorFromWindow(foreground, MONITOR_DEFAULTTONULL) == monitor {
                foreground
            } else {
                self.covering.as_ref().map(|w| w.window).unwrap_or_default()
            };
            let fullscreen = covers(window, area);
            let covering = if fullscreen { window } else { HWND::default() };
            watch(&mut self.covering, covering, self.callback);
            fullscreen
        }
    }
}

/// Makes `slot` watch `window`, keeping existing hooks if it already does.
fn watch(slot: &mut Option<Watched>, window: HWND, callback: WINEVENTPROC) {
    if slot.as_ref().is_none_or(|watched| watched.window != window) {
        *slot = Watched::new(window, callback);
    }
}

/// Whether `window` is a fullscreen app on the monitor with rectangle `area`.
unsafe fn covers(window: HWND, area: RECT) -> bool {
    // SAFETY: see `Watcher::check`; the pointers refer to locals.
    unsafe {
        if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
            return false;
        }
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        let mut name = [0; 16];
        let length = GetClassNameW(window, &mut name) as usize;
        let name = String::from_utf16_lossy(&name[..length]);
        // The desktop fills the screen too.
        if process == std::process::id() || name == "Progman" || name == "WorkerW" {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(window, &mut rect).is_err() {
            return false;
        }
        let caption = GetWindowLongW(window, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
        is_fullscreen(rect, area, IsZoomed(window).as_bool(), caption)
    }
}
