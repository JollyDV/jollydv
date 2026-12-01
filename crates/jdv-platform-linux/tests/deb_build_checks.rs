//! build-deb.sh checks its inputs, strips the binaries, computes `Depends` and writes the changelog.
#![cfg(unix)]

mod common;

use common::{STUB_SHA, TempDir, build_command, build_deb, fake_path, fake_tool, stub_inputs};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The package's dependencies, each an entry of `Depends`.
const DEPENDS: &str = "xserver-xorg-core, xserver-xorg-video-dummy, x11-xkb-utils, xfce4, dbus-x11, \
    dbus-daemon, systemd, init-system-helpers (>= 1.54~), debconf (>= 0.5) | debconf-2.0, curl, bzip2";

/// Runs `cmd`, which must succeed, and returns its stdout.
fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?} failed");
    String::from_utf8(out.stdout).unwrap()
}

fn field(deb: &Path, name: &str) -> String {
    let out = run(Command::new("dpkg-deb").arg("--field").arg(deb).arg(name));
    out.trim().to_string()
}

#[test]
fn depends_computed_then_the_package_list() {
    let t = TempDir::new();
    let deb = build_deb(&t);
    let depends = field(&deb, "Depends");
    let entries: Vec<&str> = depends.split(',').map(str::trim).collect();
    let libc = entries.iter().position(|e| e.starts_with("libc6"));
    let libc = libc.unwrap_or_else(|| panic!("no libc6 entry in Depends: {depends}"));
    for want in DEPENDS.split(", ") {
        let i = entries.iter().position(|e| *e == want);
        let i = i.unwrap_or_else(|| panic!("{want} not in Depends: {depends}"));
        assert!(libc < i, "libc6 not in front of {want}: {depends}");
    }
}

/// The first `strip` on `PATH`, before the test's fake directory is put in front of it.
fn real_strip() -> PathBuf {
    let path = std::env::var("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("strip"))
        .find(|p| p.is_file())
        .expect("no strip on PATH")
}

#[test]
fn staged_binaries_stripped() {
    let t = TempDir::new();
    let real = real_strip();
    fake_tool(&t, "strip", &format!("exec '{}' \"$@\"", real.display()));
    let stubs = stub_inputs(t.path());
    let out = build_command(&t, &stubs)
        .env("PATH", fake_path(&t))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "build-deb.sh failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs::read_to_string(t.path().join("calls.log")).unwrap();
    let args: Vec<&str> = log
        .lines()
        .filter_map(|l| l.strip_prefix("strip "))
        .flat_map(str::split_whitespace)
        .collect();
    for bin in [
        "/root/usr/lib/jdv/jdvd",
        "/root/usr/lib/jdv/jdv-agent",
        "/root/usr/lib/jdv/jdv-session-worker",
        "/root/usr/bin/jdv",
    ] {
        assert!(
            args.iter().any(|a| a.ends_with(bin)),
            "strip didn't see {bin}: {log}"
        );
    }
}

#[test]
fn changelog_holds_version() {
    let t = TempDir::new();
    let deb = build_deb(&t);
    let root = t.path().join("x");
    run(Command::new("dpkg-deb").arg("-x").arg(&deb).arg(&root));
    // The jollydv doc directory and entry.
    let gz = root.join("usr/share/doc/jollydv/changelog.Debian.gz");
    let text = run(Command::new("gunzip").arg("-c").arg(gz));
    let version = field(&deb, "Version");
    let first = text.lines().next().unwrap_or_default();
    assert_eq!(first, format!("jollydv ({version}) noble; urgency=medium"));
    // One entry: one header line and one trailer line.
    assert_eq!(
        text.lines().filter(|l| l.starts_with("jollydv (")).count(),
        1,
        "{text}"
    );
    assert_eq!(
        text.lines().filter(|l| l.starts_with(" -- ")).count(),
        1,
        "{text}"
    );
}

/// Runs build-deb.sh on stubs that `spoil` changed, with `args` rewritten by `rewrite`, and checks it fails naming
/// each of `names` and leaves no `.deb` in `--out`.
fn refused(spoil: fn(&common::Stubs), rewrite: fn(String) -> String, names: &[&str]) {
    let t = TempDir::new();
    let stubs = stub_inputs(t.path());
    spoil(&stubs);
    let args: Vec<String> = build_command(&t, &stubs)
        .get_args()
        .map(|a| rewrite(a.to_str().unwrap().to_string()))
        .collect();
    let out = Command::new("bash")
        .args(&args)
        .env("TMPDIR", t.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "ran with {names:?}: {stderr}");
    for name in names {
        assert!(stderr.contains(name), "{name} not named: {stderr}");
    }
    let debs = fs::read_dir(t.path().join("out"))
        .map(|d| {
            d.filter(|e| e.as_ref().unwrap().path().extension() == Some("deb".as_ref()))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(debs, 0, "a .deb in --out with {names:?}");
}

fn same(a: String) -> String {
    a
}

#[test]
fn script_as_jdvd_refused() {
    refused(
        |s| fs::write(s.bin_dir.join("jdvd"), "#!/bin/sh\nexit 0\n").unwrap(),
        same,
        &["jdvd", "x86-64 ELF"],
    );
}

#[test]
fn missing_binary_refused() {
    refused(
        |s| fs::remove_file(s.bin_dir.join("jdv-agent")).unwrap(),
        same,
        &["jdv-agent", "missing"],
    );
}

#[test]
fn missing_session_worker_refused() {
    refused(
        |s| fs::remove_file(s.bin_dir.join("jdv-session-worker")).unwrap(),
        same,
        &["jdv-session-worker", "missing"],
    );
}

#[test]
fn web_dir_without_index_refused() {
    refused(
        |s| fs::remove_file(s.web_dir.join("index.html")).unwrap(),
        same,
        &["--web-dir", "index.html"],
    );
}

#[test]
fn missing_notices_refused() {
    refused(
        |s| fs::remove_file(&s.notices).unwrap(),
        same,
        &["--notices", "notices.txt"],
    );
}

#[test]
fn bad_sha_refused() {
    refused(
        |_| {},
        |a| if a == STUB_SHA { "zz".to_string() } else { a },
        &["--sha", "zz"],
    );
}
