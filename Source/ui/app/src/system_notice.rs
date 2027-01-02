//! A word of the computer about something that came while nobody looks at the
//! wallet. It names no person, no sum and no message: the screen may be locked
//! or somebody else may sit at it. The wallet's program tells of everything that
//! comes by itself, so this works behind a locked window as well (ADR-083), and
//! nothing more is asked of it. Android has its own in `CoreService.java`.
#![cfg_attr(target_os = "android", allow(dead_code))]

use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

/// What waits for an answer is told of again at every round: once is enough.
const SEEN: usize = 256;

#[derive(Default)]
struct News { message: bool, decision: bool, seen: VecDeque<String> }

static NEWS: Mutex<News> = Mutex::new(News { message: false, decision: false, seen: VecDeque::new() });

impl News {
    fn note(&mut self, data: &Value) {
        if data.get("method").and_then(Value::as_str) != Some("paycore.event") || data.pointer("/params/source").and_then(Value::as_str) != Some("events") { return; }
        let Some(event) = data.pointer("/params/event") else { return };
        let message = match event.get("kind").and_then(Value::as_str) {
            Some("message") => true,
            Some("waits_for_password") => { crate::live::locked_money::payment_waits(); false }
            Some("needs_approval" | "reply_held") => false,
            _ => return,
        };
        let id = event.get("id").and_then(Value::as_str).unwrap_or_default();
        if !id.is_empty() {
            if self.seen.iter().any(|seen| seen == id) { return; }
            if self.seen.len() >= SEEN { self.seen.pop_front(); }
            self.seen.push_back(id.to_owned());
        }
        if message { self.message = true; } else { self.decision = true; }
    }

    fn take(&mut self) -> Option<&'static str> {
        let (message, decision) = (std::mem::take(&mut self.message), std::mem::take(&mut self.decision));
        if decision { Some(crate::language::tr("Something in the wallet waits for you", "В кошельке что-то ждёт вас")) }
        else if message { Some(crate::language::tr("New message in the wallet", "В кошельке новое сообщение")) } else { None }
    }
}

/// Everything the wallet says by itself passes here, whatever page is open.
pub(crate) fn heard(data: &Value) { NEWS.lock().unwrap_or_else(PoisonError::into_inner).note(data); }

/// Called four times a second by the window.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn tick(app: &crate::ui::App) {
    use slint::ComponentHandle;
    let settings = app.global::<crate::ui::Settings>();
    let news = NEWS.lock().unwrap_or_else(PoisonError::into_inner).take();
    let in_front = shell::in_front(app);
    if in_front { shell::clear(app); }
    if let Some(text) = news.filter(|_| !in_front && !settings.get_notices_muted() && settings.get_system_notices()) { shell::tell(app, text); }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn tick(_: &crate::ui::App) { let _ = NEWS.lock().unwrap_or_else(PoisonError::into_inner).take(); }

/// The button of the program calls for its owner until the window is opened.
#[cfg(any(windows, target_os = "linux"))]
fn call(app: &crate::ui::App, on: bool) {
    use slint::{winit_030::{winit::window::UserAttentionType, WinitWindowAccessor}, ComponentHandle};
    app.window().with_winit_window(|window| window.request_user_attention(on.then_some(UserAttentionType::Informational)));
}

#[cfg(windows)]
mod shell {
    use crate::ui::App;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::ComponentHandle;
    use std::cell::Cell;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_TIP, NIIF_RESPECT_QUIET_TIME, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, LoadIconW, IDI_APPLICATION};

    const ID: u32 = 0x4753;

    thread_local! { static SHOWN: Cell<bool> = const { Cell::new(false) }; }

    /// Any window of this program: a conversation of its own counts as well.
    #[allow(unsafe_code)]
    pub(super) fn in_front(_: &App) -> bool {
        let mut process = 0u32;
        // SAFETY: both only read; an absent window gives no process.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&raw mut process)); process != 0 && process == GetCurrentProcessId() }
    }

    fn put(field: &mut [u16], text: &str) {
        let room = field.len().saturating_sub(1);
        for (slot, unit) in field.iter_mut().take(room).zip(text.encode_utf16()) { *slot = unit; }
    }

    fn data(app: &App) -> Option<NOTIFYICONDATAW> {
        let provider = app.window().window_handle();
        let RawWindowHandle::Win32(owner) = provider.window_handle().ok()?.as_raw() else { return None };
        Some(NOTIFYICONDATAW { cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).ok()?, hWnd: HWND(owner.hwnd.get() as *mut std::ffi::c_void), uID: ID, ..Default::default() })
    }

    #[allow(unsafe_code)]
    pub(super) fn tell(app: &App, text: &str) {
        super::call(app, true);
        let Some(mut about) = data(app) else { return };
        about.uFlags = NIF_ICON | NIF_INFO | NIF_TIP;
        about.dwInfoFlags = NIIF_RESPECT_QUIET_TIME;
        put(&mut about.szTip, "GrinSight");
        put(&mut about.szInfoTitle, "GrinSight");
        put(&mut about.szInfo, text);
        // SAFETY: the structure is whole and lives through the calls; the icon is the program's own or the system's.
        unsafe {
            about.hIcon = GetModuleHandleW(None).ok().and_then(|module| LoadIconW(Some(module.into()), PCWSTR(1 as *const u16)).ok())
                .or_else(|| LoadIconW(None, IDI_APPLICATION).ok()).unwrap_or_default();
            let how = if SHOWN.replace(true) { NIM_MODIFY } else { NIM_ADD };
            if !Shell_NotifyIconW(how, &raw const about).as_bool() { SHOWN.set(false); }
        }
    }

    /// The owner is here: the sign beside the clock goes with its word.
    #[allow(unsafe_code)]
    pub(super) fn clear(app: &App) {
        if !SHOWN.replace(false) { return; }
        super::call(app, false);
        let Some(about) = data(app) else { return };
        // SAFETY: names the icon added above and nothing else.
        unsafe { let _ = Shell_NotifyIconW(NIM_DELETE, &raw const about); }
    }
}

#[cfg(target_os = "linux")]
mod shell {
    use crate::ui::App;
    use slint::{winit_030::WinitWindowAccessor, ComponentHandle};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SHOWN: AtomicU32 = AtomicU32::new(0);

    pub(super) fn in_front(app: &App) -> bool { app.window().with_winit_window(|window| window.has_focus()).unwrap_or(false) }

    /// Asked of the desktop over its own bus. One without notices shows none.
    fn ask(text: Option<String>) {
        let _ = std::thread::Builder::new().name("system-notice".into()).spawn(move || {
            let Ok(bus) = zbus::blocking::Connection::session() else { return };
            let place = ("org.freedesktop.Notifications", "/org/freedesktop/Notifications");
            let before = SHOWN.load(Ordering::SeqCst);
            match text {
                Some(text) => {
                    let hints = HashMap::from([("desktop-entry", zbus::zvariant::Value::from("grinsight"))]);
                    let about = ("GrinSight", before, "grinsight", "GrinSight", text.as_str(), Vec::<&str>::new(), hints, -1i32);
                    let number = bus.call_method(Some(place.0), place.1, Some(place.0), "Notify", &about).ok().and_then(|answer| answer.body().deserialize::<u32>().ok());
                    SHOWN.store(number.unwrap_or(0), Ordering::SeqCst);
                }
                None if before != 0 => {
                    let _ = bus.call_method(Some(place.0), place.1, Some(place.0), "CloseNotification", &before);
                    SHOWN.store(0, Ordering::SeqCst);
                }
                None => {}
            }
        });
    }

    pub(super) fn tell(app: &App, text: &str) {
        super::call(app, true);
        ask(Some(text.to_owned()));
    }

    pub(super) fn clear(app: &App) {
        if SHOWN.load(Ordering::SeqCst) == 0 { return; }
        super::call(app, false);
        ask(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_came_from_a_person_is_told_and_only_once() {
        let event = |source: &str, kind: &str, id: &str| json!({"method": "paycore.event", "params": {"source": source, "event": {"kind": kind, "id": id, "from": "secret-key", "slate": "secret"}}});
        let mut news = News::default();
        for quiet in [event("chain", "message", "1"), event("events", "dropped", "2"), event("events", "deferred", "3"), event("events", "reply_signed", "4"), json!({"method": "other"}), json!(null)] { news.note(&quiet); }
        assert_eq!(news.take(), None);
        news.note(&event("events", "message", "a"));
        let said = news.take().unwrap_or_default();
        assert!(said.contains("message") && !said.contains("secret"), "{said}");
        // the same one again, as at every round of the wallet
        news.note(&event("events", "message", "a"));
        for _ in 0..3 { news.note(&event("events", "needs_approval", "b")); }
        assert_eq!(news.take(), Some("Something in the wallet waits for you"));
        news.note(&event("events", "needs_approval", "b"));
        assert_eq!(news.take(), None);
        // what is kept of it does not grow
        for n in 0..2000 { news.note(&event("events", "message", &n.to_string())); }
        assert_eq!(news.seen.len(), SEEN);
    }
}
