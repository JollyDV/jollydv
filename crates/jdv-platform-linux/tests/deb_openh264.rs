//! The OpenH264 helper: rewritten copies of `jdv-openh264.sh`, with
//! the target directory in the test's temporary directory and a fake `curl` serving a bz2 of known bytes.
#![cfg(unix)]

mod common;

use common::{TempDir, build_deb, deb_dir, fake_path, fake_tool, script_copy};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const LIB: &[u8] = b"known OpenH264 bytes\n";
const OTHER: &[u8] = b"an earlier, different file\n";
const URL: &str = "https://ciscobinary.openh264.org/libopenh264-2.6.0-linux64.8.so.bz2";
const CURL_FLAGS: &[&str] = &[
    "--fail",
    "--proto =https",
    "--proto-redir =https",
    "--max-time 120",
    "--max-filesize 4194304",
];

fn shipped() -> String {
    fs::read_to_string(deb_dir().join("jdv-openh264.sh")).unwrap()
}

/// The value of the shipped script's `NAME=` line.
fn constant(name: &str) -> String {
    let text = shipped();
    let prefix = format!("{name}=");
    let line = text.lines().find(|l| l.starts_with(&prefix)).expect(name);
    line[prefix.len()..].to_string()
}

/// The first `"..."` after `name` in `text`.
fn quoted_after(text: &str, name: &str) -> String {
    let rest = &text[text.find(name).expect(name)..];
    rest.split('"').nth(1).expect(name).to_string()
}

fn crate_src(rel: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap()
}

/// Runs `cmd` with `input` on stdin; it must succeed. Returns stdout.
fn pipe(cmd: &mut Command, input: &[u8]) -> Vec<u8> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{cmd:?} failed");
    out.stdout
}

fn sha256_hex(bytes: &[u8]) -> String {
    let out = String::from_utf8(pipe(&mut Command::new("sha256sum"), bytes)).unwrap();
    out.split_whitespace().next().unwrap().to_string()
}

/// A rewritten copy whose target is `<t>/lib/libopenh264.so` and whose pin is `pin`, and a fake `curl` that
/// prints `<t>/payload` or, if there is none, fails as curl does on an HTTP error.
struct Helper {
    t: TempDir,
    script: PathBuf,
}

impl Helper {
    fn new(pin: &str) -> Helper {
        let t = TempDir::new();
        let lib = t.path().join("lib");
        fs::create_dir(&lib).unwrap();
        let lib = lib.display().to_string();
        let real = constant("SHA256");
        let script = script_copy(
            &t,
            "jdv-openh264.sh",
            &[("/usr/lib/jdv", &lib), (&real, pin)],
        );
        let payload = t.path().join("payload");
        let body = format!(
            "[ -e '{0}' ] || {{ echo 'curl: (22) 404' >&2; exit 22; }}\ncat '{0}'",
            payload.display()
        );
        fake_tool(&t, "curl", &body);
        Helper { t, script }
    }

    /// The pin is the known bytes' hash, and curl serves them bzip2-compressed.
    fn serving_lib() -> Helper {
        let h = Helper::new(&sha256_hex(LIB));
        h.serve(&pipe(Command::new("bzip2").arg("-c"), LIB));
        h
    }

    fn serve(&self, bytes: &[u8]) {
        fs::write(self.t.path().join("payload"), bytes).unwrap();
    }

    fn target(&self) -> PathBuf {
        self.t.path().join("lib/libopenh264.so")
    }

    /// What the target directory holds, by name.
    fn lib_entries(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.t.path().join("lib"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    fn curl_calls(&self) -> Vec<String> {
        let log = fs::read_to_string(self.t.path().join("calls.log")).unwrap_or_default();
        log.lines()
            .filter(|l| l.starts_with("curl "))
            .map(String::from)
            .collect()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new("sh")
            .arg(&self.script)
            .args(args)
            .env("PATH", fake_path(&self.t))
            .output()
            .unwrap()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn enable_installs_the_bytes_0644_with_curls_flags() {
    let h = Helper::serving_lib();
    fs::write(h.target(), OTHER).unwrap(); // an earlier non-matching file is replaced
    let out = h.run(&["enable"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read(h.target()).unwrap(), LIB);
    let mode = fs::metadata(h.target()).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o644);
    assert_eq!(h.lib_entries(), ["libopenh264.so"], "a temporary file left");
    let calls = h.curl_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let call = &calls[0];
    for flag in CURL_FLAGS {
        assert!(call.contains(&format!(" {flag} ")), "{flag} not in {call}");
    }
    assert!(call.ends_with(&format!(" {URL}")), "{call}");

    let out = h.run(&["status"]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "on\n");
}

#[test]
fn a_matching_file_means_no_fetch() {
    let h = Helper::serving_lib();
    fs::write(h.target(), LIB).unwrap();
    let out = h.run(&["enable"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(h.curl_calls().is_empty(), "{:?}", h.curl_calls());
    assert_eq!(fs::read(h.target()).unwrap(), LIB);
}

/// Each failure exits 1, says why, leaves no temporary file and leaves the earlier target as it was.
fn assert_fails_cleanly(h: &Helper, why: &str) {
    fs::write(h.target(), OTHER).unwrap();
    let out = h.run(&["enable"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains(why), "{why} not in {err}");
    assert_eq!(fs::read(h.target()).unwrap(), OTHER);
    assert_eq!(h.lib_entries(), ["libopenh264.so"], "a temporary file left");
}

#[test]
fn a_hash_mismatch_fails_cleanly() {
    // The real pin, which the known bytes don't match.
    let h = Helper::new(&constant("SHA256"));
    h.serve(&pipe(Command::new("bzip2").arg("-c"), LIB));
    assert_fails_cleanly(&h, "SHA-256 mismatch");
}

#[test]
fn a_curl_failure_fails_cleanly() {
    let h = Helper::new(&sha256_hex(LIB)); // no payload: curl exits 22
    assert_fails_cleanly(&h, "download");
    assert_eq!(h.curl_calls().len(), 1);
}

#[test]
fn a_corrupt_bz2_fails_cleanly() {
    let h = Helper::new(&sha256_hex(LIB));
    h.serve(b"this is not bzip2 data");
    assert_fails_cleanly(&h, "not a valid bz2 file");
}

/// The most bytes the decompressed library may have.
const MAX_LIB: usize = 4_194_304;

/// A helper whose pin is the hash of `len` zero bytes, served bzip2-compressed: the bytes are refused only for
/// their size.
fn serving_zeros(len: usize) -> (Helper, Vec<u8>) {
    let lib = vec![0u8; len];
    let h = Helper::new(&sha256_hex(&lib));
    h.serve(&pipe(Command::new("bzip2").arg("-c"), &lib));
    (h, lib)
}

#[test]
fn a_library_over_the_cap_fails_cleanly() {
    let (h, _) = serving_zeros(MAX_LIB + 1);
    assert_fails_cleanly(&h, "over 4194304 bytes");
}

#[test]
fn a_library_of_exactly_the_cap_installs() {
    let (h, lib) = serving_zeros(MAX_LIB);
    let out = h.run(&["enable"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read(h.target()).unwrap(), lib);
    assert_eq!(h.lib_entries(), ["libopenh264.so"], "a temporary file left");
}

#[test]
fn disable_removes_and_status_says_off() {
    let h = Helper::serving_lib();
    let off = |h: &Helper| {
        let out = h.run(&["status"]);
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "off\n");
    };
    off(&h); // absent
    fs::write(h.target(), OTHER).unwrap();
    off(&h); // not the pinned file
    fs::write(h.target(), LIB).unwrap();
    let out = h.run(&["disable"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!h.target().exists());
    off(&h);
    assert!(h.run(&["disable"]).status.success(), "disable twice");
}

#[test]
fn other_arguments_print_the_usage_and_exit_2() {
    let h = Helper::serving_lib();
    for args in [&[][..], &["help"], &["enable", "now"]] {
        let out = h.run(args);
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.starts_with("usage: jdv-openh264 "), "{err}");
        // The usage line names the package's command.
        assert!(err.contains("dpkg-reconfigure jollydv,"), "{err}");
    }
    assert!(h.curl_calls().is_empty());
}

#[test]
fn the_pin_and_path_equal_jdvds_and_the_agents() {
    let capability = crate_src("../jdvd/src/capability.rs");
    assert_eq!(
        constant("SHA256"),
        quoted_after(&capability, "OPENH264_SHA256")
    );
    let agent = crate_src("../jdv-agent/src/main.rs");
    assert_eq!(
        constant("TARGET"),
        quoted_after(&agent, "const OPENH264: &str")
    );
    assert_eq!(constant("URL"), URL);
}

#[test]
fn syntax_and_packed_0755() {
    let st = Command::new("sh")
        .arg("-n")
        .arg(deb_dir().join("jdv-openh264.sh"))
        .status()
        .unwrap();
    assert!(st.success());
    assert!(shipped().starts_with("#!/bin/sh\n"));
    assert!(shipped().lines().any(|l| l == "set -eu"));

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
    let packed = x.join("usr/lib/jdv/jdv-openh264");
    assert_eq!(fs::read_to_string(&packed).unwrap(), shipped());
    let mode = fs::metadata(&packed).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o755);
}
