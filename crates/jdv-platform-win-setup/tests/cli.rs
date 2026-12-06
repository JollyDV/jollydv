//! The `jdv-setup` program: consent, the OpenH264 question, exit codes and `check`, run against the fake
//! with scripted console input.

mod common;

use common::{Call, Fake, Machine, admin_only};
use jdv_platform_win_setup::cli::run_cli;
use jdv_platform_win_setup::system::{InstallationType, ModifyState, Step, SystemError};

const SRC: &str = r"C:\src";
const DIR: &str = r"C:\Program Files\JollyDV";
const MANIFEST: &str = r"C:\Program Files\JollyDV\setup-manifest.txt";
const SENTENCE: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";

#[rustfmt::skip]
fn at(dir: &str, rel: &str) -> String { format!(r"{dir}\{rel}") }

#[rustfmt::skip]
fn machine(terminal: bool, input: &[&str]) -> Machine { // a clean machine with an extracted zip at `SRC`
    let mut m = Machine::clean();
    [SRC.into(), at(SRC, "web"), at(SRC, "licenses")].iter().for_each(|d| m.dir(d, admin_only()));
    let files = ["jdvd.exe", "jdv-agent.exe", "jdv-setup.exe", "uninstall.ps1", "LICENSE.txt", "NOTICE.txt", r"web\index.html",
                 r"licenses\third-party-licenses.txt"];
    files.iter().for_each(|f| m.file(&at(SRC, f), f, admin_only()));
    m.ship_vdd(SRC);
    m.terminal = terminal;
    m.input = input.iter().map(|l| (*l).to_owned()).collect();
    m
}

/// Runs `jdv-setup`. An install here accepts the built-in certificate, as `install.ps1 -SelfSignedOk` does: the
/// refusal without it is `install_plan.rs`'s and `upgrade_plan.rs`'s.
fn run(f: &mut Fake, args: &[&str]) -> i32 {
    let install = args.first() == Some(&"install");
    let ok = ["--self-signed-ok", "--remote-address", "Any"];
    let ok = ok.into_iter().filter(|_| install);
    run_cli(args.iter().copied().chain(ok).map(str::to_owned), f)
}

/// A first install with no `--remote-address` (which `run` adds) is refused before a question, a step or a
/// change. With one, the run's last lines give the rule's scope, and an upgrade keeps it and gives it again.
#[test]
fn a_first_install_wants_a_scope_and_each_run_prints_the_rules() {
    let bare = ["install", "--source", SRC, "--yes", "--self-signed-ok"].map(str::to_owned);
    let mut f = Fake::new(machine(true, &["y"]));
    let before = f.machine.clone();
    assert_eq!(run_cli(bare.clone(), &mut f), 1, "{:#?}", f.printed);
    assert!(
        has(&f, "refused: no -RemoteAddress: ") && f.steps().is_empty() && reads(&f) == 0,
        "{:#?}",
        f.printed
    );
    assert_eq!(f.machine, before);

    let doc = |third, last| std::net::Ipv6Addr::new(0x2001, 0xdb8, third, 0, 0, 0, 0, last);
    let scope = &format!("{}/32,{}", doc(0, 0), doc(1, 7));
    let scoped = [&bare[..], &["--remote-address".to_owned(), scope.clone()]].concat();
    let line = format!("firewall: TCP 8443 from {scope}");
    assert_eq!(run_cli(scoped, &mut f), 0, "{:#?}", f.printed);
    let at = |f: &Fake, text: &str| f.printed.iter().rposition(|l| l == text);
    assert!(
        at(&f, &line).is_some() && at(&f, &line) < at(&f, "done"),
        "{:#?}",
        f.printed
    );
    // Another build, no `--remote-address`: the recorded scope is kept, set again and printed.
    let manifest = f
        .machine
        .file_text(MANIFEST)
        .expect("a manifest")
        .replace("build\t", "build\t0-");
    f.machine.file(MANIFEST, &manifest, admin_only());
    f.printed.clear();
    assert_eq!(run_cli(bare, &mut f), 0, "{:#?}", f.printed);
    assert!(
        at(&f, &line).is_some() && at(&f, &line) < at(&f, "done"),
        "{:#?}",
        f.printed
    );
    let any = installed();
    assert!(
        has(&any, "firewall: TCP 8443 from Any"),
        "{:#?}",
        any.printed
    );
}

fn installed() -> Fake {
    let mut f = Fake::new(machine(false, &[]));
    assert_eq!(
        run(&mut f, &["install", "--source", SRC, "--yes"]),
        0,
        "{:#?}",
        f.printed
    );
    f
}

#[rustfmt::skip]
fn reads(f: &Fake) -> usize { f.log.iter().filter(|c| **c == Call::ReadLine).count() }

#[rustfmt::skip]
fn has(f: &Fake, text: &str) -> bool { f.printed.iter().any(|l| l.contains(text)) }

/// Without `--self-signed-ok` (which `run` adds) and without a certificate, an install and a later run on the
/// installation are refused before a question, a step or a change, naming both ways out.
#[test]
fn no_certificate_and_no_self_signed_ok_is_refused_and_changes_nothing() {
    let bare = ["install", "--source", SRC, "--yes"].map(str::to_owned);
    let more = [
        &bare[..],
        &["--jdvd-args".to_owned(), "--max-fps 60".to_owned()],
    ]
    .concat();
    for (mut f, args) in [
        (Fake::new(machine(true, &["y"])), bare.to_vec()),
        (installed(), more),
    ] {
        let before = f.machine.clone();
        f.log.clear();
        assert_eq!(run_cli(args, &mut f), 1, "{:#?}", f.printed);
        let said = |text| has(&f, text);
        assert!(
            said("refused: ") && said("--tls-cert") && said("-SelfSignedOk"),
            "{:#?}",
            f.printed
        );
        assert!(
            f.steps().is_empty() && reads(&f) == 0 && !said("Fetch Cisco's OpenH264?"),
            "{:#?}",
            f.log
        );
        assert_eq!(f.machine, before);
    }
}

#[test]
fn the_question_holds_the_sentence_exactly_and_defaults_to_no() {
    let mut f = Fake::new(machine(true, &["", "", "y"]));
    assert_eq!(
        run(&mut f, &["install", "--source", SRC]),
        0,
        "{:#?}",
        f.printed
    );
    let p = &f.printed;
    let sentence = p
        .iter()
        .position(|l| l == SENTENCE)
        .expect("Cisco's sentence, as a line of its own");
    assert!(
        has(
            &f,
            "OR OTHER USES IN WHICH IT DOES NOT RECEIVE REMUNERATION"
        ),
        "{p:#?}"
    );
    let proceed = p
        .iter()
        .position(|l| l == "Proceed? [y/N]")
        .expect("the consent");
    assert!(
        sentence < proceed,
        "the question comes before the change list: {p:#?}"
    );
    assert_eq!(reads(&f), 3, "the two questions, then the consent");
    assert!(
        !f.steps()
            .iter()
            .any(|s| matches!(s, Step::EnableOpenH264 { .. })),
        "the empty answer is No"
    );
    assert!(
        f.machine
            .file_text(MANIFEST)
            .unwrap()
            .contains("openh264\tno")
    );
}

#[test]
fn a_yes_to_the_question_fetches_and_prints_on_in_status() {
    let mut f = Fake::new(machine(true, &["Y", "", "yes"]));
    assert_eq!(
        run(&mut f, &["install", "--source", SRC]),
        0,
        "{:#?}",
        f.printed
    );
    assert!(
        f.steps()
            .iter()
            .any(|s| matches!(s, Step::EnableOpenH264 { .. }))
    );
    f.printed.clear();
    assert_eq!(run(&mut f, &["openh264", "status"]), 0);
    assert_eq!(f.printed, ["on", SENTENCE]);
}

#[test]
fn no_terminal_and_no_yes_changes_nothing_and_names_yes() {
    let mut f = Fake::new(machine(false, &["y", "y"]));
    let before = f.machine.clone();
    assert_eq!(run(&mut f, &["install", "--source", SRC]), 1);
    assert_eq!(f.machine, before);
    assert!(f.steps().is_empty());
    assert_eq!(
        reads(&f),
        0,
        "no question and no consent without a terminal"
    );
    assert!(has(&f, "--yes"), "{:#?}", f.printed);
}

#[test]
fn yes_runs_without_asking_and_server_2025_is_not_untested() {
    let f = installed();
    assert_eq!(reads(&f), 0);
    assert!(f.machine.service.as_ref().is_some_and(|s| s.running));
    assert!(
        !has(&f, "untested") && !has(&f, SENTENCE),
        "{:#?}",
        f.printed
    );
    assert!(has(&f, "create service jdvd"), "the change list is printed");
}

#[test]
fn a_windows_11_build_prints_untested_and_goes_on() {
    let mut m = machine(false, &[]);
    (m.installation_type, m.build) = (InstallationType::Client, 26200);
    let mut f = Fake::new(m);
    assert_eq!(run(&mut f, &["install", "--source", SRC, "--yes"]), 0);
    assert!(has(&f, "untested"), "{:#?}", f.printed);
    assert!(f.machine.service.is_some());
}

#[test]
fn a_run_that_changes_the_answer_prints_the_sentence() {
    let mut f = installed();
    f.printed.clear();
    let args = ["install", "--source", SRC, "--yes", "--openh264", "yes"];
    assert_eq!(run(&mut f, &args), 0, "{:#?}", f.printed);
    assert!(f.printed.iter().any(|l| l == SENTENCE), "{:#?}", f.printed);
}

#[test]
fn exit_codes_pass_through() {
    // Usage: 2, and nothing is touched.
    let mut f = Fake::new(machine(false, &[]));
    assert_eq!(run(&mut f, &["install", "--yes"]), 2);
    assert!(f.log.iter().all(|c| matches!(c, Call::Print(_))));
    // A refusal: 1, naming the cause.
    let mut m = machine(false, &[]);
    m.elevated = false;
    let mut f = Fake::new(m);
    assert_eq!(run(&mut f, &["install", "--source", SRC, "--yes"]), 1);
    assert!(has(&f, "not elevated") && f.steps().is_empty());
    // Declined at the consent: 1, nothing changed.
    let mut f = Fake::new(machine(true, &["n", "n", "n"]));
    assert_eq!(run(&mut f, &["install", "--source", SRC]), 1);
    assert!(f.steps().is_empty());
    // A failed step: 1, with the cause printed.
    let mut f = Fake::new(machine(false, &[]));
    let rule = |c: &Call| matches!(c, Call::Step(Step::AddRule { .. }));
    f.fail(rule, SystemError("the firewall said no".into()));
    assert_eq!(run(&mut f, &["install", "--source", SRC, "--yes"]), 1);
    assert!(has(&f, "the firewall said no"));
    // `check` on a fresh install: 0 and only PASS.
    let mut f = installed();
    f.printed.clear();
    assert_eq!(run(&mut f, &["check"]), 0);
    assert!(!f.printed.is_empty() && f.printed.iter().all(|l| l.contains(" PASS ")));
    // A reconfigure with nothing to change: 0, no step.
    f.log.clear();
    assert_eq!(run(&mut f, &["install", "--source", SRC, "--yes"]), 0);
    assert!(f.steps().is_empty());
    // An uninstall with a locked file: 3010, then the uninstaller's lines.
    f.machine.locked.insert(at(DIR, "jdvd.exe"));
    f.printed.clear();
    assert_eq!(
        run(&mut f, &["uninstall", "--manifest", MANIFEST, "--yes"]),
        3010
    );
    assert!(has(&f, "SELFTEST uninstall-clean"), "{:#?}", f.printed);
}

/// After an install, each profile's state and the policy's modify state; anything but OK is a warning, and a
/// state that can't be read is a warning too, not a failure (#1530).
#[test]
fn an_install_prints_the_firewalls_state_and_warns_unless_ok() {
    let f = installed();
    assert!(
        has(&f, "firewall profiles: domain on, private on, public on"),
        "{:#?}",
        f.printed
    );
    assert!(
        has(&f, "firewall local policy: OK") && !has(&f, "warning"),
        "{:#?}",
        f.printed
    );
    let mut m = machine(false, &[]);
    (m.firewall.public, m.firewall.modify) = (false, ModifyState::GroupPolicyOverride);
    let mut f = Fake::new(m);
    assert_eq!(run(&mut f, &["install", "--source", SRC, "--yes"]), 0);
    assert!(
        has(&f, "public off") && has(&f, "warning: firewall local policy: Group Policy"),
        "{:#?}",
        f.printed
    );
    let mut f = Fake::new(machine(false, &[]));
    let state = |c: &Call| matches!(c, Call::Observe("firewall_state", _));
    f.fail(state, SystemError("access denied".into()));
    assert_eq!(run(&mut f, &["install", "--source", SRC, "--yes"]), 0);
    assert!(
        has(
            &f,
            "warning: the firewall's state can't be read: access denied"
        ),
        "{:#?}",
        f.printed
    );
}

/// `stage-uninstall` prints the protected copy's path and nothing else, which `uninstall.ps1` runs; a refusal is
/// exit 1 with its cause (#1544).
#[test]
fn stage_uninstall_prints_the_copy_alone() {
    let mut f = Fake::new(machine(false, &[]));
    assert_eq!(run(&mut f, &["stage-uninstall"]), 0, "{:#?}", f.printed);
    assert_eq!(f.printed, [common::STAGED]);
    let mut f = Fake::new(machine(false, &[]));
    let stage = |c: &Call| matches!(c, Call::Observe("stage_uninstall", _));
    f.fail(stage, SystemError("SystemTemp: Users can write it".into()));
    assert_eq!(run(&mut f, &["stage-uninstall"]), 1);
    assert!(has(&f, "SystemTemp: Users can write it") && f.steps().is_empty());
}

/// The virtual display's question and `--virtual-display` (#1712).
#[rustfmt::skip]
mod virtual_display {
    use super::*;
    use jdv_platform_win_setup::vdd::{QUESTION, SETTINGS_DIR, SIGNER_THUMBPRINT, not_offered};

    const ASK: [&str; 3] = ["install", "--source", SRC];
    const TRUST: [&str; 6] = ["install", "--source", SRC, "--yes", "--virtual-display", "trust"];
    const OFF: [&str; 6] = ["install", "--source", SRC, "--yes", "--virtual-display", "off"];
    const UNINSTALL: [&str; 4] = ["uninstall", "--manifest", MANIFEST, "--yes"];
    const VDD_READ: fn(&Call) -> bool = |c| matches!(c, Call::Observe("vdd", _));
    fn unread() -> SystemError { SystemError("SetupDiGetClassDevsW: 13".into()) }
    fn observed(f: &Fake, what: &str) -> Option<usize> { f.log.iter().position(|c| matches!(c, Call::Observe(name, _) if *name == what)) }
    fn printed_at(f: &Fake, line: &str) -> usize { f.log.iter().position(|c| *c == Call::Print(line.into())).unwrap_or_else(|| panic!("{line}: {:#?}", f.printed)) }
    fn driver(f: &Fake) -> bool { f.steps().iter().any(|s| matches!(s, Step::AddTrust { .. } | Step::InstallVddPackage { .. })) }
    fn recorded(f: &Fake, choice: &str) -> bool { f.machine.file_text(MANIFEST).is_some_and(|t| t.lines().any(|l| l.split('\t').take(2).eq(["vdd", choice]))) }
    fn gpu(mut m: Machine) -> Machine { m.adapter(r"PCI\VEN_0001&DEV_0002\3", "Example GPU", "examplegpu", &[r"PCI\VEN_0001&DEV_0002"]); m }

    /// The seven lines in order, after OpenH264's question; a `y` installs, with the catalog checked before
    /// the change list, and an empty line doesn't.
    #[test]
    fn the_question_is_its_seven_lines_then_y_installs_and_an_empty_line_does_not() {
        let mut f = Fake::new(machine(true, &["", "y", "y"]));
        assert_eq!(run(&mut f, &ASK), 0, "{:#?}", f.printed);
        let first = f.printed.iter().position(|l| l == QUESTION[0]).expect("the question");
        assert_eq!(f.printed[first..first + 7], QUESTION);
        let catalog = observed(&f, "catalog").expect("the catalog's check");
        assert!(printed_at(&f, "Fetch Cisco's OpenH264? [y/N]") < printed_at(&f, QUESTION[0]));
        assert!(printed_at(&f, QUESTION[6]) < catalog && catalog < printed_at(&f, "Proceed? [y/N]"), "{:#?}", f.log);
        assert!(reads(&f) == 3 && driver(&f) && recorded(&f, "trust") && f.machine.trusted_publisher.contains(SIGNER_THUMBPRINT));
        let mut f = Fake::new(machine(true, &["", "", "y"]));
        assert_eq!(run(&mut f, &ASK), 0, "{:#?}", f.printed);
        assert!(has(&f, QUESTION[6]) && reads(&f) == 3 && !driver(&f) && recorded(&f, "off"), "the empty answer is No");
        assert!(observed(&f, "catalog").is_none() && f.machine.trusted_publisher.is_empty() && f.machine.devices.len() == 1);
    }

    /// No console and no flag is Off, and so is `--yes` alone, with the virtual display's facts never read
    /// (#1712). On a console `--yes` never answers the question: left unanswered, it is No.
    #[test]
    fn no_console_is_off_and_yes_never_answers_the_question() {
        let f = installed();
        assert!(!has(&f, QUESTION[6]) && observed(&f, "vdd").is_none() && !driver(&f) && recorded(&f, "off"), "{:#?}", f.printed);
        let mut f = Fake::new(machine(true, &[]));
        assert_eq!(run(&mut f, &["install", "--source", SRC, "--yes"]), 0, "{:#?}", f.printed);
        assert!(has(&f, QUESTION[6]) && reads(&f) == 2 && !driver(&f) && recorded(&f, "off"), "{:#?}", f.printed);
    }

    /// The flag skips the question, and a recorded choice skips it on a later run; a later run with
    /// `off` or `trust` reconfigures. An Off run with nothing recorded never reads the facts; `maybe` is a usage error.
    #[test]
    fn the_flag_or_a_recorded_choice_skips_the_question_and_a_later_run_reconfigures() {
        let mut f = Fake::new(machine(true, &[]));
        assert_eq!(run(&mut f, &["install", "--source", SRC, "--virtual-display", "maybe"]), 2);
        assert!(f.log.iter().all(|c| matches!(c, Call::Print(_))));
        assert_eq!(run(&mut f, &[&TRUST[..], &["--openh264", "no"]].concat()), 0, "{:#?}", f.printed);
        assert!(reads(&f) == 0 && !has(&f, QUESTION[0]) && driver(&f) && recorded(&f, "trust"), "{:#?}", f.printed);
        assert!(f.machine.service.as_ref().is_some_and(|s| s.command_line.ends_with("--display-mode 1920x1080 --self-signed-ok")));
        f.printed.clear();
        assert_eq!(run(&mut f, &["check"]), 0, "{:#?}", f.printed);
        // A recorded `trust`: no question and nothing to change, the facts read before the plan (#1712).
        f.log.clear();
        assert_eq!(run(&mut f, &ASK), 0);
        assert!(has(&f, "nothing to change") && reads(&f) == 0 && !has(&f, QUESTION[0]) && observed(&f, "vdd").is_some(), "{:#?}", f.printed);
        assert_eq!(run(&mut f, &OFF), 0, "{:#?}", f.printed);
        assert!(recorded(&f, "off") && f.machine.trusted_publisher.is_empty() && f.machine.devices.len() == 1 && !f.machine.is_dir(SETTINGS_DIR));
        // A recorded Off: no question, and nothing read.
        f.log.clear();
        assert_eq!(run(&mut f, &ASK), 0);
        assert!(reads(&f) == 0 && observed(&f, "vdd").is_none() && !has(&f, QUESTION[0]), "{:#?}", f.printed);
        assert_eq!(run(&mut f, &TRUST), 0, "{:#?}", f.printed);
        assert!(recorded(&f, "trust") && f.machine.devices.len() == 2 && f.machine.trusted_publisher.contains(SIGNER_THUMBPRINT));
    }

    /// On a host with another adapter the not-offered line stands in for the question, and
    /// `trust` is refused naming the adapter. Facts that can't be read: a warning, no question, Off.
    #[test]
    fn another_adapter_prints_the_not_offered_line_asks_nothing_and_refuses_trust() {
        let mut f = Fake::new(gpu(machine(true, &["", "y"])));
        assert_eq!(run(&mut f, &ASK), 0, "{:#?}", f.printed);
        assert!(f.printed.contains(&not_offered("Example GPU")) && !has(&f, QUESTION[6]) && reads(&f) == 2 && recorded(&f, "off"), "{:#?}", f.printed);
        let mut f = Fake::new(gpu(machine(false, &[])));
        let before = f.machine.clone();
        assert_eq!(run(&mut f, &TRUST), 1);
        assert!(has(&f, "(Example GPU); -VirtualDisplay Off") && f.steps().is_empty() && f.machine == before, "{:#?}", f.printed);
        let mut f = Fake::new(machine(true, &["", "y"]));
        f.fail(VDD_READ, unread());
        assert_eq!(run(&mut f, &ASK), 0, "{:#?}", f.printed);
        assert!(has(&f, "warning: the virtual display's facts can't be read: SetupDiGetClassDevsW: 13"), "{:#?}", f.printed);
        assert!(!has(&f, QUESTION[6]) && reads(&f) == 2 && !driver(&f) && recorded(&f, "off"));
    }

    /// A restart Windows asks for at the driver's install is exit 3010, and the summary says the virtual
    /// display appears after it; an uninstall's restart says no such thing.
    #[test]
    fn a_restart_at_the_drivers_install_says_the_virtual_display_appears_after_it() {
        let mut f = Fake::new(machine(false, &[]));
        f.machine.vdd_restart = true;
        assert_eq!(run(&mut f, &TRUST), 3010, "{:#?}", f.printed);
        assert!(has(&f, "the virtual display appears after the restart"), "{:#?}", f.printed);
        f.printed.clear();
        assert_eq!(run(&mut f, &UNINSTALL), 3010, "{:#?}", f.printed);
        assert!(has(&f, "restart Windows") && !has(&f, "appears after"), "{:#?}", f.printed);
    }

    /// #1712: an uninstall that can't read the machine warns, leaves the device and the package, keeps
    /// their records, names both in its last line and exits 1; the next one, the machine read, removes them.
    #[test]
    fn an_uninstall_that_cannot_read_the_machine_warns_and_leaves_the_device_and_the_package() {
        let mut f = Fake::new(machine(false, &[]));
        assert_eq!(run(&mut f, &TRUST), 0, "{:#?}", f.printed);
        f.fail(VDD_READ, unread());
        assert_eq!(run(&mut f, &UNINSTALL), 1, "{:#?}", f.printed);
        assert!(has(&f, "warning: the virtual display's device and package, if any, are left: SetupDiGetClassDevsW: 13"), "{:#?}", f.printed);
        let last = f.printed.last().expect("a last line");
        assert!(last.contains(r"device ROOT\DISPLAY\0000 and driver package oem0.inf") && last.contains(MANIFEST), "{:#?}", f.printed);
        let kept = f.machine.file_text(MANIFEST).expect("the manifest, kept");
        assert!(kept.lines().count() == 4 && kept.contains("vdd-device\t") && kept.contains("vdd-package\t"), "{kept}");
        assert!(f.machine.devices.len() == 2 && f.machine.packages.len() == 1 && f.machine.trusted_publisher.is_empty() && !f.machine.is_dir(SETTINGS_DIR));
        // An install over the kept manifest, with `trust` or without, is refused before any step and names that uninstall (#1824).
        let before = f.machine.clone();
        for retry in [&TRUST[..], &ASK[..]] {
            f.log.clear(); f.printed.clear();
            assert_eq!(run(&mut f, retry), 1, "{:#?}", f.printed);
            assert!(has(&f, &format!("refused: the manifest at {MANIFEST} records no service")) && has(&f, &format!("jdv-setup.exe uninstall --manifest \"{MANIFEST}\"")), "{:#?}", f.printed);
            assert!(f.steps().is_empty() && f.machine == before, "{:?}", f.steps());
        }
        assert_eq!(run(&mut f, &UNINSTALL), 0, "{:#?}", f.printed);
        assert!(f.machine.devices.len() == 1 && f.machine.packages.is_empty() && !f.machine.is_dir(DIR));
    }

    /// #1712: a device that a reconfigure to Off and its undo both failed to remove stays, recorded
    /// under Off. A later run without the flag changes nothing; `--virtual-display off` again removes it.
    #[test]
    fn off_again_removes_what_a_failed_reconfigure_to_off_left() {
        let mut f = Fake::new(machine(false, &[]));
        assert_eq!(run(&mut f, &TRUST), 0, "{:#?}", f.printed);
        for _ in 0..2 { f.fail(|c| matches!(c, Call::Step(Step::RemoveVddDevice { .. })), SystemError("scripted".into())); }
        assert_eq!(run(&mut f, &OFF), 1, "{:#?}", f.printed);
        assert!(recorded(&f, "off") && f.machine.devices.len() == 2, "{:#?}", f.printed);
        f.printed.clear();
        assert_eq!(run(&mut f, &ASK), 0, "{:#?}", f.printed);
        assert!(has(&f, "nothing to change") && f.machine.devices.len() == 2, "{:#?}", f.printed);
        assert_eq!(run(&mut f, &OFF), 0, "{:#?}", f.printed);
        assert!(f.machine.devices.len() == 1 && !f.machine.file_text(MANIFEST).is_some_and(|t| t.contains("vdd-device")), "{:#?}", f.printed);
    }
}
