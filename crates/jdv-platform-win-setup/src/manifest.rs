//! `setup-manifest.txt`: what the installer did, and the bounds an uninstall trusts it within.
//!
//! The text is a first line `jdv-setup-manifest` TAB `1`, then one tab-separated record per line. Paths are Windows
//! paths handled as text, so Linux CI tests the bounds: `parse` accepts a path only when it is absolute, has no `.`
//! or `..` segment and no `:` after the drive (a stream name), and lies on a component boundary inside
//! `%ProgramFiles%\JollyDV` or `%ProgramData%\JollyDV`, compared in ASCII case only.
//!
//! The virtual display's records name things outside those two directories, so each has one form:
//! `vdd-dir` and `vdd-file` are exactly [`vdd::SETTINGS_DIR`] and [`vdd::SETTINGS_FILE`] under the same comparison,
//! a thumbprint is 40 upper-case hex digits, an instance ID `ROOT\DISPLAY\` and four digits, and a published name
//! `oem` digits `.inf`. The version stays `1`: a `jdv-setup` without these kinds refuses the manifest as unknown.

use std::fmt;

use crate::{names, vdd};

const HEADER: &str = "jdv-setup-manifest";
const VERSION: &str = "1";

/// One thing the installer did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// The build installed: `build` TAB version TAB commit.
    Build { version: String, commit: String },
    /// A file written: `file` TAB path.
    File(String),
    /// A directory created: `dir` TAB path.
    Dir(String),
    /// The service created: `service` TAB name.
    Service(String),
    /// The firewall rule added: `rule` TAB name.
    Rule(String),
    /// The Uninstall key written: `key` TAB name.
    Key(String),
    /// The OpenH264 answer and the file's hash: `openh264` TAB `yes`|`no` [TAB sha256].
    OpenH264 { on: bool, sha256: Option<String> },
    /// `-RemoteAddress` as given: `remote-address` TAB list.
    RemoteAddress(String),
    /// `-JdvdArgs` as given, with `--self-signed-ok` when `-SelfSignedOk` added it: `jdvd-args` TAB string.
    JdvdArgs(String),
    /// The virtual display choice: `vdd` TAB `trust` TAB the catalog's SHA-256, or `vdd` TAB `off`. `parse` refuses
    /// `trust` without the hash and `off` with one.
    Vdd {
        trust: bool,
        catalog_sha256: Option<String>,
    },
    /// The signer's certificate in `TrustedPublisher`: `vdd-cert` TAB thumbprint TAB `added`|`found`. Only an
    /// `added` one is the installer's to remove.
    VddCert { thumbprint: String, added: bool },
    /// The settings folder created: `vdd-dir` TAB path.
    VddDir(String),
    /// The settings file written: `vdd-file` TAB path.
    VddFile(String),
    /// The device node registered: `vdd-device` TAB instance ID.
    VddDevice(String),
    /// The driver package installed: `vdd-package` TAB published name.
    VddPackage(String),
}

/// The manifest: its records in the order they were made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub records: Vec<Record>,
}

/// Why a manifest couldn't be written or read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// A field holds a tab, CR or LF, so its record can't be one line.
    Write { field: String },
    /// `%ProgramFiles%` or `%ProgramData%` as given isn't a usable absolute path.
    Root { dir: String, reason: &'static str },
    /// Line `line` (from 1) is refused.
    Parse { line: usize, reason: String },
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Write { field } => write!(f, "manifest field {field:?} holds a tab, CR or LF"),
            Self::Root { dir, reason } => write!(f, "directory {dir:?}: {reason}"),
            Self::Parse { line, reason } => write!(f, "manifest line {line}: {reason}"),
        }
    }
}

impl std::error::Error for ManifestError {}

const KINDS: [&str; 15] = [
    "build",
    "file",
    "dir",
    "service",
    "rule",
    "key",
    "openh264",
    "remote-address",
    "jdvd-args",
    "vdd",
    "vdd-cert",
    "vdd-dir",
    "vdd-file",
    "vdd-device",
    "vdd-package",
];

/// The prefix of the virtual display device's instance ID; four digits follow.
const VDD_INSTANCE_PREFIX: &str = r"ROOT\DISPLAY\";

impl Record {
    fn fields(&self) -> Vec<&str> {
        match self {
            Self::Build { version, commit } => vec!["build", version, commit],
            Self::File(p) => vec!["file", p],
            Self::Dir(p) => vec!["dir", p],
            Self::Service(n) => vec!["service", n],
            Self::Rule(n) => vec!["rule", n],
            Self::Key(n) => vec!["key", n],
            Self::OpenH264 { on, sha256 } => {
                let mut v = vec!["openh264", if *on { "yes" } else { "no" }];
                v.extend(sha256.as_deref());
                v
            }
            Self::RemoteAddress(s) => vec!["remote-address", s],
            Self::JdvdArgs(s) => vec!["jdvd-args", s],
            Self::Vdd {
                trust,
                catalog_sha256,
            } => {
                let mut v = vec!["vdd", if *trust { "trust" } else { "off" }];
                v.extend(catalog_sha256.as_deref());
                v
            }
            Self::VddCert { thumbprint, added } => {
                vec![
                    "vdd-cert",
                    thumbprint,
                    if *added { "added" } else { "found" },
                ]
            }
            Self::VddDir(p) => vec!["vdd-dir", p],
            Self::VddFile(p) => vec!["vdd-file", p],
            Self::VddDevice(id) => vec!["vdd-device", id],
            Self::VddPackage(n) => vec!["vdd-package", n],
        }
    }
}

impl Manifest {
    /// The manifest's text; refuses a field holding a tab, CR or LF.
    pub fn to_text(&self) -> Result<String, ManifestError> {
        let mut out = format!("{HEADER}\t{VERSION}\n");
        for record in &self.records {
            let fields = record.fields();
            if let Some(bad) = fields.iter().find(|f| f.contains(['\t', '\r', '\n'])) {
                return Err(ManifestError::Write {
                    field: (*bad).to_owned(),
                });
            }
            out.push_str(&fields.join("\t"));
            out.push('\n');
        }
        Ok(out)
    }

    /// Reads a manifest, refusing any path outside `program_files_dir\JollyDV` and `program_data_dir\JollyDV`, any
    /// service, rule or key name that differs from [`names`], and any virtual display record not in its one form (the
    /// module's header lists them).
    pub fn parse(
        text: &str,
        program_files_dir: &str,
        program_data_dir: &str,
    ) -> Result<Self, ManifestError> {
        let roots = [
            root(program_files_dir, names::INSTALL_DIR_NAME)?,
            root(program_data_dir, names::DATA_DIR_NAME)?,
        ];
        let mut lines = text.lines();
        let err = |line: usize, reason: String| ManifestError::Parse { line, reason };
        match lines
            .next()
            .map(|l| l.split('\t').collect::<Vec<_>>())
            .as_deref()
        {
            Some([HEADER, VERSION]) => {}
            Some([HEADER, v]) => return Err(err(1, format!("unknown manifest version {v:?}"))),
            _ => {
                return Err(err(
                    1,
                    format!("not a manifest: the first line isn't {HEADER:?} TAB {VERSION}"),
                ));
            }
        }
        let mut records = Vec::new();
        for (i, line) in lines.enumerate() {
            let n = i + 2;
            let f: Vec<&str> = line.split('\t').collect();
            let path = |p: &str| {
                check_path(p, &roots)
                    .map(|()| p.to_owned())
                    .map_err(|r| err(n, r))
            };
            let name = |kind: &str, got: &str, want: &str| {
                if got == want {
                    Ok(got.to_owned())
                } else {
                    Err(err(n, format!("{kind} {got:?} isn't {want:?}")))
                }
            };
            // A virtual display field, kept as written when `ok`, else refused as not being `want`.
            let form = |ok: bool, what: &str, got: &str, want: &str| {
                if ok {
                    Ok(got.to_owned())
                } else {
                    Err(err(n, format!("{what} {got:?} isn't {want}")))
                }
            };
            // A virtual display path: `want` itself under `segments`' comparison, and nothing else.
            let exact = |kind: &str, got: &str, want: &str| match segments(got) {
                Ok(s) => form(Ok(s) == segments(want), kind, got, &format!("{want:?}")),
                Err(reason) => Err(err(n, format!("{kind} path {got:?}: {reason}"))),
            };
            let record = match f.as_slice() {
                ["build", version, commit] => Record::Build {
                    version: (*version).into(),
                    commit: (*commit).into(),
                },
                ["file", p] => Record::File(path(p)?),
                ["dir", p] => Record::Dir(path(p)?),
                ["service", s] => Record::Service(name("service", s, names::SERVICE_NAME)?),
                ["rule", s] => Record::Rule(name("rule", s, names::RULE_NAME)?),
                ["key", s] => Record::Key(name("key", s, names::UNINSTALL_KEY_NAME)?),
                ["openh264", on @ ("yes" | "no"), rest @ ..] if rest.len() <= 1 => {
                    Record::OpenH264 {
                        on: *on == "yes",
                        sha256: rest.first().map(|s| (*s).to_owned()),
                    }
                }
                ["remote-address", s] => Record::RemoteAddress((*s).into()),
                ["jdvd-args", s] => Record::JdvdArgs((*s).into()),
                ["vdd", "trust", sha256] => Record::Vdd {
                    trust: true,
                    catalog_sha256: Some((*sha256).into()),
                },
                ["vdd", "off"] => Record::Vdd {
                    trust: false,
                    catalog_sha256: None,
                },
                ["vdd-cert", t, how @ ("added" | "found")] => Record::VddCert {
                    thumbprint: form(
                        t.len() == 40 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')),
                        "vdd-cert thumbprint",
                        t,
                        "40 upper-case hex digits",
                    )?,
                    added: *how == "added",
                },
                ["vdd-dir", p] => Record::VddDir(exact("vdd-dir", p, vdd::SETTINGS_DIR)?),
                ["vdd-file", p] => Record::VddFile(exact("vdd-file", p, vdd::SETTINGS_FILE)?),
                ["vdd-device", id] => Record::VddDevice(form(
                    is_instance_id(id),
                    "vdd-device instance ID",
                    id,
                    r"ROOT\DISPLAY\ and four digits",
                )?),
                ["vdd-package", name] => Record::VddPackage(form(
                    is_published_name(name),
                    "vdd-package published name",
                    name,
                    "oem, digits and .inf",
                )?),
                [kind, ..] if KINDS.contains(kind) => {
                    return Err(err(n, format!("a {kind:?} record with a wrong field list")));
                }
                [kind, ..] => return Err(err(n, format!("unknown record kind {kind:?}"))),
                [] => unreachable!("split yields at least one field"),
            };
            records.push(record);
        }
        Ok(Self { records })
    }
}

/// Whether `id` has the one form a `vdd-device` record takes: `ROOT\DISPLAY\` and four digits.
/// `parse` and the install's own record share it (#1712).
pub fn is_instance_id(id: &str) -> bool {
    let number = id.strip_prefix(VDD_INSTANCE_PREFIX);
    number.is_some_and(|d| d.len() == 4 && digits(d))
}

/// Whether `name` has the one form a `vdd-package` record takes: `oem`, digits and `.inf`.
pub fn is_published_name(name: &str) -> bool {
    let number = name.strip_prefix("oem");
    let number = number.and_then(|n| n.strip_suffix(".inf"));
    number.is_some_and(digits)
}

/// One or more ASCII digits.
fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `dir\name`'s segments, folded for comparison.
fn root(dir: &str, name: &str) -> Result<Vec<String>, ManifestError> {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    let mut segs = segments(trimmed).map_err(|reason| ManifestError::Root {
        dir: dir.to_owned(),
        reason,
    })?;
    segs.push(name.to_ascii_uppercase());
    Ok(segs)
}

/// An absolute drive path's segments, drive (`C:`) first, ASCII-upper-cased only (Unicode maps `ﬁ` to `FI`, NTFS
/// doesn't). Refuses a relative path, an empty, `.` or `..` segment, a trailing dot or space, a control character
/// and a `:` after the drive.
fn segments(path: &str) -> Result<Vec<String>, &'static str> {
    let b = path.as_bytes();
    if !(b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
    {
        return Err("not an absolute path on a drive");
    }
    let mut segs = vec![path[..2].to_ascii_uppercase()];
    for s in path[3..].split(['\\', '/']) {
        match s {
            "" => return Err("an empty segment"),
            "." | ".." => return Err("a . or .. segment"),
            _ if s.contains(':') => return Err("a ':' after the drive (a stream name)"),
            _ if s.ends_with(['.', ' ']) => return Err("a segment ending in a dot or a space"),
            _ if s.contains(|c: char| c.is_control()) => return Err("a control character"),
            _ => segs.push(s.to_ascii_uppercase()),
        }
    }
    Ok(segs)
}

/// Accepts `path` when it is one of `roots` or lies below one on a component boundary.
fn check_path(path: &str, roots: &[Vec<String>]) -> Result<(), String> {
    let segs = segments(path).map_err(|r| format!("path {path:?}: {r}"))?;
    if roots.iter().any(|r| segs.starts_with(r)) {
        Ok(())
    } else {
        Err(format!(
            "path {path:?} is outside the install and data directories"
        ))
    }
}
