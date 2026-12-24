//! The tables a page saves as a file: the orders of the till and the deals.
//! Every cell of both files is written here and nowhere else.
use super::*;

/// A cell of the file: quoted, and never taken for a formula by a table.
fn cell(text: &str) -> String {
    let guard = if text.starts_with(['=', '+', '-', '@', '\t']) { "'" } else { "" };
    format!("\"{guard}{}\"", text.replace('"', "\"\""))
}

/// A sum for a table: the thin space between thousands would make it text.
pub(super) fn plain(nano: u64) -> String {
    amount(nano).replace('\u{202f}', "")
}

/// The text of the file: the headings, then the rows. The mark at the start
/// tells a table that the text is UTF-8.
pub(super) fn csv(head: [&str; 8], rows: impl Iterator<Item = [String; 8]>) -> String {
    let mut out = String::from("\u{feff}");
    out.push_str(&head.map(cell).join(";"));
    out.push_str("\r\n");
    for cells in rows {
        out.push_str(&cells.map(|text| cell(&text)).join(";"));
        out.push_str("\r\n");
    }
    out
}

/// Asks for a place and writes the file there. The answer of the system's
/// window comes later, to `file_given`; only a refusal to show it is said here.
#[cfg(target_os = "android")]
pub(super) fn save_table(app: &App, name: &'static str, bytes: Vec<u8>, _busy: fn(&App, bool), note: fn(&App, SharedString)) {
    if crate::export_android::request(&crate::export::Export { bytes, name, mime: "text/csv" }) {
        FILE_GIVEN.set(Some(FileGiven::Table));
    } else {
        note(app, tr("The file could not be written", "Файл не удалось записать").into());
    }
}

/// Asks for a place and writes the file there. `busy` and `note` are the
/// page's own: whether it waits for the file, and what became of it.
#[cfg(not(target_os = "android"))]
pub(super) fn save_table(app: &App, name: &'static str, bytes: Vec<u8>, busy: fn(&App, bool), note: fn(&App, SharedString)) {
    let export = crate::export::Export {
        bytes, name, ending: "csv",
        #[cfg(test)]
        mime: "text/csv",
        #[cfg(windows)]
        kind_words: "CSV",
    };
    if crate::export::fixed_folder().is_some() || crate::export::ON_MAIN_THREAD {
        return note(app, crate::export::run(&export).into());
    }
    busy(app, true);
    spawn(app, move || crate::export::run(&export), move |app, said| {
        busy(app, false);
        note(app, said.into());
    });
}
