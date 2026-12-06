//! The `System` trait's steps as change-list lines: one line per change.

use jdv_platform_win_setup::args::Scope;
use jdv_platform_win_setup::system::remove_all;
use jdv_platform_win_setup::system::{Deleted, DirAccess, Step, SystemError, pnputil_exit};
use jdv_platform_win_setup::system::{ORPHAN_INF_CODES, is_orphan_inf, read_resized, vdd_dir_seen};
use jdv_platform_win_setup::system::{UNRELATED_INF_CODES, names_ours, skipped_inf};
use jdv_platform_win_setup::system::{is_agent, same_path};
use jdv_platform_win_setup::vdd::SIGNER_THUMBPRINT;
use std::cell::Cell;

/// One step of every variant, its paths under `src` (the `--source` folder) and `dir` (the install directory).
/// `variant` has no wildcard arm, so a new variant fails to compile until it is added here too.
#[rustfmt::skip]
fn one_of_each(src: &str, dir: &str) -> Vec<Step> {
    let p = |name: &str| format!(r"{dir}\{name}");
    let scope = Scope::List(vec!["2001:db8:1::/48".into(), "2001:db8::/32".into()]);
    vec![
        Step::CreateDir { path: p("web"), access: DirAccess::Install },
        Step::SetDirAccess { path: p("data"), access: DirAccess::Data },
        Step::WriteManifest { path: p("setup-manifest.txt") },
        Step::WriteFile { from: format!(r"{src}\jdvd.exe"), to: p("jdvd.exe") },
        Step::DeleteFile { path: p("old.exe") },
        Step::RemoveDir { path: p("web") },
        Step::RemoveTree { path: p("data") },
        Step::EnableOpenH264 { target: p("openh264.dll") },
        Step::CreateService { command_line: format!(r#""{dir}\jdvd.exe" --web-dir "{dir}\web""#) },
        Step::ReconfigureService { command_line: format!(r#""{dir}\jdvd.exe" --max-fps 30"#) },
        Step::StartService,
        Step::StopService,
        Step::DeleteService,
        Step::AddRule { program: p("jdvd.exe"), scope: Scope::Any },
        Step::UpdateRule { scope },
        Step::RemoveRule,
        Step::WriteUninstallKey { version: "0.2.0".into(), commit: "abc1234".into(), install_dir: dir.into() },
        Step::DeleteUninstallKey,
        Step::DeleteManifest { path: p("setup-manifest.txt") },
        Step::DeleteAtRestart { path: format!(r"{src}\jdv-setup.exe") },
        Step::AddTrust { catalog: p(r"vdd\mttvdd.cat"), thumbprint: SIGNER_THUMBPRINT.into() },
        Step::RemoveTrust { thumbprint: SIGNER_THUMBPRINT.into() },
        Step::CreateVddDir,
        Step::WriteVddSettings { from: p(r"vdd\vdd_settings.xml") },
        Step::CreateVddDevice { inf: p(r"vdd\MttVDD.inf") },
        Step::InstallVddPackage { inf: p(r"vdd\MttVDD.inf") },
        Step::RemoveVddDevice { instance_id: r"ROOT\DISPLAY\0000".into() },
        Step::DeleteVddPackage { name: "oem13.inf".into() },
        Step::RemoveVddSettings,
        Step::KeepManifest { path: p("setup-manifest.txt") },
        Step::SetServiceSid,
        Step::WriteKeptMarker { path: r"C:\ProgramData\JollyDV\setup-kept.txt".into() },
        Step::AdoptDataDir { path: r"C:\ProgramData\JollyDV".into() },
    ]
}

#[rustfmt::skip]
fn variant(step: &Step) -> usize {
    match step {
        Step::CreateDir { .. } => 0, Step::SetDirAccess { .. } => 1, Step::WriteManifest { .. } => 2,
        Step::WriteFile { .. } => 3, Step::DeleteFile { .. } => 4, Step::RemoveDir { .. } => 5,
        Step::RemoveTree { .. } => 6, Step::EnableOpenH264 { .. } => 7, Step::CreateService { .. } => 8,
        Step::ReconfigureService { .. } => 9, Step::StartService => 10, Step::StopService => 11,
        Step::DeleteService => 12, Step::AddRule { .. } => 13, Step::UpdateRule { .. } => 14,
        Step::RemoveRule => 15, Step::WriteUninstallKey { .. } => 16, Step::DeleteUninstallKey => 17,
        Step::DeleteManifest { .. } => 18, Step::DeleteAtRestart { .. } => 19,
        Step::AddTrust { .. } => 20, Step::RemoveTrust { .. } => 21, Step::CreateVddDir => 22,
        Step::WriteVddSettings { .. } => 23, Step::CreateVddDevice { .. } => 24, Step::InstallVddPackage { .. } => 25,
        Step::RemoveVddDevice { .. } => 26, Step::DeleteVddPackage { .. } => 27, Step::RemoveVddSettings => 28,
        Step::KeepManifest { .. } => 29, Step::SetServiceSid => 30, Step::WriteKeptMarker { .. } => 31,
        Step::AdoptDataDir { .. } => 32,
    }
}

const SRC: &str = r"C:\src";
const DIR: &str = r"C:\Program Files\JollyDV";

fn assert_one_line(line: &str) {
    assert!(!line.trim().is_empty(), "an empty line");
    assert!(!line.contains(['\r', '\n']), "more than one line: {line:?}");
}

#[test]
fn every_step_prints_one_non_empty_line() {
    let steps = one_of_each(SRC, DIR);
    let seen: Vec<usize> = steps.iter().map(variant).collect();
    assert_eq!(seen, (0..33).collect::<Vec<_>>());
    for step in &steps {
        assert_one_line(&step.to_string());
    }
}

/// Each virtual display step's line, in `one_of_each`'s order.
#[test]
fn each_virtual_display_step_prints_its_line() {
    let steps = one_of_each(SRC, DIR);
    let lines: Vec<String> = steps[20..30].iter().map(Step::to_string).collect();
    let (cert, vdd) = (SIGNER_THUMBPRINT, r"C:\Program Files\JollyDV\vdd");
    #[rustfmt::skip]
    let want = [
        format!(r"add certificate {cert}, the signer of {vdd}\mttvdd.cat, to LocalMachine\TrustedPublisher"),
        format!(r"remove certificate {cert} from LocalMachine\TrustedPublisher"),
        r"create directory C:\VirtualDisplayDriver (owner Administrators; SYSTEM and Administrators full, Users read and execute)".to_owned(),
        format!(r"write C:\VirtualDisplayDriver\vdd_settings.xml from {vdd}\vdd_settings.xml"),
        format!(r"create a device with hardware ID Root\MttVDD, of the class {vdd}\MttVDD.inf names"),
        format!(r"install driver package {vdd}\MttVDD.inf on Root\MttVDD and wait up to 60 s for the device to start"),
        r"remove device ROOT\DISPLAY\0000".to_owned(),
        "delete driver package oem13.inf from the driver store".to_owned(),
        r"delete C:\VirtualDisplayDriver\vdd_settings.xml, then remove directory C:\VirtualDisplayDriver once empty".to_owned(),
        r"keep the manifest C:\Program Files\JollyDV\setup-manifest.txt, with the virtual display's device and package recorded".to_owned(),
    ];
    assert_eq!(lines, want);
}

/// The kept-data marker's line says what it is for (#2049).
#[test]
fn the_kept_marker_step_says_what_it_is_for() {
    let line = one_of_each(SRC, DIR)[31].to_string();
    let want = r"write C:\ProgramData\JollyDV\setup-kept.txt, so that the next install can adopt the kept data directory";
    assert_eq!(line, want);
    let line = one_of_each(SRC, DIR)[32].to_string();
    let want = r"adopt directory C:\ProgramData\JollyDV, kept by an uninstall without -Purge, and set its access list again (owner Administrators; SYSTEM and Administrators full, nobody else)";
    assert_eq!(line, want);
}

/// The service SID's line names the rule whose service condition needs it.
#[test]
fn the_service_sid_step_names_the_rule_it_is_for() {
    let line = Step::SetServiceSid.to_string();
    assert_eq!(
        line,
        "set service jdvd's SID type to unrestricted, which firewall rule jollydv-tcp-8443-in matches"
    );
}

#[test]
fn a_path_holding_a_line_break_still_prints_one_line() {
    let step = Step::DeleteFile {
        path: "C:\\jdv\\a\r\nb".to_owned(),
    };
    assert_one_line(&step.to_string());
}

#[test]
fn steps_that_differ_in_a_path_print_differently() {
    let base = one_of_each(SRC, DIR);
    for other in [
        one_of_each(r"C:\src2", DIR),
        one_of_each(SRC, r"D:\Program Files\JollyDV"),
    ] {
        let mut differing = 0;
        for (a, b) in base.iter().zip(&other) {
            if a != b {
                differing += 1;
                assert_ne!(a.to_string(), b.to_string(), "{a:?}");
            }
        }
        assert!(differing > 0);
    }
}

/// The dotted quads in `text` that an IPv4 scan of the repository would report: four dot-separated runs of 1 to 3
/// digits, less the two it allows.
fn ipv4_hits(text: &str) -> Vec<String> {
    let mut hits = Vec::new();
    for token in text.split(|c: char| !c.is_ascii_digit() && c != '.') {
        let parts: Vec<&str> = token.split('.').collect();
        for quad in parts.windows(4) {
            let quad_ok = quad.iter().all(|p| (1..=3).contains(&p.len()));
            let hit = quad.join(".");
            if quad_ok && hit != "127.0.0.1" && hit != "0.0.0.0" {
                hits.push(hit);
            }
        }
    }
    hits
}

/// No fixture holds an IPv4 address other than the two such a scan allows.
#[test]
fn no_fixture_holds_an_ipv4_address_a_scan_would_report() {
    // A private-range fixture the check must report, built at run time so this file passes the same check.
    let rejected = ["10", "0", "0", "0"].join(".") + "/8";
    assert_eq!(ipv4_hits(&rejected), [rejected[..8].to_owned()]);
    assert!(ipv4_hits("127.0.0.1:8443 0.0.0.0 2001:db8::/32").is_empty());
    for (name, text) in [
        ("tests/system.rs", include_str!("system.rs")),
        ("src/system.rs", include_str!("../src/system.rs")),
    ] {
        assert_eq!(ipv4_hits(text), Vec::<String>::new(), "{name}");
    }
}

/// Every `System` method of `Win32System` is real, so no `unsupported` stub is left in `src/win/`, nor a `not built`
/// one, which the virtual display's methods once answered.
#[test]
fn no_win32_method_is_left_unsupported() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/win");
    for entry in std::fs::read_dir(&dir).expect("src/win") {
        let path = entry.expect("an entry").path();
        let text = std::fs::read_to_string(&path).expect("a source file");
        assert!(
            !text.contains("Unsupported")
                && !text.contains("unsupported(")
                && !text.contains("not built"),
            "{} keeps a stub",
            path.display()
        );
    }
}

/// A `pnputil.exe` removal that exits 0 is done, 3010 done at the next restart, and any other
/// code a failure naming the run and the code, in hex too: 259 and 1641, the tool's other documented values, as well.
#[test]
fn a_pnputil_exit_code_is_done_a_restart_or_a_failure_naming_it() {
    let run = r"pnputil.exe /remove-device ROOT\DISPLAY\0000";
    assert_eq!(pnputil_exit(run, 0), Ok(Deleted::Done));
    assert_eq!(pnputil_exit(run, 3010), Ok(Deleted::AtRestart));
    for (code, hex) in [(259, "0x00000103"), (0xE000_020B, "0xe000020b")] {
        let failed = SystemError(format!("{run}: exit code {code} ({hex})"));
        assert_eq!(pnputil_exit(run, code), Err(failed));
    }
    assert!(pnputil_exit(run, 1641).is_err() && pnputil_exit(run, 1).is_err());
}

/// A sized read is made again once (#1712), on `ERROR_INSUFFICIENT_BUFFER` (122) alone, with the size
/// the call reports when that is larger. The second result stands whatever it is, and a failure is its code.
#[test]
fn a_short_buffer_is_read_again_once_with_the_size_reported() {
    let script = |results: Vec<Result<&'static str, (u32, u32)>>| {
        let (mut results, mut sizes) = (results.into_iter(), Vec::new());
        let read = read_resized(260, |size| {
            sizes.push(size);
            results.next().unwrap()
        });
        (read, sizes)
    };
    assert_eq!(script(vec![Ok("fits")]), (Ok("fits"), vec![260]));
    let again = script(vec![Err((122, 300)), Ok("longer")]);
    assert_eq!(again, (Ok("longer"), vec![260, 300]));
    // Once: a second 122 is the failure, whatever size it reports.
    let twice = script(vec![Err((122, 300)), Err((122, 400))]);
    assert_eq!(twice, (Err(122), vec![260, 300]));
    let other = script(vec![Err((122, 300)), Err((13, 0))]);
    assert_eq!(other, (Err(13), vec![260, 300]));
    // No larger size reported, or another code: no second read.
    for first in [(122, 0), (122, 260), (13, 300), (5, 0)] {
        assert_eq!(script(vec![Err(first)]), (Err(first.0), vec![260]));
    }
}

/// `packages()` skips a published INF only on a code known to mark an orphan (#1712). Microsoft's page for
/// `SetupGetInfDriverStoreLocationW` names 122 alone, which is a short buffer and never an orphan. A real host gave 2
/// for an orphan copy, and that is the only one skipped on its code alone: 1168 is skipped only on the file's text
/// (the next test), and every other failure still fails the list.
#[test]
fn an_inf_is_skipped_only_on_the_code_the_box_gave_for_an_orphan() {
    assert_eq!(ORPHAN_INF_CODES, [2]);
    assert!(is_orphan_inf(2));
    for code in [0, 3, 5, 13, 122, 1168, 0xE000_0100] {
        assert!(!is_orphan_inf(code), "{code}");
    }
}

/// #2059: on a real host a published INF, `oem3.inf`, read 1168 (`ERROR_NOT_FOUND`), which Microsoft's page doesn't
/// name and no run has tied to an orphan. It is skipped only when its own text names neither the driver nor JollyDV,
/// in either encoding an INF may have; a text that names one, or a file that can't be read, still fails the list.
#[test]
fn an_inf_reading_1168_is_skipped_only_when_its_text_is_not_ours() {
    assert_eq!(UNRELATED_INF_CODES, [1168]);
    let utf16 = |t: &str| -> Vec<u8> {
        [0xFF, 0xFE]
            .into_iter()
            .chain(t.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    };
    let other = "[Version]\r\nProvider=%Oem%\r\n[Models]\r\n%nic%=nic, PCI\\VEN_1234&DEV_5678\r\n";
    for text in [other.as_bytes().to_vec(), utf16(other), Vec::new()] {
        assert!(!names_ours(&text));
        assert!(skipped_inf(1168, || Some(text.clone())).is_some());
    }
    let driver = "%MttVDD%=MttVDD_Install, Root\\MttVDD";
    for text in [driver, "root\\mttvdd", "MTTVDD.dll", "Provider=\"JollyDV\""] {
        assert!(
            names_ours(text.as_bytes()) && names_ours(&utf16(text)),
            "{text}"
        );
        assert!(
            skipped_inf(1168, || Some(text.as_bytes().to_vec())).is_none(),
            "{text}"
        );
        assert!(skipped_inf(1168, || Some(utf16(text))).is_none(), "{text}");
    }
    // An unreadable file might be the driver's: it stays a failure.
    assert!(skipped_inf(1168, || None).is_none());
    // 2 is an orphan, as measured, whatever its text; its text isn't read.
    assert!(skipped_inf(2, || panic!("read")).is_some());
    // Any other code fails the list, even with a text that isn't ours, and reads nothing.
    for code in [0, 3, 5, 13, 122, 0xE000_0100] {
        assert!(skipped_inf(code, || panic!("read")).is_none(), "{code}");
    }
}

/// Another program may add a rule with the same name; each is removed until `present` says
/// none is left, and the loop stops at the first "absent" (#1608).
#[test]
fn remove_all_stops_at_the_first_absent() {
    let left = Cell::new(3);
    let out = remove_all(
        || Ok(left.get() > 0),
        || {
            left.set(left.get() - 1);
            Ok(())
        },
    );
    assert_eq!((out, left.get()), (Ok(()), 0));
    let calls = Cell::new(0);
    assert_eq!(
        remove_all(
            || Ok(false),
            || {
                calls.set(1);
                Ok(())
            }
        ),
        Ok(())
    );
    assert_eq!(calls.get(), 0);
    // The 16th removal is the last one allowed: a rule gone after it is a success.
    let left = Cell::new(16);
    assert_eq!(
        remove_all(
            || Ok(left.get() > 0),
            || {
                left.set(left.get() - 1);
                Ok(())
            }
        ),
        Ok(())
    );
}

#[test]
fn remove_all_calls_remove_16_times_at_most_then_fails_naming_the_count() {
    let removed = Cell::new(0);
    let out = remove_all(
        || Ok(true),
        || {
            removed.set(removed.get() + 1);
            Ok(())
        },
    );
    assert_eq!(removed.get(), 16);
    assert!(out.unwrap_err().0.contains("16"));
}

#[test]
fn remove_all_passes_a_failing_present_or_remove_through() {
    let e = SystemError("INetFwRules::Item: access denied".into());
    assert_eq!(remove_all(|| Err(e.clone()), || Ok(())), Err(e.clone()));
    assert_eq!(remove_all(|| Ok(true), || Err(e.clone())), Err(e));
}

/// Only the install directory's agent is waited for or ended (#1542 item 3). An image that couldn't
/// be read (`None`: 122 for a path over 1,024 characters) is passed over, as is another directory's agent.
#[test]
fn only_the_install_directorys_agent_is_an_agent_and_an_unread_image_is_not() {
    let want = r"C:\Program Files\JollyDV\jdv-agent.exe";
    assert!(!is_agent(None, want));
    assert!(!is_agent(Some(r"C:\Users\u\Downloads\jdv-agent.exe"), want));
    assert!(is_agent(
        Some(r"c:\PROGRAM FILES\JOLLYdv\Jdv-Agent.EXE"),
        want
    ));
}

/// A path matches in another ASCII case only (#1588's note). U+212A (KELVIN SIGN) lowercases to `k`,
/// but NTFS keeps it a different name, so it must not match.
#[test]
fn a_path_folds_ascii_case_only() {
    assert!(same_path("JDV", "jdv"));
    assert!(!same_path("\u{212A}", "k"));
    assert!(!same_path("C:\\\u{212A}it", r"C:\kit"));
}

/// Access denied (5) on the open of `C:\VirtualDisplayDriver` reads as something there,
/// attributes unread, and the "run elevated" of its error goes no further. Nothing there, a read and any other
/// failure pass through.
#[test]
fn a_denied_open_of_the_settings_folder_reads_as_something_there() {
    let failed = |code: u32, what: &str| {
        let text = format!(r"CreateFileW C:\VirtualDisplayDriver: {what} ({code})");
        (code, SystemError(text))
    };
    assert_eq!(vdd_dir_seen(Ok(None)), Ok(None));
    assert_eq!(vdd_dir_seen(Ok(Some(0x410))), Ok(Some(0x410)));
    let denied = failed(5, "access denied: run elevated");
    assert_eq!(vdd_dir_seen(Err(denied)), Ok(Some(0)));
    for code in [0, 32, 87] {
        let (_, error) = failed(code, "error");
        assert_eq!(vdd_dir_seen(Err(failed(code, "error"))), Err(error));
    }
}
