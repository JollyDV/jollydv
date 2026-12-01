//! Every session's processes, and a session's sign-out (`jdvd.exe selftest`'s `session-signout` and
//! `agent-orphan`). `cfg(windows)`: the selftest's checks reach them through its own host seam.

use std::io;

use windows::Win32::Security::{IsWellKnownSid, WinLocalSystemSid};
use windows::Win32::System::RemoteDesktop::{
    WTS_PROCESS_INFOW, WTSEnumerateProcessesW, WTSFreeMemory, WTSLogoffSession,
};

use crate::launch::failure;

/// A process as the Remote Desktop Services list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub session: u32,
    /// The image's file name, such as `jdv-agent.exe`.
    pub name: String,
    /// Whether its user is SYSTEM (S-1-5-18).
    pub system: bool,
}

/// The processes of every session on this host (`WTSEnumerateProcessesW`).
pub fn list() -> io::Result<Vec<Process>> {
    let (mut info, mut count) = (std::ptr::null_mut::<WTS_PROCESS_INFOW>(), 0);
    // SAFETY: `info` and `count` are live locals the call writes; `None` is this host, version 1 as documented.
    unsafe { WTSEnumerateProcessesW(None, 0, 1, &mut info, &mut count) }
        .map_err(|e| failure("WTSEnumerateProcessesW", &e))?;
    if info.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: on success `info` points to `count` entries, which stay valid until they are freed below.
    let entries = unsafe { std::slice::from_raw_parts(info, count as usize) };
    let list = entries
        .iter()
        .map(|e| Process {
            pid: e.ProcessId,
            session: e.SessionId,
            // SAFETY: each name is a NUL-terminated string inside the call's buffer, read before it is freed.
            name: unsafe { e.pProcessName.to_string() }.unwrap_or_default(),
            // SAFETY: a SID that is not null is inside the call's buffer, read before it is freed.
            system: !e.pUserSid.is_invalid()
                && unsafe { IsWellKnownSid(e.pUserSid, WinLocalSystemSid) }.as_bool(),
        })
        .collect();
    // SAFETY: `info` came from the call and is freed once; neither it nor `entries` is used after this.
    unsafe { WTSFreeMemory(info.cast()) };
    Ok(list)
}

/// Signs the user of session `id` out (`WTSLogoffSession`), without waiting for the sign-out to end.
pub fn logoff(id: u32) -> io::Result<()> {
    // SAFETY: plain values; `None` is this host.
    unsafe { WTSLogoffSession(None, id, false) }.map_err(|e| failure("WTSLogoffSession", &e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_listed_in_its_session() {
        let pid = std::process::id();
        let me = list()
            .unwrap()
            .into_iter()
            .find(|p| p.pid == pid)
            .expect("this process");
        let exe = std::env::current_exe().unwrap();
        assert!(
            exe.file_name().unwrap().eq_ignore_ascii_case(&me.name),
            "{me:?}"
        );
        assert!(!me.system, "{me:?}");
    }
}
