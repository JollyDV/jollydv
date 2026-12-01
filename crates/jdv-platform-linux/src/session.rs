//! Session launch on a virtual display (spec/local-channel.md §1).
//!
//! In order: Xorg, `setxkbmap -rules evdev -model pc105 -layout <layout>` as the user,
//! `dbus-run-session -- xfce4-session` (its output appended to the session's `xorg.log`), then jdv-agent with a
//! socketpair end as fds 0 and 1 and a pipe as fd 2. All of them run as the session user inside the session cgroup. Teardown goes agent,
//! desktop, Xorg, then `cgroup.kill` for stragglers. Right after Xorg starts, launch opens a pidfd for it
//! while it is unreaped, which [`Session::xorg_exit`] hands out so jdvd can notice Xorg exiting (#572 item 1).
//!
//! Inside a login session ([`LaunchSpec::login`]), usually with no cgroup: `XDG_RUNTIME_DIR`
//! is logind's, Xorg, `setxkbmap` and the desktop get the PAM environment plus `XDG_CURRENT_DESKTOP=XFCE`,
//! the desktop is `/etc/X11/Xsession /usr/bin/xfce4-session` on the user bus, and the agent keeps
//! local-channel §1's list. [`Session::pidfds`] hands out pidfds of Xorg, the desktop and the agent.

use crate::spawn::{Cgroup, SpawnSpec, spawn_as_user};
use crate::xorg::{Xorg, open_log};
use std::ffi::c_long;
use std::fs::File;
use std::io::{self, PipeReader};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

const SETXKBMAP: &str = "/usr/bin/setxkbmap";
const DBUS_RUN_SESSION: &str = "/usr/bin/dbus-run-session";
const XSESSION: &str = "/etc/X11/Xsession";
const XFCE4_SESSION: &str = "/usr/bin/xfce4-session";
const JDV_XDG_DIR: &str = "/usr/share/jdv/xdg";
const XKB_TIMEOUT: Duration = Duration::from_secs(10);

/// The login session the programs run in; the worker fills it from its
/// PAM session.
#[derive(Clone)]
pub struct Login {
    /// logind's `/run/user/<uid>`, the session's `XDG_RUNTIME_DIR`.
    pub runtime_dir: String,
    /// The PAM environment (`pam_getenvlist`), for Xorg, `setxkbmap` and the desktop.
    pub env: Vec<(String, String)>,
}

/// What the caller (jdvd) resolves for one session.
pub struct LaunchSpec<'a> {
    /// The user's identity; `display`, `xauthority` and `xdg_runtime_dir` are overwritten here.
    pub user: SpawnSpec,
    pub session_id: &'a str,
    /// The session's directory, `/run/jdv/<session>/` (`SessionFiles`).
    pub dir: &'a Path,
    /// jdvd's `--agent-path`.
    pub agent_path: &'a Path,
    /// jdvd's `--xkb-layout`.
    pub xkb_layout: &'a str,
    /// Set: the programs run inside this login session; `None`: no login session (with `launch`'s cgroup).
    pub login: Option<Login>,
}

/// Owned, close-on-exec pidfds of the session's programs, each readable once that program has exited.
pub struct Pidfds {
    pub xorg: OwnedFd,
    pub desktop: OwnedFd,
    pub agent: OwnedFd,
}

/// The caller's side of the agent: the local channel and the agent's stderr pipe.
pub struct AgentIo {
    pub channel: UnixStream,
    pub stderr: PipeReader,
}

/// `[a-z0-9_,()-]+`, and never a leading `-`, so it can't be read as an option.
pub(crate) fn valid_layout(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b',' | b'(' | b')' | b'-'))
}

/// The session directory's `xauthority` and `runtime` become XAUTHORITY and XDG_RUNTIME_DIR.
fn with_dir(mut s: SpawnSpec, dir: &Path) -> io::Result<SpawnSpec> {
    let p = |n: &str| {
        dir.join(n)
            .into_os_string()
            .into_string()
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
    };
    s.xauthority = p("xauthority")?;
    s.xdg_runtime_dir = p("runtime")?;
    Ok(s)
}

fn with_program(mut s: SpawnSpec, program: impl Into<PathBuf>, args: &[&str]) -> SpawnSpec {
    s.program = program.into();
    s.args = args.iter().map(|a| a.to_string()).collect();
    s
}

/// `setxkbmap` with evdev rules: jdv-input sends evdev + 8, and Xorg without an evdev keyboard
/// (`AutoAddDevices off`) otherwise keeps the base keycodes, where 111 (evdev Up) is `<PRSC>`.
fn xkb_spec(user: SpawnSpec, layout: &str) -> SpawnSpec {
    with_program(
        user,
        SETXKBMAP,
        &["-rules", "evdev", "-model", "pc105", "-layout", layout],
    )
}

/// Xorg's user: the session directory's files, and with a login its runtime directory and `login_env` (the PAM
/// environment, then `XDG_CURRENT_DESKTOP=XFCE` in place of any the PAM environment has).
fn x_user(spec: &LaunchSpec<'_>) -> io::Result<SpawnSpec> {
    let mut u = with_dir(spec.user.clone(), spec.dir)?;
    if let Some(l) = &spec.login {
        u.xdg_runtime_dir = l.runtime_dir.clone();
        u.login_env = l.env.clone();
        u.login_env.retain(|(k, _)| k != "XDG_CURRENT_DESKTOP");
        u.login_env
            .push(("XDG_CURRENT_DESKTOP".into(), "XFCE".into()));
    }
    Ok(u)
}

/// `setxkbmap`, the desktop and the agent, once Xorg has chosen `display`.
fn programs(spec: &LaunchSpec<'_>, display: u32) -> io::Result<[SpawnSpec; 3]> {
    let mut user = x_user(spec)?;
    user.display = format!(":{display}");
    let kb = xkb_spec(user.clone(), spec.xkb_layout);
    let mut desktop = match spec.login {
        Some(_) => with_program(user.clone(), XSESSION, &[XFCE4_SESSION]),
        None => with_program(user.clone(), DBUS_RUN_SESSION, &["--", "xfce4-session"]),
    };
    // Our autostart directory first, whose xiccd.desktop is Hidden, so xiccd never starts.
    let rest = desktop
        .login_env
        .iter()
        .find(|(k, _)| k == "XDG_CONFIG_DIRS")
        .map_or("/etc/xdg", |(_, v)| v.as_str());
    let dirs = format!("{JDV_XDG_DIR}:{rest}");
    desktop.login_env.retain(|(k, _)| k != "XDG_CONFIG_DIRS");
    desktop.login_env.push(("XDG_CONFIG_DIRS".into(), dirs));
    let mut agent = with_program(
        user.clone(),
        spec.agent_path,
        &["--session", spec.session_id, "--display", &user.display],
    );
    agent.login_env.clear(); // local-channel §1's list only.
    Ok([kb, desktop, agent])
}

fn null() -> io::Result<OwnedFd> {
    Ok(File::open("/dev/null")?.into())
}

/// `pidfd_open(2)`; the same number on x86_64 and aarch64.
const SYS_PIDFD_OPEN: c_long = 434;

unsafe extern "C" {
    fn syscall(n: c_long, ...) -> c_long;
}

/// A pidfd for `pid`, readable once the process has exited. The kernel always sets close-on-exec on it.
/// `pid` must be an unreaped child of ours, so it can't have been reused.
fn pidfd_open(pid: u32) -> io::Result<OwnedFd> {
    let pid =
        c_long::from(i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?);
    // SAFETY: pidfd_open takes a pid and flags (0) by value and touches no memory of ours.
    let r = unsafe { syscall(SYS_PIDFD_OPEN, pid, 0 as c_long) };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = RawFd::try_from(r).map_err(|_| io::Error::other("pidfd out of range"))?;
    // SAFETY: `fd` was just returned by the kernel and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A launched session; [`Session::teardown`] (or drop) stops it in order.
pub struct Session {
    cg: Option<Cgroup>,
    xorg: Option<Xorg>,
    desktop: Option<Child>,
    agent: Option<Child>,
    display: u32,
    /// Xorg's pidfd, opened while Xorg is an unreaped child.
    xorg_exit: OwnedFd,
    /// The desktop's and the agent's pidfds, opened the same way.
    desktop_exit: Option<OwnedFd>,
    agent_exit: Option<OwnedFd>,
}

impl Session {
    /// Launches the whole session, inside `cg` if given. On any error everything started so far is torn
    /// down.
    pub fn launch(spec: LaunchSpec<'_>, cg: Option<Cgroup>) -> io::Result<(Self, AgentIo)> {
        let (channel, theirs) = UnixStream::pair()?;
        let (stderr, wr) = io::pipe()?;
        let s = Self::start(spec, cg, [theirs.into(), wr.into()])?;
        Ok((s, AgentIo { channel, stderr }))
    }

    /// Launches with no cgroup (the worker's case); the agent gets `agent[0]` (the channel) as fds 0
    /// and 1 and `agent[1]` (its stderr pipe) as fd 2, which are closed here once it is spawned or on failure.
    pub fn launch_login(spec: LaunchSpec<'_>, agent: [OwnedFd; 2]) -> io::Result<Self> {
        Self::start(spec, None, agent)
    }

    fn start(spec: LaunchSpec<'_>, cg: Option<Cgroup>, agent: [OwnedFd; 2]) -> io::Result<Self> {
        let start = || {
            if !valid_layout(spec.xkb_layout) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "bad xkb layout",
                ));
            }
            let user = x_user(&spec)?;
            let xorg = Xorg::start(
                user.clone(),
                cg.as_ref(),
                Path::new(&user.xauthority),
                &spec.dir.join("xorg.log"),
            )?;
            // Fails closed: a session whose Xorg can't be watched isn't started.
            let fd = pidfd_open(xorg.pid())?;
            Ok((xorg, fd))
        };
        let (xorg, xorg_exit) = match start() {
            Ok(v) => v,
            Err(e) => {
                if let Some(cg) = cg {
                    let _ = cg.kill_and_remove();
                }
                return Err(e);
            }
        };
        let display = xorg.display();
        let mut s = Self {
            cg,
            xorg: Some(xorg),
            desktop: None,
            agent: None,
            display,
            xorg_exit,
            desktop_exit: None,
            agent_exit: None,
        };
        s.start_rest(&spec, agent)?;
        Ok(s)
    }

    fn start_rest(&mut self, spec: &LaunchSpec<'_>, [theirs, wr]: [OwnedFd; 2]) -> io::Result<()> {
        let [kb, d, a] = programs(spec, self.display)?;
        let cg = self.cg.as_ref();
        let log = spec.dir.join("xorg.log");

        // Keyboard layout, once the display is ready.
        let mut kbd = spawn_as_user(&kb, cg, [null()?, null()?, open_log(&log)?.into()])?;
        let end = Instant::now() + XKB_TIMEOUT;
        let status = loop {
            if let Some(st) = kbd.try_wait()? {
                break st;
            }
            if Instant::now() >= end {
                let _ = kbd.kill();
                let _ = kbd.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "setxkbmap timed out",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if !status.success() {
            return Err(io::Error::other(format!("setxkbmap failed: {status}")));
        }

        // Desktop; stdout and stderr go to the session log.
        let out = open_log(&log)?;
        let err = out.try_clone()?;
        let desktop =
            self.desktop
                .insert(spawn_as_user(&d, cg, [null()?, out.into(), err.into()])?);
        self.desktop_exit = Some(pidfd_open(desktop.id())?);

        // Agent: one socketpair end as fds 0 and 1, a pipe's write end as fd 2.
        let stdio = [theirs.try_clone()?, theirs, wr];
        let agent = self.agent.insert(spawn_as_user(&a, cg, stdio)?);
        self.agent_exit = Some(pidfd_open(agent.id())?);
        Ok(())
    }

    /// The display number Xorg chose.
    pub fn display(&self) -> u32 {
        self.display
    }

    pub fn agent_pid(&self) -> Option<u32> {
        self.agent.as_ref().map(Child::id)
    }

    /// An owned, close-on-exec pidfd for the session's Xorg, readable once Xorg has exited.
    /// It stays valid after the session is torn down.
    pub fn xorg_exit(&self) -> io::Result<OwnedFd> {
        self.xorg_exit.try_clone()
    }

    /// Owned, close-on-exec pidfds of Xorg (the one [`Session::xorg_exit`] hands out), the desktop and
    /// the agent. They stay valid after the session is torn down.
    pub fn pidfds(&self) -> io::Result<Pidfds> {
        let dup = |fd: &Option<OwnedFd>| match fd {
            Some(fd) => fd.try_clone(),
            None => Err(io::Error::other("session not fully launched")),
        };
        Ok(Pidfds {
            xorg: self.xorg_exit.try_clone()?,
            desktop: dup(&self.desktop_exit)?,
            agent: dup(&self.agent_exit)?,
        })
    }

    /// Stops agent, desktop and Xorg in that order, then kills and removes the cgroup if there is one.
    pub fn teardown(mut self) -> io::Result<()> {
        self.stop()
    }

    fn stop(&mut self) -> io::Result<()> {
        for c in [self.agent.take(), self.desktop.take()]
            .iter_mut()
            .flatten()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.xorg = None; // Drop kills and reaps Xorg.
        match self.cg.take() {
            Some(cg) => cg.kill_and_remove(),
            None => Ok(()),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> SpawnSpec {
        SpawnSpec {
            program: "/bin/true".into(),
            args: vec![],
            user: "nobody".into(),
            uid: 65534,
            gid: 65534,
            home: "/nonexistent".into(),
            shell: "/usr/sbin/nologin".into(),
            display: String::new(),
            xauthority: String::new(),
            xdg_runtime_dir: String::new(),
            rust_log: None,
            login_env: Vec::new(),
        }
    }

    #[test]
    fn layout_is_checked() {
        for ok in ["us", "de", "us,de", "us(dvorak)", "ca_fr-legacy"] {
            assert!(valid_layout(ok), "{ok}");
        }
        for bad in ["", "-option", "-", "US", "us de", "us;x", "us\n", "é"] {
            assert!(!valid_layout(bad), "{bad:?}");
        }
    }

    #[test]
    fn environment_uses_session_dir_and_display() {
        let dir = Path::new("/run/jdv/abc");
        let u = with_dir(base(), dir).unwrap();
        let mut u = with_program(u, "/usr/bin/x", &["-layout", "us"]);
        u.display = ":7".into();
        assert_eq!(u.args, ["-layout", "us"]);
        let env: std::collections::HashMap<_, _> = u.env().into_iter().collect();
        assert_eq!(env["XAUTHORITY"], "/run/jdv/abc/xauthority");
        assert_eq!(env["XDG_RUNTIME_DIR"], "/run/jdv/abc/runtime");
        assert_eq!(env["DISPLAY"], ":7");
        assert_eq!(env.len(), 9);
    }

    #[test]
    fn setxkbmap_uses_evdev_rules() {
        let kb = xkb_spec(base(), "us");
        assert_eq!(kb.program, Path::new(SETXKBMAP));
        assert_eq!(
            kb.args,
            ["-rules", "evdev", "-model", "pc105", "-layout", "us"]
        );
    }

    fn launch_spec(login: Option<Login>) -> LaunchSpec<'static> {
        LaunchSpec {
            user: base(),
            session_id: "s1",
            dir: Path::new("/run/jdv/abc"),
            agent_path: Path::new("/usr/bin/jdv-agent"),
            xkb_layout: "de",
            login,
        }
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// local-channel §1's list for `base()` with `display` and `runtime`.
    fn listed(display: &str, runtime: &str) -> Vec<(String, String)> {
        pairs(&[
            ("HOME", "/nonexistent"),
            ("USER", "nobody"),
            ("LOGNAME", "nobody"),
            ("SHELL", "/usr/sbin/nologin"),
            ("PATH", "/usr/local/bin:/usr/bin:/bin"),
            ("LANG", "C.UTF-8"),
            ("DISPLAY", display),
            ("XAUTHORITY", "/run/jdv/abc/xauthority"),
            ("XDG_RUNTIME_DIR", runtime),
        ])
    }

    fn check(s: &SpawnSpec, program: &str, args: &[&str], env: &[(String, String)]) {
        assert_eq!(s.program, Path::new(program));
        assert_eq!(s.args, args);
        assert_eq!(s.env(), env, "{program}");
    }

    const KB_ARGS: [&str; 6] = ["-rules", "evdev", "-model", "pc105", "-layout", "de"];
    const AGENT_ARGS: [&str; 4] = ["--session", "s1", "--display", ":7"];

    #[test]
    fn programs_without_login_are_as_before() {
        let spec = launch_spec(None);
        let rt = "/run/jdv/abc/runtime";
        assert_eq!(x_user(&spec).unwrap().env(), listed("", rt));
        let [kb, desktop, agent] = programs(&spec, 7).unwrap();
        let env = listed(":7", rt);
        check(&kb, SETXKBMAP, &KB_ARGS, &env);
        let mut with_dirs = env.clone();
        with_dirs.extend(pairs(&[("XDG_CONFIG_DIRS", "/usr/share/jdv/xdg:/etc/xdg")]));
        check(
            &desktop,
            DBUS_RUN_SESSION,
            &["--", "xfce4-session"],
            &with_dirs,
        );
        check(&agent, "/usr/bin/jdv-agent", &AGENT_ARGS, &env);
    }

    #[test]
    fn programs_in_a_login_session() {
        let spec = launch_spec(Some(Login {
            runtime_dir: "/run/user/65534".into(),
            env: pairs(&[
                ("PATH", "/usr/bin:/snap/bin"),
                ("XDG_SESSION_ID", "5"),
                ("XDG_CURRENT_DESKTOP", "GNOME"),
                ("XDG_RUNTIME_DIR", "/elsewhere"),
                ("XDG_CONFIG_DIRS", "/etc/xdg/xdg-x:/etc/xdg"),
            ]),
        }));
        let rt = "/run/user/65534";
        let login = |display: &str| {
            let mut v = listed(display, rt);
            v[4].1 = "/usr/bin:/snap/bin".into();
            v.extend(pairs(&[
                ("XDG_SESSION_ID", "5"),
                ("XDG_CONFIG_DIRS", "/etc/xdg/xdg-x:/etc/xdg"),
                ("XDG_CURRENT_DESKTOP", "XFCE"),
            ]));
            v
        };
        assert_eq!(x_user(&spec).unwrap().env(), login(""));
        let [kb, desktop, agent] = programs(&spec, 7).unwrap();
        check(&kb, SETXKBMAP, &KB_ARGS, &login(":7"));
        let mut want = login(":7");
        want.retain(|(k, _)| k != "XDG_CONFIG_DIRS");
        want.extend(pairs(&[(
            "XDG_CONFIG_DIRS",
            "/usr/share/jdv/xdg:/etc/xdg/xdg-x:/etc/xdg",
        )]));
        check(&desktop, XSESSION, &[XFCE4_SESSION], &want);
        check(&agent, "/usr/bin/jdv-agent", &AGENT_ARGS, &listed(":7", rt));
    }

    fn is_root() -> bool {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: geteuid has no preconditions.
        unsafe { geteuid() == 0 }
    }

    /// Full launch with a stand-in agent (`cat` after a stderr line); needs the desktop stack.
    #[test]
    fn launch_hands_back_channel_and_stderr() {
        use crate::session_files::SessionFiles;
        use std::io::{Read, Write};
        let have = |p: &str| Path::new(p).exists();
        if !is_root()
            || !have("/usr/lib/xorg/Xorg")
            || !have("/etc/X11/jdv-dummy.conf")
            || !have(SETXKBMAP)
            || !have(DBUS_RUN_SESSION)
            || !have("/usr/bin/xfce4-session")
            || !have("/sys/fs/cgroup/cgroup.controllers")
        {
            eprintln!("skipped: needs root, the desktop stack, the installed conf and cgroup v2");
            return;
        }
        let id = "desktop-test";
        let files = SessionFiles::create(id, (65534, 65534)).unwrap();
        let cg = Cgroup::create_under_self(id).unwrap();
        let dir = Path::new("/run/jdv").join(id);
        let agent = dir.join("agent.sh");
        std::fs::write(&agent, "#!/bin/sh\necho hello >&2\nexec /bin/cat\n").unwrap();
        std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let r = Session::launch(
            LaunchSpec {
                user: base(),
                session_id: id,
                dir: &dir,
                agent_path: &agent,
                xkb_layout: "us",
                login: None,
            },
            Some(cg),
        );
        let res = r.map(|(s, mut io)| {
            let mut line = [0u8; 6];
            io.stderr.read_exact(&mut line).unwrap();
            io.channel.write_all(b"ping").unwrap();
            let mut echo = [0u8; 4];
            io.channel.read_exact(&mut echo).unwrap();
            let r = (line, echo);
            s.teardown().unwrap();
            r
        });
        let _ = std::fs::remove_file(&agent);
        files.remove().unwrap();
        let (line, echo) = res.unwrap();
        assert_eq!(&line, b"hello\n");
        assert_eq!(&echo, b"ping");
    }

    /// Whether `fd` polls readable within `ms`.
    fn readable(fd: &OwnedFd, ms: i32) -> bool {
        use crate::xorg::{POLLIN, PollFd, poll};
        use std::os::fd::AsRawFd;
        let mut p = PollFd {
            fd: fd.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: `p` is one valid pollfd and the count passed is 1.
        let r = unsafe { poll(&mut p, 1, ms) };
        r == 1 && p.revents & POLLIN != 0
    }

    fn sigkill(pid: u32) {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: kill takes two integers by value.
        assert_eq!(unsafe { kill(pid as i32, 9) }, 0);
    }

    #[test]
    fn pidfd_is_readable_only_after_exit_and_close_on_exec() {
        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        use std::os::fd::AsRawFd;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let fd = pidfd_open(child.id()).unwrap();
        // SAFETY: F_GETFD (1) takes no argument and reads only the fd's flags.
        let flags = unsafe { fcntl(fd.as_raw_fd(), 1) };
        let running = readable(&fd, 100);
        sigkill(child.id());
        let t = Instant::now();
        let exited = readable(&fd, 2000);
        let took = t.elapsed();
        child.wait().unwrap();
        assert_eq!(flags & 1, 1, "FD_CLOEXEC"); // FD_CLOEXEC = 1
        assert!(!running);
        assert!(exited && took < Duration::from_secs(2));
    }

    /// The error launch fails closed on; needs no root.
    #[test]
    fn pidfd_open_fails_for_a_gone_or_bad_pid() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        let e = pidfd_open(pid).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(3)); // ESRCH
        let e = pidfd_open(u32::MAX).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }

    /// The session's Xorg pidfd becomes readable within 2 s of killing Xorg, and not before.
    #[test]
    fn xorg_exit_is_readable_once_xorg_is_killed() {
        use crate::session_files::SessionFiles;
        let have = |p: &str| Path::new(p).exists();
        if !is_root()
            || !have("/usr/lib/xorg/Xorg")
            || !have("/etc/X11/jdv-dummy.conf")
            || !have(SETXKBMAP)
            || !have(DBUS_RUN_SESSION)
            || !have("/usr/bin/xfce4-session")
            || !have("/sys/fs/cgroup/cgroup.controllers")
        {
            eprintln!("skipped: needs root, the desktop stack, the installed conf and cgroup v2");
            return;
        }
        let id = "xorg-exit-test";
        let files = SessionFiles::create(id, (65534, 65534)).unwrap();
        let cg = Cgroup::create_under_self(id).unwrap();
        let dir = Path::new("/run/jdv").join(id);
        let agent = dir.join("agent.sh");
        std::fs::write(&agent, "#!/bin/sh\nexec /bin/cat\n").unwrap();
        std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let r = Session::launch(
            LaunchSpec {
                user: base(),
                session_id: id,
                dir: &dir,
                agent_path: &agent,
                xkb_layout: "us",
                login: None,
            },
            Some(cg),
        );
        let res = r.map(|(s, _io)| {
            let fd = s.xorg_exit().unwrap();
            let running = readable(&fd, 200);
            sigkill(s.xorg.as_ref().unwrap().pid());
            let t = Instant::now();
            let exited = readable(&fd, 2000);
            let took = t.elapsed();
            s.teardown().unwrap();
            (running, exited, took)
        });
        let _ = std::fs::remove_file(&agent);
        files.remove().unwrap();
        let (running, exited, took) = res.unwrap();
        assert!(!running, "readable while Xorg runs");
        assert!(exited && took < Duration::from_secs(2), "{took:?}");
    }

    /// A launch in a login session (no cgroup, a scratch runtime directory, a stand-in
    /// agent); each pidfd turns readable within 2 s of killing its program.
    #[test]
    fn login_launch_pidfds_are_readable_once_each_program_is_killed() {
        use crate::session_files::SessionFiles;
        use std::os::unix::fs::PermissionsExt;
        let have = |p: &str| Path::new(p).exists();
        if !is_root()
            || !have("/usr/lib/xorg/Xorg")
            || !have("/etc/X11/jdv-dummy.conf")
            || !have(SETXKBMAP)
            || !have(XSESSION)
            || !have(XFCE4_SESSION)
        {
            eprintln!("skipped: needs root, the desktop stack, Xsession and the installed conf");
            return;
        }
        let id = "login-test";
        let files = SessionFiles::create(id, (65534, 65534)).unwrap();
        let dir = Path::new("/run/jdv").join(id);
        let agent = dir.join("agent.sh");
        std::fs::write(&agent, "#!/bin/sh\nexec /bin/cat\n").unwrap();
        std::fs::set_permissions(&agent, PermissionsExt::from_mode(0o755)).unwrap();
        let rt = std::env::temp_dir().join(format!("jdv-login-rt-{}", std::process::id()));
        std::fs::create_dir(&rt).unwrap();
        std::os::unix::fs::chown(&rt, Some(65534), Some(65534)).unwrap();
        std::fs::set_permissions(&rt, PermissionsExt::from_mode(0o700)).unwrap();
        let login = Login {
            runtime_dir: rt.to_str().unwrap().into(),
            env: Vec::new(),
        };
        let r = Session::launch(
            LaunchSpec {
                user: base(),
                session_id: id,
                dir: &dir,
                agent_path: &agent,
                xkb_layout: "us",
                login: Some(login),
            },
            None,
        );
        let res = r.map(|(s, _io)| {
            let fds = s.pidfds().unwrap();
            let running = readable(&fds.agent, 200);
            let pids = [
                (&fds.agent, s.agent_pid().unwrap()),
                (&fds.desktop, s.desktop.as_ref().unwrap().id()),
                (&fds.xorg, s.xorg.as_ref().unwrap().pid()),
            ];
            let took: Vec<_> = pids
                .into_iter()
                .map(|(fd, pid)| {
                    sigkill(pid);
                    let t = Instant::now();
                    readable(fd, 2000).then(|| t.elapsed())
                })
                .collect();
            s.teardown().unwrap();
            (running, took)
        });
        let _ = std::fs::remove_file(&agent);
        let _ = std::fs::remove_dir_all(&rt);
        files.remove().unwrap();
        let (running, took) = res.unwrap();
        assert!(!running, "readable while the agent runs");
        for (name, t) in ["agent", "desktop", "xorg"].iter().zip(took) {
            assert!(
                t.is_some_and(|t| t < Duration::from_secs(2)),
                "{name}: {t:?}"
            );
        }
    }

    /// `<NAME> = code;` lines of `xkbcomp -xkb` output (aliases and indicators don't match).
    fn keycode(xkb: &str, name: &str) -> Option<u32> {
        xkb.lines().find_map(|l| {
            let (k, v) = l.trim().split_once('=')?;
            if k.trim() != name {
                return None;
            }
            v.trim().trim_end_matches(';').trim().parse().ok()
        })
    }

    #[test]
    fn keycode_parses_xkbcomp_lines() {
        let x = "    <UP>                 = 111;\n    alias <PRSC> = <SYRQ>;\n\t<PRSC> = 107;\n";
        assert_eq!(keycode(x, "<UP>"), Some(111));
        assert_eq!(keycode(x, "<PRSC>"), Some(107));
        assert_eq!(keycode(x, "<DOWN>"), None);
    }

    /// On the session's Xorg the keymap uses evdev keycodes, as jdv-input sends them.
    #[test]
    fn xorg_keymap_uses_evdev_keycodes() {
        use crate::session_files::SessionFiles;
        use std::process::Command;
        let have = |p: &str| Path::new(p).exists();
        if !is_root()
            || !have("/usr/lib/xorg/Xorg")
            || !have("/etc/X11/jdv-dummy.conf")
            || !have(SETXKBMAP)
            || !have("/usr/bin/xkbcomp")
            || !have("/sys/fs/cgroup/cgroup.controllers")
        {
            eprintln!(
                "skipped: needs root, Xorg, the installed conf, setxkbmap, xkbcomp and cgroup v2"
            );
            return;
        }
        let id = "xkb-test";
        let files = SessionFiles::create(id, (65534, 65534)).unwrap();
        let cg = Cgroup::create_under_self(id).unwrap();
        let dir = Path::new("/run/jdv").join(id);
        let user = with_dir(base(), &dir).unwrap();
        let xauth = user.xauthority.clone();
        let x = Xorg::start(
            user.clone(),
            Some(&cg),
            Path::new(&xauth),
            &dir.join("xorg.log"),
        );
        let out = x.as_ref().map_err(|e| e.to_string()).map(|x| {
            let disp = format!(":{}", x.display());
            let run = |prog: &str, args: &[String]| {
                Command::new(prog)
                    .args(args)
                    .env_clear()
                    .env("DISPLAY", &disp)
                    .env("XAUTHORITY", &xauth)
                    .output()
                    .map_err(|e| e.to_string())
            };
            let kb = run(SETXKBMAP, &xkb_spec(user.clone(), "us").args)?;
            if !kb.status.success() {
                return Err(format!("setxkbmap: {kb:?}"));
            }
            let args = ["-xkb".to_string(), disp.clone(), "-".to_string()];
            let o = run("/usr/bin/xkbcomp", &args)?;
            Ok(String::from_utf8_lossy(&o.stdout).into_owned())
        });
        drop(x);
        cg.kill_and_remove().unwrap();
        files.remove().unwrap();
        let xkb = out.unwrap().unwrap();
        assert_eq!(keycode(&xkb, "<UP>"), Some(111));
        assert_eq!(keycode(&xkb, "<PRSC>"), Some(107));
    }
}
