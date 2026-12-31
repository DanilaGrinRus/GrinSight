//! The recovery words at the first "Receive". The host refuses to take money
//! until three of them have come back (ADR-079); the window only leads there.
use super::wallet_open::{take_mnemonic, three_of};
use super::*;
use crate::ui::WordsFirst;

/// How many words there are to choose from for each number.
const CHOICE: usize = 6;

/// What is kept from the password to the third word, and no longer.
#[derive(Default)]
struct Asked {
    phrase: Zeroizing<String>,
    password: Zeroizing<String>,
    ask: [usize; 3],
}

thread_local! {
    static ASKED: RefCell<Asked> = RefCell::default();
    /// Written down in this session: a reading begun before that says "due"
    /// once more, and is not believed.
    static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Counts what was forgotten: an answer asked for before that comes to
    /// nobody, also when the sheet has been opened again.
    static TURN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The wallet made here and not asked about its words yet.
    static MADE: RefCell<Option<Made>> = const { RefCell::new(None) };
}

struct Made {
    /// Its folder: no other wallet is asked in its place.
    profile: Option<std::path::PathBuf>,
    /// What it was made with, until the owner has answered: it is not typed
    /// twice in a minute. Gone with any opening that did not work.
    password: Option<Zeroizing<String>>,
}

fn drop_password() {
    MADE.with(|made| if let Some(made) = made.borrow_mut().as_mut() { made.password = None; });
}

/// A wallet did not open: no password waits for the next one.
pub(super) fn not_opened() { drop_password(); }

/// Whether the open wallet, which stands in `profile`, is the one just made.
fn just_made(profile: Option<&std::path::PathBuf>) -> bool {
    MADE.with(|made| made.borrow().as_ref().is_some_and(|made| made.profile.as_ref() == profile))
}

/// A wallet was made here and opens next.
pub(super) fn made(profile: Option<std::path::PathBuf>, password: &str) {
    MADE.with(|made| *made.borrow_mut() = Some(Made { profile, password: Some(Zeroizing::new(password.to_owned())) }));
}

/// The answer to the question of a new wallet.
fn answer(app: &App, yes: bool) {
    let window = app.global::<WordsFirst>();
    let password = MADE.with(|made| made.borrow_mut().take()).and_then(|made| made.password);
    if !window.get_question() { return; }
    window.set_question(false);
    if !yes { return; }
    window.set_asked(true);
    if let Some(password) = password { show(app, &password); }
}

/// `due` as the wallet says it. Once it is over, nothing of the words stays.
pub(super) fn apply(app: &App, due: bool) {
    let window = app.global::<WordsFirst>();
    let mine = just_made(with(|f| f.profile.clone()).as_ref());
    if !mine {
        // another wallet is open: the password is not its
        drop_password();
    } else if !due {
        MADE.with(|made| *made.borrow_mut() = None);
    }
    if window.get_due() == due || (due && DONE.get()) { return; }
    window.set_due(due);
    window.set_question(due && mine);
    if !due {
        DONE.set(true);
        forget(app);
    }
}

/// The wallet is closed. The next one opened is asked anew.
pub(super) fn locked(app: &App) {
    let window = app.global::<WordsFirst>();
    // asked and not answered: not asked again. Another wallet made a moment ago
    // may be the reason this one closes: then its question waits.
    if window.get_question() { MADE.with(|made| *made.borrow_mut() = None); }
    if just_made(with(|f| f.profile.clone()).as_ref()) { drop_password(); }
    window.set_question(false);
    window.set_due(false);
    DONE.set(false);
    forget(app);
}

pub(super) fn forget(app: &App) {
    ASKED.with(|asked| *asked.borrow_mut() = Asked::default());
    TURN.set(TURN.get().wrapping_add(1));
    let window = app.global::<WordsFirst>();
    window.set_words(model(Vec::new()));
    window.set_line(SharedString::new());
    window.set_choice(model(Vec::new()));
    window.set_error(SharedString::new());
    window.set_busy(false);
    window.set_found(0);
    window.set_step(0);
}

/// The right word and others of the same phrase, in no telling order.
fn choice(phrase: &str, number: usize, pick: impl Fn(usize) -> usize) -> Vec<String> {
    let words: Vec<&str> = phrase.split_whitespace().collect();
    let Some(right) = number.checked_sub(1).and_then(|at| words.get(at)) else { return Vec::new() };
    let mut others: Vec<&str> = words.iter().copied().filter(|word| word != right).collect();
    others.sort_unstable();
    others.dedup();
    let mut out = vec![(*right).to_owned()];
    while out.len() < CHOICE && !others.is_empty() {
        out.push(others.swap_remove(pick(others.len()).min(others.len().saturating_sub(1))).to_owned());
    }
    // the place says nothing: the list is in the order of the alphabet
    out.sort_unstable();
    out
}

/// Not a secret, as in `three_of`: it only makes the owner look at the paper.
fn random(below: usize) -> usize {
    use std::hash::{BuildHasher, Hasher};
    let hash = std::collections::hash_map::RandomState::new().build_hasher().finish();
    u64::try_from(below).ok().and_then(|below| hash.checked_rem(below)).and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
}

fn ask(app: &App) {
    let window = app.global::<WordsFirst>();
    let found = usize::try_from(window.get_found()).unwrap_or(0);
    let (number, words) = ASKED.with(|asked| {
        let asked = asked.borrow();
        let number = asked.ask.get(found).copied().unwrap_or(0);
        (number, choice(&asked.phrase, number, random))
    });
    window.set_number(i32::try_from(number).unwrap_or(0));
    window.set_choice(model(words.into_iter().map(SharedString::from).collect()));
}

fn show(app: &App, password: &str) {
    let window = app.global::<WordsFirst>();
    if window.get_busy() || window.get_step() != 0 || password.is_empty() { return; }
    let Some(client) = client() else { return };
    let password = Zeroizing::new(password.to_owned());
    window.set_error(SharedString::new());
    window.set_busy(true);
    let turn = TURN.get();
    spawn(app, move || {
        let answer = client.call_secret("host.profile.resume_backup", json!({}), "password", &password, SLOW)?;
        Ok::<_, CallError>((take_mnemonic(answer), password))
    }, move |app, answer| {
        // closed or locked meanwhile: the words come to nobody
        if TURN.get() != turn { return; }
        let window = app.global::<WordsFirst>();
        window.set_busy(false);
        if app.get_sheet() != 4 || app.get_page() == 0 || !window.get_due() { return; }
        match answer {
            Ok((phrase, password)) => begin(app, phrase, password),
            // written down in another way since: the wallet is asked again
            Err(CallError::Rpc { name, .. }) if name == "backup_not_pending" => apply(app, false),
            Err(error) => window.set_error(say(&error).into()),
        }
    });
}

fn begin(app: &App, phrase: Zeroizing<String>, password: Zeroizing<String>) {
    let window = app.global::<WordsFirst>();
    let count = phrase.split_whitespace().count();
    if !crate::words::whole(count) {
        return window.set_error(tr("The wallet sent no words", "Кошелёк не прислал слова").into());
    }
    let ask = three_of(count);
    ASKED.with(|asked| *asked.borrow_mut() = Asked { phrase, password, ask });
    words(app);
}

fn words(app: &App) {
    let window = app.global::<WordsFirst>();
    let words: Vec<SharedString> = ASKED.with(|asked| asked.borrow().phrase.split_whitespace().map(SharedString::from).collect());
    if words.is_empty() { return window.set_step(0); }
    window.set_line(words.iter().map(SharedString::as_str).collect::<Vec<_>>().join(" ").into());
    window.set_words(model(words));
    window.set_choice(model(Vec::new()));
    window.set_error(SharedString::new());
    window.set_found(0);
    window.set_step(1);
}

fn written(app: &App) {
    let window = app.global::<WordsFirst>();
    if window.get_step() != 1 { return; }
    window.set_words(model(Vec::new()));
    window.set_line(SharedString::new());
    window.set_error(SharedString::new());
    window.set_found(0);
    ask(app);
    window.set_step(2);
}

fn touch(app: &App, word: &str) {
    let window = app.global::<WordsFirst>();
    if window.get_step() != 2 || window.get_busy() { return; }
    let found = usize::try_from(window.get_found()).unwrap_or(0);
    let right = ASKED.with(|asked| {
        let asked = asked.borrow();
        asked.ask.get(found).and_then(|n| n.checked_sub(1)).and_then(|at| asked.phrase.as_str().split_whitespace().nth(at)) == Some(word)
    });
    if !right {
        // Trying them one after another leads nowhere: other words are asked for
        let number = window.get_number();
        ASKED.with(|asked| {
            let mut asked = asked.borrow_mut();
            asked.ask = three_of(asked.phrase.split_whitespace().count());
        });
        window.set_found(0);
        ask(app);
        return window.set_error(fill(tr("Word No. {} is another one. Look at your copy, or at the words again.",
            "Слово № {} другое. Посмотрите в запись или на слова ещё раз."), &[&number.to_string()]).into());
    }
    window.set_error(SharedString::new());
    let found = found.saturating_add(1);
    window.set_found(i32::try_from(found).unwrap_or(0));
    if found < 3 { return ask(app); }
    let Some(client) = client() else { return };
    let (password, said) = ASKED.with(|asked| {
        let asked = asked.borrow();
        let all: Vec<&str> = asked.phrase.as_str().split_whitespace().collect();
        let said = asked.ask.iter().filter_map(|n| Some(format!("{n} {}", all.get(n.checked_sub(1)?)?))).collect::<Vec<_>>().join(" ");
        (asked.password.clone(), Zeroizing::new(said))
    });
    window.set_choice(model(Vec::new()));
    window.set_busy(true);
    let turn = TURN.get();
    spawn(app, move || client.call_secrets("host.profile.complete_backup", json!({}), &[("password", &password), ("words", &said)], SLOW),
        move |app, answer| {
            let window = app.global::<WordsFirst>();
            if TURN.get() == turn { window.set_busy(false); }
            match answer {
                Ok(_) => {
                    // The sheet stays, and is "Receive" now
                    apply(app, false);
                    read_wallet(app, true);
                }
                Err(error) if TURN.get() == turn => {
                    window.set_error(say(&error).into());
                    window.set_found(0);
                    if window.get_step() == 2 { ask(app); }
                }
                Err(_) => {}
            }
        });
}

pub(super) fn wire(app: &App) {
    let window = app.global::<WordsFirst>();
    let weak = app.as_weak();
    window.on_show(move |password| { if let Some(app) = weak.upgrade() { show(&app, &password); } });
    let weak = app.as_weak();
    window.on_written(move || { if let Some(app) = weak.upgrade() { written(&app); } });
    let weak = app.as_weak();
    window.on_again(move || { if let Some(app) = weak.upgrade() { if !app.global::<WordsFirst>().get_busy() { words(&app); } } });
    let weak = app.as_weak();
    window.on_touch(move |word| { if let Some(app) = weak.upgrade() { touch(&app, &word); } });
    let weak = app.as_weak();
    window.on_answer(move |yes| { if let Some(app) = weak.upgrade() { answer(&app, yes); } });
    let weak = app.as_weak();
    window.on_forget(move || { if let Some(app) = weak.upgrade() { forget(&app); } });
    let weak = app.as_weak();
    window.on_copy(move || {
        let Some(app) = weak.upgrade() else { return false };
        app.set_words_line(app.global::<WordsFirst>().get_line());
        let copied = app.invoke_copy_words();
        app.set_words_line(SharedString::new());
        copied
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHRASE: &str = "legal winner thank year wave sausage worth useful legal winner thank yellow";

    #[test]
    fn the_right_word_is_among_six_different_ones_and_its_place_tells_nothing() {
        for number in 1..=12 {
            let words = choice(PHRASE, number, |n| n.saturating_sub(1));
            assert_eq!(words.len(), CHOICE, "{number}");
            let mut sorted = words.clone();
            sorted.dedup();
            assert!(sorted == words && words.is_sorted());
            assert!(words.iter().any(|w| Some(w.as_str()) == PHRASE.split_whitespace().nth(number - 1)));
        }
        assert!(choice(PHRASE, 0, |_| 0).is_empty() && choice(PHRASE, 13, |_| 0).is_empty() && choice("", 1, |_| 0).is_empty());
    }

    #[test]
    fn a_wallet_just_made_is_asked_once_and_no_other_in_its_place() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        wire(&app);
        let window = app.global::<WordsFirst>();
        let stand = |name: &str| with(|f| f.profile = Some(name.into()));
        // (waits to be asked, the password is still kept)
        let kept = || MADE.with(|made| (made.borrow().is_some(), made.borrow().as_ref().is_some_and(|made| made.password.is_some())));
        // an older wallet with words still to write is not asked
        stand("a");
        apply(&app, true);
        assert!(!window.get_question());
        // another one is made from inside: this one closes, the new one is asked
        made(Some("b".into()), "pw");
        locked(&app);
        assert!(!window.get_question() && kept() == (true, true));
        stand("b");
        apply(&app, true);
        assert!(window.get_question());
        window.invoke_answer(false);
        assert!(!window.get_question() && !window.get_asked() && kept() == (false, false) && window.get_due());
        locked(&app);
        apply(&app, true);
        assert!(!window.get_question(), "asked once");
        // yes leads to the words
        locked(&app);
        made(Some("b".into()), "pw");
        apply(&app, true);
        window.invoke_answer(true);
        assert!(!window.get_question() && window.get_asked() && kept() == (false, false));
        // locked with the question open: nothing of it stays
        locked(&app);
        made(Some("b".into()), "pw");
        apply(&app, true);
        locked(&app);
        assert!(!window.get_question() && kept() == (false, false));
        // the new one did not open and the old one is back: it is not asked,
        // whether its own words are written down or not, and gets no password
        for due in [true, false] {
            made(Some("b".into()), "pw");
            stand("a");
            apply(&app, due);
            assert!(!window.get_question() && kept() == (true, false), "{due}");
            locked(&app);
        }
        // the new one opens later, by its password: then it is asked
        stand("b");
        apply(&app, true);
        assert!(window.get_question());
        locked(&app);
        // an opening that failed or was called off keeps no password
        made(Some("b".into()), "pw");
        not_opened();
        assert_eq!(kept(), (true, false));
        made(Some("b".into()), "pw");
        locked(&app);
        assert_eq!(kept(), (true, false));
        // nothing to write down: nothing to ask
        apply(&app, false);
        assert!(!window.get_question() && kept() == (false, false));
        with(|f| f.profile = None);
        Ok(())
    }

    #[test]
    fn the_words_are_shown_touched_and_forgotten() -> Result<(), Box<dyn std::error::Error>> {
        crate::keys_tests::window()?;
        let app = App::new()?;
        wire(&app);
        let window = app.global::<WordsFirst>();
        apply(&app, true);
        begin(&app, Zeroizing::new("two words".into()), Zeroizing::new("pw".into()));
        assert!(window.get_step() == 0 && !window.get_error().is_empty(), "a phrase that is not whole is not shown");
        begin(&app, Zeroizing::new(PHRASE.into()), Zeroizing::new("pw".into()));
        assert_eq!((window.get_step(), window.get_words().iter().count(), window.get_line().as_str()), (1, 12, PHRASE));
        window.invoke_written();
        assert_eq!((window.get_step(), window.get_words().iter().count(), window.get_line().as_str()), (2, 0, ""), "the words leave with their step");
        let right = |n: i32| PHRASE.split_whitespace().nth(usize::try_from(n - 1).unwrap_or(0)).unwrap_or_default().to_owned();
        window.invoke_touch(right(window.get_number()).into());
        assert_eq!(window.get_found(), 1);
        window.invoke_touch("another".into());
        assert!(window.get_found() == 0 && !window.get_error().is_empty(), "a wrong one begins anew");
        assert!(window.get_choice().iter().any(|word| word == right(window.get_number())));
        let first = window.get_number();
        window.invoke_touch(right(first).into());
        assert!(window.get_found() == 1 && window.get_error().is_empty() && window.get_number() > first, "in the order of the paper");
        window.invoke_again();
        assert_eq!((window.get_step(), window.get_found()), (1, 0));
        apply(&app, false);
        apply(&app, true);
        assert!(!window.get_due(), "an older reading does not close it again");
        assert_eq!((window.get_step(), window.get_words().iter().count()), (0, 0));
        assert!(ASKED.with(|asked| asked.borrow().phrase.is_empty() && asked.borrow().password.is_empty()));
        locked(&app);
        apply(&app, true);
        assert!(window.get_due(), "another wallet is asked anew");
        Ok(())
    }
}
