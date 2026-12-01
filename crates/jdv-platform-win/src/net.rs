//! The listener's socket option (ADR-001 A2 decision 1): `jdvd` forbids
//! `unsafe`, and `socket2` has no setter for `SO_EXCLUSIVEADDRUSE`, so its one `setsockopt` call is here.

use std::io;
use std::os::windows::io::{AsRawSocket, BorrowedSocket};

use windows::Win32::Networking::WinSock::{
    SO_EXCLUSIVEADDRUSE, SOCKET, SOCKET_ERROR, SOL_SOCKET, WSAGetLastError, setsockopt,
};

/// Sets `SO_EXCLUSIVEADDRUSE` on `socket`, which must not be bound yet: once bound, no other socket can bind its
/// address, whatever options that socket sets. It touches no machine-wide setting.
pub fn exclusive_address_use(socket: BorrowedSocket<'_>) -> io::Result<()> {
    let on = 1i32.to_ne_bytes();
    // SAFETY: `socket` is borrowed, so the handle stays open for the whole call; the option value is a 4-byte BOOL
    // buffer that lives on this frame and that the call only reads.
    let set = unsafe {
        setsockopt(
            SOCKET(socket.as_raw_socket() as usize),
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            Some(&on),
        )
    };
    if set == SOCKET_ERROR {
        // SAFETY: reads this thread's last Winsock error, which the failed call above set; it takes no argument.
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }.0));
    }
    Ok(())
}
