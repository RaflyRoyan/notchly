//! Timer and Pomodoro logic. Callers pass `now` as the time since boot.

use std::time::Duration;

const FOCUS_MINUTES: u32 = 25;
const BREAK_MINUTES: u32 = 5;
const MAX_MINUTES: u32 = 180;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preset {
    Pomodoro,
    Minutes(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Focus,
    Break,
    Simple,
}

impl Phase {
    fn duration(self, preset: Preset) -> Duration {
        let minutes = match (self, preset) {
            (Phase::Break, _) => BREAK_MINUTES,
            (_, Preset::Minutes(n)) => n,
            (_, Preset::Pomodoro) => FOCUS_MINUTES,
        };
        Duration::from_secs(u64::from(minutes) * 60)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Idle,
    Running,
    Paused,
}

pub struct Timer {
    preset: Preset,
    phase: Phase,
    status: Status,
    /// Deadline while running, time left otherwise.
    time: Duration,
}

impl Default for Timer {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Timer {
    /// A simple timer of this many minutes, or else a Pomodoro.
    pub fn new(minutes: Option<u32>) -> Self {
        Self::start_of(match minutes {
            Some(n) => Preset::Minutes(n.clamp(1, MAX_MINUTES)),
            None => Preset::Pomodoro,
        })
    }

    fn start_of(preset: Preset) -> Self {
        let phase = match preset {
            Preset::Pomodoro => Phase::Focus,
            Preset::Minutes(_) => Phase::Simple,
        };
        Self {
            preset,
            phase,
            status: Status::Idle,
            time: phase.duration(preset),
        }
    }

    /// Only takes effect while idle.
    pub fn next_preset(&mut self) {
        if self.status != Status::Idle {
            return;
        }
        let next = match self.preset {
            Preset::Pomodoro => Preset::Minutes(5),
            // Also from a length set with `adjust`.
            Preset::Minutes(now) => [10, 15, 30]
                .into_iter()
                .find(|n| *n > now)
                .map_or(Preset::Pomodoro, Preset::Minutes),
        };
        *self = Self::start_of(next);
    }

    /// Makes it a simple timer that is `by` minutes longer. Only takes effect while
    /// idle.
    pub fn adjust(&mut self, by: i32) {
        if self.status == Status::Idle {
            let minutes = self.minutes().unwrap_or(FOCUS_MINUTES);
            *self = Self::new(Some(minutes.saturating_add_signed(by)));
        }
    }

    /// What `new` needs to make this timer.
    pub fn minutes(&self) -> Option<u32> {
        match self.preset {
            Preset::Pomodoro => None,
            Preset::Minutes(n) => Some(n),
        }
    }

    pub fn toggle(&mut self, now: Duration) {
        let left = self.remaining(now);
        if self.status == Status::Running {
            self.status = Status::Paused;
            self.time = left;
        } else {
            self.status = Status::Running;
            self.time = now + left;
        }
    }

    /// Returns to the start of the current preset.
    pub fn reset(&mut self) {
        *self = Self::start_of(self.preset);
    }

    /// Returns true once, when the running phase finishes.
    pub fn tick(&mut self, now: Duration) -> bool {
        if self.status != Status::Running || now < self.time {
            return false;
        }
        self.phase = match self.phase {
            Phase::Focus => Phase::Break,
            Phase::Break => Phase::Focus,
            Phase::Simple => Phase::Simple,
        };
        self.status = Status::Idle;
        self.time = self.phase.duration(self.preset);
        true
    }

    pub fn remaining(&self, now: Duration) -> Duration {
        match self.status {
            Status::Running => self.time.saturating_sub(now),
            Status::Idle | Status::Paused => self.time,
        }
    }

    pub fn preset(&self) -> Preset {
        self.preset
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn status(&self) -> Status {
        self.status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(n: u64) -> Duration {
        Duration::from_secs(n * 60)
    }

    #[test]
    fn pomodoro_waits_before_next_phase() {
        let mut t = Timer::new(None);
        t.toggle(m(0));
        assert!(!t.tick(m(24)));
        assert!(t.tick(m(25)));
        assert_eq!((t.phase(), t.status()), (Phase::Break, Status::Idle));
        assert_eq!(t.remaining(m(60)), m(5));
        t.toggle(m(60));
        assert!(t.tick(m(65)));
        assert_eq!((t.phase(), t.status()), (Phase::Focus, Status::Idle));
    }

    #[test]
    fn pause_keeps_remaining() {
        let mut t = Timer::new(None);
        t.toggle(m(0));
        t.toggle(m(10));
        t.next_preset();
        assert_eq!(t.preset(), Preset::Pomodoro);
        assert_eq!(t.remaining(m(90)), m(15));
        t.toggle(m(90));
        assert_eq!(t.remaining(m(95)), m(10));
    }

    #[test]
    fn long_sleep_finishes_once() {
        let mut t = Timer::new(None);
        t.toggle(m(0));
        assert!(t.tick(m(500)));
        assert!(!t.tick(m(501)));
    }

    #[test]
    fn presets_cycle_only_when_idle() {
        let mut t = Timer::new(None);
        for n in [5, 10, 15, 30] {
            t.next_preset();
            assert_eq!(t.preset(), Preset::Minutes(n));
        }
        t.toggle(m(0));
        t.next_preset();
        assert_eq!(t.preset(), Preset::Minutes(30));
        t.reset();
        t.next_preset();
        assert_eq!(t.preset(), Preset::Pomodoro);
    }

    #[test]
    fn length_can_be_adjusted_while_idle() {
        let mut t = Timer::new(None);
        t.adjust(2);
        assert_eq!((t.minutes(), t.phase()), (Some(27), Phase::Simple));
        assert_eq!(t.remaining(m(0)), m(27));
        t.next_preset();
        assert_eq!(t.minutes(), Some(30));
        t.adjust(999);
        assert_eq!(t.minutes(), Some(180));
        t.next_preset();
        assert_eq!(t.minutes(), None);
        t.adjust(-999);
        assert_eq!(t.minutes(), Some(1));
        t.next_preset();
        assert_eq!(t.minutes(), Some(10));
        t.toggle(m(0));
        t.adjust(1);
        assert_eq!(t.minutes(), Some(10));
        assert_eq!(Timer::new(Some(0)).minutes(), Some(1));
    }

    #[test]
    fn reset_during_break_returns_to_focus() {
        let mut t = Timer::new(None);
        t.toggle(m(0));
        assert!(t.tick(m(25)));
        t.toggle(m(30));
        assert_eq!(t.remaining(m(99)), Duration::ZERO);
        t.reset();
        assert_eq!((t.phase(), t.status()), (Phase::Focus, Status::Idle));
        assert_eq!(t.remaining(m(99)), m(25));
    }

    #[test]
    fn simple_timer_returns_to_full_duration() {
        let mut t = Timer::new(None);
        t.next_preset();
        assert_eq!((t.phase(), t.remaining(m(0))), (Phase::Simple, m(5)));
        t.toggle(m(0));
        assert!(t.tick(m(5)));
        assert_eq!((t.phase(), t.status()), (Phase::Simple, Status::Idle));
        assert_eq!(t.remaining(m(9)), m(5));
    }
}
