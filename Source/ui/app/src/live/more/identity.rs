//! Making the message key, and the switch of automatic receiving.

use super::*;

pub(super) fn wire(app: &App) {
    let weak = app.as_weak();
    app.on_make_identity(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(client) = client() else { return };
        // A key asked for in the first-start window without the
        // contact asks nothing more
        let onboarding = app.global::<crate::ui::Onboarding>();
        let quiet = onboarding.get_key_quiet();
        onboarding.set_key_quiet(false);
        let asker = Asker::now(&app);
        spawn(&app, move || client.call("paycore.identity.create", json!({}), QUICK), move |app, out| {
            refresh(app);
            // With a key to be written to, a question whether to publish
            // the contact; the board opens only if the owner says yes
            match out {
                Ok(_) => if !quiet { app.global::<crate::ui::Marketplace>().set_people_offer(true); },
                Err(e) => answer_error(app, asker.is_open(app) && app.get_sheet() != 0, say(&e)),
            }
        });
    });
    let weak = app.as_weak();
    app.on_set_auto(move |on| {
        let Some(app) = weak.upgrade() else { return };
        if !app.get_auto_known() || with(|f| f.auto_pending) { return; }
        let Some(client) = client() else { return };
        // the switch shows what was asked and keeps its place; a second press waits
        with(|f| { f.auto_pending = true; f.auto_refused = None; });
        app.set_auto_on(on);
        app.set_auto_receive(tr("saving…", "сохраняю…").into());
        spawn(&app, move || client.call("paycore.receive.set_auto", json!({ "on": on }), QUICK), |app, out| {
            // the reason stays until the next press: every refresh writes this line anew
            with(|f| { f.auto_pending = false; f.auto_refused = out.err().map(|e| say(&e)); });
            refresh(app);
        });
    });
}
