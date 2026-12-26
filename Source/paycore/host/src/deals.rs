//! Deals of the board: what was agreed in a conversation and the payment the
//! owner says it was paid with.
//!
//! A deal is the owner's own note. Nothing of it goes to the board, to the
//! other side or to a relay. The owner links one payment of the wallet's
//! history to it; the direction and the exact sum must be those of the deal,
//! and a payment belongs to one deal only. Whether the money came is always
//! read from the wallet, never from here.
use crate::module_file::ModuleFile;
use crate::profile::{is_lower_hex, Secrets};
use crate::session::{HostBridge, Places};
use crate::{bad_params, fail, HostFail};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const DOMAIN: &[u8] = b"GrinSight board deals v1";
const MAX_STORE: usize = 8 * 1024 * 1024;
const MAX_DEALS: usize = 2000;
const MAX_TITLE: usize = 200;
const MAX_TERMS: usize = 500;
const MAX_SOLD: usize = 2000;
const MAX_DRAFT_TEXT: usize = 8000;
const MAX_DRAFT_LINE: usize = 400;
const MAX_SEARCHES: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Deal {
    id: String,
    number: u32,
    /// The listing and the reply key of the other side.
    listing: String,
    thread: String,
    /// As they were when the deal was made: the listing may change later.
    title: String,
    terms: String,
    amount: u64,
    /// The owner pays; otherwise the owner is paid.
    pays: bool,
    at: u64,
    /// `op` of an outgoing payment, `slate_id` of an incoming one.
    #[serde(default)]
    payment: Option<String>,
    #[serde(default)]
    closed: bool,
}

impl Deal {
    fn told(&self) -> Value {
        json!({"id": self.id, "number": self.number, "listing": self.listing, "thread": self.thread, "title": self.title,
            "terms": self.terms, "amount": self.amount.to_string(), "pays": self.pays, "at": self.at,
            "payment": self.payment, "closed": self.closed})
    }
}

/// A listing begun and not sent, as it was typed. Checked only when it is published.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    title: String,
    text: String,
    category: String,
    price: String,
    negotiable: bool,
    place: String,
    tags: String,
    icon: String,
}

impl Draft {
    fn fits(&self) -> bool {
        let line = |text: &str| text.chars().count() <= MAX_DRAFT_LINE && !text.chars().any(char::is_control);
        [&self.title, &self.category, &self.price, &self.place, &self.tags, &self.icon].into_iter().all(|text| line(text))
            && self.text.chars().count() <= MAX_DRAFT_TEXT && !self.text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }

    fn empty(&self) -> bool {
        self.title.trim().is_empty() && self.text.trim().is_empty()
    }
}

/// What the owner looks for on the board. It is compared on this device only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    words: String,
    place: String,
    category: String,
    /// The newest listing the owner has seen by it, in unix seconds.
    seen: u64,
}

/// The marks and the draft are here and not in the board's own file: an
/// older version refuses that file when it holds a field it does not know.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    #[serde(default)]
    last: u32,
    #[serde(default)]
    deals: Vec<Deal>,
    /// Own listings withdrawn because the thing was sold, the oldest first.
    #[serde(default)]
    sold: Vec<String>,
    #[serde(default)]
    draft: Option<Draft>,
    #[serde(default)]
    searches: Vec<Search>,
}

/// What a deal asks of the wallet: the sum of a payment of its history.
trait History {
    /// `Ok(None)`: the wallet has no such payment.
    fn sum(&mut self, pays: bool, payment: &str) -> Result<Option<u64>, HostFail>;
}

impl History for HostBridge {
    fn sum(&mut self, pays: bool, payment: &str) -> Result<Option<u64>, HostFail> {
        let history = crate::till::asked(self, "paycore.history", json!({})).map_err(|_| fail(-32071, "deal_wallet_silent", ""))?;
        let (list, key) = if pays { ("sends", "op") } else { ("incoming", "slate_id") };
        let rows = history.get(list).and_then(Value::as_array).ok_or_else(|| fail(-32071, "deal_wallet_silent", ""))?;
        Ok(rows.iter().find(|row| row.get(key).and_then(Value::as_str) == Some(payment))
            .and_then(|row| row.get("amount")?.as_str()?.parse().ok()))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Make {
    listing: String,
    thread: String,
    title: String,
    #[serde(default)]
    terms: String,
    amount: String,
    pays: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    deal: String,
    payment: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct One {
    deal: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    listing: String,
    sold: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Searches {
    searches: Vec<Search>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keep {
    draft: Option<Draft>,
}

/// Deals told in one answer: the window drops a line over 1 MiB, and a deal
/// with long terms takes up to 3 KB.
const PAGE: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    /// Only the deals made before the one with this number.
    #[serde(default)]
    before: Option<u32>,
}

pub(super) struct Service {
    file: Option<ModuleFile>,
    saved: Saved,
}

pub(super) fn directory(profile: &Path, instance: &[u8; 16]) -> PathBuf {
    profile.join(format!("deals-{}", hex::encode(instance)))
}

fn no_deal() -> HostFail {
    fail(-32071, "deal_none", "")
}

fn key(value: &str) -> bool {
    is_lower_hex(value, 64)
}

fn words(text: &str, most: usize) -> Option<String> {
    let text = text.trim();
    (text.chars().count() <= most && !text.chars().any(|c| c.is_control() || crate::board::never_drawn(c))).then(|| text.to_owned())
}

impl Service {
    pub(super) fn new(places: &Places, secrets: &Secrets) -> Self {
        Self::at(directory(&places.profile, &secrets.instance), &secrets.root)
    }

    fn at(directory: PathBuf, root: &[u8; 32]) -> Self {
        // a file that cannot be read is left alone: nothing is written over it
        let file = ModuleFile::new(directory, root, DOMAIN, MAX_STORE).ok();
        match file.as_ref().map(|file| file.load::<Saved>()) {
            Some(Ok(saved)) => Self { file, saved },
            _ => Self { file: None, saved: Saved::default() },
        }
    }

    pub(super) fn call(&mut self, bridge: &mut HostBridge, method: &str, params: &str, now: u64) -> Result<Value, HostFail> {
        self.run(bridge, method, params, now)
    }

    fn run(&mut self, wallet: &mut impl History, method: &str, params: &str, now: u64) -> Result<Value, HostFail> {
        if self.file.is_none() {
            return Err(fail(-32071, "deal_unavailable", ""));
        }
        let bad = |_| bad_params("params");
        match method {
            "list" => {
                let asked: List = serde_json::from_str(params).map_err(bad)?;
                let mut rest = self.saved.deals.iter().rev().filter(|d| asked.before.is_none_or(|n| d.number < n));
                let page: Vec<&Deal> = rest.by_ref().take(PAGE).collect();
                let next = rest.next().and(page.last()).map(|d| d.number);
                let mut told = json!({"deals": page.into_iter().map(Deal::told).collect::<Vec<_>>(), "next": next});
                if let (None, Some(fields)) = (asked.before, told.as_object_mut()) {
                    fields.insert("sold".into(), json!(self.saved.sold));
                    fields.insert("draft".into(), json!(self.saved.draft));
                    fields.insert("searches".into(), json!(self.saved.searches));
                }
                Ok(told)
            }
            // the owner's word about an own listing; withdrawing it is the board's matter
            "mark" => {
                let asked: Mark = serde_json::from_str(params).map_err(bad)?;
                if !key(&asked.listing) { return Err(bad_params("listing")); }
                let mut next = self.saved.clone();
                next.sold.retain(|id| id != &asked.listing);
                if asked.sold { next.sold.push(asked.listing); }
                let extra = next.sold.len().saturating_sub(MAX_SOLD);
                next.sold.drain(..extra);
                self.keep(next)?;
                Ok(json!({}))
            }
            "searches" => {
                let asked: Searches = serde_json::from_str(params).map_err(bad)?;
                let line = |text: &str| text.chars().count() <= 120 && !text.chars().any(char::is_control);
                if asked.searches.len() > MAX_SEARCHES || !asked.searches.iter().all(|s| [&s.words, &s.place, &s.category].into_iter().all(|t| line(t))) {
                    return Err(bad_params("searches"));
                }
                let mut next = self.saved.clone();
                next.searches = asked.searches;
                if next.searches != self.saved.searches { self.keep(next)?; }
                Ok(json!({}))
            }
            "draft" => {
                let asked: Keep = serde_json::from_str(params).map_err(bad)?;
                if asked.draft.as_ref().is_some_and(|draft| !draft.fits()) { return Err(bad_params("draft")); }
                let mut next = self.saved.clone();
                next.draft = asked.draft.filter(|draft| !draft.empty());
                if next.draft != self.saved.draft { self.keep(next)?; }
                Ok(json!({}))
            }
            "make" => self.make(serde_json::from_str(params).map_err(bad)?, now),
            "link" => {
                let asked: Link = serde_json::from_str(params).map_err(bad)?;
                let deal = self.find(&asked.deal)?;
                if deal.closed || deal.payment.is_some() {
                    return Err(fail(-32071, "deal_settled", ""));
                }
                if self.saved.deals.iter().any(|d| d.payment.as_deref() == Some(asked.payment.as_str())) {
                    return Err(fail(-32071, "deal_other", ""));
                }
                match wallet.sum(deal.pays, &asked.payment)? {
                    Some(sum) if sum == deal.amount => {}
                    Some(_) => return Err(fail(-32071, "deal_other_sum", "")),
                    None => return Err(fail(-32071, "deal_no_payment", "")),
                }
                self.change(&asked.deal, |deal| deal.payment = Some(asked.payment))
            }
            // the owner linked a wrong one; the payment itself is not touched
            "unlink" => {
                let asked: One = serde_json::from_str(params).map_err(bad)?;
                self.change(&asked.deal, |deal| deal.payment = None)
            }
            "close" => {
                let asked: One = serde_json::from_str(params).map_err(bad)?;
                if self.find(&asked.deal)?.payment.is_some() {
                    return Err(fail(-32071, "deal_settled", ""));
                }
                self.change(&asked.deal, |deal| deal.closed = true)
            }
            _ => Err(fail(-32601, "method_not_found", "")),
        }
    }

    fn find(&self, id: &str) -> Result<&Deal, HostFail> {
        self.saved.deals.iter().find(|deal| deal.id == id).ok_or_else(no_deal)
    }

    fn change(&mut self, id: &str, with: impl FnOnce(&mut Deal)) -> Result<Value, HostFail> {
        let mut next = self.saved.clone();
        let deal = next.deals.iter_mut().find(|deal| deal.id == id).ok_or_else(no_deal)?;
        with(deal);
        let told = deal.told();
        self.keep(next)?;
        Ok(told)
    }

    /// The memory follows the file, never the other way round.
    fn keep(&mut self, next: Saved) -> Result<(), HostFail> {
        self.file.as_ref().ok_or(()).and_then(|file| file.save(&next).map_err(|_| ()))
            .map_err(|()| fail(-32071, "deal_not_saved", ""))?;
        self.saved = next;
        Ok(())
    }

    fn make(&mut self, asked: Make, now: u64) -> Result<Value, HostFail> {
        let amount = asked.amount.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| bad_params("amount"))?;
        if !key(&asked.listing) || !key(&asked.thread) {
            return Err(bad_params("thread"));
        }
        let title = words(&asked.title, MAX_TITLE).ok_or_else(|| bad_params("title"))?;
        let terms = words(&asked.terms, MAX_TERMS).ok_or_else(|| bad_params("terms"))?;
        if self.saved.deals.len() >= MAX_DEALS {
            return Err(fail(-32071, "deal_full", ""));
        }
        let number = self.saved.last.checked_add(1).ok_or_else(|| fail(-32071, "deal_full", ""))?;
        let deal = Deal { id: hex::encode(*crate::random::<16>()?), number, listing: asked.listing, thread: asked.thread, title, terms,
            amount, pays: asked.pays, at: now, payment: None, closed: false };
        let told = deal.told();
        let mut next = self.saved.clone();
        next.last = number;
        next.deals.push(deal);
        self.keep(next)?;
        Ok(told)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    #[derive(Default)]
    struct Fake {
        out: Vec<(&'static str, u64)>,
        come: Vec<(&'static str, u64)>,
        silent: bool,
    }

    impl History for Fake {
        fn sum(&mut self, pays: bool, payment: &str) -> Result<Option<u64>, HostFail> {
            if self.silent { return Err(fail(-32071, "deal_wallet_silent", "")); }
            Ok((if pays { &self.out } else { &self.come }).iter().find(|(id, _)| *id == payment).map(|(_, sum)| *sum))
        }
    }

    fn deals(dir: &Path) -> Service { Service::at(dir.join("deals"), &[4; 32]) }

    fn asked(service: &mut Service, wallet: &mut Fake, method: &str, params: Value) -> Result<Value, String> {
        service.run(wallet, method, &params.to_string(), 100).map_err(|f| f.kind.to_string())
    }

    fn terms(amount: &str, pays: bool) -> Value {
        json!({"listing": "a".repeat(64), "thread": "b".repeat(64), "title": " Bike ", "terms": "by post", "amount": amount, "pays": pays})
    }

    #[test]
    fn two_deals_of_one_sum_each_keep_their_own_payment() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let mut service = deals(dir.path());
        let mut wallet = Fake { out: vec![("o1", 5), ("o2", 5), ("o3", 6)], come: vec![("i1", 5)], silent: false };
        let mut made = Vec::new();
        for pays in [true, true, false] {
            made.push(asked(&mut service, &mut wallet, "make", terms("5", pays)).checked()?["id"].as_str().checked()?.to_owned());
        }
        let [a, b, c] = made.as_slice() else { return Err("three deals".into()) };
        let link = |deal: &str, payment: &str| json!({"deal": deal, "payment": payment});
        for (deal, payment, why) in [(a, "o3", "deal_other_sum"), (a, "i1", "deal_no_payment"), (a, "zz", "deal_no_payment"), (c, "o1", "deal_no_payment")] {
            assert_eq!(asked(&mut service, &mut wallet, "link", link(deal, payment)), Err(why.into()), "{payment}");
        }
        assert_eq!(asked(&mut service, &mut wallet, "link", link("none", "o1")), Err("deal_none".into()));
        asked(&mut service, &mut wallet, "link", link(a, "o1")).checked()?;
        // the payment of one deal does not pay another, and a paid deal takes no second one
        assert_eq!(asked(&mut service, &mut wallet, "link", link(b, "o1")), Err("deal_other".into()));
        assert_eq!(asked(&mut service, &mut wallet, "link", link(a, "o2")), Err("deal_settled".into()));
        assert_eq!(asked(&mut service, &mut wallet, "close", json!({"deal": a})), Err("deal_settled".into()));
        asked(&mut service, &mut wallet, "link", link(b, "o2")).checked()?;
        asked(&mut service, &mut wallet, "link", link(c, "i1")).checked()?;
        // everything outlives a restart
        drop(service);
        let mut again = deals(dir.path());
        let list = asked(&mut again, &mut wallet, "list", json!({})).checked()?;
        let paid: Vec<_> = list["deals"].as_array().checked()?.iter().map(|d| (d["number"].as_u64(), d["payment"].as_str())).collect();
        assert_eq!(paid, [(Some(3), Some("i1")), (Some(2), Some("o2")), (Some(1), Some("o1"))]);
        // a wrong link is taken back and the payment is free for its own deal
        asked(&mut again, &mut wallet, "unlink", json!({"deal": a})).checked()?;
        asked(&mut again, &mut wallet, "close", json!({"deal": a})).checked()?;
        assert_eq!(asked(&mut again, &mut wallet, "link", link(a, "o1")), Err("deal_settled".into()));
        Ok(())
    }

    #[test]
    fn a_sold_mark_and_one_draft_outlive_a_restart() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let mut service = deals(dir.path());
        let mut wallet = Fake::default();
        let id = "a".repeat(64);
        let draft = json!({"title": "Bike", "text": "Two lines\nof words", "category": "sell", "price": "12", "negotiable": false,
            "place": "Riga", "tags": "bike,road", "icon": "bike"});
        for _ in 0..2 { asked(&mut service, &mut wallet, "mark", json!({"listing": id, "sold": true})).checked()?; }
        asked(&mut service, &mut wallet, "draft", json!({"draft": draft})).checked()?;
        drop(service);
        let mut again = deals(dir.path());
        let kept = asked(&mut again, &mut wallet, "list", json!({})).checked()?;
        assert_eq!((&kept["sold"], &kept["draft"]), (&json!([id]), &draft));
        // published or cleared: nothing of it stays; a mark is taken back
        let mut blank = draft.clone();
        (blank["title"], blank["text"]) = (json!(" "), json!(""));
        asked(&mut again, &mut wallet, "draft", json!({"draft": blank})).checked()?;
        asked(&mut again, &mut wallet, "mark", json!({"listing": id, "sold": false})).checked()?;
        let kept = asked(&mut again, &mut wallet, "list", json!({})).checked()?;
        assert_eq!((&kept["sold"], &kept["draft"]), (&json!([]), &Value::Null));
        let search = json!({"words": "bike", "place": "riga", "category": "sell", "seen": 7});
        asked(&mut again, &mut wallet, "searches", json!({"searches": [search]})).checked()?;
        assert!(asked(&mut again, &mut wallet, "searches", json!({"searches": vec![search.clone(); 21]})).is_err());
        assert_eq!(asked(&mut deals(dir.path()), &mut wallet, "list", json!({})).checked()?["searches"], json!([search]));
        let mut long = draft.clone();
        long["text"] = json!("я".repeat(8001));
        assert!(asked(&mut again, &mut wallet, "draft", json!({"draft": long})).is_err());
        assert!(asked(&mut again, &mut wallet, "mark", json!({"listing": "x", "sold": true})).is_err());
        Ok(())
    }

    #[test]
    fn a_silent_wallet_bad_terms_and_an_unreadable_file_change_nothing() -> TestResult {
        let dir = tempfile::tempdir().checked()?;
        let mut service = deals(dir.path());
        let mut wallet = Fake { out: vec![("o1", 5)], silent: true, ..Fake::default() };
        for (field, value) in [("amount", json!("0")), ("amount", json!(5)), ("listing", json!("short")), ("thread", json!("Z".repeat(64))),
            ("title", json!("a\nb")), ("terms", json!("я".repeat(501))), ("more", json!(1))] {
            let mut params = terms("5", true);
            params[field] = value;
            assert!(asked(&mut service, &mut wallet, "make", params).is_err(), "{field}");
        }
        let id = asked(&mut service, &mut wallet, "make", terms("5", true)).checked()?["id"].clone();
        assert_eq!(asked(&mut service, &mut wallet, "link", json!({"deal": id, "payment": "o1"})), Err("deal_wallet_silent".into()));
        assert_eq!(asked(&mut service, &mut wallet, "list", json!({})).checked()?["deals"][0]["payment"], Value::Null);
        let path = dir.path().join("deals").join("state.bin");
        assert!(!std::fs::read(&path).checked()?.windows(4).any(|w| w == b"Bike"), "the title is not in the open");
        std::fs::write(&path, b"damaged").checked()?;
        let mut broken = deals(dir.path());
        assert_eq!(asked(&mut broken, &mut wallet, "list", json!({})), Err("deal_unavailable".into()));
        assert_eq!(asked(&mut broken, &mut wallet, "make", terms("5", true)), Err("deal_unavailable".into()));
        assert_eq!(std::fs::read(&path).checked()?, b"damaged");
        Ok(())
    }
}
