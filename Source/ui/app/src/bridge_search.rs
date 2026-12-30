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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STOCK: &str = "bridges-auto.txt";
/// WebTunnel lines only, as versions up to 0.6.7 kept them.
const EARLIER: &str = "webtunnel-auto.txt";
const MEMORY: &str = "bridges-seen.txt";
const LIMIT: u64 = 256 * 1024;
/// Bridges asked for longer ago than this are asked for again when there is a
/// chance. They are still tried until then.
const FRESH: Duration = Duration::from_secs(3 * 24 * 3600);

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
}

pub(crate) fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(0) }

fn text(path: &Path) -> Option<(String, Duration)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT { return None; }
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(LIMIT).read_to_string(&mut text).ok()?;
    // a clock set back makes a file from the future: it is as old as can be
    Some((text, meta.modified().ok()?.elapsed().unwrap_or(Duration::MAX)))
}

/// Without lines a bridge program would refuse: one of them spoils a whole recipe.
fn sound(mut stock: Stock) -> Stock {
    for (kind, lines) in &mut stock.ways { lines.retain(|line| tor::check_own(line, mode(*kind)).is_ok()); }
    stock.ways.retain(|(_, lines)| !lines.is_empty());
    stock
}

/// Whether the service itself was asked lately: the list on the wallet's site
/// has the public bridges only, and no WebTunnel among them.
fn whole(stock: &Stock, fresh: bool) -> bool { fresh && !stock.lines(Kind::WebTunnel).is_empty() }

/// The bridges kept in `folder`, and whether they were asked for lately.
pub(crate) fn kept(folder: &Path) -> (Stock, bool) {
    [STOCK, EARLIER].into_iter().find_map(|name| {
        let (text, age) = text(&folder.join(name))?;
        let stock = sound(Stock::read(&text));
        (!stock.ways.is_empty()).then_some((stock, name == STOCK && age <= FRESH))
    }).unwrap_or_default()
}

fn memory(folder: &Path) -> Memory { text(&folder.join(MEMORY)).map(|(text, _)| Memory::read(&text)).unwrap_or_default() }

/// Keeps what the service gave, with the earlier bridges that answered here.
pub(crate) fn keep(folder: &Path, given: &str, write: impl Fn(&Path, &[u8]) -> io::Result<()>) -> io::Result<Stock> {
    let given = sound(Stock::read(given));
    if given.ways.is_empty() { return Err(io::ErrorKind::InvalidData.into()); }
    let stock = given.with_good_of(&kept(folder).0, &memory(folder), now());
    write(&folder.join(STOCK), stock.text().as_bytes())?;
    Ok(stock)
}

/// Whether the service should be asked again when Tor is up.
pub(crate) fn wants_more(folder: &Path) -> bool {
    let (stock, fresh) = kept(folder);
    !whole(&stock, fresh) || memory(folder).wants_more(&stock, now())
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
        if !self.asked && allowed(Mode::WebTunnel) && (!whole(&self.stock, self.fresh) || self.memory.wants_more(&self.stock, time)) {
            let place = usize::from(!self.stock.ways.is_empty()).min(attempts.len());
            attempts.insert(place, (Mode::WebTunnel, Source::Ask));
        }
        attempts
    }

    /// Whether every bridge of a recipe was tried in this search.
    fn already(&self, recipe: &str) -> bool {
        tor::bridge_lines(recipe).all(|line| self.tried.iter().any(|tried| tor::bridge_lines(tried).any(|one| one == line)))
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
        keep(folder.path(), &format!("country=by\nway=snowflake\nsnowflake 192.0.2.3:80 2B280B23E1107BB62ABFC40DDCC8824814F80A72 url=https://b.example/\nway=webtunnel\n{WEB}\nway=obfs4\n{OBFS4}\n"), save)?;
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

    #[test]
    fn what_answered_is_first_next_time_and_stays_when_the_service_gives_others() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        keep(folder.path(), &format!("way=obfs4\n{OBFS4}\n"), save)?;
        note(folder.path(), &format!("# GrinSight: obfs4\n{OBFS4}\n"), true, save);
        let stock = keep(folder.path(), &format!("way=webtunnel\n{WEB}\n"), save)?;
        assert_eq!(stock.lines(Kind::Obfs4), [OBFS4]);
        let last = Search::begin(folder.path()).attempts(|mode| mode == Mode::Obfs4);
        assert!(matches!(last.first(), Some((_, Source::Pool(recipe))) if tor::bridge_lines(recipe).next() == Some(OBFS4)));
        // an answer without a bridge leaves what is kept
        assert!(keep(folder.path(), "country=ru\n", save).is_err());
        assert_eq!(kept(folder.path()).0, stock);
        Ok(())
    }

    #[test]
    fn a_list_of_public_bridges_alone_does_not_stop_the_asking_and_a_bad_line_spoils_no_pair() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        // the list of the wallet's site: one line lacks its fingerprint
        let stock = keep(folder.path(), &format!("way=obfs4\nobfs4 192.0.2.9:443 cert=x\n{OBFS4}\n"), save)?;
        assert_eq!(stock.lines(Kind::Obfs4), [OBFS4]);
        assert!(wants_more(folder.path()));
        let attempts = Search::begin(folder.path()).attempts(|_| true);
        assert_eq!(attempts.iter().position(|(_, source)| *source == Source::Ask), Some(1), "beside the first way, not before it");
        assert!(matches!(attempts.first(), Some((Mode::Obfs4, Source::Pool(recipe))) if recipe.contains(OBFS4)));
        Ok(())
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
}
