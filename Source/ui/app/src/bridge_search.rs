//! Which bridges a search for a working Tor tries, and in what order. Shared
//! by the Slint window and the SwiftUI one (`apple/core-ffi`), like `tor.rs`.
//!
//! The bridges come from the Tor Project's service, which the wallet asks by
//! itself, and from the lists built into the wallet. What answered here before
//! is tried first. Two files beside the caches of the check hold what is
//! known; they are hints only and a damaged one is as good as none.
use crate::tor::{self, Mode};
use fly_ui_rules::bridges::{rounds, Kind, Memory, Stock};
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

const STOCK: &str = "bridges-auto.txt";
/// WebTunnel lines only, as versions up to 0.6.7 kept them.
const EARLIER: &str = "webtunnel-auto.txt";
const MEMORY: &str = "bridges-seen.txt";
const LIMIT: u64 = 256 * 1024;
/// Bridges asked for longer ago than this are asked for again when there is a
/// chance. They are still tried until then.
const FRESH: u64 = 3 * 24 * 3600;

/// Where the bridge lines of one attempt come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The choice saved or typed by the owner, or the built-in list.
    Saved,
    /// This recipe, chosen by the search.
    Pool(Arc<str>),
    /// The service is asked first, and its WebTunnel bridges are tried.
    Ask,
}

/// What a search knows when it begins, and what it has tried since.
#[derive(Default)]
pub(crate) struct Search {
    stock: Stock,
    memory: Memory,
    fresh: bool,
    asked: bool,
    renewed: bool,
    tried: Vec<Arc<str>>,
    /// The bridges of the saved route, which has an attempt of its own.
    aside: Option<Arc<str>>,
}

pub(crate) fn now() -> u64 { crate::clock::wall().duration_since(UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(0) }

fn text(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT { return None; }
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(LIMIT).read_to_string(&mut text).ok()?;
    Some(text)
}

/// The Tor Project writes its meek bridge without the fingerprint, and this Tor
/// wants one for every bridge. It is one bridge for all, and its own is known.
fn named(line: &str) -> Option<String> {
    let rest = line.strip_prefix("meek_lite 192.0.2.20:80 ")?;
    rest.starts_with("url=").then(|| format!("meek_lite 192.0.2.20:80 {MEEK} {rest}"))
}

const MEEK: &str = "255EE68D31F265C768A43907EB00449D674F0FD2";

/// Without lines a bridge program would refuse: one of them spoils a whole recipe.
fn sound(mut stock: Stock) -> Stock {
    for (kind, lines) in &mut stock.ways {
        for line in lines.iter_mut() { if let Some(whole) = named(line) { *line = whole; } } lines.retain(|line| tor::check_own(line, mode(*kind)).is_ok()); }
    stock.ways.retain(|(_, lines)| !lines.is_empty());
    stock
}

/// The bridges kept in `folder`, and whether the service itself was asked for
/// them lately. A clock set back makes an answer from the future: it is old.
pub(crate) fn kept(folder: &Path) -> (Stock, bool) {
    [STOCK, EARLIER].into_iter().find_map(|name| {
        let stock = sound(Stock::read(&text(&folder.join(name))?));
        let fresh = stock.asked.is_some_and(|time| now().checked_sub(time).is_some_and(|age| age <= FRESH));
        (!stock.ways.is_empty()).then_some((stock, fresh))
    }).unwrap_or_default()
}

/// Every WebTunnel line the wallet ever got by itself and still has, for
/// telling them from those the owner brought. A route of 0.6.7 has no mark of
/// its own, and its bridges may be gone from the newer list.
pub(crate) fn own_webtunnel(folder: &Path) -> String {
    [STOCK, EARLIER].into_iter().filter_map(|name| text(&folder.join(name)))
        .flat_map(|text| sound(Stock::read(&text)).lines(Kind::WebTunnel).to_vec()).collect::<Vec<_>>().join("\n")
}

fn memory(folder: &Path) -> Memory { text(&folder.join(MEMORY)).map(|text| Memory::read(&text)).unwrap_or_default() }

/// Keeps what the service gave, with the earlier bridges that answered here.
/// `elsewhere`: it was asked through Tor without a country.
pub(crate) fn keep(folder: &Path, given: &str, elsewhere: bool, write: impl Fn(&Path, &[u8]) -> io::Result<()>) -> io::Result<Stock> {
    let given = sound(Stock::read(given));
    if given.ways.is_empty() { return Err(io::ErrorKind::InvalidData.into()); }
    let earlier = kept(folder).0;
    let stock = if given.site { earlier.with_public(&given) } else {
        let given = if elsewhere { given.from_elsewhere() } else { given };
        Stock { asked: Some(now()), ..given.with_good_of(&earlier, &memory(folder)) }
    };
    write(&folder.join(STOCK), stock.text().as_bytes())?;
    Ok(stock)
}

/// Whether the service should be asked again when Tor is up.
pub(crate) fn wants_more(folder: &Path) -> bool {
    let (stock, fresh) = kept(folder);
    !fresh || memory(folder).wants_more(&stock, now())
}

/// Writes down how the bridges of a recipe did.
pub(crate) fn note(folder: &Path, recipe: &str, worked: bool, write: impl Fn(&Path, &[u8]) -> io::Result<()>) {
    let lines: Vec<String> = tor::bridge_lines(recipe).map(str::to_owned).collect();
    if lines.is_empty() { return; }
    let mut memory = memory(folder);
    memory.note(&lines, worked, now());
    // a hint that was not saved is only a slower search next time
    let _ = write(&folder.join(MEMORY), memory.text().as_bytes());
}

fn mode(kind: Kind) -> Mode {
    match kind { Kind::WebTunnel => Mode::WebTunnel, Kind::Obfs4 => Mode::Obfs4, Kind::Snowflake => Mode::Snowflake, Kind::Meek => Mode::Meek }
}

/// The ways of one search in order. The route in use or saved goes first with
/// its own bridges; then come the bridges the search itself chose. The owner's
/// private lines are the only way when they are the chosen one: bare Tor and
/// other bridges never take their place.
pub(crate) fn plan(saved: Option<Mode>, blocked: bool, bridges_work: bool, search: &Search, allowed: impl Fn(Mode) -> bool) -> Vec<(Mode, Source)> {
    if saved == Some(Mode::Own) { return vec![(Mode::Own, Source::Saved)]; }
    let mut attempts = Vec::new();
    if !blocked && allowed(Mode::Direct) { attempts.push((Mode::Direct, Source::Saved)); }
    if !bridges_work { return attempts; }
    if let Some(mode) = saved.filter(|mode| *mode != Mode::Direct && allowed(*mode)) { attempts.push((mode, Source::Saved)); }
    attempts.extend(search.attempts(allowed));
    attempts
}

/// A Tor folder of the check, held as long as a probe works in it. Tor lets no
/// second process in, and a probe that was left ends a moment later than the
/// next one begins: each gets a folder of its own.
pub(crate) struct Claim(std::path::PathBuf);

static HELD: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

impl Claim {
    /// The usual folder of a way, or the first free one beside it.
    pub(crate) fn of(folder: &Path, way: &str) -> Claim {
        let mut held = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let named = |number: usize| if number == 0 { folder.join(way) } else { folder.join(format!("{way}-{}", number.saturating_add(1))) };
        let path = (0..=held.len()).map(named).find(|path| !held.contains(path)).unwrap_or_else(|| named(0));
        held.push(path.clone());
        Claim(path)
    }

    pub(crate) fn path(&self) -> &Path { &self.0 }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = held.iter().position(|path| *path == self.0) { held.swap_remove(at); }
    }
}

/// The saved bridges at `file` if the wallet found them itself. Versions up to
/// 0.6.7 left no word about that: theirs are told by the list they were kept in.
pub(crate) fn found(folder: &Path, file: &Path) -> Option<(Mode, String)> {
    tor::found_recipe(file).or_else(|| {
        let (mode, lines) = tor::load(file);
        let text = text(&folder.join(EARLIER))?;
        let earlier = Stock::read(&text);
        let lines: Vec<String> = tor::bridge_lines(&lines).map(str::to_owned).collect();
        (mode == Mode::WebTunnel && !lines.is_empty() && lines.iter().all(|line| earlier.lines(Kind::WebTunnel).contains(line)))
            .then(|| tor::found_text(mode, &lines).ok()).flatten().map(|recipe| (mode, recipe))
    })
}

/// The attempts left after an answer: `fresh` ones in place of those the search
/// chose before. The saved route keeps its side, first or last.
pub(crate) fn rejoin<T>(left: impl IntoIterator<Item = T>, saved: impl Fn(&T) -> bool, fresh: impl IntoIterator<Item = T>) -> std::collections::VecDeque<T> {
    let mut before = true;
    let (mut first, mut last) = (std::collections::VecDeque::new(), Vec::new());
    for one in left {
        if !saved(&one) { before = false; } else if before { first.push_back(one); } else { last.push(one); }
    }
    first.extend(fresh);
    first.extend(last);
    first
}

/// The best WebTunnel bridges of an answer, as the recipe tried at once.
pub(crate) fn first_webtunnel(stock: &Stock) -> Option<String> {
    let (_, lines) = rounds(stock, &Memory::default(), |_| Vec::new(), now()).into_iter().find(|(kind, _)| *kind == Kind::WebTunnel)?;
    tor::found_text(Mode::WebTunnel, &lines).ok()
}

impl Search {
    pub(crate) fn begin(folder: &Path) -> Search {
        let (stock, fresh) = kept(folder);
        Search { stock, fresh, memory: memory(folder), ..Search::default() }
    }

    /// The service has answered: what it gave takes part from now on.
    pub(crate) fn renew(&mut self, folder: &Path) {
        (self.stock, self.fresh) = kept(folder);
        (self.asked, self.renewed) = (true, true);
    }

    /// Whether the answer of the service is in the plan already.
    pub(crate) fn renewed(&self) -> bool { self.renewed }

    /// Remembered so that a new plan does not try the same bridges again.
    pub(crate) fn begun(&mut self, source: &Source, recipe: &Arc<str>) {
        if *source == Source::Ask { self.asked = true; }
        if !recipe.is_empty() { self.tried.push(recipe.clone()); }
    }

    /// The saved route is tried by itself: its bridges are not tried again.
    pub(crate) fn leave_out(&mut self, recipe: &str) { self.aside = Some(Arc::from(recipe)); }

    /// Whether nothing was begun yet but the first way.
    pub(crate) fn opening(&self) -> bool { self.tried.len() < 2 }

    /// The attempts still to be made through bridges, in order. `allowed` are
    /// the ways the owner left ticked.
    pub(crate) fn attempts(&self, allowed: impl Fn(Mode) -> bool) -> Vec<(Mode, Source)> {
        let time = now();
        let mut attempts: Vec<(Mode, Source)> = rounds(&self.stock, &self.memory, |kind| tor::built_in(kind.word()), time).into_iter()
            .filter_map(|(kind, lines)| Some((mode(kind), Arc::from(tor::found_text(mode(kind), &lines).ok()?))))
            .filter(|(mode, recipe)| allowed(*mode) && !self.already(recipe))
            .map(|(mode, recipe)| (mode, Source::Pool(recipe))).collect();
        // the answer brings bridges of every kind, so it is asked for early:
        // at once when nothing is kept, beside the first way otherwise
        if !self.asked && allowed(Mode::WebTunnel) && (!self.fresh || self.memory.wants_more(&self.stock, time)) {
            let place = usize::from(!self.stock.ways.is_empty()).min(attempts.len());
            attempts.insert(place, (Mode::WebTunnel, Source::Ask));
        }
        attempts
    }

    /// Whether every bridge of a recipe was tried in this search.
    fn already(&self, recipe: &str) -> bool {
        tor::bridge_lines(recipe).all(|line| self.tried.iter().chain(&self.aside).any(|tried| tor::bridge_lines(tried).any(|one| one == line)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEB: &str = "webtunnel 192.0.2.4:443 7DD62766BF2052432051D7B7E08A22F7E34A4543 url=https://a.example/x ver=0.0.1";
    const OBFS4: &str = "obfs4 192.0.2.55:38114 316E643333645F6D79216558614D3931657A5F5F cert=YXJl iat-mode=0";
    fn save(path: &Path, bytes: &[u8]) -> io::Result<()> { std::fs::write(path, bytes) }
    fn modes(attempts: &[(Mode, Source)]) -> Vec<Mode> { attempts.iter().map(|(mode, _)| *mode).collect() }

    #[test]
    fn with_nothing_kept_the_service_is_asked_at_once_and_built_in_bridges_follow() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let search = Search::begin(folder.path());
        let attempts = search.attempts(|_| true);
        assert_eq!(attempts.first(), Some(&(Mode::WebTunnel, Source::Ask)));
        assert_eq!(modes(&attempts).get(1..4), Some(&[Mode::Obfs4, Mode::Snowflake, Mode::Meek][..]));
        // every built-in bridge gets its turn
        let tried: usize = attempts.iter().map(|(_, source)| if let Source::Pool(recipe) = source { tor::bridge_lines(recipe).count() } else { 0 }).sum();
        assert_eq!(tried, ["obfs4", "snowflake", "meek"].iter().map(|kind| tor::built_in(kind).len()).sum::<usize>());
        // what the owner unticked is not tried, and nothing is asked for then
        assert_eq!(modes(&search.attempts(|mode| mode == Mode::Snowflake)), [Mode::Snowflake]);
        Ok(())
    }

    #[test]
    fn the_answer_of_the_service_changes_the_plan_and_nothing_is_tried_twice() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let mut search = Search::begin(folder.path());
        let first: Arc<str> = tor::found_text(Mode::WebTunnel, &[WEB.into()]).unwrap_or_default().into();
        keep(folder.path(), &format!("country=by\nway=snowflake\nsnowflake 192.0.2.3:80 2B280B23E1107BB62ABFC40DDCC8824814F80A72 url=https://b.example/\nway=webtunnel\n{WEB}\nway=obfs4\n{OBFS4}\n"), false, save)?;
        search.begun(&Source::Ask, &first);
        search.renew(folder.path());
        let attempts = search.attempts(|_| true);
        assert_eq!(attempts.first().map(|(mode, _)| *mode), Some(Mode::Snowflake), "the WebTunnel bridge is under way already");
        assert!(attempts.iter().all(|(_, source)| *source != Source::Ask), "asked once in a search");
        assert!(!attempts.iter().any(|(_, source)| matches!(source, Source::Pool(recipe) if recipe.contains(WEB))));
        // fresh and good: the next search asks nobody
        assert!(Search::begin(folder.path()).attempts(|_| true).iter().all(|(_, source)| *source != Source::Ask));
        assert!(!wants_more(folder.path()));
        Ok(())
    }

    /// The bridges a wallet of 0.6.7 runs on stay known as its own after the
    /// first new answer, or it would never look for others when they die.
    #[test]
    fn bridges_found_by_an_earlier_version_stay_known_as_the_wallets_own() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        std::fs::write(folder.path().join(EARLIER), format!("{WEB}\ncountry=ru\n"))?;
        let other = WEB.replace("a.example", "b.example").replace("7DD6", "8EE7");
        keep(folder.path(), &format!("way=webtunnel\n{other}\n"), false, save)?;
        assert_eq!(kept(folder.path()).0.lines(Kind::WebTunnel), [other.clone()]);
        let own = own_webtunnel(folder.path());
        assert!(own.lines().any(|line| line == WEB) && own.lines().any(|line| line == other));
        Ok(())
    }

    #[test]
    fn what_answered_is_first_next_time_and_stays_when_the_service_gives_others() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        keep(folder.path(), &format!("way=obfs4\n{OBFS4}\n"), false, save)?;
        note(folder.path(), &format!("# GrinSight: obfs4\n{OBFS4}\n"), true, save);
        let stock = keep(folder.path(), &format!("way=webtunnel\n{WEB}\n"), false, save)?;
        assert_eq!(stock.lines(Kind::Obfs4), [OBFS4]);
        let last = Search::begin(folder.path()).attempts(|mode| mode == Mode::Obfs4);
        assert!(matches!(last.first(), Some((_, Source::Pool(recipe))) if tor::bridge_lines(recipe).next() == Some(OBFS4)));
        // an answer without a bridge leaves what is kept
        assert!(keep(folder.path(), "country=ru\n", false, save).is_err());
        assert_eq!(kept(folder.path()).0, stock);
        Ok(())
    }

    #[test]
    fn the_public_list_adds_to_the_reserve_and_takes_nothing_from_it() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        const PUBLIC: &str = "obfs4 192.0.2.77:443 AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA cert=y iat-mode=0";
        let own = keep(folder.path(), &format!("country=ru\nway=webtunnel\n{WEB}\nway=obfs4\n{OBFS4}\n"), false, save)?;
        // days later: Tor and the service are blocked, and only the site answers
        let old = Stock { asked: own.asked.map(|time| time.saturating_sub(FRESH + 1)), ..own.clone() };
        save(&folder.path().join(STOCK), old.text().as_bytes())?;
        assert!(wants_more(folder.path()));
        let meek = "meek_lite 192.0.2.20:80 url=https://c.example front=d.example";
        let stock = keep(folder.path(), &format!("source=site\nway=obfs4\n{PUBLIC}\nway=meek\n{meek}\n"), false, save)?;
        assert_eq!((stock.lines(Kind::WebTunnel), stock.lines(Kind::Obfs4)), (&[WEB.to_owned()][..], &[OBFS4.to_owned(), PUBLIC.to_owned()][..]), "the private ones first");
        assert_eq!(stock.country.as_deref(), Some("ru"));
        assert_eq!(stock.lines(Kind::Meek), [format!("meek_lite 192.0.2.20:80 {MEEK} url=https://c.example front=d.example")], "the bridge of the Tor Project gets its name");
        assert_eq!((kept(folder.path()).0, wants_more(folder.path())), (stock, true), "the service itself is still to be asked");
        Ok(())
    }

    #[test]
    fn a_list_of_public_bridges_alone_does_not_stop_the_asking_and_a_bad_line_spoils_no_pair() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        // the public list: one line lacks its fingerprint
        let stock = keep(folder.path(), &format!("source=site\nway=obfs4\nobfs4 192.0.2.9:443 cert=x\n{OBFS4}\n"), false, save)?;
        assert_eq!(stock.lines(Kind::Obfs4), [OBFS4]);
        assert!(wants_more(folder.path()));
        let attempts = Search::begin(folder.path()).attempts(|_| true);
        assert_eq!(attempts.iter().position(|(_, source)| *source == Source::Ask), Some(1), "beside the first way, not before it");
        assert!(matches!(attempts.first(), Some((Mode::Obfs4, Source::Pool(recipe))) if recipe.contains(OBFS4)));
        Ok(())
    }

    #[test]
    fn the_saved_bridges_are_tried_once_and_keep_their_place() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let mut search = Search::begin(folder.path());
        search.leave_out(&tor::file_text(Mode::Obfs4, "").unwrap_or_default());
        assert!(search.opening(), "nothing has begun by that");
        let planned = plan(Some(Mode::Obfs4), true, true, &search, |_| true);
        assert_eq!(planned.first(), Some(&(Mode::Obfs4, Source::Saved)));
        assert_eq!(modes(&planned).iter().filter(|mode| **mode == Mode::Obfs4).count(), 1);
        // an answer of the service changes nothing about where the saved route stands
        let saved = |one: &&str| one.starts_with('s');
        assert_eq!(rejoin(["s1", "a", "b"], saved, ["x"]), ["s1", "x"]);
        assert_eq!(rejoin(["a", "b", "s1"], saved, ["x"]), ["x", "s1"]);
        Ok(())
    }

    #[test]
    fn bridges_the_wallet_found_are_not_the_owners_choice() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let file = folder.path().join("tor-bridges.txt");
        assert_eq!(tor::found_recipe(&file), None);
        let recipe = tor::found_text(Mode::WebTunnel, &[WEB.into()]).unwrap_or_default();
        std::fs::write(&file, &recipe)?;
        assert_eq!(tor::found_recipe(&file), Some((Mode::WebTunnel, recipe)));
        // the same lines pasted by the owner
        std::fs::write(&file, tor::file_text(Mode::WebTunnel, WEB).unwrap_or_default())?;
        assert_eq!(found(folder.path(), &file), None);
        // saved by 0.6.7, which had fetched them itself
        std::fs::write(folder.path().join(EARLIER), format!("{WEB}\ncountry=ru\n"))?;
        assert!(matches!(found(folder.path(), &file), Some((Mode::WebTunnel, _))));
        Ok(())
    }

    #[test]
    fn a_folder_is_held_until_its_probe_has_ended() {
        let folder = Path::new("a-folder-of-this-test");
        let (first, second) = (Claim::of(folder, "obfs4"), Claim::of(folder, "obfs4"));
        assert_eq!(first.path(), folder.join("obfs4"));
        assert_eq!(second.path(), folder.join("obfs4-2"));
        assert_eq!(Claim::of(folder, "tor").path(), folder.join("tor"));
        // a probe that was left and has not ended, and one beside it
        assert_eq!(Claim::of(folder, "obfs4").path(), folder.join("obfs4-3"));
        drop(first);
        assert_eq!(Claim::of(folder, "obfs4").path(), folder.join("obfs4"));
        drop(second);
    }

    #[test]
    fn damaged_files_are_as_good_as_none_and_the_earlier_file_still_serves() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        std::fs::write(folder.path().join(STOCK), [0xff, 0xfe, 0, 1])?;
        std::fs::write(folder.path().join(MEMORY), "not a number\n")?;
        assert_eq!(kept(folder.path()), (Stock::default(), false));
        std::fs::write(folder.path().join(EARLIER), format!("{WEB}\ncountry=ru\n"))?;
        let (stock, fresh) = kept(folder.path());
        assert_eq!((stock.lines(Kind::WebTunnel), fresh), (&[WEB.to_owned()][..], false));
        assert_eq!(modes(&Search::begin(folder.path()).attempts(|_| true)).first(), Some(&Mode::WebTunnel));
        Ok(())
    }

    // Trials of whole searches (T7): countries as the service answered for them
    // on 30.12.2026, with one thing after another blocked. The bridges are made up.
    const COUNTRIES: [(&str, &[Kind], Mode); 7] = [
        ("cn", &[Kind::WebTunnel, Kind::Snowflake, Kind::Obfs4], Mode::WebTunnel),
        ("ir", &[Kind::WebTunnel, Kind::Snowflake, Kind::Obfs4], Mode::WebTunnel),
        ("ru", &[Kind::Snowflake, Kind::WebTunnel, Kind::Obfs4], Mode::WebTunnel),
        ("by", &[Kind::Snowflake, Kind::WebTunnel], Mode::WebTunnel),
        ("tm", &[Kind::Snowflake, Kind::Obfs4, Kind::Meek], Mode::Obfs4),
        ("mm", &[Kind::WebTunnel, Kind::Obfs4, Kind::Snowflake], Mode::WebTunnel),
        ("eg", &[Kind::Obfs4, Kind::Snowflake], Mode::Obfs4),
    ];

    fn given(kind: Kind) -> String {
        match kind {
            Kind::WebTunnel => WEB.into(),
            Kind::Obfs4 => OBFS4.into(),
            Kind::Snowflake => "snowflake 192.0.2.3:80 2B280B23E1107BB62ABFC40DDCC8824814F80A72 url=https://b.example/".into(),
            Kind::Meek => "meek_lite 192.0.2.20:80 316E643333645F6D79216558614D3931657A5F5F url=https://c.example/ front=www.example.org".into(),
        }
    }

    /// What is open in a trial.
    struct World<'a> { bare: bool, service: Option<(&'a str, &'a [Kind])>, bridge: &'a dyn Fn(&str) -> bool }

    /// One search as the windows make it, one way after another: the way that
    /// was found and every way that was tried.
    fn search_in(world: &World, folder: &Path) -> io::Result<(Option<Mode>, Vec<Mode>)> {
        let mut search = Search::begin(folder);
        let mut left: std::collections::VecDeque<_> = plan(None, false, true, &search, |_| true).into();
        let (mut tried, mut lines) = (Vec::new(), Vec::new());
        while let Some((mode, source)) = left.pop_front() {
            tried.push(mode);
            let recipe: Arc<str> = match &source {
                Source::Saved => {
                    assert_eq!(mode, Mode::Direct);
                    if world.bare { return Ok((Some(mode), tried)); }
                    continue;
                }
                Source::Pool(recipe) => recipe.clone(),
                Source::Ask => {
                    let answer = world.service.map(|(country, ways)| ways.iter().fold(format!("country={country}\n"), |text, kind| text + &format!("way={}\n{}\n", kind.word(), given(*kind))));
                    let recipe: Arc<str> = answer.map(|answer| keep(folder, &answer, false, save)).transpose()?.as_ref().and_then(first_webtunnel).unwrap_or_default().into();
                    search.begun(&source, &recipe);
                    search.renew(folder);
                    left.retain(|(_, source)| *source == Source::Saved);
                    left.extend(search.attempts(|_| true));
                    recipe
                }
            };
            if source != Source::Ask { search.begun(&source, &recipe); }
            for line in tor::bridge_lines(&recipe) {
                assert!(!lines.contains(&line.to_owned()), "tried twice: {line}");
                lines.push(line.to_owned());
            }
            let worked = tor::bridge_lines(&recipe).any(|line| (world.bridge)(line));
            note(folder, &recipe, worked, save);
            if worked { return Ok((Some(mode), tried)); }
        }
        Ok((None, tried))
    }

    #[test]
    fn every_country_comes_through_with_the_bridges_of_the_service() -> io::Result<()> {
        for (country, ways, best) in COUNTRIES {
            let folder = tempfile::tempdir()?;
            // bare Tor and every built-in bridge are blocked
            let open = |line: &str| Kind::ALL.iter().any(|kind| given(*kind) == line);
            let world = World { bare: false, service: Some((country, ways)), bridge: &open };
            let (found, tried) = search_in(&world, folder.path())?;
            assert_eq!(found, Some(best), "{country}");
            assert!(tried.len() <= 3, "{country}: {tried:?}");
            assert_eq!(kept(folder.path()).0.country.as_deref(), Some(country));
            // the next search goes there at once, though the service is blocked now
            let world = World { bare: false, service: None, bridge: &open };
            let (found, tried) = search_in(&world, folder.path())?;
            assert_eq!((found, tried.len()), (Some(best), 2), "{country}: bare Tor, then what answered");
        }
        Ok(())
    }

    #[test]
    fn only_one_way_open_is_found_wherever_it_is() -> io::Result<()> {
        for (country, ways, _) in COUNTRIES {
            // one bridge of the service alone, the slow ones too
            for only in ways {
                let folder = tempfile::tempdir()?;
                let open = |line: &str| given(*only) == line;
                let (found, _) = search_in(&World { bare: false, service: Some((country, ways)), bridge: &open }, folder.path())?;
                assert_eq!(found, Some(mode(*only)), "{country}");
            }
        }
        // the service is blocked: a single built-in bridge, the last of its list too
        for kind in [Kind::Obfs4, Kind::Snowflake, Kind::Meek] {
            for line in tor::built_in(kind.word()) {
                let folder = tempfile::tempdir()?;
                let open = |one: &str| one == line;
                let (found, _) = search_in(&World { bare: false, service: None, bridge: &open }, folder.path())?;
                assert_eq!(found, Some(mode(kind)), "{line}");
            }
        }
        Ok(())
    }

    #[test]
    fn with_everything_blocked_the_search_ends_and_forgets_no_bridge() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let (country, ways, _) = COUNTRIES[0];
        for turn in 0..5 {
            let (found, tried) = search_in(&World { bare: false, service: (turn == 0).then_some((country, ways)), bridge: &|_| false }, folder.path())?;
            assert_eq!(found, None);
            assert!(tried.len() <= 16, "{tried:?}");
            assert_eq!(tried.iter().filter(|mode| **mode == Mode::Direct).count(), 1, "bare Tor has one chance and is never fallen back to");
        }
        // silent five times running, and still tried on the day it opens
        let open = |line: &str| line == OBFS4;
        let (found, _) = search_in(&World { bare: false, service: None, bridge: &open }, folder.path())?;
        assert_eq!(found, Some(Mode::Obfs4));
        // where Tor is open nothing of this is touched
        let (found, tried) = search_in(&World { bare: true, service: None, bridge: &|_| false }, folder.path())?;
        assert_eq!((found, tried), (Some(Mode::Direct), vec![Mode::Direct]));
        Ok(())
    }
}
