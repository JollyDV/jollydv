//! Helpers shared by every `deb_*.rs` test. No test writes outside
//! its own [`TempDir`]: some runs are as root.
#![allow(dead_code)] // each test file uses its own subset

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// The `--sha` the stub builds pass.
pub const STUB_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
/// The stub `--notices` text.
pub const STUB_NOTICES: &str =
    "stub-crate 1.0.0 MIT\n\nPermission is hereby granted, free of charge...\n";

/// The crate's `deb/` directory.
pub fn deb_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("deb")
}

/// A directory removed, with everything in it, on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("jdv-deb-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir); // left by an earlier run with the same pid
        fs::create_dir(&dir).unwrap();
        TempDir(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The stub inputs `build-deb.sh` packs.
pub struct Stubs {
    pub bin_dir: PathBuf,
    pub web_dir: PathBuf,
    pub notices: PathBuf,
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Stub inputs in `dir`. The binaries are copies of `/bin/true` (real x86-64 ELF files, so `strip` and
/// `dpkg-shlibdeps` run for real). The bundle is an `index.html` with `<div id="app">` and one asset, the asset
/// and its directory group-writable, so a test sees that the script sets the modes itself.
pub fn stub_inputs(dir: &Path) -> Stubs {
    let bin_dir = dir.join("bin");
    fs::create_dir(&bin_dir).unwrap();
    for name in ["jdvd", "jdv-agent", "jdv", "jdv-session-worker"] {
        let path = bin_dir.join(name);
        fs::copy("/bin/true", &path).unwrap();
        set_mode(&path, 0o755);
    }
    let web_dir = dir.join("web");
    fs::create_dir_all(web_dir.join("assets")).unwrap();
    fs::write(
        web_dir.join("index.html"),
        "<!doctype html><div id=\"app\"></div><script src=\"assets/app.js\"></script>\n",
    )
    .unwrap();
    fs::write(web_dir.join("assets/app.js"), "console.log('jdv');\n").unwrap();
    set_mode(&web_dir.join("assets/app.js"), 0o664);
    set_mode(&web_dir.join("assets"), 0o775);
    let notices = dir.join("notices.txt");
    fs::write(&notices, STUB_NOTICES).unwrap();
    Stubs {
        bin_dir,
        web_dir,
        notices,
    }
}

/// `build-deb.sh` on `stubs`, writing to `<t>/out`, with `TMPDIR` inside `t`. The caller may add arguments or
/// environment (a private `PATH`) before running it.
pub fn build_command(t: &TempDir, stubs: &Stubs) -> Command {
    let mut cmd = Command::new("bash");
    cmd.arg(deb_dir().join("build-deb.sh"))
        .arg("--bin-dir")
        .arg(&stubs.bin_dir)
        .arg("--web-dir")
        .arg(&stubs.web_dir)
        .arg("--notices")
        .arg(&stubs.notices)
        .args(["--sha", STUB_SHA, "--out"])
        .arg(t.path().join("out"))
        .env("TMPDIR", t.path());
    cmd
}

/// Builds the package from fresh stubs in `t` and returns its path.
pub fn build_deb(t: &TempDir) -> PathBuf {
    let stubs = stub_inputs(t.path());
    let out = build_command(t, &stubs).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "build-deb.sh failed: {stderr}");
    let deb = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    assert!(deb.is_file(), "build-deb.sh printed {deb:?}: not a file");
    deb
}

/// Copies the `deb/` script `name` into `t`, replacing each `(from, to)` in the copy (absolute paths with
/// temporary ones), and returns the copy's path. The copy is 0755.
pub fn script_copy(t: &TempDir, name: &str, rewrites: &[(&str, &str)]) -> PathBuf {
    let mut text = fs::read_to_string(deb_dir().join(name)).unwrap();
    for (from, to) in rewrites {
        assert!(text.contains(from), "{name} doesn't contain {from}");
        text = text.replace(from, to);
    }
    let path = t.path().join(name);
    fs::write(&path, text).unwrap();
    set_mode(&path, 0o755);
    path
}

/// Puts a fake `name` in `<t>/fake-bin`, a `PATH` directory private to the test (see [`fake_path`]). It appends
/// `<name> <args>` to `<t>/calls.log`, then runs `body` (`sh`; empty exits 0).
pub fn fake_tool(t: &TempDir, name: &str, body: &str) {
    let dir = t.path().join("fake-bin");
    fs::create_dir_all(&dir).unwrap();
    let log = t.path().join("calls.log");
    let text = format!(
        "#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}\n",
        log.display()
    );
    fs::write(dir.join(name), text).unwrap();
    set_mode(&dir.join(name), 0o755);
}

/// `PATH` with `<t>/fake-bin` in front.
pub fn fake_path(t: &TempDir) -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    format!("{}:{path}", t.path().join("fake-bin").display())
}
