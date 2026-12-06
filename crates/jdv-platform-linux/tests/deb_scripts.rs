//! The maintainer scripts: rewritten copies run with logging fakes.
#![cfg(unix)]

mod common;

use common::{TempDir, build_deb, deb_dir, fake_path, fake_tool, script_copy};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const HEADER: &str = "ID\tUSER\tKIND\tATTACHED\n";
const OLD: &str = "0.1.0~git20261101000000.0123456";

/// A test's world. The fakes read their behaviour from files in `t`, so a test can change it between runs:
/// `active` (jdvd is active), `sessions` (what `jdv session list` prints; absent, it fails) and `was-enabled`.
struct World {
    t: TempDir,
}

/// A script's run, which must exit 0: its stderr and the fakes' calls.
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
}

impl World {
    fn new(systemd: bool) -> World {
        let t = TempDir::new();
        let p = t.path().display().to_string();
        if systemd {
            fs::create_dir(t.path().join("systemd")).unwrap();
        }
        for (name, body) in [
            (
                "systemctl",
                format!("[ $1 != is-active ] || [ -e {p}/active ]"),
            ),
            ("jdv", format!("[ -e {p}/sessions ] && cat {p}/sessions")),
            (
                "deb-systemd-helper",
                format!(
                    "if [ $1 = debian-installed ]; then [ -e {p}/debian-installed ]; \
                     else [ $2 != was-enabled ] || [ -e {p}/was-enabled ]; fi"
                ),
            ),
            // `jdv-status` holds dpkg's abbreviated status (`rc `, `ii `); absent, dpkg doesn't know jdv.
            (
                "dpkg-query",
                format!(
                    "[ -e {p}/jdv-status ] || {{ echo \"dpkg-query: no packages found matching $4\" >&2; exit 1; }}\n\
                     cat {p}/jdv-status"
                ),
            ),
            // `group` holds jdv-users' /etc/group line; absent, there is no such group. `primary` makes
            // groupdel refuse, as it does for an account's primary group.
            (
                "getent",
                format!("if [ -e {p}/group ]; then cat {p}/group; else exit 2; fi"),
            ),
            ("groupadd", format!("echo 'jdv-users:x:999:' > {p}/group")),
            (
                "groupdel",
                format!("if [ -e {p}/primary ]; then exit 8; fi\nrm -f {p}/group"),
            ),
            ("deb-systemd-invoke", String::new()),
            ("systemd-tmpfiles", String::new()),
            ("update-alternatives", String::new()),
        ] {
            fake_tool(&t, name, &body);
        }
        // The scripts source debconf's confmodule: a fake with no answer, so postinst calls no helper.
        fs::write(
            t.path().join("confmodule"),
            "db_get() { return 10; }\ndb_stop() { :; }\ndb_purge() { :; }\n",
        )
        .unwrap();
        World { t }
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

    fn group(&self) -> Option<String> {
        fs::read_to_string(self.path("group")).ok()
    }

    fn pending(&self) -> bool {
        self.path("restart-pending").exists()
    }

    fn run(&self, script: &str, args: &[&str], reconfigure: bool) -> Run {
        let paths = ["systemd", "restart-pending", "lib", "state", "confmodule"]
            .map(|n| self.path(n).display().to_string());
        let [systemd, pending, lib, state, conf] = paths.each_ref().map(String::as_str);
        let [systemd, lib] = [("/run/systemd/system", systemd), ("/usr/lib/jdv", lib)];
        let conf = ("/usr/share/debconf/confmodule", conf);
        let rewrites = match script {
            "postinst.sh" => vec![systemd, ("/run/jdv-restart-pending", pending), lib, conf],
            "prerm.sh" => vec![systemd],
            _ => vec![systemd, lib, ("/var/lib/jdv", state), conf],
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

/// The notice names `dpkg-reconfigure jollydv`.
fn notice(r: &Run) -> bool {
    r.stderr.contains("'dpkg-reconfigure jollydv'") && r.stderr.contains("systemctl restart jdvd")
}

const RESTART: &str = "deb-systemd-invoke restart jdvd.service";

#[test]
fn first_install_enables_and_starts() {
    let w = World::new(true);
    let r = w.run("postinst.sh", &["configure", ""], false);
    for call in [
        "systemd-tmpfiles --create /usr/lib/tmpfiles.d/jdv.conf",
        "deb-systemd-helper unmask jdvd.service",
        "deb-systemd-helper enable jdvd.service",
        "systemctl --system daemon-reload",
        "deb-systemd-invoke start jdvd.service",
    ] {
        assert!(r.called(call), "{call} not in {:?}", r.calls);
    }
    assert!(!r.called(RESTART), "{:?}", r.calls);
    assert!(!w.pending());
}

#[test]
fn upgrade_restarts_when_idle() {
    // jdvd inactive (jdv isn't asked), then active with an empty session list.
    for active in [false, true] {
        let w = World::new(true);
        w.set("was-enabled", Some(""));
        w.set("sessions", Some(HEADER));
        if active {
            w.set("active", Some(""));
        }
        let r = w.run("postinst.sh", &["configure", OLD], false);
        assert!(r.called(RESTART), "active {active}: {:?}", r.calls);
        assert_eq!(r.called("jdv session list"), active, "{:?}", r.calls);
        assert!(r.called("deb-systemd-helper enable jdvd.service"));
        assert!(!notice(&r), "{}", r.stderr);
        assert!(!w.pending());
    }
}

#[test]
fn upgrade_held_back_then_finished_by_an_idle_run() {
    // One session live, then jdvd active while `jdv` fails: both count as live.
    for sessions in [
        Some("ID\tUSER\tKIND\tATTACHED\nabc123\talice\tdesktop\tyes\n"),
        None,
    ] {
        let w = World::new(true);
        w.set("was-enabled", Some(""));
        w.set("active", Some(""));
        w.set("sessions", sessions);
        let r = w.run("postinst.sh", &["configure", OLD], false);
        assert!(!r.called_prefix("deb-systemd-invoke"), "{:?}", r.calls);
        assert!(notice(&r), "{}", r.stderr);
        assert!(w.pending(), "no pending file");

        // Still live: a reconfigure keeps holding back.
        let r = w.run("postinst.sh", &["configure", OLD], true);
        assert!(!r.called_prefix("deb-systemd-invoke"), "{:?}", r.calls);
        assert!(notice(&r) && w.pending());

        // Idle: the reconfigure the notice asks for restarts and removes the file.
        w.set("sessions", Some(HEADER));
        let r = w.run("postinst.sh", &["configure", OLD], true);
        assert!(r.called(RESTART), "{:?}", r.calls);
        assert!(!notice(&r), "{}", r.stderr);
        assert!(!w.pending(), "pending file left");

        // Nothing pending: an idle reconfigure has no reason to restart.
        let r = w.run("postinst.sh", &["configure", OLD], true);
        assert!(!r.called(RESTART), "{:?}", r.calls);
    }
}

/// With jdv's record of the unit, an empty last-configured version is a takeover, so `was-enabled` decides
/// and the restart-or-hold applies as on any upgrade.
#[test]
fn takeover_from_jdv_is_an_upgrade() {
    // The unit disabled: it stays so, and nothing is started.
    let w = World::new(true);
    w.set("debian-installed", Some(""));
    let r = w.run("postinst.sh", &["configure", ""], false);
    assert!(r.called("deb-systemd-helper debian-installed jdvd.service"));
    assert!(r.called("deb-systemd-helper update-state jdvd.service"));
    assert!(
        !r.called("deb-systemd-helper enable jdvd.service"),
        "{:?}",
        r.calls
    );
    assert!(
        !r.called_prefix("deb-systemd-invoke start"),
        "{:?}",
        r.calls
    );

    // Enabled, no session live: enabled again and restarted onto the new binaries.
    let w = World::new(true);
    w.set("debian-installed", Some(""));
    w.set("was-enabled", Some(""));
    w.set("active", Some(""));
    w.set("sessions", Some(HEADER));
    let r = w.run("postinst.sh", &["configure", ""], false);
    assert!(r.called("deb-systemd-helper enable jdvd.service"));
    assert!(r.called(RESTART), "{:?}", r.calls);
    assert!(
        !r.called_prefix("deb-systemd-invoke start"),
        "{:?}",
        r.calls
    );
    assert!(!notice(&r) && !w.pending(), "{}", r.stderr);

    // A session live: nothing restarted, the marker left and the notice printed.
    w.set(
        "sessions",
        Some("ID\tUSER\tKIND\tATTACHED\nabc123\talice\tdesktop\tyes\n"),
    );
    let r = w.run("postinst.sh", &["configure", ""], false);
    assert!(!r.called_prefix("deb-systemd-invoke"), "{:?}", r.calls);
    assert!(notice(&r), "{}", r.stderr);
    assert!(w.pending(), "no pending file");
}

/// jdv in `rc` gets the warning; nothing fails the install.
#[test]
fn removed_jdv_is_warned_about() {
    let warned = |r: &Run| r.stderr.contains("removed rather than upgraded");
    for (status, warn) in [(Some("rc "), true), (Some("ii "), false), (None, false)] {
        let w = World::new(true);
        w.set("jdv-status", status);
        let r = w.run("postinst.sh", &["configure", ""], false);
        assert!(r.called_prefix("dpkg-query -W"), "{:?}", r.calls);
        assert_eq!(warned(&r), warn, "{status:?}: {}", r.stderr);
        if warn {
            assert!(r.stderr.contains("apt install ./jdv_"), "{}", r.stderr);
            assert!(r.stderr.contains("apt purge jdv"), "{}", r.stderr);
        }
        // Still a first install: no record of the unit.
        assert!(r.called("deb-systemd-invoke start jdvd.service"));
    }
}

#[test]
fn was_enabled_false_gives_update_state() {
    let w = World::new(true);
    let r = w.run("postinst.sh", &["configure", OLD], false);
    assert!(r.called("deb-systemd-helper update-state jdvd.service"));
    assert!(!r.called("deb-systemd-helper enable jdvd.service"));
}

#[test]
fn no_systemd_no_systemctl() {
    for (script, args) in [
        ("postinst.sh", &["configure", ""][..]),
        ("postinst.sh", &["configure", OLD][..]),
        ("prerm.sh", &["remove"][..]),
        ("postrm.sh", &["remove"][..]),
        ("postrm.sh", &["purge"][..]),
    ] {
        let w = World::new(false);
        w.set("active", Some(""));
        w.set("was-enabled", Some(""));
        let r = w.run(script, args, false);
        assert!(
            !r.called_prefix("systemctl") && !r.called_prefix("deb-systemd-invoke"),
            "{script} {args:?}: {:?}",
            r.calls
        );
        assert!(!w.pending());
    }
}

#[test]
fn prerm_stops_on_remove_only() {
    let w = World::new(true);
    let r = w.run("prerm.sh", &["remove"], false);
    // remove also drops jdv's x-terminal-emulator alternative.
    assert_eq!(r.calls, ["deb-systemd-invoke stop jdvd.service", UA_REMOVE]);
    let r = w.run("prerm.sh", &["upgrade", OLD], false);
    assert!(r.calls.is_empty(), "{:?}", r.calls);
}

const UA_REMOVE: &str =
    "update-alternatives --remove x-terminal-emulator /usr/lib/jdv/x-terminal-emulator";

/// configure and abort-* install jdv's x-terminal-emulator alternative (xfce4-terminal) at 60.
#[test]
fn postinst_installs_the_terminal_alternative() {
    for args in [
        &["configure", ""][..],
        &["configure", OLD][..],
        &["abort-remove"][..],
        &["abort-upgrade", OLD][..],
    ] {
        let w = World::new(true);
        let r = w.run("postinst.sh", args, false);
        // The test's copy has /usr/lib/jdv rewritten to <t>/lib.
        let link = w.path("lib/x-terminal-emulator");
        let want = format!(
            "update-alternatives --install /usr/bin/x-terminal-emulator x-terminal-emulator {} 60",
            link.display()
        );
        assert!(r.called(&want), "{args:?}: {:?}", r.calls);
    }
}

const GROUPADD: &str = "groupadd --system jdv-users";
const GROUPDEL: &str = "groupdel jdv-users";

impl Run {
    fn count(&self, call: &str) -> usize {
        self.calls.iter().filter(|c| *c == call).count()
    }
}

/// configure makes `jdv-users` once, as a system group with nobody in it; nothing else makes it.
#[test]
fn configure_creates_the_group_once() {
    let w = World::new(true);
    let r = w.run("postinst.sh", &["configure", ""], false);
    assert_eq!(r.count(GROUPADD), 1, "{:?}", r.calls);
    assert_eq!(w.group().as_deref(), Some("jdv-users:x:999:\n"));
    // A second configure, a reconfigure and an upgrade find it and leave it.
    for (args, reconfigure) in [
        (&["configure", ""][..], false),
        (&["configure", OLD][..], true),
        (&["configure", OLD][..], false),
    ] {
        let r = w.run("postinst.sh", args, reconfigure);
        assert!(
            r.called("getent group jdv-users"),
            "{args:?}: {:?}",
            r.calls
        );
        assert!(!r.called_prefix("groupadd"), "{args:?}: {:?}", r.calls);
    }
    for args in [&["abort-remove"][..], &["abort-upgrade", OLD][..]] {
        let w = World::new(true);
        let r = w.run("postinst.sh", args, false);
        assert!(!r.called_prefix("groupadd"), "{args:?}: {:?}", r.calls);
    }
}

/// A group that already exists, with its members, is left exactly as it is.
#[test]
fn an_existing_group_is_left_as_it_is() {
    for old in ["", OLD] {
        let w = World::new(true);
        w.set("group", Some("jdv-users:x:1234:alice,bob\n"));
        let r = w.run("postinst.sh", &["configure", old], false);
        assert!(!r.called_prefix("groupadd") && !r.called_prefix("groupdel"));
        assert_eq!(w.group().as_deref(), Some("jdv-users:x:1234:alice,bob\n"));
    }
}

/// remove leaves the group; purge deletes it only when nobody is in it, and says so when it stays.
#[test]
fn postrm_deletes_the_group_on_purge_only_when_empty() {
    let stays = |r: &Run| r.stderr.contains("jdv-users");
    let w = World::new(true);
    w.set("group", Some("jdv-users:x:999:\n"));
    let r = w.run("postrm.sh", &["remove"], false);
    assert!(!r.called_prefix("groupdel") && w.group().is_some() && !stays(&r));

    let r = w.run("postrm.sh", &["purge"], false);
    assert_eq!(r.count(GROUPDEL), 1, "{:?}", r.calls);
    assert!(w.group().is_none() && !stays(&r), "{}", r.stderr);

    // Listed members: groupdel isn't asked.
    let w = World::new(true);
    w.set("group", Some("jdv-users:x:999:alice\n"));
    let r = w.run("postrm.sh", &["purge"], false);
    assert!(!r.called_prefix("groupdel"), "{:?}", r.calls);
    assert!(w.group().is_some() && stays(&r), "{}", r.stderr);

    // An account's primary group: groupdel refuses, and the purge still succeeds.
    let w = World::new(true);
    w.set("group", Some("jdv-users:x:999:\n"));
    w.set("primary", Some(""));
    let r = w.run("postrm.sh", &["purge"], false);
    assert!(r.called(GROUPDEL), "{:?}", r.calls);
    assert!(w.group().is_some() && stays(&r), "{}", r.stderr);

    // No group: nothing to do and nothing said.
    let w = World::new(true);
    let r = w.run("postrm.sh", &["purge"], false);
    assert!(!r.called_prefix("groupdel") && !stays(&r), "{}", r.stderr);
}

fn put(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "x").unwrap();
}

#[test]
fn postrm_remove_and_purge() {
    let w = World::new(true);
    let so = w.path("lib/libopenh264.so");
    let tls = w.path("state/tls/key.pem");
    put(&so);
    put(&tls);
    let r = w.run("postrm.sh", &["remove"], false);
    assert!(!so.exists() && !w.path("lib").exists(), "OpenH264 left");
    assert!(tls.exists(), "remove took the state dir");
    assert!(r.called("systemctl --system daemon-reload"));
    assert!(!r.called_prefix("deb-systemd-helper"), "{:?}", r.calls);

    put(&so);
    let r = w.run("postrm.sh", &["purge"], false);
    assert!(!so.exists(), "OpenH264 file left");
    assert!(!w.path("state").exists(), "state dir left");
    assert!(r.called("deb-systemd-helper purge jdvd.service"));
    assert!(r.called("deb-systemd-helper unmask jdvd.service"));
}

#[test]
fn scripts_parse() {
    for s in ["postinst.sh", "prerm.sh", "postrm.sh"] {
        let st = Command::new("sh")
            .arg("-n")
            .arg(deb_dir().join(s))
            .status()
            .unwrap();
        assert!(st.success(), "sh -n {s}");
    }
}

#[test]
fn scripts_packed_0755() {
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
    for s in ["postinst", "prerm", "postrm"] {
        let packed = c.join(s);
        let src = deb_dir().join(format!("{s}.sh"));
        assert_eq!(fs::read(&packed).unwrap(), fs::read(src).unwrap(), "{s}");
        let mode = fs::metadata(&packed).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o755, "{s}");
    }
}
