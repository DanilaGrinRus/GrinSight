//! The bridges the wallet keeps for a day when Tor is blocked, and the order
//! in which it tries the ways to Tor. Shared by every window.
//!
//! The Tor Project's service names the ways that work in a country, the best
//! first, with bridges for each. The wallet keeps them all, remembers which
//! of them answered here, and begins with those.
use std::collections::BTreeMap;

/// A way to Tor through bridges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Looks like an ordinary HTTPS page.
    WebTunnel,
    /// Looks like nothing at all.
    Obfs4,
    /// Through volunteers' browsers.
    Snowflake,
    /// Through a large web service; very slow.
    Meek,
}

impl Kind {
    /// The order where the service said nothing: what comes up fast and is
    /// rarely blocked first, the slowest last.
    pub const ALL: [Kind; 4] = [Kind::WebTunnel, Kind::Obfs4, Kind::Snowflake, Kind::Meek];

    /// The service's word.
    pub fn word(self) -> &'static str {
        match self { Kind::WebTunnel => "webtunnel", Kind::Obfs4 => "obfs4", Kind::Snowflake => "snowflake", Kind::Meek => "meek" }
    }

    fn of_word(word: &str) -> Option<Kind> { Kind::ALL.into_iter().find(|kind| kind.word() == word) }

    /// The kind of a bridge line, by its first word.
    pub fn of_line(line: &str) -> Option<Kind> {
        match line.split_ascii_whitespace().next()? { "meek_lite" => Some(Kind::Meek), word => Kind::of_word(word).filter(|kind| *kind != Kind::Meek) }
    }

    /// Whether it regularly needs minutes and must not be waited for alone.
    pub fn slow(self) -> bool { matches!(self, Kind::Snowflake | Kind::Meek) }
}

/// The most bridges kept of one kind, and the longest line kept.
const MOST: usize = 16;
const LONGEST: usize = 2048;

/// What is kept: the ways in the service's order, and the country it named.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stock {
    /// Two small letters.
    pub country: Option<String>,
    /// Every kind once, with at least one bridge.
    pub ways: Vec<(Kind, Vec<String>)>,
    /// When the service itself was last asked, in seconds. Not said by the
    /// helper: the wallet writes it down with what it keeps.
    pub asked: Option<u64>,
    /// The public list, and no answer of the service.
    pub site: bool,
}

impl Stock {
    /// Reads what the helper printed, or the file it was saved to: `country=xx`,
    /// `way=<kind>`, bridge lines. A list without `way=` (WebTunnel lines of
    /// an earlier version) is read too. What is not known is passed over.
    pub fn read(text: &str) -> Stock {
        let mut stock = Stock::default();
        for line in text.lines().map(str::trim) {
            if let Some(country) = line.strip_prefix("country=") {
                if country.len() == 2 && country.bytes().all(|b| b.is_ascii_lowercase()) { stock.country = Some(country.to_owned()); }
            } else if let Some(time) = line.strip_prefix("asked=") {
                stock.asked = time.parse().ok();
            } else if line == "source=site" {
                stock.site = true;
            } else if let Some(kind) = line.strip_prefix("way=").and_then(Kind::of_word) {
                stock.add(kind, None);
            } else if let Some(kind) = Kind::of_line(line).filter(|_| line.len() <= LONGEST && !line.chars().any(char::is_control)) {
                stock.add(kind, Some(line));
            }
        }
        stock.ways.retain(|(_, lines)| !lines.is_empty());
        stock
    }

    /// Gives the kind its place, and the line if there is room and it is new.
    fn add(&mut self, kind: Kind, line: Option<&str>) {
        if !self.ways.iter().any(|(known, _)| *known == kind) { self.ways.push((kind, Vec::new())); }
        let Some((_, lines)) = self.ways.iter_mut().find(|(known, _)| *known == kind) else { return };
        if let Some(line) = line.filter(|line| lines.len() < MOST && !lines.iter().any(|kept| kept == line)) {
            lines.push(line.to_owned());
        }
    }

    /// The text to save, as [`Stock::read`] takes it.
    pub fn text(&self) -> String {
        let mut text = self.country.as_ref().map(|country| format!("country={country}\n")).unwrap_or_default();
        if let Some(time) = self.asked { text.push_str(&format!("asked={time}\n")); }
        for (kind, lines) in &self.ways { text.push_str(&format!("way={}\n{}\n", kind.word(), lines.join("\n"))); }
        text
    }

    /// The bridges kept of one kind.
    pub fn lines(&self, kind: Kind) -> &[String] {
        self.ways.iter().find(|(known, _)| *known == kind).map(|(_, lines)| lines.as_slice()).unwrap_or_default()
    }

    /// An answer that came through Tor without the country being named: the
    /// service saw the exit of Tor. The bridges are good, its country and order
    /// are those of another place.
    pub fn from_elsewhere(mut self) -> Stock {
        self.country = None;
        self.ways.sort_by_key(|(kind, _)| Kind::ALL.iter().position(|one| one == kind));
        self
    }

    /// These bridges, and those of an earlier answer that worked here.
    pub fn with_good_of(mut self, earlier: &Stock, memory: &Memory) -> Stock {
        for (kind, lines) in &earlier.ways {
            for line in lines.iter().filter(|line| memory.answers(line)) { self.add(*kind, Some(line)); }
        }
        self.country = self.country.or_else(|| earlier.country.clone());
        self
    }

    /// The bridges kept, and after them the ones of the public list. That list
    /// is no answer of the service: it knows neither the country nor the
    /// bridges given to this wallet alone, and takes the place of none.
    pub fn with_public(mut self, list: &Stock) -> Stock {
        for (kind, lines) in &list.ways {
            for line in lines { self.add(*kind, Some(line)); }
        }
        self.ways.retain(|(_, lines)| !lines.is_empty());
        self
    }

    /// The ways in the order to try them. The service's order comes first and
    /// the ways it did not name follow, for the wallet has bridges of its own
    /// for them. A slow way does not open the list: beside it nothing would be
    /// known for minutes, so the first quick one is moved before it.
    pub fn order(&self) -> Vec<Kind> {
        let mut order: Vec<Kind> = self.ways.iter().map(|(kind, _)| *kind).collect();
        order.extend(Kind::ALL.into_iter().filter(|kind| !self.ways.iter().any(|(known, _)| known == kind)));
        if order.first().is_some_and(|kind| kind.slow()) {
            if let Some(at) = order.iter().position(|kind| !kind.slow()) {
                let quick = order.remove(at);
                order.insert(0, quick);
            }
        }
        order
    }
}

/// What the wallet knows of single bridges, by a number made of the line: the
/// lines themselves are not written down a second time.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Memory { seen: BTreeMap<u64, Seen> }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Seen { answered: u64, failed: u32, at: u64 }

/// Bridges remembered; the ones longest unseen are forgotten first.
const REMEMBERED: usize = 128;
/// Silent this many times running, a bridge goes behind all the others.
const GIVE_UP: u32 = 3;
/// After this long a silent bridge is as good as a new one, in seconds.
const FORGIVEN: u64 = 14 * 24 * 3600;

/// FNV-1a: the same in every version and on every system.
fn number(line: &str) -> u64 {
    line.bytes().fold(0xcbf2_9ce4_8422_2325, |sum, byte| (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

impl Memory {
    /// Reads `<number> <answered> <failed> <at>` lines; others are passed over.
    pub fn read(text: &str) -> Memory {
        let mut memory = Memory::default();
        for line in text.lines().take(REMEMBERED) {
            let mut words = line.split_ascii_whitespace();
            let number = words.next().and_then(|word| u64::from_str_radix(word, 16).ok());
            let mut next = || words.next().and_then(|word| word.parse::<u64>().ok());
            if let (Some(number), Some(answered), Some(failed), Some(at)) = (number, next(), next(), next()) {
                memory.seen.insert(number, Seen { answered, failed: u32::try_from(failed).unwrap_or(u32::MAX), at });
            }
        }
        memory
    }

    /// The text to save, as [`Memory::read`] takes it. It holds no address.
    pub fn text(&self) -> String {
        self.seen.iter().map(|(number, seen)| format!("{number:016x} {} {} {}\n", seen.answered, seen.failed, seen.at)).collect()
    }

    /// Tor came up through exactly these bridges, or did not, at `now`
    /// (seconds since 1970). Of several that worked together nobody knows
    /// which one did, so all are thanked; a failure is held against all.
    pub fn note(&mut self, lines: &[String], worked: bool, now: u64) {
        for line in lines {
            let seen = self.seen.entry(number(line)).or_default();
            *seen = if worked { Seen { answered: now, failed: 0, at: now } }
                else { Seen { failed: seen.failed.saturating_add(1), at: now, ..*seen } };
        }
        while self.seen.len() > REMEMBERED {
            let Some(oldest) = self.seen.iter().min_by_key(|(_, seen)| seen.at).map(|(number, _)| *number) else { break };
            self.seen.remove(&oldest);
        }
    }

    /// How a bridge stands: answered before, not known, silent, given up.
    fn rank(&self, line: &str, now: u64) -> (u8, std::cmp::Reverse<u64>) {
        let Some(seen) = self.seen.get(&number(line)) else { return (1, std::cmp::Reverse(0)) };
        let place = match seen.failed {
            0 => 0,
            _ if now.saturating_sub(seen.at) > FORGIVEN => 1,
            failed if failed < GIVE_UP => 2,
            _ => 3,
        };
        (place, std::cmp::Reverse(seen.answered))
    }

    /// Whether a bridge has answered here and was not silent so often since that
    /// it is given up: one bad evening of the network does not lose it.
    fn answers(&self, line: &str) -> bool {
        self.seen.get(&number(line)).is_some_and(|seen| seen.answered > 0 && seen.failed < GIVE_UP)
    }

    /// The bridges in the order to try them; none is left out, for on the day
    /// everything else is blocked even a doubtful one is worth a try.
    pub fn sorted(&self, mut lines: Vec<String>, now: u64) -> Vec<String> {
        lines.sort_by_key(|line| self.rank(line, now));
        lines
    }

    /// Whether so few of the kept bridges are any good that new ones are wanted.
    pub fn wants_more(&self, stock: &Stock, now: u64) -> bool {
        stock.ways.iter().flat_map(|(_, lines)| lines).filter(|line| self.rank(line, now).0 <= 1).count() < 2
    }
}

/// Bridges tried together: with two, one that is gone does not cost a turn,
/// and a list that is mostly blocked does not hold up the good ones in it.
const TOGETHER: usize = 2;
/// Rounds over the ways; the last one takes all that is left.
const ROUNDS: usize = 3;

/// The key a bridge is known by to Tor.
fn fingerprint(line: &str) -> Option<&str> {
    line.split_ascii_whitespace().find(|word| word.len() == 40 && word.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The next bridges to be tried together. Tor tells bridges apart by their
/// keys: of two lines with one key it would take one, so the other waits.
fn together(lines: &mut std::collections::VecDeque<String>, most: usize) -> Vec<String> {
    let mut taken: Vec<String> = Vec::new();
    let mut at = 0usize;
    while taken.len() < most {
        let Some(line) = lines.get(at) else { break };
        let key = fingerprint(line);
        if key.is_some() && taken.iter().any(|other| fingerprint(other) == key) { at = at.saturating_add(1); continue; }
        taken.extend(lines.remove(at));
    }
    taken
}

/// What a search tries through bridges, in order: a pair of the best bridges
/// of every way first, then the next pairs. `built_in` gives the wallet's own
/// bridges of a kind; no bridge is left out.
pub fn rounds(stock: &Stock, memory: &Memory, built_in: impl Fn(Kind) -> Vec<String>, now: u64) -> Vec<(Kind, Vec<String>)> {
    let mut left: Vec<(Kind, std::collections::VecDeque<String>)> = stock.order().into_iter().map(|kind| {
        let mut lines = stock.lines(kind).to_vec();
        for line in built_in(kind) { if !lines.contains(&line) { lines.push(line); } }
        (kind, memory.sorted(lines, now).into())
    }).collect();
    let mut tries = Vec::new();
    for round in 1..=ROUNDS {
        for (kind, lines) in &mut left {
            let pair = together(lines, if round == ROUNDS { usize::MAX } else { TOGETHER });
            if !pair.is_empty() { tries.push((*kind, pair)); }
        }
    }
    // other settings of bridges that are in the last round already
    for (kind, lines) in &mut left {
        while !lines.is_empty() { tries.push((*kind, together(lines, usize::MAX))); }
    }
    tries
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 3600;
    fn obfs4(n: u8) -> String { format!("obfs4 192.0.2.{n}:443 AAAA cert=x iat-mode=0") }

    #[test]
    fn two_settings_of_one_bridge_are_not_tried_together_and_neither_is_lost() {
        let line = |key: char, front: &str| format!("snowflake 192.0.2.3:80 {} fronts={front}", key.to_string().repeat(40));
        let given = [line('A', "new"), line('B', "new")];
        let own = [line('A', "old"), line('B', "old"), line('A', "older")];
        let stock = Stock::read(&format!("way=snowflake\n{}\n", given.join("\n")));
        let tries = rounds(&stock, &Memory::default(), |kind| if kind == Kind::Snowflake { own.to_vec() } else { Vec::new() }, DAY);
        let lines: Vec<&[String]> = tries.iter().map(|(_, lines)| lines.as_slice()).collect();
        assert_eq!(lines, [&given[..], &own[..2], &own[2..]]);
        let mixed = Stock::read(&format!("way=snowflake\n{}\n", given[0]));
        let tries = rounds(&mixed, &Memory::default(), |kind| if kind == Kind::Snowflake { own.to_vec() } else { Vec::new() }, DAY);
        assert_eq!(tries.iter().map(|(_, lines)| lines.len()).collect::<Vec<_>>(), [2, 1, 1]);
        assert!(tries.iter().all(|(_, lines)| { let keys: std::collections::BTreeSet<_> = lines.iter().map(|line| fingerprint(line)).collect(); keys.len() == lines.len() }));
    }

    #[test]
    fn one_silence_does_not_lose_a_bridge_that_answered() {
        let earlier = Stock::read(&format!("way=obfs4\n{}\n{}\n", obfs4(1), obfs4(2)));
        let mut memory = Memory::default();
        memory.note(&[obfs4(1)], true, DAY);
        for failed in 1..=GIVE_UP {
            memory.note(&[obfs4(1), obfs4(2)], false, 2 * DAY);
            let next = Stock::read(&format!("way=obfs4\n{}\n", obfs4(3))).with_good_of(&earlier, &memory);
            assert_eq!(next.lines(Kind::Obfs4).contains(&obfs4(1)), failed < GIVE_UP);
            assert!(!next.lines(Kind::Obfs4).contains(&obfs4(2)));
        }
    }

    #[test]
    fn the_stock_is_saved_and_read_back() {
        let text = format!("country=ru\nway=snowflake\nsnowflake 192.0.2.3:80 AAAA\nway=webtunnel\nwebtunnel 192.0.2.4:443 BBBB url=https://a.example\nway=obfs4\n{}\n{}\n", obfs4(1), obfs4(2));
        let stock = Stock::read(&text);
        assert_eq!(stock.text(), text);
        assert_eq!(stock.lines(Kind::Obfs4).len(), 2);
        assert!(stock.lines(Kind::Meek).is_empty());
    }

    #[test]
    fn the_file_of_an_earlier_version_and_damage_are_read_without_harm() {
        let old = Stock::read("webtunnel 192.0.2.4:443 BBBB url=https://a.example\ncountry=by\n");
        assert_eq!((old.country.as_deref(), old.lines(Kind::WebTunnel).len()), (Some("by"), 1));
        let long = format!("obfs4 {}", "x".repeat(LONGEST));
        let bad = Stock::read(&format!("country=russia\nway=conjure\nconjure 1.2.3.4:5 A\nway=obfs4\n{long}\nmeek 1.2.3.4:5 A\n\u{0}\n"));
        assert_eq!(bad, Stock::default());
        let many: String = (0..60).map(|n| obfs4(n) + "\n").collect();
        assert_eq!(Stock::read(&many).lines(Kind::Obfs4).len(), MOST);
    }

    #[test]
    fn the_order_is_the_services_and_no_slow_way_opens_it() {
        use Kind::{Meek, Obfs4, Snowflake, WebTunnel};
        let order = |text: &str| Stock::read(text).order();
        let (snow, web, meek) = ("snowflake 192.0.2.3:80 A\n", "webtunnel 192.0.2.4:443 B url=https://a.example\n", "meek_lite 192.0.2.20:80 url=https://c.example\n");
        let four = obfs4(1) + "\n";
        // China, Russia, Belarus, Turkmenistan as the service answers, and nothing at all
        assert_eq!(order(&format!("{web}{snow}{four}")), [WebTunnel, Snowflake, Obfs4, Meek]);
        assert_eq!(order(&format!("{snow}{web}{four}")), [WebTunnel, Snowflake, Obfs4, Meek]);
        assert_eq!(order(&format!("{snow}{web}")), [WebTunnel, Snowflake, Obfs4, Meek]);
        assert_eq!(order(&format!("{snow}{four}{meek}")), [Obfs4, Snowflake, Meek, WebTunnel]);
        assert_eq!(order(&format!("{snow}{meek}")), [WebTunnel, Snowflake, Meek, Obfs4]);
        assert_eq!(order(""), Kind::ALL);
    }

    #[test]
    fn a_bridge_that_answered_is_first_and_a_silent_one_last_but_never_lost() {
        let mut memory = Memory::default();
        let now = 1_000 * DAY;
        for _ in 0..GIVE_UP { memory.note(&[obfs4(1)], false, now); }
        memory.note(&[obfs4(2)], false, now);
        memory.note(&[obfs4(4)], true, now - DAY);
        memory.note(&[obfs4(5)], true, now);
        let lines: Vec<String> = (1..=5).map(obfs4).collect();
        assert_eq!(memory.sorted(lines.clone(), now), [obfs4(5), obfs4(4), obfs4(3), obfs4(2), obfs4(1)]);
        assert_eq!(Memory::read(&memory.text()), memory);
        assert!(!memory.text().contains("192.0.2"), "an address was written down");
        // one good answer clears the silence before it; two weeks do as well
        memory.note(&[obfs4(1)], true, now + 1);
        assert_eq!(memory.sorted(lines, now + 1).first(), Some(&obfs4(1)));
        assert_eq!(memory.rank(&obfs4(2), now + FORGIVEN + 1).0, 1);
    }

    #[test]
    fn every_way_gets_a_turn_before_any_gets_a_second_and_nothing_is_left_out() {
        let stock = Stock::read(&format!("way=obfs4\n{}\n{}\n", obfs4(1), obfs4(2)));
        let own = |kind| if kind == Kind::Obfs4 { (2..=9).map(obfs4).collect() } else if kind == Kind::Meek { vec!["meek_lite 192.0.2.20:80 A".to_owned()] } else { Vec::new() };
        let mut memory = Memory::default();
        memory.note(&[obfs4(9)], true, DAY);
        let tries = rounds(&stock, &memory, own, DAY);
        assert_eq!(tries.iter().map(|(kind, lines)| (*kind, lines.len())).collect::<Vec<_>>(),
            [(Kind::Obfs4, 2), (Kind::Meek, 1), (Kind::Obfs4, 2), (Kind::Obfs4, 5)]);
        assert_eq!(tries.first().map(|(_, lines)| lines.clone()), Some(vec![obfs4(9), obfs4(1)]));
    }

    #[test]
    fn new_bridges_are_wanted_when_fewer_than_two_are_any_good() {
        let stock = Stock::read(&format!("{}\n{}\n{}\n", obfs4(1), obfs4(2), obfs4(3)));
        let mut memory = Memory::default();
        assert!(!memory.wants_more(&stock, DAY));
        memory.note(&[obfs4(1), obfs4(2)], false, DAY);
        assert!(memory.wants_more(&stock, DAY));
        assert!(memory.wants_more(&Stock::default(), DAY));
    }

    #[test]
    fn an_answer_through_tor_without_a_country_keeps_the_bridges_only() {
        let stock = Stock::read("country=de\nway=snowflake\nsnowflake 192.0.2.3:80 A\nway=webtunnel\nwebtunnel 192.0.2.4:443 B\n").from_elsewhere();
        assert_eq!(stock.country, None);
        assert_eq!(stock.ways.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(), [Kind::WebTunnel, Kind::Snowflake]);
    }

    #[test]
    fn the_memory_is_bounded_and_forgets_the_oldest() {
        let mut memory = Memory::default();
        for n in 0..200u64 { memory.note(&[format!("obfs4 192.0.2.1:{n} A")], true, n); }
        assert_eq!(memory.seen.len(), REMEMBERED);
        assert!(memory.seen.values().all(|seen| seen.at >= 200 - REMEMBERED as u64));
    }
}
