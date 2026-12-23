//! Application state: events in, effects and a drawable scene out. Callers pass
//! `now` as the time since boot.

use std::sync::Arc;
use std::time::Duration;

use crate::timer::{Phase, Status, Timer};
use crate::ui::{Hit, format_clock};

/// Album art.
#[derive(Clone, Debug, PartialEq)]
pub struct Cover {
    pub width: u32,
    pub height: u32,
    /// Premultiplied alpha.
    pub bgra: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    pub title: String,
    pub artist: String,
    pub cover: Option<Arc<Cover>>,
    pub playing: bool,
    pub can_prev: bool,
    pub can_toggle: bool,
    pub can_next: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VolumeInfo {
    pub level: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MediaCommand {
    Prev,
    Toggle,
    Next,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Media(Option<MediaInfo>),
    Volume(Option<VolumeInfo>),
    DefaultDeviceChanged,
    Click(Hit),
    Tick,
    /// The PC woke up.
    Resumed,
    Fullscreen(bool),
    ToggleHidden,
    SetFormat24h(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Redraw,
    /// `visible()` changed.
    Visibility,
    Media(MediaCommand),
    RefreshMedia,
    SetVolume(f32),
    SetMute(bool),
    RebindVolume,
    TimerFinished,
}

/// Everything the renderer draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub clock: String,
    pub title: String,
    pub artist: String,
    pub cover: Option<Arc<Cover>>,
    pub playing: bool,
    pub can_prev: bool,
    pub can_toggle: bool,
    pub can_next: bool,
    pub volume: Option<VolumeInfo>,
    pub timer_label: String,
    pub timer_running: bool,
    /// Running or paused.
    pub timer_active: bool,
    pub can_reset: bool,
}

pub struct App {
    format_24h: bool,
    media: Option<MediaInfo>,
    volume: Option<VolumeInfo>,
    timer: Timer,
    fullscreen: bool,
    hidden: bool,
}

impl App {
    pub fn new(format_24h: bool) -> Self {
        Self {
            format_24h,
            media: None,
            volume: None,
            timer: Timer::new(),
            fullscreen: false,
            hidden: false,
        }
    }

    pub fn apply(&mut self, event: Event, now: Duration) -> Vec<Effect> {
        let was_visible = self.visible();
        match event {
            Event::Media(media) => return redraw_if(replace(&mut self.media, media)),
            Event::Volume(volume) => return redraw_if(replace(&mut self.volume, volume)),
            Event::SetFormat24h(h24) => return redraw_if(replace(&mut self.format_24h, h24)),
            Event::DefaultDeviceChanged => return vec![Effect::RebindVolume],
            Event::Click(hit) => return self.click(hit, now),
            Event::Tick => {
                let running = self.timer.status() == Status::Running;
                return self.finish_timer(now).unwrap_or_else(|| redraw_if(running));
            }
            Event::Resumed => {
                let mut effects = self.apply(Event::Tick, now);
                effects.push(Effect::RefreshMedia);
                return effects;
            }
            Event::Fullscreen(fullscreen) => self.fullscreen = fullscreen,
            Event::ToggleHidden => self.hidden = !self.hidden,
        }
        if self.visible() == was_visible {
            vec![]
        } else {
            vec![Effect::Visibility]
        }
    }

    pub fn visible(&self) -> bool {
        !self.fullscreen && !self.hidden
    }

    /// Whether the user hid the pill.
    pub fn hidden(&self) -> bool {
        self.hidden
    }

    pub fn format_24h(&self) -> bool {
        self.format_24h
    }

    /// Time left while the timer runs.
    pub fn timer_left(&self, now: Duration) -> Option<Duration> {
        (self.timer.status() == Status::Running).then(|| self.timer.remaining(now))
    }

    pub fn scene(&self, now: Duration, hour: u32, minute: u32) -> Scene {
        let media = self.media.as_ref();
        let title = match media {
            None => "Tidak ada musik",
            Some(m) if m.title.trim().is_empty() => "Tanpa judul",
            Some(m) => &m.title,
        };
        let name = match self.timer.phase() {
            Phase::Focus => "Fokus",
            Phase::Break => "Istirahat",
            Phase::Simple => "Timer",
        };
        // Rounded up, so 00:00 only shows once the time is over.
        let left = self.timer.remaining(now).as_nanos().div_ceil(1_000_000_000);
        let status = self.timer.status();
        Scene {
            clock: format_clock(hour, minute, self.format_24h),
            title: title.to_owned(),
            artist: media.map(|m| m.artist.clone()).unwrap_or_default(),
            cover: media.and_then(|m| m.cover.clone()),
            playing: media.is_some_and(|m| m.playing),
            can_prev: media.is_some_and(|m| m.can_prev),
            can_toggle: media.is_some_and(|m| m.can_toggle),
            can_next: media.is_some_and(|m| m.can_next),
            volume: self.volume.clone(),
            timer_label: format!("{name} {:02}:{:02}", left / 60, left % 60),
            timer_running: status == Status::Running,
            timer_active: status != Status::Idle,
            can_reset: self.can_reset(),
        }
    }

    /// Idle outside a break is already at the start.
    fn can_reset(&self) -> bool {
        self.timer.status() != Status::Idle || self.timer.phase() == Phase::Break
    }

    fn click(&mut self, hit: Hit, now: Duration) -> Vec<Effect> {
        match hit {
            Hit::Prev => self.command(MediaCommand::Prev, |m| m.can_prev),
            Hit::PlayPause => self.command(MediaCommand::Toggle, |m| m.can_toggle),
            Hit::Next => self.command(MediaCommand::Next, |m| m.can_next),
            Hit::Mute => match &mut self.volume {
                Some(volume) => {
                    volume.muted = !volume.muted;
                    vec![Effect::SetMute(volume.muted), Effect::Redraw]
                }
                None => vec![],
            },
            Hit::Volume(level) => match &mut self.volume {
                Some(volume) if volume.level != level => {
                    // Raising the level also unmutes, like the slider of Windows.
                    let unmute = volume.muted && level > volume.level;
                    volume.level = level;
                    let mut effects = vec![Effect::SetVolume(level)];
                    if unmute {
                        volume.muted = false;
                        effects.push(Effect::SetMute(false));
                    }
                    effects.push(Effect::Redraw);
                    effects
                }
                _ => vec![],
            },
            Hit::TimerPreset | Hit::TimerToggle | Hit::TimerReset => self.timer_click(hit, now),
        }
    }

    fn command(&self, command: MediaCommand, enabled: fn(&MediaInfo) -> bool) -> Vec<Effect> {
        if self.media.as_ref().is_some_and(enabled) {
            vec![Effect::Media(command)]
        } else {
            vec![]
        }
    }

    fn timer_click(&mut self, hit: Hit, now: Duration) -> Vec<Effect> {
        // A click that arrives after the deadline was aimed at a stale timer.
        if let Some(finished) = self.finish_timer(now) {
            return finished;
        }
        let idle = self.timer.status() == Status::Idle;
        match hit {
            Hit::TimerPreset if idle => self.timer.next_preset(),
            Hit::TimerToggle => self.timer.toggle(now),
            Hit::TimerReset if self.can_reset() => self.timer.reset(),
            _ => return vec![],
        }
        vec![Effect::Redraw]
    }

    /// The effects of the timer finishing, if it does so now.
    fn finish_timer(&mut self, now: Duration) -> Option<Vec<Effect>> {
        self.timer
            .tick(now)
            .then(|| vec![Effect::TimerFinished, Effect::Redraw])
    }
}

/// Stores `new` and reports whether it differs from the old value.
fn replace<T: PartialEq>(slot: &mut T, new: T) -> bool {
    let changed = *slot != new;
    *slot = new;
    changed
}

fn redraw_if(changed: bool) -> Vec<Effect> {
    if changed {
        vec![Effect::Redraw]
    } else {
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(n: u64) -> Duration {
        Duration::from_secs(n * 60)
    }

    fn song() -> MediaInfo {
        MediaInfo {
            title: "Lagu".into(),
            artist: "Penyanyi".into(),
            cover: None,
            playing: true,
            can_prev: true,
            can_toggle: true,
            can_next: true,
        }
    }

    fn speaker() -> VolumeInfo {
        VolumeInfo {
            level: 0.2,
            muted: false,
        }
    }

    fn scene(app: &App) -> Scene {
        app.scene(m(0), 14, 5)
    }

    #[test]
    fn no_media_text() {
        let mut app = App::new(true);
        let s = scene(&app);
        assert_eq!(
            (s.title.as_str(), s.artist.as_str()),
            ("Tidak ada musik", "")
        );
        assert!(!s.playing && !s.can_prev && !s.can_toggle && !s.can_next);
        for hit in [Hit::Prev, Hit::PlayPause, Hit::Next] {
            assert_eq!(app.apply(Event::Click(hit), m(0)), vec![]);
        }
    }

    #[test]
    fn blank_title_text() {
        let mut app = App::new(true);
        let media = MediaInfo {
            title: "  ".into(),
            ..song()
        };
        app.apply(Event::Media(Some(media)), m(0));
        assert_eq!(scene(&app).title, "Tanpa judul");
    }

    #[test]
    fn same_event_has_no_effect() {
        let mut app = App::new(true);
        for event in [
            Event::Volume(Some(speaker())),
            Event::Media(Some(song())),
            Event::SetFormat24h(false),
        ] {
            assert_eq!(app.apply(event.clone(), m(0)), vec![Effect::Redraw]);
            assert_eq!(app.apply(event, m(0)), vec![]);
        }
        assert_eq!(scene(&app).clock, "2:05 PM");
        // Neither do clicks and ticks that leave everything as it was.
        for event in [
            Event::Click(Hit::Volume(0.2)),
            Event::Click(Hit::TimerReset),
            Event::Tick,
        ] {
            assert_eq!(app.apply(event, m(0)), vec![]);
        }
    }

    #[test]
    fn disabled_button_ignored() {
        let mut app = App::new(true);
        let buttons = [
            (Hit::Prev, MediaCommand::Prev),
            (Hit::PlayPause, MediaCommand::Toggle),
            (Hit::Next, MediaCommand::Next),
        ];
        for (disabled, _) in &buttons {
            let media = MediaInfo {
                can_prev: *disabled != Hit::Prev,
                can_toggle: *disabled != Hit::PlayPause,
                can_next: *disabled != Hit::Next,
                ..song()
            };
            app.apply(Event::Media(Some(media)), m(0));
            for (hit, command) in &buttons {
                let expected = if hit == disabled {
                    vec![]
                } else {
                    vec![Effect::Media(command.clone())]
                };
                assert_eq!(app.apply(Event::Click(*hit), m(0)), expected);
            }
        }
    }

    #[test]
    fn timer_left_only_while_running() {
        let mut app = App::new(true);
        assert_eq!(app.timer_left(m(0)), None);
        app.apply(Event::Click(Hit::TimerToggle), m(0));
        assert_eq!(app.timer_left(m(1)), Some(m(24)));
        assert_eq!(app.timer_left(m(99)), Some(m(0)));
        app.apply(Event::Click(Hit::TimerToggle), m(1));
        assert_eq!(app.timer_left(m(1)), None);
    }

    #[test]
    fn media_click() {
        let mut app = App::new(true);
        app.apply(Event::Media(Some(song())), m(0));
        for (hit, command) in [
            (Hit::Prev, MediaCommand::Prev),
            (Hit::PlayPause, MediaCommand::Toggle),
            (Hit::Next, MediaCommand::Next),
        ] {
            assert_eq!(
                app.apply(Event::Click(hit), m(0)),
                vec![Effect::Media(command)]
            );
        }
    }

    #[test]
    fn slider_updates_at_once() {
        let mut app = App::new(true);
        let muted = VolumeInfo {
            muted: true,
            ..speaker()
        };
        app.apply(Event::Volume(Some(muted.clone())), m(0));
        let mut slide = |level| {
            let effects = app.apply(Event::Click(Hit::Volume(level)), m(0));
            (effects, scene(&app).volume.unwrap())
        };
        // Neither the same level nor a lower one unmutes.
        assert_eq!(slide(0.2), (vec![], muted));
        let volume = |level, muted| VolumeInfo { level, muted };
        let lower = vec![Effect::SetVolume(0.1), Effect::Redraw];
        assert_eq!(slide(0.1), (lower, volume(0.1, true)));
        // A higher one does, once per drag. The level comes first, so that the old
        // one is not heard.
        let raise = vec![
            Effect::SetVolume(0.5),
            Effect::SetMute(false),
            Effect::Redraw,
        ];
        assert_eq!(slide(0.5), (raise, volume(0.5, false)));
        let further = vec![Effect::SetVolume(0.6), Effect::Redraw];
        assert_eq!(slide(0.6), (further, volume(0.6, false)));
    }

    #[test]
    fn mute_click() {
        let mut app = App::new(true);
        app.apply(Event::Volume(Some(speaker())), m(0));
        assert_eq!(
            app.apply(Event::Click(Hit::Mute), m(0)),
            vec![Effect::SetMute(true), Effect::Redraw]
        );
        assert!(scene(&app).volume.is_some_and(|v| v.muted));
    }

    #[test]
    fn no_audio_device() {
        let mut app = App::new(true);
        app.apply(Event::Volume(None), m(0));
        assert_eq!(app.apply(Event::Click(Hit::Volume(0.5)), m(0)), vec![]);
        assert_eq!(app.apply(Event::Click(Hit::Mute), m(0)), vec![]);
    }

    #[test]
    fn timer_finish() {
        let mut app = App::new(true);
        app.apply(Event::Click(Hit::TimerToggle), m(0));
        assert_eq!(app.apply(Event::Tick, m(24)), vec![Effect::Redraw]);
        // Still reported while hidden.
        app.apply(Event::ToggleHidden, m(24));
        assert_eq!(
            app.apply(Event::Tick, m(25)),
            vec![Effect::TimerFinished, Effect::Redraw]
        );
        assert_eq!(app.apply(Event::Tick, m(26)), vec![]);
    }

    #[test]
    fn timer_click_after_deadline() {
        for hit in [Hit::TimerToggle, Hit::TimerReset, Hit::TimerPreset] {
            let mut app = App::new(true);
            app.apply(Event::Click(Hit::TimerToggle), m(0));
            assert_eq!(
                app.apply(Event::Click(hit), m(26)),
                vec![Effect::TimerFinished, Effect::Redraw]
            );
            // The click is dropped: the break is waiting, not started or skipped.
            let s = scene(&app);
            assert_eq!(s.timer_label, "Istirahat 05:00");
            assert!(!s.timer_active);
        }
    }

    #[test]
    fn fullscreen_and_hidden() {
        let mut app = App::new(true);
        assert!(app.visible());
        let full = app.apply(Event::Fullscreen(true), m(0));
        assert_eq!(full, vec![Effect::Visibility]);
        assert_eq!(app.apply(Event::ToggleHidden, m(0)), vec![]);
        assert_eq!(app.apply(Event::Fullscreen(false), m(0)), vec![]);
        assert!(!app.visible());
        let shown = app.apply(Event::ToggleHidden, m(0));
        assert_eq!(shown, vec![Effect::Visibility]);
        assert!(app.visible());
    }

    #[test]
    fn can_reset_matches_the_click() {
        // Checks the flag, then whether a click does anything.
        fn check(app: &mut App, at: Duration, expected: bool) {
            assert_eq!(app.scene(at, 0, 0).can_reset, expected);
            let effects = app.apply(Event::Click(Hit::TimerReset), at);
            assert_eq!(effects == vec![Effect::Redraw], expected);
        }
        let mut app = App::new(true);
        check(&mut app, m(0), false);
        app.apply(Event::Click(Hit::TimerToggle), m(0));
        check(&mut app, m(1), true);
        check(&mut app, m(1), false);
        // Paused.
        app.apply(Event::Click(Hit::TimerToggle), m(1));
        app.apply(Event::Click(Hit::TimerToggle), m(2));
        check(&mut app, m(2), true);
        // Idle, with the break waiting.
        app.apply(Event::Click(Hit::TimerToggle), m(3));
        app.apply(Event::Tick, m(28));
        assert!(!app.scene(m(28), 0, 0).timer_active);
        check(&mut app, m(28), true);
        check(&mut app, m(28), false);
    }

    #[test]
    fn resume_updates_timer_and_media() {
        let mut app = App::new(true);
        let resumed = app.apply(Event::Resumed, m(0));
        assert_eq!(resumed, vec![Effect::RefreshMedia]);
        app.apply(Event::Click(Hit::TimerToggle), m(0));
        // The timer ran out during the sleep.
        assert_eq!(
            app.apply(Event::Resumed, m(60)),
            vec![Effect::TimerFinished, Effect::Redraw, Effect::RefreshMedia]
        );
    }

    #[test]
    fn device_change() {
        let mut app = App::new(true);
        assert_eq!(
            app.apply(Event::DefaultDeviceChanged, m(0)),
            vec![Effect::RebindVolume]
        );
    }

    #[test]
    fn labels() {
        let mut app = App::new(true);
        assert_eq!(scene(&app).timer_label, "Fokus 25:00");

        app.apply(Event::Click(Hit::TimerToggle), m(0));
        // Time left is rounded up to whole seconds.
        let s = app.scene(Duration::from_millis(500), 0, 0);
        assert_eq!(s.timer_label, "Fokus 25:00");
        assert!(s.timer_running && s.timer_active);
        assert_eq!(app.apply(Event::Click(Hit::TimerPreset), m(1)), vec![]);
        app.apply(Event::Click(Hit::TimerToggle), m(1));
        let s = app.scene(m(9), 0, 0);
        assert_eq!(s.timer_label, "Fokus 24:00");
        assert!(!s.timer_running && s.timer_active);
        assert_eq!(app.apply(Event::Click(Hit::TimerPreset), m(9)), vec![]);

        app.apply(Event::Click(Hit::TimerToggle), m(9));
        app.apply(Event::Tick, m(33));
        assert_eq!(scene(&app).timer_label, "Istirahat 05:00");

        app.apply(Event::Click(Hit::TimerReset), m(33));
        assert_eq!(
            app.apply(Event::Click(Hit::TimerPreset), m(33)),
            vec![Effect::Redraw]
        );
        assert_eq!(scene(&app).timer_label, "Timer 05:00");
    }
}
