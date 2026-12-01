//! The display decision: what makes the virtual display the console's primary one.
//!
//! No OS call. [`decide`] is over the distinct available targets, not over paths: `QDC_ALL_PATHS` lists a target once
//! per source that could drive it, so the caller's snapshot holds one [`Target`] per (adapter LUID, target id) whose
//! `targetAvailable` is set. Only a [`Kind::Basic`] target is ever deactivated or moved; an active [`Kind::Other`]
//! one is left as it is and counted, and a snapshot without exactly one virtual target changes nothing.

use std::fmt;

use crate::probe::{Code, Failure};

/// The largest area [`Mode::parse`] takes, in pixels: the H.264 picture limit.
pub const MAX_AREA: u64 = 9_437_184;

/// A display mode, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
}

impl Mode {
    /// `WxH` as the decision takes it: decimal, with no sign, space or leading zero; 640 ≤ W ≤ 7680, 480 ≤ H ≤ 4320 and
    /// W × H at most [`MAX_AREA`]. `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let (width, height) = text.split_once('x')?;
        let (width, height) = (number(width)?, number(height)?);
        let mode = Self { width, height };
        let fits = (640..=7680).contains(&width) && (480..=4320).contains(&height);
        (fits && mode.area() <= MAX_AREA).then_some(mode)
    }

    fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// A decimal number of ASCII digits alone, with no leading zero.
fn number(text: &str) -> Option<u32> {
    let plain = !text.starts_with('0') && text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| plain)
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

/// What serves a target's adapter, read when the snapshot is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The adapter's device carries the hardware ID `Root\MttVDD`: the virtual display's.
    Virtual,
    /// The adapter's service is `BasicDisplay`: the Basic Display Adapter's.
    Basic,
    /// Any other adapter: its outputs are never changed.
    Other,
}

impl Kind {
    /// The kind of an adapter's device, from its hardware IDs and its service: `Virtual` for the driver's
    /// hardware ID (`Root\MttVDD`), else `Basic` for the service `BasicDisplay`. Both are compared
    /// without case, as Windows compares them.
    pub fn classify<S: AsRef<str>>(hardware_ids: &[S], service: &str) -> Self {
        let driver = |id: &S| id.as_ref().eq_ignore_ascii_case(r"Root\MttVDD");
        let basic = service.eq_ignore_ascii_case("BasicDisplay");
        match (hardware_ids.iter().any(driver), basic) {
            (true, _) => Self::Virtual,
            (false, true) => Self::Basic,
            (false, false) => Self::Other,
        }
    }
}

/// A target's identity, opaque to the decision: its adapter's LUID as one value, and its target id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub adapter: i64,
    pub target: u32,
}

/// Where an active target's source sits on the desktop, and its current mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Active {
    pub x: i32,
    pub y: i32,
    pub mode: Mode,
}

/// One distinct available target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub key: Key,
    pub kind: Kind,
    /// `Some` when some path to it is active.
    pub active: Option<Active>,
    /// The modes it offers; empty when none could be read.
    pub offered: Vec<Mode>,
}

/// What becomes of the Basic Display Adapter's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// No `Basic` target stays active, and another adapter's active outputs are kept as they are: the product's.
    Only,
    /// The Basic target stays active to the virtual one's right: the probe's.
    Beside,
}

/// What [`decide`] found. Only `Apply` changes anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// No target is virtual.
    NoVirtual,
    /// More than one target is virtual, or, under [`Layout::Beside`], more than one is `Basic`.
    Ambiguous,
    /// The layout is in place already; the virtual target keeps whatever mode it has, even one chosen by hand.
    Nothing,
    /// Modes were read and none fits within the wanted one.
    NoMode,
    Apply {
        /// The virtual target: active at (0, 0), so primary, in `mode`.
        target: Key,
        mode: Mode,
        /// [`Layout::Only`]: every active `Basic` target, to make inactive.
        deactivate: Vec<Key>,
        /// [`Layout::Beside`]: the `Basic` target, active in its current mode at (`mode.width`, 0).
        beside: Option<Key>,
        /// The active `Other` targets, left as they are; the caller logs the count.
        kept: usize,
    },
}

/// Why an apply is refused before any call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not an `Apply` whose target is a `Virtual` target of the snapshot and whose targets to deactivate or place
    /// are `Basic` targets of the snapshot.
    Mismatch,
    /// An active `Other` target sits at the origin, where Windows might move it to make room (#1706).
    OtherAtOrigin,
    /// [`Layout::Beside`] would make active a `Basic` target whose source doesn't offer exactly one mode (#1706):
    /// found once that source's modes are read, still before any `SetDisplayConfig` call.
    BasicModes,
}

/// What the apply's own failures go by: its refusals and its read-back name no Win32 call.
pub const APPLY: &str = "display::apply";

impl Refusal {
    /// The Win32 error code for this refusal, one for each, so that the failure says which it was (#1706):
    /// `ERROR_INVALID_PARAMETER`, `ERROR_NOT_SUPPORTED` and `ERROR_INVALID_DATA`, which the probe's table names.
    pub const fn code(self) -> u32 {
        match self {
            Self::Mismatch => 87,
            Self::OtherAtOrigin => 50,
            Self::BasicModes => 13,
        }
    }

    /// This refusal as the apply's failure: [`APPLY`] with [`Refusal::code`].
    pub const fn failure(self) -> Failure {
        let (call, code) = (APPLY, Code::Win32(self.code()));
        Failure { call, code }
    }
}

/// The mode that an inactive `Basic` target is made active in under [`Layout::Beside`]: it has no current
/// one, so the one mode that its source offers. None or several is a refusal (#1706).
pub fn only_mode(offered: &[Mode]) -> Result<Mode, Refusal> {
    match offered {
        [mode] => Ok(*mode),
        _ => Err(Refusal::BasicModes),
    }
}

/// A failed restore's failure: `failure`, its `SetDisplayConfig` call's, under the name
/// `display::restore` with the call's code. It never reads as a failed set, after which the earlier configuration
/// is set again: after a failed restore the display may be left changed (#1706).
pub const fn unrestored(failure: Failure) -> Failure {
    let (call, code) = ("display::restore", failure.code);
    Failure { call, code }
}

/// An `Apply`'s parts: its target and mode, the `Basic` targets to deactivate, and the one to place beside it.
pub type Parts<'a> = (Key, Mode, &'a [Key], Option<Key>);

impl Decision {
    /// This decision's parts for the apply to `targets`, the snapshot it was decided on, or why the apply is refused
    /// before any call. [`decide`] still answers `Apply` while an active `Other` target is at the origin: the refusal
    /// is made here.
    pub fn parts(&self, targets: &[Target]) -> Result<Parts<'_>, Refusal> {
        let Self::Apply {
            target,
            mode,
            deactivate,
            beside,
            ..
        } = self
        else {
            return Err(Refusal::Mismatch);
        };
        let is = |key: &Key, kind| targets.iter().any(|t| t.key == *key && t.kind == kind);
        let mut changed = deactivate.iter().chain(beside);
        let origin = |t: &Target| t.active.is_some_and(|a| (a.x, a.y) == (0, 0));
        match is(target, Kind::Virtual) && changed.all(|key| is(key, Kind::Basic)) {
            false => Err(Refusal::Mismatch),
            true if of(targets, Kind::Other).any(origin) => Err(Refusal::OtherAtOrigin),
            true => Ok((*target, *mode, deactivate, *beside)),
        }
    }

    /// The apply's read-back: whether `now`, read after this decision was applied to `before`, is what it asked for.
    /// [`decide`] finds its layout in place, the virtual target is in the chosen mode, and every `Other` target is
    /// active or not, and placed, as it was.
    pub fn holds(&self, before: &[Target], now: &[Target]) -> bool {
        let Self::Apply { mode, beside, .. } = self else {
            return false;
        };
        let layout = [Layout::Only, Layout::Beside][usize::from(beside.is_some())];
        let chosen = |t: &Target| t.active.map(|a| a.mode) == Some(*mode);
        let same = |t: &Target| now.iter().any(|n| (n.key, n.active) == (t.key, t.active));
        let kept = of(now, Kind::Virtual).any(chosen) && of(before, Kind::Other).all(same);
        decide(now, *mode, layout) == Self::Nothing && kept
    }
}

/// The targets of one kind.
fn of(targets: &[Target], kind: Kind) -> impl Iterator<Item = &Target> {
    targets.iter().filter(move |t| t.kind == kind)
}

/// The decision for `targets`, the mode `want` and `layout`.
pub fn decide(targets: &[Target], want: Mode, layout: Layout) -> Decision {
    let of = |kind| targets.iter().filter(move |t| t.kind == kind);
    let (beside, mut virtuals) = (layout == Layout::Beside, of(Kind::Virtual));
    let Some(virt) = virtuals.next() else {
        return Decision::NoVirtual;
    };
    if virtuals.next().is_some() || (beside && of(Kind::Basic).count() > 1) {
        return Decision::Ambiguous;
    }
    // In place: the virtual target at the origin and, of the `Basic` targets, none active (`Only`) or the one
    // active at the virtual target's right edge (`Beside`; with no `Basic` target there is nothing to place).
    let placed = |basic: &Target, width: u32| match basic.active {
        Some(b) => beside && (i64::from(b.x), b.y) == (i64::from(width), 0),
        None => !beside,
    };
    let origin = virt.active.filter(|a| (a.x, a.y) == (0, 0));
    if origin.is_some_and(|a| of(Kind::Basic).all(|b| placed(b, a.mode.width))) {
        return Decision::Nothing;
    }
    // `want` is itself the largest mode within `want`, so one search covers "if offered, else the largest".
    let within = |m: &&Mode| m.width <= want.width && m.height <= want.height;
    let fitting = virt.offered.iter().filter(within);
    let mode = match fitting.max_by_key(|m| (m.area(), m.width)) {
        Some(&mode) => mode,
        None if virt.offered.is_empty() => want,
        None => return Decision::NoMode,
    };
    let active = |kind| of(kind).filter(|t| t.active.is_some());
    let (deactivate, place) = match layout {
        Layout::Only => (active(Kind::Basic).map(|t| t.key).collect(), None),
        Layout::Beside => (Vec::new(), of(Kind::Basic).next().map(|t| t.key)),
    };
    Decision::Apply {
        target: virt.key,
        mode,
        deactivate,
        beside: place,
        kept: active(Kind::Other).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Decision::*, Kind::*, Layout::*, Refusal::*, *};

    const SVGA: Mode = m(800, 600);
    const FHD: Mode = m(1920, 1080);
    const QHD: Mode = m(2560, 1440);
    /// A target's kind, its id on that kind's adapter, and where it is active, as (x, y, mode).
    type Entry = (Kind, u32, Option<(i32, i32, Mode)>);
    const B_OFF: Entry = (Basic, 0, None);
    const B2: Entry = (Basic, 1, Some((800, 0, SVGA)));
    const V_OFF: Entry = (Virtual, 0, None);
    const V2: Entry = (Virtual, 1, None);
    const GPU: Entry = (Other, 0, Some((-1920, 0, FHD)));
    const V_ABOVE: Entry = (Virtual, 0, Some((0, -1, FHD)));
    const B_BELOW: Entry = (Basic, 0, Some((1920, 1080, SVGA)));

    const fn m(width: u32, height: u32) -> Mode {
        Mode { width, height }
    }

    /// The Basic Display Adapter's target, active at (`x`, 0) in its one mode.
    const fn b(x: i32) -> Entry {
        (Basic, 0, Some((x, 0, SVGA)))
    }

    const fn v(x: i32, mode: Mode) -> Entry {
        (Virtual, 0, Some((x, 0, mode)))
    }

    fn key(kind: Kind, target: u32) -> Key {
        let adapter = kind as i64;
        Key { adapter, target }
    }

    /// The virtual targets offer a few of the driver's modes, the others the Basic Display Adapter's one.
    fn snapshot(entries: &[Entry]) -> Vec<Target> {
        let target = |&(kind, id, active): &Entry| Target {
            key: key(kind, id),
            kind,
            active: active.map(|(x, y, mode)| Active { x, y, mode }),
            offered: match kind {
                Virtual => vec![SVGA, m(1280, 720), FHD, QHD, m(3840, 2160)],
                _ => vec![SVGA],
            },
        };
        entries.iter().map(target).collect()
    }

    /// `Apply` at 1920x1080 on the virtual target, with these `Basic` target ids.
    fn apply(deactivate: &[u32], beside: Option<u32>, kept: usize) -> Decision {
        Apply {
            target: key(Virtual, 0),
            mode: FHD,
            deactivate: deactivate.iter().map(|&id| key(Basic, id)).collect(),
            beside: beside.map(|id| key(Basic, id)),
            kept,
        }
    }

    #[test]
    fn the_decision_for_each_snapshot() {
        // A host's snapshot: the Basic target active at the origin at 800x600, the driver's to its right.
        let w5c = [b(0), v(800, SVGA)];
        let cases: &[(Layout, &[Entry], Decision)] = &[
            (Only, &w5c, apply(&[0], None, 0)),
            // The driver's alone at the origin keeps its mode, with or without another adapter's output.
            (Only, &[B_OFF, v(0, QHD)], Nothing),
            (Only, &[B_OFF, v(0, FHD), GPU], Nothing),
            // An active `Other` is never in the list, only counted.
            (Only, &[b(0), v(800, SVGA), GPU], apply(&[0], None, 1)),
            // The driver's inactive; off the origin on either axis; at the origin with a `Basic` still active.
            (Only, &[b(0), V_OFF], apply(&[0], None, 0)),
            (Only, &[B_OFF, v(800, FHD)], apply(&[], None, 0)),
            (Only, &[B_OFF, V_ABOVE], apply(&[], None, 0)),
            (Only, &[v(0, FHD), B2], apply(&[1], None, 0)),
            (Only, &[b(0), B2, v(1600, SVGA)], apply(&[0, 1], None, 0)),
            (Only, &[b(0), GPU], NoVirtual),
            (Only, &[b(0), v(800, SVGA), V2], Ambiguous),
            // Beside: the Basic target goes to (W, 0), and is in place only there.
            (Beside, &w5c, apply(&[], Some(0), 0)),
            (Beside, &[b(0), v(800, SVGA), GPU], apply(&[], Some(0), 1)),
            (Beside, &[b(1920), v(0, FHD)], Nothing),
            (Beside, &[b(2560), v(0, QHD)], Nothing),
            (Beside, &[b(800), v(0, FHD)], apply(&[], Some(0), 0)),
            (Beside, &[B_BELOW, v(0, FHD)], apply(&[], Some(0), 0)),
            (Beside, &[B_OFF, v(0, FHD)], apply(&[], Some(0), 0)),
            (Beside, &[b(0), B2, v(1600, SVGA)], Ambiguous),
            (Beside, &[b(0), B2], NoVirtual),
            // No `Basic` target at all: nothing to place.
            (Beside, &[v(0, FHD)], Nothing),
            (Beside, &[v(800, FHD)], apply(&[], None, 0)),
        ];
        for (layout, entries, expected) in cases {
            let decision = decide(&snapshot(entries), FHD, *layout);
            assert_eq!(&decision, expected, "{layout:?} {entries:?}");
        }
    }

    #[test]
    fn the_apply_takes_an_apply_for_the_snapshots_targets_and_no_other_at_the_origin() {
        let all = snapshot(&[b(0), v(800, SVGA), GPU]);
        let (virt, basic, gpu) = (key(Virtual, 0), key(Basic, 0), key(Other, 0));
        let (only, beside) = (apply(&[0], None, 1), apply(&[], Some(0), 1));
        assert_eq!(only.parts(&all), Ok((virt, FHD, &[basic][..], None)));
        assert_eq!(beside.parts(&all), Ok((virt, FHD, &[][..], Some(basic))));
        // Only an `Apply`. Its target is a `Virtual` target of the snapshot, and what it deactivates or places is a
        // `Basic` one: never an `Other` target, and never one that the snapshot doesn't hold.
        let mismatches: [(Key, &[Key], Option<Key>); 6] = [
            (basic, &[], None),
            (key(Virtual, 1), &[basic], None),
            (virt, &[basic, gpu], None),
            (virt, &[key(Basic, 1)], None),
            (virt, &[], Some(gpu)),
            (virt, &[], Some(virt)),
        ];
        for (target, off, beside) in mismatches {
            let (mode, deactivate, kept) = (FHD, off.to_vec(), 1);
            let decision = Apply {
                target,
                mode,
                deactivate,
                beside,
                kept,
            };
            assert_eq!(decision.parts(&all), Err(Mismatch), "{decision:?}");
        }
        assert_eq!(Nothing.parts(&all), Err(Mismatch));
        // An active `Other` at the origin is refused (#1706); an inactive one, or one on an axis only, is not.
        let with = |at| snapshot(&[B_OFF, v(800, FHD), (Other, 0, at)]);
        let refusal = |at| only.parts(&with(at)).err();
        assert_eq!(refusal(Some((0, 0, FHD))), Some(OtherAtOrigin));
        assert_eq!((refusal(Some((0, 1080, FHD))), refusal(None)), (None, None));
    }

    /// As the probe's `display` line shows them: each refusal has a code of its
    /// own, and a failed restore has a name of its own with its call's code, named or not (#1706).
    #[test]
    fn each_refusal_and_a_failed_restore_is_told_apart_by_its_failure() {
        let restore = |code| {
            let (call, code) = ("SetDisplayConfig", Code::Win32(code));
            unrestored(Failure { call, code })
        };
        let refusals = [Mismatch, OtherAtOrigin, BasicModes].map(Refusal::failure);
        let failures = refusals.into_iter().chain([5, 0x1234].map(restore));
        let shown: Vec<String> = failures.map(|failure| failure.to_string()).collect();
        let expected = [
            "display::apply ERROR_INVALID_PARAMETER (0x00000057)",
            "display::apply ERROR_NOT_SUPPORTED (0x00000032)",
            "display::apply ERROR_INVALID_DATA (0x0000000D)",
            "display::restore ERROR_ACCESS_DENIED (0x00000005)",
            "display::restore 0x00001234",
        ];
        assert_eq!(shown, expected);
        // An inactive `Basic` target's mode under `Beside`: the one that its source offers, never a choice.
        let modes = [&[][..], &[SVGA], &[SVGA, FHD]].map(only_mode);
        assert_eq!(modes, [Err(BasicModes), Ok(SVGA), Err(BasicModes)]);
    }

    #[test]
    fn the_read_back_holds_for_the_layout_the_mode_and_the_others_as_they_were() {
        let before = snapshot(&[b(0), v(800, SVGA), GPU]);
        let (only, beside) = (apply(&[0], None, 1), apply(&[], Some(0), 1));
        let moved: Entry = (Other, 0, Some((1920, 0, FHD)));
        let cases: &[(&Decision, &[Entry], bool)] = &[
            (&only, &[B_OFF, v(0, FHD), GPU], true),
            // Another mode than the chosen one; off the origin; the `Basic` target still active.
            (&only, &[B_OFF, v(0, QHD), GPU], false),
            (&only, &[B_OFF, v(800, FHD), GPU], false),
            (&only, &[b(1920), v(0, FHD), GPU], false),
            // An `Other` target that Windows moved, switched off or no longer lists.
            (&only, &[B_OFF, v(0, FHD), moved], false),
            (&only, &[B_OFF, v(0, FHD), (Other, 0, None)], false),
            (&only, &[B_OFF, v(0, FHD)], false),
            (&beside, &[b(1920), v(0, FHD), GPU], true),
            (&beside, &[B_OFF, v(0, FHD), GPU], false),
            (&beside, &[b(800), v(0, FHD), GPU], false),
            // Only an `Apply` asks for anything.
            (&Nothing, &[B_OFF, v(0, FHD), GPU], false),
        ];
        for (decision, now, holds) in cases {
            let held = decision.holds(&before, &snapshot(now));
            assert_eq!(held, *holds, "{decision:?} {now:?}");
        }
    }

    #[test]
    fn the_mode_is_the_wanted_one_or_the_largest_within_it() {
        let mode = |offered: &[Mode]| {
            let mut targets = snapshot(&[b(0), v(800, SVGA)]);
            targets[1].offered = offered.to_vec();
            match decide(&targets, FHD, Only) {
                Apply { mode, .. } => Some(mode),
                NoMode => None,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(mode(&[SVGA, FHD, QHD]), Some(FHD));
        // 2048x768 and 1200x1200 are no smaller than 1600x900, but not within 1920x1080 in both dimensions.
        let near = [SVGA, m(2048, 768), m(1600, 900), m(1200, 1200), QHD];
        assert_eq!(mode(&near), Some(m(1600, 900)));
        assert_eq!(mode(&[QHD, m(3840, 2160)]), None);
        // Modes that could not be read: the wanted one, and the validation decides.
        assert_eq!(mode(&[]), Some(FHD));
    }

    #[test]
    fn an_adapter_is_virtual_by_its_hardware_id_and_basic_by_its_service() {
        let kind = |ids: &[&str], service| Kind::classify(ids, service);
        assert_eq!(kind(&[r"Root\MttVDD", "MttVDD"], "WUDFRd"), Virtual);
        // Windows compares both without case, and the hardware ID decides before the service.
        assert_eq!(kind(&["x", r"ROOT\MTTVDD"], "BasicDisplay"), Virtual);
        assert_eq!(kind(&["x"], "basicdisplay"), Basic);
        // IDs that only start or end with the driver's, another service, and a device with neither.
        let near = [r"Root\MttVDD2", r"x\Root\MttVDD", "MttVDD"];
        assert_eq!(kind(&near, "BasicRender"), Other);
        assert_eq!(kind(&[], ""), Other);
    }

    #[test]
    fn parse_takes_wxh_within_the_bounds() {
        assert_eq!(Mode::parse("1920x1080"), Some(FHD));
        assert_eq!(Mode::parse("3840x2160"), Some(m(3840, 2160)));
        // Each bound at its edge, printed as it was written.
        for text in "640x480,7680x1228,2000x4320,4096x2304".split(',') {
            let printed = Mode::parse(text).map(|mode| mode.to_string());
            assert_eq!(printed.as_deref(), Some(text));
        }
        // Comma-separated, the empty string among them.
        let refused = "0640x480,+1920x1080,1920 x1080,7681x480,4096x2400,639x480,640x479,1920x4321,\
                       7680x1229,1920x01080,1920x-1080, 1920x1080,1920x1080 ,1920X1080,1920x,x1080,1920,,\
                       1920x1080x1,4294967936x480,١٩٢٠x1080";
        for text in refused.split(',') {
            assert_eq!(Mode::parse(text), None, "{text:?}");
        }
    }
}
