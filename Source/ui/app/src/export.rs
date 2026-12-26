//! A contact card or a QR code saved where its owner chooses: the
//! system's "Save as" window on Windows, macOS and Linux (zenity or kdialog),
//! the system's choice of a place on Android (`export_android`). Where no such
//! window can be shown, the file goes to the user's Downloads folder and the
//! window says where.
//!
//! What is saved is public: the card's text, the contact book (cards one a
//! line), or the picture of a text the window already shows. Nothing secret goes through here.
#[cfg(not(target_os = "android"))]
mod desktop;
#[cfg(not(target_os = "android"))]
pub(crate) use desktop::{choose, choose_existing, choose_folder, downloads, fixed_folder, run, Choice, ON_MAIN_THREAD};
#[cfg(all(not(target_os = "android"), any(test, feature = "qa-tools")))]
pub(crate) use desktop::use_folder;

/// What one export writes.
pub(crate) struct Export {
    pub bytes: Vec<u8>,
    /// The name offered in the window.
    pub name: &'static str,
    #[cfg(not(target_os = "android"))]
    pub ending: &'static str,
    /// The type the Android window of places is given.
    #[cfg(any(target_os = "android", test))]
    pub mime: &'static str,
    /// What the file is, for the window's list of types.
    #[cfg(windows)]
    pub kind_words: &'static str,
}

/// Pixels a module in a saved QR code: large enough to print and to scan
/// from a screen.
const QR_ZOOM: usize = 8;
/// The longest text taken for a file.
const MAX_TEXT: usize = 16 * 1024;
/// The longest contact book: the cards, and with them the conversations.
const MAX_BOOK: usize = 40 * 1024 * 1024;

/// The bytes of an export: "card" is the card's text, "qr" the picture of
/// the QR code of a text.
pub(crate) fn prepare(kind: &str, text: &str) -> Option<Export> {
    match kind {
        "card" => {
            let text = text.trim();
            (!text.is_empty() && text.len() <= MAX_TEXT).then(|| Export {
                bytes: format!("{text}\n").into_bytes(),
                name: "grinsight-contact.txt",
                #[cfg(not(target_os = "android"))]
                ending: "txt",
                #[cfg(any(target_os = "android", test))]
                mime: "text/plain",
                #[cfg(windows)]
                kind_words: "Text",
            })
        }
        // The contact book: public cards, one a line
        "book" | "network" => {
            let text = text.trim();
            (!text.is_empty() && text.len() <= MAX_BOOK).then(|| Export {
                bytes: format!("{text}\n").into_bytes(),
                name: if kind == "network" { "grinsight-network.txt" } else { "grinsight-contacts.txt" },
                #[cfg(not(target_os = "android"))]
                ending: "txt",
                #[cfg(any(target_os = "android", test))]
                mime: "text/plain",
                #[cfg(windows)]
                kind_words: "Text",
            })
        }
        "qr" => crate::qr::grid(text).and_then(|grid| grid.png(QR_ZOOM)).map(|png| Export {
            bytes: png,
            name: "grinsight-qr.png",
            #[cfg(not(target_os = "android"))]
            ending: "png",
            #[cfg(any(target_os = "android", test))]
            mime: "image/png",
            #[cfg(windows)]
            kind_words: "PNG",
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[test]
    fn a_card_and_a_qr_code_are_prepared_for_export() -> TestResult {
        let card = prepare("card", "  grinsight:contact?v=1&n=A&k=npub1x \n").checked()?;
        assert_eq!((card.bytes.as_slice(), card.name, card.mime), (&b"grinsight:contact?v=1&n=A&k=npub1x\n"[..], "grinsight-contact.txt", "text/plain"));
        assert!(prepare("card", " ").is_none());
        assert!(prepare("words", "anything").is_none());
        let qr = prepare("qr", "grinsight:contact?v=1&n=A").checked()?;
        assert!(qr.bytes.starts_with(&[0x89, b'P', b'N', b'G']) && qr.name.ends_with(".png"));
        assert!(prepare("qr", &"a".repeat(3000)).is_none());

        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn the_system_names_the_downloads_folder() {
        let dir = super::downloads();
        assert!(dir.is_some_and(|dir| dir.is_absolute() && dir.is_dir()));
    }

    #[test]
    #[cfg(not(target_os = "android"))]
    fn writing_a_second_copy_keeps_the_first_file() -> TestResult {
        use super::desktop::{write_chosen, write_new};
        let card = prepare("card", "grinsight:contact?v=1&n=A&k=npub1x").checked()?;
        let dir = tempfile::tempdir().checked()?;
        let first = write_new(dir.path(), &card).checked()?;
        let second = write_new(dir.path(), &card).checked()?;
        assert_eq!(first.file_name().checked()?, "grinsight-contact.txt");
        assert_eq!(second.file_name().checked()?, "grinsight-contact (1).txt");
        assert_eq!(std::fs::read(&second).checked()?, card.bytes);
        write_chosen(&first, b"replaced").checked()?;
        assert_eq!(std::fs::read(&first).checked()?, b"replaced");
        Ok(())
    }
}
