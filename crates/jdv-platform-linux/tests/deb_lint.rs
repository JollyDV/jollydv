//! Lintian: `lint-deb.sh` and the packed overrides. The real lintian runs only with `JDV_LINTIAN=1` (the
//! package workflow, or a host with lintian installed).
#![cfg(unix)]

mod common;

use common::{TempDir, build_deb, deb_dir, fake_path, fake_tool};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Output};

/// The stub-built packages are not named like the real one, so they skip the control rules.
fn lint(deb: &Path, path: &str) -> Output {
    Command::new("/bin/bash")
        .arg(deb_dir().join("lint-deb.sh"))
        .arg("--no-control")
        .arg(deb)
        .env("PATH", path)
        .output()
        .unwrap()
}

fn lint_control(deb: &Path, path: &str) -> Output {
    Command::new("/bin/bash")
        .arg(deb_dir().join("lint-deb.sh"))
        .arg(deb)
        .env("PATH", path)
        .output()
        .unwrap()
}

#[test]
fn without_lintian_it_exits_2_saying_so() {
    let t = TempDir::new();
    let empty = t.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let out = lint(Path::new("x.deb"), empty.to_str().unwrap());
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains("lintian is missing"), "{err}");
}

#[test]
fn it_runs_lintian_with_the_flags_and_passes_its_status_through() {
    for (body, code) in [("", 0), ("exit 3", 3)] {
        let t = TempDir::new();
        fake_tool(&t, "lintian", body);
        let deb = t.path().join("jdv_1_amd64.deb");
        let out = lint(&deb, &fake_path(&t));
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        let calls = fs::read_to_string(t.path().join("calls.log")).unwrap();
        assert_eq!(
            calls,
            format!(
                "lintian --fail-on error,warning --no-tag-display-limit {}\n",
                deb.display()
            )
        );
    }
}

/// The package's audio fields (libpulse0, and a sound server only recommended), read with a fake `dpkg-deb -f`.
#[test]
fn the_audio_fields_are_checked_on_a_jollydv_package() {
    const DEP: &str = "libc6, libpulse0 (>= 16), libx11-6";
    const REC: &str = "firefox, pipewire-pulse | pulseaudio";
    // (case, package, Depends, Recommends, Breaks, field named in the failure; None = passes)
    type Case = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
    );
    let cases: [Case; 8] = [
        ("good", "jollydv", DEP, REC, "jdv (<< 0.2.0~)", None),
        ("other package", "jdv", "libc6", "firefox", "", None),
        ("no libpulse0", "jollydv", "libc6", REC, "", Some("Depends")),
        (
            "reordered",
            "jollydv",
            DEP,
            "firefox, pulseaudio | pipewire-pulse",
            "",
            Some("Recommends"),
        ),
        ("missing", "jollydv", DEP, "firefox", "", Some("Recommends")),
        (
            "pipewire-audio recommended",
            "jollydv",
            DEP,
            "firefox, pipewire-pulse | pulseaudio, pipewire-audio",
            "",
            Some("Recommends"),
        ),
        (
            "pipewire-audio broken",
            "jollydv",
            DEP,
            REC,
            "pipewire-audio",
            Some("Breaks"),
        ),
        (
            "pulseaudio depended on",
            "jollydv",
            "libc6, libpulse0, pulseaudio",
            REC,
            "",
            Some("Depends"),
        ),
    ];
    for (name, pkg, dep, rec, breaks, want) in cases {
        let t = TempDir::new();
        fake_tool(&t, "lintian", "");
        let body = format!(
            "case \"$3\" in Package) echo '{pkg}';; Depends) echo '{dep}';; Recommends) echo '{rec}';; Breaks) echo '{breaks}';; esac"
        );
        fake_tool(&t, "dpkg-deb", &body);
        let out = lint_control(&t.path().join("jollydv.deb"), &fake_path(&t));
        let err = String::from_utf8_lossy(&out.stderr);
        match want {
            None => assert_eq!(out.status.code(), Some(0), "{name}: {err}"),
            Some(field) => {
                assert_eq!(out.status.code(), Some(1), "{name}: {err}");
                assert!(err.contains(&format!("{field}: ")), "{name}: {err}");
            }
        }
    }
}

/// The package and release workflows run it as `deb/lint-deb.sh <deb>`, not through bash, so it must be executable.
#[test]
fn lint_deb_sh_runs_directly() {
    let t = TempDir::new();
    fake_tool(&t, "lintian", "");
    let out = Command::new(deb_dir().join("lint-deb.sh"))
        .arg("--no-control")
        .arg(t.path().join("jdv_1_amd64.deb"))
        .env("PATH", fake_path(&t))
        .output();
    assert_eq!(out.map(|o| o.status.code()).ok(), Some(Some(0)));
}

/// Policy §5.6.13 (lintian's `extended-description-line-too-long`): every control.in line under 80 columns.
#[test]
fn control_lines_fit_in_80_columns() {
    let text = fs::read_to_string(deb_dir().join("control.in")).unwrap();
    for l in text.lines() {
        assert!(l.len() < 80, "{} columns: {l}", l.len());
    }
}

/// One comment, saying why, directly above every override.
#[test]
fn every_override_has_a_comment_above_it() {
    let text = fs::read_to_string(deb_dir().join("lintian-overrides")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut n = 0;
    for (i, l) in lines.iter().enumerate() {
        if l.trim().is_empty() || l.starts_with('#') {
            continue;
        }
        n += 1;
        // The package's name prefixes each tag.
        assert!(l.starts_with("jollydv: "), "not a jollydv override: {l}");
        assert!(
            i > 0 && lines[i - 1].starts_with("# ") && lines[i - 1].len() > 10,
            "no reason above {l}"
        );
    }
    assert!(n > 0, "no override");
}

/// The documentation tag is overridden, and the systemctl comment names daemon-reload.
#[test]
fn overrides_hold_the_documentation_tag_and_reason() {
    let text = fs::read_to_string(deb_dir().join("lintian-overrides")).unwrap();
    assert!(
        text.lines()
            .any(|l| l == "jollydv: package-contains-documentation-outside-usr-share-doc")
    );
    let lines: Vec<&str> = text.lines().collect();
    let i = lines
        .iter()
        .position(|l| *l == "jollydv: maintainer-script-calls-systemctl")
        .unwrap();
    let mut j = i;
    while j > 0 && lines[j - 1].starts_with('#') {
        j -= 1;
    }
    assert!(lines[j..i].join(" ").contains("daemon-reload"));
}

#[test]
fn the_overrides_are_packed_byte_for_byte() {
    let t = TempDir::new();
    let deb = build_deb(&t);
    let x = t.path().join("x");
    let st = Command::new("dpkg-deb")
        .arg("-x")
        .arg(&deb)
        .arg(&x)
        .status()
        .unwrap();
    assert!(st.success());
    let packed = x.join("usr/share/lintian/overrides/jollydv");
    assert_eq!(
        fs::read(&packed).unwrap(),
        fs::read(deb_dir().join("lintian-overrides")).unwrap()
    );
    assert_eq!(fs::metadata(&packed).unwrap().mode() & 0o7777, 0o644);
}

/// The real lintian passes on the stub-built package, and with the overrides ignored it reports no error, so no
/// error (about the maintainer scripts, the conffiles, the permissions or anything else) is overridden.
#[test]
fn real_lintian_passes_on_the_stub_built_package() {
    if std::env::var("JDV_LINTIAN").as_deref() != Ok("1") {
        eprintln!("lintian test off (JDV_LINTIAN unset)");
        return;
    }
    let t = TempDir::new();
    let deb = build_deb(&t);
    let out = lint(&deb, &std::env::var("PATH").unwrap());
    assert!(
        out.status.success(),
        "lint-deb.sh failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new("lintian")
        .args([
            "--no-override",
            "--fail-on",
            "error",
            "--no-tag-display-limit",
        ])
        .arg(&deb)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "an error is overridden:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// lint-deb.sh passes on the transitional package, built from the stub-built package, so it carries the real
/// copyright file.
#[test]
fn real_lintian_passes_on_the_transitional_package() {
    if std::env::var("JDV_LINTIAN").as_deref() != Ok("1") {
        eprintln!("lintian test off (JDV_LINTIAN unset)");
        return;
    }
    let t = TempDir::new();
    let deb = build_deb(&t);
    let script = r#"set -e
        dpkg-deb -R "$1" "$2/stub"
        sed -i 's/^Package: jdv$/Package: jollydv/' "$2/stub/DEBIAN/control"
        [ ! -d "$2/stub/usr/share/doc/jdv" ] || mv "$2/stub/usr/share/doc/jdv" "$2/stub/usr/share/doc/jollydv"
        dpkg-deb --root-owner-group --build "$2/stub" "$2/jollydv.deb" >&2
        bash "$3" --from "$2/jollydv.deb" --out "$2/trans""#;
    let out = Command::new("bash")
        .args(["-c", script, "stub"])
        .arg(&deb)
        .arg(t.path())
        .arg(deb_dir().join("build-transitional-deb.sh"))
        .env("TMPDIR", t.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "build-transitional-deb.sh failed: {out:?}"
    );
    let trans = String::from_utf8(out.stdout).unwrap();
    let out = lint(Path::new(trans.trim()), &std::env::var("PATH").unwrap());
    assert!(
        out.status.success(),
        "lint-deb.sh failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
