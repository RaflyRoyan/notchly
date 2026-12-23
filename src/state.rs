//! Application state: events in, effects and a drawable scene out. Callers pass
//! `now` as the time since boot.

use std::sync::Arc;
use std::time::Duration;

use crate::config::Config;
use crate::hijri;
use crate::prayer::{self, City, Moment, Prayer};
use crate::stats::Stats;
use crate::timer::{Phase, Status, Timer};
use crate::ui::{Hit, format_clock, format_length};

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
    pub timeline: Option<Timeline>,
}

/// Where a song was at one time, to work out where it is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    pub length: Duration,
    pub position: Duration,
    /// When it was at `position`, as the time since boot.
    pub at: Duration,
    /// Speed, 0 while paused.
    pub rate: f64,
    pub can_seek: bool,
}

impl Timeline {
    pub fn position(&self, now: Duration) -> Duration {
        let passed = now.saturating_sub(self.at).mul_f64(self.rate);
        self.position.saturating_add(passed).min(self.length)
    }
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
    /// To a part of the length, from 0 to 1.
    Seek(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Media(Option<MediaInfo>),
    Volume(Option<VolumeInfo>),
    DefaultDeviceChanged,
    /// Whether the microphone is muted; `None` without one.
    Mic(Option<bool>),
    /// The state of the microphone has to be read again.
    MicChanged,
    MicDeviceChanged,
    Click(Hit),
    /// The mouse wheel was turned up by this many notches.
    Scroll(f32),
    /// The same, over the timer label.
    ScrollTimer(f32),
    Stats(Stats),
    /// The local time, at least once per minute.
    Time(Moment),
    Tick,
    /// The PC woke up.
    Resumed,
    Fullscreen(bool),
    ToggleHidden,
    /// New settings from the menu. `timer_minutes` is ignored.
    Configure(Config),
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
    SetMicMute(bool),
    RefreshMic,
    RebindMic,
    TimerFinished,
    /// A prayer begins, now or soon.
    PrayerReminder {
        sound: bool,
    },
    /// `config()` changed.
    SaveSettings,
    /// Another monitor was chosen.
    MoveToMonitor,
}

/// Volume per notch of the mouse wheel, as on the taskbar.
const SCROLL_STEP: f32 = 0.02;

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
    /// `None` if the player does not tell.
    pub song: Option<SongProgress>,
    pub volume: Option<VolumeInfo>,
    /// `None` without a microphone.
    pub mic_muted: Option<bool>,
    pub timer_label: String,
    pub timer_running: bool,
    /// Running or paused.
    pub timer_active: bool,
    pub can_reset: bool,
    /// The prayer that just began or the next one. Empty without a city.
    pub prayer: String,
    /// It just began or begins soon.
    pub prayer_due: bool,
    /// Empty if it is turned off.
    pub hijri: String,
    /// CPU and memory use, if they are turned on.
    pub stats: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SongProgress {
    /// From 0 to 1.
    pub played: f32,
    pub time: String,
    pub length: String,
}

/// A prayer to remind of.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Due {
    Soon(Prayer),
    Now(Prayer),
}

pub struct App {
    config: Config,
    /// `None` until the first `Event::Time`.
    time: Option<Moment>,
    media: Option<MediaInfo>,
    volume: Option<VolumeInfo>,
    mic_muted: Option<bool>,
    timer: Timer,
    /// Part of a notch that `ScrollTimer` has not used yet.
    timer_scroll: f32,
    stats: Option<Stats>,
    fullscreen: bool,
    hidden: bool,
}

impl App {
    pub fn new(mut config: Config) -> Self {
        // As the menu spells it; it may have been typed by hand.
        let city = config.city.as_deref().and_then(prayer::find_city);
        config.city = city.map(|city| city.name.to_owned());
        Self {
            time: None,
            media: None,
            volume: None,
            mic_muted: None,
            timer: Timer::new(config.timer_minutes),
            timer_scroll: 0.0,
            stats: None,
            config,
            fullscreen: false,
            hidden: false,
        }
    }

    pub fn apply(&mut self, event: Event, now: Duration) -> Vec<Effect> {
        let was_visible = self.visible();
        match event {
            Event::Media(media) => return redraw_if(replace(&mut self.media, media)),
            Event::Volume(volume) => return redraw_if(replace(&mut self.volume, volume)),
            Event::Mic(muted) => return redraw_if(replace(&mut self.mic_muted, muted)),
            Event::MicChanged => return vec![Effect::RefreshMic],
            Event::MicDeviceChanged => return vec![Effect::RebindMic],
            Event::Stats(stats) => return redraw_if(replace(&mut self.stats, Some(stats))),
            Event::Configure(mut config) => {
                config.timer_minutes = self.config.timer_minutes;
                let moved = config.monitor != self.config.monitor;
                let mut effects = vec![];
                if replace(&mut self.config, config) {
                    effects = vec![Effect::SaveSettings, Effect::Redraw];
                }
                if moved {
                    effects.push(Effect::MoveToMonitor);
                }
                return effects;
            }
            Event::ScrollTimer(notches) => return self.scroll_timer(notches),
            Event::Time(time) => return self.set_time(time),
            Event::DefaultDeviceChanged => return vec![Effect::RebindVolume],
            Event::Click(hit) => return self.click(hit, now),
            Event::Scroll(notches) => {
                let Some(volume) = &self.volume else {
                    return vec![];
                };
                let level = (volume.level + notches * SCROLL_STEP).clamp(0.0, 1.0);
                return self.click(Hit::Volume(level), now);
            }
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

    pub fn config(&self) -> &Config {
        &self.config
    }

    fn city(&self) -> Option<&'static City> {
        prayer::find_city(self.config.city.as_deref()?)
    }

    /// Minutes until `Event::Time` can matter while the pill is hidden.
    pub fn minutes_to_prayer(&self) -> Option<u32> {
        let lead = self.config.reminder_minutes;
        Some(prayer::minutes_to_change(self.city()?, self.time?, lead))
    }

    /// Position of the song, if known.
    pub fn song_position(&self, now: Duration) -> Option<Duration> {
        Some(self.media.as_ref()?.timeline?.position(now))
    }

    /// Time until the shown position of the song changes, while it plays.
    pub fn song_wait(&self, now: Duration) -> Option<Duration> {
        let timeline = self.media.as_ref()?.timeline?;
        let position = timeline.position(now);
        let part = Duration::from_nanos(position.subsec_nanos().into());
        let left = Duration::from_secs(1) - part;
        (timeline.rate > 0.0 && position < timeline.length).then(|| left.div_f64(timeline.rate))
    }

    /// Time left while the timer runs.
    pub fn timer_left(&self, now: Duration) -> Option<Duration> {
        (self.timer.status() == Status::Running).then(|| self.timer.remaining(now))
    }

    pub fn scene(&self, now: Duration) -> Scene {
        let time = self.time.unwrap_or_default();
        let clock = |minute: u32| format_clock(minute / 60, minute % 60, self.config.format_24h);
        let due = self.prayer_due();
        let prayer = match (due, self.city()) {
            (Some(Due::Now(prayer)), _) => format!("Waktu {}", prayer.name()),
            (_, Some(city)) => {
                let (prayer, at) = prayer::next(city, time);
                match due {
                    Some(_) => format!("{} {} menit lagi", prayer.name(), at - time.minute),
                    None => format!("{} {}", prayer.name(), clock(at)),
                }
            }
            _ => String::new(),
        };
        let hijri = match self.time {
            Some(time) if self.config.show_hijri => {
                hijri::format(time.day + self.config.hijri_correction)
            }
            _ => String::new(),
        };
        let stats = self.config.show_stats.then(|| match self.stats {
            Some(Stats { cpu, ram }) => format!("CPU {cpu}%   RAM {ram}%"),
            None => "CPU {2013}   RAM {2013}".to_owned(),
        });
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
            clock: clock(time.minute),
            title: title.to_owned(),
            artist: media.map(|m| m.artist.clone()).unwrap_or_default(),
            cover: media.and_then(|m| m.cover.clone()),
            playing: media.is_some_and(|m| m.playing),
            can_prev: media.is_some_and(|m| m.can_prev),
            can_toggle: media.is_some_and(|m| m.can_toggle),
            can_next: media.is_some_and(|m| m.can_next),
            song: media.and_then(|m| m.timeline).map(|timeline| {
                let position = timeline.position(now);
                SongProgress {
                    played: position.div_duration_f32(timeline.length),
                    time: format_length(position),
                    length: format_length(timeline.length),
                }
            }),
            volume: self.volume.clone(),
            mic_muted: self.mic_muted,
            timer_label: format!("{name} {:02}:{:02}", left / 60, left % 60),
            timer_running: status == Status::Running,
            timer_active: status != Status::Idle,
            can_reset: self.can_reset(),
            prayer,
            prayer_due: due.is_some(),
            hijri,
            stats,
        }
    }

    fn prayer_due(&self) -> Option<Due> {
        let (city, time) = (self.city()?, self.time?);
        let soon = || prayer::soon(city, time, self.config.reminder_minutes);
        prayer::current(city, time)
            .map(Due::Now)
            .or_else(|| soon().map(|(prayer, _)| Due::Soon(prayer)))
    }

    fn set_time(&mut self, time: Moment) -> Vec<Effect> {
        let before = self.time.map(|old| (old.day, self.prayer_due()));
        if !replace(&mut self.time, Some(time)) {
            return vec![];
        }
        let due = self.prayer_due();
        // Not at the start: the prayer did not fall due just then.
        let new = before.is_some_and(|before| before != (time.day, due));
        if new && due.is_some() {
            let sound = self.config.prayer_sound;
            vec![Effect::PrayerReminder { sound }, Effect::Redraw]
        } else {
            vec![Effect::Redraw]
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
            Hit::Seek(to) => {
                let timeline = self.media.as_mut().and_then(|m| m.timeline.as_mut());
                match timeline {
                    Some(timeline) if timeline.can_seek => {
                        timeline.position = timeline.length.mul_f32(to);
                        timeline.at = now;
                        vec![Effect::Media(MediaCommand::Seek(to)), Effect::Redraw]
                    }
                    _ => vec![],
                }
            }
            Hit::Mic => match &mut self.mic_muted {
                Some(muted) => {
                    *muted = !*muted;
                    vec![Effect::SetMicMute(*muted), Effect::Redraw]
                }
                None => vec![],
            },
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

    /// Changes the length by one minute per notch.
    fn scroll_timer(&mut self, notches: f32) -> Vec<Effect> {
        if self.timer.status() != Status::Idle {
            return vec![];
        }
        self.timer_scroll += notches;
        let minutes = self.timer_scroll.trunc();
        self.timer_scroll -= minutes;
        let before = self.timer.minutes();
        if minutes != 0.0 {
            self.timer.adjust(minutes as i32);
        }
        redraw_if(self.timer.minutes() != before)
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
        let mut effects = vec![Effect::Redraw];
        let minutes = self.timer.minutes();
        if self.timer.status() == Status::Running
            && replace(&mut self.config.timer_minutes, minutes)
        {
            effects.push(Effect::SaveSettings);
        }
        effects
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
            timeline: None,
        }
    }

    fn speaker() -> VolumeInfo {
        VolumeInfo {
            level: 0.2,
            muted: false,
        }
    }

    /// A time in the zone of Surabaya. Day 20810 is 2026-12-23.
    fn at(day: i32, hour: u32, minute: u32) -> Event {
        Event::Time(Moment {
            day,
            minute: hour * 60 + minute,
            utc_offset: 420,
        })
    }

    fn app() -> App {
        App::new(Config::default())
    }

    fn surabaya() -> Config {
        Config {
            city: Some("Surabaya".into()),
            ..Config::default()
        }
    }

    fn scene(app: &App) -> Scene {
        app.scene(m(0))
    }

    #[test]
    fn no_media_text() {
        let mut app = app();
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
        let mut app = app();
        let media = MediaInfo {
            title: "  ".into(),
            ..song()
        };
        app.apply(Event::Media(Some(media)), m(0));
        assert_eq!(scene(&app).title, "Tanpa judul");
    }

    #[test]
    fn same_event_has_no_effect() {
        let mut app = app();
        for event in [
            Event::Volume(Some(speaker())),
            Event::Media(Some(song())),
            Event::Stats(Stats { cpu: 7, ram: 83 }),
        ] {
            assert_eq!(app.apply(event.clone(), m(0)), vec![Effect::Redraw]);
            assert_eq!(app.apply(event, m(0)), vec![]);
        }
        assert_eq!(scene(&app).stats.unwrap(), "CPU 7%   RAM 83%");
        let settings = Event::Configure(Config {
            format_24h: false,
            show_stats: false,
            ..Config::default()
        });
        let saved = vec![Effect::SaveSettings, Effect::Redraw];
        assert_eq!(app.apply(settings.clone(), m(0)), saved);
        assert_eq!(app.apply(settings, m(0)), vec![]);
        assert_eq!(scene(&app).stats, None);
        app.apply(at(20_810, 14, 5), m(0));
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
        let mut app = app();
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
        let mut app = app();
        assert_eq!(app.timer_left(m(0)), None);
        app.apply(Event::Click(Hit::TimerToggle), m(0));
        assert_eq!(app.timer_left(m(1)), Some(m(24)));
        assert_eq!(app.timer_left(m(99)), Some(m(0)));
        app.apply(Event::Click(Hit::TimerToggle), m(1));
        assert_eq!(app.timer_left(m(1)), None);
    }

    #[test]
    fn media_click() {
        let mut app = app();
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
        let mut app = app();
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
    fn scrolling_moves_the_volume() {
        let mut app = app();
        assert_eq!(app.apply(Event::Scroll(1.0), m(0)), vec![]);
        let muted = VolumeInfo {
            level: 0.5,
            muted: true,
        };
        app.apply(Event::Volume(Some(muted)), m(0));
        let mut scroll = |notches| {
            app.apply(Event::Scroll(notches), m(0));
            let volume = scene(&app).volume.unwrap();
            ((volume.level * 1000.0).round(), volume.muted)
        };
        assert_eq!(scroll(-1.0), (480.0, true));
        // Touchpads send parts of a notch.
        assert_eq!(scroll(0.25), (485.0, false));
        assert_eq!(scroll(99.0), (1000.0, false));
        assert_eq!(scroll(-99.0), (0.0, false));
        assert_eq!(app.apply(Event::Scroll(-1.0), m(0)), vec![]);
    }

    #[test]
    fn prayer_is_announced_once() {
        let mut app = app();
        app.apply(at(20_810, 14, 0), m(0));
        assert_eq!(scene(&app).prayer, "");
        assert_eq!(app.minutes_to_prayer(), None);
        app.apply(Event::Configure(surabaya()), m(0));
        assert_eq!(scene(&app).prayer, "Asar 14:58");
        assert_eq!(app.minutes_to_prayer(), Some(48));

        assert_eq!(app.apply(at(20_810, 14, 47), m(0)), vec![Effect::Redraw]);
        let began = vec![Effect::PrayerReminder { sound: true }, Effect::Redraw];
        assert_eq!(app.apply(at(20_810, 14, 48), m(0)), began);
        let s = scene(&app);
        assert_eq!(
            (s.prayer.as_str(), s.prayer_due),
            ("Asar 10 menit lagi", true)
        );
        assert_eq!(app.minutes_to_prayer(), Some(10));
        assert_eq!(app.apply(at(20_810, 14, 57), m(0)), vec![Effect::Redraw]);
        assert_eq!(scene(&app).prayer, "Asar 1 menit lagi");
        assert_eq!(app.apply(at(20_810, 14, 58), m(0)), began);
        assert_eq!(app.apply(at(20_810, 14, 58), m(0)), vec![]);
        assert_eq!(app.apply(at(20_810, 14, 59), m(0)), vec![Effect::Redraw]);
        let s = scene(&app);
        assert_eq!((s.prayer.as_str(), s.prayer_due), ("Waktu Asar", true));
        assert_eq!(app.apply(at(20_810, 15, 8), m(0)), vec![Effect::Redraw]);
        assert!(!scene(&app).prayer_due);
        // Back from a sleep, on the next day.
        assert_eq!(app.apply(at(20_811, 15, 3), m(0)), began);
        // Too late to announce.
        assert_eq!(app.apply(at(20_811, 18, 30), m(0)), vec![Effect::Redraw]);
        let quiet = Config {
            format_24h: false,
            reminder_minutes: 0,
            prayer_sound: false,
            ..surabaya()
        };
        app.apply(Event::Configure(quiet), m(0));
        assert_eq!(scene(&app).prayer, "Isya 7:04 PM");
        assert_eq!(app.apply(at(20_811, 19, 3), m(0)), vec![Effect::Redraw]);
        let began = vec![Effect::PrayerReminder { sound: false }, Effect::Redraw];
        assert_eq!(app.apply(at(20_811, 19, 4), m(0)), began);
    }

    #[test]
    fn scrolling_sets_the_timer() {
        let mut app = app();
        // Touchpads send parts of a notch.
        assert_eq!(app.apply(Event::ScrollTimer(0.5), m(0)), vec![]);
        assert_eq!(
            app.apply(Event::ScrollTimer(0.5), m(0)),
            vec![Effect::Redraw]
        );
        assert_eq!(scene(&app).timer_label, "Timer 26:00");
        app.apply(Event::ScrollTimer(-3.0), m(0));
        assert_eq!(scene(&app).timer_label, "Timer 23:00");
        // Starting it makes it the length to remember.
        let start = Event::Click(Hit::TimerToggle);
        let saved = vec![Effect::Redraw, Effect::SaveSettings];
        assert_eq!(app.apply(start.clone(), m(0)), saved);
        assert_eq!(app.config().timer_minutes, Some(23));
        assert_eq!(app.apply(Event::ScrollTimer(1.0), m(0)), vec![]);
        app.apply(start.clone(), m(1));
        assert_eq!(app.apply(start, m(2)), vec![Effect::Redraw]);
        // The menu does not know it.
        app.apply(Event::Configure(surabaya()), m(2));
        assert_eq!(app.config().timer_minutes, Some(23));
        let next = App::new(app.config().clone());
        assert_eq!(scene(&next).timer_label, "Timer 23:00");
    }

    #[test]
    fn hijri_date_can_be_corrected() {
        let mut app = app();
        assert_eq!(scene(&app).hijri, "");
        app.apply(at(20_810, 14, 5), m(0));
        assert_eq!(scene(&app).hijri, "13 Rajab 1448 H");
        let mut with = |show_hijri, hijri_correction| {
            let config = Config {
                show_hijri,
                hijri_correction,
                ..Config::default()
            };
            app.apply(Event::Configure(config), m(0));
            scene(&app).hijri
        };
        assert_eq!(with(true, -1), "12 Rajab 1448 H");
        assert_eq!(with(false, 0), "");
    }

    #[test]
    fn choosing_a_monitor_moves_the_pill() {
        let mut app = app();
        let config = Config {
            monitor: Some("DISPLAY2".into()),
            ..Config::default()
        };
        let moved = vec![Effect::SaveSettings, Effect::Redraw, Effect::MoveToMonitor];
        assert_eq!(app.apply(Event::Configure(config.clone()), m(0)), moved);
        assert_eq!(app.apply(Event::Configure(config), m(0)), vec![]);
    }

    #[test]
    fn no_announcement_at_the_start() {
        let mut app = App::new(Config {
            city: Some("surabaya".into()),
            ..Config::default()
        });
        assert_eq!(app.config(), &surabaya());
        assert_eq!(app.apply(at(20_810, 14, 59), m(0)), vec![Effect::Redraw]);
        assert!(scene(&app).prayer_due);
    }

    #[test]
    fn song_progress() {
        let s = Duration::from_secs;
        let mut app = app();
        assert_eq!((scene(&app).song, app.song_wait(s(0))), (None, None));
        let play = |rate, can_seek| {
            let timeline = Timeline {
                length: s(200),
                position: s(50),
                at: s(10),
                rate,
                can_seek,
            };
            Event::Media(Some(MediaInfo {
                timeline: Some(timeline),
                ..song()
            }))
        };
        app.apply(play(1.0, true), s(10));
        let later = Duration::from_millis(60_250);
        let song = app.scene(later).song.unwrap();
        assert_eq!((song.time.as_str(), song.length.as_str()), ("1:40", "3:20"));
        assert!((song.played - 0.50125).abs() < 1e-5);
        assert_eq!(app.song_wait(later), Some(Duration::from_millis(750)));
        // It stops at the end.
        assert_eq!(app.song_position(s(999)), Some(s(200)));
        assert_eq!(app.song_wait(s(999)), None);

        let seek = vec![Effect::Media(MediaCommand::Seek(0.25)), Effect::Redraw];
        assert_eq!(app.apply(Event::Click(Hit::Seek(0.25)), s(100)), seek);
        assert_eq!(app.song_position(s(101)), Some(s(51)));

        app.apply(play(0.0, false), s(10));
        assert_eq!(app.song_position(s(99)), Some(s(50)));
        assert_eq!(app.song_wait(s(99)), None);
        assert_eq!(app.apply(Event::Click(Hit::Seek(0.5)), s(99)), vec![]);
    }

    #[test]
    fn microphone() {
        let mut app = app();
        assert_eq!(app.apply(Event::Click(Hit::Mic), m(0)), vec![]);
        assert_eq!(app.apply(Event::MicChanged, m(0)), vec![Effect::RefreshMic]);
        let rebind = app.apply(Event::MicDeviceChanged, m(0));
        assert_eq!(rebind, vec![Effect::RebindMic]);
        app.apply(Event::Mic(Some(false)), m(0));
        for muted in [true, false] {
            let effects = vec![Effect::SetMicMute(muted), Effect::Redraw];
            assert_eq!(app.apply(Event::Click(Hit::Mic), m(0)), effects);
            assert_eq!(scene(&app).mic_muted, Some(muted));
            // What Windows reports back changes nothing.
            assert_eq!(app.apply(Event::Mic(Some(muted)), m(0)), vec![]);
        }
    }

    #[test]
    fn mute_click() {
        let mut app = app();
        app.apply(Event::Volume(Some(speaker())), m(0));
        assert_eq!(
            app.apply(Event::Click(Hit::Mute), m(0)),
            vec![Effect::SetMute(true), Effect::Redraw]
        );
        assert!(scene(&app).volume.is_some_and(|v| v.muted));
    }

    #[test]
    fn no_audio_device() {
        let mut app = app();
        app.apply(Event::Volume(None), m(0));
        assert_eq!(app.apply(Event::Click(Hit::Volume(0.5)), m(0)), vec![]);
        assert_eq!(app.apply(Event::Click(Hit::Mute), m(0)), vec![]);
    }

    #[test]
    fn timer_finish() {
        let mut app = app();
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
            let mut app = app();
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
        let mut app = app();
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
            assert_eq!(app.scene(at).can_reset, expected);
            let effects = app.apply(Event::Click(Hit::TimerReset), at);
            assert_eq!(effects == vec![Effect::Redraw], expected);
        }
        let mut app = app();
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
        assert!(!app.scene(m(28)).timer_active);
        check(&mut app, m(28), true);
        check(&mut app, m(28), false);
    }

    #[test]
    fn resume_updates_timer_and_media() {
        let mut app = app();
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
        let mut app = app();
        assert_eq!(
            app.apply(Event::DefaultDeviceChanged, m(0)),
            vec![Effect::RebindVolume]
        );
    }

    #[test]
    fn labels() {
        let mut app = app();
        assert_eq!(scene(&app).timer_label, "Fokus 25:00");

        app.apply(Event::Click(Hit::TimerToggle), m(0));
        // Time left is rounded up to whole seconds.
        let s = app.scene(Duration::from_millis(500));
        assert_eq!(s.timer_label, "Fokus 25:00");
        assert!(s.timer_running && s.timer_active);
        assert_eq!(app.apply(Event::Click(Hit::TimerPreset), m(1)), vec![]);
        app.apply(Event::Click(Hit::TimerToggle), m(1));
        let s = app.scene(m(9));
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
