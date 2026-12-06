//! The installed state as selftest lines, observed through the fake.

mod common;

use std::time::Duration;

use common::{Call, STORE_LOCATION};
use common::{Fake, Machine, admin_only};
use jdv_platform_win_setup::args::Scope;
use jdv_platform_win_setup::manifest::Manifest;
use jdv_platform_win_setup::plan::{self, Options, Outcome};
use jdv_platform_win_setup::system::{Principal, RECOVERY, Recovery, RuleSettings, Writer};
use jdv_platform_win_setup::vdd::{SETTINGS_DIR, SETTINGS_FILE, SIGNER_THUMBPRINT};
use jdv_platform_win_setup::{args, manifest::Record};

const SRC: &str = r"C:\src";
const PF: &str = r"C:\Program Files";
const PD: &str = r"C:\ProgramData";
const DIR: &str = r"C:\Program Files\JollyDV";
const DATA: &str = r"C:\ProgramData\JollyDV";
const USERS: &str = "S-1-5-32-545";

#[rustfmt::skip]
fn at(dir: &str, rel: &str) -> String { format!(r"{dir}\{rel}") }

/// A fresh fake install of an extracted zip, with OpenH264 on and a narrowed scope.
#[rustfmt::skip]
fn installed() -> Fake { installed_with("2001:db8::/32") }

/// As [`installed`], with `scope` as `-RemoteAddress`.
#[rustfmt::skip]
fn installed_with(scope: &str) -> Fake { install_on(Machine::clean(), scope, None) }

/// A fresh fake install on `m`, with `vdd_trust` as `-VirtualDisplay`.
#[rustfmt::skip]
fn install_on(mut m: Machine, scope: &str, vdd_trust: Option<bool>) -> Fake {
    [SRC.into(), at(SRC, "web"), at(SRC, "licenses")].iter().for_each(|d| m.dir(d, admin_only()));
    let files = ["jdvd.exe", "jdv-agent.exe", "jdv-setup.exe", "uninstall.ps1", "LICENSE.txt", "NOTICE.txt", r"web\index.html",
                 r"licenses\third-party-licenses.txt"];
    files.iter().for_each(|f| m.file(&at(SRC, f), f, admin_only()));
    m.ship_vdd(SRC);
    let o = Options { source: SRC.into(), version: "0.1.0".into(), commit: "abc1234".into(), openh264: true, remote_address: Some(scope.into()),
                      jdvd_args: Some("--max-fps 30".into()), vdd_trust, self_signed_ok: true };
    let mut f = Fake::new(m);
    let mut obs = plan::observe(&mut f, SRC).expect("observe");
    if vdd_trust.is_some() { plan::observe_vdd(&mut f, &mut obs, SRC, true).expect("observe"); }
    assert_eq!(plan::run(&plan::install(&obs, &o).expect("a plan"), &mut f, &mut Manifest::default()), Outcome::Done);
    f
}

#[rustfmt::skip]
fn manifest(f: &Fake) -> Manifest { Manifest::parse(f.machine.file_text(&at(DIR, "setup-manifest.txt")).unwrap(), PF, PD).unwrap() }

/// The lines that fail, after checking every line against the selftest grammar: `SELFTEST <name> PASS|FAIL <detail>`,
/// the name `[a-z0-9.-]{1,40}`, one line of printable ASCII under 220 bytes (so no tab).
#[rustfmt::skip]
fn failing(lines: &[String]) -> Vec<&String> {
    assert!(!lines.is_empty());
    for l in lines {
        let mut parts = l.splitn(4, ' ');
        assert_eq!(parts.next(), Some("SELFTEST"), "{l}");
        let name = parts.next().unwrap_or_default();
        let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-';
        assert!((1..=40).contains(&name.len()) && name.bytes().all(ok), "{l}");
        assert!(matches!(parts.next(), Some("PASS" | "FAIL")), "{l}");
        assert!(l.len() < 220 && l.bytes().all(|b| (b' '..=b'~').contains(&b)), "{l:?}");
    }
    lines.iter().filter(|l| l.contains(" FAIL ")).collect()
}

/// `check` on the fake's installed state, which must make no change.
fn check(f: &mut Fake) -> Vec<String> {
    let m = manifest(f);
    f.log.clear();
    let lines = plan::check(&m, f);
    assert!(f.steps().is_empty(), "{:?}", f.steps());
    lines
}

/// The one failing line of `check` after `change`, which must be `item`'s.
#[rustfmt::skip]
fn only_failure(change: impl FnOnce(&mut Machine), item: &str) -> String {
    let mut f = installed();
    change(&mut f.machine);
    let lines = check(&mut f);
    let bad = failing(&lines);
    assert!(bad.len() == 1 && bad[0].starts_with(&format!("SELFTEST install-{item} FAIL ")), "{lines:#?}");
    bad[0].clone()
}

#[test]
fn a_fresh_install_prints_only_pass() {
    let lines = check(&mut installed());
    assert_eq!(failing(&lines), Vec::<&String>::new());
    for item in ["service", "rule", "dir", "data-dir", "key", "openh264"] {
        let named = format!("SELFTEST install-{item} PASS ");
        assert!(
            lines.iter().any(|l| l.starts_with(&named)),
            "{item}: {lines:#?}"
        );
    }
}

/// Each of the rule's other settings is compared too; profiles may read back as the three alone (#1530).
#[test]
fn a_rule_with_another_port_service_protocol_profile_or_action_fails() {
    for (change, what) in [
        (
            Box::new(|s: &mut RuleSettings| s.local_ports = "8444".into())
                as Box<dyn Fn(&mut RuleSettings)>,
            "local port",
        ),
        (Box::new(|s| s.service = "other".into()), "service"),
        (Box::new(|s| s.protocol = 17), "protocol"),
        (Box::new(|s| s.profiles = 0x3), "profiles"),
        (Box::new(|s| s.allow = false), "direction or action"),
        (Box::new(|s| s.inbound = false), "direction or action"),
    ] {
        let line = only_failure(|m| change(&mut m.rule_settings), "rule");
        assert!(line.contains(what), "{line}");
    }
    let mut f = installed();
    (
        f.machine.rule_settings.profiles,
        f.machine.rule_settings.service,
    ) = (0x7, "JDVD".into());
    assert_eq!(failing(&check(&mut f)), Vec::<&String>::new());
}

/// A service without an unrestricted SID type fails, which the firewall rule needs to match it.
#[test]
fn a_service_without_its_sid_type_fails() {
    let line = only_failure(|m| m.service_sid = false, "service");
    assert!(line.contains("SID type"), "{line}");
}

#[test]
fn a_deleted_or_disabled_rule_fails_naming_the_rule() {
    only_failure(|m| m.rule = None, "rule");
    only_failure(|m| m.rule.as_mut().unwrap().enabled = false, "rule");
}

/// The firewall reads a narrowed scope back canonical and maybe re-ordered: that passes; another scope fails (#1530).
#[test]
fn a_narrowed_scope_read_back_in_another_form_passes() {
    let mut f = installed_with("192.0.2.7/32, 2001:DB8:0:0::1, 198.51.100.0/24");
    let read_back = ["198.51.100.0/24", "2001:db8::1", "192.0.2.7"]
        .map(str::to_owned)
        .to_vec();
    f.machine.rule.as_mut().unwrap().scope = Scope::List(read_back);
    assert_eq!(failing(&check(&mut f)), Vec::<&String>::new());
    only_failure(
        |m| m.rule.as_mut().unwrap().scope = Scope::List(vec!["192.0.2.8".into()]),
        "rule",
    );
}

/// An install given host bits in a prefix records the masked form, which is what the firewall reads back.
#[test]
fn a_prefix_given_with_host_bits_passes_when_read_back_masked() {
    let mut f = installed_with("198.51.100.7/24");
    f.machine.rule.as_mut().unwrap().scope = Scope::List(vec!["198.51.100.0/24".into()]);
    assert_eq!(failing(&check(&mut f)), Vec::<&String>::new());
}

#[test]
fn a_changed_recovery_action_fails_naming_the_service() {
    let d = Duration::from_secs(2);
    let set = |m: &mut Machine| {
        m.recovery = Some(Recovery {
            delays: [d, d, d],
            ..RECOVERY
        })
    };
    assert!(only_failure(set, "service").contains("recovery"));
}

#[test]
fn a_directory_with_a_users_write_entry_fails_naming_it() {
    let users = Writer {
        principal: Principal::Other(USERS.into()),
        inherit_only: false,
    };
    let add = |m: &mut Machine| {
        m.entries
            .get_mut(DATA)
            .unwrap()
            .security
            .writers
            .push(users)
    };
    let line = only_failure(add, "data-dir");
    assert!(line.contains(USERS) && line.contains(DATA), "{line}");
}

#[test]
fn a_wrong_openh264_hash_fails_naming_it() {
    let swap = |m: &mut Machine| m.file(&at(DIR, "openh264.dll"), &"0".repeat(64), admin_only());
    only_failure(swap, "openh264");
}

/// The uninstaller's lines, from the fake after the uninstall's run, for the manifest as it was before.
fn uninstall(f: &mut Fake, purge: bool) -> (Outcome, Vec<String>) {
    let before = manifest(f);
    let mut m = before.clone();
    let seen = plan::vdd_now(f, &m).expect("the virtual display's facts");
    let steps = plan::uninstall(&m, purge, PF, PD, seen.as_ref()).unwrap();
    let out = plan::run(&steps, f, &mut m);
    (out, plan::clean(&before, purge, f))
}

#[test]
#[rustfmt::skip]
fn after_the_uninstall_every_line_passes() {
    for purge in [false, true] {
        let (out, lines) = uninstall(&mut installed(), purge);
        assert_eq!((out, failing(&lines)), (Outcome::Done, Vec::<&String>::new()), "purge {purge}");
        assert!(lines.iter().all(|l| l.starts_with("SELFTEST uninstall-clean PASS ")), "{lines:#?}");
        assert!(lines.iter().any(|l| l.contains(&at(DIR, "jdvd.exe"))) && lines.iter().any(|l| l.contains(DATA)), "{lines:#?}");
    }
}

#[test]
#[rustfmt::skip]
fn a_file_left_behind_fails_naming_it() {
    let (mut f, exe) = (installed(), at(DIR, "jdvd.exe"));
    f.machine.locked.insert(exe.clone());
    let (out, lines) = uninstall(&mut f, false);
    assert_eq!(out, Outcome::Restart);
    let bad = failing(&lines);
    assert!(bad.iter().any(|l| l.starts_with("SELFTEST uninstall-clean FAIL ") && l.ends_with(&exe)), "{lines:#?}");
    // Only the file and the directory holding it are left.
    assert!(bad.iter().all(|l| l.ends_with(&exe) || l.ends_with(DIR)), "{lines:#?}");
}

const OTHER_INF: &str = r"C:\Windows\System32\DriverStore\FileRepository\other.inf_amd64\other.inf";
#[rustfmt::skip]
fn trusted() -> Fake { install_on(Machine::clean(), "Any", Some(true)) }
#[rustfmt::skip]
fn pretrusted() -> Machine { let mut m = Machine::clean(); m.trusted_publisher.insert(SIGNER_THUMBPRINT.into()); m }

/// After `trust`, only PASS, a line for each item, the service's with the display mode; after Off
/// the choice alone, `trust=present` for a pinned certificate the installer didn't add, and no device enumeration.
#[test]
#[rustfmt::skip]
fn check_prints_the_virtual_displays_lines_after_trust_and_the_choice_after_off() {
    for (m, how) in [(Machine::clean(), "added"), (pretrusted(), "found")] {
        let lines = check(&mut install_on(m, "Any", Some(true)));
        assert!(failing(&lines).is_empty() && lines.contains(&"SELFTEST install-vdd PASS trust".to_owned()), "{lines:#?}");
        for item in ["service", "vdd-device", "vdd-package", "vdd-cert", "vdd-dir", "vdd-settings"] { assert!(lines.iter().any(|l| l.starts_with(&format!("SELFTEST install-{item} PASS "))), "{item}: {lines:#?}"); }
        assert!(lines.iter().any(|l| l.contains("install-vdd-cert") && l.ends_with(how)), "{lines:#?}");
    }
    for (m, want) in [(Machine::clean(), "absent"), (pretrusted(), "present")] {
        let mut f = install_on(m, "Any", None);
        let vdd: Vec<String> = check(&mut f).into_iter().filter(|l| l.contains("install-vdd")).collect();
        assert_eq!(vdd, [format!("SELFTEST install-vdd PASS off trust={want}")]);
        assert!(!f.log.iter().any(|c| matches!(c, Call::Observe("vdd", _))), "{:?}", f.log);
    }
}

/// Each virtual display item that isn't as installed fails its own line alone; so does a service without the mode.
#[test]
#[rustfmt::skip]
fn a_virtual_display_item_not_as_installed_fails_naming_it() {
    type Change = fn(&mut Machine);
    let cases: [(Change, &str); 7] = [
        (|m| m.devices[1].problem = 43, "vdd-device"), (|m| m.devices.truncate(1), "vdd-device"), (|m| m.packages.clear(), "vdd-package"),
        (|m| m.trusted_publisher.clear(), "vdd-cert"), (|m| m.reparse(SETTINGS_DIR), "vdd-dir"), (|m| m.file(SETTINGS_FILE, "other", admin_only()), "vdd-settings"),
        (|m| m.service.as_mut().unwrap().command_line = args::command_line(DIR, DATA, &["--max-fps".into(), "30".into()]), "service"),
    ];
    for (change, item) in cases {
        let mut f = trusted();
        change(&mut f.machine);
        let lines = check(&mut f);
        assert_eq!(failing(&lines).iter().map(|l| l.split(' ').nth(1).unwrap()).collect::<Vec<_>>(), [format!("install-{item}")], "{lines:#?}");
    }
}

/// #1712: under Off, a record a removal left passes while the machine doesn't show its item as the virtual display's
/// and fails once it does; a `found` certificate is the choice line's `trust=present`.
#[test]
#[rustfmt::skip]
fn a_record_left_under_off_fails_only_while_its_item_is_there() {
    let mut f = install_on(pretrusted(), "Any", None);
    let mut m = manifest(&f);
    m.records.extend([Record::VddCert { thumbprint: SIGNER_THUMBPRINT.into(), added: false }, Record::VddDevice(r"ROOT\DISPLAY\0000".into()),
                      Record::VddPackage("oem0.inf".into()), Record::VddDir(SETTINGS_DIR.into())]);
    f.machine.file(&at(DIR, "setup-manifest.txt"), &m.to_text().unwrap(), admin_only());
    f.machine.packages.insert("oem0.inf".into(), OTHER_INF.into());
    let lines = check(&mut f);
    assert!(failing(&lines).is_empty() && lines.contains(&"SELFTEST install-vdd PASS off trust=present".to_owned()), "{lines:#?}");
    assert_eq!(lines.iter().filter(|l| l.contains("install-vdd-")).count(), 3, "{lines:#?}");
    f.machine.adapter(r"ROOT\DISPLAY\0000", "", "", &[r"root\mttvdd"]);
    f.machine.packages.insert("oem0.inf".into(), STORE_LOCATION.into());
    f.machine.dir(SETTINGS_DIR, admin_only());
    let lines = check(&mut f);
    assert_eq!(failing(&lines).iter().map(|l| l.split(' ').nth(1).unwrap()).collect::<Vec<_>>(), ["install-vdd-device", "install-vdd-package", "install-vdd-dir"], "{lines:#?}");
}

/// An `uninstall-clean` line for each recorded item. A `found` certificate survives and passes. A
/// device that isn't `Root\MttVDD`'s, a package that isn't `mttvdd.inf`'s and a folder made a reparse point are left
/// (#1712), the folder's line FAIL.
#[test]
#[rustfmt::skip]
fn the_uninstallers_lines_name_each_virtual_display_item() {
    let (out, lines) = uninstall(&mut trusted(), true);
    assert_eq!((out, failing(&lines)), (Outcome::Done, Vec::<&String>::new()));
    for item in [r"vdd-device ROOT\DISPLAY\0000", "vdd-package oem0.inf", "vdd-dir", "vdd-file", "vdd-cert"] { assert!(lines.iter().any(|l| l.starts_with(&format!("SELFTEST uninstall-clean PASS {item}"))), "{item}: {lines:#?}"); }
    let mut f = install_on(pretrusted(), "Any", Some(true));
    let (_, lines) = uninstall(&mut f, true);
    assert!(failing(&lines).is_empty() && lines.iter().any(|l| l.contains("vdd-cert") && l.contains("found")), "{lines:#?}");
    assert!(f.machine.trusted_publisher.contains(SIGNER_THUMBPRINT));
    let mut f = trusted();
    f.machine.reparse(SETTINGS_DIR);
    f.machine.devices[1].adapter.hardware_ids = vec![r"Root\OtherVendor".into()];
    f.machine.packages.insert("oem0.inf".into(), OTHER_INF.into());
    let (devices, packages) = (f.machine.devices.clone(), f.machine.packages.clone());
    let (out, lines) = uninstall(&mut f, true);
    let bad = failing(&lines);
    assert!(out == Outcome::Done && bad.len() == 2 && bad.iter().all(|l| l.contains(SETTINGS_DIR)) && bad[0].contains("reparse point"), "{lines:#?}");
    assert_eq!((&f.machine.devices, &f.machine.packages, f.machine.is_dir(SETTINGS_DIR), f.machine.is_dir(DIR)), (&devices, &packages, true, false));
    assert!(f.machine.trusted_publisher.is_empty(), "the certificate's removal and the uninstall's list went on");
}
