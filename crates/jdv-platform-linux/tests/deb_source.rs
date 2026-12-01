//! `build-deb.sh --src` builds its inputs from a source tree.
#![cfg(unix)]

mod common;

use common::{STUB_SHA, TempDir, deb_dir, fake_path, fake_tool};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Fake `cargo`: logs its arguments (by `fake_tool`) and `JDV_SHA`; `metadata` prints a tree of the three roots;
/// `build` writes x86-64 ELF stubs (copies of `/bin/true`) into `${CARGO_TARGET_DIR:-target}/release`, as cargo does.
const CARGO: &str = r#"echo "JDV_SHA=$JDV_SHA" >> "$LOG"
case $1 in
metadata) cat <<'J'
{"packages":[
{"id":"a","name":"jdvd","version":"1","manifest_path":"/x/Cargo.toml"},
{"id":"b","name":"jdv-agent","version":"1","manifest_path":"/x/Cargo.toml"},
{"id":"c","name":"jdv-cli","version":"1","manifest_path":"/x/Cargo.toml"}],
"workspace_members":["a","b","c"],
"resolve":{"nodes":[{"id":"a","deps":[]},{"id":"b","deps":[]},{"id":"c","deps":[]}]}}
J
;;
build) [ -z "$FAIL_CARGO" ] || exit 1
d=${CARGO_TARGET_DIR:-target}/release
mkdir -p "$d"
# As cargo: `--bin X` limits the build to the named targets of every -p package; without it each -p package
# builds its own binaries (jdv-cli's is `jdv`, jdv-platform-linux's `jdv-session-worker`, the others' their own).
shift; want=''; pk=''; bins=''
while [ $# -gt 0 ]; do
case $1 in -p) pk="$pk $2"; shift ;; --bin) bins="$bins $2"; shift ;; esac
shift
done
if [ -n "$bins" ]; then want=$bins; else
for p in $pk; do case $p in jdv-cli) want="$want jdv" ;; jdv-platform-linux) want="$want jdv-session-worker" ;; *) want="$want $p" ;; esac; done
fi
for b in $want; do cp /bin/true "$d/$b"; done ;;
esac"#;

/// Fake `npm`: `run build` writes `dist/index.html`.
const NPM: &str = r#"echo "JDV_SHA=$JDV_SHA" >> "$LOG"
[ "$1 $2" != "run build" ] || { mkdir -p dist; echo '<div id="app">fake-npm-output</div>' > dist/index.html; }"#;

/// A fixture tree and the fakes' log path.
fn setup(t: &TempDir) -> (PathBuf, PathBuf) {
    let src = t.path().join("src");
    fs::create_dir_all(src.join("web")).unwrap();
    fs::write(src.join("web/package-lock.json"), r#"{"packages":{}}"#).unwrap();
    fake_tool(t, "cargo", CARGO);
    fake_tool(t, "npm", NPM);
    (src, t.path().join("calls.log"))
}

fn run(t: &TempDir, src: &Path, log: &Path, extra: &[&str], fail_cargo: bool) -> Output {
    run_with(t, src, log, extra, fail_cargo, None)
}

/// `run`, with `CARGO_TARGET_DIR` set to `target_dir` (inside the test's own temporary directory) or removed.
fn run_with(
    t: &TempDir,
    src: &Path,
    log: &Path,
    extra: &[&str],
    fail_cargo: bool,
    target_dir: Option<&Path>,
) -> Output {
    let mut cmd = Command::new("bash");
    cmd.arg(deb_dir().join("build-deb.sh"))
        .arg("--src")
        .arg(src)
        .args(["--sha", STUB_SHA, "--out"])
        .arg(t.path().join("out"))
        .args(extra)
        .env("TMPDIR", t.path())
        .env("PATH", fake_path(t))
        .env("LOG", log)
        .env_remove("CARGO_TARGET_DIR");
    if let Some(d) = target_dir {
        cmd.env("CARGO_TARGET_DIR", d);
    }
    if fail_cargo {
        cmd.env("FAIL_CARGO", "1");
    }
    cmd.output().unwrap()
}

#[test]
fn src_builds_then_packs() {
    let t = TempDir::new();
    let (src, log) = setup(&t);
    let out = run(&t, &src, &log, &[], false);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let log = fs::read_to_string(&log).unwrap();
    assert!(
        log.contains(
            "cargo build --release --locked -p jdvd -p jdv-agent -p jdv-cli -p jdv-platform-linux"
        ),
        "{log}"
    );
    let want = format!("JDV_SHA={STUB_SHA}");
    let shas: Vec<&str> = log.lines().filter(|l| l.starts_with("JDV_SHA=")).collect();
    assert!(!shas.is_empty() && shas.iter().all(|l| *l == want), "{log}");
    let ci = log.find("npm ci").expect("no npm ci");
    let build = log.find("npm run build").expect("no npm run build");
    assert!(ci < build, "{log}");
    let deb = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    let x = t.path().join("x");
    let st = Command::new("dpkg-deb")
        .arg("-x")
        .arg(&deb)
        .arg(&x)
        .status()
        .unwrap();
    assert!(st.success());
    let index = fs::read_to_string(x.join("usr/share/jdv/web/index.html")).unwrap();
    assert!(index.contains("fake-npm-output"), "{index}");
    assert!(x.join("usr/bin/jdv").is_file());
    assert!(x.join("usr/lib/jdv/jdvd").is_file());
    assert!(x.join("usr/lib/jdv/jdv-agent").is_file());
    assert!(x.join("usr/lib/jdv/jdv-session-worker").is_file());
    let notices = x.join("usr/share/doc/jollydv/third-party-licenses.txt.gz");
    assert!(notices.is_file());
}

#[test]
fn src_with_bin_dir_refused() {
    let t = TempDir::new();
    let (src, log) = setup(&t);
    let out = run(&t, &src, &log, &["--bin-dir", "/nonexistent"], false);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--src"));
    assert!(!log.exists(), "something was built");
}

#[test]
fn failing_cargo_leaves_no_deb() {
    let t = TempDir::new();
    let (src, log) = setup(&t);
    let out = run(&t, &src, &log, &[], true);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cargo build"));
    let debs = fs::read_dir(t.path().join("out"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(debs, 0);
}

/// The package of a successful run holds the three binaries.
fn assert_packed(t: &TempDir, out: &Output) {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let deb = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let x = t.path().join("x");
    let st = Command::new("dpkg-deb")
        .arg("-x")
        .arg(&deb)
        .arg(&x)
        .status()
        .unwrap();
    assert!(st.success());
    for f in [
        "usr/bin/jdv",
        "usr/lib/jdv/jdvd",
        "usr/lib/jdv/jdv-agent",
        "usr/lib/jdv/jdv-session-worker",
    ] {
        assert!(x.join(f).is_file(), "{f}");
    }
}

#[test]
fn absolute_cargo_target_dir_is_followed() {
    let t = TempDir::new();
    let (src, log) = setup(&t);
    let tgt = t.path().join("elsewhere");
    let out = run_with(&t, &src, &log, &[], false, Some(&tgt));
    assert_packed(&t, &out);
    assert!(!src.join("target").exists());
}

#[test]
fn relative_cargo_target_dir_is_taken_from_src() {
    let t = TempDir::new();
    let (src, log) = setup(&t);
    let out = run_with(&t, &src, &log, &[], false, Some(Path::new("rel-target")));
    assert_packed(&t, &out);
    assert!(src.join("rel-target/release/jdvd").is_file());
    assert!(!src.join("target").exists());
}

#[test]
fn empty_cargo_target_dir_means_default() {
    let t = TempDir::new();
    let (src, log) = setup(&t);
    let out = run_with(&t, &src, &log, &[], false, Some(Path::new("")));
    assert_packed(&t, &out);
    assert!(src.join("target/release/jdvd").is_file());
}
