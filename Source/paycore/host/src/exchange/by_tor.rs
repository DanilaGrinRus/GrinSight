//! Withdrawals the exchange pays to a `grin1` address over Tor (ADR-090).
//! The exchange says how each of them stands; the wallet asks once and never
//! repeats. For its own address the owner's word is given ahead: a payment of
//! exactly the expected sum is answered while the withdrawal is not over.
use super::*;
use fly_paycore_exchange_pipe::{WithdrawalRow, WithdrawalStatus};
use std::collections::BTreeSet;

/// Unfinished ones at once, and finished ones kept to be read.
const MOST_OPEN: usize = 4;
const MOST_KEPT: usize = 12;
/// Answered payments of one withdrawal that may be unfinished at once. The
/// exchange may send it anew, and anybody may ask with the same sum: the oldest
/// is then given up for the newest. One that is paid after all is still found.
const MOST_ANSWERS: usize = 3;
/// A request is answered at once, or somebody else's of the same sum would hold
/// the few places against the true one. Only after so many answers in one run
/// is there a pause between them.
const FREE_ANSWERS: u32 = 200;
const ANSWER_PAUSE: Duration = Duration::from_secs(20);
/// How long the terms on the screen may be ordered.
const DRAFT_LIFE: Duration = Duration::from_secs(600);
/// A withdrawal the owner may stop following: before that an answer may still come.
const CLOSE_SECS: u64 = 600;
/// How long the owner's word holds.
const ANSWER_SECS: u64 = 7 * 24 * 3600;
/// A request without an answer is looked for in the list; after this long a
/// list without it means that it was not made. By the calendar and by a clock
/// that nobody sets: the owner may correct the date meanwhile (ADR-093).
const LOST_SECS: u64 = 120;
const LIST_EVERY: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stand {
    /// Asked for; no answer yet, or it was lost.
    Unknown,
    Requested,
    Sending,
    NeedsReview,
    Sent,
    Failed,
    /// The exchange has no such withdrawal.
    Absent,
}

impl Stand {
    fn over(self) -> bool {
        matches!(self, Self::Sent | Self::Failed | Self::Absent)
    }

    fn of(status: WithdrawalStatus) -> Option<Self> {
        Some(match status {
            WithdrawalStatus::Requested => Self::Requested,
            WithdrawalStatus::Sending => Self::Sending,
            WithdrawalStatus::Sent => Self::Sent,
            WithdrawalStatus::Failed => Self::Failed,
            WithdrawalStatus::NeedsReview => Self::NeedsReview,
            WithdrawalStatus::Other => return None,
        })
    }

    fn word(status: &str) -> Self {
        match status {
            "sending" => Self::Sending,
            "sent" => Self::Sent,
            "failed" => Self::Failed,
            "needs_review" => Self::NeedsReview,
            _ => Self::Requested,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TorWithdrawal {
    /// This wallet's own name for it.
    key: String,
    owner: Option<String>,
    amount: Amount,
    receive: Amount,
    address: String,
    /// To this wallet, which then has to answer.
    own: bool,
    /// The highest number the account had before this one.
    after: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    stand: Stand,
    at: u64,
    /// The payments answered for it, the newest last. Written before the answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    slates: Vec<String>,
}

impl TorWithdrawal {
    /// The wallet still answers for it: its file does not go to another device.
    /// One whose time is over holds nothing back.
    pub(super) fn holds_transfer(&self, now: u64) -> bool {
        !self.stand.over() && now.saturating_sub(self.at) <= ANSWER_SECS
    }

    fn awaited(&self, now: u64) -> bool {
        self.own && self.holds_transfer(now)
    }
}

/// What the owner reads before the code is asked for.
pub(super) struct TorDraft {
    id: String,
    amount: Amount,
    /// Set by the exchange's answer.
    terms: Option<(Amount, Amount, u64)>,
    address: String,
    own: bool,
    made: Instant,
}

/// A Mainnet address of a Grin wallet, its checksum included.
fn grin_address(text: &str) -> bool {
    use bech32::{FromBase32, Variant};
    let Ok((prefix, data, Variant::Bech32)) = bech32::decode(text) else { return false };
    text.len() == 63 && prefix == "grin" && Vec::<u8>::from_base32(&data).is_ok_and(|key| key.len() == 32)
}

fn result(bridge: &mut dyn Wallet, method: &str, params: Value) -> Option<Value> {
    let line = json!({"jsonrpc":"2.0","id":0,"method":method,"params":params}).to_string();
    let mut reply: Value = serde_json::from_str(&bridge.call(&line)).ok()?;
    reply.get_mut("result").map(Value::take)
}

impl Service {
    fn mine(&self, one: &TorWithdrawal) -> bool {
        one.owner.as_ref().is_none_or(|owner| self.active_owner.as_ref() == Some(owner))
    }

    pub(super) fn tor_view(&self) -> Value {
        let draft = self.tor_draft.as_ref().filter(|draft| self.signed_in && self.clock.since(draft.made) < DRAFT_LIFE).map(|draft| {
            json!({"draft_id":draft.id,"amount":draft.amount,"address":draft.address,"own":draft.own,
                "ready":draft.terms.is_some(),"fee":draft.terms.map(|t| t.0),"receive":draft.terms.map(|t| t.1)})
        });
        // those of another account too: they are this wallet's, and may be closed
        let now = now();
        let list: Vec<Value> = self.saved.by_tor.iter().rev().filter(|_| self.signed_in).map(|one| {
            json!({"key":one.key,"id":one.id,"amount":one.amount,"receive":one.receive,"address":one.address,"own":one.own,
                "stand":one.stand,"at":one.at,"answered":!one.slates.is_empty(),"awaited":one.awaited(now),"other":!self.mine(one),
                "over":one.stand.over(),"closable":one.stand.over() || now.saturating_sub(one.at) >= CLOSE_SECS})
        }).collect();
        json!({"draft":draft,"list":list,"said":self.tor_said})
    }

    /// Checks everything that can be checked and asks the exchange for its fee.
    /// Nothing is ordered.
    pub(super) fn tor_prepare(&mut self, bridge: &mut dyn Wallet, params: &Value) -> Result<Value, HostFail> {
        self.connection();
        self.tor_said = None;
        self.tor_draft = None;
        let amount: Amount = field(params, "amount")?.parse().map_err(|_| bad_params("amount"))?;
        let mine = result(bridge, "paycore.address", json!({}))
            .and_then(|it| it.get("slatepack")?.as_str().map(str::to_owned)).unwrap_or_default();
        // "own": the owner chose this wallet and typed no address
        let address = match field(params, "address")?.trim() {
            "own" => mine.clone(),
            typed => typed.to_ascii_lowercase(),
        };
        if !grin_address(&address) {
            return Err(error("exchange_address"));
        }
        let Some(minimum) = self.asset_amount("min_withdrawal").filter(|_| self.funding_can_start() && self.asset_open("withdrawal")) else {
            return Err(error("exchange_withdraw_unavailable"));
        };
        if amount < minimum {
            return Err(error("exchange_tor_minimum"));
        }
        if funding::nano(amount).is_none() || self.active_owner.is_none() {
            return Err(error("exchange_withdraw_unavailable"));
        }
        let now = now();
        let open = |one: &&TorWithdrawal| self.mine(one) && one.holds_transfer(now);
        if self.saved.by_tor.iter().filter(open).count() >= MOST_OPEN {
            return Err(error("exchange_tor_many"));
        }
        // two of the same sum to one address could not be told apart
        if self.saved.by_tor.iter().filter(open).any(|one| one.amount == amount && one.address == address) {
            return Err(error("exchange_tor_same"));
        }
        let own = address == mine;
        if own {
            listening(bridge)?;
        }
        let draft = TorDraft { id: review_id()?, amount, terms: None, address, own, made: self.clock.now() };
        let status = self.start(Work::TorQuote, Request::TorWithdrawalQuote { amount });
        if status.is_ok() { self.tor_draft = Some(draft); }
        status.map(|_| self.status())
    }

    pub(super) fn tor_discard(&mut self) -> Value {
        self.tor_draft = None;
        self.status()
    }

    /// The owner read the terms and gave a fresh code.
    pub(super) fn tor_confirm(&mut self, bridge: &mut dyn Wallet, draft_id: &str, totp: Secret) -> Result<Value, HostFail> {
        self.connection();
        let Some(draft) = self.tor_draft.as_ref().filter(|draft| draft.id == draft_id && self.clock.since(draft.made) < DRAFT_LIFE) else {
            return Err(error("exchange_review_required"));
        };
        let Some((_, receive, after)) = draft.terms else { return Err(error("exchange_review_required")) };
        if !self.funding_can_start() || self.active_owner.is_none() || !six_digit_code(totp.expose()) {
            return Err(error("exchange_withdraw_unavailable"));
        }
        if draft.own {
            listening(bridge)?;
        }
        let one = TorWithdrawal {
            key: review_id()?,
            owner: self.active_owner.clone(), amount: draft.amount, receive, address: draft.address.clone(), own: draft.own,
            after, id: None, stand: Stand::Unknown, at: now(), slates: Vec::new(),
        };
        let request = Request::TorWithdrawal { amount: one.amount, receive, address: one.address.clone(), totp };
        // On the disk before it is asked for: a lost answer is looked for later.
        let mut saved = self.saved.copy();
        saved.by_tor.push(one);
        while saved.by_tor.len() > MOST_KEPT {
            let Some(oldest) = saved.by_tor.iter().position(|one| one.stand.over()) else { break };
            saved.by_tor.remove(oldest);
        }
        self.save(saved)?;
        self.tor_draft = None;
        self.tor_doubt_since = Some(self.clock.now());
        let status = self.start(Work::TorWithdraw, request);
        if status.is_err() { self.tor_not_made("not_sent"); }
        self.tor_expect(bridge);
        status.map(|_| self.status())
    }

    /// The owner no longer follows one: a finished one, or one the exchange says
    /// nothing more about. Nothing is cancelled there.
    pub(super) fn tor_close(&mut self, bridge: &mut dyn Wallet, params: &Value) -> Result<Value, HostFail> {
        let key = field(params, "key")?;
        if params.get("confirmed").and_then(Value::as_bool) != Some(true) {
            return Err(error("exchange_review_required"));
        }
        let mut saved = self.saved.copy();
        let before = saved.by_tor.len();
        let now = now();
        saved.by_tor.retain(|one| one.key != key || !(one.stand.over() || now.saturating_sub(one.at) >= CLOSE_SECS));
        if saved.by_tor.len() == before || matches!(self.work, Some(Work::TorWithdraw)) {
            return Err(error("exchange_withdraw_unavailable"));
        }
        self.save(saved)?;
        self.tor_expect(bridge);
        Ok(self.status())
    }

    /// The last one was never ordered, and why.
    pub(super) fn tor_not_made(&mut self, said: &'static str) {
        self.tor_said = Some(said);
        let mut saved = self.saved.copy();
        if saved.by_tor.last().is_some_and(|one| one.stand == Stand::Unknown && one.id.is_none()) {
            saved.by_tor.pop();
            let _ = self.save(saved);
        }
    }

    pub(super) fn tor_quoted(&mut self, amount: Amount, fee: Amount, receive: Amount, last_id: u64) {
        if let Some(draft) = self.tor_draft.as_mut()
            .filter(|draft| draft.amount == amount && receive.checked_add(fee) == Some(amount))
        {
            draft.terms = Some((fee, receive, last_id));
        } else {
            self.tor_draft = None;
        }
    }

    pub(super) fn tor_made(&mut self, id: u64, status: &str, receive: Amount) {
        let mut saved = self.saved.copy();
        if let Some(one) = saved.by_tor.last_mut().filter(|one| one.id.is_none() && one.receive == receive && id > one.after) {
            one.id = Some(id);
            one.stand = Stand::word(status);
            let _ = self.save(saved);
        }
        self.tor_read_at = None;
        self.reread_balances = true;
    }

    /// What the exchange's list says of those that are not over, and of one it
    /// did not have before: its request may have come late.
    pub(super) fn tor_listed(&mut self, rows: &[WithdrawalRow], now: u64) {
        let doubt = *self.tor_doubt_since.get_or_insert(self.clock.now());
        let looked = self.clock.since(doubt) >= Duration::from_secs(LOST_SECS);
        let mut saved = self.saved.copy();
        let mut taken: BTreeSet<u64> = saved.by_tor.iter().filter_map(|one| one.id).collect();
        for at in 0..saved.by_tor.len() {
            let Some(one) = saved.by_tor.get_mut(at).filter(|one| !one.stand.over() || one.stand == Stand::Absent) else { continue };
            if one.owner.as_ref().is_some_and(|owner| self.active_owner.as_ref() != Some(owner)) { continue; }
            let row = match one.id {
                Some(id) => rows.iter().find(|row| row.id == id),
                // the oldest after ours, should there be another of the same kind
                None => rows.iter().rev().find(|row| row.id > one.after && !taken.contains(&row.id)
                    && row.amount == one.amount && row.address == one.address),
            };
            if let Some(row) = row {
                taken.insert(row.id);
                one.id = Some(row.id);
                if let Some(stand) = Stand::of(row.status) { one.stand = stand; }
            } else if one.id.is_none() && looked && now.saturating_sub(one.at) >= LOST_SECS
                // one that may be it, though its address cannot be read, leaves the doubt
                && !rows.iter().any(|row| row.id > one.after && !taken.contains(&row.id) && !row.by_hand
                    && row.amount == one.amount && row.address.is_empty())
            {
                one.stand = Stand::Absent;
            }
        }
        if saved.by_tor != self.saved.by_tor {
            if saved.by_tor.iter().any(|one| one.stand.over()) { self.reread_balances = true; }
            let _ = self.save(saved);
        }
    }

    pub(super) fn tor_list_due(&mut self) -> bool {
        let now = now();
        let due = self.saved.by_tor.iter().any(|one| self.mine(one)
            && (!one.stand.over() || one.stand == Stand::Absent && now.saturating_sub(one.at) < CLOSE_SECS))
            && self.tor_read_at.is_none_or(|at| self.clock.since(at) >= LIST_EVERY);
        if due { self.tor_read_at = Some(self.clock.now()); }
        due
    }

    /// Withdrawals to this wallet that may be paid now, with their sums.
    fn tor_awaited(&self) -> impl Iterator<Item = (usize, u64)> + '_ {
        self.saved.by_tor.iter().enumerate()
            .filter(|(_, one)| one.awaited(now()))
            .filter_map(|(at, one)| Some((at, funding::nano(one.receive)?)))
    }

    /// Finished ones are kept for a week, to be read.
    fn tor_forget_old(&mut self) {
        let since = now().saturating_sub(ANSWER_SECS);
        let old = |one: &TorWithdrawal| one.stand.over() && one.at < since;
        if self.saved.by_tor.iter().any(old) {
            let mut saved = self.saved.copy();
            saved.by_tor.retain(|one| !old(one));
            let _ = self.save(saved);
        }
    }

    /// The wallet keeps a place for a payment of each expected sum.
    pub(super) fn tor_expect(&mut self, bridge: &mut dyn Wallet) {
        if self.tor_told.is_none() { self.tor_forget_old(); }
        let sums: BTreeSet<u64> = self.tor_awaited().map(|(_, sum)| sum).collect();
        if self.tor_told.as_ref() != Some(&sums) {
            bridge.expect_withdrawals(sums.clone());
            self.tor_told = Some(sums);
        }
    }

    /// Answers the exchange's payment. Runs whatever the exchange program does:
    /// the payment comes to the wallet's own address.
    pub(super) fn tor_receive(&mut self, bridge: &mut dyn Wallet) {
        self.tor_expect(bridge);
        // the rules of the till: a verified tip, and a wallet its owner did not lock
        if self.tor_told.as_ref().is_none_or(BTreeSet::is_empty) || !bridge.may_answer() { return; }
        let Some(status) = result(bridge, "paycore.onion.status", json!({})) else { return };
        for ask in status.get("asks").and_then(Value::as_array).into_iter().flatten() {
            let Some((id, slate, sum)) = (|| Some((ask.get("id")?.as_u64()?, ask.get("slate_id")?.as_str()?,
                ask.get("amount")?.as_str()?.parse::<u64>().ok()?)))() else { continue };
            let Some((at, _)) = self.tor_awaited().find(|(_, awaited)| *awaited == sum) else { continue };
            if self.tor_tried.contains(&id) { continue; }
            let mut saved = self.saved.copy();
            let Some(one) = saved.by_tor.get_mut(at) else { continue };
            // The same payment asked for again gets the same answer. A new one is
            // written first: what was answered is never forgotten.
            let new = !one.slates.iter().any(|known| known == slate);
            let mut given_up = None;
            if new {
                if one.slates.len() >= MOST_ANSWERS {
                    if self.tor_answers >= FREE_ANSWERS && self.tor_answered_at.is_some_and(|at| self.clock.since(at) < ANSWER_PAUSE) { continue; }
                    given_up = Some(one.slates.remove(0));
                }
                one.slates.push(slate.to_owned());
                if self.save(saved).is_err() { return; }
            }
            if let Some(old) = given_up {
                // refused for one that is in the chain already: then it stays as it is
                let _ = result(bridge, "paycore.receive.abandon", json!({"slate_id":old}));
            }
            self.tor_tried.insert(id);
            if result(bridge, "paycore.onion.accept", json!({"id":id,"slate_id":slate})).is_some() {
                self.tor_answered_at = Some(self.clock.now());
                self.tor_answers = self.tor_answers.saturating_add(1);
                self.tor_read_at = None;
            } else if new {
                // not answered, and not said to be
                let mut saved = self.saved.copy();
                if let Some(one) = saved.by_tor.get_mut(at) { one.slates.retain(|known| known != slate); }
                if self.save(saved).is_err() { return; }
            }
        }
        // numbers of requests are not used twice while they matter
        while self.tor_tried.len() > 64 { self.tor_tried.pop_first(); }
    }
}

/// The exchange must find this wallet at its address, and the wallet must be
/// allowed to answer.
fn listening(bridge: &mut dyn Wallet) -> Result<(), HostFail> {
    let overview = result(bridge, "paycore.info", json!({}));
    if overview.as_ref().and_then(|it| it.get("words_due")).and_then(Value::as_bool) != Some(false) {
        return Err(error("exchange_words_first"));
    }
    let up = result(bridge, "paycore.onion.status", json!({}))
        .is_some_and(|it| it.get("phase").and_then(Value::as_str) == Some("listening"));
    if !up { return Err(error("exchange_not_listening")); }
    if bridge.may_answer() { Ok(()) } else { Err(error("exchange_chain_behind")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checked::{Checked, TestResult};

    const OWN: &str = "own";

    /// The wallet in these tests: listening or not, with payments waiting.
    #[derive(Default)]
    struct Fake {
        address: String,
        words_due: bool,
        deaf: bool,
        behind: bool,
        refuses: bool,
        abandoned: usize,
        asks: Vec<(u64, String, u64)>,
        accepted: Vec<String>,
        expected: BTreeSet<u64>,
    }

    impl Wallet for Fake {
        fn call(&mut self, request: &str) -> String {
            let request: Value = serde_json::from_str(request).unwrap_or_default();
            let result = match request.get("method").and_then(Value::as_str) {
                Some("paycore.address") => json!({"address":"00","slatepack":self.address}),
                Some("paycore.info") => json!({"words_due":self.words_due}),
                Some("paycore.onion.status") => json!({"phase":if self.deaf { "up" } else { "listening" },
                    "asks":self.asks.iter().map(|(id, slate, sum)| json!({"id":id,"slate_id":slate,"amount":sum.to_string()})).collect::<Vec<_>>()}),
                Some("paycore.receive.abandon") => { self.abandoned += 1; json!({}) }
                Some("paycore.onion.accept") if self.refuses => return String::new(),
                Some("paycore.onion.accept") => {
                    let slate = request.pointer("/params/slate_id").and_then(Value::as_str).unwrap_or_default().to_owned();
                    self.asks.retain(|(_, known, _)| *known != slate);
                    self.accepted.push(slate);
                    json!({"reply_queued":true})
                }
                _ => return String::new(),
            };
            json!({"jsonrpc":"2.0","id":0,"result":result}).to_string()
        }
        fn through(&mut self, _: &str, _: Value) -> Result<Value, HostFail> { Ok(json!({})) }
        fn expect_withdrawals(&mut self, sums: BTreeSet<u64>) { self.expected = sums; }
        fn may_answer(&self) -> bool { !self.behind }
    }

    fn address(byte: u8) -> TestResult<String> {
        use bech32::ToBase32;
        Ok(bech32::encode("grin", [byte; 32].to_base32(), bech32::Variant::Bech32).ok().checked()?)
    }

    fn service() -> TestResult<(tempfile::TempDir, Service)> {
        let (home, places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let mut service = Service::new(&places, &secrets);
        service.active_owner = Some(OWN.into());
        Ok((home, service))
    }

    fn ordered(service: &mut Service, to: &str, own: bool, at: u64) -> TestResult {
        let mut saved = service.saved.copy();
        saved.by_tor.push(TorWithdrawal {
            key: "k".into(), owner: Some(OWN.into()), amount: "5000".parse().checked()?, receive: "4984.98".parse().checked()?,
            address: to.into(), own, after: 7, id: None, stand: Stand::Unknown, at, slates: Vec::new(),
        });
        service.save(saved).map_err(|e| e.kind)?;
        // looked for long enough in this run
        let hands = fly_paycore_clock::FakeClock::new();
        service.clock = hands.clock();
        service.tor_doubt_since = Some(service.clock.now());
        hands.advance(Duration::from_secs(LOST_SECS));
        Ok(())
    }

    /// The date corrected right after the order is not two minutes of looking,
    /// and what the exchange lists late is found after all.
    #[test]
    fn a_corrected_date_does_not_end_the_search_and_a_late_one_is_found() -> TestResult {
        let to = address(5)?;
        let (_home, mut service) = service()?;
        ordered(&mut service, &to, false, 1000)?;
        let hands = fly_paycore_clock::FakeClock::new();
        service.clock = hands.clock();
        service.tor_doubt_since = None;
        service.tor_listed(&[], 1000 + 24 * 3600);
        hands.advance(Duration::from_secs(LOST_SECS - 1));
        service.tor_listed(&[], 1000 + 24 * 3600);
        assert_eq!(stand(&service), Some((None, Stand::Unknown)));
        hands.advance(Duration::from_secs(1));
        service.tor_listed(&[], 1000 + 24 * 3600);
        assert_eq!(stand(&service), Some((None, Stand::Absent)));
        service.tor_listed(&[row(8, &to, WithdrawalStatus::Sent)?], 1000 + 24 * 3600);
        assert_eq!(stand(&service), Some((Some(8), Stand::Sent)));
        Ok(())
    }

    fn row(id: u64, to: &str, status: WithdrawalStatus) -> TestResult<WithdrawalRow> {
        Ok(WithdrawalRow { id, amount: "5000".parse().checked()?, address: to.into(), by_hand: false, status })
    }

    fn stand(service: &Service) -> Option<(Option<u64>, Stand)> {
        service.saved.by_tor.last().map(|one| (one.id, one.stand))
    }

    #[test]
    fn only_a_whole_mainnet_address_is_taken() -> TestResult {
        let good = address(9)?;
        assert!(grin_address(&good));
        let mut typo = good.clone();
        let last = typo.pop().checked()?;
        typo.push(if last == 'q' { 'p' } else { 'q' });
        assert!(!grin_address(&typo) && !grin_address(good.get(..62).checked()?));
        assert!(!grin_address(&good.replacen("grin", "tgrin", 1)) && !grin_address(""));
        Ok(())
    }

    /// The word of the owner covers the ordered sum and nothing else.
    #[test]
    fn exactly_the_ordered_sum_is_answered_and_only_while_it_is_awaited() -> TestResult {
        let (_home, mut service) = service()?;
        let own = address(1)?;
        ordered(&mut service, &own, true, now())?;
        let sum = 4_984_980_000_000;
        let mut wallet = Fake { asks: vec![(1, "aa".into(), sum + 1), (2, "bb".into(), sum)], ..Fake::default() };
        service.tor_receive(&mut wallet);
        assert_eq!((wallet.accepted.as_slice(), &wallet.expected), (["bb".to_owned()].as_slice(), &BTreeSet::from([sum])));
        assert_eq!(wallet.asks.len(), 1, "the other sum waits for the owner");
        // the exchange may send it anew; a flood of the same sum neither fills the
        // wallet nor keeps the true one out
        for n in 0..10u64 {
            wallet.asks.push((10 + n, format!("again{n}"), sum));
            service.tor_receive(&mut wallet);
        }
        assert_eq!((wallet.accepted.len(), wallet.abandoned, wallet.asks.len()), (11, 8, 1));
        wallet.asks.push((40, "true".into(), sum));
        service.tor_receive(&mut wallet);
        assert_eq!((wallet.accepted.last().map(String::as_str), wallet.abandoned), (Some("true"), 9));
        assert_eq!(service.saved.by_tor[0].slates.len(), MOST_ANSWERS);
        // asked for again, the same payment is answered at once
        wallet.asks.push((41, "true".into(), sum));
        service.tor_receive(&mut wallet);
        assert_eq!((wallet.accepted.len(), wallet.abandoned), (13, 9));
        // without end it is slowed down
        service.tor_answers = FREE_ANSWERS;
        wallet.asks.push((42, "late".into(), sum));
        service.tor_receive(&mut wallet);
        assert_eq!(wallet.accepted.len(), 13);
        service.tor_answered_at = Instant::now().checked_sub(ANSWER_PAUSE);
        service.tor_receive(&mut wallet);
        assert_eq!(wallet.accepted.last().map(String::as_str), Some("late"));
        // an answer that failed is not said to have been given; a wallet that is
        // behind or locked waits, and then answers the same request
        let (_home, mut service) = self::service()?;
        ordered(&mut service, &own, true, now())?;
        let mut wallet = Fake { asks: vec![(1, "aa".into(), sum)], refuses: true, behind: true, ..Fake::default() };
        service.tor_receive(&mut wallet);
        assert!(service.tor_tried.is_empty());
        wallet.behind = false;
        service.tor_receive(&mut wallet);
        assert!(service.tor_tried.contains(&1) && service.saved.by_tor[0].slates.is_empty());
        // over: nothing is awaited any more
        let (_home, mut service) = self::service()?;
        ordered(&mut service, &own, true, now())?;
        service.tor_listed(&[row(8, &own, WithdrawalStatus::Sent)?], now());
        let mut wallet = Fake { asks: vec![(1, "aa".into(), sum)], ..Fake::default() };
        service.tor_receive(&mut wallet);
        assert!(wallet.accepted.is_empty() && wallet.expected.is_empty());
        // too long ago, and one to somebody else's address
        for (own, at) in [(true, now() - ANSWER_SECS - 1), (false, now())] {
            let (_home, mut service) = self::service()?;
            ordered(&mut service, &address(2)?, own, at)?;
            service.tor_receive(&mut wallet);
            assert!(wallet.accepted.is_empty());
        }
        Ok(())
    }

    #[test]
    fn a_lost_answer_is_looked_for_and_never_repeated() -> TestResult {
        let to = address(3)?;
        let (_home, mut service) = service()?;
        ordered(&mut service, &to, false, 1000)?;
        // an older one of the same kind, another address and another sum are not it
        let mut others = vec![row(7, &to, WithdrawalStatus::Sent)?, row(9, &address(4)?, WithdrawalStatus::Sent)?];
        others.push(WithdrawalRow { amount: "1".parse().checked()?, ..row(10, &to, WithdrawalStatus::Sent)? });
        service.tor_listed(&others, 1000 + LOST_SECS - 1);
        assert_eq!(stand(&service), Some((None, Stand::Unknown)));
        others.insert(0, row(11, &to, WithdrawalStatus::NeedsReview)?);
        service.tor_listed(&others, 1000 + LOST_SECS + 1);
        assert_eq!(stand(&service), Some((Some(11), Stand::NeedsReview)));
        service.tor_listed(&[], u64::MAX);
        assert_eq!(stand(&service), Some((Some(11), Stand::NeedsReview)), "a short list ends nothing");
        service.tor_listed(&[row(11, &to, WithdrawalStatus::Failed)?], u64::MAX);
        assert_eq!(stand(&service), Some((Some(11), Stand::Failed)));
        // a row that may be it, with an address that cannot be read, leaves the doubt
        let (_home, mut service) = self::service()?;
        ordered(&mut service, &to, false, 1000)?;
        let masked = WithdrawalRow { address: String::new(), ..row(12, &to, WithdrawalStatus::Sent)? };
        service.tor_listed(std::slice::from_ref(&masked), u64::MAX);
        assert_eq!(stand(&service), Some((None, Stand::Unknown)));
        service.tor_listed(&[WithdrawalRow { by_hand: true, ..masked }], u64::MAX);
        assert_eq!(stand(&service), Some((None, Stand::Absent)));
        // another account's list says nothing about it
        let (_home, mut service) = self::service()?;
        ordered(&mut service, &to, false, 1000)?;
        service.active_owner = Some("somebody".into());
        service.tor_listed(&[], u64::MAX);
        assert_eq!(stand(&service), Some((None, Stand::Unknown)));
        service.active_owner = Some(OWN.into());
        service.tor_listed(&[], 1000 + LOST_SECS);
        assert_eq!(stand(&service), Some((None, Stand::Absent)));
        Ok(())
    }

    #[test]
    fn what_was_not_ordered_leaves_nothing_and_a_doubt_stays() -> TestResult {
        for (response, left) in [
            (Response::WithdrawalNotStarted { code: ErrorCode::Unavailable }, false),
            (Response::error(ErrorCode::Rejected), false),
            (Response::error(ErrorCode::SessionExpired), false),
            (Response::WithdrawalNotStarted { code: ErrorCode::Invalid }, false),
            (Response::error(ErrorCode::OutcomeUnknown), true),
            (Response::error(ErrorCode::RateLimited), true),
        ] {
            let (_home, mut service) = service()?;
            ordered(&mut service, &address(5)?, false, now())?;
            service.work = Some(Work::TorWithdraw);
            service.answered(&mut Fake::default(), Some(Ok(response)));
            assert_eq!(service.saved.by_tor.len(), usize::from(left));
            assert!(service.transfer_section(false).is_err() == left, "an open one stays with its wallet");
        }
        let (_home, mut service) = service()?;
        ordered(&mut service, &address(5)?, false, now())?;
        service.work = Some(Work::TorWithdraw);
        service.answered(&mut Fake::default(), Some(Ok(Response::WithdrawalSubmitted {
            withdrawal_id: 12, status: "requested".into(), fee: "15.02".parse().checked()?, receive: "4984.98".parse().checked()?,
        })));
        assert_eq!(stand(&service), Some((Some(12), Stand::Requested)));
        Ok(())
    }

    #[test]
    fn a_wallet_that_cannot_answer_does_not_order_to_itself() -> TestResult {
        let mut wallet = Fake::default();
        assert!(listening(&mut wallet).is_ok());
        wallet.deaf = true;
        assert_eq!(listening(&mut wallet).err().map(|e| e.kind).as_deref(), Some("exchange_not_listening"));
        wallet.deaf = false;
        wallet.behind = true;
        assert_eq!(listening(&mut wallet).err().map(|e| e.kind).as_deref(), Some("exchange_chain_behind"));
        wallet.words_due = true;
        assert_eq!(listening(&mut wallet).err().map(|e| e.kind).as_deref(), Some("exchange_words_first"));
        Ok(())
    }

    /// The terms belong to the session they were read in, and not for ever.
    #[test]
    fn terms_end_with_the_session_and_with_time() -> TestResult {
        let (_home, mut service) = service()?;
        service.signed_in = true;
        let draft = |made| TorDraft { id: "d".into(), amount: Amount::ZERO, terms: None, address: String::new(), own: false, made };
        service.tor_draft = Some(draft(Instant::now()));
        assert!(service.tor_view()["draft"].is_object());
        service.forget_account();
        assert!(service.tor_draft.is_none());
        service.signed_in = true;
        service.tor_draft = Some(draft(Instant::now().checked_sub(DRAFT_LIFE).checked()?));
        assert!(service.tor_view()["draft"].is_null());
        let code = Secret::new("123456".into());
        assert!(service.tor_confirm(&mut Fake::default(), "d", code).is_err() && service.saved.by_tor.is_empty());
        Ok(())
    }

    #[test]
    fn a_stuck_one_is_closed_by_the_owner_and_holds_nothing_back_for_ever() -> TestResult {
        let (_home, mut service) = service()?;
        service.signed_in = true;
        ordered(&mut service, &address(6)?, true, now())?;
        let sure = json!({"key":"k","confirmed":true});
        assert!(service.tor_close(&mut Fake::default(), &sure).is_err(), "an answer may still come");
        service.saved.by_tor[0].at = now() - CLOSE_SECS;
        assert!(service.tor_close(&mut Fake::default(), &json!({"key":"k"})).is_err());
        // another account's one is seen and closed as well
        service.active_owner = Some("somebody".into());
        assert_eq!(service.tor_view()["list"][0]["other"], true);
        assert!(service.saved.by_tor[0].holds_transfer(now()));
        assert!(!service.saved.by_tor[0].holds_transfer(now() + ANSWER_SECS + 1));
        assert!(service.tor_close(&mut Fake::default(), &sure).is_ok() && service.saved.by_tor.is_empty());
        Ok(())
    }

    #[test]
    fn a_finished_one_is_forgotten_after_a_week() -> TestResult {
        let (_home, mut service) = service()?;
        for (at, stand) in [(1, Stand::Sent), (now(), Stand::Failed), (1, Stand::NeedsReview)] {
            ordered(&mut service, &address(7)?, false, at)?;
            service.saved.by_tor.last_mut().checked()?.stand = stand;
        }
        service.tor_receive(&mut Fake::default());
        assert_eq!(service.saved.by_tor.iter().map(|one| one.stand).collect::<Vec<_>>(), [Stand::Failed, Stand::NeedsReview]);
        Ok(())
    }
}
