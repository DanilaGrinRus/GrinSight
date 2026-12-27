//! The language setting is shared by Slint and messages from Rust.
use std::sync::atomic::{AtomicUsize, Ordering};

const CODES: [&str; 9] = ["en", "ru", "de", "fr", "zh", "ko", "ja", "tr", "es"];
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub(crate) fn known(code: &str) -> Option<&'static str> {
    CODES.iter().copied().find(|candidate| *candidate == code)
}

pub(crate) fn set(code: &str) {
    let index = CODES.iter().position(|candidate| *candidate == code).unwrap_or(0);
    ACTIVE.store(index, Ordering::Relaxed);
}

fn translate(index: usize, en: &'static str, ru: &'static str) -> &'static str {
    match index {
        0 => en,
        1 => ru,
        _ => MESSAGES.binary_search_by_key(&en, |(source, _)| *source).ok()
            .and_then(|row| MESSAGES.get(row))
            .and_then(|(_, variants)| variants.get(index.saturating_sub(2)))
            .copied().unwrap_or(en),
    }
}

pub(crate) fn tr(en: &'static str, ru: &'static str) -> &'static str {
    translate(ACTIVE.load(Ordering::Relaxed), en, ru)
}

/// A label as the window shows it: words that only Slint uses are in the
/// catalogue and not among the messages of Rust.
#[cfg(all(test, feature = "layout-audit"))]
pub(crate) fn shown(en: &'static str, ru: &'static str) -> &'static str {
    let said = tr(en, ru);
    let catalogue = match CODES.get(ACTIVE.load(Ordering::Relaxed)) {
        Some(&"tr") => include_str!("../lang/tr/LC_MESSAGES/fly-ui.po"),
        Some(&"es") => include_str!("../lang/es/LC_MESSAGES/fly-ui.po"),
        _ => return said,
    };
    let mut lines = catalogue.lines().skip_while(|line| *line != format!("msgid {en:?}"));
    lines.nth(1).and_then(|line| line.strip_prefix("msgstr \"")?.strip_suffix('"')).unwrap_or(said)
}

#[cfg(test)]
pub(crate) const PALETTES: [(crate::ui::Tint, &str, &str); 4] = [
    (crate::ui::Tint::Aurora, "aurora", "Сияние"),
    (crate::ui::Tint::Forest, "forest", "Лес"),
    (crate::ui::Tint::Day, "day", "День"),
    (crate::ui::Tint::Honey, "honey", "ЧБ и мёд"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognised_languages_have_wallet_messages() {
        assert_eq!(known("unknown"), None);
        for (i, code) in CODES.iter().enumerate() {
            assert_eq!(known(code), Some(*code));
            if i > 1 {
                assert_ne!(translate(i, "not set", "не задана"), "not set");
            }
        }
    }

    /// Audit 26 A2: what the window says about a sent transaction (who has
    /// seen it, that this confirms nothing, the block and its confirmations)
    /// is said in German, French, Chinese, Korean, Japanese, Turkish and Spanish too.
    #[test]
    fn the_words_about_a_sent_transaction_are_in_every_language() {
        for en in [
            "Block left the selected chain. Checking again", "Checking the block", "No new observations.",
            "Observation ended. Waiting for a block", "Sent to the network. Waiting for a block",
            "A lack of observations does not mean the payment was rejected.",
            "Transaction received from 1 peer", "Transaction received from {} peers", "First", "Last new peer",
            "The wallet received a copy of the transaction from these peers. This does not confirm the payment. A lack of observations does not mean the payment was rejected.",
            "{} of {} confirmations", "{} confirmation", "{} confirmations", "In block",
        ] {
            assert!(MESSAGES.iter().any(|(source, said)| *source == en && said.iter().all(|words| !words.is_empty())), "{en}");
        }
        assert_eq!(translate(2, "Checking the block", "Проверяем блок"), "Block wird geprüft");
        assert_eq!(translate(1, "Checking the block", "Проверяем блок"), "Проверяем блок");
    }

    #[test]
    fn first_open_offers_languages_and_remembers_each_selection() -> Result<(), Box<dyn std::error::Error>> {
        // Slint's event loop and bundled translation are process-wide.
        const CHILD: &str = "GRINSIGHT_LANGUAGE_PICKER_TEST";
        if std::env::var_os(CHILD).is_none() {
            let run = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "language::tests::first_open_offers_languages_and_remembers_each_selection", "--nocapture"])
                .env(CHILD, "1").output()?;
            assert!(run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
                "{} {}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
            return Ok(());
        }
        use crate::{App, Settings};
        use slint::ComponentHandle;
        let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(crate::keys_tests::Plain(window)))?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("ui.txt");
        let app = App::new()?;
        crate::wire_settings(&app, Some(path.clone()));
        assert!(app.global::<Settings>().get_choose_language());
        assert!(!path.exists());
        assert_eq!(app.global::<crate::Theme>().get_tint(), crate::ui::Tint::Aurora);
        for code in CODES {
            let settings = app.global::<Settings>();
            settings.set_choose_language(true);
            settings.invoke_select_language(code.into());
            assert!(!settings.get_choose_language());
            assert_eq!(settings.get_language().as_str(), code);
            assert!(std::fs::read_to_string(&path)?.lines().any(|line| line == format!("lang={code}")));
            let reopened = App::new()?;
            crate::wire_settings(&reopened, Some(path.clone()));
            assert!(!reopened.global::<Settings>().get_choose_language());
            assert_eq!(reopened.global::<Settings>().get_language().as_str(), code);
        }
        // a theme saved by 0.4.9 and earlier gives way once to Прибор
        std::fs::write(&path, "lang=ru\ntheme=honey\n")?;
        let old = App::new()?;
        crate::wire_settings(&old, Some(path.clone()));
        assert_eq!(old.global::<Settings>().get_language().as_str(), "ru");
        assert_eq!(old.global::<crate::Theme>().get_name(), crate::ThemeName::Instrument);
        // An older theme comes back as Прибор in its colour
        for (look, tint) in [("honey", crate::ui::Tint::Honey), ("mono", crate::ui::Tint::Honey),
            ("emerald", crate::ui::Tint::Forest), ("ice", crate::ui::Tint::Forest)] {
            std::fs::write(&path, format!("lang=ru\ntheme=ice\nlook={look}\n"))?;
            let picked = App::new()?;
            crate::wire_settings(&picked, Some(path.clone()));
            assert_eq!(picked.global::<crate::Theme>().get_name(), crate::ThemeName::Instrument);
            assert_eq!(picked.global::<crate::Theme>().get_tint(), tint, "look={look}");
        }
        // An explicit palette wins even if an old layout was left behind.
        std::fs::write(&path, "look=ice\ntint=mono\n")?;
        let upgraded = App::new()?;
        crate::wire_settings(&upgraded, Some(path.clone()));
        assert_eq!(upgraded.global::<crate::Theme>().get_tint(), crate::ui::Tint::Honey);
        upgraded.global::<crate::Theme>().set_tint(crate::ui::Tint::Aurora);
        assert!(upgraded.global::<Settings>().invoke_save());
        assert!(std::fs::read_to_string(&path)?.contains("look=instrument"));
        let reopened = App::new()?;
        crate::wire_settings(&reopened, Some(path.clone()));
        assert_eq!(reopened.global::<crate::Theme>().get_tint(), crate::ui::Tint::Aurora);
        for (legacy, canonical) in [
            ("mono", "honey"), ("vivid", "honey"), ("cyan", "forest"), ("ice", "forest"), ("emerald", "forest"),
        ] {
            let imported = format!("tint={legacy}");
            assert_eq!(crate::restore_settings(&reopened, &[imported]), 1);
            assert!(crate::backup_settings(&reopened).contains(&format!("tint={canonical}")));
            let restored = App::new()?;
            crate::wire_settings(&restored, Some(path.clone()));
            assert_eq!(crate::tint_word(restored.global::<crate::Theme>().get_tint()), canonical);
        }
        std::fs::write(&path, "look=instrument\ntint=emerald\n")?;
        let tinted = App::new()?;
        crate::wire_settings(&tinted, Some(path.clone()));
        assert_eq!(tinted.global::<crate::Theme>().get_name(), crate::ThemeName::Instrument);
        assert_eq!(tinted.global::<crate::Theme>().get_tint(), crate::ui::Tint::Forest);
        std::fs::write(&path, "look=instrument\ntint=ice\n")?;
        let iced = App::new()?;
        crate::wire_settings(&iced, Some(path.clone()));
        assert_eq!(iced.global::<crate::Theme>().get_tint(), crate::ui::Tint::Forest);
        for layout in ["instrument", "flow"] {
            std::fs::write(&path, format!("interface={layout}\n"))?;
            let fresh = App::new()?;
            crate::wire_settings(&fresh, Some(path.clone()));
            let palette = fresh.global::<crate::Theme>();
            assert_eq!(palette.get_tint(), crate::ui::Tint::Aurora);
            for (tint, name, _) in crate::language::PALETTES {
                palette.set_tint(tint);
                assert!(fresh.global::<Settings>().invoke_save());
                let again = App::new()?;
                crate::wire_settings(&again, Some(path.clone()));
                assert_eq!(again.global::<crate::Theme>().get_tint(), tint);
                let saved = format!("tint={name}");
                assert!(crate::backup_settings(&again).contains(&saved));
                palette.set_tint(if tint == crate::ui::Tint::Honey { crate::ui::Tint::Forest } else { crate::ui::Tint::Honey });
                assert_eq!(crate::restore_settings(&fresh, &[saved]), 1);
                assert_eq!(palette.get_tint(), tint);
            }
        }
        Ok(())
    }
}
