//! Windows only. Register and write both opt-outs before the first secret byte.
//! arboard 3.7 writes text first and silently skips a failed format registration.
use std::num::NonZeroU32;

const HISTORY: &str = "CanIncludeInClipboardHistory";
const CLOUD: &str = "CanUploadToCloudClipboard";
/// Another program may hold the clipboard for a moment. Five milliseconds each.
#[cfg(windows)]
const OPEN_ATTEMPTS: usize = 60;

fn protected_copy<Guard>(
    text: &str,
    register: impl Fn(&str) -> Option<NonZeroU32>,
    open: impl FnOnce() -> Option<Guard>,
    clear: impl FnOnce() -> bool,
    mark: impl Fn(u32, &[u8]) -> bool,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    if text.is_empty() || text.contains('\0') {
        return false;
    }
    let Some(history) = register(HISTORY) else { return false };
    let Some(cloud) = register(CLOUD) else { return false };
    let Some(_clipboard) = open() else { return false };
    // Win32 "Cloud Clipboard and Clipboard History Formats" require DWORD 0.
    let off = 0_u32.to_le_bytes();
    clear() && mark(history.get(), &off) && mark(cloud.get(), &off) && write(text)
}

#[cfg(windows)]
pub(crate) fn wire(app: &crate::ui::App) {
    use clipboard_win::{options::NoClear, raw, Clipboard};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::ComponentHandle;

    let weak = app.as_weak();
    app.on_put_secret(move |text| {
        let Some(app) = weak.upgrade() else { return false };
        let provider = app.window().window_handle();
        let Ok(handle) = provider.window_handle() else { return false };
        let RawWindowHandle::Win32(owner) = handle.as_raw() else { return false };
        let hwnd = owner.hwnd.get() as *mut std::ffi::c_void;
        protected_copy(
            &text,
            clipboard_win::register_format,
            || Clipboard::new_attempts_for(hwnd, OPEN_ATTEMPTS).ok(),
            || clipboard_win::empty().is_ok(),
            |format, bytes| raw::set_without_clear(format, bytes).is_ok(),
            |value| raw::set_string_with(value, NoClear).is_ok(),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn secret_is_last_and_only_written_when_both_exclusions_succeed() {
        // Exercise every failure and the complete path without touching Windows.
        for fail in 1..=8 {
            let reached = Cell::new(0_u32);
            let step = |n| {
                assert_eq!(reached.get().checked_add(1), Some(n));
                reached.set(n);
                n != fail
            };
            let copied = protected_copy(
                "fixture",
                |name| {
                    let n = match name {
                        "CanIncludeInClipboardHistory" => 1,
                        "CanUploadToCloudClipboard" => 2,
                        _ => return None,
                    };
                    if step(n) { NonZeroU32::new(n) } else { None }
                },
                || step(3).then_some(()),
                || step(4),
                |format, bytes| {
                    assert_eq!(bytes, &[0, 0, 0, 0]);
                    step(if format == 1 { 5 } else { 6 })
                },
                |text| {
                    assert_eq!(text, "fixture");
                    step(7)
                },
            );
            assert_eq!(copied, fail == 8);
            assert_eq!(reached.get(), fail.min(7));
        }
    }
}
