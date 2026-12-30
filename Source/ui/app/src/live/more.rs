//! The callbacks of everything else in the main window (`wire_more`).

use super::*;

mod asking;
mod contact_edit;
mod conversation;
mod identity;
mod journal_settings;
mod op_texts;
mod output_choice;
mod payment_returns;
mod secrets;

pub(super) fn wire_more(app: &App) {
    payment_returns::wire(app);
    wire_chat_reader(app);
    wire_files(app);
    wire_qr(app);
    conversation::wire(app);
    op_texts::wire(app);
    output_choice::wire(app);
    journal_settings::wire(app);
    asking::wire(app);
    contact_edit::wire(app);
    book::wire(app);
    identity::wire(app);
    password_change::wire(app);
    transfer_file::wire(app);
    super::wallet_open::wire_words_made(app);
    copies::wire(app);
    secrets::wire(app);
}

// ----- the options of the login screen
