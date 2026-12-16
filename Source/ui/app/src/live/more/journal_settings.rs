//! Hiding the history that has ended, and the number of confirmations.

use super::*;

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    let for_hide = app.as_weak();
    app.on_hide_history(move || {
        let Some(app) = for_hide.upgrade() else { return };
        // everything that has ended by the block the wallet stands at now
        let Some(tip) = with(|f| f.history_tip) else { return };
        crate::set_history_hidden(tip);
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
    let for_show = app.as_weak();
    app.on_show_history(move || {
        let Some(app) = for_show.upgrade() else { return };
        crate::set_history_hidden(0);
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
    app.on_set_confirmations(move |count| {
        let Some(app) = weak.upgrade() else { return };
        let count = u64::try_from(count).unwrap_or(1).clamp(1, 1000);
        crate::set_confirmations(count);
        app.set_confirmations(i32::try_from(count).unwrap_or(1));
        app.global::<crate::ui::Settings>().invoke_save();
        refresh(&app);
    });
}
