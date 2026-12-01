//! Ending a logind session as root (`spec/local-channel.md` §1.1 "Sweep").
//!
//! [`terminate`] runs `loginctl terminate-session -- <id>`; [`sweep`] runs `loginctl kill-session
//! --signal=SIGKILL -- <id>` and then `terminate-session`. Each child gets an empty environment and /dev/null as
//! stdin and stdout; at most 4 KiB of its stderr is kept, and it is killed and reaped after 5 s. A session logind
//! no longer knows (`No session` on stderr) is logged, not an error.

use crate::xorg::{POLLIN, PollFd, poll};
use std::ffi::c_int;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Child, ChildStderr, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub(crate) const LOGINCTL: &str = "/usr/bin/loginctl";
pub(crate) const LIMIT: Duration = Duration::from_secs(5);
const STDERR_MAX: usize = 4096;
const TICK: Duration = Duration::from_millis(10);

/// Runs `loginctl terminate-session -- <id>`.
pub fn terminate(id: &str) -> io::Result<()> {
    terminate_with(Path::new(LOGINCTL), LIMIT, id)
}

/// Runs `loginctl kill-session --signal=SIGKILL -- <id>`, then `terminate-session`; both run even if the first
/// fails, and the error names the step(s) that failed.
pub fn sweep(id: &str) -> io::Result<()> {
    sweep_with(Path::new(LOGINCTL), LIMIT, id)
}

pub(crate) fn check_id(id: &str) -> io::Result<()> {
    if (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bad logind session id",
        ))
    }
}

pub(crate) fn terminate_with(loginctl: &Path, limit: Duration, id: &str) -> io::Result<()> {
    check_id(id)?;
    step(loginctl, limit, "terminate-session", &[], id)
}

pub(crate) fn sweep_with(loginctl: &Path, limit: Duration, id: &str) -> io::Result<()> {
    check_id(id)?;
    let kill = step(loginctl, limit, "kill-session", &["--signal=SIGKILL"], id);
    let term = step(loginctl, limit, "terminate-session", &[], id);
    match (kill, term) {
        (Ok(()), r) | (r, Ok(())) => r,
        (Err(a), Err(b)) => Err(io::Error::new(a.kind(), format!("{a}; {b}"))),
    }
}

/// Runs one `loginctl <verb> <opts> -- <id>`.
fn step(loginctl: &Path, limit: Duration, verb: &str, opts: &[&str], id: &str) -> io::Result<()> {
    let fail = |kind, what: String| io::Error::new(kind, format!("loginctl {verb} {id}: {what}"));
    let mut child = Command::new(loginctl)
        .arg(verb)
        .args(opts)
        .arg("--")
        .arg(id)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| fail(e.kind(), e.to_string()))?;
    let (status, err) = match wait(&mut child, limit) {
        Ok(Some(done)) => done,
        Ok(None) => {
            return Err(fail(
                io::ErrorKind::TimedOut,
                format!("killed after {limit:?}"),
            ));
        }
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(fail(e.kind(), e.to_string()));
        }
    };
    if status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&err);
    let err = err.trim();
    if err.contains("No session") {
        eprintln!("jdv: loginctl {verb} {id}: logind knows no such session: {err}");
        return Ok(());
    }
    Err(fail(io::ErrorKind::Other, format!("{status}: {err}")))
}

/// Waits up to `limit` for `child`, keeping at most [`STDERR_MAX`] bytes of its stderr. At the limit it kills and
/// reaps the child and returns `None`.
fn wait(child: &mut Child, limit: Duration) -> io::Result<Option<(ExitStatus, Vec<u8>)>> {
    let end = Instant::now() + limit;
    let mut stderr = child.stderr.take();
    let mut buf = Vec::new();
    loop {
        if let Some(status) = child.try_wait()? {
            // What is left in the pipe; a grandchild holding it open can't stall this.
            if let Some(rd) = stderr.as_mut() {
                while buf.len() < STDERR_MAX
                    && matches!(read_some(rd, &mut buf, Duration::ZERO)?, Some(n) if n > 0)
                {
                }
            }
            return Ok(Some((status, buf)));
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            let _ = child.kill();
            child.wait()?;
            return Ok(None);
        }
        let tick = left.min(TICK);
        match stderr.as_mut() {
            Some(rd) if buf.len() < STDERR_MAX => {
                if read_some(rd, &mut buf, tick)? == Some(0) {
                    stderr = None;
                }
            }
            _ => std::thread::sleep(tick),
        }
    }
}

/// Polls `rd` for up to `tick` and reads what is there into `buf` (which must have room). `None` means nothing
/// was ready, `Some(0)` EOF.
fn read_some(rd: &mut ChildStderr, buf: &mut Vec<u8>, tick: Duration) -> io::Result<Option<usize>> {
    let mut p = PollFd {
        fd: rd.as_raw_fd(),
        events: POLLIN,
        revents: 0,
    };
    // SAFETY: `p` is one valid pollfd and the count passed is 1.
    let r = unsafe { poll(&mut p, 1, tick.as_millis().min(1000) as c_int) };
    if r < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted {
            Ok(None)
        } else {
            Err(e)
        };
    }
    if r == 0 {
        return Ok(None);
    }
    let mut chunk = [0u8; 512];
    let room = (STDERR_MAX - buf.len()).min(chunk.len());
    let n = rd.read(&mut chunk[..room])?;
    buf.extend_from_slice(&chunk[..n]);
    Ok(Some(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    /// A fake loginctl in its own directory that appends its argv to `<dir>/argv`, then runs `body`.
    ///
    /// `/bin/cp` writes the executable, so no write fd on it is ever open in this process, where another
    /// test's fork could inherit it and make the exec fail with ETXTBSY.
    fn fake(tag: &str, body: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("jdv-logind-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let argv = dir.join("argv");
        let src = dir.join("loginctl.src");
        let bin = dir.join("loginctl");
        let script = format!("#!/bin/sh\necho \"$*\" >> '{}'\n{body}\n", argv.display());
        fs::write(&src, script).unwrap();
        let ok = Command::new("/bin/cp")
            .arg(&src)
            .arg(&bin)
            .status()
            .unwrap();
        assert!(ok.success());
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        (bin, argv)
    }

    fn calls(argv: &Path) -> Vec<String> {
        fs::read_to_string(argv)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    const KILL: &str = "kill-session --signal=SIGKILL -- c7";
    const TERM: &str = "terminate-session -- c7";

    #[test]
    fn sweep_runs_both_calls_in_order() {
        let (bin, argv) = fake("order", "exit 0");
        sweep_with(&bin, LIMIT, "c7").unwrap();
        assert_eq!(calls(&argv), [KILL, TERM]);
        fs::remove_file(&argv).unwrap();
        terminate_with(&bin, LIMIT, "c7").unwrap();
        assert_eq!(calls(&argv), [TERM]);
    }

    #[test]
    fn bad_ids_run_nothing() {
        let (bin, argv) = fake("bad", "exit 0");
        let long = "a".repeat(33);
        for id in ["", long.as_str(), "-x", "a/b"] {
            let e = sweep_with(&bin, LIMIT, id).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{id:?}");
            let e = terminate_with(&bin, LIMIT, id).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{id:?}");
        }
        assert!(!argv.exists());
        terminate_with(&bin, LIMIT, &"a".repeat(32)).unwrap();
    }

    #[test]
    fn a_slow_fake_is_killed_at_the_limit() {
        let (bin, argv) = fake("slow", "exec /bin/sleep 30");
        let t = Instant::now();
        let e = sweep_with(&bin, Duration::from_millis(200), "c7").unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        let msg = e.to_string();
        assert!(
            msg.contains("kill-session") && msg.contains("terminate-session"),
            "{msg}"
        );
        assert_eq!(calls(&argv), [KILL, TERM]);
    }

    #[test]
    fn a_failing_kill_session_still_runs_terminate_session() {
        let body = "[ \"$1\" = kill-session ] && { echo 'Failed to kill session: Access denied' >&2; exit 1; }\nexit 0";
        let (bin, argv) = fake("killfail", body);
        let msg = sweep_with(&bin, LIMIT, "c7").unwrap_err().to_string();
        assert!(
            msg.contains("kill-session") && msg.contains("Access denied"),
            "{msg}"
        );
        assert!(!msg.contains("terminate-session"), "{msg}");
        assert_eq!(calls(&argv), [KILL, TERM]);
    }

    #[test]
    fn a_session_logind_no_longer_knows_is_not_an_error() {
        let body = "echo \"Failed to terminate session: No session 'c7' known\" >&2\nexit 1";
        let (bin, argv) = fake("gone", body);
        sweep_with(&bin, LIMIT, "c7").unwrap();
        terminate_with(&bin, LIMIT, "c7").unwrap();
        assert_eq!(calls(&argv), [KILL, TERM, TERM]);
    }

    #[test]
    fn stderr_kept_is_at_most_4_kib() {
        let body = "i=0\nwhile [ $i -lt 300 ]; do echo 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx' >&2; i=$((i+1)); done\nexit 1";
        let (bin, _) = fake("noisy", body);
        let msg = terminate_with(&bin, LIMIT, "c7").unwrap_err().to_string();
        assert!(msg.len() <= STDERR_MAX + 100, "{}", msg.len());
    }
}
