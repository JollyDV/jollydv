//! Xorg (dummy driver) for a virtual session.
//!
//! Xorg is run directly, as the session user, through [`spawn_as_user`]. It picks a free display, binds
//! `/tmp/.X11-unix/X<n>`, then prints `<n>\n` on fd 1 (`-displayfd 1`). The display is accepted only if the
//! child is still alive and `X<n>` is a socket owned by the session user in the root-owned, sticky
//! `/tmp/.X11-unix`, where no other user can create or replace it. Xorg 21.1 writes no `/tmp/.X<n>-lock`
//! under `-displayfd` (seen on a real host), so the lock file can't be the check. Dropping
//! [`Xorg`] kills and reaps it.

use crate::spawn::{Cgroup, SpawnSpec, spawn_as_user};
use std::ffi::{c_int, c_short, c_ulong};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

const XORG: &str = "/usr/lib/xorg/Xorg";
const SOCKET_DIR: &str = "/tmp/.X11-unix";
const READY_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const POLLIN: c_short = 1;
const EINTR: i32 = 4;
const O_NOFOLLOW: c_int = if cfg!(target_arch = "aarch64") {
    0o100000
} else {
    0o400000
};

#[repr(C)]
pub(crate) struct PollFd {
    pub(crate) fd: c_int,
    pub(crate) events: c_short,
    pub(crate) revents: c_short,
}

unsafe extern "C" {
    pub(crate) fn poll(fds: *mut PollFd, n: c_ulong, timeout_ms: c_int) -> c_int;
}

/// Parses the `<n>\n` that `-displayfd` writes. `Ok(None)` means the line is not complete yet.
fn parse_displayfd(buf: &[u8]) -> io::Result<Option<u32>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad displayfd output");
    let Some(end) = buf.iter().position(|&b| b == b'\n') else {
        return if buf.len() > 16 { Err(bad()) } else { Ok(None) };
    };
    let digits = &buf[..end];
    if digits.is_empty() || digits.len() > 6 || !digits.iter().all(u8::is_ascii_digit) {
        return Err(bad());
    }
    std::str::from_utf8(digits)
        .ok()
        .and_then(|s| s.parse().ok())
        .map(Some)
        .ok_or_else(bad)
}

/// Reads the display number from `rd` with `poll` and a deadline; EOF or a timeout is an error.
fn read_display(rd: &mut (impl Read + AsRawFd), timeout: Duration) -> io::Result<u32> {
    let end = Instant::now() + timeout;
    let mut buf = Vec::new();
    loop {
        if let Some(n) = parse_displayfd(&buf)? {
            return Ok(n);
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut p = PollFd {
            fd: rd.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        let ms = left.as_millis().min(i32::MAX as u128) as c_int + 1;
        // SAFETY: `p` is one valid pollfd and the count passed is 1.
        let r = unsafe { poll(&mut p, 1, ms) };
        if r < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(e);
        }
        if r == 0 {
            continue;
        }
        let mut chunk = [0u8; 32];
        match rd.read(&mut chunk)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            k => buf.extend_from_slice(&chunk[..k]),
        }
    }
}

/// Accepts display `n` only if `child` is alive, `dir` (not a symlink) is owned by `dir_owner` and sticky,
/// and `<dir>/X<n>` is a socket (not a symlink) owned by `uid`, the session user Xorg runs as.
fn accept(child: &mut Child, n: u32, dir: &Path, dir_owner: u32, uid: u32) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Err(io::Error::other("Xorg exited"));
    }
    let d = fs::symlink_metadata(dir)?;
    if !d.is_dir() || d.uid() != dir_owner || d.mode() & 0o1000 == 0 {
        return Err(io::Error::other(
            "the X socket directory is not root-owned and sticky",
        ));
    }
    let m = fs::symlink_metadata(dir.join(format!("X{n}")))?;
    if m.file_type().is_socket() && m.uid() == uid {
        Ok(())
    } else {
        Err(io::Error::other(
            "the display socket is not the session user's",
        ))
    }
}

/// Opens a session log for appending, refusing a symlink in the last component.
pub(crate) fn open_log(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .append(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
}

/// A running Xorg; dropping it kills and reaps the process.
pub struct Xorg {
    child: Child,
    display: u32,
}

impl Xorg {
    /// Starts Xorg for `spec`'s user, inside `cg` if given. `xauthority` and `log` are the session's
    /// `xauthority` and `xorg.log`; `jdv-dummy.conf` is looked up in /etc/X11 by Xorg itself.
    pub fn start(
        mut spec: SpawnSpec,
        cg: Option<&Cgroup>,
        xauthority: &Path,
        log: &Path,
    ) -> io::Result<Self> {
        let xauth = xauthority
            .to_str()
            .ok_or(io::ErrorKind::InvalidInput)?
            .to_owned();
        spec.program = XORG.into();
        spec.args = [
            "-displayfd",
            "1",
            "-auth",
            &xauth,
            "-nolisten",
            "tcp",
            "-noreset",
            "-novtswitch",
            "-sharevts",
            "-logfile",
            "/dev/null",
            "-config",
            "jdv-dummy.conf",
        ]
        .map(String::from)
        .into();
        let null = File::open("/dev/null")?;
        let log = open_log(log)?;
        let (mut rd, wr) = io::pipe()?;
        let stdio = [null.into(), OwnedFd::from(wr), log.into()];
        let uid = spec.uid;
        let child = spawn_as_user(&spec, cg, stdio)?;
        // From here on, any early return drops `x`, which kills the child.
        let mut x = Self { child, display: 0 };
        x.display = read_display(&mut rd, READY_TIMEOUT)?;
        accept(&mut x.child, x.display, Path::new(SOCKET_DIR), 0, uid)?;
        Ok(x)
    }

    /// The display number Xorg chose.
    pub fn display(&self) -> u32 {
        self.display
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Xorg {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn displayfd_output_parses() {
        assert_eq!(parse_displayfd(b"").unwrap(), None);
        assert_eq!(parse_displayfd(b"12").unwrap(), None);
        assert_eq!(parse_displayfd(b"0\n").unwrap(), Some(0));
        assert_eq!(parse_displayfd(b"12\n").unwrap(), Some(12));
        for bad in [&b"\n"[..], b"x1\n", b"-1\n", b"1 \n", b"1234567\n"] {
            assert!(parse_displayfd(bad).is_err(), "{bad:?}");
        }
        assert!(parse_displayfd(&[b'1'; 17]).is_err());
    }

    #[test]
    fn read_display_gets_number() {
        let (mut rd, mut wr) = io::pipe().unwrap();
        io::Write::write_all(&mut wr, b"7\n").unwrap();
        assert_eq!(read_display(&mut rd, Duration::from_secs(1)).unwrap(), 7);
    }

    #[test]
    fn eof_before_number_fails() {
        let (mut rd, wr) = io::pipe().unwrap();
        drop(wr);
        let e = read_display(&mut rd, Duration::from_secs(1)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn timeout_before_number_fails() {
        let (mut rd, _wr) = io::pipe().unwrap();
        let t = Instant::now();
        let e = read_display(&mut rd, Duration::from_millis(100)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn only_the_session_users_socket_in_a_sticky_dir_is_accepted() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::os::unix::net::UnixListener;
        let dir = std::env::temp_dir().join(format!("jdv-xorg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let me = fs::metadata(&dir).unwrap().uid();
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let _sock = UnixListener::bind(dir.join("X77")).unwrap();
        fs::write(dir.join("X79"), b"").unwrap();
        symlink(dir.join("X77"), dir.join("X80")).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(accept(&mut child, 77, &dir, me, me).is_err()); // not sticky
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(accept(&mut child, 77, &dir, me, me).is_ok());
        assert!(accept(&mut child, 77, &dir, me, me + 1).is_err()); // another user's socket
        assert!(accept(&mut child, 77, &dir, me + 1, me).is_err()); // directory owned by someone else
        assert!(accept(&mut child, 78, &dir, me, me).is_err()); // no socket
        assert!(accept(&mut child, 79, &dir, me, me).is_err()); // a plain file
        assert!(accept(&mut child, 80, &dir, me, me).is_err()); // a symlink to the socket
        let link = dir.with_extension("link");
        let _ = fs::remove_file(&link);
        symlink(&dir, &link).unwrap();
        assert!(accept(&mut child, 77, &link, me, me).is_err()); // the directory through a symlink
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(accept(&mut child, 77, &dir, me, me).is_err()); // dead child
        let _ = fs::remove_file(&link);
        let _ = fs::remove_dir_all(&dir);
    }

    fn is_root() -> bool {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: geteuid has no preconditions.
        unsafe { geteuid() == 0 }
    }

    /// A different uid without the cookie is refused by the server.
    #[test]
    fn other_uid_without_cookie_is_refused() {
        use crate::session_files::SessionFiles;
        use std::os::unix::process::CommandExt;
        let have = |p: &str| Path::new(p).exists();
        if !is_root()
            || !have(XORG)
            || !have("/etc/X11/jdv-dummy.conf")
            || !have("/usr/bin/xdpyinfo")
            || !have("/sys/fs/cgroup/cgroup.controllers")
        {
            eprintln!("skipped: needs root, Xorg, the installed conf, xdpyinfo and cgroup v2");
            return;
        }
        let id = "xorg-test";
        let files = SessionFiles::create(id, (65534, 65534)).unwrap();
        let cg = Cgroup::create_under_self(id).unwrap();
        let dir = Path::new("/run/jdv").join(id);
        let spec = SpawnSpec {
            program: XORG.into(),
            args: vec![],
            user: "nobody".into(),
            uid: 65534,
            gid: 65534,
            home: "/nonexistent".into(),
            shell: "/usr/sbin/nologin".into(),
            display: String::new(),
            xauthority: dir.join("xauthority").to_str().unwrap().into(),
            xdg_runtime_dir: dir.join("runtime").to_str().unwrap().into(),
            rust_log: None,
            login_env: Vec::new(),
        };
        let x = Xorg::start(
            spec,
            Some(&cg),
            &dir.join("xauthority"),
            &dir.join("xorg.log"),
        );
        let refused = x.as_ref().map_err(|e| e.to_string()).map(|x| {
            Command::new("/usr/bin/xdpyinfo")
                .arg("-display")
                .arg(format!(":{}", x.display()))
                .env_clear()
                .uid(1)
                .gid(1)
                .output()
                .map(|o| !o.status.success())
        });
        drop(x);
        cg.kill_and_remove().unwrap();
        files.remove().unwrap();
        assert!(refused.unwrap().unwrap());
    }
}
