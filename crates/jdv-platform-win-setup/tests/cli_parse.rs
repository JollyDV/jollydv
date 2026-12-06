//! The command parser.

use jdv_platform_win_setup::cli::{Command, USAGE_EXIT_CODE, UsageError, parse};

fn p(args: &[&str]) -> Result<Command, UsageError> {
    parse(args.iter().map(|s| s.to_string()))
}

fn refused(args: &[&str], names: &str) {
    let e = p(args).expect_err("must be refused");
    assert!(e.to_string().contains(names), "{e} should name {names}");
}

#[test]
fn exit_code_is_two() {
    assert_eq!(USAGE_EXIT_CODE, 2);
}

#[test]
fn install_minimal_and_full() {
    assert_eq!(
        p(&["install", "--source", r"C:\s"]).unwrap(),
        Command::Install {
            source: r"C:\s".into(),
            openh264: None,
            virtual_display: None,
            remote_address: None,
            jdvd_args: None,
            self_signed_ok: false,
            yes: false,
        }
    );
    assert_eq!(
        p(&[
            "install",
            "--yes",
            "--self-signed-ok",
            "--jdvd-args",
            "--max-fps 30",
            "--remote-address",
            "198.51.100.0/24,any",
            "--openh264",
            "no",
            "--source",
            "D",
        ])
        .unwrap(),
        Command::Install {
            source: "D".into(),
            openh264: Some(false),
            virtual_display: None,
            remote_address: Some("198.51.100.0/24,any".into()),
            jdvd_args: Some("--max-fps 30".into()),
            self_signed_ok: true,
            yes: true,
        }
    );
    assert!(matches!(
        p(&["install", "--source", "D", "--openh264", "yes"]).unwrap(),
        Command::Install {
            openh264: Some(true),
            ..
        }
    ));
}

/// `--virtual-display trust|off`, in lower case as `install.ps1` passes it, on `install` alone.
#[test]
#[rustfmt::skip]
fn virtual_display_takes_trust_or_off() {
    let with = |v: &'static str| ["install", "--source", "D", "--virtual-display", v];
    let choice = |v| match p(&with(v)) { Ok(Command::Install { virtual_display, .. }) => virtual_display, other => panic!("{other:?}") };
    assert_eq!((choice("trust"), choice("off")), (Some(true), Some(false)));
    refused(&with("maybe"), "--virtual-display takes trust or off, not \"maybe\"");
    refused(&with("Trust"), "Trust");
    refused(&with("trust")[..4], "--virtual-display needs a value");
    refused(&[&with("off")[..], &with("off")[3..]].concat(), "--virtual-display given more than once");
    refused(&["uninstall", "--manifest", "M", "--virtual-display", "off"], "--virtual-display");
}

#[test]
fn uninstall_flags() {
    assert_eq!(
        p(&["uninstall", "--manifest", "M"]).unwrap(),
        Command::Uninstall {
            manifest: "M".into(),
            purge: false,
            yes: false
        }
    );
    assert_eq!(
        p(&["uninstall", "--purge", "--yes", "--manifest", "M"]).unwrap(),
        Command::Uninstall {
            manifest: "M".into(),
            purge: true,
            yes: true
        }
    );
}

#[test]
fn bare_commands() {
    assert_eq!(p(&["stage-uninstall"]).unwrap(), Command::StageUninstall);
    assert_eq!(p(&["openh264", "status"]).unwrap(), Command::Openh264Status);
    assert_eq!(p(&["check"]).unwrap(), Command::Check);
}

#[test]
fn refusals_name_the_problem() {
    refused(&[], "command");
    refused(&["frobnicate"], "frobnicate");
    refused(&["install", "--bogus"], "--bogus");
    refused(&["install", "--source", "D", "--source", "E"], "--source");
    refused(&["install", "--source"], "--source");
    refused(&["install", "--source", "D", "--yes", "--yes"], "--yes");
    let twice = [
        "install",
        "--source",
        "D",
        "--self-signed-ok",
        "--self-signed-ok",
    ];
    refused(&twice, "--self-signed-ok");
    refused(&["install"], "--source");
    refused(
        &["install", "--source", "D", "--openh264", "maybe"],
        "maybe",
    );
    refused(&["install", "--source", "D", "--openh264", "Yes"], "Yes");
    refused(&["install", "--source", "D", "stray"], "stray");
    refused(&["uninstall"], "--manifest");
    refused(
        &["uninstall", "--manifest", "M", "--source", "D"],
        "--source",
    );
    refused(
        &["uninstall", "--manifest", "M", "--purge", "--purge"],
        "--purge",
    );
    refused(&["stage-uninstall", "--yes"], "--yes");
    refused(&["check", "extra"], "extra");
    refused(&["openh264"], "status");
    refused(&["openh264", "install"], "install");
    refused(&["openh264", "status", "x"], "x");
}
