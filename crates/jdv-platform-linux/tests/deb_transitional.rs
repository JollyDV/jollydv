//! The transitional `jdv` package: `build-transitional-deb.sh` on a
//! stub `jollydv` package the test builds with `dpkg-deb`.
#![cfg(unix)]

mod common;

use common::{TempDir, deb_dir};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const VERSION: &str = "0.2.0~git20261117000000.0123456";
const MAINTAINER: &str = "JollyDV <philljolly@users.noreply.github.com>";
const COPYRIGHT: &str = "Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/\n\
                         Upstream-Name: jdv\n\nFiles: *\nCopyright: the JollyDV authors\nLicense: stub\n stub\n";

/// A stub package named `package` in `<t>/<package>.deb`, with `copyright` (when given) as
/// `/usr/share/doc/<package>/copyright`.
fn stub_package(t: &TempDir, package: &str, copyright: Option<&str>) -> PathBuf {
    let root = t.path().join(format!("stub-{package}"));
    fs::create_dir_all(root.join("DEBIAN")).unwrap();
    fs::write(
        root.join("DEBIAN/control"),
        format!(
            "Package: {package}\nVersion: {VERSION}\nArchitecture: amd64\nMaintainer: {MAINTAINER}\n\
             Description: stub\n stub\n"
        ),
    )
    .unwrap();
    let doc = root.join(format!("usr/share/doc/{package}"));
    fs::create_dir_all(&doc).unwrap();
    match copyright {
        Some(text) => fs::write(doc.join("copyright"), text).unwrap(),
        None => fs::write(doc.join("README"), "stub\n").unwrap(),
    }
    let deb = t.path().join(format!("{package}.deb"));
    let out = Command::new("dpkg-deb")
        .args(["--root-owner-group", "--build"])
        .arg(&root)
        .arg(&deb)
        .output()
        .unwrap();
    assert!(out.status.success(), "stub dpkg-deb failed: {out:?}");
    deb
}

/// `build-transitional-deb.sh --from deb --out <t>/out`, with `TMPDIR` inside `t`. `<t>/out` exists and is empty.
fn build(t: &TempDir, deb: &Path) -> Output {
    let out_dir = t.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    Command::new("bash")
        .arg(deb_dir().join("build-transitional-deb.sh"))
        .arg("--from")
        .arg(deb)
        .arg("--out")
        .arg(&out_dir)
        .env("TMPDIR", t.path())
        .output()
        .unwrap()
}

/// The transitional package built from a stub `jollydv`.
fn transitional(t: &TempDir) -> PathBuf {
    let from = stub_package(t, "jollydv", Some(COPYRIGHT));
    let out = build(t, &from);
    assert!(out.status.success(), "build failed: {out:?}");
    let deb = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    assert_eq!(
        deb,
        t.path().join(format!("out/jdv_{VERSION}_all.deb")),
        "the printed path"
    );
    assert!(deb.is_file());
    deb
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_control_fields_are_the_transitional_packages() {
    let t = TempDir::new();
    let deb = transitional(&t);
    let control = run(Command::new("dpkg-deb").arg("--field").arg(&deb));
    let expected = format!(
        "Package: jdv\nVersion: {VERSION}\nArchitecture: all\nSection: oldlibs\nPriority: optional\n\
         Depends: jollydv (>= {VERSION})\nMaintainer: {MAINTAINER}\n\
         Description: transitional package for jollydv\n \
         The jdv package is now called jollydv. This package upgrades jdv to it.\n \
         It can be removed once jollydv is installed.\n"
    );
    assert_eq!(control, expected);
}

#[test]
fn the_files_are_the_copyright_file_and_the_changelog() {
    let t = TempDir::new();
    let deb = transitional(&t);
    let listing = run(Command::new("dpkg-deb").arg("--contents").arg(&deb));
    let files: Vec<&str> = listing
        .lines()
        .filter(|l| l.starts_with('-'))
        .map(|l| l.split_whitespace().last().unwrap())
        .collect();
    assert_eq!(
        files,
        [
            "./usr/share/doc/jdv/changelog.gz",
            "./usr/share/doc/jdv/copyright"
        ],
        "{listing}"
    );
    let x = t.path().join("x");
    run(Command::new("dpkg-deb").arg("-x").arg(&deb).arg(&x));
    assert_eq!(
        fs::read_to_string(x.join("usr/share/doc/jdv/copyright")).unwrap(),
        COPYRIGHT
    );
    let changelog = run(Command::new("gunzip")
        .arg("-c")
        .arg(x.join("usr/share/doc/jdv/changelog.gz")));
    assert!(
        changelog.starts_with(&format!("jdv ({VERSION}) noble; urgency=medium\n")),
        "{changelog}"
    );
    assert!(
        changelog.contains(&format!("\n -- {MAINTAINER}  ")),
        "{changelog}"
    );
    // The control area: control, md5sums (both files) and the postrm, nothing else.
    let c = t.path().join("c");
    run(Command::new("dpkg-deb").arg("-e").arg(&deb).arg(&c));
    let mut names: Vec<String> = fs::read_dir(&c)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["control", "md5sums", "postrm"]);
    let md5sums = fs::read_to_string(c.join("md5sums")).unwrap();
    assert!(
        md5sums.ends_with("  usr/share/doc/jdv/copyright\n"),
        "{md5sums}"
    );
    assert_eq!(md5sums.lines().count(), 2, "{md5sums}");
}

#[test]
fn the_postrm_calls_db_purge_on_purge_only() {
    let t = TempDir::new();
    let deb = transitional(&t);
    let c = t.path().join("c");
    run(Command::new("dpkg-deb").arg("-e").arg(&deb).arg(&c));
    let text = fs::read_to_string(c.join("postrm")).unwrap();
    assert!(text.starts_with("#!/bin/sh\n"), "{text}");
    let words: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .collect();
    for word in ["deb-systemd-helper", "systemctl", "rm", "rmdir"] {
        assert!(!words.contains(&word), "the postrm runs {word}");
    }
    let confmodule = t.path().join("confmodule");
    let log = t.path().join("calls.log");
    fs::write(
        &confmodule,
        format!("db_purge() {{ echo db_purge >> '{}'; }}\n", log.display()),
    )
    .unwrap();
    let postrm = t.path().join("postrm");
    let rewritten = text.replace(
        "/usr/share/debconf/confmodule",
        confmodule.to_str().unwrap(),
    );
    assert_ne!(rewritten, text, "the postrm names no confmodule");
    fs::write(&postrm, rewritten).unwrap();
    for (arg, calls) in [("remove", ""), ("upgrade", ""), ("purge", "db_purge\n")] {
        let _ = fs::remove_file(&log);
        let out = Command::new("/bin/sh")
            .arg(&postrm)
            .arg(arg)
            .output()
            .unwrap();
        assert!(out.status.success(), "postrm {arg}: {out:?}");
        assert_eq!(fs::read_to_string(&log).unwrap_or_default(), calls, "{arg}");
    }
}

fn assert_refused(t: &TempDir, from: &Path, cause: &str) {
    let out = build(t, from);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains(cause), "{err}");
    assert!(out.stdout.is_empty());
    assert_eq!(fs::read_dir(t.path().join("out")).unwrap().count(), 0);
}

#[test]
fn a_package_that_isnt_jollydv_is_refused() {
    let t = TempDir::new();
    let from = stub_package(&t, "jdv", Some(COPYRIGHT));
    assert_refused(&t, &from, "is jdv, not jollydv");
}

#[test]
fn a_package_with_no_copyright_file_is_refused() {
    let t = TempDir::new();
    let from = stub_package(&t, "jollydv", None);
    assert_refused(&t, &from, "no /usr/share/doc/jollydv/copyright");
}
