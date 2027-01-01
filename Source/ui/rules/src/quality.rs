//! How a service did over time: only the changes of its state are kept, in
//! memory, and a limited number of them. Time is counted by a clock that does
//! not jump; what was not watched is said to be not watched.

use std::collections::VecDeque;

/// Changes kept for one service.
const KEPT: usize = 256;
/// Without a look for so many seconds nobody was watching: the device slept.
const BLIND: u64 = 90;

/// What was seen of a service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seen {
    /// Switched off by the owner, or held by the profile.
    Off,
    /// It answered.
    Up,
    /// Nobody was watching.
    #[default]
    Unseen,
    /// It was starting or being looked at.
    Checking,
    /// It did not work.
    Down,
}

/// The history of one service.
#[derive(Clone, Debug, Default)]
pub struct Track { spans: VecDeque<(u64, Seen)>, looked: Option<u64>, last_up: Option<u64>, cut: bool }

/// What a period says in numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    /// Times it stopped working after it had worked.
    pub breaks: u32,
    /// Seconds without work in those breaks.
    pub down: u64,
    /// Seconds since it was seen to work last.
    pub since_up: Option<u64>,
    /// A break is going on.
    pub broken: bool,
    /// The period begins before what is kept.
    pub cut: bool,
}

impl Track {
    fn change(&mut self, at: u64, state: Seen) {
        if self.spans.back().is_some_and(|&(_, last)| last == state) { return; }
        if self.spans.len() >= KEPT { self.spans.pop_front(); self.cut = true; }
        self.spans.push_back((at, state));
    }

    /// One look at `now` seconds of the clock that does not jump.
    pub fn look(&mut self, now: u64, state: Seen) {
        if let Some(before) = self.looked.filter(|&before| now.saturating_sub(before) > BLIND) { self.change(before, Seen::Unseen); }
        self.change(now, state);
        self.looked = Some(now);
        if state == Seen::Up { self.last_up = Some(now); }
    }

    /// The states from `from` to `now`, each with its beginning and end.
    fn within(&self, from: u64, now: u64) -> impl Iterator<Item = (u64, u64, Seen)> + '_ {
        let ends = self.spans.iter().skip(1).map(|&(at, _)| at).chain([now]);
        self.spans.iter().zip(ends).filter(move |&(&(start, _), end)| end > from || (end == now && start >= from))
            .map(move |(&(start, state), end)| (start.max(from), end, state))
    }

    /// The period in `columns`. In each stands the worst that was seen, so that
    /// a short break does not vanish in a long column.
    pub fn columns(&self, now: u64, period: u64, columns: usize) -> Vec<Seen> {
        let count = u64::try_from(columns).unwrap_or(1).max(1);
        (0..count).map(|i| {
            // how long ago the column begins and ends; before the clock began nobody was watching
            let ago = |i: u64| period.saturating_mul(count.saturating_sub(i)).checked_div(count).unwrap_or(0);
            let Some(end) = now.checked_sub(ago(i.saturating_add(1))) else { return Seen::Unseen };
            let begin = now.saturating_sub(ago(i));
            self.within(begin, now).filter(|&(start, stop, _)| start <= end && stop >= begin && (start < end || stop == start || begin == end))
                .map(|(_, _, state)| state).max().unwrap_or_default()
        }).collect()
    }

    /// The period in numbers. Not working from the start, a sleep, a switch
    /// and the owner's "off" are no breaks: only a change that was watched is
    /// one. Of a break the part inside the period counts.
    pub fn told(&self, now: u64, period: u64) -> Told {
        let from = now.saturating_sub(period);
        let (mut worked, mut broken, mut counted) = (false, false, false);
        let mut told = Told { since_up: self.last_up.map(|at| now.saturating_sub(at)), cut: self.cut && self.spans.front().is_some_and(|&(at, _)| at > from), ..Told::default() };
        for (start, state, end) in self.spans.iter().zip(self.spans.iter().skip(1).map(|&(at, _)| at).chain([now])).map(|(&(start, state), end)| (start, state, end)) {
            match state {
                Seen::Up => { worked = true; broken = false; }
                Seen::Off => { worked = false; broken = false; }
                // what was before nobody watched says nothing of what comes after
                Seen::Unseen => { worked = false; broken = false; }
                Seen::Down if worked || broken => {
                    if !broken { counted = false; }
                    broken = true;
                    worked = false;
                }
                // trying again is a part of the break
                Seen::Checking | Seen::Down => {}
            }
            if broken && !counted && (end > from || start >= from) {
                counted = true;
                told.breaks = told.breaks.saturating_add(1);
            }
            if broken { told.down = told.down.saturating_add(end.saturating_sub(start.max(from))); }
        }
        told.broken = broken;
        told
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(looks: &[(u64, Seen)]) -> Track {
        let mut track = Track::default();
        let mut state = Seen::Unseen;
        let mut at = looks.first().map_or(0, |l| l.0);
        for &(when, next) in looks {
            while at + 10 < when { at += 10; track.look(at, state); }
            track.look(when, next);
            (at, state) = (when, next);
        }
        track
    }

    #[test]
    fn a_short_break_stays_in_sight() {
        let all = track(&[(0, Seen::Up), (500, Seen::Down), (503, Seen::Up), (3600, Seen::Up)]);
        let told = all.told(3600, 3600);
        assert_eq!((told.breaks, told.down, told.broken, told.since_up), (1, 3, false, Some(0)));
        let columns = all.columns(3600, 3600, 30);
        assert_eq!(columns.iter().filter(|s| **s == Seen::Down).count(), 1);
        assert_eq!(columns[4], Seen::Down);
        // outside the period it is not counted
        assert_eq!(all.told(3600, 900).breaks, 0);
    }

    #[test]
    fn starting_sleeping_and_off_are_no_breaks() {
        let all = track(&[(0, Seen::Checking), (20, Seen::Down), (60, Seen::Up), (100, Seen::Off), (150, Seen::Down), (200, Seen::Up)]);
        assert_eq!(all.told(200, 1000).breaks, 0);
        let mut slept = Track::default();
        slept.look(0, Seen::Up);
        slept.look(4000, Seen::Up);
        assert_eq!(slept.told(4000, 5000), Told { since_up: Some(0), ..Told::default() });
        assert!(slept.columns(4000, 4000, 10)[2..8].iter().all(|s| *s == Seen::Unseen));
        // the first minute of a session is not drawn as an hour of work
        let young = track(&[(0, Seen::Up), (60, Seen::Up)]);
        let columns = young.columns(60, 3600, 60);
        assert_eq!(Track::default().columns(3600, 3600, 3), vec![Seen::Unseen; 3]);
        assert_eq!(columns.len(), 60);
        assert!(columns[..58].iter().all(|s| *s == Seen::Unseen), "{columns:?}");
        assert_eq!(columns[59], Seen::Up);
    }

    #[test]
    fn trying_again_belongs_to_the_break() {
        let all = track(&[(0, Seen::Up), (10, Seen::Down), (20, Seen::Checking), (30, Seen::Down), (40, Seen::Up), (50, Seen::Down)]);
        let told = all.told(60, 60);
        assert_eq!((told.breaks, told.down, told.broken), (2, 40, true));
        assert_eq!(told.since_up, Some(20));
    }

    #[test]
    fn only_a_watched_change_is_a_break() {
        let mut slept = Track::default();
        for (at, state) in [(0, Seen::Up), (12, Seen::Up), (4000, Seen::Down)] { slept.look(at, state); }
        let told = slept.told(4000, 900);
        assert_eq!((told.breaks, told.down, told.broken), (0, 0, false));
        // but it is seen at once that it does not work
        assert_eq!(slept.columns(4000, 900, 9).last(), Some(&Seen::Down));
        slept.look(4010, Seen::Up);
        slept.look(4020, Seen::Down);
        assert_eq!(slept.told(4020, 900).breaks, 1);
    }

    #[test]
    fn of_a_break_the_part_inside_the_period_counts() {
        let over = track(&[(0, Seen::Up), (5, Seen::Down), (10, Seen::Up), (20, Seen::Up)]);
        assert_eq!((over.told(20, 10).breaks, over.told(20, 10).down), (0, 0));
        assert_eq!((over.told(20, 11).breaks, over.told(20, 11).down), (1, 1));
        // one that began before the period and goes on, also where it is being tried again
        for state in [Seen::Down, Seen::Checking] {
            let on = track(&[(0, Seen::Up), (5, Seen::Down), (10, state), (20, state)]);
            let told = on.told(20, 10);
            assert_eq!((told.breaks, told.down, told.broken), (1, 10, true), "{state:?}");
        }
        // one shorter than a second, in the first second of a session
        let mut first = Track::default();
        for state in [Seen::Up, Seen::Down] { first.look(0, state); }
        assert_eq!((first.told(0, 1).breaks, first.told(0, 1).broken), (1, true));
        first.look(0, Seen::Up);
        assert_eq!((first.told(0, 1).breaks, first.told(0, 1).broken), (1, false));
        // one that begins at this very moment
        let now = track(&[(0, Seen::Up), (20, Seen::Down)]);
        assert_eq!((now.told(20, 10).breaks, now.told(20, 10).broken), (1, true));
    }

    #[test]
    fn the_history_does_not_grow_without_end() {
        let mut all = Track::default();
        for i in 0..2000 { all.look(i * 10, if i % 2 == 0 { Seen::Up } else { Seen::Down }); }
        assert_eq!(all.spans.len(), KEPT);
        assert!(all.told(19_990, 19_990).cut && !all.told(19_990, 900).cut);
    }
}
