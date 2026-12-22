//! The growing pause between attempts at something that keeps failing.

use std::time::Duration;

const PAUSE: Duration = Duration::from_secs(5);
const PAUSE_MAX: Duration = Duration::from_secs(60);

/// Doubles the pause from `PAUSE` to `PAUSE_MAX`.
pub struct Backoff {
    next: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { next: PAUSE }
    }
}

impl Backoff {
    /// The pause after one more failure.
    pub fn pause(&mut self) -> Duration {
        let pause = self.next;
        self.next = (pause * 2).min(PAUSE_MAX);
        pause
    }

    /// Starts over, after a success.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_doubles_up_to_a_minute_and_starts_over_after_reset() {
        let mut backoff = Backoff::default();
        let mut pauses = |n| -> Vec<u64> { (0..n).map(|_| backoff.pause().as_secs()).collect() };
        assert_eq!(pauses(6), [5, 10, 20, 40, 60, 60]);
        backoff.reset();
        assert_eq!(backoff.pause(), Duration::from_secs(5));
        assert_eq!(backoff.pause(), Duration::from_secs(10));
    }
}
