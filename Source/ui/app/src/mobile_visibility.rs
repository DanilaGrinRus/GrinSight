//! Android can keep Slint's logical window open after its Activity loses the screen.
//! Only a resumed, focused Activity with a surface can acknowledge the owner's reading.
#[cfg(any(target_os = "android", test))]
#[derive(Default)]
struct Activity {
    resumed: bool,
    surface: bool,
    focused: bool,
}

#[cfg(any(target_os = "android", test))]
impl Activity {
    fn reading(&self) -> bool {
        self.resumed && self.surface && self.focused
    }
}

#[cfg(target_os = "android")]
thread_local! {
    static ACTIVITY: std::cell::RefCell<Activity> = std::cell::RefCell::new(Activity::default());
}

#[cfg(target_os = "android")]
pub(super) fn event(event: &slint::android::android_activity::PollEvent<'_>) {
    use slint::android::android_activity::{MainEvent, PollEvent};
    let PollEvent::Main(event) = event else { return };
    ACTIVITY.with_borrow_mut(|activity| match event {
        MainEvent::Resume { .. } => activity.resumed = true,
        MainEvent::Pause | MainEvent::Stop => activity.resumed = false,
        MainEvent::InitWindow { .. } => activity.surface = true,
        MainEvent::TerminateWindow { .. } => activity.surface = false,
        MainEvent::GainedFocus => activity.focused = true,
        MainEvent::LostFocus => activity.focused = false,
        MainEvent::Destroy => *activity = Activity::default(),
        _ => (),
    });
    // Release the Activity borrow before invoking any window callback.
    if matches!(event, MainEvent::Pause | MainEvent::Stop | MainEvent::Destroy) {
        crate::live::suspend_android_window();
    } else if matches!(event, MainEvent::Resume { .. }) {
        crate::live::resume_android_window();
    }
}

#[cfg(all(target_os = "android", test))]
pub(super) fn focus_test_surface() {
    // MinimalSoftwareWindow has a surface, but receives no Android Activity events.
    ACTIVITY.with_borrow_mut(|activity| {
        *activity = Activity { resumed: true, surface: true, focused: true };
    });
}

pub(super) fn reading_window(window: &slint::Window) -> bool {
    #[cfg(target_os = "android")]
    if !ACTIVITY.with_borrow(Activity::reading) {
        return false;
    }
    window.is_visible() && !window.is_minimized()
}

#[cfg(test)]
#[test]
fn background_or_replaced_activity_cannot_acknowledge_messages() {
    let mut activity = Activity { resumed: true, surface: true, ..Activity::default() };
    assert!(!activity.reading());
    activity.focused = true;
    assert!(activity.reading());
    activity.focused = false; // Android's permission prompt covers the chat.
    assert!(!activity.reading());
    activity.focused = true;
    activity.resumed = false; // The surface can outlive a paused activity.
    assert!(!activity.reading());
    activity.surface = false;
    activity.resumed = true; // The replacement surface is not ready yet.
    assert!(!activity.reading());
    activity.surface = true;
    assert!(activity.reading());
}
