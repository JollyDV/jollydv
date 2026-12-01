//! Run-as-user spawn primitive.
//!
//! jdvd is root and multithreaded, so after `fork()` nothing may allocate or take locks. Everything is
//! therefore resolved in the parent (supplementary groups, the cgroup directory and its `cgroup.procs`
//! fd, the environment). `pre_exec` only does, in order: empty the signal mask (children inherit it, and
//! the session worker blocks three signals), write to the cgroup fd, `setsid`, `setgroups`, `setgid`,
//! `setuid`, `umask(022)` and `chdir` to the user's home (else `/`), then marks fds 3.. close-on-exec;
//! any failure aborts the spawn (fail closed).
//!
//! `close_range(3, ~0, CLOSE_RANGE_CLOEXEC)` is used rather than a plain close so the standard library's
//! own exec-error pipe (also in that range) still reports a failed `exec`; every other descriptor,
//! including ones PAM or NSS opened without CLOEXEC, is gone at `exec` (spec/local-channel.md §1).

use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const PATH_VALUE: &str = "/usr/local/bin:/usr/bin:/bin";
const LANG_VALUE: &str = "C.UTF-8";
const SYS_CLOSE_RANGE: c_long = 436;
const CLOSE_RANGE_CLOEXEC: c_uint = 4;

unsafe extern "C" {
    fn getgrouplist(
        user: *const c_char,
        group: c_uint,
        groups: *mut c_uint,
        n: *mut c_int,
    ) -> c_int;
    #[cfg(test)]
    fn getuid() -> c_uint;
    fn getpwnam_r(
        name: *const c_char,
        pwd: *mut Passwd,
        buf: *mut c_char,
        buflen: usize,
        result: *mut *mut Passwd,
    ) -> c_int;
    fn setsid() -> c_int;
    fn setgroups(n: usize, list: *const c_uint) -> c_int;
    fn setgid(gid: c_uint) -> c_int;
    fn setuid(uid: c_uint) -> c_int;
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;
    fn syscall(num: c_long, ...) -> c_long;
    fn sigprocmask(how: c_int, set: *const SigSet, old: *mut SigSet) -> c_int;
    fn umask(mask: c_uint) -> c_uint;
    fn chdir(path: *const c_char) -> c_int;
}

/// glibc's `sigset_t`; all zeros is the empty set.
#[repr(C)]
struct SigSet([u64; 16]);

const SIG_SETMASK: c_int = 2;

/// Unblocks every signal. Called first in `pre_exec`: std's `Command` children inherit the caller's mask,
/// and the session worker blocks SIGTERM, SIGHUP and SIGINT for its signalfd.
fn reset_signal_mask() -> io::Result<()> {
    let empty = SigSet([0; 16]);
    // SAFETY: sigprocmask is async-signal-safe (one syscall, no allocation or lock), so it may run
    // between fork and exec; `empty` is a valid sigset_t and no old mask is asked for.
    if unsafe { sigprocmask(SIG_SETMASK, &empty, std::ptr::null_mut()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Sets umask 022, the unit's value, and enters `home`, else `/`; fails only if both `chdir`s fail.
/// Called in `pre_exec` after `setuid`, so the home is entered as the user.
fn enter_home(home: &CStr) -> io::Result<()> {
    // SAFETY: umask and chdir are async-signal-safe (one syscall each, no allocation or lock), so they
    // may run between fork and exec; `home` and `c"/"` are NUL-terminated and outlive the calls.
    unsafe {
        umask(0o022);
        if chdir(home.as_ptr()) != 0 && chdir(c"/".as_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// glibc `struct passwd` (Linux).
#[repr(C)]
struct Passwd {
    pw_name: *mut c_char,
    pw_passwd: *mut c_char,
    pw_uid: c_uint,
    pw_gid: c_uint,
    pw_gecos: *mut c_char,
    pw_dir: *mut c_char,
    pw_shell: *mut c_char,
}

const ERANGE: c_int = 34;

/// What to run and as whom. Every value is resolved by the caller (jdvd) before the spawn.
#[derive(Clone)]
pub struct SpawnSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub user: String,
    pub uid: u32,
    pub gid: u32,
    pub home: String,
    pub shell: String,
    pub display: String,
    pub xauthority: String,
    pub xdg_runtime_dir: String,
    pub rust_log: Option<String>,
    /// The login (PAM) environment for Xorg, `setxkbmap` and the desktop; empty for
    /// the agent, which gets local-channel §1's list only.
    pub login_env: Vec<(String, String)>,
}

/// Names a login environment never overrides.
const KEEP: [&str; 7] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
];

impl SpawnSpec {
    /// Resolves `name` through `getpwnam_r` into `user`, `uid`, `gid`, `home` and `shell`; the other
    /// fields are left empty for the caller. Call in the parent, before any fork.
    pub fn for_user(name: &str) -> io::Result<SpawnSpec> {
        let cname = CString::new(name).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut cap = 1024usize;
        loop {
            let mut buf = vec![0 as c_char; cap];
            let mut pwd = Passwd {
                pw_name: std::ptr::null_mut(),
                pw_passwd: std::ptr::null_mut(),
                pw_uid: 0,
                pw_gid: 0,
                pw_gecos: std::ptr::null_mut(),
                pw_dir: std::ptr::null_mut(),
                pw_shell: std::ptr::null_mut(),
            };
            let mut result: *mut Passwd = std::ptr::null_mut();
            // SAFETY: `cname` is NUL-terminated; `pwd` and `result` are valid out-pointers; `buf` holds
            // `cap` bytes.
            let r =
                unsafe { getpwnam_r(cname.as_ptr(), &mut pwd, buf.as_mut_ptr(), cap, &mut result) };
            if r == ERANGE && cap < (1 << 20) {
                cap *= 2;
                continue;
            }
            match r {
                0 => {}
                // ENOENT, ESRCH, EBADF, EPERM: glibc's "no such user" codes.
                1 | 2 | 3 | 9 => return Err(io::ErrorKind::NotFound.into()),
                _ => return Err(io::Error::from_raw_os_error(r)),
            }
            if result.is_null() {
                return Err(io::ErrorKind::NotFound.into());
            }
            let text = |p: *mut c_char| {
                if p.is_null() {
                    String::new()
                } else {
                    // SAFETY: on success glibc points these at NUL-terminated strings inside `buf`,
                    // which is still alive.
                    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
                }
            };
            return Ok(SpawnSpec {
                program: PathBuf::new(),
                args: Vec::new(),
                user: text(pwd.pw_name),
                uid: pwd.pw_uid,
                gid: pwd.pw_gid,
                home: text(pwd.pw_dir),
                shell: text(pwd.pw_shell),
                display: String::new(),
                xauthority: String::new(),
                xdg_runtime_dir: String::new(),
                rust_log: None,
                login_env: Vec::new(),
            });
        }
    }

    /// spec/local-channel.md §1's list in its order. A non-empty `login_env` replaces `PATH` and `LANG`,
    /// never overrides the names in [`KEEP`], and adds its other entries after the list, in its order,
    /// keeping the first of a repeated name only.
    pub fn env(&self) -> Vec<(String, String)> {
        let login = |name: &str| {
            self.login_env
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let mut v: Vec<(String, String)> = [
            ("HOME", self.home.as_str()),
            ("USER", &self.user),
            ("LOGNAME", &self.user),
            ("SHELL", &self.shell),
            ("PATH", login("PATH").unwrap_or(PATH_VALUE)),
            ("LANG", login("LANG").unwrap_or(LANG_VALUE)),
            ("DISPLAY", &self.display),
            ("XAUTHORITY", &self.xauthority),
            ("XDG_RUNTIME_DIR", &self.xdg_runtime_dir),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        if let Some(r) = &self.rust_log {
            v.push(("RUST_LOG".into(), r.clone()));
        }
        for (k, val) in &self.login_env {
            if !KEEP.contains(&k.as_str()) && !v.iter().any(|(have, _)| have == k) {
                v.push((k.clone(), val.clone()));
            }
        }
        v
    }
}

/// Primary group first, then the user's supplementary groups, as `getgrouplist` reports them.
pub fn resolve_groups(user: &str, gid: u32) -> io::Result<Vec<u32>> {
    let name = CString::new(user).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut cap: c_int = 32;
    loop {
        let mut buf = vec![0 as c_uint; cap as usize];
        let mut n = cap;
        // SAFETY: `name` is NUL-terminated; `buf` holds `n` entries and `n` is a valid out-pointer.
        let r = unsafe { getgrouplist(name.as_ptr(), gid, buf.as_mut_ptr(), &mut n) };
        if r >= 0 {
            buf.truncate(n as usize);
            return Ok(buf);
        }
        if n <= cap || cap > 65536 {
            return Err(io::Error::other("getgrouplist failed"));
        }
        cap = n;
    }
}

/// A per-session cgroup v2 directory, `session-<id>`, created by the parent.
pub struct Cgroup {
    dir: PathBuf,
}

impl Cgroup {
    /// Creates `session-<id>` under jdvd's own cgroup (read from `/proc/self/cgroup`).
    pub fn create_under_self(id: &str) -> io::Result<Self> {
        let own = fs::read_to_string("/proc/self/cgroup")?;
        let rel = own
            .lines()
            .find_map(|l| l.strip_prefix("0::"))
            .ok_or_else(|| io::Error::other("no cgroup v2 entry"))?;
        Self::create(
            &Path::new(CGROUP_ROOT).join(rel.trim_start_matches('/')),
            id,
        )
    }

    /// Creates `<parent>/session-<id>`. `id` must be `[A-Za-z0-9_-]+` so it cannot escape `parent`.
    pub fn create(parent: &Path, id: &str) -> io::Result<Self> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let dir = parent.join(format!("session-{id}"));
        fs::create_dir(&dir)?;
        Ok(Self { dir })
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Kills every process in the cgroup (a `setsid` can't escape it) and removes the directory.
    pub fn kill_and_remove(self) -> io::Result<()> {
        fs::write(self.dir.join("cgroup.kill"), "1")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match fs::remove_dir(&self.dir) {
                Ok(()) => return Ok(()),
                Err(e) if Instant::now() >= deadline => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}

/// Spawns `spec` as its user, inside `cg` if given, else in the caller's own cgroup (a login session's
/// scope). fds 0–2 of the child are `stdio`; all others are closed at exec.
pub fn spawn_as_user(
    spec: &SpawnSpec,
    cg: Option<&Cgroup>,
    stdio: [OwnedFd; 3],
) -> io::Result<Child> {
    let groups = resolve_groups(&spec.user, spec.gid)?;
    let procs: Option<File> = match cg {
        Some(cg) => Some(
            OpenOptions::new()
                .write(true)
                .open(cg.path().join("cgroup.procs"))?,
        ),
        None => None,
    };
    let procs_fd: Option<RawFd> = procs.as_ref().map(|f| f.as_raw_fd());
    let (uid, gid) = (spec.uid, spec.gid);
    // A home holding a NUL can't be entered; `/` is the fallback either way.
    let home = CString::new(spec.home.as_str()).unwrap_or_else(|_| c"/".to_owned());
    let [i, o, e] = stdio;
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args).env_clear().envs(spec.env());
    cmd.stdin(Stdio::from(i))
        .stdout(Stdio::from(o))
        .stderr(Stdio::from(e));
    // SAFETY: the closure runs between fork and exec and calls only async-signal-safe syscalls
    // (sigprocmask, write, setsid, setgroups, setgid, setuid, umask, chdir, close_range) on data captured
    // by value (an fd, ids, the pre-resolved group list and home); it does not allocate or lock.
    unsafe {
        cmd.pre_exec(move || {
            reset_signal_mask()?;
            // "0" moves the calling process into the cgroup.
            if let Some(fd) = procs_fd
                && write(fd, b"0".as_ptr().cast(), 1) != 1
            {
                return Err(io::Error::last_os_error());
            }
            if setsid() < 0
                || setgroups(groups.len(), groups.as_ptr()) != 0
                || setgid(gid) != 0
                || setuid(uid) != 0
            {
                return Err(io::Error::last_os_error());
            }
            enter_home(&home)?;
            if syscall(
                SYS_CLOSE_RANGE,
                3 as c_uint,
                !0 as c_uint,
                CLOSE_RANGE_CLOEXEC,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn();
    drop(procs);
    child
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::AsFd;

    fn spec(program: &str, args: &[&str]) -> SpawnSpec {
        SpawnSpec {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            user: "nobody".into(),
            uid: 65534,
            gid: 65534,
            home: "/nonexistent".into(),
            shell: "/usr/sbin/nologin".into(),
            display: ":99".into(),
            xauthority: "/nonexistent/.Xauthority".into(),
            xdg_runtime_dir: "/run/user/65534".into(),
            rust_log: None,
            login_env: Vec::new(),
        }
    }

    fn login(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn is_root() -> bool {
        unsafe extern "C" {
            fn geteuid() -> c_uint;
        }
        // SAFETY: geteuid has no preconditions.
        unsafe { geteuid() == 0 }
    }

    #[test]
    fn for_user_resolves_root() {
        let s = SpawnSpec::for_user("root").unwrap();
        assert_eq!((s.user.as_str(), s.uid, s.gid), ("root", 0, 0));
        assert_eq!(s.home, "/root");
        assert!(s.program.as_os_str().is_empty() && s.display.is_empty());
    }

    #[test]
    fn for_user_resolves_the_current_user() {
        let Ok(name) = std::env::var("USER") else {
            eprintln!("skipped: USER unset");
            return;
        };
        let s = SpawnSpec::for_user(&name).unwrap();
        // SAFETY: getuid has no preconditions.
        assert_eq!(s.uid, unsafe { getuid() });
        assert!(!s.home.is_empty());
    }

    #[test]
    fn for_user_errors() {
        let e = SpawnSpec::for_user("jdv-no-such-user-xyz").err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        let e = SpawnSpec::for_user("a\0b").err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn env_is_exactly_the_fixed_set() {
        let mut s = spec("/bin/true", &[]);
        let keys: Vec<_> = s.env().into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            [
                "HOME",
                "USER",
                "LOGNAME",
                "SHELL",
                "PATH",
                "LANG",
                "DISPLAY",
                "XAUTHORITY",
                "XDG_RUNTIME_DIR"
            ]
        );
        s.rust_log = Some("info".into());
        assert_eq!(s.env().last().unwrap().0, "RUST_LOG");
    }

    #[test]
    fn env_with_empty_login_env_is_todays() {
        let s = spec("/bin/true", &[]);
        assert_eq!(
            s.env(),
            login(&[
                ("HOME", "/nonexistent"),
                ("USER", "nobody"),
                ("LOGNAME", "nobody"),
                ("SHELL", "/usr/sbin/nologin"),
                ("PATH", PATH_VALUE),
                ("LANG", LANG_VALUE),
                ("DISPLAY", ":99"),
                ("XAUTHORITY", "/nonexistent/.Xauthority"),
                ("XDG_RUNTIME_DIR", "/run/user/65534"),
            ])
        );
    }

    #[test]
    fn login_env_replaces_path_and_lang_and_follows_the_list() {
        let mut s = spec("/bin/true", &[]);
        s.rust_log = Some("info".into());
        s.login_env = login(&[
            ("XDG_SESSION_ID", "3"),
            ("LANG", "de_DE.UTF-8"),
            ("PATH", "/snap/bin:/usr/bin"),
            ("XDG_CURRENT_DESKTOP", "XFCE"),
        ]);
        let env = s.env();
        let keys: Vec<_> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "HOME",
                "USER",
                "LOGNAME",
                "SHELL",
                "PATH",
                "LANG",
                "DISPLAY",
                "XAUTHORITY",
                "XDG_RUNTIME_DIR",
                "RUST_LOG",
                "XDG_SESSION_ID",
                "XDG_CURRENT_DESKTOP"
            ]
        );
        assert_eq!(env[4].1, "/snap/bin:/usr/bin");
        assert_eq!(env[5].1, "de_DE.UTF-8");
    }

    #[test]
    fn login_env_never_overrides_the_seven() {
        let s0 = spec("/bin/true", &[]);
        let mut s = s0.clone();
        s.login_env = KEEP
            .iter()
            .map(|k| (k.to_string(), "evil".into()))
            .collect();
        assert_eq!(s.env(), s0.env());
        assert!(!s.env().iter().any(|(_, v)| v == "evil"));
    }

    #[test]
    fn login_env_repeated_name_kept_once() {
        let mut s = spec("/bin/true", &[]);
        s.login_env = login(&[("FOO", "1"), ("PATH", "/a"), ("FOO", "2"), ("PATH", "/b")]);
        let env = s.env();
        let foo: Vec<_> = env.iter().filter(|(k, _)| k == "FOO").collect();
        assert_eq!(foo, [&("FOO".to_string(), "1".to_string())]);
        let path: Vec<_> = env.iter().filter(|(k, _)| k == "PATH").collect();
        assert_eq!(path, [&("PATH".to_string(), "/a".to_string())]);
        assert_eq!(env.len(), 10);
    }

    #[test]
    fn session_id_cannot_escape_the_parent() {
        for bad in ["", "..", "a/b", "../x", "a\0b"] {
            assert!(
                Cgroup::create(Path::new("/nonexistent"), bad).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn groups_for_root_start_with_the_given_gid() {
        let g = resolve_groups("root", 0).unwrap();
        assert_eq!(g[0], 0);
    }

    #[test]
    fn spawn_as_user_drops_privilege_and_contains() {
        if !is_root() || !Path::new("/sys/fs/cgroup/cgroup.controllers").exists() {
            eprintln!("skipped: needs root and cgroup v2");
            return;
        }
        let cg = Cgroup::create_under_self("spawn-test").unwrap();
        let (mut rd, wr) = io::pipe().unwrap();
        let null = File::open("/dev/null").unwrap();
        let dup = |f: &dyn AsFd| f.as_fd().try_clone_to_owned().unwrap();
        let script =
            "id -u; id -G; cat /proc/self/cgroup; ls /proc/self/fd | wc -l; pwd; umask; env | sort";
        let stdio = [
            dup(&null),
            wr.as_fd().try_clone_to_owned().unwrap(),
            dup(&null),
        ];
        let mut child = spawn_as_user(&spec("/bin/sh", &["-c", script]), Some(&cg), stdio).unwrap();
        drop(wr);
        let mut out = String::new();
        rd.read_to_string(&mut out).unwrap();
        child.wait().unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "65534");
        assert!(lines[2].ends_with("/session-spawn-test"), "{}", lines[2]);
        // nobody's home, /nonexistent, is missing, so the child starts in /.
        assert_eq!((lines[4], lines[5]), ("/", "0022"));
        assert!(!out.contains("\nHOSTNAME") && !out.contains("\nTERM="));
        assert!(out.contains("XDG_RUNTIME_DIR=/run/user/65534"));
        cg.kill_and_remove().unwrap();
    }

    /// Runs `pwd; umask` from inside `start` with umask 077, after `enter_home(home)`.
    fn pwd_umask_after_enter_home(start: &Path, home: &CStr) -> String {
        let home = home.to_owned();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "pwd; umask"]).current_dir(start);
        // SAFETY: the closure is async-signal-safe: umask and chdir syscalls only.
        unsafe {
            cmd.pre_exec(move || {
                umask(0o077);
                enter_home(&home)
            })
        };
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn a_child_starts_in_its_home_with_umask_022() {
        let base = std::env::temp_dir().join(format!("jdv-home-test-{}", std::process::id()));
        let (start, home) = (base.join("start"), base.join("home"));
        fs::create_dir_all(&start).unwrap();
        fs::create_dir_all(&home).unwrap();
        let home = home.canonicalize().unwrap();
        let chome = CString::new(home.to_str().unwrap()).unwrap();
        let out = pwd_umask_after_enter_home(&start, &chome);
        assert_eq!(out, format!("{}\n0022\n", home.display()));
        let missing = CString::new(base.join("missing").to_str().unwrap()).unwrap();
        assert_eq!(pwd_umask_after_enter_home(&start, &missing), "/\n0022\n");
        fs::remove_dir_all(&base).unwrap();
    }

    /// SIGHUP, SIGINT and SIGTERM, the worker's signalfd set, as `SigBlk` shows it.
    const WORKER_SET: u64 = 0x4003;

    /// Runs `f` on a thread of its own whose signal mask is just [`WORKER_SET`].
    fn blocked<T: Send>(f: impl FnOnce() -> T + Send) -> T {
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut set = SigSet([0; 16]);
                set.0[0] = WORKER_SET;
                // SAFETY: `set` is a valid sigset_t and no old mask is asked for; it sets this thread's only.
                let r = unsafe { sigprocmask(SIG_SETMASK, &set, std::ptr::null_mut()) };
                assert_eq!(r, 0);
                f()
            })
            .join()
            .unwrap()
        })
    }

    /// The hex digits of the `SigBlk` line in a `/proc/<pid>/status` text.
    fn sigblk(status: &str) -> &str {
        let line = status.lines().find_map(|l| l.strip_prefix("SigBlk:"));
        line.expect("no SigBlk line").trim()
    }

    #[test]
    fn a_child_starts_with_no_signal_blocked() {
        let run = |reset: bool| {
            let mut cmd = Command::new("/bin/cat");
            cmd.arg("/proc/self/status");
            // SAFETY: the closure is async-signal-safe: one sigprocmask call, or nothing.
            unsafe { cmd.pre_exec(move || if reset { reset_signal_mask() } else { Ok(()) }) };
            String::from_utf8(cmd.output().unwrap().stdout).unwrap()
        };
        let (with, without) = blocked(|| (run(true), run(false)));
        assert_eq!(sigblk(&with), "0".repeat(16));
        // The premise: std's `Command` leaves the mask as the spawning thread has it.
        assert_eq!(sigblk(&without), format!("{WORKER_SET:016x}"));
    }

    #[test]
    fn spawn_without_cgroup_stays_in_the_callers() {
        if !is_root() {
            eprintln!("skipped: needs root");
            return;
        }
        let own = fs::read_to_string("/proc/self/cgroup").unwrap();
        let (mut rd, wr) = io::pipe().unwrap();
        let null = File::open("/dev/null").unwrap();
        let dup = |f: &dyn AsFd| f.as_fd().try_clone_to_owned().unwrap();
        let script = "id -u; cat /proc/self/cgroup; grep SigBlk /proc/$$/status";
        let stdio = [dup(&null), dup(&wr), dup(&null)];
        let s = spec("/bin/sh", &["-c", script]);
        let mut child = blocked(|| spawn_as_user(&s, None, stdio)).unwrap();
        drop(wr);
        let mut out = String::new();
        rd.read_to_string(&mut out).unwrap();
        assert!(child.wait().unwrap().success());
        let (uid, rest) = out.split_once('\n').unwrap();
        let (cgroup, sig) = rest.trim_end().rsplit_once('\n').unwrap();
        assert_eq!(uid, "65534");
        assert_eq!(cgroup, own.trim_end());
        assert_eq!(sigblk(sig), "0".repeat(16)); // the shell's own mask: none the parent blocked
    }
}
