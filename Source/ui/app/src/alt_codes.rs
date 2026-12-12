//! 0.5.3 (D7): signs typed on Windows with Alt and the number pad («╙», «♥»).
//!
//! Windows gives such a sign as a WM_CHAR right after Alt is let go. The
//! window library (winit 0.30) takes a WM_CHAR only after a key went down
//! and drops this one, so the sign never reached a field. Each window of
//! the program is watched here: such a WM_CHAR is put back into the queue
//! and preceded by a key press of the kind Windows itself uses for typed
//! signs (VK_PACKET), which the library then reads together with the sign.
//! Every other message passes on as it came.
#![allow(unsafe_code)] // the window procedures of Windows

use std::cell::Cell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, PostMessageW, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_NCDESTROY, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const VK_MENU: usize = 0x12;
const VK_PACKET: usize = 0xE7;
/// Ours among the procedures that may watch a window.
const ID: usize = 0x6753_0d07;

thread_local! {
    /// The last key message of the thread: (message, virtual key).
    static LAST_KEY: Cell<(u32, usize)> = const { Cell::new((0, 0)) };
    /// A sign put back into the queue, to be let through when it comes.
    static PUT_BACK: Cell<Option<usize>> = const { Cell::new(None) };
}

/// What to do with a WM_CHAR, from the key message before it and a sign put
/// back before: pass it on, or put it back behind a key press.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Char {
    Pass,
    PutBack,
}

pub(crate) fn on_char(last_key: (u32, usize), put_back: Option<usize>, sign: usize) -> Char {
    if put_back == Some(sign) {
        return Char::Pass;
    }
    // a sign of the basic plane, not a control character, right after Alt was let go
    let after_alt = matches!(last_key, (WM_KEYUP | WM_SYSKEYUP, VK_MENU));
    let printable = (0x20..0xD800).contains(&sign) || (0xE000..=0xFFFD).contains(&sign);
    if after_alt && printable && sign != 0x7F { Char::PutBack } else { Char::Pass }
}

unsafe extern "system" fn watch(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => LAST_KEY.with(|last| last.set((msg, wparam.0))),
        WM_CHAR => {
            let put_back = PUT_BACK.with(Cell::get);
            match on_char(LAST_KEY.with(Cell::get), put_back, wparam.0) {
                Char::Pass => {
                    if put_back == Some(wparam.0) {
                        PUT_BACK.with(|p| p.set(None));
                    }
                }
                Char::PutBack => {
                    LAST_KEY.with(|last| last.set((0, 0)));
                    // the sign first into the queue, so that the key press finds it there
                    if unsafe { PostMessageW(Some(hwnd), WM_CHAR, wparam, lparam) }.is_ok() {
                        PUT_BACK.with(|p| p.set(Some(wparam.0)));
                        return unsafe { DefSubclassProc(hwnd, WM_KEYDOWN, WPARAM(VK_PACKET), LPARAM(1)) };
                    }
                }
            }
        }
        WM_NCDESTROY => {
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(watch), ID) };
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn adopt(hwnd: HWND, _: LPARAM) -> windows::core::BOOL {
    // the same procedure set again only keeps it
    let _ = unsafe { SetWindowSubclass(hwnd, Some(watch), ID, 0) };
    windows::core::BOOL(1)
}

/// Watch every window of this thread, the main one and those opened since.
pub(crate) fn adopt_windows() {
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(adopt), LPARAM(0));
    }
}

thread_local! {
    static TIMER: slint::Timer = slint::Timer::default();
}

/// Called once the main window is shown: windows opened later (a
/// conversation, the address book) are taken in within a second.
pub(crate) fn start() {
    adopt_windows();
    TIMER.with(|timer| timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), adopt_windows));
}

// Do not run a first-chance handler on an exhausted stack. Windows owns
// stack overflow reporting. Only record the exception code for other faults.
pub(crate) fn watch_crashes() {
    use windows::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter;
    unsafe { let _ = SetUnhandledExceptionFilter(Some(last_look)); }
}

unsafe extern "system" fn last_look(info: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    let Some(record) = (unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) }) else { return 0 };
    let code = record.ExceptionCode.0 as u32;
    static CRASHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if code == 0xC000_00FD || CRASHED.swap(true, std::sync::atomic::Ordering::Relaxed) { return 0; }
    crate::record_failure(&format!("GrinSight {} native failure 0x{code:08X}\n", crate::APP_VERSION));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_sign_right_after_alt_is_put_back() {
        let alt_up = (WM_KEYUP, VK_MENU);
        assert_eq!(on_char(alt_up, None, 0x2559), Char::PutBack, "╙");
        assert_eq!(on_char((WM_SYSKEYUP, VK_MENU), None, 0x2665), Char::PutBack, "♥");
        // the same sign coming back is let through
        assert_eq!(on_char((0, 0), Some(0x2559), 0x2559), Char::Pass);
        // an ordinary letter, after its own key
        assert_eq!(on_char((WM_KEYDOWN, 0x41), None, 0x61), Char::Pass);
        // control characters and halves of a pair are not touched
        assert_eq!(on_char(alt_up, None, 0x0D), Char::Pass);
        assert_eq!(on_char(alt_up, None, 0xD83D), Char::Pass);
    }
}
