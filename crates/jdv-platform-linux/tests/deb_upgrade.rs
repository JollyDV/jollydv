//! The container upgrade test from jdv to jollydv. `test-upgrade.sh` itself needs the systemd container and real
//! packages; here it gets `bash -n`, a check that it reports every check of `CHECKS`, its argument handling, and
//! each scenario's route, against fake package tools on `PATH`.
#![cfg(unix)]

mod common;

use common::{TempDir, deb_dir, fake_path, fake_tool};
use std::fs;
use std::process::Command;

/// The upgrade checks, as `test-upgrade.sh` names them in its `UPGRADE <scenario> <check>` lines.
const CHECKS: &[&str] = &[
    "1-packages",
    "2-admin-changes",
    "3-answer",
    "4-codec",
    "5-enablement",
    "6-listen",
    "7-sign-in",
    "tls",
    "listen",
    "restart-held",
    "restart-done",
    "stays-stopped",
    "removed",
    "warning",
    "restarted",
    "purge-jdv",
    "purge-jollydv",
];

fn script() -> String {
    fs::read_to_string(deb_dir().join("test-upgrade.sh")).unwrap()
}

#[test]
fn the_script_parses() {
    let out = Command::new("bash")
        .arg("-n")
        .arg(deb_dir().join("test-upgrade.sh"))
        .output()
        .unwrap();
    assert!(out.status.success(), "bash -n test-upgrade.sh: {out:?}");
}

#[test]
fn every_upgrade_check_is_reported() {
    let text = script();
    for check in CHECKS {
        assert!(
            text.contains(&format!("report {check} ")),
            "test-upgrade.sh never reports {check}"
        );
    }
    // Every upgrade command keeps the admin's conffiles without a prompt
    assert!(text.contains("Dpkg::Options::=--force-confold"), "{text}");
}

#[test]
fn an_unknown_scenario_or_a_missing_argument_exits_2_before_any_package_call() {
    for args in [
        &["old.deb", "new.deb", "trans.deb", "data", "bogus"][..],
        &["old.deb", "new.deb", "trans.deb", "data"][..],
    ] {
        let t = TempDir::new();
        for tool in ["apt-get", "dpkg", "dpkg-deb", "debconf-set-selections"] {
            fake_tool(&t, tool, "");
        }
        let out = Command::new("bash")
            .arg(deb_dir().join("test-upgrade.sh"))
            .args(args)
            .current_dir(t.path())
            .env("PATH", fake_path(&t))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("usage"), "{args:?}: {stderr}");
        let log = fs::read_to_string(t.path().join("calls.log")).unwrap_or_default();
        assert!(log.is_empty(), "{args:?} called:\n{log}");
    }
}

/// Sources `test-upgrade.sh` (which then only defines its functions) and replaces every `check_*` but those in
/// `$keep`, and every step that touches the machine beyond the package tools and `systemctl`, then runs the body.
const STUBS: &str = r#"
source "$1"
for f in $(compgen -A function check_); do
    case " $keep " in *" $f "*) ;; *) eval "$f() { :; }" ;; esac
done
admin_changes() { :; }
sign_in() { :; }
case " $keep " in *" live_session "*) ;; *) live_session() { :; } ;; esac
ready() { :; }
"#;

/// Fake `dpkg`, `apt-get`, `dpkg-query`, `debconf-set-selections` (which logs its stdin too) and `systemctl`.
fn fakes(t: &TempDir, apt_body: &str) {
    let log = t.path().join("calls.log");
    fake_tool(
        t,
        "debconf-set-selections",
        &format!("cat >> '{}'", log.display()),
    );
    fake_tool(t, "apt-get", apt_body);
    fake_tool(t, "dpkg-query", "printf 'rc '");
    for tool in ["dpkg", "systemctl"] {
        fake_tool(t, tool, "");
    }
}

/// Runs `body` after [`STUBS`], keeping the checks named in `keep`; returns stdout, the call log and the status.
fn run(t: &TempDir, keep: &str, body: &str) -> (String, String, Option<i32>) {
    let out = Command::new("bash")
        .arg("-c")
        .arg(format!("keep='{keep}'\n{STUBS}\n{body}"))
        .arg("test-upgrade")
        .arg(deb_dir().join("test-upgrade.sh"))
        .current_dir(t.path())
        .env("PATH", fake_path(t))
        .env("TMPDIR", t.path())
        .output()
        .unwrap();
    let log = fs::read_to_string(t.path().join("calls.log")).unwrap_or_default();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    (stdout, log, out.status.code())
}

/// The calls each scenario makes, in order, with OLD, NEW and TRANS in `d`.
fn route(scenario: &str, d: &str) -> String {
    let old = |answer| {
        format!(
            "debconf-set-selections \njdv jdv/openh264 boolean {answer}\napt-get update -q\n\
             apt-get install -y -q {d}/OLD\n"
        )
    };
    let confold = "-o Dpkg::Options::=--force-confold";
    match scenario {
        "both" => old("true") + &format!("apt-get install -y -q {confold} {d}/NEW {d}/TRANS\n"),
        "jollydv-first" => {
            old("true") + &format!("dpkg --force-confold --auto-deconfigure -i {d}/NEW {d}/TRANS\n")
        }
        "transitional-first" => {
            old("false")
                + &format!(
                    "systemctl disable --now jdvd.service\nsystemctl is-enabled jdvd.service\n\
                     dpkg --force-confold -i {d}/TRANS {d}/NEW\nsystemctl start jdvd.service\n"
                )
        }
        "alone" => {
            old("true")
                + &format!(
                    "apt-get install -y -q -o Dpkg::Use-Pty=0 {confold} {d}/NEW\n\
                     apt-get install -y -q {confold} {d}/TRANS\n"
                )
        }
        _ => unreachable!(),
    }
}

const SCENARIOS: [&str; 4] = ["both", "jollydv-first", "transitional-first", "alone"];

#[test]
fn each_scenario_makes_the_tables_install_and_upgrade_calls_in_order() {
    for scenario in SCENARIOS {
        let t = TempDir::new();
        fakes(&t, "");
        let d = fs::canonicalize(t.path()).unwrap();
        let (stdout, log, code) = run(&t, "", &format!("main OLD NEW TRANS DATA {scenario}"));
        assert_eq!(code, Some(0), "{scenario}: {stdout}");
        assert_eq!(log, route(scenario, &d.display().to_string()), "{scenario}");
        assert!(
            stdout.contains(&format!("UPGRADE {scenario} purge-jollydv PASS")),
            "{scenario}: {stdout}"
        );
    }
}

/// The `listen` check: the unit serves loopback only, a jdvd started since the upgrade began logged the line on
/// `--listen`, and the admin's options are still in the defaults file.
#[test]
fn the_listen_check_wants_loopback_only_the_journals_line_and_the_admins_options() {
    let check = |listen: &str, journal: &str, kept: &str| {
        let t = TempDir::new();
        fakes(&t, "");
        fake_tool(&t, "jdv", "");
        fake_tool(&t, "ss", &format!("echo 'LISTEN 0 128 {listen} 0.0.0.0:*'"));
        fake_tool(
            &t,
            "journalctl",
            &format!("echo 'INFO jdv::net: {journal}'"),
        );
        let body = format!(
            "defaults=$PWD/jdvd; echo {kept} >jdvd; since='the upgrade'\ncheck_loopback; echo \"$?:$why\""
        );
        let (stdout, log, _) = run(&t, "check_loopback", &body);
        let journal = "journalctl -u jdvd.service --since the upgrade --no-pager -o cat\n";
        assert!(log.contains(journal) || !listen.starts_with("127"), "{log}");
        stdout
    };
    let line = "every listen address is loopback: --listen ADDR:PORT accepts remote connections";
    let v4 = "127.0.0.1:8443";
    assert_eq!(check(v4, line, "\"$opts\""), "0:\n");
    let why = "8443 listens on 0.0.0.0:8443, not on loopback only";
    assert_eq!(
        check("0.0.0.0:8443", line, "\"$opts\""),
        format!("1:{why}\n")
    );
    let why = "the journal doesn't say that --listen accepts remote connections";
    assert_eq!(check(v4, "listening", "\"$opts\""), format!("1:{why}\n"));
    assert!(check(v4, line, "JDVD_OPTS=").starts_with("1:the admin's JDVD_OPTS is gone from "));
}

/// Each scenario reports `listen` once the upgraded jdvd runs (in `both`, after the held restart is made), from
/// the time its upgrade began.
#[test]
fn each_scenario_reports_listen_after_the_upgrades_restart() {
    for scenario in SCENARIOS {
        let t = TempDir::new();
        fakes(&t, "");
        let body = format!(
            "check_loopback() {{ [ -n \"$since\" ] || fail 'no time'; }}\nmain OLD NEW TRANS DATA {scenario}"
        );
        let (stdout, _, _) = run(&t, "check_loopback", &body);
        let at = |check: &str| stdout.find(&format!("UPGRADE {scenario} {check} PASS"));
        let (listen, purge) = (at("listen"), at("purge-jdv"));
        assert!(
            listen.is_some() && at("tls") < listen && listen < purge,
            "{stdout}"
        );
        assert!(at("restart-done") < listen, "{stdout}");
    }
}

#[test]
fn stop_unit_passes_when_systemctl_reports_the_unit_disabled() {
    // After `disable --now`, `systemctl is-enabled` prints `disabled` and exits 1. The step
    // records that state; it must not take the status as its own, or transitional-first stops at stop-unit.
    let t = TempDir::new();
    fakes(&t, "");
    fake_tool(
        &t,
        "systemctl",
        "case $1 in is-enabled) echo disabled; exit 1 ;; esac",
    );
    let (stdout, _, _) = run(&t, "", "main OLD NEW TRANS DATA transitional-first");
    assert!(
        stdout.contains("UPGRADE transitional-first stop-unit PASS"),
        "{stdout}"
    );
}

#[test]
fn all_runs_the_four_scenarios_in_turn_and_stops_at_the_first_failed_purge() {
    let t = TempDir::new();
    fakes(&t, "");
    let d = fs::canonicalize(t.path()).unwrap().display().to_string();
    let (stdout, log, code) = run(&t, "", "main OLD NEW TRANS DATA all");
    assert_eq!(code, Some(0), "{stdout}");
    assert_eq!(log, SCENARIOS.map(|s| route(s, &d)).concat());

    let t = TempDir::new();
    fakes(&t, "");
    let d = fs::canonicalize(t.path()).unwrap().display().to_string();
    let body = "check_purge_jdv() { [ \"$scenario\" != jollydv-first ] || fail 'stub'; }\n\
                main OLD NEW TRANS DATA all";
    let (stdout, log, code) = run(&t, "", body);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(
        stdout.contains("UPGRADE jollydv-first purge-jdv FAIL stub"),
        "{stdout}"
    );
    assert_eq!(log, route("both", &d) + &route("jollydv-first", &d));
}

/// By default apt-get runs dpkg on a pty and copies everything the maintainer
/// scripts print, stderr included, to its own stdout. This fake apt-get does the same, unless it is given
/// `-o Dpkg::Use-Pty=0`, when the postinst's stderr is apt-get's stderr.
#[test]
fn alone_finds_the_removal_warning_on_stderr_where_apt_get_puts_it() {
    let warning = "jollydv: the jdv package was removed rather than upgraded. Do not purge it";
    let apt = format!(
        "case \"$*\" in 'install '*/NEW) ;; *) exit 0 ;; esac\n\
         case \"$*\" in *Dpkg::Use-Pty=0*) echo '{warning}' >&2 ;; *) echo '{warning}' ;; esac"
    );
    let t = TempDir::new();
    fakes(&t, &apt);
    let keep = "check_removed check_warning";
    let (stdout, _, code) = run(&t, keep, "main OLD NEW TRANS DATA alone");
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.contains("UPGRADE alone removed PASS"), "{stdout}");
    assert!(stdout.contains("UPGRADE alone warning PASS"), "{stdout}");

    // a postinst that prints no warning, or prints it on stdout, fails the check
    for apt in [
        String::new(),
        format!("case \"$*\" in 'install '*/NEW) echo '{warning}' ;; esac"),
    ] {
        let t = TempDir::new();
        fakes(&t, &apt);
        let (stdout, _, code) = run(&t, keep, "main OLD NEW TRANS DATA alone");
        assert_eq!(code, Some(1), "{apt}: {stdout}");
        assert!(
            stdout.contains("UPGRADE alone warning FAIL"),
            "{apt}: {stdout}"
        );
    }
}

/// #1783: `/login` only returns a token; a session exists once a client sent `session_select`.
#[test]
fn attach_is_test_installs_attach_byte_for_byte() {
    let function = |text: &str| {
        let start = text.find("\nattach() {\n").expect("no attach") + 1;
        let end = start + text[start..].find("\n}\n").unwrap() + 3;
        text[start..end].to_string()
    };
    let install = fs::read_to_string(deb_dir().join("test-install.sh")).unwrap();
    assert_eq!(function(&script()), function(&install));
}

/// Runs `live_session` with fakes; `jdv session list` prints `list`. Returns the call log, stdout and status.
fn live(list: &str) -> (String, String, Option<i32>) {
    let t = TempDir::new();
    for tool in ["systemctl", "python3", "useradd", "usermod"] {
        fake_tool(&t, tool, "");
    }
    // Reads its stdin, as the real one does: under pipefail, `echo … | chpasswd` fails when echo gets SIGPIPE.
    fake_tool(&t, "chpasswd", "cat >/dev/null");
    fake_tool(
        &t,
        "curl",
        "out=$3; printf '{\"token\":\"x\"}' > \"$out\"; printf 200",
    );
    fake_tool(&t, "jdv", &format!("printf '{list}'"));
    let (stdout, log, code) = run(
        &t,
        "live_session",
        "live_session; r=$?; echo \"why=$why\"; exit $r",
    );
    (log, stdout, code)
}

#[test]
fn live_session_starts_logind_first_and_attaches_after_the_sign_in() {
    let (log, stdout, code) = live("ID\\tUSER\\tKIND\\tATTACHED\\n1\\tjdvupgrade\\tx11\\tyes\\n");
    assert_eq!(code, Some(0), "{stdout}\n{log}");
    let calls: Vec<&str> = log.lines().map(|l| l.split(' ').next().unwrap()).collect();
    assert_eq!(
        calls,
        [
            "systemctl",
            "useradd",
            "chpasswd",
            "usermod",
            "curl",
            "python3",
            "usermod",
            "jdv"
        ],
        "{log}"
    );
    assert!(
        log.starts_with("systemctl start systemd-logind.service"),
        "{log}"
    );
    assert!(log.contains("useradd -m "), "{log}");
}

#[test]
fn live_session_fails_with_no_session_when_the_list_is_empty() {
    let (log, stdout, code) = live("ID\\tUSER\\tKIND\\tATTACHED\\n");
    assert_eq!(code, Some(1), "{stdout}\n{log}");
    assert!(stdout.contains("why=no session"), "{stdout}");
}

/// `run-upgrade-test.sh` against a fake `docker` on `PATH` that logs its arguments.
const FAKE_DOCKER: &str = r#"case "$1" in
run) echo fakecid ;;
exec) case "$*" in
    *is-system-running*) echo running ;;
    *test-upgrade.sh*) echo "UPGRADE both 1-packages PASS"; exit "${FAKE_STATUS:-0}" ;;
    esac ;;
esac"#;

fn drive(args: &[&str], status: &str) -> (std::process::Output, String) {
    let t = TempDir::new();
    fake_tool(&t, "docker", FAKE_DOCKER);
    for f in ["old.deb", "new.deb", "trans.deb"] {
        fs::write(t.path().join(f), "stub").unwrap();
    }
    let mut cmd = Command::new("bash");
    cmd.arg(deb_dir().join("run-upgrade-test.sh"));
    for a in args {
        if a.ends_with(".deb") {
            cmd.arg(t.path().join(a));
        } else {
            cmd.arg(a);
        }
    }
    let out = cmd
        .env("PATH", fake_path(&t))
        .env("FAKE_STATUS", status)
        .output()
        .unwrap();
    let log = fs::read_to_string(t.path().join("calls.log")).unwrap_or_default();
    (out, log)
}

#[test]
fn the_driver_starts_the_container_copies_the_files_and_runs_the_test() {
    let (out, log) = drive(&["old.deb", "new.deb", "trans.deb", "alone"], "0");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let first = log.lines().next().unwrap();
    assert!(
        first.starts_with(
            "docker run -d --privileged --cgroupns=host --tmpfs /run --tmpfs /run/lock ubuntu:24.04 "
        ) && first.ends_with("exec /sbin/init"),
        "{first}"
    );
    for want in [
        "old.deb fakecid:/tmp/jdv-upgrade/old.deb",
        "new.deb fakecid:/tmp/jdv-upgrade/new.deb",
        "trans.deb fakecid:/tmp/jdv-upgrade/trans.deb",
        "/test-upgrade.sh fakecid:/tmp/jdv-upgrade/test-upgrade.sh",
    ] {
        assert!(log.contains(want), "no {want:?} in:\n{log}");
    }
    let deps = log
        .lines()
        .position(|l| l.contains("apt-get satisfy") && l.contains("rm -f /usr/sbin/policy-rc.d"));
    let test = log.lines().position(|l| l.contains("test-upgrade.sh /tmp"));
    assert!(deps.is_some() && deps < test, "{log}");
    assert!(
        log.contains(
            "docker exec fakecid bash /tmp/jdv-upgrade/test-upgrade.sh /tmp/jdv-upgrade/old.deb \
             /tmp/jdv-upgrade/new.deb /tmp/jdv-upgrade/trans.deb /tmp/jdv-upgrade/data alone"
        ),
        "{log}"
    );
    let (_, log) = drive(&["old.deb", "new.deb", "trans.deb"], "0");
    assert!(log.contains("/tmp/jdv-upgrade/data all"), "{log}");
}

#[test]
fn the_driver_passes_the_status_through_and_removes_the_container_last() {
    for status in ["0", "1", "3"] {
        let (out, log) = drive(&["old.deb", "new.deb", "trans.deb"], status);
        assert_eq!(out.status.code(), Some(status.parse().unwrap()), "{out:?}");
        assert_eq!(log.lines().last(), Some("docker rm -f fakecid"), "{log}");
    }
}

#[test]
fn the_driver_exits_2_on_a_missing_argument_before_calling_docker() {
    for args in [&[][..], &["old.deb", "new.deb"][..]] {
        let (out, log) = drive(args, "0");
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("usage"));
        assert!(log.is_empty(), "{log}");
    }
}
