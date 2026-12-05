//! Wake a blocking Winsock operation from the thread that owns shutdown.
#![cfg(windows)]

use std::net::TcpStream;
use std::os::windows::io::AsRawSocket;
use windows_sys::Win32::System::IO::CancelIoEx;

/// Cancel I/O on this connection after shutdown has forbidden new transfers.
/// Windows may leave a recv already running on a duplicate socket blocked.
pub fn cancel_pending(socket: &TcpStream) {
    // SAFETY: socket owns a live Winsock handle for this call. A null
    // OVERLAPPED selects all pending operations on that handle. No buffer
    // or handle is released here; the issuing thread retains its owner.
    unsafe { CancelIoEx(socket.as_raw_socket() as _, std::ptr::null()); }
}
