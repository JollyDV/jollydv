//! Root-safe per-session files under `/run/jdv/<session>/`.
//!
//! Everything inside the session directory is made and removed through a
//! directory fd (`openat`/`mkdirat`/`unlinkat` with `O_NOFOLLOW`), never by
//! path, so a user who owns `runtime/` cannot redirect root with a symlink.
//! Kill the session's cgroup before calling [`SessionFiles::remove`] or
//! dropping an uncommitted value.

use std::ffi::{CString, c_char, c_int, c_uint};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use zeroize::Zeroizing;

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
compile_error!("session_files: open(2) flag values are only defined for x86_64 and aarch64");

const AT_FDCWD: c_int = -100;
const AT_REMOVEDIR: c_int = 0x200;
const O_WRONLY: c_int = 1;
const O_CREAT: c_int = 0o100;
const O_EXCL: c_int = 0o200;
const O_CLOEXEC: c_int = 0o2000000;
const O_DIRECTORY: c_int = if cfg!(target_arch = "aarch64") {
    0o40000
} else {
    0o200000
};
const O_NOFOLLOW: c_int = if cfg!(target_arch = "aarch64") {
    0o100000
} else {
    0o400000
};
const ENOENT: i32 = 2;
const ENOTDIR: i32 = 20;
const ELOOP: i32 = 40;
const MAX_DEPTH: u32 = 32;

unsafe extern "C" {
    fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn mkdirat(dirfd: c_int, path: *const c_char, mode: c_uint) -> c_int;
    fn unlinkat(dirfd: c_int, path: *const c_char, flags: c_int) -> c_int;
    fn fchown(fd: c_int, uid: c_uint, gid: c_uint) -> c_int;
}

fn cstr(s: &[u8]) -> io::Result<CString> {
    CString::new(s).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn cvt(r: c_int) -> io::Result<c_int> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

fn open_at(dir: RawFd, name: &[u8], flags: c_int, mode: c_uint) -> io::Result<OwnedFd> {
    let c = cstr(name)?;
    // SAFETY: `c` is a valid NUL-terminated string that outlives the call.
    let fd = cvt(unsafe { openat(dir, c.as_ptr(), flags | O_CLOEXEC, mode) })?;
    // SAFETY: `fd` was just returned by openat and is owned by nobody else.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn open_dir(dir: RawFd, name: &[u8]) -> io::Result<OwnedFd> {
    open_at(dir, name, O_DIRECTORY | O_NOFOLLOW, 0)
}

fn mkdir_at(dir: RawFd, name: &[u8], mode: c_uint) -> io::Result<()> {
    let c = cstr(name)?;
    // SAFETY: `c` is a valid NUL-terminated string that outlives the call.
    cvt(unsafe { mkdirat(dir, c.as_ptr(), mode) }).map(drop)
}

fn unlink_at(dir: RawFd, name: &[u8], flags: c_int) -> io::Result<()> {
    let c = cstr(name)?;
    // SAFETY: `c` is a valid NUL-terminated string that outlives the call.
    cvt(unsafe { unlinkat(dir, c.as_ptr(), flags) }).map(drop)
}

fn chown_fd(fd: &OwnedFd, (uid, gid): (u32, u32)) -> io::Result<()> {
    // SAFETY: `fd` is a valid open descriptor for the duration of the call.
    cvt(unsafe { fchown(fd.as_raw_fd(), uid, gid) }).map(drop)
}

fn not_found(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.raw_os_error() == Some(ENOENT) => Ok(()),
        r => r,
    }
}

/// Remove everything in `dir` through fds; symlinks are unlinked, never followed.
fn empty_dir(dir: &OwnedFd, depth: u32) -> io::Result<()> {
    let fd = dir.as_raw_fd();
    let mut names = Vec::new();
    for e in std::fs::read_dir(format!("/proc/self/fd/{fd}"))? {
        names.push(e?.file_name());
    }
    for n in names {
        let n = n.as_bytes();
        match open_dir(fd, n) {
            Ok(sub) if depth < MAX_DEPTH => {
                empty_dir(&sub, depth + 1)?;
                unlink_at(fd, n, AT_REMOVEDIR)?;
            }
            Ok(_) => return Err(io::Error::other("runtime tree too deep")),
            Err(e) if matches!(e.raw_os_error(), Some(ENOTDIR | ELOOP)) => {
                not_found(unlink_at(fd, n, 0))?
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// A 16-byte MIT-MAGIC-COOKIE-1, zeroized on drop.
pub struct Cookie(Zeroizing<[u8; 16]>);

impl Cookie {
    /// Draw a fresh cookie from the OS RNG.
    pub fn random() -> io::Result<Self> {
        let mut b = Zeroizing::new([0u8; 16]);
        File::open("/dev/urandom")?.read_exact(&mut *b)?;
        Ok(Self(b))
    }

    pub fn from_bytes(b: [u8; 16]) -> Self {
        Self(Zeroizing::new(b))
    }

    /// One Xauthority entry: FamilyWild, empty address, empty display number.
    pub fn xauthority(&self) -> Zeroizing<Vec<u8>> {
        const NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";
        let mut v = Zeroizing::new(Vec::with_capacity(44));
        v.extend_from_slice(&0xFFFFu16.to_be_bytes());
        v.extend_from_slice(&0u16.to_be_bytes()); // address
        v.extend_from_slice(&0u16.to_be_bytes()); // display number
        v.extend_from_slice(&(NAME.len() as u16).to_be_bytes());
        v.extend_from_slice(NAME);
        v.extend_from_slice(&16u16.to_be_bytes());
        v.extend_from_slice(&*self.0);
        v
    }
}

/// The session directory and its three entries; removed on drop unless committed.
pub struct SessionFiles {
    root: OwnedFd,
    dir: OwnedFd,
    name: String,
    armed: bool,
}

impl SessionFiles {
    /// Create `/run/jdv/<session>/` (root-owned run dir required) for `owner` (uid, gid).
    pub fn create(session: &str, owner: (u32, u32)) -> io::Result<Self> {
        Self::create_in(Path::new("/run/jdv"), session, owner, 0)
    }

    fn create_in(root: &Path, session: &str, owner: (u32, u32), root_uid: u32) -> io::Result<Self> {
        let ok = (1..=64).contains(&session.len())
            && session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !ok {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "bad session id",
            ));
        }
        let root_c = root.as_os_str().as_bytes();
        let root = match open_dir(AT_FDCWD, root_c) {
            Err(e) if e.raw_os_error() == Some(ENOENT) => {
                std::fs::create_dir(root)?;
                std::fs::set_permissions(
                    root,
                    std::os::unix::fs::PermissionsExt::from_mode(0o755),
                )?;
                open_dir(AT_FDCWD, root_c)?
            }
            r => r?,
        };
        let f = File::from(root);
        let m = std::os::unix::fs::MetadataExt::uid(&f.metadata()?);
        let mode = std::os::unix::fs::PermissionsExt::mode(&f.metadata()?.permissions());
        if m != root_uid || mode & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "run dir not root-only",
            ));
        }
        let root = OwnedFd::from(f);
        mkdir_at(root.as_raw_fd(), session.as_bytes(), 0o711)?;
        let dir = open_dir(root.as_raw_fd(), session.as_bytes())?;
        // From here on, dropping `s` removes whatever was made.
        let s = Self {
            root,
            dir,
            name: session.to_owned(),
            armed: true,
        };
        let d = s.dir.as_raw_fd();
        let xa = open_at(
            d,
            b"xauthority",
            O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW,
            0o600,
        )?;
        chown_fd(&xa, owner)?;
        let mut xa = File::from(xa);
        xa.write_all(&Cookie::random()?.xauthority())?;
        chown_fd(
            &open_at(
                d,
                b"xorg.log",
                O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW,
                0o600,
            )?,
            owner,
        )?;
        mkdir_at(d, b"runtime", 0o700)?;
        chown_fd(&open_dir(d, b"runtime")?, owner)?;
        Ok(s)
    }

    /// Keep the files; teardown must call [`SessionFiles::remove`].
    pub fn commit(&mut self) {
        self.armed = false;
    }

    /// Remove the three entries and the session directory.
    pub fn remove(mut self) -> io::Result<()> {
        self.cleanup()
    }

    fn cleanup(&mut self) -> io::Result<()> {
        self.armed = false;
        let d = self.dir.as_raw_fd();
        let mut first = Ok(());
        let mut keep = |r: io::Result<()>| {
            if let (Err(e), true) = (not_found(r), first.is_ok()) {
                first = Err(e);
            }
        };
        keep(unlink_at(d, b"xauthority", 0));
        keep(unlink_at(d, b"xorg.log", 0));
        match open_dir(d, b"runtime") {
            Ok(rt) => keep(empty_dir(&rt, 0).and_then(|_| unlink_at(d, b"runtime", AT_REMOVEDIR))),
            Err(e) if matches!(e.raw_os_error(), Some(ENOTDIR | ELOOP)) => {
                keep(unlink_at(d, b"runtime", 0))
            }
            Err(e) => keep(Err(e)),
        }
        keep(unlink_at(
            self.root.as_raw_fd(),
            self.name.as_bytes(),
            AT_REMOVEDIR,
        ));
        first
    }
}

impl Drop for SessionFiles {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.cleanup();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe extern "C" {
        fn geteuid() -> u32;
    }

    /// A private 0755 scratch run dir, owned by the test user (stands in for root).
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("jdv-sf-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir(&p).unwrap();
            std::fs::set_permissions(&p, PermissionsExt::from_mode(0o755)).unwrap();
            Self(p)
        }
        fn make(&self, id: &str) -> io::Result<SessionFiles> {
            // SAFETY: see the extern declaration above.
            let me = unsafe { geteuid() };
            let gid = std::fs::metadata(&self.0).unwrap().gid();
            SessionFiles::create_in(&self.0, id, (me, gid), me)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn bad_session_ids_refused() {
        let s = Scratch::new("ids");
        let long = "a".repeat(65);
        for id in ["", "a/b", "..", ".", "a b", "a\0b", long.as_str()] {
            assert!(s.make(id).is_err(), "{id:?}");
        }
        assert!(s.make("ok_A-1").is_ok());
    }

    #[test]
    fn existing_entries_refused_and_untouched() {
        let s = Scratch::new("exist");
        std::fs::create_dir(s.0.join("d")).unwrap();
        std::fs::write(s.0.join("d/keep"), b"x").unwrap();
        assert!(s.make("d").is_err());
        assert!(s.0.join("d/keep").exists());
        std::fs::write(s.0.join("f"), b"x").unwrap();
        assert!(s.make("f").is_err());
        assert_eq!(std::fs::read(s.0.join("f")).unwrap(), b"x");
        let target = s.0.join("target");
        std::fs::create_dir(&target).unwrap();
        symlink(&target, s.0.join("l")).unwrap();
        assert!(s.make("l").is_err());
        assert!(std::fs::read_dir(&target).unwrap().next().is_none());
    }

    #[test]
    fn writable_run_dir_refused() {
        let s = Scratch::new("perm");
        std::fs::set_permissions(&s.0, PermissionsExt::from_mode(0o777)).unwrap();
        assert!(s.make("x").is_err());
    }

    #[test]
    fn create_modes_and_commit() {
        let s = Scratch::new("modes");
        let mut f = s.make("a").unwrap();
        let mode = |p: &str| std::fs::metadata(s.0.join(p)).unwrap().mode() & 0o7777;
        assert_eq!(mode("a"), 0o711);
        assert_eq!(mode("a/xauthority"), 0o600);
        assert_eq!(mode("a/xorg.log"), 0o600);
        assert_eq!(mode("a/runtime"), 0o700);
        assert_eq!(std::fs::read(s.0.join("a/xauthority")).unwrap().len(), 44);
        f.commit();
        drop(f);
        assert!(s.0.join("a").exists());
        s.make("b").map(drop).unwrap(); // dropped uncommitted
        assert!(!s.0.join("b").exists());
    }

    #[test]
    fn cleanup_never_follows_symlinks() {
        let s = Scratch::new("clean");
        let outside = s.0.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("precious"), b"x").unwrap();
        let f = s.make("a").unwrap();
        let rt = s.0.join("a/runtime");
        symlink(&outside, rt.join("dirlink")).unwrap();
        symlink(outside.join("precious"), rt.join("filelink")).unwrap();
        std::fs::create_dir_all(rt.join("sub/deeper")).unwrap();
        std::fs::write(rt.join("sub/deeper/f"), b"x").unwrap();
        f.remove().unwrap();
        assert!(!s.0.join("a").exists());
        assert!(outside.join("precious").exists());
    }

    #[test]
    fn xauthority_fixed_vector() {
        let c = Cookie::from_bytes(*b"0123456789abcdef");
        let mut want = vec![0xFF, 0xFF, 0, 0, 0, 0, 0, 18];
        want.extend_from_slice(b"MIT-MAGIC-COOKIE-1");
        want.extend_from_slice(&[0, 16]);
        want.extend_from_slice(b"0123456789abcdef");
        assert_eq!(&**c.xauthority(), &want[..]);
    }
}
