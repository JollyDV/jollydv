//! The capture recovery table. No OS call: `on` maps a failing call and its HRESULT to what JDV does.

/// `DXGI_ERROR_INVALID_CALL`.
pub const INVALID_CALL: i32 = 0x887A_0001_u32 as i32;
/// `DXGI_ERROR_NOT_FOUND`.
pub const NOT_FOUND: i32 = 0x887A_0002_u32 as i32;
/// `DXGI_ERROR_MORE_DATA`.
pub const MORE_DATA: i32 = 0x887A_0003_u32 as i32;
/// `DXGI_ERROR_UNSUPPORTED`.
pub const UNSUPPORTED: i32 = 0x887A_0004_u32 as i32;
/// `DXGI_ERROR_DEVICE_REMOVED`.
pub const DEVICE_REMOVED: i32 = 0x887A_0005_u32 as i32;
/// `DXGI_ERROR_DEVICE_RESET`.
pub const DEVICE_RESET: i32 = 0x887A_0007_u32 as i32;
/// `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`.
pub const NOT_CURRENTLY_AVAILABLE: i32 = 0x887A_0022_u32 as i32;
/// `DXGI_ERROR_ACCESS_LOST`.
pub const ACCESS_LOST: i32 = 0x887A_0026_u32 as i32;
/// `DXGI_ERROR_WAIT_TIMEOUT`.
pub const WAIT_TIMEOUT: i32 = 0x887A_0027_u32 as i32;
/// `DXGI_ERROR_SESSION_DISCONNECTED`.
pub const SESSION_DISCONNECTED: i32 = 0x887A_0028_u32 as i32;
/// `DXGI_ERROR_ACCESS_DENIED`: not the same code as `E_ACCESSDENIED`, and not in the contract.
pub const DXGI_ACCESS_DENIED: i32 = 0x887A_002B_u32 as i32;
/// `E_ACCESSDENIED`.
pub const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
/// `E_INVALIDARG`.
pub const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;

/// The call that failed. `Any` is a DXGI call the table has no row of its own for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    EnumOutputs,
    DuplicateOutput,
    AcquireNextFrame,
    /// `GetFrameDirtyRects` or `GetFrameMoveRects`.
    GetFrameRects,
    GetFramePointerShape,
    ReleaseFrame,
    MapDesktopSurface,
    Any,
}

/// The waiting states of the `capture_state` message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    OtherDesktop,
    AccessDenied,
    Unsupported,
    SessionDisconnected,
    Limit,
}

/// Why a code is fatal to the agent (the supervisor restarts it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// `EnumOutputs` from a session 0 process.
    WrongSession,
    /// A documented code that means JDV misused the API.
    Bug,
    /// A code the contract does not list for this call.
    Unlisted,
}

/// What JDV does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The call succeeded: carry on (from `AcquireNextFrame`, a frame).
    Frame,
    /// Normal: call again.
    Again,
    /// Past the last output: the enumeration ends.
    EndOfOutputs,
    /// The image is not in system memory: copy it through a staging surface.
    Staging,
    /// Release the duplication, re-attach to the input desktop, create a new one.
    Recreate,
    /// Destroy the device and start again.
    RecreateDevice,
    /// Wait on the retry schedule (`schedule`), reporting the state, then retry.
    Wait(State),
    /// One retry with the size the call reported.
    RetryWithSize,
    Fatal(Why),
}

/// The contract's action for `hr` returned by `call`.
pub fn on(call: Call, hr: i32) -> Action {
    use Action::*;
    use Call::*;
    if hr >= 0 {
        return Frame;
    }
    match (call, hr) {
        (EnumOutputs, NOT_FOUND) => EndOfOutputs,
        (EnumOutputs, NOT_CURRENTLY_AVAILABLE) => Fatal(Why::WrongSession),
        (DuplicateOutput, E_INVALIDARG) => Fatal(Why::Bug),
        (DuplicateOutput, E_ACCESSDENIED) => Wait(State::AccessDenied),
        (DuplicateOutput, UNSUPPORTED) => Wait(State::Unsupported),
        (DuplicateOutput, NOT_CURRENTLY_AVAILABLE) => Wait(State::Limit),
        (DuplicateOutput, SESSION_DISCONNECTED) => Wait(State::SessionDisconnected),
        (AcquireNextFrame, WAIT_TIMEOUT) => Again,
        (AcquireNextFrame, E_INVALIDARG) => Fatal(Why::Bug),
        (GetFrameRects | GetFramePointerShape, MORE_DATA) => RetryWithSize,
        (MapDesktopSurface, UNSUPPORTED) => Staging,
        // ACCESS_LOST from any duplication call re-creates; INVALID_CALL is a bug.
        (
            AcquireNextFrame | GetFrameRects | GetFramePointerShape | ReleaseFrame
            | MapDesktopSurface,
            ACCESS_LOST,
        ) => Recreate,
        (
            AcquireNextFrame | GetFrameRects | GetFramePointerShape | ReleaseFrame
            | MapDesktopSurface,
            INVALID_CALL,
        ) => Fatal(Why::Bug),
        (_, DEVICE_REMOVED | DEVICE_RESET) => RecreateDevice,
        _ => Fatal(Why::Unlisted),
    }
}

#[cfg(test)]
mod tests {
    use super::Action::*;
    use super::Call::*;
    use super::*;

    const DUPLICATION: [Call; 5] = [
        AcquireNextFrame,
        GetFrameRects,
        GetFramePointerShape,
        ReleaseFrame,
        MapDesktopSurface,
    ];
    const ALL: [Call; 8] = [
        EnumOutputs,
        DuplicateOutput,
        AcquireNextFrame,
        GetFrameRects,
        GetFramePointerShape,
        ReleaseFrame,
        MapDesktopSurface,
        Any,
    ];

    #[test]
    fn enum_outputs_not_found_is_end_of_outputs() {
        assert_eq!(on(EnumOutputs, NOT_FOUND), EndOfOutputs);
    }

    #[test]
    fn not_found_ends_the_enumeration_and_is_not_fatal() {
        assert_eq!(NOT_FOUND, 0x887A_0002_u32 as i32);
        assert!(!matches!(on(EnumOutputs, NOT_FOUND), Fatal(_)));
        assert_eq!(on(EnumOutputs, NOT_FOUND), EndOfOutputs);
    }

    #[test]
    fn enum_outputs_not_currently_available_is_fatal_wrong_session() {
        assert_eq!(NOT_CURRENTLY_AVAILABLE, 0x887A_0022_u32 as i32);
        assert_eq!(
            on(EnumOutputs, NOT_CURRENTLY_AVAILABLE),
            Fatal(Why::WrongSession)
        );
    }

    #[test]
    fn duplicate_output_e_invalidarg_is_fatal() {
        assert_eq!(on(DuplicateOutput, E_INVALIDARG), Fatal(Why::Bug));
    }

    #[test]
    fn duplicate_output_e_accessdenied_waits_access_denied() {
        assert_eq!(E_ACCESSDENIED, 0x8007_0005_u32 as i32);
        assert_eq!(
            on(DuplicateOutput, E_ACCESSDENIED),
            Wait(State::AccessDenied)
        );
    }

    #[test]
    fn duplicate_output_dxgi_access_denied_is_not_e_accessdenied() {
        assert_eq!(DXGI_ACCESS_DENIED, 0x887A_002B_u32 as i32);
        assert_ne!(DXGI_ACCESS_DENIED, E_ACCESSDENIED);
        assert_eq!(
            on(DuplicateOutput, DXGI_ACCESS_DENIED),
            Fatal(Why::Unlisted)
        );
    }

    #[test]
    fn duplicate_output_unsupported_waits_unsupported() {
        assert_eq!(UNSUPPORTED, 0x887A_0004_u32 as i32);
        assert_eq!(on(DuplicateOutput, UNSUPPORTED), Wait(State::Unsupported));
    }

    #[test]
    fn duplicate_output_not_currently_available_waits_limit() {
        assert_eq!(
            on(DuplicateOutput, NOT_CURRENTLY_AVAILABLE),
            Wait(State::Limit)
        );
    }

    #[test]
    fn duplicate_output_session_disconnected_waits_session_disconnected() {
        assert_eq!(SESSION_DISCONNECTED, 0x887A_0028_u32 as i32);
        assert_eq!(
            on(DuplicateOutput, SESSION_DISCONNECTED),
            Wait(State::SessionDisconnected)
        );
    }

    #[test]
    fn acquire_next_frame_access_lost_recreates() {
        assert_eq!(ACCESS_LOST, 0x887A_0026_u32 as i32);
        assert_eq!(on(AcquireNextFrame, ACCESS_LOST), Recreate);
    }

    #[test]
    fn acquire_next_frame_wait_timeout_is_again() {
        assert_eq!(WAIT_TIMEOUT, 0x887A_0027_u32 as i32);
        assert_eq!(on(AcquireNextFrame, WAIT_TIMEOUT), Again);
    }

    #[test]
    fn acquire_next_frame_invalid_call_and_e_invalidarg_are_fatal() {
        assert_eq!(INVALID_CALL, 0x887A_0001_u32 as i32);
        assert_eq!(on(AcquireNextFrame, INVALID_CALL), Fatal(Why::Bug));
        assert_eq!(on(AcquireNextFrame, E_INVALIDARG), Fatal(Why::Bug));
    }

    #[test]
    fn get_frame_rects_and_get_frame_pointer_shape_more_data_retry_with_size() {
        assert_eq!(MORE_DATA, 0x887A_0003_u32 as i32);
        assert_eq!(on(GetFrameRects, MORE_DATA), RetryWithSize);
        assert_eq!(on(GetFramePointerShape, MORE_DATA), RetryWithSize);
    }

    #[test]
    fn get_frame_calls_and_release_frame_access_lost_recreate_and_invalid_call_is_fatal() {
        for call in DUPLICATION {
            assert_eq!(on(call, ACCESS_LOST), Recreate, "{call:?}");
            assert_eq!(on(call, INVALID_CALL), Fatal(Why::Bug), "{call:?}");
        }
    }

    #[test]
    fn map_desktop_surface_unsupported_is_staging() {
        assert_eq!(on(MapDesktopSurface, UNSUPPORTED), Staging);
    }

    #[test]
    fn unsupported_from_the_map_is_staging_not_a_wait() {
        assert_eq!(on(MapDesktopSurface, UNSUPPORTED), Staging);
        assert_eq!(on(DuplicateOutput, UNSUPPORTED), Wait(State::Unsupported));
    }

    #[test]
    fn any_device_removed_and_device_reset_recreate_the_device() {
        assert_eq!(DEVICE_REMOVED, 0x887A_0005_u32 as i32);
        assert_eq!(DEVICE_RESET, 0x887A_0007_u32 as i32);
        for call in ALL {
            assert_eq!(on(call, DEVICE_REMOVED), RecreateDevice, "{call:?}");
            assert_eq!(on(call, DEVICE_RESET), RecreateDevice, "{call:?}");
        }
    }

    #[test]
    fn an_unlisted_code_is_fatal() {
        let e_fail = 0x8000_4005_u32 as i32;
        for call in ALL {
            assert_eq!(on(call, e_fail), Fatal(Why::Unlisted), "{call:?}");
        }
        // Listed codes under a call whose row does not list them.
        assert_eq!(on(EnumOutputs, WAIT_TIMEOUT), Fatal(Why::Unlisted));
        assert_eq!(on(DuplicateOutput, ACCESS_LOST), Fatal(Why::Unlisted));
        assert_eq!(on(ReleaseFrame, MORE_DATA), Fatal(Why::Unlisted));
        assert_eq!(on(Any, NOT_FOUND), Fatal(Why::Unlisted));
    }

    #[test]
    fn a_success_code_is_a_frame() {
        for call in ALL {
            assert_eq!(on(call, 0), Frame, "{call:?}");
        }
    }
}
