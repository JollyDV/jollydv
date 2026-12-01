//! The capture retry schedule. No OS call: `next_wait` says how long
//! to wait before the next attempt, and `changed` says whether a waiting state is news for
//! `capture_state`.

use std::time::Duration;

use super::recovery::State;

// The bands of Microsoft's DXGIDesktopDuplication sample, DesktopDuplication.cpp L26-L55 at
// Windows-classic-samples 434f600. Only the values are taken, not the code.
/// The wait before each of the first `FIRST_COUNT` attempts.
pub const FIRST_WAIT: Duration = Duration::from_millis(250);
/// How many attempts wait `FIRST_WAIT`.
pub const FIRST_COUNT: u32 = 20;
/// The wait before each of the next `SECOND_COUNT` attempts.
pub const SECOND_WAIT: Duration = Duration::from_millis(2_000);
/// How many attempts after the first band wait `SECOND_WAIT`.
pub const SECOND_COUNT: u32 = 60;
/// The wait before every later attempt.
pub const LAST_WAIT: Duration = Duration::from_millis(5_000);

/// Where a run of failed attempts is in the schedule, and the last state reported.
#[derive(Debug, Default)]
pub struct Schedule {
    attempts: u32,
    reported: Option<State>,
}

impl Schedule {
    pub fn new() -> Self {
        Self::default()
    }

    /// The wait before the next attempt; each call counts one attempt.
    pub fn next_wait(&mut self) -> Duration {
        self.attempts = self.attempts.saturating_add(1);
        if self.attempts <= FIRST_COUNT {
            FIRST_WAIT
        } else if self.attempts <= FIRST_COUNT + SECOND_COUNT {
            SECOND_WAIT
        } else {
            LAST_WAIT
        }
    }

    /// A success: the schedule starts again, and the next waiting state is reported (the caller
    /// reports `ok` itself).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// True when `state` differs from the last one reported, which it then becomes.
    pub fn changed(&mut self, state: State) -> bool {
        if self.reported == Some(state) {
            return false;
        }
        self.reported = Some(state);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schedule_is_250_ms_twenty_times_then_2000_ms_sixty_times_then_5000_ms() {
        let mut s = Schedule::new();
        let waits: Vec<u64> = (0..100).map(|_| s.next_wait().as_millis() as u64).collect();
        assert!(waits[..20].iter().all(|&w| w == 250), "{waits:?}");
        assert!(waits[20..80].iter().all(|&w| w == 2_000), "{waits:?}");
        assert!(waits[80..].iter().all(|&w| w == 5_000), "{waits:?}");
    }

    #[test]
    fn a_success_resets_the_schedule() {
        let mut s = Schedule::new();
        for _ in 0..85 {
            s.next_wait();
        }
        assert_eq!(s.next_wait(), Duration::from_millis(5_000));
        s.reset();
        assert_eq!(s.next_wait(), Duration::from_millis(250));
    }

    #[test]
    fn attempt_21_waits_at_least_2000_ms() {
        let mut s = Schedule::new();
        for n in 1..=20 {
            assert!(s.next_wait() >= Duration::from_millis(250), "attempt {n}");
        }
        assert!(s.next_wait() >= Duration::from_millis(2_000));
    }

    #[test]
    fn the_same_state_twice_is_reported_once() {
        let mut s = Schedule::new();
        assert!(s.changed(State::AccessDenied));
        assert!(!s.changed(State::AccessDenied));
    }

    #[test]
    fn a_new_state_is_reported() {
        let mut s = Schedule::new();
        assert!(s.changed(State::OtherDesktop));
        assert!(s.changed(State::Limit));
        assert!(!s.changed(State::Limit));
        s.reset();
        assert!(s.changed(State::Limit));
    }
}
