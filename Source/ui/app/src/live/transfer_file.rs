//! Export one sealed profile. User data is collected and written only by the host.
use super::*;
use std::path::PathBuf;

const SHEET: i32 = 28;
const NAME: &str = "grinsight-profile.gst";
const OVERHEAD: u64 = 62 + 16;
const LIMIT: u64 = (64 << 20) + OVERHEAD;

fn open(app: &App) -> bool {
    app.get_sheet() == SHEET && matches!(app.get_page(), 1 | 4 | 5)
}

fn password_note() -> &'static str {
    tr("Use a different password for the file. At least 12 characters, up to 512 bytes in UTF-8.",
       "Пароль файла должен отличаться от пароля кошелька. Минимум 12 символов, максимум 512 байт в UTF-8.")
}

fn validate(wallet: &str, first: &str, second: &str) -> Result<(), &'static str> {
    if wallet.is_empty() {
        return Err(tr("Enter a password", "Введите пароль"));
    }
    if first.len() > 512 || first == wallet {
        return Err(password_note());
    }
    if let Some(note) = password_problem(first, second, false) {
        return Err(note);
    }
    Ok(())
}

fn path_note() -> &'static str {
    tr("Choose a new local .gst file outside the wallet folders. Existing files are not replaced.",
       "Выберите новый локальный файл .gst вне папок кошелька. Существующие файлы не заменяются.")
}

fn write_note() -> &'static str {
    tr("The file could not be written", "Файл не удалось записать")
}

fn unconfirmed() -> &'static str {
    tr("Could not confirm the transfer file was saved. Check the destination before trying again.",
       "Сохранение файла переноса не подтверждено. Проверьте выбранную папку перед новой попыткой.")
}

// Restrict diagnostics to the host's public operation ids and section names.
// Never render an arbitrary RPC error, a local path or text from a service.
fn detail<'a>(kind: &str, reason: &'a str) -> Option<&'a str> {
    match kind {
        "transfer_limit" if matches!(reason,
            "header" | "wallet" | "automatic" | "glaux" | "board" | "exchange" | "settings"
        ) => Some(reason),
        "transfer_pending" if reason.len() <= 2000 => {
            let (area, ids) = reason.split_once(':')?;
            if area == "order" {
                return (ids.bytes().all(|b| b.is_ascii_digit()) && ids.parse::<u64>().is_ok()).then_some(reason);
            }
            let status = matches!(reason, "mail:active" | "mail:queue" | "board:active" | "board:backup"
                | "exchange:order" | "exchange:active" | "exchange:movement");
            (status || ids.split(',').all(|id| {
                matches!((area, id.len()), ("payment", 32 | 64) | ("exchange", 32) | ("board" | "mail", 64))
                    && id.bytes().all(|b| b.is_ascii_hexdigit())
            })).then_some(reason)
        }
        _ => None,
    }
}

fn refusal(err: &CallError) -> String {
    let CallError::Rpc { name, message, .. } = err else { return unconfirmed().into() };
    let note = match name.as_str() {
        "transfer_password" => password_note(),
        "transfer_path" => path_note(),
        "transfer_write" => write_note(),
        "transfer_invalid" => tr("The wallet could not verify all profile data. No file was saved.",
                                 "Проверить все данные профиля не удалось. Файл не сохранён."),
        "transfer_exchange_unreadable" => tr("The exchange data of this wallet cannot be read here. No file was saved. You can save everything else without it.",
                                             "Данные биржи этого кошелька здесь не читаются. Файл не сохранён. Можно сохранить всё остальное без них."),
        "transfer_limit" => tr("The profile exceeds the 64 MiB limit. No file was saved.",
                               "Профиль превышает лимит в 64 МиБ. Файл не сохранён."),
        "transfer_pending" => tr("Resolve the pending operation before saving the profile.",
                                 "Завершите незаконченные операции перед сохранением профиля."),
        _ => return say(err),
    };
    match detail(name, message) {
        Some(why) => {
            let (kind, id) = why.split_once(':').unwrap_or((why, ""));
            let label = match (kind, id) {
                ("payment" | "automatic", _) => tr("Payment", "Платёж"),
                ("mail" | "glaux", _) => "GlauxMail",
                ("board", _) => tr("Board", "Доска объявлений"),
                ("order", _) | ("exchange", "order") => tr("Order in progress", "Идёт исполнение заявки"),
                ("exchange", _) => tr("Exchange", "Биржа"),
                ("wallet", _) => tr("Wallet", "Кошелёк"),
                _ => why,
            };
            if matches!(id, "" | "active" | "order" | "queue" | "movement" | "backup") {
                format!("{note}\n{label}")
            } else {
                format!("{note}\n{label} · {id}")
            }
        }
        None => note.into(),
    }
}

/// Why no file was saved, and whether the owner may ask for one without the exchange.
struct Denied {
    note: String,
    exchange_unread: bool,
}

impl From<String> for Denied {
    fn from(note: String) -> Self {
        Self { note, exchange_unread: false }
    }
}

impl From<&CallError> for Denied {
    fn from(err: &CallError) -> Self {
        Self {
            note: refusal(err),
            exchange_unread: matches!(err, CallError::Rpc { name, .. } if name == "transfer_exchange_unreadable"),
        }
    }
}

fn confirmed(reply: &Value) -> Option<u64> {
    reply.get("bytes")?.as_u64().filter(|&size| size > OVERHEAD && size <= LIMIT)
}

#[cfg(not(target_os = "android"))]
fn choose() -> crate::export::Choice {
    use crate::export::{self, Choice};
    if let Some(dir) = export::fixed_folder() {
        return Choice::Path(dir.join(NAME));
    }
    export::choose(&export::Export {
        bytes: Vec::new(), name: NAME, ending: "gst",
        #[cfg(test)]
        mime: "application/octet-stream",
        #[cfg(windows)]
        kind_words: "GrinSight",
    })
}

#[cfg(not(target_os = "android"))]
fn chosen(app: &App, choice: crate::export::Choice) {
    use crate::export::Choice;
    if !open(app) { return; }
    app.set_sheet_busy(false);
    match choice {
        Choice::Cancelled => return,
        Choice::Path(mut path) => {
            if path.extension().is_none() { path.set_extension("gst"); }
            if let Some(text) = path.to_str() {
                app.set_transfer_path(text.into());
                return;
            }
        }
        Choice::Unavailable => {}
    }
    app.set_sheet_error(path_note().into());
}

#[cfg(target_os = "android")]
type Saved = tempfile::TempDir;
#[cfg(not(target_os = "android"))]
type Saved = ();

// A fresh private directory owns the Android staging file until the system
// picker takes over. An expired wallet session drops it without opening a picker.
fn save(client: &Client, folder_or_file: PathBuf, wallet: &str, first: &str, second: &str, without_exchange: bool) -> Result<Saved, Denied> {
    #[cfg(target_os = "android")]
    let staged = tempfile::Builder::new().prefix("transfer-").tempdir_in(folder_or_file)
        .map_err(|_| write_note().to_owned())?;
    #[cfg(target_os = "android")]
    let file = staged.path().join(NAME);
    #[cfg(not(target_os = "android"))]
    let file = folder_or_file;
    if !file.is_absolute() || !file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gst")) {
        return Err(path_note().to_owned().into());
    }
    let path = file.to_str().ok_or_else(|| path_note().to_owned())?;
    let reply = client.call_secrets("host.profile.export_transfer", json!({"path":path, "without_exchange":without_exchange}),
        &[("password", wallet), ("new_password", first), ("repeat_password", second)], SLOW)
        .map_err(|err| Denied::from(&err))?;
    let _size = confirmed(&reply).ok_or_else(|| unconfirmed().to_owned())?;
    #[cfg(target_os = "android")]
    {
        use std::io::Read;
        let mut magic = [0; 16];
        if !file.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == _size)
            || std::fs::File::open(file).and_then(|mut f| f.read_exact(&mut magic)).is_err()
            || &magic != b"GrinSight-Move-1" {
            return Err(write_note().to_owned().into());
        }
        Ok(staged)
    }
    #[cfg(not(target_os = "android"))]
    Ok(())
}

/// The question about a file without the exchange, asked anew each time.
fn ask_without_exchange(app: &App, asked: bool) {
    app.set_transfer_exchange_unread(asked);
    app.set_transfer_without_exchange(false);
}

fn success(app: &App) {
    ask_without_exchange(app, false);
    // On a computer the path stays: the copy just made is the one to check.
    if cfg!(target_os = "android") {
        app.set_transfer_path(SharedString::new());
        app.set_security_note(tr("Transfer file saved. Keep its password separate.",
                                 "Файл переноса сохранён. Храните пароль отдельно.").into());
        return;
    }
    clear_found(app);
    app.set_transfer_mode(1);
    app.set_security_note(tr("Transfer file saved. Keep its password separate. Enter the file password once more to check that the copy can be read.",
                             "Файл переноса сохранён. Храните пароль отдельно. Введите пароль файла ещё раз, чтобы проверить, что копия читается.").into());
}

fn clear_found(app: &App) {
    app.set_transfer_found(model(Vec::<SharedString>::new()));
    app.set_transfer_found_other(false);
}

/// What the host's check of a file came to, in the window's words. Nothing
/// of the host's own text is shown: a code this window does not know is the
/// plain "could not be checked".
/// A phone: the system's window copies the chosen sealed file into a fresh
/// private folder. The window of the wallet is put away meanwhile: the page of
/// the words closes, an open wallet locks. Only the folder outlives that.
#[cfg(any(target_os = "android", test))]
struct Asked {
    folder: tempfile::TempDir,
    /// The wallet whose copy is checked; none: a wallet is restored.
    check: Option<PathBuf>,
    word: Option<bool>,
}

#[cfg(any(target_os = "android", test))]
thread_local! {
    static ASKED: RefCell<Option<Asked>> = const { RefCell::new(None) };
    /// The chosen file, kept while the wallet may still read it.
    static HELD: RefCell<Option<tempfile::TempDir>> = const { RefCell::new(None) };
}

#[cfg(target_os = "android")]
fn no_picker() -> &'static str {
    tr("The system's window of files did not open. Try again.", "Окно файлов не открылось. Попробуйте ещё раз.")
}

#[cfg(any(target_os = "android", test))]
pub(super) fn release_copy() {
    HELD.with_borrow_mut(|held| *held = None);
}

/// Takes away the folders of a run that was killed while a file was chosen.
#[cfg(any(target_os = "android", test))]
pub(crate) fn sweep_copies(root: &std::path::Path, prefix: &str) {
    for left in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if left.file_name().to_str().is_some_and(|name| name.len() == 16 && name.starts_with(prefix))
            && left.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = std::fs::remove_dir_all(left.path());
        }
    }
}

#[cfg(any(target_os = "android", test))]
fn ask_copy(check: Option<PathBuf>) -> bool {
    if ASKED.with_borrow(|asked| asked.as_ref().is_some_and(|a| a.word.is_none())) { return false; }
    let Some(root) = crate::export_android::private_files() else { return false };
    release_copy();
    ASKED.with_borrow_mut(|asked| *asked = None);
    sweep_copies(&root, "gst-");
    let Ok(folder) = tempfile::Builder::new().prefix("gst-").rand_bytes(12).tempdir_in(root) else { return false };
    let Some(name) = folder.path().file_name().and_then(|name| name.to_str()) else { return false };
    if !crate::export_android::request_bytes(name, "application/x-grinsight-transfer", b"pick") { return false; }
    ASKED.with_borrow_mut(|asked| *asked = Some(Asked { folder, check, word: None }));
    true
}

/// The activity's word about the chosen file. False: it is about something else.
#[cfg(any(target_os = "android", test))]
pub(super) fn copy_picked(word: &str) -> bool {
    ASKED.with_borrow_mut(|asked| {
        let Some(request) = asked.as_mut().filter(|a| a.word.is_none()) else { return false };
        if word == "cancelled" && request.check.is_some() { *asked = None; return true; }
        request.word = Some(word == "selected" && request.folder.path().join(NAME).symlink_metadata().is_ok_and(|m| m.is_file()));
        // a cancelled choice brings the page back with nothing chosen and no complaint
        if word == "cancelled" { request.check = Some(PathBuf::new()); }
        true
    })
}

/// Back in front: the page of the words, or the window that checks a copy
/// once its wallet is unlocked, comes back with the chosen file.
#[cfg(any(target_os = "android", test))]
pub(super) fn resume_copy(app: &App) {
    if app.get_busy() { return; }
    let page = app.get_page();
    let ready = ASKED.with_borrow(|asked| asked.as_ref().filter(|a| a.word.is_some()).map(|a| match &a.check {
        None => matches!(page, 0 | 3),
        Some(profile) if profile.as_os_str().is_empty() => matches!(page, 0 | 3),
        Some(_) => page == 1 && app.get_sheet() == 0 && with(|f| f.testnet.is_some()),
    }));
    if ready != Some(true) { return; }
    let Some(asked) = ASKED.with_borrow_mut(Option::take) else { return };
    let good = asked.word == Some(true);
    let path = asked.folder.path().join(NAME).to_str().map(SharedString::from).unwrap_or_default();
    let bad = tr("This is not a GrinSight transfer file, or it could not be read.", "Это не файл переноса GrinSight, или его не удалось прочитать.");
    match asked.check {
        Some(profile) if !profile.as_os_str().is_empty() => {
            if with(|f| f.profile.as_ref() != Some(&profile)) { return; }
            app.set_sheet_error(if good { "" } else { bad }.into());
            app.set_security_note(SharedString::new());
            clear_found(app);
            app.set_sheet(SHEET);
            app.set_transfer_mode(1);
            app.set_transfer_path(if good { path } else { SharedString::new() });
        }
        cancelled => {
            app.invoke_go_restore();
            let copy = app.global::<crate::ui::CopyIn>();
            copy.set_open(true);
            if good { copy.set_path(path); }
            else if cancelled.is_none() { app.set_flow_error(bad.into()); }
        }
    }
    if good { HELD.with_borrow_mut(|held| *held = Some(asked.folder)); }
}

/// Forget the file and its password: the page of the words is left or sent.
pub(super) fn forget_copy(app: &App) {
    let copy = app.global::<crate::ui::CopyIn>();
    copy.set_open(false);
    copy.set_path(SharedString::new());
    #[cfg(any(target_os = "android", test))]
    release_copy();
    copy.set_password(SharedString::new());
    // another wallet here already has its look: it is changed only on request
    copy.set_settings(app.global::<crate::ui::Wallets>().get_list().row_count() == 0);
}

/// Keep the settings of the copy for the first opening of the new wallet:
/// its own ones have no place before that. False: there is nothing to keep.
pub(super) fn keep_settings(reply: &Value, profile: Option<PathBuf>) -> bool {
    let lines: Vec<String> = reply.get("window").and_then(Value::as_array).into_iter().flatten()
        .filter_map(Value::as_str).filter(|line| crate::backup_setting_ok(line)).map(str::to_owned).collect();
    let Some(profile) = profile.filter(|_| !lines.is_empty()) else { return false };
    crate::profile_settings::keep_for(profile, lines);
    true
}

/// Why the words and a transfer file made no wallet.
pub(super) fn restore_refusal(err: &CallError) -> String {
    match err {
        CallError::Rpc { name, .. } if name == "transfer_other_wallet" => tr(
            "This copy is of another wallet: it does not fit these words. No wallet was made.",
            "Это копия другого кошелька: она не подходит к этим словам. Кошелёк не создан.").to_string(),
        CallError::Rpc { name, .. } if name.starts_with("transfer_") => check_refusal(err),
        _ => say(err),
    }
}

/// What came from the file, for the page of the password.
pub(super) fn restored_line(reply: &Value) -> Option<String> {
    let count = |key: &str| reply.get(key).and_then(Value::as_u64);
    let mut line = fill(tr("Wallet restored. From the copy: contacts {} · messages {} · payments {} · groups {}. Unlock it with the password.",
        "Кошелёк восстановлен. Из копии: контактов {} · сообщений {} · платежей {} · групп {}. Войдите паролем."),
        &[&count("contacts")?.to_string(), &count("messages")?.to_string(), &count("payments")?.to_string(), &count("groups")?.to_string()]);
    if let Some(unsent) = count("unsent").filter(|n| *n > 0) {
        line.push(' ');
        line.push_str(&fill(tr("Messages that had not been sent: {}. They are kept and will not be sent.",
            "Не отправлено до копии сообщений: {}. Они сохранены, но отправляться не будут."), &[&unsent.to_string()]));
    }
    if let Some(open) = count("unfinished").filter(|n| *n > 0) {
        line.push(' ');
        line.push_str(&fill(tr("Payments that were not finished then: {}. They are not in the copy: check them with the other side before paying again.",
            "Незаконченных тогда платежей: {}. В копии их нет: прежде чем платить снова, сверьтесь с получателем."), &[&open.to_string()]));
    }
    Some(line)
}

#[cfg(not(target_os = "android"))]
fn copy_chosen(app: &App, choice: crate::export::Choice) {
    use crate::export::Choice;
    let copy = app.global::<crate::ui::CopyIn>();
    copy.set_choosing(false);
    if app.get_page() != 3 { return; }
    match choice {
        Choice::Cancelled => {}
        Choice::Path(path) => match path.to_str() {
            Some(text) => copy.set_path(text.into()),
            None => app.set_flow_error(tr("Choose a local .gst file.", "Выберите локальный файл .gst.").into()),
        },
        Choice::Unavailable => app.set_flow_error(tr("Type or paste the path of the .gst file.", "Впишите или вставьте путь к файлу .gst.").into()),
    }
}

fn check_refusal(err: &CallError) -> String {
    let CallError::Rpc { name, .. } = err else { return say(err) };
    match name.as_str() {
        "transfer_path" => tr("Choose a local .gst file.", "Выберите локальный файл .gst."),
        "transfer_read" => tr("The file could not be read.", "Файл не удалось прочитать."),
        "transfer_not_a_file" => tr("This is not a GrinSight transfer file.", "Это не файл переноса GrinSight."),
        "transfer_format" => tr("This transfer file has a format this version does not read.", "Этот файл переноса в формате, который эта версия не читает."),
        "transfer_other_network" => tr("This transfer file is of another network (Mainnet or Testnet).", "Этот файл переноса от другой сети (Mainnet или Testnet)."),
        "transfer_password" => tr("A file password has at least 12 characters.", "В пароле файла не меньше 12 символов."),
        "transfer_damaged" => tr("The file is damaged: its length does not fit. It may be cut off or joined with something else.", "Файл повреждён: длина не сходится. Возможно, он оборван или склеен с чем-то ещё."),
        "transfer_password_or_damaged" => tr("The file did not open: the password is wrong or the file was changed. The two cannot be told apart.", "Файл не открылся: неверный пароль или файл изменён. Отличить одно от другого нельзя."),
        "transfer_words_or_damaged" => tr("The copy did not open: it is of another wallet, or the file was changed.", "Копия не открылась: она от другого кошелька или файл изменён."),
        "transfer_contents" => tr("The file opened, but its contents do not pass the check of this version.", "Файл открылся, но его содержимое не проходит проверку этой версии."),
        "locked" => tr("Unlock the wallet first.", "Сначала откройте кошелёк."),
        _ => tr("The file could not be checked.", "Файл не удалось проверить."),
    }.to_string()
}

/// The lines of a good check: whose copy it is first, then what is in it.
/// `own` is this wallet's address; without it the owner is not named.
fn found_lines(reply: &Value, own: &str) -> Option<(Vec<String>, bool)> {
    let count = |key: &str| reply.get(key).and_then(Value::as_u64);
    let created = count("created").filter(|at| *at > 0)?;
    let address = reply.get("address").and_then(Value::as_str).filter(|a| !a.is_empty())?;
    let (contacts, messages, payments, groups) = (count("contacts")?, count("messages")?, count("payments")?, count("groups")?);
    let other = !own.is_empty() && own != address;
    let whose = if own.is_empty() {
        tr("The copy can be read.", "Копия читается.")
    } else if other {
        tr("The copy can be read, but it is of another wallet.", "Копия читается, но она от другого кошелька.")
    } else {
        tr("The copy can be read. It is of this wallet.", "Копия читается. Она от этого кошелька.")
    };
    let number = |n: u64| n.to_string();
    let mut lines = vec![
        whose.to_string(),
        fill(tr("Made {}", "Создана {}"), &[&crate::report_time(created)]),
        fill(tr("Contacts: {} · messages: {} · payments: {} · groups: {}", "Контактов: {} · сообщений: {} · платежей: {} · групп: {}"),
            &[&number(contacts), &number(messages), &number(payments), &number(groups)]),
    ];
    if !other {
        lines.extend(since_lines(reply.get("since")));
    }
    lines.push(tr("Coins are not in the file: they are restored from the recovery words.", "Монет в файле нет: они восстанавливаются по словам восстановления.").to_string());
    Some((lines, other))
}

/// What this wallet got after the copy. An older host, another wallet or a
/// busy one gives no counts, and then nothing is claimed.
fn since_lines(since: Option<&Value>) -> Vec<String> {
    let Some(since) = since.filter(|v| v.is_object()) else { return Vec::new() };
    let count = |key: &str| since.get(key).and_then(Value::as_u64);
    let (Some(contacts), Some(messages), Some(payments), Some(groups), Some(edited), Some(removed), Some(messenger)) =
        (count("contacts"), count("messages"), count("payments"), count("groups"), count("edited"), count("removed"),
            since.get("messenger").and_then(Value::as_bool))
    else { return Vec::new() };
    let mut lines = Vec::new();
    if [contacts, messages, payments, groups].iter().any(|n| *n > 0) {
        lines.push(fill(tr("New since the copy: contacts {} · messages {} · payments {} · groups {}", "Новое после копии: контактов {} · сообщений {} · платежей {} · групп {}"),
            &[&contacts.to_string(), &messages.to_string(), &payments.to_string(), &groups.to_string()]));
    }
    if edited > 0 || removed > 0 {
        lines.push(fill(tr("Since the copy: edited {} · removed {}", "После копии: изменено {} · удалено {}"), &[&edited.to_string(), &removed.to_string()]));
    }
    if messenger {
        lines.push(tr("The messaging key in this wallet is not the one in the copy.", "Ключ для сообщений в этом кошельке не тот, что в копии.").to_string());
    }
    if since.get("receiving").and_then(Value::as_bool) == Some(true) {
        lines.push(tr("The copy does not hold your present choice about automatic receiving.", "В копии нет вашего нынешнего выбора об автоприёме.").to_string());
    }
    lines.push(if lines.is_empty() {
        tr("Contacts, messages, payments and groups have not changed since the copy.", "Контакты, сообщения, платежи и группы после копии не менялись.")
    } else {
        tr("These changes are not in the file. Save a new copy to keep them.", "Этих изменений в файле нет. Чтобы сохранить их, сделайте новую копию.")
    }.to_string());
    lines
}

/// The host's answer and this wallet's address in the form the file has it.
fn verify(client: &Client, path: &str, password: &str) -> Result<(Value, String), String> {
    let found = client.call_secrets("host.profile.verify_transfer", json!({"path":path}), &[("transfer_password", password)], SLOW)
        .map_err(|err| check_refusal(&err))?;
    let own = client.call("paycore.address", json!({}), QUICK).ok().and_then(|reply| own_address(&reply)).unwrap_or_default();
    Ok((found, own))
}

/// The file holds the bare key, not the grin1 address people see.
fn own_address(reply: &Value) -> Option<String> {
    text(reply, "address")
}

#[cfg(not(target_os = "android"))]
fn source_chosen(app: &App, choice: crate::export::Choice) {
    use crate::export::Choice;
    if !open(app) { return; }
    app.set_sheet_busy(false);
    match choice {
        Choice::Cancelled => {}
        Choice::Path(path) => match path.to_str() {
            Some(text) => app.set_transfer_path(text.into()),
            None => app.set_sheet_error(tr("Choose a local .gst file.", "Выберите локальный файл .gst.").into()),
        },
        // no window of files here: the path is typed or pasted
        Choice::Unavailable => app.set_sheet_error(tr("Type or paste the path of the .gst file.", "Впишите или вставьте путь к файлу .gst.").into()),
    }
}

#[cfg(target_os = "android")]
pub(super) fn picked(app: &App, word: &str) -> bool {
    if !open(app) { return false; }
    app.set_sheet_busy(false);
    match word {
        "saved" => success(app),
        "cancelled" => {}
        _ => app.set_sheet_error(write_note().into()),
    }
    true
}

pub(super) fn wire(app: &App) {
    app.set_transfer_system_picker(cfg!(target_os = "android"));
    app.global::<crate::ui::CopyIn>().set_system_picker(cfg!(target_os = "android"));
    #[cfg(target_os = "android")]
    {
        let weak = app.as_weak();
        app.global::<crate::ui::CopyIn>().on_choose(move || {
            let Some(app) = weak.upgrade() else { return };
            if app.get_page() != 3 || app.get_busy() { return; }
            app.set_flow_error(SharedString::new());
            if !ask_copy(None) { app.set_flow_error(no_picker().into()); }
        });
        let weak = app.as_weak();
        app.on_choose_transfer_source(move || {
            let Some(app) = weak.upgrade() else { return };
            if !open(&app) || app.get_sheet_busy() { return; }
            app.set_sheet_error(SharedString::new());
            app.set_security_note(SharedString::new());
            clear_found(&app);
            let Some(profile) = with(|flow| flow.profile.clone()) else { return };
            if !ask_copy(Some(profile)) { app.set_sheet_error(no_picker().into()); }
        });
    }
    #[cfg(not(target_os = "android"))]
    {
        let weak = app.as_weak();
        app.global::<crate::ui::CopyIn>().on_choose(move || {
            let Some(app) = weak.upgrade() else { return };
            let copy = app.global::<crate::ui::CopyIn>();
            if app.get_page() != 3 || app.get_busy() || copy.get_choosing() { return; }
            app.set_flow_error(SharedString::new());
            if let Some(dir) = crate::export::fixed_folder() {
                return copy_chosen(&app, crate::export::Choice::Path(dir.join(NAME)));
            }
            if crate::export::ON_MAIN_THREAD {
                return copy_chosen(&app, crate::export::Choice::Unavailable);
            }
            copy.set_choosing(true);
            spawn(&app, || crate::export::choose_existing(&["gst"], "GrinSight"), copy_chosen);
        });
    }
    #[cfg(not(target_os = "android"))]
    {
        let weak = app.as_weak();
        app.on_choose_transfer_path(move || {
            let Some(app) = weak.upgrade() else { return };
            if !open(&app) || app.get_sheet_busy() { return; }
            app.set_sheet_error(SharedString::new());
            app.set_security_note(SharedString::new());
            app.set_sheet_busy(true);
            if crate::export::ON_MAIN_THREAD || crate::export::fixed_folder().is_some() {
                chosen(&app, choose());
            } else {
                spawn(&app, choose, chosen);
            }
        });
    }
    let weak = app.as_weak();
    app.on_transfer_mode_changed(move || {
        if let Some(app) = weak.upgrade() {
            clear_found(&app);
            ask_without_exchange(&app, false);
            // a file chosen to be checked is not a place to save to
            if cfg!(target_os = "android") { app.set_transfer_path(SharedString::new()); }
        }
    });
    #[cfg(not(target_os = "android"))]
    {
        let weak = app.as_weak();
        app.on_choose_transfer_source(move || {
            let Some(app) = weak.upgrade() else { return };
            if !open(&app) || app.get_sheet_busy() { return; }
            app.set_sheet_error(SharedString::new());
            app.set_security_note(SharedString::new());
            clear_found(&app);
            if let Some(dir) = crate::export::fixed_folder() {
                return source_chosen(&app, crate::export::Choice::Path(dir.join(NAME)));
            }
            if crate::export::ON_MAIN_THREAD {
                return source_chosen(&app, crate::export::Choice::Unavailable);
            }
            app.set_sheet_busy(true);
            spawn(&app, || crate::export::choose_existing(&["gst"], "GrinSight"), source_chosen);
        });
    }
    let weak = app.as_weak();
    app.on_check_transfer_file(move |password, path| {
        let Some(app) = weak.upgrade() else { return };
        if !open(&app) || app.get_sheet_busy() { return; }
        app.set_security_note(SharedString::new());
        app.set_sheet_error(SharedString::new());
        clear_found(&app);
        let Some(client) = client() else { return app.set_sheet_error(say(&CallError::Gone).into()) };
        let password = Zeroizing::new(password.to_string());
        let path = path.trim().trim_matches('"').to_string();
        app.set_sheet_busy(true);
        spawn(&app, move || verify(&client, &path, &password), move |app, result| {
            if !open(app) { return; }
            app.set_sheet_busy(false);
            let found = result.and_then(|(reply, own)| {
                let (lines, other) = found_lines(&reply, &own).ok_or_else(|| check_refusal(&CallError::Gone))?;
                // only a copy known to be of this wallet counts as its checked copy
                let made = reply.get("created").and_then(Value::as_u64).filter(|_| !other && !own.is_empty());
                Ok::<_, String>((lines, other, made))
            });
            match found {
                Ok((lines, other, made)) => {
                    app.set_transfer_found(model(lines.into_iter().map(SharedString::from).collect::<Vec<_>>()));
                    app.set_transfer_found_other(other);
                    if let Some(made) = made {
                        crate::profile_settings::copy_checked_now(app, made);
                    }
                }
                Err(note) => app.set_sheet_error(note.into()),
            }
        });
    });
    let weak = app.as_weak();
    app.on_save_transfer_file(move |old, first, second, path| {
        let Some(app) = weak.upgrade() else { return };
        if !open(&app) || app.get_sheet_busy() { return; }
        app.set_security_note(SharedString::new());
        app.set_sheet_error(SharedString::new());
        if let Err(note) = validate(&old, &first, &second) {
            return app.set_sheet_error(note.into());
        }
        let Some(client) = client() else { return app.set_sheet_error(say(&CallError::Gone).into()) };
        #[cfg(not(target_os = "android"))]
        let target = PathBuf::from(path.as_str());
        #[cfg(target_os = "android")]
        let Some(target) = crate::export_android::private_files().filter(|_| path.is_empty()) else {
            return app.set_sheet_error(write_note().into());
        };
        let wallet = Zeroizing::new(old.to_string());
        let first = Zeroizing::new(first.to_string());
        let second = Zeroizing::new(second.to_string());
        let without_exchange = app.get_transfer_exchange_unread() && app.get_transfer_without_exchange();
        app.set_sheet_busy(true);
        spawn(&app, move || save(&client, target, &wallet, &first, &second, without_exchange), |app, result| {
            if !open(app) { return; }
            match result {
                Err(denied) => {
                    if denied.exchange_unread { ask_without_exchange(app, true); }
                    app.set_sheet_error(denied.note.into());
                }
                #[cfg(not(target_os = "android"))]
                Ok(()) => success(app),
                #[cfg(target_os = "android")]
                Ok(dir) => {
                    if crate::export_android::request_transfer(&dir.path().join(NAME)) {
                        FILE_GIVEN.set(Some(FileGiven::Transfer));
                        return;
                    }
                    app.set_sheet_error(write_note().into());
                }
            }
            app.set_sheet_busy(false);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A good check says whose copy it is and what is in it; a reply
    /// without its numbers is not shown as a good one; refusals are the
    /// window's own words, never the host's.
    #[test]
    fn a_checked_copy_is_told_in_the_windows_words() {
        let mine = own_address(&json!({"address": "ab12", "slatepack": "grin1own"})).unwrap_or_default();
        let bare = json!({"created": 1, "address": "ab12", "contacts": 0, "messages": 0, "groups": 0, "payments": 0});
        assert_eq!(found_lines(&bare, &mine).map(|(_, other)| other), Some(false), "a copy of this wallet is its own");
        let reply = json!({"bytes": 5000, "version": "0.5.5", "network": "test", "created": 1_800_000_000u64,
            "address": "tgrin1own", "messenger": true, "contacts": 3, "messages": 12, "groups": 1, "payments": 5, "kept": 0, "automatic": 0});
        let (own, other) = (found_lines(&reply, "tgrin1own").unwrap_or_default(), found_lines(&reply, "tgrin1else").unwrap_or_default());
        assert_eq!((own.0.len(), own.1, other.1), (4, false, true));
        assert!(own.0.first().is_some_and(|line| line.contains("this wallet")) && other.0.first().is_some_and(|line| line.contains("another wallet")));
        assert!(own.0.get(2).is_some_and(|line| line == "Contacts: 3 · messages: 12 · payments: 5 · groups: 1"));
        assert!(own.0.iter().all(|line| !line.contains("tgrin1")), "the address is compared, not shown");
        // what changed since: nothing is claimed without the counts, or for another wallet
        let with = |since: Value, own: &str| {
            let mut full = reply.clone();
            if let Some(fields) = full.as_object_mut() { fields.insert("since".into(), since); }
            found_lines(&full, own).unwrap_or_default().0
        };
        let same = json!({"contacts":0,"messages":0,"payments":0,"groups":0,"edited":0,"removed":0,"messenger":false});
        assert!(with(same.clone(), "tgrin1own").get(3).is_some_and(|line| line.contains("have not changed")));
        let mut grown = same.clone();
        if let Some(fields) = grown.as_object_mut() { fields.insert("contacts".into(), json!(1)); fields.insert("messages".into(), json!(2)); }
        let told = with(grown.clone(), "tgrin1own");
        assert!(told.get(3).is_some_and(|line| line == "New since the copy: contacts 1 · messages 2 · payments 0 · groups 0"));
        assert!(told.len() == 6 && told.get(4).is_some_and(|line| line.contains("Save a new copy")));
        assert_eq!((with(grown, "tgrin1else").len(), with(Value::Null, "tgrin1own").len(), with(json!({"contacts":1}), "tgrin1own").len()), (4, 4, 4));
        let mut key = same;
        if let Some(fields) = key.as_object_mut() { fields.insert("messenger".into(), json!(true)); fields.insert("removed".into(), json!(1)); }
        assert_eq!(with(key, "tgrin1own").len(), 7);
        let mut receiving = json!({"contacts":0,"messages":0,"payments":0,"groups":0,"edited":0,"removed":0,"messenger":false});
        if let Some(fields) = receiving.as_object_mut() { fields.insert("receiving".into(), json!(true)); }
        let told = with(receiving, "tgrin1own");
        assert!(told.len() == 6 && told.get(3).is_some_and(|line| line.contains("automatic receiving")));
        // without this wallet's address the owner is not named
        assert_eq!(found_lines(&reply, "").map(|found| found.1), Some(false));
        for missing in ["created", "address", "contacts", "payments"] {
            let mut cut = reply.clone();
            if let Some(fields) = cut.as_object_mut() { fields.remove(missing); }
            assert!(found_lines(&cut, "tgrin1own").is_none(), "{missing}");
        }
        let said = |name: &str| check_refusal(&CallError::Rpc { code: -32056, name: name.into(), message: "C:\\secret\\path do-not-echo".into() });
        let known = ["transfer_path", "transfer_read", "transfer_not_a_file", "transfer_format", "transfer_other_network",
            "transfer_password", "transfer_damaged", "transfer_password_or_damaged", "transfer_contents", "locked"];
        let mut words: Vec<String> = known.iter().map(|name| said(name)).collect();
        assert!(words.iter().all(|line| !line.contains("do-not-echo") && line.ends_with('.')));
        words.sort();
        words.dedup();
        assert_eq!(words.len(), known.len(), "every refusal has words of its own");
        assert_eq!(said("something_new"), "The file could not be checked.");
    }

    /// What a restore from the words and a file says.
    #[test]
    fn a_restore_from_a_copy_is_told_in_the_windows_words() {
        let error = |name: &str| CallError::Rpc { code: -32056, name: name.into(), message: "C:\\secret do-not-echo".into() };
        assert!(restore_refusal(&error("transfer_other_wallet")).contains("another wallet"));
        assert_eq!(restore_refusal(&error("transfer_damaged")), check_refusal(&error("transfer_damaged")));
        assert_eq!(restore_refusal(&error("profile_exists")), say(&error("profile_exists")));
        let mut reply = json!({"contacts":2,"messages":5,"payments":3,"groups":1,"unsent":0,"automatic_left":0});
        assert!(restored_line(&reply).is_some_and(|line| line.contains("contacts 2 · messages 5 · payments 3 · groups 1") && !line.contains("not been sent")));
        if let Some(fields) = reply.as_object_mut() { fields.insert("unsent".into(), json!(4)); }
        assert!(restored_line(&reply).is_some_and(|line| line.contains("not been sent: 4")));
        assert!(restored_line(&json!({})).is_none());
        assert!(!keep_settings(&json!({"window":["tor=off","direct=on","welcome=x"]}), Some(PathBuf::from("p"))), "nothing of the network");
        assert!(!keep_settings(&json!({"window":["lang=ru"]}), None) && !keep_settings(&json!({}), Some(PathBuf::from("p"))));
        assert!(keep_settings(&json!({"window":["tor=off","lang=ru"]}), Some(PathBuf::from("p"))));
    }

    /// The line about the last checked copy.
    #[test]
    fn the_last_checked_copy_is_told_with_its_age() {
        let made: u64 = 1_800_000_000;
        assert!(crate::copy_note(0, made).contains("No copy"));
        assert!(crate::copy_note(made, made.saturating_add(3600)).ends_with("today."));
        assert!(crate::copy_note(made, made.saturating_add(3_456_000)).ends_with("40 days ago."));
        // a clock behind the copy does not make a negative age
        assert!(crate::copy_note(made, made.saturating_sub(5)).ends_with("today."));
    }

    #[test]
    #[cfg(not(target_os = "android"))]
    #[ignore = "requires a locally compiled isolated test host"]
    fn transfer_file_with_test_host_and_trace() -> Result<(), Box<dyn std::error::Error>> {
        // Give both processes fresh log sinks without changing the environment
        // of the parent test process or looking at any existing log directory.
        let program = std::env::var_os("GRINSIGHT_TEST_HOST").ok_or("missing isolated host")?;
        let temp = tempfile::tempdir()?;
        if std::env::var_os("GS_TRANSFER_TEST_TRACE").is_none() {
            let result = std::process::Command::new(std::env::current_exe()?)
                .args(["--ignored", "transfer_file_with_test_host_and_trace", "--test-threads=1"])
                .env("GS_TRANSFER_TEST_TRACE", "1")
                .env("GRINSIGHT_LOG", "ui=trace,host=trace")
                .env("GRINSIGHT_LOG_DIR", temp.path())
                .status()?;
            assert!(result.success());
            return Ok(());
        }
        let exe = temp.path().join(std::path::Path::new(&program).file_name().ok_or("host")?);
        std::fs::copy(&program, &exe)?;
        let args = ["--profile".to_owned(), temp.path().join("profile").display().to_string(),
            "--guard-dir".to_owned(), temp.path().join("guard").display().to_string()];
        let host = Host::spawn(&exe, &args, Box::new(|_| {}))?;
        let client = host.client();
        let owner = "isolated owner fixture";
        let password = "separate transfer fixture";
        let mut profile = client.call_secret("host.profile.create", json!({"network":"test"}),
            "password", owner, SLOW).map_err(|_| "create")?;
        let Some(Value::String(words)) = profile.get_mut("mnemonic").map(Value::take) else {
            return Err("missing test words".into());
        };
        let words = Zeroizing::new(words);
        client.call_secret("host.unlock", json!({}), "password", owner, SLOW).map_err(|_| "unlock")?;
        client.call("paycore.identity.create", json!({}), SLOW).map_err(|_| "identity")?;
        let name = "trace-canary.gst";
        let destination = temp.path().join(name);
        save(&client, destination.clone(), owner, password, password, false).map_err(|denied| denied.note)?;
        let file = std::fs::read(&destination)?;
        assert!(file.starts_with(b"GrinSight-Move-1\x01\x02"));
        assert!(save(&client, destination.clone(), owner, password, password, false).is_err());
        assert!(std::fs::read(destination)? == file);
        let folder = std::env::var_os("GRINSIGHT_LOG_DIR").ok_or("no trace folder")?;
        let mut checked = 0;
        for entry in std::fs::read_dir(folder)? {
            let log = std::fs::read_to_string(entry?.path())?;
            assert!(log.contains("host.profile.export_transfer ok"));
            assert!(log.contains("host.profile.export_transfer refused"));
            for marker in [owner, password, words.as_str(), name] {
                assert!(!log.contains(marker));
            }
            checked += 1;
        }
        assert_eq!(checked, 2);
        Ok(())
    }

    #[test]
    fn transfer_file_passwords_keep_spaces_and_apply_both_limits() {
        let good = "a b c d e f ";
        assert!(validate("wallet", good, good).is_ok());
        assert!(validate("wallet", good, good.trim_end()).is_err());
        assert!(validate(good, good, good).is_err());
        assert!(validate("", good, good).is_err());
        let short = "я".repeat(11);
        assert!(validate("wallet", &short, &short).is_err());
        let exact = "я".repeat(256);
        assert!(validate("wallet", &exact, &exact).is_ok());
        let over = format!("{exact}!");
        assert!(validate("wallet", &over, &over).is_err());
    }

    #[test]
    fn transfer_file_only_accepts_a_bounded_size_and_public_diagnostics() {
        for bad in [json!({}), json!({"bytes":"123"}), json!({"bytes":OVERHEAD}),
                    json!({"bytes":LIMIT.saturating_add(1)})] {
            assert_eq!(confirmed(&bad), None);
        }
        assert_eq!(confirmed(&json!({"bytes":LIMIT})), Some(LIMIT));
        let payment = format!("payment:{},{}", "de".repeat(32), "ac".repeat(16));
        let board = format!("board:{}", "de".repeat(32));
        for reason in [payment.as_str(), board.as_str(), "exchange:order", "mail:queue"] {
            assert_eq!(detail("transfer_pending", reason), Some(reason));
        }
        assert_eq!(detail("transfer_limit", "wallet"), Some("wallet"));
        assert_eq!(detail("transfer_limit", "wallet:private"), None);
        assert_eq!(detail("transfer_pending", "password:abc"), None);
        assert_eq!(detail("transfer_pending", "payment:"), None);
        assert_eq!(detail("transfer_pending", "mail:private"), None);
        assert_eq!(detail("transfer_pending", "order:private"), None);
        assert_eq!(detail("transfer_pending", "order:42"), Some("order:42"));
        for name in ["transfer_pending", "transfer_limit", "transfer_invalid", "transfer_path", "transfer_write", "transfer_exchange_unreadable"] {
            let err = CallError::Rpc { name: name.into(), code: -32056, message: "mail:private\nlocal/path".into() };
            let text = refusal(&err);
            assert!(!text.is_empty() && !text.contains("private") && !text.contains("local/path"));
            // only this refusal opens the question about a file without the exchange
            assert_eq!(Denied::from(&err).exchange_unread, name == "transfer_exchange_unreadable");
        }
        assert_eq!(refusal(&CallError::Timeout), unconfirmed());
    }

    #[cfg(feature = "layout-audit")]
    #[test]
    fn a_phone_brings_the_page_back_with_the_chosen_file() -> Result<(), Box<dyn std::error::Error>> {
        crate::package01_tests::own_process!("live::transfer_file::tests::a_phone_brings_the_page_back_with_the_chosen_file");
        crate::keys_tests::window()?;
        let app = App::new()?;
        let root = tempfile::tempdir()?;
        crate::export_android::init(root.path().to_owned());
        let weak = app.as_weak();
        app.on_go_restore(move || if let Some(app) = weak.upgrade() { forget_copy(&app); app.set_page(3); });
        let copy = app.global::<crate::ui::CopyIn>();
        let folder = || -> Result<PathBuf, Box<dyn std::error::Error>> {
            let ask = std::fs::read_to_string(root.path().join("export-request"))?;
            let (name, mime) = ask.trim_end().split_once('\n').ok_or("request")?;
            assert!(name.len() == 16 && name.starts_with("gst-") && mime == "application/x-grinsight-transfer", "{ask}");
            for used in ["export-request", "export-content"] { std::fs::remove_file(root.path().join(used))?; }
            Ok(root.path().join(name))
        };
        // restoring: the page was closed while the owner chose, and comes back
        std::fs::create_dir(root.path().join("gst-killedrun001"))?;
        app.set_page(3);
        assert!(ask_copy(None) && !ask_copy(None), "one question at a time");
        assert!(!root.path().join("gst-killedrun001").exists(), "what a killed run left is gone");
        let first = folder()?;
        app.set_page(0);
        resume_copy(&app);
        assert_eq!(app.get_page(), 0, "nothing was chosen yet");
        std::fs::write(first.join(NAME), b"sealed")?;
        assert!(copy_picked("selected") && !copy_picked("selected"));
        app.set_busy(true);
        resume_copy(&app);
        assert_eq!(app.get_page(), 0, "not over an unlock under way");
        app.set_busy(false);
        resume_copy(&app);
        assert_eq!((app.get_page(), copy.get_open(), copy.get_path().as_str()), (3, true, first.join(NAME).to_str().unwrap_or_default()));
        forget_copy(&app);
        assert!(!first.exists(), "the copy is gone with the page");
        // a wrong file is said, a cancelled choice is not
        for (word, said) in [("failed", true), ("selected", true), ("cancelled", false)] {
            app.set_page(3);
            app.set_flow_error(SharedString::new());
            assert!(ask_copy(None));
            let left = folder()?;
            app.set_page(0);
            assert!(copy_picked(word));
            resume_copy(&app);
            assert_eq!((app.get_page(), copy.get_open(), copy.get_path().is_empty(), app.get_flow_error().is_empty()), (3, true, true, !said), "{word}");
            assert!(!left.exists(), "{word}");
        }
        // checking: only the wallet that asked gets its file, after it is unlocked
        let mine = root.path().join("mine");
        for (now, shown) in [("other", false), ("mine", true)] {
            app.set_page(1);
            app.set_sheet(SHEET);
            assert!(ask_copy(Some(mine.clone())));
            let chosen = folder()?;
            std::fs::write(chosen.join(NAME), b"sealed")?;
            app.set_page(0);
            app.set_sheet(0);
            assert!(copy_picked("selected"));
            resume_copy(&app);
            assert_eq!(app.get_sheet(), 0, "the wallet is still locked");
            with(|f| { f.testnet = Some(false); f.profile = Some(root.path().join(now)); });
            app.set_page(1);
            resume_copy(&app);
            assert_eq!((app.get_sheet() == SHEET && app.get_transfer_mode() == 1 && !app.get_transfer_path().is_empty(), chosen.exists()), (shown, shown), "{now}");
            app.set_sheet(0);
        }
        release_copy();
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn transfer_file_screen_guards_secrets_and_ignores_a_late_picker() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        wire(&app);
        app.set_page(1);
        app.set_sheet(SHEET);
        assert!(app.get_secret_on_screen());
        app.invoke_save_transfer_file("wallet".into(), "short".into(), "short".into(), "test.gst".into());
        assert!(!app.get_sheet_error().is_empty());
        assert!(!app.get_sheet_busy());
        chosen(&app, crate::export::Choice::Path(PathBuf::from("fixture")));
        assert_eq!(app.get_transfer_path().as_str(), "fixture.gst");
        ask_without_exchange(&app, true);
        app.set_transfer_without_exchange(true);
        app.invoke_transfer_mode_changed();
        assert!(!app.get_transfer_exchange_unread() && !app.get_transfer_without_exchange(), "a word given once is not kept");
        app.set_sheet(0);
        app.set_transfer_path(SharedString::new());
        chosen(&app, crate::export::Choice::Path(PathBuf::from("late.gst")));
        assert!(app.get_transfer_path().is_empty());
        Ok(())
    }
}
