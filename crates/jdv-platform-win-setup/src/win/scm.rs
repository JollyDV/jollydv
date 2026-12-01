//! Service creation, configuration, query, start, stop and delete: the installer's calls to the service control
//! manager (SCM).
//!
//! One function per call sequence, each failure a named [`SystemError`] carrying the call and its code: the codes
//! `spec/win32-contract.md` lists for the installer are named, any other is given by number. Every
//! service-control handle is a [`Handle`], closed on drop. Start and stop poll the status and never wait for a state
//! inside a control call; a delete reports a service left marked for deletion.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, WIN32_ERROR};
use windows::Win32::System::Services::*;
use windows::core::{BOOL, PCWSTR, PWSTR, w};

use crate::names::{
    RECOVERY_DELAYS, RECOVERY_RESET, SERVICE_DESCRIPTION, SERVICE_DISPLAY_NAME, SERVICE_NAME,
    START_WAIT, STOP_WAIT,
};
use crate::system::{Deleted, Recovery, ServiceConfig, SysResult, SystemError};

/// `ERROR_SERVICE_DOES_NOT_EXIST`, a query's "not installed".
const NOT_FOUND: u32 = 1060;
/// `ERROR_SERVICE_MARKED_FOR_DELETE`.
const MARKED: u32 = 1072;
/// `ERROR_SERVICE_REQUEST_TIMEOUT`: the service didn't answer the SCM in time.
const NO_ANSWER: u32 = 1053;
/// How often a start or a stop reads the status.
const POLL: Duration = Duration::from_millis(250);

/// The access `create` and `reconfigure` need: SERVICE_START too, because a restart action needs it (the
/// `ChangeServiceConfig2W` page).
const CONFIGURE: u32 = SERVICE_CHANGE_CONFIG | SERVICE_START;
/// The standard `DELETE` right, which `DeleteService` needs: `create` asks for it to undo a half-made service.
const DELETE: u32 = 0x0001_0000;

/// A service-control handle, closed on drop.
struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful OpenSCManagerW, OpenServiceW or CreateServiceW and is closed once,
        // here; a failed close leaves nothing to do.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

/// The code a failed call left, and the call named with the contract's reading of it.
fn failed(call: &str, error: &windows::core::Error) -> (u32, SystemError) {
    let code = WIN32_ERROR::from_error(error).map_or(error.code().0.cast_unsigned(), |c| c.0);
    let what = match code {
        5 => "access denied: run elevated".to_owned(),
        NOT_FOUND => format!("no service named {SERVICE_NAME}"),
        MARKED => format!(
            "service {SERVICE_NAME} is marked for deletion: restart Windows, then run again"
        ),
        1073 => format!("a service named {SERVICE_NAME} already exists"),
        1078 => format!("another service already has the display name {SERVICE_DISPLAY_NAME:?}"),
        NO_ANSWER => format!("service {SERVICE_NAME} did not answer in time"),
        other => format!("error {other}"),
    };
    (code, SystemError(format!("{call}: {what} ({code})")))
}

fn named(call: &str) -> impl Fn(windows::core::Error) -> SystemError + '_ {
    move |e| failed(call, &e).1
}

/// `text` as NUL-terminated UTF-16. The command line comes from `args.rs`, which refuses control characters.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The binary path as UTF-16, refused unless it starts with a quote: an unquoted path with spaces can start another
/// program.
#[rustfmt::skip]
fn binary_path(call: &str, command_line: &str) -> SysResult<Vec<u16>> {
    if !command_line.starts_with('"') {
        return Err(SystemError(format!("{call}: the command line must start with the quoted path of jdvd.exe")));
    }
    Ok(wide(command_line))
}

/// A new service's configuration outcome; on a failure the service is deleted, so none is left that `plan::run`'s
/// rollback doesn't know of (a failed delete is named with the first failure).
fn undo_unless(described: SysResult<()>, delete: impl FnOnce() -> SysResult<()>) -> SysResult<()> {
    let Err(first) = described else { return Ok(()) };
    match delete() {
        Ok(()) => Err(first),
        Err(second) => Err(SystemError(format!(
            "{first}; then {second}: service {SERVICE_NAME} left in place"
        ))),
    }
}

fn manager(access: u32) -> SysResult<Handle> {
    // SAFETY: the local machine's active database (two NULLs); no memory of ours is written.
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) };
    scm.map(Handle).map_err(named("OpenSCManagerW"))
}

/// Creates `jdvd` with the service's settings: own process, automatic, LocalSystem (no account named), normal error
/// control, `command_line` as its binary path; then its description and recovery.
#[rustfmt::skip]
pub fn create(command_line: &str) -> SysResult<()> {
    let scm = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
    let (name, display, path) = (wide(SERVICE_NAME), wide(SERVICE_DISPLAY_NAME), binary_path("CreateServiceW", command_line)?);
    let null = PCWSTR::null();
    // SAFETY: every string is NUL-terminated UTF-16 that outlives the call; no load order group, tag, dependencies,
    // account or password: NULL means LocalSystem.
    let service = unsafe {
        CreateServiceW(scm.0, PCWSTR(name.as_ptr()), PCWSTR(display.as_ptr()), CONFIGURE | DELETE, SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, PCWSTR(path.as_ptr()), null, None, null, null, null)
    };
    let service = Handle(service.map_err(named("CreateServiceW"))?);
    // SAFETY: the handle is the one CreateServiceW gave, open with DELETE; it is closed afterwards, on drop.
    undo_unless(describe(&service), || unsafe { DeleteService(service.0) }.map_err(named("DeleteService")))
}

/// Sets an existing `jdvd` to the service's settings in place (never deleted), then its description and recovery.
#[rustfmt::skip]
pub fn reconfigure(command_line: &str) -> SysResult<()> {
    let scm = manager(SC_MANAGER_CONNECT)?;
    let service = open(&scm, CONFIGURE).map_err(|(_, e)| e)?;
    let (path, display, null) = (binary_path("ChangeServiceConfigW", command_line)?, wide(SERVICE_DISPLAY_NAME), PCWSTR::null());
    // SAFETY: the handle is open with SERVICE_CHANGE_CONFIG; the strings are NUL-terminated UTF-16 that outlive the
    // call; LocalSystem's password is the empty string the page asks for; NULLs leave the rest unchanged.
    unsafe {
        ChangeServiceConfigW(service.0, SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL,
            PCWSTR(path.as_ptr()), null, None, null, w!("LocalSystem"), w!(""), PCWSTR(display.as_ptr()))
    }
    .map_err(named("ChangeServiceConfigW"))?;
    describe(&service)
}

/// `jdvd` opened with `access`, or the failure with its code.
fn open(scm: &Handle, access: u32) -> Result<Handle, (u32, SystemError)> {
    let name = wide(SERVICE_NAME);
    // SAFETY: the manager is open; the name is NUL-terminated UTF-16 that outlives the call.
    let service = unsafe { OpenServiceW(scm.0, PCWSTR(name.as_ptr()), access) };
    service.map(Handle).map_err(|e| failed("OpenServiceW", &e))
}

/// The service's description, failure actions (restart after 2 s, 2 s, 60 s; reset after a day) and the non-crash flag
/// off, so a `jdvd` that stops with an error (a bad flag) doesn't loop.
#[rustfmt::skip]
fn describe(service: &Handle) -> SysResult<()> {
    let mut text = wide(SERVICE_DESCRIPTION);
    let description = SERVICE_DESCRIPTIONW { lpDescription: PWSTR(text.as_mut_ptr()) };
    let mut actions = RECOVERY_DELAYS.map(|d| SC_ACTION { Type: SC_ACTION_RESTART, Delay: millis(d) });
    let reset = u32::try_from(RECOVERY_RESET.as_secs()).unwrap_or(u32::MAX);
    let failure = SERVICE_FAILURE_ACTIONSW { dwResetPeriod: reset, cActions: actions.len() as u32, lpsaActions: actions.as_mut_ptr(), ..Default::default() };
    let flag = SERVICE_FAILURE_ACTIONS_FLAG { fFailureActionsOnNonCrashFailures: BOOL(0) };
    let levels: [(SERVICE_CONFIG, *const core::ffi::c_void); 3] = [
        (SERVICE_CONFIG_DESCRIPTION, (&raw const description).cast()),
        (SERVICE_CONFIG_FAILURE_ACTIONS, (&raw const failure).cast()),
        (SERVICE_CONFIG_FAILURE_ACTIONS_FLAG, (&raw const flag).cast()),
    ];
    for (level, info) in levels {
        // SAFETY: the handle is open with SERVICE_CHANGE_CONFIG and SERVICE_START; `info` points to the live
        // structure that `level` names, whose strings and action array outlive the call.
        unsafe { ChangeServiceConfig2W(service.0, level, Some(info)) }.map_err(named("ChangeServiceConfig2W"))?;
    }
    Ok(())
}

/// Sets `jdvd`'s service SID type to unrestricted, so its token carries `NT SERVICE\jdvd` (S-1-5-80-…): the SID that
/// the firewall rule's service condition, WFP's `FWPM_CONDITION_ALE_USER_ID`, requires. Windows gives a new service
/// none (`SERVICE_SID_TYPE_NONE`), and then the rule permits nothing (as seen on a real host).
pub fn set_sid_type() -> SysResult<()> {
    let scm = manager(SC_MANAGER_CONNECT)?;
    unrestricted(&open(&scm, SERVICE_CHANGE_CONFIG).map_err(|(_, e)| e)?)
}

#[rustfmt::skip]
fn unrestricted(service: &Handle) -> SysResult<()> {
    let info = SERVICE_SID_INFO { dwServiceSidType: SERVICE_SID_TYPE_UNRESTRICTED };
    // SAFETY: the handle is open with SERVICE_CHANGE_CONFIG; `info` is the live SERVICE_SID_INFO the level names.
    unsafe { ChangeServiceConfig2W(service.0, SERVICE_CONFIG_SERVICE_SID_INFO, Some((&raw const info).cast())) }
        .map_err(named("ChangeServiceConfig2W(SERVICE_CONFIG_SERVICE_SID_INFO)"))
}

/// The service SID type the SCM holds.
fn sid_type(service: &Handle) -> SysResult<u32> {
    // SAFETY: the handle is open with SERVICE_QUERY_CONFIG; the wrapper passes the slice's length.
    let info = sized("QueryServiceConfig2W", |buf, _, needed| unsafe {
        QueryServiceConfig2W(service.0, SERVICE_CONFIG_SERVICE_SID_INFO, buf, needed)
    })?;
    // SAFETY: the buffer holds the SERVICE_SID_INFO the call wrote, aligned (u64).
    Ok(unsafe { &*info.as_ptr().cast::<SERVICE_SID_INFO>() }.dwServiceSidType)
}

fn millis(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
}

/// `jdvd`'s settings as the SCM holds them, or `None` when no such service exists.
#[rustfmt::skip]
pub fn query() -> SysResult<Option<ServiceConfig>> {
    let scm = manager(SC_MANAGER_CONNECT)?;
    let service = match open(&scm, SERVICE_QUERY_CONFIG) {
        Ok(service) => service,
        Err((NOT_FOUND, _)) => return Ok(None),
        Err((_, e)) => return Err(e),
    };
    let config = sized("QueryServiceConfigW", |buf, len, needed| {
        // SAFETY: `buf` is `len` writable bytes aligned for QUERY_SERVICE_CONFIGW (or NULL with 0); `needed` is live.
        unsafe { QueryServiceConfigW(service.0, buf.map(|b| b.as_mut_ptr().cast()), len, needed) }
    })?;
    // SAFETY: as above; the wrapper passes the slice's length.
    let level = |level| sized("QueryServiceConfig2W", |buf, _, needed| unsafe { QueryServiceConfig2W(service.0, level, buf, needed) });
    let (description, failure, flag) = (level(SERVICE_CONFIG_DESCRIPTION)?, level(SERVICE_CONFIG_FAILURE_ACTIONS)?, level(SERVICE_CONFIG_FAILURE_ACTIONS_FLAG)?);
    let unrestricted_sid = sid_type(&service)? == SERVICE_SID_TYPE_UNRESTRICTED;
    // SAFETY: each buffer holds what its call wrote, the structure its level names, aligned (u64), with pointers into
    // the same live buffer or NULL.
    unsafe {
        let c = &*config.as_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        let f = &*failure.as_ptr().cast::<SERVICE_FAILURE_ACTIONSW>();
        let actions = if f.lpsaActions.is_null() { &[][..] } else { std::slice::from_raw_parts(f.lpsaActions, f.cActions as usize) };
        // The three restarts, in order; any other action, or another count, reads as no delay.
        let restart = |i: usize| match actions.get(i) {
            Some(a) if a.Type == SC_ACTION_RESTART && actions.len() == 3 => Duration::from_millis(a.Delay.into()),
            _ => Duration::ZERO,
        };
        let on_non_crash = (*flag.as_ptr().cast::<SERVICE_FAILURE_ACTIONS_FLAG>()).fFailureActionsOnNonCrashFailures.as_bool();
        let reset = Duration::from_secs(f.dwResetPeriod.into());
        Ok(Some(ServiceConfig {
            command_line: text(c.lpBinaryPathName), display_name: text(c.lpDisplayName),
            description: text((*description.as_ptr().cast::<SERVICE_DESCRIPTIONW>()).lpDescription),
            automatic: c.dwStartType == SERVICE_AUTO_START, account: text(c.lpServiceStartName),
            recovery: Recovery { delays: [restart(0), restart(1), restart(2)], reset, on_non_crash }, unrestricted_sid,
        }))
    }
}

/// A query's answer in a buffer sized by a first call that fails with `ERROR_INSUFFICIENT_BUFFER` (122).
fn sized(
    call: &str,
    mut query: impl FnMut(Option<&mut [u8]>, u32, *mut u32) -> windows::core::Result<()>,
) -> SysResult<Vec<u64>> {
    let mut needed = 0u32;
    if let Err(e) = query(None, 0, &raw mut needed) {
        let (code, error) = failed(call, &e);
        if code != ERROR_INSUFFICIENT_BUFFER.0 {
            return Err(error);
        }
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    let len = u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX);
    // SAFETY: the u64 buffer is `len` bytes, live and writable for this borrow.
    let bytes =
        unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), len as usize) };
    query(Some(bytes), len, &raw mut needed).map_err(named(call))?;
    Ok(buffer)
}

/// A string the SCM wrote, or empty for NULL.
///
/// # Safety
/// `p` is NULL or a NUL-terminated UTF-16 string that stays alive during the call.
unsafe fn text(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the caller's guarantee.
    String::from_utf16_lossy(unsafe { p.as_wide() })
}

#[rustfmt::skip]
fn state_name(state: SERVICE_STATUS_CURRENT_STATE) -> &'static str {
    match state.0 {
        1 => "stopped", 2 => "start pending", 3 => "stop pending", 4 => "running", 5 => "continue pending",
        6 => "pause pending", 7 => "paused", _ => "unknown",
    }
}

fn status(service: &Handle) -> SysResult<SERVICE_STATUS> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: the handle is open with SERVICE_QUERY_STATUS; `status` is a live local the call writes.
    unsafe { QueryServiceStatus(service.0, &raw mut status) }
        .map_err(named("QueryServiceStatus"))?;
    Ok(status)
}

/// Reads the status every [`POLL`] until `done` says so or `limit` after `since` has passed; the timeout names the
/// state reached.
fn poll(
    since: Instant,
    limit: Duration,
    what: &str,
    mut query: impl FnMut() -> SysResult<SERVICE_STATUS>,
    mut done: impl FnMut(&SERVICE_STATUS) -> SysResult<bool>,
) -> SysResult<()> {
    loop {
        let status = query()?;
        if done(&status)? {
            return Ok(());
        }
        if since.elapsed() >= limit {
            let (secs, state) = (limit.as_secs(), state_name(status.dwCurrentState));
            return Err(SystemError(format!(
                "{what} service {SERVICE_NAME}: not done within {secs} s; state reached: {state}"
            )));
        }
        std::thread::sleep(POLL);
    }
}

/// A start's wait: done at running; a fall back to stopped is an error naming its exit codes.
#[rustfmt::skip]
fn running(s: &SERVICE_STATUS) -> SysResult<bool> {
    match s.dwCurrentState {
        SERVICE_RUNNING => Ok(true),
        SERVICE_STOPPED => Err(SystemError(format!(
            "start service {SERVICE_NAME}: it stopped (exit code {}, service code {}); state reached: stopped",
            s.dwWin32ExitCode, s.dwServiceSpecificExitCode))),
        _ => Ok(false),
    }
}

/// Starts `jdvd` and waits up to 90 s for running, counted from before the start call. One already running
/// (1056) only waits; one the SCM gave up waiting for (1053) is still waited for, and a failure then names both.
pub fn start() -> SysResult<()> {
    let since = Instant::now();
    let scm = manager(SC_MANAGER_CONNECT)?;
    let service = open(&scm, SERVICE_START | SERVICE_QUERY_STATUS).map_err(|(_, e)| e)?;
    // SAFETY: the handle is open with SERVICE_START; no arguments.
    let unanswered = match unsafe { StartServiceW(service.0, None) } {
        Ok(()) => None,
        Err(e) => match failed("StartServiceW", &e) {
            (1056, _) => None,
            (NO_ANSWER, error) => Some(error),
            (_, error) => return Err(error),
        },
    };
    poll(since, START_WAIT, "start", || status(&service), running).map_err(|e| after(unanswered, e))
}

/// A wait's failure, after the control call's own 1053 when there was one, so the message names both.
fn after(unanswered: Option<SystemError>, wait: SystemError) -> SystemError {
    match unanswered {
        Some(first) => SystemError(format!("{first}; then {wait}")),
        None => wait,
    }
}

/// Whether a stop control is still to be sent: not after one was taken, nor while stopping or stopped.
fn wants_stop(state: SERVICE_STATUS_CURRENT_STATE, sent: bool) -> bool {
    !sent && state != SERVICE_STOP_PENDING && state != SERVICE_STOPPED
}

/// A refused stop control: whether it counts as sent. 1061 (it can't take one yet) is sent again at the next poll;
/// 1062 (not running) and 1053 (its handler didn't answer in time) wait for stopped; any other code is the error.
fn stop_refused(code: u32, error: SystemError) -> SysResult<bool> {
    match code {
        1061 => Ok(false),
        1062 | NO_ANSWER => Ok(true),
        _ => Err(error),
    }
}

/// Asks `jdvd` to stop and waits up to 30 s for stopped; a control call may itself block up to the SCM's
/// timeout, and the deadline is checked after it. A timeout after an unanswered stop (1053) names both. One not
/// installed is done.
pub fn stop() -> SysResult<()> {
    let since = Instant::now();
    let scm = manager(SC_MANAGER_CONNECT)?;
    let service = match open(&scm, SERVICE_STOP | SERVICE_QUERY_STATUS) {
        Ok(service) => service,
        Err((NOT_FOUND, _)) => return Ok(()),
        Err((_, e)) => return Err(e),
    };
    let (mut sent, mut unanswered) = (false, None);
    let waited = poll(
        since,
        STOP_WAIT,
        "stop",
        || status(&service),
        |s| {
            if s.dwCurrentState == SERVICE_STOPPED {
                return Ok(true);
            }
            if wants_stop(s.dwCurrentState, sent) {
                let mut answer = SERVICE_STATUS::default();
                // SAFETY: the handle is open with SERVICE_STOP; `answer` is a live local the call writes.
                sent = match unsafe {
                    ControlService(service.0, SERVICE_CONTROL_STOP, &raw mut answer)
                } {
                    Ok(()) => true,
                    Err(e) => {
                        let (code, error) = failed("ControlService(stop)", &e);
                        if code == NO_ANSWER {
                            unanswered = Some(error.clone());
                        }
                        stop_refused(code, error)?
                    }
                };
            }
            Ok(false)
        },
    );
    waited.map_err(|e| after(unanswered, e))
}

/// Deletes `jdvd`: `Done` once it is gone; `Marked` when it already was marked for deletion, or is still
/// present about a second after the delete because a handle is open or it still runs. One not
/// installed is done.
pub fn delete() -> SysResult<Deleted> {
    let scm = manager(SC_MANAGER_CONNECT)?;
    let service = match open(&scm, DELETE) {
        Ok(service) => service,
        Err((NOT_FOUND, _)) => return Ok(Deleted::Done),
        Err((MARKED, _)) => return Ok(Deleted::Marked),
        Err((_, e)) => return Err(e),
    };
    // SAFETY: the handle is open with DELETE; it is closed afterwards, on drop.
    match unsafe { DeleteService(service.0) }.map_err(|e| failed("DeleteService", &e)) {
        Ok(()) => {}
        Err((MARKED, _)) => return Ok(Deleted::Marked),
        Err((_, e)) => return Err(e),
    }
    drop(service);
    // The entry goes when the last handle closes; each look closes its own handle before the pause.
    for _ in 0..4 {
        match open(&scm, SERVICE_QUERY_STATUS).map(drop) {
            Err((NOT_FOUND, _)) => return Ok(Deleted::Done),
            Ok(()) | Err((MARKED, _)) => std::thread::sleep(POLL),
            Err((_, e)) => return Err(e),
        }
    }
    Ok(Deleted::Marked)
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;

    fn error(text: &str) -> SysResult<()> { Err(SystemError(text.to_owned())) }

    #[test]
    fn a_failed_configuration_deletes_the_new_service() {
        let mut deleted = false;
        let out = undo_unless(error("ChangeServiceConfig2W: error 87 (87)"), || { deleted = true; Ok(()) });
        assert!(deleted && out == error("ChangeServiceConfig2W: error 87 (87)"));
        assert_eq!(undo_unless(Ok(()), || panic!("nothing to undo")), Ok(()));
    }

    #[test]
    fn a_failed_delete_names_both_calls() {
        let out = undo_unless(error("ChangeServiceConfig2W: a"), || error("DeleteService: b"));
        assert_eq!(out, error("ChangeServiceConfig2W: a; then DeleteService: b: service jdvd left in place"));
    }

    fn at(state: SERVICE_STATUS_CURRENT_STATE) -> SERVICE_STATUS {
        SERVICE_STATUS { dwCurrentState: state, ..Default::default() }
    }

    #[test]
    fn a_state_is_named() {
        assert_eq!((state_name(SERVICE_STOPPED), state_name(SERVICE_RUNNING)), ("stopped", "running"));
        assert_eq!((state_name(SERVICE_STOP_PENDING), state_name(SERVICE_STATUS_CURRENT_STATE(9))), ("stop pending", "unknown"));
    }

    #[test]
    fn a_wait_polls_the_status_until_done() {
        let mut states = vec![SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_START_PENDING];
        let out = poll(Instant::now(), Duration::from_secs(5), "start", || Ok(at(states.pop().unwrap_or(SERVICE_STOPPED))), running);
        assert_eq!((out, states.len()), (Ok(()), 0));
    }

    #[test]
    fn a_timeout_names_the_state_reached() {
        let out = poll(Instant::now(), Duration::ZERO, "stop", || Ok(at(SERVICE_STOP_PENDING)), |s| Ok(s.dwCurrentState == SERVICE_STOPPED));
        assert_eq!(out, error("stop service jdvd: not done within 0 s; state reached: stop pending"));
        let failed = poll(Instant::now(), Duration::ZERO, "stop", || error("QueryServiceStatus: x").map(|()| at(SERVICE_RUNNING)), |_| Ok(true));
        assert_eq!(failed, error("QueryServiceStatus: x"));
    }

    #[test]
    fn a_start_that_falls_back_to_stopped_names_its_codes() {
        let status = SERVICE_STATUS { dwCurrentState: SERVICE_STOPPED, dwWin32ExitCode: 1066, dwServiceSpecificExitCode: 2, ..Default::default() };
        let out = running(&status).map(|_| ());
        assert_eq!(out, error("start service jdvd: it stopped (exit code 1066, service code 2); state reached: stopped"));
        assert_eq!((running(&at(SERVICE_START_PENDING)), running(&at(SERVICE_RUNNING))), (Ok(false), Ok(true)));
    }

    #[test]
    fn an_unanswered_control_is_named_before_the_wait() {
        let wait = SystemError("stop service jdvd: not done within 30 s; state reached: stop pending".into());
        assert_eq!(after(None, wait.clone()), wait);
        let first = SystemError("ControlService(stop): service jdvd did not answer in time (1053)".into());
        let both = "ControlService(stop): service jdvd did not answer in time (1053); then stop service jdvd: not done within 30 s; state reached: stop pending";
        assert_eq!(after(Some(first), wait), SystemError(both.into()));
    }

    #[test]
    fn a_stop_is_sent_once_it_can_be_taken() {
        assert!(wants_stop(SERVICE_RUNNING, false) && wants_stop(SERVICE_START_PENDING, false));
        assert!(!wants_stop(SERVICE_RUNNING, true) && !wants_stop(SERVICE_STOP_PENDING, false) && !wants_stop(SERVICE_STOPPED, false));
        // 1061: not yet, so sent again at the next poll; 1062 and 1053: wait for stopped; others are the error.
        let refused = |code| stop_refused(code, SystemError("ControlService: e".to_owned()));
        assert_eq!((refused(1061), refused(1062), refused(1053)), (Ok(false), Ok(true), Ok(true)));
        assert_eq!(refused(5), Err(SystemError("ControlService: e".to_owned())));
    }

    /// A throwaway service, never started, has no service SID until given one, then reads it back; it is deleted
    /// after. Creating one needs elevation, as the hosted runner has.
    #[test]
    fn a_new_service_reads_back_the_unrestricted_sid_type_it_is_given() {
        let name = wide(&format!("jdv-sid-test-{}", std::process::id()));
        let path = wide(&format!(r#""{}\System32\svchost.exe""#, std::env::var("SystemRoot").unwrap()));
        let (scm, null, access) = (manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE).unwrap(), PCWSTR::null(), SERVICE_CHANGE_CONFIG | SERVICE_QUERY_CONFIG | DELETE);
        // SAFETY: as in `create`: NUL-terminated UTF-16 that outlives the call, and NULLs for the rest.
        let service = Handle(unsafe { CreateServiceW(scm.0, PCWSTR(name.as_ptr()), PCWSTR(name.as_ptr()), access, SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL, PCWSTR(path.as_ptr()), null, None, null, null, null) }.unwrap());
        let (before, set, after) = (sid_type(&service), unrestricted(&service), sid_type(&service));
        // SAFETY: the handle is open with DELETE; it is closed afterwards, on drop.
        unsafe { DeleteService(service.0) }.unwrap();
        assert_eq!((before, set, after), (Ok(SERVICE_SID_TYPE_NONE), Ok(()), Ok(SERVICE_SID_TYPE_UNRESTRICTED)));
    }

    #[test]
    fn an_unquoted_command_line_is_refused() {
        assert!(binary_path("CreateServiceW", r"C:\Program Files\JollyDV\jdvd.exe").is_err());
        assert!(binary_path("CreateServiceW", r#""C:\Program Files\JollyDV\jdvd.exe" --web-dir x"#).is_ok());
    }
}
