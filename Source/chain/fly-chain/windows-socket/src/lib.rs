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

/// 0.5.2: the processor time this process has used, in user and kernel mode
/// together: for the measurements of the stages of synchronisation.
pub fn process_cpu() -> Option<std::time::Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let empty = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (empty, empty, empty, empty);
    // SAFETY: the pseudo-handle of the current process is always valid and
    // the four pointers are to live values of the type the call fills.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    // each count is of 100-nanosecond intervals
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Some(std::time::Duration::from_nanos(ticks(kernel).saturating_add(ticks(user)).saturating_mul(100)))
}
