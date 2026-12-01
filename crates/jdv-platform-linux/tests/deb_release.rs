//! build-deb.sh's release mode: `--release VERSION` gives exactly Cargo.toml's workspace version, for a tag build.
#![cfg(unix)]

mod common;

use common::{TempDir, build_command, deb_dir, fake_path, fake_tool, stub_inputs};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The root Cargo.toml's `[workspace.package]` version.
fn workspace_version() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let text = fs::read_to_string(path).unwrap();
    let mut section = false;
    for line in text.lines() {
        if line.starts_with('[') {
            section = line.trim() == "[workspace.package]";
        } else if section
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == "version"
        {
            return v.trim().trim_matches('"').to_string();
        }
    }
    panic!("no version in [workspace.package]");
}

/// The Debian version of a Cargo version: a pre-release's `-` becomes `~`, so `0.2.0-beta.1` is `0.2.0~beta.1` and
/// sorts below `0.2.0` (a pre-release's tag says its code is not production-ready).
fn deb_version(cargo: &str) -> String {
    cargo.replace('-', "~")
}

fn field(deb: &Path, name: &str) -> String {
    let out = Command::new("dpkg-deb")
        .arg("--field")
        .arg(deb)
        .arg(name)
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// build-deb.sh on fresh stubs in `t`, with `extra` before `--out`.
fn build(t: &TempDir, extra: &[&str]) -> Output {
    let stubs = stub_inputs(t.path());
    let mut args: Vec<String> = build_command(t, &stubs)
        .get_args()
        .map(|a| a.to_str().unwrap().to_string())
        .collect();
    let i = args.iter().position(|a| a == "--out").unwrap();
    args.splice(i..i, extra.iter().map(|s| s.to_string()));
    Command::new("bash")
        .args(&args)
        .env("TMPDIR", t.path())
        .output()
        .unwrap()
}

fn built(out: &Output) -> PathBuf {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "build-deb.sh failed: {stderr}");
    PathBuf::from(String::from_utf8(out.stdout.clone()).unwrap().trim())
}

fn no_deb(t: &TempDir) {
    let debs = fs::read_dir(t.path().join("out"))
        .map(|d| {
            d.filter(|e| e.as_ref().unwrap().path().extension() == Some("deb".as_ref()))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(debs, 0, "a .deb in --out");
}

/// `dpkg --compare-versions a op b`.
fn compare(a: &str, op: &str, b: &str) -> bool {
    Command::new("dpkg")
        .args(["--compare-versions", a, op, b])
        .status()
        .unwrap()
        .success()
}

#[test]
fn release_version_is_exactly_the_workspace_version() {
    let t = TempDir::new();
    let cargo = workspace_version();
    let v = deb_version(&cargo);
    let deb = built(&build(&t, &["--release", &cargo]));
    assert_eq!(field(&deb, "Version"), v);
    assert_eq!(
        deb.file_name().unwrap().to_str().unwrap(),
        format!("jollydv_{v}_amd64.deb")
    );
    let root = t.path().join("x");
    assert!(
        Command::new("dpkg-deb")
            .arg("-x")
            .arg(&deb)
            .arg(&root)
            .status()
            .unwrap()
            .success()
    );
    let gz = root.join("usr/share/doc/jollydv/changelog.Debian.gz");
    let text = Command::new("gunzip").arg("-c").arg(gz).output().unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert_eq!(
        text.lines().next().unwrap_or_default(),
        format!("jollydv ({v}) noble; urgency=medium")
    );
}

#[test]
fn default_build_keeps_the_git_suffix() {
    let t = TempDir::new();
    let deb = built(&build(&t, &[]));
    let v = field(&deb, "Version");
    assert!(
        v.starts_with(&format!("{}~git", deb_version(&workspace_version()))),
        "{v}"
    );
}

/// A pre-release (`N.N.N-beta.N` or `-rc.N`) is packed as `N.N.N~beta.N`: below its final release, above its own dev
/// builds, and inside `jollydv`'s bound on `jdv`.
#[test]
fn a_pre_release_sorts_below_its_final_release() {
    assert_eq!(deb_version("0.2.0-beta.1"), "0.2.0~beta.1");
    assert_eq!(deb_version("0.2.0"), "0.2.0");
    assert!(compare("0.2.0~beta.1", "lt", "0.2.0"));
    assert!(compare("0.2.0~beta.1", "lt", "0.2.0~beta.2"));
    assert!(compare("0.2.0~beta.2", "lt", "0.2.0~rc.1"));
    assert!(compare("0.2.0~rc.1", "lt", "0.2.0"));
    assert!(compare(
        "0.2.0~beta.1~git20991231235959.abcdef0",
        "lt",
        "0.2.0~beta.1"
    ));
    assert!(
        compare("0.2.0~beta.1", "ge", "0.2.0~"),
        "inside Breaks' bound"
    );
    let t = TempDir::new();
    let cargo = workspace_version();
    let deb = built(&build(&t, &["--release", &cargo]));
    let v = field(&deb, "Version");
    assert!(
        !v.contains('-'),
        "{v}: a Debian revision in a native package"
    );
    if cargo.contains('-') {
        assert!(compare(&v, "lt", cargo.split('-').next().unwrap()), "{v}");
    }
}

#[test]
fn release_not_cargo_version_refused() {
    let v = workspace_version();
    for bad in ["9.9.9", &format!("{v}~git1"), &format!("v{v}"), ""] {
        let t = TempDir::new();
        let out = build(&t, &["--release", bad]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "ran with --release {bad:?}");
        assert!(
            stderr.contains("--release") && stderr.contains("Cargo.toml"),
            "{stderr}"
        );
        no_deb(&t);
    }
}

#[test]
fn release_without_value_is_a_usage_error() {
    let t = TempDir::new();
    let stubs = stub_inputs(t.path());
    let out = build_command(&t, &stubs).arg("--release").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--release needs a value"));
    no_deb(&t);
}

#[test]
fn release_checked_before_the_src_build() {
    let t = TempDir::new();
    fake_tool(&t, "cargo", "");
    fake_tool(&t, "npm", "");
    let out = Command::new("bash")
        .arg(deb_dir().join("build-deb.sh"))
        .arg("--src")
        .arg(t.path())
        .args(["--sha", "0123456", "--release", "9.9.9", "--out"])
        .arg(t.path().join("out"))
        .env("TMPDIR", t.path())
        .env("PATH", fake_path(&t))
        .output()
        .unwrap();
    assert!(!out.status.success());
    let log = fs::read_to_string(t.path().join("calls.log")).unwrap_or_default();
    assert!(log.is_empty(), "built before refusing: {log}");
}

/// The bounds hold for a plain release version: `jollydv` breaks and replaces every `jdv` below `0.2.0~` (v0.1.0's
/// `0.0.0~git…`), and the transitional `jdv` built from a release package is at its version, outside that bound.
#[test]
fn release_package_keeps_the_upgrade_bounds() {
    let t = TempDir::new();
    let cargo = workspace_version();
    let v = deb_version(&cargo);
    let deb = built(&build(&t, &["--release", &cargo]));
    assert_eq!(field(&deb, "Breaks"), "jdv (<< 0.2.0~)");
    assert_eq!(field(&deb, "Replaces"), "jdv (<< 0.2.0~)");
    let out = Command::new("bash")
        .arg(deb_dir().join("build-transitional-deb.sh"))
        .arg("--from")
        .arg(&deb)
        .arg("--out")
        .arg(t.path().join("trans"))
        .env("TMPDIR", t.path())
        .output()
        .unwrap();
    let trans = built(&out);
    assert_eq!(
        trans.file_name().unwrap().to_str().unwrap(),
        format!("jdv_{v}_all.deb")
    );
    assert_eq!(field(&trans, "Version"), v);
    assert_eq!(field(&trans, "Depends"), format!("jollydv (>= {v})"));
    assert!(compare(&v, "ge", "0.2.0~"), "{v} is inside Breaks' bound");
    assert!(compare("0.0.0~git20250101000000.abcdef0", "lt", "0.2.0~"));
    // A release sorts above every dev build of its version.
    assert!(compare(&v, "gt", &format!("{v}~git20991231235959.abcdef0")));
}

/// `release-assets.sh` on fake built files in `t`: the two packages (Debian names, with `~`) and the zip.
fn pack(t: &TempDir, debs: &[(&str, &str)], zip: &str) -> Output {
    for (dir, name) in debs.iter().copied().chain([("zip", zip)]) {
        let d = t.path().join(dir);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join(name), name).unwrap();
    }
    Command::new("bash")
        .arg(deb_dir().join("release-assets.sh"))
        .args(["out", "trans", "zip", "assets"])
        .current_dir(t.path())
        .output()
        .unwrap()
}

/// GitHub Releases rewrites a `~` in an asset's name (to `.`), so the assets carry the Cargo form, the tag's and
/// the zip's (`jollydv_0.2.0-beta.1_amd64.deb`), and SHA256SUMS lists those names; the package's own version is
/// still `0.2.0~beta.1` (#2351).
#[test]
fn release_assets_carry_no_tilde_and_sha256sums_names_them() {
    let t = TempDir::new();
    let out = pack(
        &t,
        &[
            ("out", "jollydv_0.2.0~beta.1_amd64.deb"),
            ("trans", "jdv_0.2.0~beta.1_all.deb"),
        ],
        "jollydv_0.2.0-beta.1_windows-x64-preview.zip",
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dir = t.path().join("assets");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "SHA256SUMS",
            "jdv_0.2.0-beta.1_all.deb",
            "jollydv_0.2.0-beta.1_amd64.deb",
            "jollydv_0.2.0-beta.1_windows-x64-preview.zip"
        ]
    );
    let sums = fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    assert_eq!(sums.lines().count(), 3, "{sums}");
    assert!(!sums.contains('~'), "{sums}");
    // The bytes are the ones built: the fake package's content is its Debian name.
    assert_eq!(
        fs::read_to_string(dir.join("jollydv_0.2.0-beta.1_amd64.deb")).unwrap(),
        "jollydv_0.2.0~beta.1_amd64.deb"
    );
    let check = Command::new("sha256sum")
        .args(["-c", "SHA256SUMS"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(check.status.success());
}

/// A dry run's `~git` version gets the same treatment, and a folder without exactly one package is refused.
#[test]
fn release_assets_refuse_a_folder_without_exactly_one_package() {
    let t = TempDir::new();
    let dev = "jollydv_0.2.0~beta.1~git20261123000000.abcdef0_amd64.deb";
    let out = pack(
        &t,
        &[
            ("out", dev),
            (
                "trans",
                "jdv_0.2.0~beta.1~git20261123000000.abcdef0_all.deb",
            ),
        ],
        "jollydv_0.2.0-beta.1-dev.abcdef0_windows-x64-preview.zip",
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        t.path()
            .join("assets/jollydv_0.2.0-beta.1-git20261123000000.abcdef0_amd64.deb")
            .is_file()
    );
    let t = TempDir::new();
    let out = pack(
        &t,
        &[
            ("out", "a_1_amd64.deb"),
            ("out", "b_1_amd64.deb"),
            ("trans", "jdv_1_all.deb"),
        ],
        "z.zip",
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("out"));
    assert!(!t.path().join("assets/SHA256SUMS").exists());
}
