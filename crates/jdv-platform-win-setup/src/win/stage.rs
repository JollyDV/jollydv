//! The protected copy and deletion at restart (#1544).
//!
//! `uninstall.ps1` runs as an elevated administrator, not SYSTEM, so `GetTempPath2` would give that administrator's
//! own `%TEMP%`, where a non-elevated process of the same user can swap the staged directory before it runs (#1544).
//! [`stage`] uses `%SystemRoot%\SystemTemp` instead, once the writer check finds that only SYSTEM, Administrators and
//! TrustedInstaller own or write it. It creates a directory with a random name there, with the data access list
//! in the same call. On "already exists" it tries a fresh name, at most 5 times. It copies `jdv-setup.exe`'s
//! contents into it and schedules the copy, then its directory, for deletion at the next restart (`MoveFileExW`).
//!
//! The deletes: a path already gone is done; a locked file, an image in use or a directory that still holds what is
//! scheduled is scheduled at restart and reported (exit code 3010); a tree goes through
//! [`remove::remove_tree`], which never follows a reparse point, and what it can't remove is scheduled the same way.

use std::collections::hash_map::RandomState;
use std::fs::{File, OpenOptions};
use std::hash::BuildHasher;
use std::io;
use std::path::Path;

use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_DELAY_UNTIL_REBOOT,
    MoveFileExW,
};
use windows::core::PCWSTR;

use super::{acl, os};
use crate::plan::refuse_writable;
use crate::remove;
use crate::system::{Deleted, DirAccess, Security, SysResult, SystemError};

/// How many random names are tried before a refusal.
const TRIES: usize = 5;
/// `ERROR_ALREADY_EXISTS`.
const EXISTS: u32 = 183;

/// Makes the protected copy and returns its path.
pub fn stage() -> SysResult<String> {
    let parent = os::system_temp_dir()?;
    let (attributes, security) = acl::read(&parent)?
        .ok_or_else(|| SystemError(format!("stage-uninstall: {parent} not found")))?;
    judge(&parent, attributes, &security)?;
    let random = || RandomState::new().hash_one(());
    let dir = unique(&parent, random, |d| acl::create_new(d, DirAccess::Data))?;
    let copy = format!(r"{dir}\jdv-setup.exe");
    let me = std::env::current_exe().map_err(|e| SystemError(format!("current_exe: {e}")))?;
    let copied = copy_contents(&me, &copy, true);
    // The file first (a partial one too), then the directory, which has to be empty by then.
    let file = if Path::new(&copy).exists() {
        at_restart(&copy)
    } else {
        Ok(())
    };
    copied.and(file).and(at_restart(&dir))?;
    Ok(copy)
}

/// Refuses a parent that is a reparse point, not a directory, or owned or writable by anyone but SYSTEM,
/// Administrators and TrustedInstaller (preflight's writer check).
fn judge(parent: &str, attributes: u32, security: &Security) -> SysResult<()> {
    let refused = |why: String| SystemError(format!("stage-uninstall: refused: {why}"));
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0
    {
        return Err(refused(format!(
            "{parent} is not a directory, or a reparse point"
        )));
    }
    refuse_writable(parent, security).map_err(|r| refused(r.to_string()))
}

/// A new directory `jdv-uninstall-<16 hex digits>` under `parent`, made by `create`; a name that exists (183) is
/// replaced by a fresh one, at most [`TRIES`] times.
fn unique(
    parent: &str,
    mut random: impl FnMut() -> u64,
    mut create: impl FnMut(&str) -> Result<(), (u32, SystemError)>,
) -> SysResult<String> {
    for _ in 0..TRIES {
        let dir = format!(
            r"{}\jdv-uninstall-{:016x}",
            parent.trim_end_matches('\\'),
            random()
        );
        match create(&dir) {
            Ok(()) => return Ok(dir),
            Err((EXISTS, _)) => {}
            Err((_, e)) => return Err(e),
        }
    }
    Err(SystemError(format!(
        "stage-uninstall: refused: {TRIES} new names under {parent} all exist"
    )))
}

/// Copies `from`'s contents, not its streams or attributes, to `to`: a new file when `new`, else created or
/// truncated.
pub fn copy_contents(from: &Path, to: &str, new: bool) -> SysResult<()> {
    let failed =
        |call: &str, path: &str, e: std::io::Error| SystemError(format!("{call} {path}: {e}"));
    let from_text = from.display().to_string();
    let mut source = File::open(from).map_err(|e| failed("open", &from_text, e))?;
    let mut options = OpenOptions::new();
    options.write(true);
    if new {
        options.create_new(true)
    } else {
        options.create(true).truncate(true)
    };
    let mut target = options.open(to).map_err(|e| failed("create", to, e))?;
    std::io::copy(&mut source, &mut target).map_err(|e| failed("copy to", to, e))?;
    target.sync_all().map_err(|e| failed("flush", to, e))
}

/// A delete's outcome: done when it went or was gone; on a sharing violation (32), access denied (5: an image in use)
/// or a directory not empty (145), `schedule`d at restart; anything else a named error.
fn outcome(
    call: &str,
    path: &str,
    result: io::Result<()>,
    schedule: impl FnOnce(&str) -> SysResult<()>,
) -> SysResult<Deleted> {
    match result {
        Ok(()) => Ok(Deleted::Done),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Deleted::Done),
        Err(e) if matches!(e.raw_os_error(), Some(32 | 5 | 145)) => {
            schedule(path).map(|()| Deleted::AtRestart)
        }
        Err(e) => Err(SystemError(format!("{call} {path}: {e}"))),
    }
}

/// Deletes a file (a link as itself), or schedules it at restart when it is in use.
pub fn delete_file(path: &str) -> SysResult<Deleted> {
    outcome("DeleteFileW", path, std::fs::remove_file(path), at_restart)
}

/// Removes an empty directory (a junction as itself), or schedules it after what it still holds.
pub fn remove_dir(path: &str) -> SysResult<Deleted> {
    outcome(
        "RemoveDirectoryW",
        path,
        std::fs::remove_dir(path),
        at_restart,
    )
}

/// Removes `path` and everything in it inside `roots`, never through a reparse point; what is left is scheduled at
/// restart, children before their directory, as the removal's report lists them.
pub fn remove_tree(path: &str, roots: &[&Path]) -> SysResult<Deleted> {
    let report =
        remove::remove_tree(Path::new(path), roots).map_err(|e| SystemError(e.to_string()))?;
    let mut out = Deleted::Done;
    for (left, e) in report.failed {
        let left = left.display().to_string();
        if outcome("remove", &left, Err(e), at_restart)? == Deleted::AtRestart {
            out = Deleted::AtRestart;
        }
    }
    Ok(out)
}

/// Schedules `path`, a file or an empty directory, for deletion at the next restart.
pub fn at_restart(path: &str) -> SysResult<()> {
    let name: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: `name` is NUL-terminated UTF-16 that outlives the call; no new name means a delete.
    unsafe {
        MoveFileExW(
            PCWSTR(name.as_ptr()),
            PCWSTR::null(),
            MOVEFILE_DELAY_UNTIL_REBOOT,
        )
    }
    .map_err(|e| SystemError(format!("MoveFileExW {path} (at restart): {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{Principal, Writer};

    fn error(text: &str) -> SystemError {
        SystemError(text.to_owned())
    }

    #[test]
    fn a_locked_delete_is_scheduled_at_restart_and_a_gone_one_is_done() {
        use std::io::{Error, ErrorKind};
        let mut scheduled = Vec::new();
        let mut at = |p: &str| {
            scheduled.push(p.to_owned());
            Ok(())
        };
        assert_eq!(outcome("delete", "a", Ok(()), &mut at), Ok(Deleted::Done));
        assert_eq!(
            outcome(
                "delete",
                "b",
                Err(Error::from(ErrorKind::NotFound)),
                &mut at
            ),
            Ok(Deleted::Done)
        );
        for code in [32, 5, 145] {
            assert_eq!(
                outcome("delete", "c", Err(Error::from_raw_os_error(code)), &mut at),
                Ok(Deleted::AtRestart)
            );
        }
        assert!(outcome("delete", "d", Err(Error::from_raw_os_error(87)), &mut at).is_err());
        assert_eq!(scheduled, ["c", "c", "c"]);
    }

    #[test]
    fn a_taken_name_is_replaced_at_most_five_times() {
        let (mut n, mut tried) = (0, Vec::new());
        let mut create = |d: &str| {
            tried.push(d.to_owned());
            if tried.len() < 3 {
                Err((EXISTS, error("taken")))
            } else {
                Ok(())
            }
        };
        let made = unique(
            r"C:\Windows\SystemTemp\",
            || {
                n += 1;
                n
            },
            &mut create,
        );
        assert_eq!(
            made.as_deref(),
            Ok(r"C:\Windows\SystemTemp\jdv-uninstall-0000000000000003")
        );
        let always = unique(r"C:\T", || 7, |_| Err((EXISTS, error("taken"))));
        assert_eq!(
            always,
            Err(error(
                r"stage-uninstall: refused: 5 new names under C:\T all exist"
            ))
        );
        assert_eq!(
            unique(r"C:\T", || 7, |_| Err((5, error("denied")))),
            Err(error("denied"))
        );
    }

    #[test]
    fn a_parent_others_can_write_or_a_link_is_refused() {
        let ours = Security {
            owner: Principal::System,
            writers: vec![],
            owner_rights_withhold_write_dac: false,
            readers: vec![],
        };
        let dir = FILE_ATTRIBUTE_DIRECTORY.0;
        assert_eq!(judge(r"C:\T", dir, &ours), Ok(()));
        assert!(judge(r"C:\T", dir | FILE_ATTRIBUTE_REPARSE_POINT.0, &ours).is_err());
        assert!(judge(r"C:\T", 0, &ours).is_err());
        let user = Writer {
            principal: Principal::Other("S-1-5-32-545".into()),
            inherit_only: false,
        };
        let open = Security {
            writers: vec![user],
            ..ours
        };
        assert!(
            judge(r"C:\T", dir, &open)
                .is_err_and(|e| e.0.starts_with("stage-uninstall: refused: "))
        );
    }
}
