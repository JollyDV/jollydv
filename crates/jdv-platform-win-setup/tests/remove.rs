//! The removal that never follows a link.
//!
//! Linux only: symbolic links stand in for every reparse point; the round trip repeats it with a junction on a
//! hosted runner. Each test works in its own directory under `std::env::temp_dir()`, removed on drop.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use jdv_platform_win_setup::remove::{RemoveError, remove_settings, remove_tree};

/// A unique temporary directory, removed with everything in it on drop (std's `remove_dir_all` doesn't follow links).
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("jdv-remove-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn file(&self, rel: &str) -> PathBuf {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, rel).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_tree_is_removed() {
    let s = Scratch::new("tree");
    let root = s.path("jdv");
    let a = s.file("jdv/a.txt");
    let b = s.file("jdv/web/b.txt");
    let c = s.file("jdv/web/deeper/c.txt");

    let report = remove_tree(&root, &[&root]).unwrap();

    assert!(!root.exists());
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    for p in [
        &a,
        &b,
        &c,
        &s.path("jdv/web"),
        &s.path("jdv/web/deeper"),
        &root,
    ] {
        assert!(
            report.removed.contains(p),
            "{} not reported in {:?}",
            p.display(),
            report.removed
        );
    }
    assert_eq!(
        report.removed.last(),
        Some(&root),
        "a directory goes after what it holds"
    );
}

#[test]
fn a_link_to_a_directory_outside_is_removed_and_its_target_survives() {
    let s = Scratch::new("dirlink");
    let root = s.path("jdv");
    let kept = s.file("outside/keep.txt");
    let kept_deeper = s.file("outside/sub/keep.txt");
    s.file("jdv/a.txt");
    let link = s.path("jdv/link");
    symlink(s.path("outside"), &link).unwrap();

    let report = remove_tree(&root, &[&root]).unwrap();

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(!root.exists());
    assert!(
        fs::symlink_metadata(&link).is_err(),
        "the link itself is removed"
    );
    assert!(
        kept.exists() && kept_deeper.exists(),
        "the target's files survive"
    );
    assert!(report.removed.contains(&link));
    assert!(
        report.removed.iter().all(|p| p.starts_with(&root)),
        "{:?}",
        report.removed
    );
}

#[test]
fn a_link_to_a_file_outside_is_removed_and_its_target_survives() {
    let s = Scratch::new("filelink");
    let root = s.path("jdv");
    let kept = s.file("outside.txt");
    fs::create_dir_all(&root).unwrap();
    let link = s.path("jdv/link.txt");
    symlink(&kept, &link).unwrap();

    let report = remove_tree(&root, &[&root]).unwrap();

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(!root.exists());
    assert_eq!(fs::read_to_string(&kept).unwrap(), "outside.txt");
    assert!(report.removed.contains(&link));
}

#[test]
fn the_path_given_as_a_link_is_removed_as_itself() {
    let s = Scratch::new("toplink");
    let kept = s.file("outside/keep.txt");
    let root = s.path("jdv");
    symlink(s.path("outside"), &root).unwrap();

    let report = remove_tree(&root, &[&root]).unwrap();

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(fs::symlink_metadata(&root).is_err());
    assert!(kept.exists());
    assert_eq!(report.removed, vec![root]);
}

#[test]
fn a_path_outside_the_allowed_roots_is_refused_with_nothing_removed() {
    let s = Scratch::new("outside");
    let root = s.path("jdv");
    s.file("jdv/a.txt");
    let other = s.file("jdv-other/b.txt");
    let data = s.file("data/c.txt");
    let data_root = s.path("data");

    for path in [
        s.path("jdv-other"),        // a sibling sharing the root's name as a prefix
        s.path("jdv/../jdv-other"), // a `..` segment
        s.path("."),                // the parent of the root
        PathBuf::from("jdv/a.txt"), // relative
        s.path("jdv/./../data"),    // `.` and `..`
    ] {
        match remove_tree(&path, &[&root]) {
            Err(RemoveError::OutsideRoots(p)) => assert_eq!(p, path),
            other => panic!("{} not refused: {other:?}", path.display()),
        }
    }
    assert!(other.exists() && data.exists() && s.path("jdv/a.txt").exists());

    // A path inside the second root is allowed.
    let report = remove_tree(&data_root, &[&root, &data_root]).unwrap();
    assert!(report.failed.is_empty() && !data_root.exists());
    assert!(other.exists() && s.path("jdv/a.txt").exists());
}

#[test]
fn a_path_reached_through_a_link_inside_the_root_is_refused() {
    let s = Scratch::new("through");
    let root = s.path("jdv");
    let kept = s.file("outside/sub/keep.txt");
    fs::create_dir_all(&root).unwrap();
    symlink(s.path("outside"), s.path("jdv/link")).unwrap();

    let path = s.path("jdv/link/sub");
    match remove_tree(&path, &[&root]) {
        Err(RemoveError::ThroughLink(p)) => assert_eq!(p, s.path("jdv/link")),
        other => panic!("not refused: {other:?}"),
    }
    assert!(kept.exists());
}

#[test]
fn a_read_only_file_is_reported_not_skipped_silently() {
    // On Linux a file's own mode doesn't guard its unlinking, so its directory is made read-only too: the same
    // refusal Windows gives a read-only file.
    let s = Scratch::new("readonly");
    let root = s.path("jdv");
    let gone = s.file("jdv/a.txt");
    let locked = s.file("jdv/ro/locked.txt");
    let ro = s.path("jdv/ro");
    mode(&locked, 0o444);
    mode(&ro, 0o555);

    let result = remove_tree(&root, &[&root]);
    mode(&ro, 0o755);
    let report = result.unwrap();

    let failed: Vec<&PathBuf> = report.failed.iter().map(|(p, _)| p).collect();
    assert!(failed.contains(&&locked), "{failed:?}");
    assert!(
        failed.contains(&&ro) && failed.contains(&&root),
        "a directory left non-empty is reported: {failed:?}"
    );
    assert!(locked.exists());
    assert!(
        !gone.exists() && report.removed.contains(&gone),
        "the rest is still removed"
    );
    assert!(!report.removed.contains(&locked));
}

/// The settings file goes, then its folder once that leaves it empty. What is gone already is
/// done, a file that can't go is an error naming it, and a folder that holds anything else stays with it.
#[test]
fn the_settings_file_goes_then_its_folder_only_when_that_leaves_it_empty() {
    let s = Scratch::new("settings");
    let (dir, file) = (s.path("vdd"), s.file("vdd/vdd_settings.xml"));
    remove_settings(&dir, &file).unwrap();
    assert!(!dir.exists());
    remove_settings(&dir, &file).unwrap(); // both gone already
    fs::create_dir(&dir).unwrap();
    remove_settings(&dir, &file).unwrap(); // the file gone already
    assert!(!dir.exists());
    let (file, other) = (s.file("vdd/vdd_settings.xml"), s.file("vdd/other.txt"));
    mode(&dir, 0o555); // as the read-only case above: nothing in the folder can go
    let denied = remove_settings(&dir, &file);
    mode(&dir, 0o755);
    let (denied, want) = (denied.unwrap_err().to_string(), file.display());
    assert!(denied.starts_with(&format!("delete {want}: ")), "{denied}");
    remove_settings(&dir, &file).unwrap();
    assert!(!file.exists() && other.exists(), "never a recursive delete");
}

/// #1712: a folder or a file that is a link is left, with what is behind it, and that is no
/// error; so is a directory under the file's name, and a file under the folder's.
#[test]
fn a_settings_folder_or_file_that_is_a_link_is_left_with_no_error() {
    let s = Scratch::new("settings-link");
    let (kept, real) = (s.file("out/vdd_settings.xml"), s.path("real"));
    let (inner, linked) = (s.file("in/vdd_settings.xml/x"), s.path("linked"));
    symlink(s.path("out"), &linked).unwrap();
    remove_settings(&linked, &linked.join("vdd_settings.xml")).unwrap(); // the folder is a link
    assert!(kept.exists() && fs::symlink_metadata(&linked).is_ok());
    fs::create_dir(&real).unwrap();
    let link = real.join("vdd_settings.xml");
    symlink(&kept, &link).unwrap();
    remove_settings(&real, &link).unwrap(); // the file is a link
    assert!(kept.exists() && fs::symlink_metadata(&link).is_ok());
    remove_settings(&s.path("in"), &s.path("in/vdd_settings.xml")).unwrap();
    remove_settings(&kept, &kept.join("vdd_settings.xml")).unwrap();
    assert!(inner.exists() && kept.exists());
}
