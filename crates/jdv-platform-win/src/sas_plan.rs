//! The attention sequence's plan and its outcome.
//!
//! No OS call and no clock: every time is the caller's `now`, and every fact the plan rests on is the caller's
//! reading. [`decide`] turns whether `sas.dll` resolves, whether the process is a service and the
//! `SoftwareSASGeneration` value read just before the sequence into a [`Plan`]. [`Attempt`] turns
//! the input desktop's kind at the start and the agent's later reports into an [`Outcome`]; the function itself
//! returns nothing, so the desktop is the only signal.

use std::time::{Duration, Instant};

use crate::probe::{Code, Failure};

/// How long a start on `Default` waits for the switch to `Winlogon`; also how long a later trigger is dropped for
/// after a start.
// draft: the probe's 2 s wait after `SendSAS`
pub const CONFIRM: Duration = Duration::from_secs(2);

/// The `SoftwareSASGeneration` value written while the value is absent: services and Ease of Access applications.
// gate: PA-04
pub const WRITE: u32 = 3;

/// An input desktop's kind: `Default`; `Secure` for `Winlogon`; the screen saver's; any other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Default,
    Secure,
    ScreenSaver,
    Other,
}

/// Whether `SendSAS` resolves from `sas.dll` in the system directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Present,
    /// The load or the look-up that failed, with its code.
    Missing(Failure),
}

/// The `SoftwareSASGeneration` value as read before the sequence, never from memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Absent,
    Value(u32),
    /// The read failed or the value is not a DWORD, with the code, which the caller logs.
    Unreadable(Code),
}

/// Why nothing is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The library or its function is missing, or the process is not a service: `unavailable`.
    Unavailable,
    /// The policy value forbids a service's call, or could not be read: `policy`.
    PolicyDisallows,
}

/// What `jdvd` does for one sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Call `SendSAS(FALSE)`; the value is left as found.
    Call,
    /// Write this value, call, then delete it (behind `sas_guard`'s marker and drop guard).
    WriteCallDelete(u32),
    /// Send nothing.
    Refuse(Refusal),
}

/// Decides the plan. A missing library, or a process that is not a service, is unavailable whatever the policy;
/// then 1 and 3 call, an absent value is written, and 0, 2, any value above 3 or a failed read refuse.
pub fn decide(library: Availability, service: bool, policy: Policy) -> Plan {
    if matches!(library, Availability::Missing(_)) || !service {
        return Plan::Refuse(Refusal::Unavailable);
    }
    match policy {
        Policy::Absent => Plan::WriteCallDelete(WRITE),
        Policy::Value(1 | 3) => Plan::Call,
        Policy::Value(_) | Policy::Unreadable(_) => Plan::Refuse(Refusal::PolicyDisallows),
    }
}

/// The outcome of one sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Started on `Default`, and the agent reported `Winlogon` within [`CONFIRM`].
    Confirmed,
    /// Started on `Default`, and no `Winlogon` within [`CONFIRM`].
    NoEffect,
    /// Started on another desktop, where no switch exists to observe.
    Sent,
}

/// The sequence in flight, if any, and the time of the last start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attempt {
    last: Option<Instant>,
    /// Set while a start on `Default` waits for its switch.
    waiting: bool,
}

impl Attempt {
    pub fn new() -> Self {
        Self::default()
    }

    /// A sequence was started at `now` with the input desktop of `kind`. On any kind but `Default` the outcome is
    /// [`Outcome::Sent`] at once; on `Default` it comes from [`Self::on_desktop`] or [`Self::tick`]. A start
    /// replaces any earlier one; the caller asks [`Self::busy`] first.
    pub fn start(&mut self, now: Instant, kind: Kind) -> Option<Outcome> {
        self.last = Some(now);
        self.waiting = kind == Kind::Default;
        (!self.waiting).then_some(Outcome::Sent)
    }

    /// The agent reported the input desktop's kind at `now`: `Secure` before [`CONFIRM`] has passed confirms a
    /// waiting start; any report once it has passed ends it as no effect.
    pub fn on_desktop(&mut self, kind: Kind, now: Instant) -> Option<Outcome> {
        if let Some(outcome) = self.tick(now) {
            return Some(outcome);
        }
        if self.waiting && kind == Kind::Secure {
            self.waiting = false;
            return Some(Outcome::Confirmed);
        }
        None
    }

    /// The timer: a waiting start is no effect once [`CONFIRM`] has passed.
    pub fn tick(&mut self, now: Instant) -> Option<Outcome> {
        if self.waiting && !self.busy(now) {
            self.waiting = false;
            return Some(Outcome::NoEffect);
        }
        None
    }

    /// True within [`CONFIRM`] of the last start, whatever its outcome: a trigger then is dropped.
    pub fn busy(&self, now: Instant) -> bool {
        self.last
            .is_some_and(|start| now.saturating_duration_since(start) < CONFIRM)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const POLICIES: [Policy; 6] = [
        Policy::Absent,
        Policy::Value(0),
        Policy::Value(1),
        Policy::Value(3),
        Policy::Value(4),
        Policy::Unreadable(Code::Win32(5)),
    ];

    fn plan(policy: Policy) -> Plan {
        decide(Availability::Present, true, policy)
    }

    #[test]
    fn absent_writes_3_calls_and_deletes() {
        assert_eq!(plan(Policy::Absent), Plan::WriteCallDelete(3));
        assert_eq!(WRITE, 3);
    }

    #[test]
    fn one_and_three_call_and_write_nothing() {
        assert_eq!(plan(Policy::Value(1)), Plan::Call);
        assert_eq!(plan(Policy::Value(3)), Plan::Call);
    }

    #[test]
    fn zero_two_above_3_and_unreadable_refuse() {
        for policy in [
            Policy::Value(0),
            Policy::Value(2),
            Policy::Value(4),
            Policy::Value(u32::MAX),
            Policy::Unreadable(Code::Win32(1630)),
        ] {
            assert_eq!(
                plan(policy),
                Plan::Refuse(Refusal::PolicyDisallows),
                "{policy:?}"
            );
        }
    }

    #[test]
    fn a_missing_library_and_a_non_service_are_unavailable() {
        let missing = Availability::Missing(Failure {
            call: "LoadLibraryExW",
            code: Code::Win32(126),
        });
        for policy in POLICIES {
            let unavailable = Plan::Refuse(Refusal::Unavailable);
            assert_eq!(decide(missing, true, policy), unavailable, "{policy:?}");
            assert_eq!(
                decide(Availability::Present, false, policy),
                unavailable,
                "{policy:?}"
            );
            assert_eq!(decide(missing, false, policy), unavailable, "{policy:?}");
        }
    }

    #[test]
    fn a_switch_to_secure_within_2_s_confirms() {
        let t0 = Instant::now();
        let mut attempt = Attempt::new();
        assert_eq!(attempt.start(t0, Kind::Default), None);
        // Reports of other kinds keep it waiting.
        assert_eq!(attempt.on_desktop(Kind::Default, t0 + MS * 100), None);
        assert_eq!(attempt.on_desktop(Kind::ScreenSaver, t0 + MS * 200), None);
        assert_eq!(attempt.tick(t0 + MS * 1999), None);
        assert_eq!(
            attempt.on_desktop(Kind::Secure, t0 + MS * 1999),
            Some(Outcome::Confirmed)
        );
        // One outcome per start.
        assert_eq!(attempt.tick(t0 + MS * 3000), None);
        assert_eq!(attempt.on_desktop(Kind::Secure, t0 + MS * 3000), None);
    }

    #[test]
    fn no_switch_in_2_s_is_no_effect() {
        let t0 = Instant::now();
        let mut attempt = Attempt::new();
        assert_eq!(attempt.start(t0, Kind::Default), None);
        assert_eq!(attempt.tick(t0 + MS * 1999), None);
        assert_eq!(attempt.tick(t0 + CONFIRM), Some(Outcome::NoEffect));
        assert_eq!(attempt.tick(t0 + CONFIRM), None);
        assert_eq!(attempt.on_desktop(Kind::Secure, t0 + CONFIRM), None);

        // A late Winlogon, before the timer has run, is no effect too.
        let mut late = Attempt::new();
        assert_eq!(late.start(t0, Kind::Default), None);
        assert_eq!(
            late.on_desktop(Kind::Secure, t0 + CONFIRM),
            Some(Outcome::NoEffect)
        );
    }

    #[test]
    fn a_start_on_a_secure_desktop_is_sent() {
        let t0 = Instant::now();
        for kind in [Kind::Secure, Kind::ScreenSaver, Kind::Other] {
            let mut attempt = Attempt::new();
            assert_eq!(attempt.start(t0, kind), Some(Outcome::Sent), "{kind:?}");
            assert_eq!(
                attempt.on_desktop(Kind::Secure, t0 + MS * 10),
                None,
                "{kind:?}"
            );
            assert_eq!(attempt.tick(t0 + CONFIRM), None, "{kind:?}");
        }
    }

    #[test]
    fn a_second_trigger_within_2_s_is_busy() {
        let t0 = Instant::now();
        let mut attempt = Attempt::new();
        assert!(!attempt.busy(t0));
        attempt.start(t0, Kind::Secure);
        // Busy whatever the outcome: `Sent` came at once.
        assert!(attempt.busy(t0));
        assert!(attempt.busy(t0 + MS * 1999));
        assert!(!attempt.busy(t0 + CONFIRM));

        let t1 = t0 + MS * 5000;
        attempt.start(t1, Kind::Default);
        assert_eq!(
            attempt.on_desktop(Kind::Secure, t1 + MS * 50),
            Some(Outcome::Confirmed)
        );
        assert!(attempt.busy(t1 + MS * 1000));
        assert!(!attempt.busy(t1 + CONFIRM));
    }
}
