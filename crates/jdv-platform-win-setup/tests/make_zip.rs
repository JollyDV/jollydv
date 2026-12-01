//! The zip: `package/make-zip.py`, copied with its neighbours into a tree of the
//! repository's shape in a temporary directory and run with `python3 -I` on stub inputs. With the virtual display,
//! every case also packs the driver's four files from `--vdd-dir`, stubs here, and upstream's licence.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use jdv_platform_win_setup::openh264::{PIN, sha256_hex};
use jdv_platform_win_setup::vdd;

const STEM: &str = "jollydv_0.2.0_windows-x64-preview";
const CRATE: &str = "repo/crates/jdv-platform-win-setup";
/// The driver's four stubs under `in/vdd/`, name and bytes: `run()` gives each one's SHA-256 as that file's pin.
#[rustfmt::skip]
const VDD: [(&str, &str); 4] = [("MttVDD.inf", "inf\n"), ("MttVDD.dll", "dll\n"), ("mttvdd.cat", "cat\n"), ("vdd_settings.xml", "settings\n")];

/// A directory of its own under the system's temporary directory, removed on drop.
struct TempDir(PathBuf);

#[rustfmt::skip]
impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("jdv-make-zip-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("out")).unwrap();
        Self(dir)
    }
    fn zip(&self) -> PathBuf { self.0.join(format!("out/{STEM}.zip")) }
    fn put(&self, rel: &str, bytes: &[u8]) {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

#[rustfmt::skip]
impl Drop for TempDir { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

/// A PE stub of a few bytes: `MZ`, `e_lfanew` at 0x3c pointing at `PE\0\0`, then the machine field.
fn pe(machine: u16) -> Vec<u8> {
    let mut b = vec![0u8; 0x40];
    b[..2].copy_from_slice(b"MZ");
    b[0x3c] = 0x40;
    b.extend_from_slice(b"PE\0\0");
    b.extend_from_slice(&machine.to_le_bytes());
    b
}

/// The tree: a copy of the script beside stub scripts, the crate's `openh264.rs` with the pin's hash replaced by
/// `pin`, its `vdd.rs` and `vdd-LICENSE.txt` unchanged, a stub LICENSE at the repository's root, and the stub inputs
/// under `in/`, the driver's four among them.
#[rustfmt::skip]
fn tree(name: &str, pin: &str) -> TempDir {
    let t = TempDir::new(name);
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = fs::read_to_string(here.join("src/openh264.rs")).unwrap();
    assert!(src.contains(PIN.sha256));
    t.put(&format!("{CRATE}/src/openh264.rs"), src.replace(PIN.sha256, pin).as_bytes());
    for rel in ["package/make-zip.py", "package/vdd-LICENSE.txt", "src/vdd.rs"] { t.put(&format!("{CRATE}/{rel}"), &fs::read(here.join(rel)).unwrap()); }
    for (name, text) in VDD { t.put(&format!("in/vdd/{name}"), text.as_bytes()); }
    for exe in ["jdvd", "jdv-agent", "jdv-setup"] { t.put(&format!("in/bin/{exe}.exe"), &pe(0x8664)); }
    for (rel, text) in [(&*format!("{CRATE}/package/install.ps1"), "# install\n"), (&format!("{CRATE}/package/uninstall.ps1"), "# uninstall\n"),
                        ("repo/LICENSE", "Apache-2.0 text\n"), ("repo/NOTICE", "notice\n"),("in/web/index.html", "<!doctype html>\n"), ("in/web/assets/app.js", "app\n"),
                        ("in/notices.txt", "notices\n"), ("in/licenses/openh264-BINARY_LICENSE.txt", "cisco\n"), ("in/licenses/libvpx-LICENSE.txt", "libvpx\n")] {
        t.put(rel, text.as_bytes());
    }
    t
}

/// The script in `t`'s tree with the release's arguments (commit `sha`) and nothing about the driver.
#[rustfmt::skip]
fn base(t: &TempDir, sha: &str) -> Command {
    let i = |p: &str| t.0.join("in").join(p).display().to_string();
    let mut c = Command::new("python3");
    c.arg("-I").arg(t.0.join(CRATE).join("package/make-zip.py"))
        .args(["--bin-dir", &i("bin"), "--web-dir", &i("web"), "--notices", &i("notices.txt"), "--licenses", &i("licenses")])
        .args(["--version", "0.2.0", "--sha", sha, "--repository", "https://example.org/jdv", "--out"]).arg(t.0.join("out"));
    c
}

/// `base` with `--vdd-dir` and a `--vdd-sha256` for each of the first `pinned` stubs, then `extra`.
#[rustfmt::skip]
fn run_vdd(t: &TempDir, sha: &str, pinned: usize, extra: &[&str]) -> Output {
    let mut c = base(t, sha);
    c.arg("--vdd-dir").arg(t.0.join("in/vdd"));
    for (name, text) in &VDD[..pinned] { c.args(["--vdd-sha256", &format!("{name}={}", sha256_hex(text.as_bytes()))]); }
    if pinned > 0 || extra.contains(&"--vdd-sha256") { c.env("JDV_MAKE_ZIP_TEST", "1"); } // only runs that pass the flag
    c.args(extra).output().expect("python3")
}

/// `--vdd-sha256` is for tests (#1711): with it and no `JDV_MAKE_ZIP_TEST=1` (unset, or `0`) the run is
/// refused naming the flag and writes no zip, and `--help` doesn't list it.
#[test]
#[rustfmt::skip]
fn vdd_sha256_needs_the_test_variable() {
    let t = tree("vdd-test-env", PIN.sha256);
    let cause = "--vdd-sha256 is for tests: set JDV_MAKE_ZIP_TEST=1";
    let pin = format!("MttVDD.inf={}", sha256_hex(VDD[0].1.as_bytes()));
    for var in [None, Some("0")] {
        let mut c = base(&t, "0123abc");
        c.arg("--vdd-dir").arg(t.0.join("in/vdd")).args(["--vdd-sha256", &pin]).env_remove("JDV_MAKE_ZIP_TEST");
        if let Some(v) = var { c.env("JDV_MAKE_ZIP_TEST", v); }
        refusal(&t, &c.output().expect("python3"), cause);
    }
    let mut c = base(&t, "0123abc");
    c.arg("--help").env_remove("JDV_MAKE_ZIP_TEST");
    let o = c.output().expect("python3");
    assert!(o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("--vdd-sha256"));
}

/// The script with every argument, the driver's stubs pinned by their own hashes, then `extra`.
fn run(t: &TempDir, sha: &str, extra: &[&str]) -> Output {
    run_vdd(t, sha, VDD.len(), extra)
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A failed run: non-zero, `cause` in the message, and nothing in the output directory.
fn refused(t: &TempDir, sha: &str, extra: &[&str], cause: &str) {
    refusal(t, &run(t, sha, extra), cause);
}

#[rustfmt::skip]
fn refusal(t: &TempDir, o: &Output, cause: &str) {
    assert!(!o.status.success(), "accepted; expected a refusal naming {cause}");
    assert!(stderr(o).contains(cause), "{cause} not named in: {}", stderr(o));
    assert_eq!(fs::read_dir(t.0.join("out")).unwrap().count(), 0);
}

/// What Python's `zipfile` reads from `zip`: with no `entry`, each entry's name and date; else that entry's text, its
/// bytes passed through unchanged (on Windows a text-mode stdout would turn its CR-LF into CR-CR-LF).
#[rustfmt::skip]
fn unzip(zip: &Path, entry: Option<&str>) -> String {
    let code = "import sys,zipfile\nz=zipfile.ZipFile(sys.argv[1])\nif len(sys.argv)>2: sys.stdout.buffer.write(z.read(sys.argv[2]))\nelse:\n for i in z.infolist(): sys.stdout.buffer.write(f'{i.filename} {i.date_time}\\n'.encode())";
    let o = Command::new("python3").args(["-I", "-c", code]).arg(zip).args(entry).output().unwrap();
    assert!(o.status.success(), "{}", stderr(&o));
    String::from_utf8(o.stdout).unwrap()
}

#[test]
#[rustfmt::skip]
fn layout_readme_and_printed_hash() {
    let t = tree("layout", PIN.sha256);
    let o = run(&t, "0123abc", &[]);
    assert!(o.status.success(), "{}", stderr(&o));
    let line = format!("{}  {STEM}.zip\n", sha256_hex(&fs::read(t.zip()).unwrap()));
    // Windows' text-mode stdout ends print()'s line in CR-LF.
    assert_eq!(String::from_utf8(o.stdout).unwrap().replace("\r\n", "\n"), line);
    let names = ["LICENSE.txt", "NOTICE.txt", "README-PREVIEW.txt", "install.ps1", "jdv-agent.exe", "jdv-setup.exe", "jdvd.exe",
        "licenses/libvpx-LICENSE.txt", "licenses/openh264-BINARY_LICENSE.txt", "licenses/third-party-licenses.txt",
        "licenses/virtual-display-driver-LICENSE.txt", "uninstall.ps1",
        "vdd/MttVDD.dll", "vdd/MttVDD.inf", "vdd/mttvdd.cat", "vdd/vdd_settings.xml", "web/assets/app.js", "web/index.html"];
    let want: String = names.iter().map(|n| format!("{STEM}/{n} (1980, 1, 1, 0, 0, 0)\n")).collect();
    assert_eq!(unzip(&t.zip(), None), want);
    let entry = |n: &str| unzip(&t.zip(), Some(&format!("{STEM}/{n}")));
    assert_eq!(entry("LICENSE.txt"), "Apache-2.0 text\n");
    assert_eq!(entry("NOTICE.txt"), "notice\n");
    assert_eq!(entry("licenses/third-party-licenses.txt"), "notices\n");
    assert_eq!(entry("licenses/virtual-display-driver-LICENSE.txt"), include_str!("../package/vdd-LICENSE.txt"));
    for (name, text) in VDD { assert_eq!(entry(&format!("vdd/{name}")), text); }
    let readme = entry("README-PREVIEW.txt");
    for want in ["JollyDV for Windows 0.2.0, an unsigned preview for Windows Server 2025", "Copyright (C) 2026 the JollyDV authors",
                 "Source code: https://example.org/jdv", "Built from commit: 0123abc", "SHA256SUMS",
                 &format!("Get-FileHash -Algorithm SHA256 .\\{STEM}.zip")] {
        assert!(readme.contains(want), "README-PREVIEW.txt lacks {want:?}:\n{readme}");
    }
    let lines = "Free software under the Apache License, Version 2.0 (LICENSE.txt and\r\nNOTICE.txt), with no warranty. Third-party licences are in licenses\\.\r\n";
    assert!(readme.contains(lines), "README-PREVIEW.txt lacks the licence lines:\n{readme}");
    assert!(!readme.contains("Affero"), "README-PREVIEW.txt still names the old licence:\n{readme}");
}

#[test]
fn a_tree_without_notice_is_refused() {
    let t = tree("no-notice", PIN.sha256);
    fs::remove_file(t.0.join("repo/NOTICE")).unwrap();
    refused(&t, "0123abc", &[], "NOTICE.txt");
}

#[test]
fn an_exe_for_another_machine_or_not_pe_is_refused() {
    let t = tree("machine", PIN.sha256);
    t.put("in/bin/jdv-agent.exe", &pe(0x014c));
    refused(&t, "0123abc", &[], "jdv-agent.exe is for machine 0x014c");
    t.put("in/bin/jdv-agent.exe", &pe(0x8664));
    t.put("in/bin/jdv-setup.exe", b"MZ and nothing more");
    refused(&t, "0123abc", &[], "jdv-setup.exe is not a PE file");
}

#[test]
fn the_bundle_needs_index_html_and_sha_is_7_to_40_hex() {
    let t = tree("checks", PIN.sha256);
    for bad in ["0123ab", "g123abc", &"a".repeat(41)] {
        refused(&t, bad, &[], "--sha");
    }
    assert!(run(&t, &"a".repeat(40), &[]).status.success());
    fs::remove_file(t.zip()).unwrap();
    fs::remove_file(t.0.join("in/web/index.html")).unwrap();
    refused(&t, "0123abc", &[], "index.html");
}

/// Refused: with no override, a file with the hash of `openh264.rs`'s PIN (here the libvpx stub's); else the override's.
#[test]
#[rustfmt::skip]
fn a_file_with_the_forbidden_hash_is_refused() {
    let t = tree("pin", &sha256_hex(b"libvpx\n"));
    refused(&t, "0123abc", &[], "licenses/libvpx-LICENSE.txt");
    refused(&t, "0123abc", &["--forbid-sha256", &sha256_hex(b"app\n")], "web/assets/app.js");
    assert!(run(&t, "0123abc", &["--forbid-sha256", &sha256_hex(b"something else")]).status.success());
}

/// Two trees at different paths, with files written at different times, give the same bytes.
#[test]
fn two_runs_give_identical_zips() {
    let a = tree("same-a", PIN.sha256);
    assert!(run(&a, "0123abc", &[]).status.success());
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let b = tree("same-b", PIN.sha256);
    assert!(run(&b, "0123abc", &[]).status.success());
    assert_eq!(fs::read(a.zip()).unwrap(), fs::read(b.zip()).unwrap());
}

/// A symbolic link in `--web-dir` or `--licenses`, to a file or a directory, is refused rather than followed or left
/// out (#1568).
#[cfg(unix)]
#[test]
#[rustfmt::skip]
fn a_link_in_the_inputs_is_refused() {
    use std::os::unix::fs::symlink;
    let t = tree("links", PIN.sha256);
    t.put("outside/secret.txt", b"secret\n");
    for (link, target, what) in [("in/web/assets/s.txt", "outside/secret.txt", "--web-dir"), ("in/web/more", "outside", "--web-dir"),
                                 ("in/licenses/s.txt", "outside/secret.txt", "--licenses")] {
        symlink(t.0.join(target), t.0.join(link)).unwrap();
        refused(&t, "0123abc", &[], &format!("{what}: {} is a link", t.0.join(link).display()));
        fs::remove_file(t.0.join(link)).unwrap();
    }
    assert!(run(&t, "0123abc", &[]).status.success());
}

/// A FIFO in `--web-dir` is refused before it is read, so the run can't hang on it (#1570).
#[cfg(unix)]
#[test]
#[rustfmt::skip]
fn a_fifo_in_the_web_dir_is_refused() {
    let t = tree("fifo", PIN.sha256);
    let fifo = t.0.join("in/web/assets/pipe");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    refused(&t, "0123abc", &[], &format!("--web-dir: {} is not a regular file", fifo.display()));
}

/// A folder `--web-dir` can't read fails the run instead of being skipped (#1568). Skipped where the mode doesn't
/// stop a read (root).
#[cfg(unix)]
#[test]
#[rustfmt::skip]
fn an_unreadable_folder_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let t = tree("unreadable", PIN.sha256);
    let dir = t.0.join("in/web/assets");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let (blocked, o) = (fs::read_dir(&dir).is_err(), run(&t, "0123abc", &[]));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    if blocked {
        assert!(!o.status.success(), "accepted an unreadable folder");
        assert!(stderr(&o).contains(&format!("--web-dir: cannot read {}", dir.display())), "{}", stderr(&o));
        assert_eq!(fs::read_dir(t.0.join("out")).unwrap().count(), 0);
    }
}

/// A name holding `\`, `:` or a control character is refused, from either folder (#1568).
#[cfg(unix)]
#[test]
#[rustfmt::skip]
fn an_odd_name_is_refused() {
    let t = tree("names", PIN.sha256);
    for (rel, entry) in [
        ("in/web/..\\..\\evil.txt", "web/..\\\\..\\\\evil.txt"),
        ("in/web/assets/c:d.js", "web/assets/c:d.js"),
        ("in/licenses/a\u{1}.txt", "licenses/a\\x01.txt"),
        ("in/web/b\u{7f}.txt", "web/b\\x7f.txt"),
    ] {
        t.put(rel, b"x\n");
        let what = if rel.starts_with("in/web") { "--web-dir" } else { "--licenses" };
        refused(&t, "0123abc", &[], &format!("{what}: '{entry}' holds \\, : or a control character"));
        fs::remove_file(t.0.join(rel)).unwrap();
    }
}

/// `--licenses` takes files only: a folder in it is refused, saying so (#1568).
#[test]
#[rustfmt::skip]
fn a_folder_in_licenses_is_refused() {
    let t = tree("licence-dir", PIN.sha256);
    t.put("in/licenses/more/x.txt", b"x\n");
    refused(&t, "0123abc", &[], "--licenses: more is a folder; --licenses takes files only");
}

/// The README records the Python and zlib that built the zip, since DEFLATE's bytes depend on them (#1568).
#[test]
#[rustfmt::skip]
fn the_readme_names_python_and_zlib() {
    let code = "import platform,zlib; print(platform.python_version() + ', zlib ' + zlib.ZLIB_RUNTIME_VERSION)";
    let o = Command::new("python3").args(["-I", "-c", code]).output().unwrap();
    let want = format!("Built with: Python {}", String::from_utf8(o.stdout).unwrap().trim_end());
    let t = tree("versions", PIN.sha256);
    assert!(run(&t, "0123abc", &[]).status.success());
    let readme = unzip(&t.zip(), Some(&format!("{STEM}/README-PREVIEW.txt")));
    assert!(readme.contains(&format!("{want}\r\n")), "README-PREVIEW.txt lacks {want:?}:\n{readme}");
}

/// `--vdd-dir` is required: without it the run is argparse's usage error, exit 2, and writes no zip.
#[test]
fn no_vdd_dir_is_a_usage_error() {
    let t = tree("no-vdd-dir", PIN.sha256);
    let o = base(&t, "0123abc").output().expect("python3");
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    refusal(&t, &o, "the following arguments are required: --vdd-dir");
}

/// Without `--vdd-sha256` each file's pin is `src/vdd.rs`'s, read from its text: with the first `k` stubs pinned by
/// their own hashes, the next is refused naming `vdd::FILES[k]`'s pin. `--vdd-sha256` takes only the four names.
#[test]
#[rustfmt::skip]
fn the_pins_are_those_of_vdd_rs() {
    let t = tree("vdd-pins", PIN.sha256);
    for (k, f) in vdd::FILES.iter().enumerate() {
        let got = sha256_hex(VDD[k].1.as_bytes());
        refusal(&t, &run_vdd(&t, "0123abc", k, &[]), &format!("--vdd-dir: {} has SHA-256 {got}, not its pin {}", f.name, f.sha256));
    }
    for bad in [format!("{}={}", vdd::LICENSE.name, vdd::LICENSE.sha256), "MttVDD.inf=0123".into(), "MttVDD.inf".into()] {
        refused(&t, "0123abc", &["--vdd-sha256", &bad], &format!("--vdd-sha256: '{bad}' is not"));
    }
}

/// `--vdd-dir` holds exactly the four files, each with its pin: a missing, extra or changed one, and a folder under
/// one's name, are each refused by name.
#[test]
#[rustfmt::skip]
fn a_missing_extra_or_mis_hashed_driver_file_or_a_folder_is_refused() {
    let t = tree("vdd-files", PIN.sha256);
    fs::remove_file(t.0.join("in/vdd/mttvdd.cat")).unwrap();
    refused(&t, "0123abc", &[], "--vdd-dir: mttvdd.cat is missing");
    fs::create_dir(t.0.join("in/vdd/mttvdd.cat")).unwrap();
    refused(&t, "0123abc", &[], "--vdd-dir: mttvdd.cat is a folder");
    fs::remove_dir(t.0.join("in/vdd/mttvdd.cat")).unwrap();
    t.put("in/vdd/mttvdd.cat", b"cat\n");
    t.put("in/vdd/devcon.exe", &pe(0x8664));
    refused(&t, "0123abc", &[], "--vdd-dir: devcon.exe is not one of the four driver files");
    fs::remove_file(t.0.join("in/vdd/devcon.exe")).unwrap();
    t.put("in/vdd/MttVDD.dll", b"another dll\n");
    let (got, pin) = (sha256_hex(b"another dll\n"), sha256_hex(b"dll\n"));
    refused(&t, "0123abc", &[], &format!("--vdd-dir: MttVDD.dll has SHA-256 {got}, not its pin {pin}"));
    t.put("in/vdd/MttVDD.dll", b"dll\n");
    assert!(run(&t, "0123abc", &[]).status.success());
}

/// A link in `--vdd-dir` is refused, even one under a driver file's name to a file with the pinned bytes.
#[cfg(unix)]
#[test]
fn a_link_in_the_vdd_dir_is_refused() {
    let t = tree("vdd-link", PIN.sha256);
    let link = t.0.join("in/vdd/MttVDD.inf");
    fs::rename(&link, t.0.join("in/outside.inf")).unwrap();
    std::os::unix::fs::symlink(t.0.join("in/outside.inf"), &link).unwrap();
    let cause = format!("--vdd-dir: {} is a link", link.display());
    refused(&t, "0123abc", &[], &cause);
}

/// `package/vdd-LICENSE.txt` is upstream's `LICENSE`, 1,072 bytes with `vdd.rs`'s pin; the script
/// refuses any other bytes, and a tree without the file.
#[test]
#[rustfmt::skip]
fn a_wrong_licence_file_is_refused() {
    let real = include_bytes!("../package/vdd-LICENSE.txt");
    assert_eq!((real.len(), &*sha256_hex(real)), (1072, vdd::LICENSE.sha256));
    let t = tree("vdd-licence", PIN.sha256);
    let mut wrong = real.to_vec();
    wrong.extend_from_slice(b"\n");
    t.put(&format!("{CRATE}/package/vdd-LICENSE.txt"), &wrong);
    refused(&t, "0123abc", &[], &format!("package/vdd-LICENSE.txt has SHA-256 {}, not its pin {}", sha256_hex(&wrong), vdd::LICENSE.sha256));
    fs::remove_file(t.0.join(CRATE).join("package/vdd-LICENSE.txt")).unwrap();
    refused(&t, "0123abc", &[], "vdd-LICENSE.txt: cannot read");
}
