//! Who an account is to the sign-in's allow-list: its groups, and the system's first ordinary uid.
//!
//! [`in_any_group`] looks the account up as [`SpawnSpec::for_user`] does, then asks `getgrouplist` for its
//! primary and supplementary groups and `getgrnam_r` for each allowed name's gid. [`uid_min`] reads
//! `login.defs(5)`'s `UID_MIN` from text; [`system_uid_min`] reads `/etc/login.defs`.

use std::ffi::{CString, c_char, c_int, c_uint};
use std::io;
use std::path::Path;

use crate::spawn::{SpawnSpec, resolve_groups};

unsafe extern "C" {
    fn getgrnam_r(
        name: *const c_char,
        grp: *mut Group,
        buf: *mut c_char,
        buflen: usize,
        result: *mut *mut Group,
    ) -> c_int;
}

/// glibc `struct group` (Linux).
#[repr(C)]
struct Group {
    gr_name: *mut c_char,
    gr_passwd: *mut c_char,
    gr_gid: c_uint,
    gr_mem: *mut *mut c_char,
}

const ERANGE: c_int = 34;
/// The largest buffer a group's entry may need: a group of many members needs more than a user's entry.
const MAX_BUF: usize = 1 << 24;

/// The first ordinary uid when `login.defs` doesn't say: Debian's and Ubuntu's.
pub const DEFAULT_UID_MIN: u32 = 1000;

/// The system's `login.defs`.
pub const LOGIN_DEFS: &str = "/etc/login.defs";

/// True when `user`'s primary group or one of its supplementary groups is named in `groups`. A name that is
/// no group matches nobody; an unknown `user`, or a lookup that fails, is an error.
pub fn in_any_group(user: &str, groups: &[String]) -> io::Result<bool> {
    let account = SpawnSpec::for_user(user)?;
    let held = resolve_groups(&account.user, account.gid)?;
    for name in groups {
        if group_gid(name)?.is_some_and(|gid| held.contains(&gid)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a group named `name` exists.
pub fn group_exists(name: &str) -> io::Result<bool> {
    group_gid(name).map(|gid| gid.is_some())
}

/// The gid of the group `name`, through `getgrnam_r`; `None` when there is no such group.
fn group_gid(name: &str) -> io::Result<Option<u32>> {
    let Ok(cname) = CString::new(name) else {
        return Ok(None);
    };
    let mut cap = 1024usize;
    loop {
        let mut buf = vec![0 as c_char; cap];
        let mut grp = Group {
            gr_name: std::ptr::null_mut(),
            gr_passwd: std::ptr::null_mut(),
            gr_gid: 0,
            gr_mem: std::ptr::null_mut(),
        };
        let mut result: *mut Group = std::ptr::null_mut();
        // SAFETY: `cname` is NUL-terminated; `grp` and `result` are valid out-pointers; `buf` holds `cap`
        // bytes. Only `gr_gid`, a plain integer, is read afterwards, so nothing points into `buf` once it goes.
        let r = unsafe { getgrnam_r(cname.as_ptr(), &mut grp, buf.as_mut_ptr(), cap, &mut result) };
        if r == ERANGE && cap < MAX_BUF {
            cap *= 2;
            continue;
        }
        return match r {
            0 if result.is_null() => Ok(None),
            0 => Ok(Some(grp.gr_gid)),
            // ENOENT, ESRCH, EBADF, EPERM: glibc's "no such group" codes, as for_user reads them.
            1 | 2 | 3 | 9 => Ok(None),
            _ => Err(io::Error::from_raw_os_error(r)),
        };
    }
}

/// `UID_MIN` in `login_defs`'s text: the last line that sets it wins, and its value is read as `strtoul`
/// with base 0 reads it, as `login.defs(5)` is read. [`DEFAULT_UID_MIN`] when no line sets it, when its value
/// isn't a number, and when it is 0, which would make every system account ordinary.
pub fn uid_min(login_defs: &str) -> u32 {
    let value = login_defs.lines().rev().find_map(|line| {
        let rest = line
            .trim_start_matches([' ', '\t'])
            .strip_prefix("UID_MIN")?;
        let rest = rest.trim_end_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
        // As shadow reads a line: C's white space trimmed from its end, spaces and tabs before the key. A bare
        // key is skipped; a value is all of it after spaces, tabs and quotes, up to the next quote.
        if rest.is_empty() || !rest.starts_with([' ', '\t']) {
            return None;
        }
        let value = rest.trim_start_matches([' ', '\t', '"']);
        Some(value.split('"').next().unwrap_or_default())
    });
    value
        .and_then(c_number)
        .filter(|&uid| uid != 0)
        .unwrap_or(DEFAULT_UID_MIN)
}

/// `v` as `strtoul(v, &end, 0)` reads it when `end` reaches the end, as shadow reads `login.defs`: `0x` or
/// `0X` then hex, a leading `0` then octal, else decimal, after an optional `+`.
fn c_number(v: &str) -> Option<u32> {
    let v = v.strip_prefix('+').unwrap_or(v);
    let (digits, radix) = match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(hex) => (hex, 16),
        None if v.len() > 1 && v.starts_with('0') => (&v[1..], 8),
        None => (v, 10),
    };
    // from_str_radix would take a sign of its own.
    if !digits.starts_with(|c: char| c.is_digit(radix)) {
        return None;
    }
    u32::from_str_radix(digits, radix).ok()
}

/// [`uid_min`] of the file at `path`, or [`DEFAULT_UID_MIN`] when it can't be read.
pub fn read_uid_min(path: &Path) -> u32 {
    std::fs::read_to_string(path).map_or(DEFAULT_UID_MIN, |text| uid_min(&text))
}

/// [`read_uid_min`] of [`LOGIN_DEFS`].
pub fn system_uid_min() -> u32 {
    read_uid_min(Path::new(LOGIN_DEFS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// `id`'s answer: `id <args>`.
    fn id(args: &[&str]) -> Vec<String> {
        let out = Command::new("id").args(args).output().unwrap();
        assert!(out.status.success(), "id {args:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn uid_min_reads_the_setting_or_gives_1000() {
        for (text, want) in [
            ("UID_MIN 1000\n", 1000),
            ("UID_MIN\t\t\t  500\n", 500),
            ("MAIL_DIR /var/mail\nUID_MIN 2000\nUID_MAX 60000\n", 2000),
            ("  UID_MIN 1500  \n", 1500),
            ("UID_MIN 700\nUID_MIN 800\n", 800),
            ("", 1000),
            ("UID_MAX 60000\nSYS_UID_MIN 100\n", 1000),
            ("#UID_MIN 500\n", 1000),
            ("# UID_MIN 500\nUID_MIN 1200\n", 1200),
            ("UID_MIN abc\n", 1000),
            ("UID_MIN -5\n", 1000),
            ("UID_MIN 99999999999\n", 1000),
            ("UID_MIN\n", 1000),
            ("UID_MINIMUM 500\n", 1000),
            // strtoul(…, 0), as login.defs(5) is read: hex, octal, decimal; the whole value or nothing.
            ("UID_MIN 0x7D0\n", 2000),
            ("UID_MIN 0X7d0\n", 2000),
            ("UID_MIN 03720\n", 2000),
            ("UID_MIN +1500\n", 1500),
            ("UID_MIN 08\n", 1000),
            ("UID_MIN 0x\n", 1000),
            ("UID_MIN 0x+10\n", 1000),
            ("UID_MIN 1000abc\n", 1000),
            // Quotes are skipped and cut the value, as shadow reads it.
            ("UID_MIN \"1500\"\n", 1500),
            ("UID_MIN \" 1500\"\n", 1500),
            ("UID_MIN \"0x7D0\"\n", 2000),
            ("UID_MIN \"1500\n", 1500),
            ("UID_MIN \"\"\n", 1000),
            // A bare key is skipped; a value is all of it up to a quote, so more words aren't a number.
            ("UID_MIN 2000\nUID_MIN\n", 2000),
            ("UID_MIN 2000\nUID_MIN  \n", 2000),
            ("UID_MIN 500 # note\n", 1000),
            ("UID_MIN 2000 x\n", 1000),
            // Only C's white space ends a line, only spaces and tabs come before the key, and the value
            // keeps everything up to the quote.
            ("UID_MIN \"500 \"\n", 1000),
            ("UID_MIN 500 \"x\n", 1000),
            ("UID_MIN 2000\n\x0bUID_MIN 500\n", 2000),
            ("UID_MIN 500\u{a0}\n", 1000),
            ("UID_MIN\t\"1500\" \n", 1500),
            // 0 would make every system account ordinary: it reads as 1000.
            ("UID_MIN 0\n", 1000),
            ("UID_MIN 00\n", 1000),
            ("UID_MIN 0x0\n", 1000),
            ("UID_MIN 60000\n", 60000),
        ] {
            assert_eq!(uid_min(text), want, "{text:?}");
        }
    }

    #[test]
    fn read_uid_min_reads_a_file_or_gives_1000() {
        let dir = std::env::temp_dir().join(format!("jdv-accounts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("login.defs");
        std::fs::write(&file, "UID_MIN 1234\n").unwrap();
        assert_eq!(read_uid_min(&file), 1234);
        assert_eq!(read_uid_min(&dir.join("absent")), DEFAULT_UID_MIN);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_test_user_is_in_its_own_groups() {
        let user = id(&["-un"]).remove(0);
        let primary = id(&["-gn", &user]).remove(0);
        assert!(
            in_any_group(&user, &names(&[&primary])).unwrap(),
            "{primary}"
        );
        for group in id(&["-Gn", &user]) {
            assert!(
                in_any_group(&user, std::slice::from_ref(&group)).unwrap(),
                "{group}"
            );
        }
        let both = names(&["jdv-no-such-group-xyz", &primary]);
        assert!(in_any_group(&user, &both).unwrap());
    }

    #[test]
    fn no_group_or_an_unknown_one_matches_nobody() {
        let user = id(&["-un"]).remove(0);
        assert!(!in_any_group(&user, &[]).unwrap());
        let unknown = names(&["jdv-no-such-group-xyz", "a\0b", ""]);
        assert!(!in_any_group(&user, &unknown).unwrap());
        // root's group, unless the test runs in it.
        if !id(&["-Gn", &user]).iter().any(|g| g == "root") {
            assert!(!in_any_group(&user, &names(&["root"])).unwrap());
        }
    }

    #[test]
    fn a_group_exists_or_not() {
        let user = id(&["-un"]).remove(0);
        assert!(group_exists(&id(&["-gn", &user]).remove(0)).unwrap());
        assert!(!group_exists("jdv-no-such-group-xyz").unwrap());
    }

    #[test]
    fn an_unknown_user_is_an_error() {
        let groups = names(&["root"]);
        let e = in_any_group("jdv-no-such-user-xyz", &groups).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        let e = in_any_group("jdv-no-such-user-xyz", &[]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }
}
