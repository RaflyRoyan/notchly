//! Layout, hit areas and reveal animation. Sizes are in DIP, and callers pass
//! `now` as the time since boot.

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

pub const COLLAPSED: (f32, f32) = (200.0, 32.0);
/// Closed, with the CPU and memory use.
const COLLAPSED_STATS: (f32, f32) = (300.0, 32.0);
pub const EXPANDED: (f32, f32) = (420.0, 172.0);

pub const COVER: Rect = Rect::new(12.0, 12.0, 64.0, 64.0);
pub const TITLE: Rect = Rect::new(88.0, 12.0, 240.0, 20.0);
pub const ARTIST: Rect = Rect::new(88.0, 34.0, 240.0, 18.0);
pub const CLOCK: Rect = Rect::new(340.0, 12.0, 68.0, 20.0);
pub const PREV: Rect = Rect::new(150.0, 56.0, 28.0, 28.0);
pub const PLAY: Rect = Rect::new(190.0, 56.0, 28.0, 28.0);
pub const NEXT: Rect = Rect::new(230.0, 56.0, 28.0, 28.0);
/// Next to the buttons.
pub const PRAYER: Rect = Rect::new(264.0, 60.0, 144.0, 20.0);
/// Position of the song, the bar for it, and its length.
pub const SONG_TIME: Rect = Rect::new(12.0, 105.0, 48.0, 20.0);
pub const SONG_BAR: Rect = Rect::new(62.0, 105.0, 296.0, 20.0);
pub const SONG_LENGTH: Rect = Rect::new(360.0, 105.0, 48.0, 20.0);
/// Below the buttons.
pub const HIJRI: Rect = Rect::new(208.0, 85.0, 200.0, 18.0);
pub const MUTE: Rect = Rect::new(12.0, 130.0, 28.0, 28.0);
pub const SLIDER: Rect = Rect::new(48.0, 130.0, 132.0, 28.0);
pub const MIC: Rect = Rect::new(184.0, 130.0, 28.0, 28.0);
pub const TIMER_LABEL: Rect = Rect::new(216.0, 130.0, 112.0, 28.0);
pub const TIMER_TOGGLE: Rect = Rect::new(336.0, 130.0, 28.0, 28.0);
pub const TIMER_RESET: Rect = Rect::new(372.0, 130.0, 28.0, 28.0);

/// Distance from each end of `SLIDER` and `SONG_BAR` to the end of its track.
pub const SLIDER_INSET: f32 = 6.0;

/// Size of the closed pill.
pub fn closed_size(stats: bool) -> (f32, f32) {
    if stats { COLLAPSED_STATS } else { COLLAPSED }
}

/// Size of the pill while it opens or closes.
pub fn pill_size(closed: (f32, f32), progress: f32) -> (f32, f32) {
    let mix = |from: f32, to: f32| from + (to - from) * progress;
    (mix(closed.0, EXPANDED.0), mix(closed.1, EXPANDED.1))
}

/// Radius of the bottom corners while the pill opens or closes.
pub fn corner_radius(progress: f32) -> f32 {
    14.0 + 6.0 * progress
}

/// Converts DIP to physical pixels.
pub(crate) fn to_px(dip: f32, dpi: u32) -> i32 {
    (dip * dpi as f32 / 96.0).round() as i32
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Prev,
    PlayPause,
    Next,
    /// Where in the song, from 0 to 1.
    Seek(f32),
    Mic,
    Mute,
    Volume(f32),
    TimerPreset,
    TimerToggle,
    TimerReset,
}

/// The control at (`x`, `y`), in coordinates of the expanded pill.
pub fn hit_test(x: f32, y: f32) -> Option<Hit> {
    [
        (PREV, Hit::Prev),
        (PLAY, Hit::PlayPause),
        (NEXT, Hit::Next),
        (SONG_BAR, Hit::Seek(track_value(SONG_BAR, x))),
        (MIC, Hit::Mic),
        (MUTE, Hit::Mute),
        (SLIDER, Hit::Volume(slider_value(x))),
        (TIMER_LABEL, Hit::TimerPreset),
        (TIMER_TOGGLE, Hit::TimerToggle),
        (TIMER_RESET, Hit::TimerReset),
    ]
    .into_iter()
    .find_map(|(rect, hit)| rect.contains(x, y).then_some(hit))
}

/// Volume for a pointer at `x`, also when it is dragged past the slider ends.
/// The inset lets a click inside the slider reach exactly 0 and 1.
pub fn slider_value(x: f32) -> f32 {
    track_value(SLIDER, x)
}

fn track_value(area: Rect, x: f32) -> f32 {
    let track = area.w - 2.0 * SLIDER_INSET;
    ((x - area.x - SLIDER_INSET) / track).clamp(0.0, 1.0)
}

/// Such as 3:05 or 1:02:03.
pub fn format_length(length: Duration) -> String {
    let seconds = length.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn format_clock(hour: u32, minute: u32, h24: bool) -> String {
    if h24 {
        return format!("{hour:02}:{minute:02}");
    }
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let hour = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{hour}:{minute:02} {suffix}")
}

const ANIMATION: Duration = Duration::from_millis(200);
const CLOSE_DELAY: Duration = Duration::from_millis(300);

/// What the message loop has to wait for.
#[derive(Debug, PartialEq)]
pub enum Wake {
    /// Nothing changes without further input.
    None,
    /// An animation is running: draw the next frame.
    Frame,
    /// A transition starts at this time.
    At(Duration),
}

/// Whether the pill is open, and how far the animation towards that has got.
pub struct Reveal {
    animate: bool,
    inside: bool,
    held: bool,
    /// End of the delay after the pointer left.
    linger_until: Option<Duration>,
    /// Latest `open_for` deadline.
    open_until: Option<Duration>,
    /// Direction of the current transition.
    open: bool,
    /// Start of the current transition, and the linear position at that time.
    since: Duration,
    from: f32,
}

impl Reveal {
    pub fn new(animate: bool) -> Self {
        Self {
            animate,
            inside: false,
            held: false,
            linger_until: None,
            open_until: None,
            open: false,
            since: Duration::ZERO,
            from: 0.0,
        }
    }

    pub fn enter(&mut self, now: Duration) {
        self.settle(now);
        self.inside = true;
        self.apply(now);
    }

    pub fn leave(&mut self, now: Duration) {
        self.settle(now);
        if self.inside && !self.held {
            self.linger_until = Some(now + CLOSE_DELAY);
        }
        self.inside = false;
        self.apply(now);
    }

    /// Keeps the pill open while a drag is in progress.
    pub fn hold(&mut self, held: bool, now: Duration) {
        self.settle(now);
        if self.held && !held && !self.inside {
            self.linger_until = Some(now + CLOSE_DELAY);
        }
        self.held = held;
        self.apply(now);
    }

    pub fn open_for(&mut self, now: Duration, length: Duration) {
        self.settle(now);
        self.open_until = self.open_until.max(Some(now + length));
        self.apply(now);
    }

    /// 0 is closed, 1 is open.
    pub fn progress(&mut self, now: Duration) -> f32 {
        self.settle(now);
        // Ease out.
        let left = 1.0 - self.position(now);
        1.0 - left * left
    }

    /// Pass the same `now` as to the `progress` call that was drawn. With a later
    /// one the animation can end in between, and its last frame stays undrawn.
    /// Without animation there is never a `Frame`, so redraw after any input.
    pub fn next_wake(&mut self, now: Duration) -> Wake {
        self.settle(now);
        let target = if self.open { 1.0 } else { 0.0 };
        if self.position(now) != target {
            return Wake::Frame;
        }
        match self.deadline() {
            Some(at) if self.open && !self.inside && !self.held => Wake::At(at),
            _ => Wake::None,
        }
    }

    /// The time until which the pill stays open without pointer or drag.
    fn deadline(&self) -> Option<Duration> {
        self.linger_until.max(self.open_until)
    }

    /// Starts a close that fell due at or before `now`, dated at its deadline.
    fn settle(&mut self, now: Duration) {
        if self.open
            && !self.inside
            && !self.held
            && let Some(at) = self.deadline()
            && at <= now
        {
            self.turn(false, at);
        }
    }

    /// Turns the transition around if an input changed what is wanted.
    fn apply(&mut self, now: Duration) {
        let open = self.inside || self.held || self.deadline().is_some_and(|at| now < at);
        if open != self.open {
            self.turn(open, now);
        }
    }

    fn turn(&mut self, open: bool, at: Duration) {
        self.from = self.position(at);
        self.since = at;
        self.open = open;
    }

    /// Linear position of the animation, 0 to 1.
    fn position(&self, now: Duration) -> f32 {
        if !self.animate {
            return if self.open { 1.0 } else { 0.0 };
        }
        let elapsed = now.saturating_sub(self.since);
        let step = elapsed.as_nanos() as f32 / ANIMATION.as_nanos() as f32;
        let step = if self.open { step } else { -step };
        (self.from + step).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn to_px_scales_by_dpi() {
        assert_eq!(to_px(200.0, 96), 200);
        assert_eq!(to_px(200.0, 144), 300);
        assert_eq!(to_px(32.0, 120), 40);
    }

    #[test]
    fn hits_controls() {
        assert_eq!(hit_test(200.0, 70.0), Some(Hit::PlayPause));
        assert_eq!(hit_test(114.0, 142.0), Some(Hit::Volume(0.5)));
        assert_eq!(hit_test(210.0, 115.0), Some(Hit::Seek(0.5)));
        assert_eq!(hit_test(5.0, 5.0), None);
        assert_eq!((slider_value(-9.0), slider_value(999.0)), (0.0, 1.0));
    }

    #[test]
    fn slider_ends_are_clickable() {
        let y = SLIDER.y + 1.0;
        let last = SLIDER.x + SLIDER.w - 1.0;
        assert_eq!(hit_test(SLIDER.x, y), Some(Hit::Volume(0.0)));
        assert_eq!(hit_test(last, y), Some(Hit::Volume(1.0)));
        assert_eq!(slider_value(114.0), 0.5);
        let (low, high) = (slider_value(60.0), slider_value(168.0));
        assert!(low > 0.0 && (low + high - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pill_grows_between_both_sizes() {
        for closed in [closed_size(false), closed_size(true)] {
            assert_eq!(pill_size(closed, 0.0), closed);
            assert_eq!(pill_size(closed, 1.0), EXPANDED);
        }
        assert_eq!(pill_size(COLLAPSED, 0.5), (310.0, 102.0));
    }

    #[test]
    fn each_control_has_its_own_hit() {
        for (rect, hit) in [
            (PREV, Hit::Prev),
            (PLAY, Hit::PlayPause),
            (NEXT, Hit::Next),
            (MUTE, Hit::Mute),
            (MIC, Hit::Mic),
            (TIMER_LABEL, Hit::TimerPreset),
            (TIMER_TOGGLE, Hit::TimerToggle),
            (TIMER_RESET, Hit::TimerReset),
        ] {
            assert_eq!(hit_test(rect.x, rect.y), Some(hit));
            assert_eq!(
                hit_test(rect.x + rect.w - 0.5, rect.y + rect.h - 0.5),
                Some(hit)
            );
            assert_eq!(hit_test(rect.x, rect.y + rect.h), None);
        }
        for rect in [
            COVER,
            TITLE,
            ARTIST,
            CLOCK,
            PRAYER,
            HIJRI,
            SONG_TIME,
            SONG_LENGTH,
        ] {
            assert_eq!(hit_test(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0), None);
        }
    }

    #[test]
    fn formats_length() {
        let format = |seconds| format_length(Duration::from_secs(seconds));
        assert_eq!([0, 185, 3723].map(format), ["0:00", "3:05", "1:02:03"]);
    }

    #[test]
    fn formats_clock() {
        assert_eq!(format_clock(14, 5, true), "14:05");
        assert_eq!(format_clock(14, 5, false), "2:05 PM");
        assert_eq!(format_clock(0, 5, false), "12:05 AM");
        assert_eq!(format_clock(12, 0, false), "12:00 PM");
    }

    #[test]
    fn opens_then_closes_after_delay() {
        let mut r = Reveal::new(true);
        r.enter(ms(0));
        assert_eq!(r.progress(ms(0)), 0.0);
        assert_eq!(r.next_wake(ms(100)), Wake::Frame);
        assert_eq!(r.progress(ms(200)), 1.0);
        assert_eq!(r.next_wake(ms(200)), Wake::None);
        r.leave(ms(1000));
        assert_eq!(r.next_wake(ms(1000)), Wake::At(ms(1300)));
        assert_eq!(r.progress(ms(1299)), 1.0);
        assert_eq!(r.progress(ms(1500)), 0.0);
    }

    #[test]
    fn reentering_cancels_close() {
        let mut r = Reveal::new(false);
        r.enter(ms(0));
        r.leave(ms(100));
        r.enter(ms(300));
        assert_eq!(r.progress(ms(900)), 1.0);
    }

    #[test]
    fn dragging_keeps_open() {
        let mut r = Reveal::new(false);
        r.enter(ms(0));
        r.hold(true, ms(10));
        r.leave(ms(20));
        assert_eq!(r.progress(ms(5000)), 1.0);
        r.hold(false, ms(5000));
        assert_eq!(r.progress(ms(5299)), 1.0);
        assert_eq!(r.progress(ms(5300)), 0.0);
    }

    #[test]
    fn timed_open_and_no_animation() {
        let mut r = Reveal::new(false);
        r.open_for(ms(0), ms(5000));
        assert_eq!(r.progress(ms(0)), 1.0);
        assert_eq!(r.progress(ms(5000)), 0.0);
    }

    #[test]
    fn latest_reason_to_stay_open_wins() {
        let mut r = Reveal::new(false);
        r.open_for(ms(0), ms(5000));
        r.enter(ms(10));
        r.leave(ms(20));
        assert_eq!(r.next_wake(ms(20)), Wake::At(ms(5000)));
        r.enter(ms(4900));
        r.leave(ms(4900));
        r.open_for(ms(4900), ms(10));
        assert_eq!(r.next_wake(ms(4900)), Wake::At(ms(5200)));
    }

    #[test]
    fn reversing_does_not_jump() {
        let mut r = Reveal::new(true);
        r.enter(ms(0));
        let opening = r.progress(ms(100));
        assert!(opening > 0.0 && opening < 1.0);
        r.hold(true, ms(100));
        r.leave(ms(100));
        r.hold(false, ms(100));
        r.open_for(ms(100), ms(10));
        // Turns around at the deadline (400 ms), after fully opening.
        assert_eq!(r.progress(ms(400)), 1.0);
        let closing = r.progress(ms(450));
        r.enter(ms(450));
        assert_eq!(r.progress(ms(450)), closing);
        assert!(r.progress(ms(460)) > closing);
        assert_eq!(r.progress(ms(500)), 1.0);
    }

    #[test]
    fn mid_animation_close_starts_from_current_progress() {
        let mut r = Reveal::new(true);
        r.open_for(ms(0), ms(100));
        let at_deadline = r.progress(ms(100));
        let after = r.progress(ms(101));
        assert!(after < at_deadline && at_deadline - after < 0.02);
        assert_eq!(r.next_wake(ms(150)), Wake::Frame);
        assert_eq!(r.progress(ms(200)), 0.0);
        assert_eq!(r.next_wake(ms(200)), Wake::None);
    }

    #[test]
    fn overdue_close_counts_from_its_deadline() {
        let start = || {
            let mut r = Reveal::new(true);
            r.enter(ms(0));
            r.leave(ms(500));
            r
        };
        let mut often = start();
        for t in 500..=850 {
            often.progress(ms(t));
        }
        let mut once = start();
        assert_eq!(once.progress(ms(850)), often.progress(ms(850)));
        // An event arriving late still sees the close that was due at 800 ms.
        let mut late = start();
        late.enter(ms(850));
        assert_eq!(late.progress(ms(850)), often.progress(ms(850)));
    }
}
