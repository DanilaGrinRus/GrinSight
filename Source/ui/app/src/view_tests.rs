//! The view of the wallet, simple or detailed: kept, found, and changing nothing else.
use crate::ui::{App, Commands, Settings};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, Model};

#[test]
fn the_view_is_kept_and_changes_no_other_setting() -> Result<(), Box<dyn std::error::Error>> {
    crate::package01_tests::own_process!("view_tests::the_view_is_kept_and_changes_no_other_setting");
    let window = crate::keys_tests::window()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.txt");
    let app = App::new()?;
    crate::wire_settings(&app, Some(path.clone()));
    let settings = app.global::<Settings>();
    assert!(!settings.get_detailed(), "a new wallet starts with the simple view");
    app.set_page(1);
    app.set_sheet(16);
    app.show()?;
    let press = |name: &str| -> Result<(), Box<dyn std::error::Error>> {
        window.set_size(slint::PhysicalSize::new(360, 800));
        crate::keys_tests::draw(&window);
        let option = ElementHandle::find_by_element_id(&app, "ViewChoice::view-option")
            .find(|it| it.accessible_label().is_some_and(|label| label.ends_with(name))).ok_or("no such view")?;
        assert!(option.size().height >= 36., "{name}");
        option.invoke_accessible_default_action();
        Ok(())
    };
    let before = crate::ui_preferences(&app);
    for (name, word) in [("Detailed", "detailed"), ("Simple", "simple"), ("Detailed", "detailed")] {
        press(name)?;
        assert_eq!(app.get_sheet(), 16, "the window stays open");
        let mut now = crate::ui_preferences(&app);
        assert_eq!(now.insert("view", "simple".into()).as_deref(), Some(word));
        assert_eq!(now, before, "nothing but the view changes");
        assert_eq!(crate::read_ui_preferences(&path)?.get("view").map(String::as_str), Some(word));
        // versions up to 0.6.5 refuse a copy with a line they do not know
        assert!(crate::backup_settings(&app).iter().all(|line| !line.starts_with("view=")));
    }
    let again = App::new()?;
    crate::wire_settings(&again, Some(path.clone()));
    assert!(again.global::<Settings>().get_detailed(), "kept for the next start");
    assert_eq!(crate::restore_settings(&again, &["view=simple".into()]), 1);
    assert!(!again.global::<Settings>().get_detailed());
    assert_eq!(crate::restore_settings(&again, &["view=other".into()]), 0);
    crate::live::wire_commands(&again);
    let found = again.global::<Commands>().invoke_search("detailed".into());
    assert_eq!(found.row_data(0).map(|hit| hit.id.to_string()).as_deref(), Some("view"));
    app.hide()?;
    Ok(())
}
