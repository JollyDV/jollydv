//! The console's state and whether a lock is owed at leaving.
//!
//! No OS call. [`Console::read`] turns one query of the console session's extended information (its user name and
//! `SessionFlags`) into who is signed in and whether the session is locked; the state is asked for, never tracked
//! or cached. [`owed`] takes its five checks in order and fails closed: a console that could not be read is
//! locked if it can then be unlocked.

use crate::sas_plan::Plan;

/// Whether the console session is locked: `SessionFlags` of `WTSINFOEX_LEVEL1`, 0 locked and 1 unlocked; any other
/// value is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockState {
    Locked,
    Unlocked,
    Unknown,
}

/// The console session's state as one query read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Console {
    pub signed_in: bool,
    pub lock: LockState,
}

impl Console {
    /// The state from the query's user name (empty when nobody is signed in) and its `SessionFlags`.
    pub fn read(user: &str, flags: u32) -> Self {
        let lock = match flags {
            0 => LockState::Locked,
            1 => LockState::Unlocked,
            _ => LockState::Unknown,
        };
        Self {
            signed_in: !user.is_empty(),
            lock,
        }
    }
}

/// Whether Ctrl+Alt+Del is required at the console: true unless a `DisableCAD` value of 1 was read.
// gate: PA-03 (where `DisableCAD` lives and its default); until then the caller reads nothing and passes `None`.
pub fn cad_required(disable_cad: Option<u32>) -> bool {
    disable_cad != Some(1)
}

/// Why a lock is owed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The console read unlocked.
    Unlocked,
    /// The lock flag was neither locked nor unlocked: a state that cannot be read does not stop the lock.
    LockStateUnknown,
    /// The console could not be read at all.
    ConsoleUnreadable,
}

/// Why no lock is owed: the first of [`owed`]'s checks that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Off,
    NoAgent,
    NobodySignedIn,
    AlreadyLocked,
    CannotUnlock,
}

/// The decision taken once at leaving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owed {
    Lock(Basis),
    Skip(Why),
}

impl Owed {
    /// The reason logged with the decision (`console_unreadable` for an unreadable console).
    pub fn reason(self) -> &'static str {
        match self {
            Self::Lock(Basis::Unlocked) => "unlocked",
            Self::Lock(Basis::LockStateUnknown) => "lock_state_unknown",
            Self::Lock(Basis::ConsoleUnreadable) => "console_unreadable",
            Self::Skip(Why::Off) => "off",
            Self::Skip(Why::NoAgent) => "no_agent",
            Self::Skip(Why::NobodySignedIn) => "nobody_signed_in",
            Self::Skip(Why::AlreadyLocked) => "already_locked",
            Self::Skip(Why::CannotUnlock) => "cannot_unlock",
        }
    }
}

/// What the decision rests on, each read when the decision is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct In {
    /// `console.lock_on_leave` (default on; the operator's switch).
    pub enabled: bool,
    pub agent_running: bool,
    /// `None` when the console could not be read.
    pub console: Option<Console>,
    pub cad_required: bool,
    /// The plan for an attention sequence now: it holds whether the library resolves and whether `jdvd` is a service.
    pub sas: Plan,
}

/// [`Why`]'s five checks, in order. An unreadable console passes the third and fourth; the fifth passes when
/// Ctrl+Alt+Del is not required or the plan would call.
pub fn owed(input: In) -> Owed {
    if !input.enabled {
        return Owed::Skip(Why::Off);
    }
    if !input.agent_running {
        return Owed::Skip(Why::NoAgent);
    }
    if let Some(console) = input.console {
        if !console.signed_in {
            return Owed::Skip(Why::NobodySignedIn);
        }
        if console.lock == LockState::Locked {
            return Owed::Skip(Why::AlreadyLocked);
        }
    }
    // An exhaustive match, so a new `Plan` variant has to say whether it can unlock.
    let can_send = match input.sas {
        Plan::Call | Plan::WriteCallDelete(_) => true,
        Plan::Refuse(_) => false,
    };
    if input.cad_required && !can_send {
        return Owed::Skip(Why::CannotUnlock);
    }
    Owed::Lock(match input.console.map(|c| c.lock) {
        None => Basis::ConsoleUnreadable,
        Some(LockState::Unknown) => Basis::LockStateUnknown,
        Some(_) => Basis::Unlocked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sas_plan::Refusal;

    const UNLOCKED: Console = Console {
        signed_in: true,
        lock: LockState::Unlocked,
    };

    /// Every check passes: on, an agent, a signed-in unlocked console, and a plan that calls.
    fn passing() -> In {
        In {
            enabled: true,
            agent_running: true,
            console: Some(UNLOCKED),
            cad_required: true,
            sas: Plan::Call,
        }
    }

    const REFUSED: Plan = Plan::Refuse(Refusal::Unavailable);

    #[test]
    fn the_four_transitions_read_right() {
        // Each transition, then the one query after it: sign-in, lock, unlock, sign-out.
        let steps = [
            (("alice", 1), (true, LockState::Unlocked)),
            (("alice", 0), (true, LockState::Locked)),
            (("alice", 1), (true, LockState::Unlocked)),
            (("", 1), (false, LockState::Unlocked)),
        ];
        for ((user, flags), want) in steps {
            let console = Console::read(user, flags);
            assert_eq!((console.signed_in, console.lock), want, "{user:?} {flags}");
        }
    }

    #[test]
    fn another_flag_is_unknown() {
        for flags in [2, 0xFFFF_FFFF] {
            assert_eq!(Console::read("alice", flags).lock, LockState::Unknown);
        }
    }

    #[test]
    fn off_no_agent_nobody_and_locked_each_skip() {
        let off = In {
            enabled: false,
            ..passing()
        };
        let no_agent = In {
            agent_running: false,
            ..passing()
        };
        let nobody = In {
            console: Some(Console::read("", 1)),
            ..passing()
        };
        let locked = In {
            console: Some(Console::read("alice", 0)),
            ..passing()
        };
        assert_eq!(owed(off), Owed::Skip(Why::Off));
        assert_eq!(owed(no_agent), Owed::Skip(Why::NoAgent));
        assert_eq!(owed(nobody), Owed::Skip(Why::NobodySignedIn));
        assert_eq!(owed(locked), Owed::Skip(Why::AlreadyLocked));
    }

    #[test]
    fn an_unreadable_console_locks() {
        let decision = owed(In {
            console: None,
            ..passing()
        });
        assert_eq!(decision, Owed::Lock(Basis::ConsoleUnreadable));
        assert_eq!(decision.reason(), "console_unreadable");
    }

    #[test]
    fn an_unreadable_console_that_cannot_be_unlocked_skips() {
        let input = In {
            console: None,
            sas: REFUSED,
            ..passing()
        };
        assert_eq!(owed(input), Owed::Skip(Why::CannotUnlock));
    }

    #[test]
    fn a_readable_console_that_cannot_be_unlocked_skips() {
        let policy = Plan::Refuse(Refusal::PolicyDisallows);
        assert_eq!(
            owed(In {
                sas: policy,
                ..passing()
            }),
            Owed::Skip(Why::CannotUnlock)
        );
        assert_eq!(
            owed(In {
                sas: REFUSED,
                ..passing()
            })
            .reason(),
            "cannot_unlock"
        );
        // An absent value is written, then the call is made: that plan calls.
        let write = In {
            sas: Plan::WriteCallDelete(3),
            ..passing()
        };
        assert_eq!(owed(write), Owed::Lock(Basis::Unlocked));
    }

    #[test]
    fn the_checks_are_taken_in_order() {
        // Every check fails; each one fixed in turn exposes the next.
        let mut input = In {
            enabled: false,
            agent_running: false,
            console: Some(Console::read("", 0)),
            cad_required: true,
            sas: REFUSED,
        };
        assert_eq!(owed(input), Owed::Skip(Why::Off));
        input.enabled = true;
        assert_eq!(owed(input), Owed::Skip(Why::NoAgent));
        input.agent_running = true;
        assert_eq!(owed(input), Owed::Skip(Why::NobodySignedIn));
        input.console = Some(Console::read("alice", 0));
        assert_eq!(owed(input), Owed::Skip(Why::AlreadyLocked));
        input.console = Some(UNLOCKED);
        assert_eq!(owed(input), Owed::Skip(Why::CannotUnlock));
        input.sas = Plan::Call;
        assert_eq!(owed(input), Owed::Lock(Basis::Unlocked));
    }

    #[test]
    fn not_required_locks_without_the_library() {
        let input = In {
            cad_required: cad_required(Some(1)),
            sas: REFUSED,
            ..passing()
        };
        assert_eq!(owed(input), Owed::Lock(Basis::Unlocked));
        assert!(cad_required(None) && cad_required(Some(0)) && cad_required(Some(2)));
    }

    #[test]
    fn an_unknown_lock_state_still_locks() {
        let input = In {
            console: Some(Console::read("alice", 7)),
            ..passing()
        };
        assert_eq!(owed(input), Owed::Lock(Basis::LockStateUnknown));
    }
}
