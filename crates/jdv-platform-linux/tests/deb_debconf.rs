//! The debconf toggle for OpenH264 (default No; applied only with no session live): rewritten copies of
//! config, postinst and postrm run with a fake confmodule, a fake `jdv-openh264` and logging fakes.
#![cfg(unix)]

mod common;

use common::{TempDir, build_deb, deb_dir, fake_path, fake_tool, script_copy};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

const HEADER: &str = "ID\tUSER\tKIND\tATTACHED\n";
const OLD: &str = "0.1.0~git20261101000000.0123456";
const RESTART: &str = "deb-systemd-invoke restart jdvd.service";
const CISCO: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";
/// The question, and the one it is carried over from.
const NEW: &str = "jollydv/openh264";
const OLD_Q: &str = "jdv/openh264";

/// A test's world. Files in `t` steer the fakes: `q/<question>/` (a question: its `value` and a `seen` flag file;
/// absent, every call on it fails; `World::new` makes jollydv/openh264 at its default, unseen), `active`
/// (jdvd is active), `sessions` (what `jdv session list` prints; absent, it fails), `enable-fails`, and `fetched`
/// (the bytes the fake helper's `enable` writes to `lib/libopenh264.so`).
struct World {
    t: TempDir,
}

struct Run {
    stderr: String,
    calls: Vec<String>,
}

impl Run {
    fn called(&self, call: &str) -> bool {
        self.calls.iter().any(|c| c == call)
    }

    fn called_prefix(&self, prefix: &str) -> bool {
        self.calls.iter().any(|c| c.starts_with(prefix))
    }

    /// How many times the held-restart notice was printed.
    fn notices(&self) -> usize {
        self.stderr.matches("systemctl restart jdvd").count()
    }
}

impl World {
    fn new() -> World {
        let t = TempDir::new();
        let p = t.path().display().to_string();
        fs::create_dir_all(t.path().join("systemd")).unwrap();
        fs::create_dir_all(t.path().join("lib")).unwrap();
        for (name, body) in [
            (
                "systemctl",
                format!("[ $1 != is-active ] || [ -e {p}/active ]"),
            ),
            ("jdv", format!("[ -e {p}/sessions ] && cat {p}/sessions")),
            ("deb-systemd-helper", String::new()),
            ("deb-systemd-invoke", String::new()),
            ("systemd-tmpfiles", String::new()),
            ("update-alternatives", String::new()), // the terminal alternative
            // jdv-users exists, so postinst makes no group.
            ("getent", String::new()),
            ("groupadd", String::new()),
            ("groupdel", String::new()),
            // The helper, which postinst runs by its path (rewritten to this fake).
            (
                "jdv-openh264",
                format!(
                    "case $1 in\nenable) [ ! -e {p}/enable-fails ] || exit 1; cp {p}/fetched {p}/lib/libopenh264.so ;;\n\
                     disable) rm -f {p}/lib/libopenh264.so ;;\nesac"
                ),
            ),
        ] {
            fake_tool(&t, name, &body);
        }
        let log = format!("log() {{ echo \"$*\" >> {p}/calls.log; }}\n");
        let fns = "db_get() { log db_get \"$@\"; [ -e %T/q/$1/value ] || return 10; RET=$(cat %T/q/$1/value); }\n\
                   db_set() { log db_set \"$@\"; [ -d %T/q/$1 ] || return 10; printf %s \"$2\" > %T/q/$1/value; }\n\
                   db_fget() { log db_fget \"$@\"; [ -d %T/q/$1 ] || return 10; RET=false; \
                   [ ! -e %T/q/$1/$2 ] || RET=true; }\n\
                   db_fset() { log db_fset \"$@\"; [ -d %T/q/$1 ] || return 10; rm -f %T/q/$1/$2; \
                   [ \"$3\" != true ] || : > %T/q/$1/$2; }\n\
                   db_input() { log db_input \"$@\"; }\ndb_go() { log db_go; }\ndb_stop() { :; }\n\
                   db_purge() { log db_purge; }\n";
        fs::write(t.path().join("confmodule"), log + &fns.replace("%T", &p)).unwrap();
        let w = World { t };
        w.question(NEW, "false", false); // the templates' default, loaded before config runs
        w
    }

    /// Sets a question's value and seen flag.
    fn question(&self, name: &str, value: &str, seen: bool) {
        let d = self.path(&format!("q/{name}"));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("value"), value).unwrap();
        let _ = fs::remove_file(d.join("seen"));
        if seen {
            fs::write(d.join("seen"), "").unwrap();
        }
    }

    /// A question's value and seen flag.
    fn read(&self, name: &str) -> (String, bool) {
        let d = self.path(&format!("q/{name}"));
        let value = fs::read_to_string(d.join("value")).unwrap();
        (value, d.join("seen").exists())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.t.path().join(name)
    }

    fn set(&self, name: &str, text: Option<&str>) {
        let _ = fs::remove_file(self.path(name));
        if let Some(text) = text {
            fs::write(self.path(name), text).unwrap();
        }
    }

    fn target(&self) -> Option<String> {
        fs::read_to_string(self.path("lib/libopenh264.so")).ok()
    }

    /// Runs a rewritten copy of `script`, which must exit 0.
    fn run(&self, script: &str, args: &[&str], reconfigure: bool) -> Run {
        let paths = [
            "systemd",
            "restart-pending",
            "lib",
            "state",
            "confmodule",
            "fake-bin/jdv-openh264",
        ]
        .map(|n| self.path(n).display().to_string());
        let [systemd, pending, lib, state, conf, helper] = paths.each_ref().map(String::as_str);
        let [systemd, lib] = [("/run/systemd/system", systemd), ("/usr/lib/jdv", lib)];
        let conf = ("/usr/share/debconf/confmodule", conf);
        let rewrites = match script {
            "config.sh" => vec![conf],
            // The helper's path first, so the /usr/lib/jdv rewrite doesn't take it.
            "postinst.sh" => vec![
                ("/usr/lib/jdv/jdv-openh264", helper),
                conf,
                systemd,
                lib,
                ("/run/jdv-restart-pending", pending),
            ],
            _ => vec![conf, systemd, lib, ("/var/lib/jdv", state)],
        };
        let copy = script_copy(&self.t, script, &rewrites);
        let _ = fs::remove_file(self.path("calls.log"));
        let mut cmd = Command::new("sh");
        cmd.arg(&copy)
            .args(args)
            .env("PATH", fake_path(&self.t))
            .env_remove("DEBCONF_RECONFIGURE");
        if reconfigure {
            cmd.env("DEBCONF_RECONFIGURE", "1");
        }
        let out = cmd.output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{script} {args:?}: {stderr}");
        let calls = fs::read_to_string(self.path("calls.log")).unwrap_or_default();
        Run {
            stderr,
            calls: calls.lines().map(str::to_owned).collect(),
        }
    }
}

#[test]
fn idle_runs_the_helper_by_the_answer() {
    for (answer, call, other) in [
        ("true", "jdv-openh264 enable", "jdv-openh264 disable"),
        ("false", "jdv-openh264 disable", "jdv-openh264 enable"),
    ] {
        let w = World::new(); // jdvd inactive: idle
        w.question(NEW, answer, true);
        w.set("fetched", Some("so"));
        let r = w.run("postinst.sh", &["configure", OLD], false);
        assert!(r.called("db_get jollydv/openh264"), "{:?}", r.calls);
        assert!(
            r.called(call) && !r.called(other),
            "{answer}: {:?}",
            r.calls
        );
        assert_eq!(r.notices(), 0, "{}", r.stderr);
    }
}

#[test]
fn failing_enable_only_warns() {
    let w = World::new();
    w.question(NEW, "true", true);
    w.set("enable-fails", Some(""));
    let r = w.run("postinst.sh", &["configure", OLD], false);
    assert!(r.called("jdv-openh264 enable"));
    // The message names the package's command.
    let warning = "H.264 stays off; 'dpkg-reconfigure jollydv' tries again";
    assert!(r.stderr.contains(warning), "{}", r.stderr);
    assert!(r.called(RESTART), "the upgrade still restarts");
}

#[test]
fn idle_reconfigure_restarts_only_when_the_file_changed() {
    let w = World::new();
    w.set("active", Some(""));
    w.set("sessions", Some(HEADER)); // active and answering with no session: idle
    for (answer, fetched, restart) in [
        ("true", "a", true),   // fetched: absent -> a
        ("true", "a", false),  // same bytes
        ("true", "b", true),   // a -> b
        ("false", "b", true),  // removed
        ("false", "b", false), // still absent
    ] {
        w.question(NEW, answer, true);
        w.set("fetched", Some(fetched));
        let r = w.run("postinst.sh", &["configure", OLD], true);
        assert_eq!(
            r.called(RESTART),
            restart,
            "{answer} {fetched}: {:?}",
            r.calls
        );
        let want = (answer == "true").then(|| fetched.to_owned());
        assert_eq!(w.target(), want);
        assert_eq!(r.notices(), 0, "{}", r.stderr);
    }
}

#[test]
fn live_calls_no_helper_and_notices_once() {
    // One session live, then jdvd active while `jdv` fails: both count as live. A reconfigure, then an upgrade.
    for sessions in [
        Some("ID\tUSER\tKIND\tATTACHED\nabc123\talice\tdesktop\tyes\n"),
        None,
    ] {
        for reconfigure in [true, false] {
            let w = World::new();
            w.set("active", Some(""));
            w.set("sessions", sessions);
            w.question(NEW, "true", true);
            w.set("fetched", Some("so"));
            let r = w.run("postinst.sh", &["configure", OLD], reconfigure);
            assert!(!r.called_prefix("jdv-openh264"), "{:?}", r.calls);
            assert!(!r.called_prefix("deb-systemd-invoke"), "{:?}", r.calls);
            assert_eq!(r.notices(), 1, "{}", r.stderr);
            assert!(
                r.stderr.contains("a JollyDV session is live"),
                "{}",
                r.stderr
            );
            assert_eq!(w.target(), None);
        }
    }
}

#[test]
fn template_fields_and_cisco_notice() {
    let text = fs::read_to_string(deb_dir().join("templates")).unwrap();
    let head = "Template: jollydv/openh264\nType: boolean\nDefault: false\nDescription: ";
    assert!(text.starts_with(head), "{text}");
    assert!(text.lines().nth(3).unwrap().ends_with('?'), "{text}");
    assert!(text.contains(&format!("\n {CISCO}\n")), "no exact notice");
    for words in [
        "H.264",
        "VP9",
        "SHA-256",
        "\"dpkg-reconfigure jollydv\"", // the package's command
        "no JollyDV session",
    ] {
        assert!(text.contains(words), "no {words} in the description");
    }
    assert!(!text.contains("JDV (") && !text.contains(" JDV "), "{text}");
}

#[test]
fn config_asks_at_priority_high() {
    let w = World::new();
    let r = w.run("config.sh", &["configure", ""], false);
    // The copy's calls come first.
    assert!(
        r.calls
            .ends_with(&["db_input high jollydv/openh264".into(), "db_go".into()]),
        "{:?}",
        r.calls
    );
    let st = Command::new("sh")
        .arg("-n")
        .arg(deb_dir().join("config.sh"))
        .status()
        .unwrap();
    assert!(st.success(), "sh -n config.sh");
}

// The old answer is carried over while the new question is unseen.
#[test]
fn config_carries_a_seen_old_answer_over() {
    let w = World::new();
    w.question(OLD_Q, "true", true);
    let r = w.run("config.sh", &["configure", OLD], false);
    assert_eq!(w.read(NEW), ("true".into(), true));
    assert!(r.called("db_input high jollydv/openh264"), "{:?}", r.calls);
}

#[test]
fn config_leaves_a_seen_new_answer_alone() {
    let w = World::new();
    w.question(OLD_Q, "true", true);
    w.question(NEW, "false", true); // a later dpkg-reconfigure jollydv
    w.run("config.sh", &["configure", OLD], false);
    assert_eq!(w.read(NEW), ("false".into(), true));
}

#[test]
fn config_without_an_old_question_keeps_the_default() {
    let w = World::new();
    let r = w.run("config.sh", &["configure", ""], false);
    assert_eq!(w.read(NEW), ("false".into(), false));
    assert!(r.called("db_input high jollydv/openh264"), "{:?}", r.calls);
}

#[test]
fn postinst_acts_on_the_new_answer() {
    for (old, new, call, other) in [
        (
            "false",
            "true",
            "jdv-openh264 enable",
            "jdv-openh264 disable",
        ),
        (
            "true",
            "false",
            "jdv-openh264 disable",
            "jdv-openh264 enable",
        ),
    ] {
        let w = World::new();
        w.question(OLD_Q, old, true);
        w.question(NEW, new, true);
        w.set("fetched", Some("so"));
        let r = w.run("postinst.sh", &["configure", OLD], false);
        assert!(r.called(call) && !r.called(other), "{new}: {:?}", r.calls);
    }
}

#[test]
fn purge_calls_db_purge_when_the_confmodule_exists() {
    let w = World::new();
    assert!(!w.run("postrm.sh", &["remove"], false).called("db_purge"));
    assert!(w.run("postrm.sh", &["purge"], false).called("db_purge"));
    w.set("confmodule", None);
    let r = w.run("postrm.sh", &["purge"], false);
    assert!(!r.called("db_purge") && r.called("deb-systemd-helper purge jdvd.service"));
}

#[test]
fn config_and_templates_packed() {
    let t = TempDir::new();
    let deb = build_deb(&t);
    let c = t.path().join("c");
    let st = Command::new("dpkg-deb")
        .arg("-e")
        .arg(&deb)
        .arg(&c)
        .status()
        .unwrap();
    assert!(st.success());
    for (packed, src, mode) in [
        ("config", "config.sh", 0o755),
        ("templates", "templates", 0o644),
    ] {
        let p = c.join(packed);
        assert_eq!(
            fs::read(&p).unwrap(),
            fs::read(deb_dir().join(src)).unwrap(),
            "{packed}"
        );
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o7777,
            mode,
            "{packed}"
        );
    }
}
