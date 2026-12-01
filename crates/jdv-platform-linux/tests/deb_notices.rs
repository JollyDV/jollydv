//! Third-party licence texts of what the binaries link in: `notices.py` against a fake `cargo`
//! printing fixture metadata, fixture source directories and a fixture `package-lock.json`.
#![cfg(unix)]

mod common;

use common::{TempDir, deb_dir, fake_path, fake_tool, script_copy};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// What the fake `cargo metadata` prints, `@` standing for `<t>/src`. jdv-core is a workspace member that jdvd
/// reaches; cc is build-only (and libc only through it), tempfile dev-only, noext both dev and normal.
const META: &str = r#"{"workspace_members":["jdvd","jdv-agent","jdv-cli","jdv-core"],"packages":[
{"id":"jdvd","name":"jdvd","version":"0.1.0","license":"Apache-2.0","manifest_path":"@/jdvd/Cargo.toml"},
{"id":"jdv-agent","name":"jdv-agent","version":"0.1.0","license":"Apache-2.0","manifest_path":"@/jdv-agent/Cargo.toml"},
{"id":"jdv-cli","name":"jdv-cli","version":"0.1.0","license":"Apache-2.0","manifest_path":"@/jdv-cli/Cargo.toml"},
{"id":"jdv-core","name":"jdv-core","version":"0.1.0","license":"Apache-2.0","manifest_path":"@/jdv-core/Cargo.toml"},
{"id":"serde","name":"serde","version":"1.0.0","license":"MIT OR Apache-2.0","manifest_path":"@/serde/Cargo.toml"},
{"id":"noext","name":"noext","version":"0.2.0","license":"MIT","manifest_path":"@/noext/Cargo.toml"},
{"id":"cc","name":"cc","version":"1.0.0","license":"MIT","manifest_path":"@/cc/Cargo.toml"},
{"id":"libc","name":"libc","version":"0.2.0","license":"MIT","manifest_path":"@/libc/Cargo.toml"},
{"id":"tempfile","name":"tempfile","version":"3.0.0","license":"MIT","manifest_path":"@/tempfile/Cargo.toml"}
],"resolve":{"nodes":[
{"id":"jdvd","deps":[{"pkg":"jdv-core","dep_kinds":[{"kind":null}]},{"pkg":"cc","dep_kinds":[{"kind":"build"}]}]},
{"id":"jdv-agent","deps":[{"pkg":"tempfile","dep_kinds":[{"kind":"dev"}]}]},
{"id":"jdv-cli","deps":[{"pkg":"noext","dep_kinds":[{"kind":"dev"},{"kind":null}]}]},
{"id":"jdv-core","deps":[{"pkg":"serde","dep_kinds":[{"kind":null,"target":null}]}]},
{"id":"cc","deps":[{"pkg":"libc","dep_kinds":[{"kind":null}]}]},
{"id":"serde","deps":[]},{"id":"noext","deps":[]},{"id":"libc","deps":[]},{"id":"tempfile","deps":[]}
]}}"#;

fn source(t: &Path, name: &str, files: &[(&str, &str)]) {
    let dir = t.join("src").join(name);
    fs::create_dir_all(dir.join("LICENSES")).unwrap(); // a directory, not a file: left out
    fs::write(dir.join("Cargo.toml"), "").unwrap();
    fs::write(dir.join("README.md"), "not a licence\n").unwrap();
    for (f, text) in files {
        fs::write(dir.join(f), text).unwrap();
    }
}

/// The fixture tree in `t`, `notices.py` copied to `t` and run on it with the fake `cargo` on `PATH`. With
/// `extra`, `notices-extra/noext.txt` gives the text of the one crate without a licence file.
fn run(t: &TempDir, extra: bool) -> Output {
    run_with(t, extra, &[])
}

/// `run` with `flags` before the tree and output arguments.
fn run_with(t: &TempDir, extra: bool, flags: &[&str]) -> Output {
    let p = t.path();
    let meta = p.join("meta.json");
    fs::write(
        &meta,
        META.replace('@', &p.join("src").display().to_string()),
    )
    .unwrap();
    fake_tool(t, "cargo", &format!("cat '{}'", meta.display()));
    for m in ["jdvd", "jdv-agent", "jdv-cli", "jdv-core"] {
        source(p, m, &[("LICENSE", "licence text of jdv\n")]);
    }
    source(
        p,
        "serde",
        &[
            ("LICENSE-MIT", "serde MIT text\n"),
            ("LICENSE-APACHE", "serde Apache text\n"),
        ],
    );
    source(p, "noext", &[]);
    for c in ["cc", "libc", "tempfile"] {
        source(p, c, &[("LICENSE", &format!("{c} licence text\n"))]);
    }
    let web = p.join("tree/web");
    for (pkg, text) in [("fzstd", "fzstd MIT text\n"), ("vite", "vite text\n")] {
        fs::create_dir_all(web.join("node_modules").join(pkg)).unwrap();
        fs::write(web.join("node_modules").join(pkg).join("LICENSE"), text).unwrap();
    }
    fs::write(
        web.join("package-lock.json"),
        r#"{"lockfileVersion":3,"packages":{
            "":{"name":"jdv-web","version":"0.0.0","license":"Apache-2.0"},
            "node_modules/fzstd":{"version":"0.1.1","license":"MIT"},
            "node_modules/vite":{"version":"8.3.6","license":"MIT","dev":true}}}"#,
    )
    .unwrap();
    let script = script_copy(t, "notices.py", &[]);
    if extra {
        fs::create_dir_all(p.join("notices-extra")).unwrap();
        fs::write(p.join("notices-extra/noext.txt"), "noext extra MIT text\n").unwrap();
    }
    let _ = fs::remove_file(p.join("notices.txt"));
    Command::new("python3")
        .arg("-I")
        .arg(script)
        .args(flags)
        .arg(p.join("tree"))
        .arg(p.join("notices.txt"))
        .env("PATH", fake_path(t))
        .output()
        .unwrap()
}

fn notices(t: &TempDir) -> String {
    let out = run(t, true);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    fs::read_to_string(t.path().join("notices.txt")).unwrap()
}

#[test]
fn the_heading_names_jollydv() {
    let t = TempDir::new();
    let text = notices(&t);
    assert_eq!(
        text.lines().next(),
        Some("Third-party licences for JollyDV"),
        "{text}"
    );
}

#[test]
fn normal_dependencies_are_listed_with_their_texts_in_order() {
    let t = TempDir::new();
    let text = notices(&t);
    for s in [
        "serde 1.0.0\nLicense: MIT OR Apache-2.0\n",
        "serde MIT text",
        "serde Apache text",
        "--- LICENSE-APACHE ---",
        "noext 0.2.0\nLicense: MIT\n",
        "fzstd 0.1.1\nLicense: MIT\n",
        "fzstd MIT text",
    ] {
        assert!(text.contains(s), "missing {s:?} in\n{text}");
    }
    let at = |s: &str| text.find(s).unwrap();
    assert!(at("\nfzstd 0.1.1") < at("\nnoext 0.2.0") && at("\nnoext 0.2.0") < at("\nserde 1.0.0"));
    assert!(text.find("not a licence").is_none(), "README packed");
    let calls = fs::read_to_string(t.path().join("calls.log")).unwrap();
    assert!(
        calls.contains(
            "cargo metadata --format-version 1 --locked --filter-platform x86_64-unknown-linux-gnu"
        ),
        "{calls}"
    );
}

#[test]
fn dev_only_build_only_and_workspace_packages_are_left_out() {
    let t = TempDir::new();
    let text = notices(&t);
    for s in [
        "tempfile",
        "cc ",
        "libc",
        "vite",
        "jdv-core",
        "jdvd",
        "jdv-web",
        "licence text of jdv",
    ] {
        assert!(!text.contains(s), "{s:?} listed in\n{text}");
    }
}

#[test]
fn a_package_without_a_licence_file_takes_its_extra_file() {
    let t = TempDir::new();
    let text = notices(&t);
    assert!(text.contains("--- notices-extra/noext.txt ---\n\nnoext extra MIT text\n"));
}

#[test]
fn a_package_without_a_licence_file_or_extra_file_fails_naming_it() {
    let t = TempDir::new();
    let out = run(&t, false);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("noext 0.2.0"), "{err}");
    assert!(!err.contains("serde"), "{err}");
    assert!(!t.path().join("notices.txt").exists());
}

/// `notices-extra/<name>.bundled.txt` in `t`, next to where `run` puts the script.
fn bundled(t: &TempDir, name: &str, text: &str) {
    fs::create_dir_all(t.path().join("notices-extra")).unwrap();
    fs::write(
        t.path().join(format!("notices-extra/{name}.bundled.txt")),
        text,
    )
    .unwrap();
}

/// The text of code a package bundles comes after the package's own.
#[test]
fn a_bundled_text_follows_the_packages_own_licence_files() {
    let t = TempDir::new();
    let plain = notices(&t);
    bundled(&t, "serde", "libfoo text\n");
    bundled(&t, "noext", "libbar text\n");
    let serde = "\n--- LICENSE-MIT ---\n\nserde MIT text\n";
    let noext = "\n--- notices-extra/noext.txt ---\n\nnoext extra MIT text\n";
    let want = plain
        .replace(
            serde,
            &format!("{serde}\n\n--- notices-extra/serde.bundled.txt ---\n\nlibfoo text\n"),
        )
        .replace(
            noext,
            &format!("{noext}\n\n--- notices-extra/noext.bundled.txt ---\n\nlibbar text\n"),
        );
    assert_eq!(notices(&t), want);
    assert_eq!(want.matches(".bundled.txt ---").count(), 2, "{want}");
}

/// A `.bundled.txt` is no licence of the package's own (a package without one still fails).
#[test]
fn a_package_with_only_a_bundled_text_fails_naming_it() {
    let t = TempDir::new();
    bundled(&t, "noext", "libbar text\n");
    let out = run(&t, false);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("noext 0.2.0"), "{err}");
    assert!(!err.contains("serde"), "{err}");
    assert!(!t.path().join("notices.txt").exists());
}

/// Without a `.bundled.txt` the file is what it was, byte for byte.
#[test]
fn a_run_without_a_bundled_text_is_unchanged() {
    let t = TempDir::new();
    let rule = "=".repeat(78);
    let want = format!(
        "Third-party licences for JollyDV\n\n\
         {rule}\nfzstd 0.1.1\nLicense: MIT\n\n\n--- LICENSE ---\n\nfzstd MIT text\n\n\
         {rule}\nnoext 0.2.0\nLicense: MIT\n\n\n--- notices-extra/noext.txt ---\n\nnoext extra MIT text\n\n\
         {rule}\nserde 1.0.0\nLicense: MIT OR Apache-2.0\n\n\n--- LICENSE-APACHE ---\n\nserde Apache text\n\n\n\
         --- LICENSE-MIT ---\n\nserde MIT text\n"
    );
    assert_eq!(notices(&t), want);
}

/// libopus's whole COPYING, to its patent-licence paragraph.
#[test]
fn the_libopus_text_is_whole() {
    let text = fs::read_to_string(deb_dir().join("notices-extra/opusic-sys.bundled.txt")).unwrap();
    assert!(text.starts_with("Copyright 2001-2023 Xiph.Org"), "{text}");
    assert!(text.contains("royalty-free patent licenses"), "{text}");
    for n in ["1524", "1914", "1526"] {
        let link = format!("https://datatracker.ietf.org/ipr/{n}/\n");
        assert!(text.contains(&link), "{link} not in\n{text}");
    }
    assert!(text.ends_with("ipr/1526/\n"), "{text}");
    assert_eq!(text.len(), 1945, "not upstream's COPYING, byte for byte");
}

/// `--no-versions` drops each version and nothing else.
#[test]
fn no_versions_prints_no_version_and_otherwise_the_same() {
    let t = TempDir::new();
    let plain = notices(&t);
    let script = t.path().join("notices.py");
    let nv = t.path().join("nv.txt");
    let out = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .arg("--no-versions")
        .arg(t.path().join("tree"))
        .arg(&nv)
        .env("PATH", fake_path(&t))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let nv = fs::read_to_string(&nv).unwrap();
    for v in ["1.0.0", "0.2.0", "0.1.1"] {
        assert!(!nv.contains(v), "{v} in\n{nv}");
    }
    let want = plain
        .replace("serde 1.0.0\n", "serde\n")
        .replace("noext 0.2.0\n", "noext\n")
        .replace("fzstd 0.1.1\n", "fzstd\n");
    assert_eq!(nv, want);
}

/// `--target` reaches `cargo metadata`.
#[test]
fn target_is_passed_to_cargo_metadata() {
    let t = TempDir::new();
    let out = run_with(&t, true, &["--target", "x86_64-pc-windows-msvc"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = fs::read_to_string(t.path().join("calls.log")).unwrap();
    assert!(
        calls.contains("--filter-platform x86_64-pc-windows-msvc"),
        "{calls}"
    );
    assert!(!calls.contains("x86_64-unknown-linux-gnu"), "{calls}");
}

/// `--package` picks the roots.
#[test]
fn package_picks_the_roots() {
    let t = TempDir::new();
    let out = run_with(&t, true, &["--package", "jdv-core"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(t.path().join("notices.txt")).unwrap();
    assert!(text.contains("serde 1.0.0"), "{text}");
    assert!(!text.contains("noext"), "{text}");
}

/// The defaults are the old behaviour, byte for byte.
#[test]
fn explicit_defaults_equal_no_flags() {
    let t = TempDir::new();
    let plain = notices(&t);
    let args = [
        "--target",
        "x86_64-unknown-linux-gnu",
        "--package",
        "jdvd",
        "--package",
        "jdv-agent",
        "--package",
        "jdv-cli",
    ];
    assert!(run_with(&t, true, &args).status.success());
    assert_eq!(
        fs::read(t.path().join("notices.txt")).unwrap(),
        plain.into_bytes()
    );
}

#[test]
fn two_runs_give_identical_output() {
    let t = TempDir::new();
    let a = notices(&t);
    let b = notices(&t);
    assert_eq!(a, b);
}
