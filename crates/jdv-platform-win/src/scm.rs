//! The service control manager as jdvd's selftest uses it: a service's account and state, a stop
//! and a start, and a temporary entry made and deleted. The types build on every target, for the selftest's fake;
//! the calls are `cfg(windows)`. Installing the service is jdv-platform-win-setup's, with calls of its own.

/// [`Entry::state`] of a stopped service (`SERVICE_STOPPED`) and of a running one (`SERVICE_RUNNING`).
pub const STOPPED: u32 = 1;
pub const RUNNING: u32 = 4;

/// [`Entry::exit`]'s first code for a service that stopped with a code of its own, the second
/// (`ERROR_SERVICE_SPECIFIC_ERROR`), and for an entry never started (`ERROR_SERVICE_NEVER_STARTED`).
pub const SPECIFIC_ERROR: u32 = 1066;
pub const NEVER_STARTED: u32 = 1077;

/// What [`query`] fails with when there is no service of that name (`ERROR_SERVICE_DOES_NOT_EXIST`).
pub const DOES_NOT_EXIST: u32 = 1060;

/// A service as the manager reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The account it runs as: `LocalSystem` for SYSTEM.
    pub account: String,
    /// `dwCurrentState`.
    pub state: u32,
    /// `dwWin32ExitCode` and `dwServiceSpecificExitCode`.
    pub exit: (u32, u32),
}

/// What [`control`] does to a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op<'a> {
    /// Sends `SERVICE_CONTROL_STOP`: a request the service acts on itself. Nothing is terminated.
    Stop,
    /// Starts it, with no arguments.
    Start,
    /// Makes the entry: its own process, started on demand, as LocalSystem, with this command line.
    Create(&'a str),
    /// Marks the entry for deletion; it goes once it is stopped and no handle to it is open.
    Delete,
}

/// The one entry [`control`] makes or deletes: `service-badflag`'s temporary second service.
pub const TEMP: &str = "jdvd-selftest";

/// Whether [`control`] does `op` to the service `name` at all. A create or a delete is for [`TEMP`] alone, so no
/// caller can delete `jdvd` by mistake; a create's command line begins with its quoted program, since an unquoted
/// path with spaces can start another program. A stop or a start may go to any service.
pub fn allowed(name: &str, op: Op<'_>) -> bool {
    match op {
        Op::Create(command_line) => name == TEMP && command_line.starts_with('"'),
        Op::Delete => name == TEMP,
        Op::Stop | Op::Start => true,
    }
}

#[cfg(windows)]
pub use win32::{control, query};

#[cfg(windows)]
mod win32 {
    use std::io;

    use windows::Win32::System::Services::*;
    use windows::core::PCWSTR;

    use super::{Entry, Op, allowed};
    use crate::launch::failure;

    /// The standard `DELETE` right, which `DeleteService` needs.
    const DELETE: u32 = 0x0001_0000;

    /// A handle to the manager or to a service, closed when dropped.
    struct Handle(SC_HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful open or create and is closed once, here.
            let _ = unsafe { CloseServiceHandle(self.0) };
        }
    }

    /// `result`, its error naming `call` with its Win32 code.
    fn named<T>(call: &'static str, result: windows::core::Result<T>) -> io::Result<T> {
        result.map_err(|e| failure(call, &e))
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn manager(access: u32) -> io::Result<Handle> {
        // SAFETY: two NULLs name the local machine's active database; no memory of ours is written.
        let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) };
        named("OpenSCManagerW", scm).map(Handle)
    }

    /// The service `name`, opened with `access`. A service's handle stays valid without the manager's.
    fn open(name: &str, access: u32) -> io::Result<Handle> {
        let (scm, name) = (manager(SC_MANAGER_CONNECT)?, wide(name));
        // SAFETY: `scm` is open, and `name` is NUL-terminated UTF-16 that outlives the call.
        let service = unsafe { OpenServiceW(scm.0, PCWSTR(name.as_ptr()), access) };
        named("OpenServiceW", service).map(Handle)
    }

    /// The service `name` as the manager reports it now; `OpenServiceW` fails with 1060 when there is none.
    pub fn query(name: &str) -> io::Result<Entry> {
        let service = open(name, SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG)?;
        let mut status = SERVICE_STATUS::default();
        // SAFETY: the handle is open with SERVICE_QUERY_STATUS, and `status` is a live structure the call writes.
        let read = unsafe { QueryServiceStatus(service.0, &raw mut status) };
        named("QueryServiceStatus", read)?;
        // 8 KiB is the most the call ever writes (Microsoft's page); u64s align the structure at its start.
        let (mut config, mut needed) = ([0u64; 1024], 0);
        let head = config.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        // SAFETY: the handle is open with SERVICE_QUERY_CONFIG; `head` is 8,192 writable, aligned bytes.
        let read = unsafe { QueryServiceConfigW(service.0, Some(head), 8192, &raw mut needed) };
        named("QueryServiceConfigW", read)?;
        // SAFETY: the call succeeded, so `config` begins with the structure, whose account is NULL or a
        // NUL-terminated string inside `config`, which is live and unchanged for this read.
        let account = unsafe {
            let account = (*head).lpServiceStartName;
            (!account.is_null()).then(|| String::from_utf16_lossy(account.as_wide()))
        };
        Ok(Entry {
            account: account.unwrap_or_default(),
            state: status.dwCurrentState.0,
            exit: (status.dwWin32ExitCode, status.dwServiceSpecificExitCode),
        })
    }

    /// Does `op` to the service `name` and returns as soon as the manager has answered: a stop or a start may
    /// then still be under way, and [`query`] shows how far it has got. What [`allowed`] refuses is an error
    /// before any call.
    pub fn control(name: &str, op: Op<'_>) -> io::Result<()> {
        if !allowed(name, op) {
            let refused = format!("{op:?} is not allowed for the service {name}");
            return Err(io::Error::new(io::ErrorKind::InvalidInput, refused));
        }
        match op {
            Op::Stop => {
                let (service, mut status) = (open(name, SERVICE_STOP)?, SERVICE_STATUS::default());
                // SAFETY: the handle is open with SERVICE_STOP, and `status` is a live structure the call writes.
                let sent =
                    unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &raw mut status) };
                named("ControlService", sent)
            }
            Op::Start => {
                let service = open(name, SERVICE_START)?;
                // SAFETY: the handle is open with SERVICE_START; no arguments are passed.
                named("StartServiceW", unsafe { StartServiceW(service.0, None) })
            }
            Op::Delete => {
                let service = open(name, DELETE)?;
                // SAFETY: the handle is open with DELETE.
                named("DeleteService", unsafe { DeleteService(service.0) })
            }
            Op::Create(command_line) => {
                let scm = manager(SC_MANAGER_CREATE_SERVICE)?;
                let (name, path, null) = (wide(name), wide(command_line), PCWSTR::null());
                let (name, path) = (PCWSTR(name.as_ptr()), PCWSTR(path.as_ptr()));
                // SAFETY: `scm` is open with SC_MANAGER_CREATE_SERVICE; both strings are NUL-terminated UTF-16 that
                // outlives the call; no group, tag, dependencies, account or password: a NULL account is LocalSystem.
                let made = unsafe {
                    CreateServiceW(
                        scm.0,
                        name,
                        name,
                        DELETE,
                        SERVICE_WIN32_OWN_PROCESS,
                        SERVICE_DEMAND_START,
                        SERVICE_ERROR_NORMAL,
                        path,
                        null,
                        None,
                        null,
                        null,
                        null,
                    )
                };
                named("CreateServiceW", made).map(|service| drop(Handle(service)))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::probe::{Code, Failure};

        #[test]
        fn a_running_service_is_read_and_a_missing_one_is_error_1060() {
            // The remote procedure call service runs on every Windows host, as NetworkService.
            let rpc = query("RpcSs").unwrap();
            assert_eq!(rpc.state, crate::scm::RUNNING, "{rpc:?}");
            assert!(rpc.account.ends_with("NetworkService"), "{rpc:?}");
            let missing = query("jdv-no-such-service").unwrap_err();
            let failed = missing.get_ref().and_then(|e| e.downcast_ref());
            let (call, code) = ("OpenServiceW", Code::Win32(1060));
            assert_eq!(failed, Some(&Failure { call, code }), "{missing}");
        }

        #[test]
        fn a_delete_of_another_service_is_refused_before_any_call() {
            // Were the call made, a missing service would be `OpenServiceW`'s 1060, not this.
            let refused = control("jdv-no-such-service", Op::Delete).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{refused}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_temporary_entry_is_created_or_deleted() {
        let quoted = r#""C:\Program Files\jdv\jdvd.exe" --no-such-flag"#;
        assert!(allowed(TEMP, Op::Create(quoted)) && allowed(TEMP, Op::Delete));
        assert!(!allowed("jdvd", Op::Delete) && !allowed("jdvd", Op::Create(quoted)));
        // An unquoted path with a space could start `C:\Program.exe`.
        assert!(!allowed(TEMP, Op::Create(r"C:\Program Files\jdv\jdvd.exe")));
        assert!(allowed("jdvd", Op::Stop) && allowed("jdvd", Op::Start));
    }
}
