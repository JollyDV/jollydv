//! OpenH264 on, off and its status.
//!
//! `enable` keeps a target that already hashes to the pin; otherwise it has curl fetch Cisco's `.bz2` into a
//! temporary file beside the target, decompresses it (stopping past the cap: a bzip2 bomb), checks the SHA-256 and
//! renames the result over the target. Any failure removes the temporaries and leaves the target as it was.

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::system::{SysResult, System, SystemError};

/// What is fetched, the SHA-256 of its decompressed file and the cap on both sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin {
    pub url: &'static str,
    /// Lowercase hex.
    pub sha256: &'static str,
    /// The most bytes curl may fetch and the decompressor may write.
    pub cap: u64,
}

/// Cisco's OpenH264 2.6.0 for win64: the download name on Cisco's host, the SHA-256 of the decompressed file, and
/// 4 MiB.
pub const PIN: Pin = Pin {
    url: "https://ciscobinary.openh264.org/openh264-2.6.0-win64.dll.bz2",
    sha256: "2076cb5675ec6c1a4c70e7a2a322552f547b6eeed649d6dfcd9e02a543b24691",
    cap: 4_194_304,
};

/// Cisco's sentence, printed with the question and the status.
pub const CISCO_NOTICE: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";

/// What `enable` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enabled {
    /// The target already hashed to the pin.
    Kept,
    /// The file was fetched, checked and placed.
    Placed,
}

/// `bytes`' SHA-256, in lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The target's SHA-256, `None` if there is no file.
fn target_hash(target: &Path) -> io::Result<Option<String>> {
    match fs::read(target) {
        Ok(bytes) => Ok(Some(sha256_hex(&bytes))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// curl's arguments: `--disable` first, so no `.curlrc` is read, then HTTPS only and the caps.
pub fn curl_args(pin: &Pin, output: &Path) -> Vec<String> {
    #[rustfmt::skip]
    let flags = ["--disable", "--fail", "--proto", "=https", "--proto-redir", "=https", "--max-time", "120", "--max-filesize"];
    let mut args: Vec<String> = flags.iter().map(|f| (*f).to_owned()).collect();
    let rest = [
        pin.cap.to_string(),
        "--output".into(),
        output.display().to_string(),
        pin.url.into(),
    ];
    args.extend(rest);
    args
}

/// A temporary file beside the target: the target's name with `suffix` added.
fn beside(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    target.with_file_name(name)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn failed(what: &str, e: impl std::fmt::Display) -> SystemError {
    SystemError(format!("OpenH264 {what}: {e}"))
}

/// Turns the target on through `System::fetch`.
pub fn enable(pin: &Pin, target: &Path, sys: &mut dyn System) -> SysResult<Enabled> {
    enable_with(pin, target, |args| sys.fetch(args))
}

/// `enable` with the fetch given: `fetch` runs curl with the arguments it is handed.
#[rustfmt::skip]
pub fn enable_with(pin: &Pin, target: &Path, fetch: impl FnOnce(&[String]) -> SysResult<()>) -> SysResult<Enabled> {
    if status(pin, target) == "on" {
        return Ok(Enabled::Kept);
    }
    let (download, new) = (beside(target, ".bz2.part"), beside(target, ".new"));
    let result = (|| {
        // A leftover of an interrupted run is removed, so both are new files.
        remove_if_present(&download).and_then(|()| remove_if_present(&new)).map_err(|e| failed("remove a leftover", e))?;
        fetch(&curl_args(pin, &download)).map_err(|e| failed("fetch", e))?;
        let bytes = decompress(&download, pin.cap)?;
        let got = sha256_hex(&bytes);
        if !got.eq_ignore_ascii_case(pin.sha256) {
            return Err(failed("check", format!("SHA-256 {got}, not the pinned {}", pin.sha256)));
        }
        let write = |mut out: File| out.write_all(&bytes).and_then(|()| out.sync_all());
        File::create_new(&new).and_then(write).map_err(|e| failed("write", e))?;
        fs::rename(&new, target).map_err(|e| failed("place", e))
    })();
    let _ = remove_if_present(&download);
    if result.is_err() {
        let _ = remove_if_present(&new);
    }
    result.map(|()| Enabled::Placed)
}

/// The decompressed contents of `path`, refused once they pass `cap` bytes.
fn decompress(path: &Path, cap: u64) -> SysResult<Vec<u8>> {
    let input = File::open(path).map_err(|e| failed("open the download", e))?;
    let mut bytes = Vec::new();
    let decoder = bzip2_rs::DecoderReader::new(input);
    decoder
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| failed("decompress", e))?;
    match bytes.len() as u64 > cap {
        true => Err(failed(
            "decompress",
            format!("the output passes {cap} bytes"),
        )),
        false => Ok(bytes),
    }
}

/// Turns OpenH264 off: removes the target, if there is one.
pub fn disable(target: &Path) -> SysResult<()> {
    remove_if_present(target).map_err(|e| failed("remove", e))
}

/// `on` when the target hashes to the pin, else `off`.
pub fn status(pin: &Pin, target: &Path) -> &'static str {
    match target_hash(target) {
        Ok(Some(h)) if h.eq_ignore_ascii_case(pin.sha256) => "on",
        _ => "off",
    }
}
