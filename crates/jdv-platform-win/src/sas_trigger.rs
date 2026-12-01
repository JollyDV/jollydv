//! The attention sequence's trigger on the attached client's key stream.
//!
//! No OS call. Ctrl+Alt+Del is never three injected keys: a `Delete` key-down while a Control and an Alt are held
//! starts the sequence instead of reaching the agent, and so does nothing else. The page's menu item sends the
//! three key codes and takes this path too. Either side of each modifier counts, and other held modifiers change
//! nothing, so AltGr+Delete from a Windows client, which arrives as `ControlLeft` then `AltRight`, fires too.
//! The key message's `mods` byte is not consulted: the held state comes from the events alone.

/// What the input relay does with one key event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    /// Forward it to the agent as before.
    Forward,
    /// Forward nothing: a repeat or the key-up of a fired `Delete`.
    Swallow,
    /// Forward nothing and start the sequence.
    Fire,
}

/// The held Control and Alt keys of the attached client, and whether the `Delete` now down fired.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trigger {
    control_left: bool,
    control_right: bool,
    alt_left: bool,
    alt_right: bool,
    /// A fired `Delete` whose key-up has not come yet.
    fired: bool,
}

impl Trigger {
    pub fn new() -> Self {
        Self::default()
    }

    /// One validated `key` event of the attached client, by its code.
    pub fn on(&mut self, code: &str, down: bool) -> Pass {
        let held = match code {
            "ControlLeft" => &mut self.control_left,
            "ControlRight" => &mut self.control_right,
            "AltLeft" => &mut self.alt_left,
            "AltRight" => &mut self.alt_right,
            "Delete" => return self.delete(down),
            _ => return Pass::Forward,
        };
        *held = down;
        Pass::Forward
    }

    /// Forget what is held, for a detach and a supersede.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn delete(&mut self, down: bool) -> Pass {
        if self.fired {
            self.fired = down;
            return Pass::Swallow;
        }
        let control = self.control_left || self.control_right;
        let alt = self.alt_left || self.alt_right;
        if down && control && alt {
            self.fired = true;
            return Pass::Fire;
        }
        Pass::Forward
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(trigger: &mut Trigger, codes: &[&str]) {
        for code in codes {
            assert_eq!(trigger.on(code, true), Pass::Forward, "{code}");
        }
    }

    #[test]
    fn delete_with_control_and_alt_fires_and_is_not_forwarded() {
        let mut trigger = Trigger::new();
        press(&mut trigger, &["ControlLeft", "AltLeft"]);
        assert_eq!(trigger.on("Delete", true), Pass::Fire);
        // A repeat before the key-up is swallowed, not fired again.
        assert_eq!(trigger.on("Delete", true), Pass::Swallow);
        assert_eq!(trigger.on("Delete", false), Pass::Swallow);
        // The modifiers' key-ups are forwarded.
        assert_eq!(trigger.on("AltLeft", false), Pass::Forward);
        assert_eq!(trigger.on("ControlLeft", false), Pass::Forward);
    }

    #[test]
    fn either_side_of_control_and_alt_counts() {
        for control in ["ControlLeft", "ControlRight"] {
            for alt in ["AltLeft", "AltRight"] {
                let mut trigger = Trigger::new();
                press(&mut trigger, &[alt, control]);
                assert_eq!(trigger.on("Delete", true), Pass::Fire, "{control} {alt}");
            }
        }
    }

    #[test]
    fn delete_alone_is_forwarded() {
        let mut trigger = Trigger::new();
        assert_eq!(trigger.on("Delete", true), Pass::Forward);
        assert_eq!(trigger.on("Delete", true), Pass::Forward);
        assert_eq!(trigger.on("Delete", false), Pass::Forward);
    }

    #[test]
    fn control_delete_without_alt_is_forwarded() {
        let mut trigger = Trigger::new();
        press(&mut trigger, &["ControlLeft", "ControlRight"]);
        assert_eq!(trigger.on("Delete", true), Pass::Forward);
        let mut trigger = Trigger::new();
        press(&mut trigger, &["AltLeft", "AltRight"]);
        assert_eq!(trigger.on("Delete", true), Pass::Forward);
    }

    #[test]
    fn the_delete_key_up_after_a_fire_is_swallowed() {
        let mut trigger = Trigger::new();
        press(&mut trigger, &["ControlRight", "AltRight"]);
        assert_eq!(trigger.on("Delete", true), Pass::Fire);
        // Releasing the modifiers first does not bring the key-up back.
        assert_eq!(trigger.on("ControlRight", false), Pass::Forward);
        assert_eq!(trigger.on("AltRight", false), Pass::Forward);
        assert_eq!(trigger.on("Delete", false), Pass::Swallow);
        // The next Delete alone is an ordinary key.
        assert_eq!(trigger.on("Delete", true), Pass::Forward);
        assert_eq!(trigger.on("Delete", false), Pass::Forward);
    }

    #[test]
    fn a_delete_key_up_with_no_fire_is_forwarded() {
        let mut trigger = Trigger::new();
        assert_eq!(trigger.on("Delete", true), Pass::Forward);
        press(&mut trigger, &["ControlLeft", "AltLeft"]);
        assert_eq!(trigger.on("Delete", false), Pass::Forward);
    }

    #[test]
    fn releasing_alt_before_delete_does_not_fire() {
        let mut trigger = Trigger::new();
        press(&mut trigger, &["ControlLeft", "AltLeft"]);
        assert_eq!(trigger.on("AltLeft", false), Pass::Forward);
        assert_eq!(trigger.on("Delete", true), Pass::Forward);
        assert_eq!(trigger.on("Delete", false), Pass::Forward);
    }

    #[test]
    fn shift_held_as_well_still_fires() {
        let mut trigger = Trigger::new();
        press(
            &mut trigger,
            &["ShiftLeft", "MetaLeft", "ControlLeft", "AltLeft"],
        );
        assert_eq!(trigger.on("Delete", true), Pass::Fire);
    }

    #[test]
    fn control_left_with_alt_right_fires() {
        // AltGr from a Windows client.
        let mut trigger = Trigger::new();
        press(&mut trigger, &["ControlLeft", "AltRight"]);
        assert_eq!(trigger.on("Delete", true), Pass::Fire);
    }

    #[test]
    fn numpad_decimal_never_fires() {
        let mut trigger = Trigger::new();
        press(&mut trigger, &["ControlLeft", "AltLeft"]);
        assert_eq!(trigger.on("NumpadDecimal", true), Pass::Forward);
        assert_eq!(trigger.on("NumpadDecimal", false), Pass::Forward);
    }

    #[test]
    fn reset_forgets_the_modifiers() {
        let mut trigger = Trigger::new();
        press(&mut trigger, &["ControlLeft", "AltLeft"]);
        trigger.reset();
        assert_eq!(trigger.on("Delete", true), Pass::Forward);
        assert_eq!(trigger, {
            let mut fresh = Trigger::new();
            fresh.on("Delete", true);
            fresh
        });
    }
}
