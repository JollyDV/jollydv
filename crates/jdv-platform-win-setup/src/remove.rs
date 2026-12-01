//! The removal that never follows a link.
//!
//! std only, no `unsafe`, so it runs and is tested on Linux too. [`remove_tree`] refuses a path outside its allowed
//! roots, walks with `symlink_metadata`, and removes a symbolic link (and on Windows any entry carrying the
//! reparse-point attribute: a junction, a mount point) as itself, never entering it. What it can't remove it reports
//! and goes on. [`remove_settings`] is the driver's: one file, then its folder once empty, a link left where it is.

use std::fmt;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};

/// `FILE_ATTRIBUTE_DIRECTORY` and `FILE_ATTRIBUTE_REPARSE_POINT` (winnt.h).
const ATTRIBUTE_DIRECTORY: u32 = 0x10;
const ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// What a removal did: every path removed, children before their directory, and every path it couldn't remove with
/// the error (a directory left non-empty by a failure below it is reported too).
#[derive(Debug, Default)]
pub struct Report {
    pub removed: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, io::Error)>,
}

/// A removal refused before anything was touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveError {
    /// The path isn't absolute, holds a `..` segment, or isn't inside an allowed root on a component boundary.
    OutsideRoots(PathBuf),
    /// A directory from the allowed root down to the path's parent is a link, so the path may lie outside.
    ThroughLink(PathBuf),
}

impl fmt::Display for RemoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutsideRoots(p) => write!(
                f,
                "refusing to remove {}: outside the allowed directories",
                p.display()
            ),
            Self::ThroughLink(p) => {
                write!(f, "refusing to remove below {}: it is a link", p.display())
            }
        }
    }
}

impl std::error::Error for RemoveError {}

/// Remove `path` and everything in it, never through a link, if it lies inside one of `allowed_roots` (or is one).
pub fn remove_tree(path: &Path, allowed_roots: &[&Path]) -> Result<Report, RemoveError> {
    let refused = || RemoveError::OutsideRoots(path.to_path_buf());
    if !plain(path) {
        return Err(refused());
    }
    let root = allowed_roots
        .iter()
        .find(|root| plain(root) && inside(path, root))
        .ok_or_else(refused)?;
    // The root and every directory between it and the path are walked through by the path itself: none may be a link.
    let depth = root.components().count();
    for dir in path
        .ancestors()
        .skip(1)
        .take_while(|a| a.components().count() >= depth)
    {
        if fs::symlink_metadata(dir).is_ok_and(|m| is_link(&m)) {
            return Err(RemoveError::ThroughLink(dir.to_path_buf()));
        }
    }
    let mut report = Report::default();
    remove_entry(path, &mut report);
    Ok(report)
}

fn remove_entry(path: &Path, report: &mut Report) {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => return report.failed.push((path.to_path_buf(), e)),
    };
    let result = if is_link(&meta) {
        // Removed as itself: RemoveDirectoryW for a directory link or junction, unlink or DeleteFileW otherwise.
        if attributes(&meta) & ATTRIBUTE_DIRECTORY != 0 {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    } else if meta.is_dir() {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) => return report.failed.push((path.to_path_buf(), e)),
        };
        for entry in entries {
            match entry {
                Ok(entry) => remove_entry(&entry.path(), report),
                Err(e) => return report.failed.push((path.to_path_buf(), e)),
            }
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    };
    match result {
        Ok(()) => report.removed.push(path.to_path_buf()),
        Err(e) => report.failed.push((path.to_path_buf(), e)),
    }
}

/// The removal of the driver's settings: `file`, then `dir` once that leaves it empty; never a recursive
/// delete, and never through a link. Each is looked at as itself first (`symlink_metadata`, which on Windows opens
/// with `FILE_FLAG_OPEN_REPARSE_POINT`): what is gone already is done, and a `dir` or `file` that is a link (on
/// Windows any reparse point) or of another kind is left, as is a `dir` that still holds something. None of those is
/// an error (#1712): the caller's own check says what stayed. A failure names what was tried, and the path. The look
/// and the delete are two calls on a path, as in [`remove_tree`]: only an administrator can replace the folder the
/// installer made in between.
pub fn remove_settings(dir: &Path, file: &Path) -> io::Result<()> {
    let named = |what: &str, at: &Path, e: io::Error| {
        io::Error::new(e.kind(), format!("{what} {}: {e}", at.display()))
    };
    // What is at a path, itself: `None` when nothing is there, or a link is.
    let look = |at: &Path| match fs::symlink_metadata(at) {
        Ok(meta) => Ok(Some(meta).filter(|meta| !is_link(meta))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(named("read", at, e)),
    };
    if !look(dir)?.is_some_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    if look(file)?.is_some_and(|meta| meta.is_file()) {
        fs::remove_file(file).map_err(|e| named("delete", file, e))?;
    }
    // A `file` that stayed, or anything else in it, keeps `dir`: only an empty directory goes.
    let kept = [io::ErrorKind::DirectoryNotEmpty, io::ErrorKind::NotFound];
    match fs::remove_dir(dir) {
        Err(e) if !kept.contains(&e.kind()) => Err(named("remove", dir, e)),
        _ => Ok(()),
    }
}

/// A symbolic link, or on Windows any entry carrying the reparse-point attribute.
fn is_link(meta: &Metadata) -> bool {
    meta.file_type().is_symlink() || attributes(meta) & ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(windows)]
fn attributes(meta: &Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes()
}

#[cfg(not(windows))]
fn attributes(_: &Metadata) -> u32 {
    0
}

/// Absolute, with no `.` or `..` segment (`components()` drops a `.` that isn't leading).
fn plain(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| !matches!(c, Component::CurDir | Component::ParentDir))
}

/// `path` is `root` or below it, compared component by component (in ASCII case only on Windows).
fn inside(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components()
        .all(|r| parts.next().is_some_and(|p| same(p, r)))
}

/// As the agent's match: Unicode folding could take a look-alike component for the root's.
#[cfg(windows)]
fn same(a: Component<'_>, b: Component<'_>) -> bool {
    let text = |c: Component<'_>| c.as_os_str().to_string_lossy().into_owned();
    crate::system::same_path(&text(a), &text(b))
}

#[cfg(not(windows))]
fn same(a: Component<'_>, b: Component<'_>) -> bool {
    a == b
}
