//! OpenH264 on, off and its status, on real files in a temporary directory, with
//! fixtures compressed by the `bzip2` tool at run time and a test pin.

mod common;

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{Call, Fake, Machine};
use jdv_platform_win_setup::openh264::{self, CISCO_NOTICE, Enabled, PIN, Pin};
use jdv_platform_win_setup::plan::OPENH264_PIN;
use jdv_platform_win_setup::system::{SysResult, SystemError};

/// A directory of its own under the system's temporary directory, removed on drop.
struct TempDir(PathBuf);

#[rustfmt::skip]
impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("jdv-openh264-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn target(&self) -> PathBuf { self.0.join("openh264.dll") }
    /// The names in the directory, sorted.
    fn names(&self) -> Vec<String> {
        let mut v: Vec<_> = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
}

#[rustfmt::skip]
impl Drop for TempDir { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

/// `bytes` compressed by the `bzip2` tool.
#[rustfmt::skip]
fn bzip2(bytes: &[u8]) -> Vec<u8> {
    let mut child = Command::new("bzip2").args(["-c", "-9"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("bzip2");
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    out.stdout
}

/// A pin for `dll` with the given cap.
#[rustfmt::skip]
fn pin_for(dll: &[u8], cap: u64) -> Pin {
    Pin { url: "https://download.invalid/x.dll.bz2", sha256: Box::leak(openh264::sha256_hex(dll).into_boxed_str()), cap }
}

/// A fake whose `fetch` fails with `error`.
fn fetch_fails(error: &str) -> Fake {
    let mut fake = Fake::new(Machine::clean());
    fake.fail(|c| matches!(c, Call::Fetch(_)), SystemError(error.into()));
    fake
}

/// A fetch that writes `body` where curl's `--output` names.
fn serving(body: Vec<u8>) -> impl FnOnce(&[String]) -> SysResult<()> {
    move |args: &[String]| {
        let at = args.iter().position(|a| a == "--output").unwrap();
        fs::write(&args[at + 1], body).map_err(|e| SystemError(e.to_string()))
    }
}

fn dll() -> Vec<u8> {
    (0..3000u32).flat_map(|i| (i % 251).to_le_bytes()).collect()
}

#[test]
fn enable_places_the_decompressed_file_and_leaves_no_temporary() {
    let (d, dll) = (TempDir::new("enable"), dll());
    let pin = pin_for(&dll, 1 << 20);
    assert_eq!(openh264::status(&pin, &d.target()), "off");
    let got = openh264::enable_with(&pin, &d.target(), serving(bzip2(&dll))).unwrap();
    assert_eq!(got, Enabled::Placed);
    assert_eq!(fs::read(d.target()).unwrap(), dll);
    assert_eq!(d.names(), ["openh264.dll"]);
    assert_eq!(openh264::status(&pin, &d.target()), "on");
}

#[test]
fn a_matching_target_is_kept_with_no_fetch() {
    let (d, dll) = (TempDir::new("keep"), dll());
    fs::write(d.target(), &dll).unwrap();
    let mut fake = Fake::new(Machine::clean());
    let got = openh264::enable(&pin_for(&dll, 1 << 20), &d.target(), &mut fake).unwrap();
    assert_eq!(got, Enabled::Kept);
    assert!(!fake.log.iter().any(|c| matches!(c, Call::Fetch(_))));
    assert_eq!(d.names(), ["openh264.dll"]);
}

/// A failed enable leaves the target as it was and no temporary beside it.
fn fails_leaving_the_target(name: &str, pin: &Pin, fetch: impl FnOnce(&[String]) -> SysResult<()>) {
    let d = TempDir::new(name);
    fs::write(d.target(), b"the old file").unwrap();
    assert!(openh264::enable_with(pin, &d.target(), fetch).is_err());
    assert_eq!(fs::read(d.target()).unwrap(), b"the old file");
    assert_eq!(d.names(), ["openh264.dll"]);
}

#[test]
fn a_wrong_hash_changes_nothing() {
    let pin = pin_for(b"another file", 1 << 20);
    fails_leaving_the_target("hash", &pin, serving(bzip2(&dll())));
}

#[test]
fn a_failed_fetch_changes_nothing() {
    let d = TempDir::new("fetch");
    fs::write(d.target(), b"the old file").unwrap();
    let mut fake = fetch_fails("curl: (22) 404");
    let pin = pin_for(&dll(), 1 << 20);
    assert!(openh264::enable(&pin, &d.target(), &mut fake).is_err());
    assert_eq!(fs::read(d.target()).unwrap(), b"the old file");
    assert_eq!(d.names(), ["openh264.dll"]);

    // A curl that fails after writing part of the file.
    let partial = |args: &[String]| {
        serving(b"BZh9partial".to_vec())(args)?;
        Err(SystemError("curl: (28) timed out".into()))
    };
    fails_leaving_the_target("partial", &pin, partial);
}

#[test]
fn a_corrupt_stream_changes_nothing() {
    let dll = dll();
    let mut body = bzip2(&dll);
    let mid = body.len() / 2;
    body[mid] ^= 0xff;
    fails_leaving_the_target("corrupt", &pin_for(&dll, 1 << 20), serving(body));
    fails_leaving_the_target("not-bzip2", &pin_for(&dll, 1 << 20), serving(dll.clone()));
}

#[test]
fn a_stream_decompressing_past_the_cap_changes_nothing() {
    // The pin's hash is the bomb's own, so only the cap stops it.
    let bomb = vec![0u8; 64 * 1024];
    fails_leaving_the_target("cap", &pin_for(&bomb, 4096), serving(bzip2(&bomb)));
}

#[test]
fn curl_runs_with_disable_first_then_the_https_flags_and_caps() {
    let d = TempDir::new("args");
    let mut fake = fetch_fails("offline");
    assert!(openh264::enable(&PIN, &d.target(), &mut fake).is_err());
    #[rustfmt::skip]
    let args = fake.log.iter().find_map(|c| if let Call::Fetch(a) = c { Some(a.clone()) } else { None }).unwrap();
    #[rustfmt::skip]
    let flags = ["--disable", "--fail", "--proto", "=https", "--proto-redir", "=https", "--max-time", "120",
                 "--max-filesize", "4194304", "--output"];
    assert_eq!(args[..flags.len()], flags);
    let output = Path::new(&args[flags.len()]);
    assert_eq!(output.parent(), Some(d.0.as_path()));
    assert_ne!(output, d.target());
    assert_eq!(args[flags.len() + 1..], [PIN.url]);
}

#[test]
fn disable_removes_the_file_and_status_says_off() {
    let (d, dll) = (TempDir::new("disable"), dll());
    let pin = pin_for(&dll, 1 << 20);
    fs::write(d.target(), &dll).unwrap();
    assert_eq!(openh264::status(&pin, &d.target()), "on");
    openh264::disable(&d.target()).unwrap();
    assert!(d.names().is_empty());
    assert_eq!(openh264::status(&pin, &d.target()), "off");
    openh264::disable(&d.target()).unwrap(); // already off
}

#[test]
fn the_shipped_pin() {
    #[rustfmt::skip]
    assert_eq!(PIN.url, "https://ciscobinary.openh264.org/openh264-2.6.0-win64.dll.bz2");
    assert_eq!(PIN.cap, 4_194_304);
    assert_eq!(PIN.sha256, OPENH264_PIN);
    let cisco = "OpenH264 Video Codec provided by Cisco Systems, Inc.";
    assert_eq!(CISCO_NOTICE, cisco);
}

#[test]
fn the_pin_equals_jdvds_windows_pin() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../jdvd/src/capability.rs");
    let text = fs::read_to_string(path).unwrap();
    let at = text
        .find("pub const OPENH264_SHA256_WIN64")
        .expect("jdvd's Windows pin");
    let after = &text[at..];
    let quoted = after.split('"').nth(1).unwrap();
    assert_eq!(quoted, PIN.sha256);
}
