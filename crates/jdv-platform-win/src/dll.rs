//! The process's DLL search, restricted to the system directory before the agent loads OpenH264 by its
//! absolute path. The search stays restricted for the rest of the process.

use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};

/// Takes the current directory and `PATH` out of every later load (`SetDefaultDllDirectories` with
/// `LOAD_LIBRARY_SEARCH_SYSTEM32`); a failure is returned with the call's name.
pub fn restrict_to_system() -> Result<(), String> {
    // SAFETY: the call takes one flag by value and reads or writes no memory of ours;
    // LOAD_LIBRARY_SEARCH_SYSTEM32 is one of the flags its documentation lists.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|e| format!("SetDefaultDllDirectories: {e}"))
}

#[cfg(test)]
mod tests {
    use super::restrict_to_system;

    #[test]
    fn restricting_twice_succeeds() {
        assert_eq!(restrict_to_system(), Ok(()));
        assert_eq!(restrict_to_system(), Ok(()));
    }
}
