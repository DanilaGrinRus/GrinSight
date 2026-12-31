//! Live, transport-authenticated comparison of the existing K199 words.
//! Live results and manual comparison notices never add a trust mark.
//! Roles alternate the six words, then the initiator acknowledges the sixth.
//! A fresh challenge from the responder prevents a stored transcript from
//! completing a new check even after the responder restarts.
use super::{hex, no_mailbox, unhex, Bridge, Fail};
use crate::ports::{Envelope, Incoming, Mailbox, Published};
use fly_paycore_store::{Dir, Guard};
use fly_paycore_wallet::{CoreError, MAX_CONTACTS, MESSAGE_PREFIX};
use grin_keychain::Keychain;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

/// A reserved body within the normal authenticated, encrypted chat envelope.
pub(super) const PREFIX: &str = "\x1eGrinSight-contact-check-v1\n";
const TTL: Duration = Duration::from_secs(300);
const NOTICE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const CLOCK_SKEW: u64 = 60;
const RECENT_LIMIT: usize = 256;
type Peer = [u8; 32];
type Nonce = [u8; 16];
const NONE: Nonce = [0; 16];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Word(u8),
    Ack,
    Wrong,
    Marked,
}

impl Step {
    fn from_number(number: &str) -> Option<Self> {
        match number {
            "1" => Some(Self::Word(1)),
            "2" => Some(Self::Word(2)),
            "3" => Some(Self::Word(3)),
            "4" => Some(Self::Word(4)),
            "5" => Some(Self::Word(5)),
            "6" => Some(Self::Word(6)),
            "7" => Some(Self::Ack),
            "8" => Some(Self::Wrong),
            "9" => Some(Self::Marked),
            _ => None,
        }
    }

    fn number(self) -> u8 {
        match self {
            Self::Word(n) => n,
            Self::Ack => 7,
            Self::Wrong => 8,
            Self::Marked => 9,
        }
    }

    fn after(self) -> Option<Self> {
        match self {
            Self::Word(6) => Some(Self::Ack),
            Self::Word(n @ 1..=5) => Some(Self::Word(n.checked_add(1)?)),
            _ => None,
        }
    }

    fn word(self, words: &[String]) -> Option<&str> {
        match self {
            Self::Word(n) => words.get(usize::from(n.checked_sub(1)?)).map(String::as_str),
            Self::Ack | Self::Wrong => Some("-"),
            Self::Marked => words.first().map(String::as_str),
        }
    }
}

struct Frame {
    token: Nonce,
    challenge: Nonce,
    started: u64,
    step: Step,
    word: String,
}

impl Frame {
    fn read(text: &str) -> Option<Self> {
        let body = text.strip_prefix(PREFIX)?;
        if body.len() > 112 { return None; }
        let nonce = |word: &str| {
            if word.len() != 32 || !word.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
                return None;
            }
            <Nonce>::try_from(unhex(word)?).ok()
        };
        let mut fields = body.split(' ');
        let token = nonce(fields.next()?)?;
        let challenge = nonce(fields.next()?)?;
        let stamp = fields.next()?;
        if stamp.len() > 20 || !stamp.bytes().all(|b| b.is_ascii_digit()) || stamp.starts_with('0') {
            return None;
        }
        let started = stamp.parse().ok()?;
        let step = Step::from_number(fields.next()?)?;
        let word = fields.next()?;
        if fields.next().is_some() || token == NONE || (challenge == NONE) != (step == Step::Word(1)) {
            return None;
        }
        match step {
            Step::Word(_) | Step::Marked if word.is_empty() || word.len() > 12 || !word.bytes().all(|b| b.is_ascii_lowercase()) => return None,
            Step::Ack | Step::Wrong if word != "-" => return None,
            _ => {}
        }
        Some(Self { token, challenge, started, step, word: word.to_owned() })
    }

    fn wire(&self) -> String {
        format!("{MESSAGE_PREFIX}{PREFIX}{} {} {} {} {}", hex(&self.token), hex(&self.challenge),
            self.started, self.step.number(), self.word)
    }
}

fn random_nonce() -> Result<Nonce, CoreError> {
    let mut nonce = NONE;
    getrandom::getrandom(&mut nonce).map_err(|_| CoreError::Rng)?;
    if nonce == NONE { return Err(CoreError::Rng); }
    Ok(nonce)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Expect(Step),
    SendingAck,
    Matches,
    Mismatch,
    Timeout,
}

impl State {
    fn pending(self) -> bool { matches!(self, Self::Expect(_) | Self::SendingAck) }

    fn name(self) -> &'static str {
        match self {
            Self::Expect(_) | Self::SendingAck => "waiting",
            Self::Matches => "matches",
            Self::Mismatch => "mismatch",
            Self::Timeout => "timeout",
        }
    }
}

struct Outbound {
    wire: String,
    envelope: Option<Envelope>,
    due: Instant,
}

impl Outbound {
    fn publish(&mut self, mailbox: &mut dyn Mailbox, peer: &Peer, at: Instant, retry: Duration) -> Option<Published> {
        self.due = at.checked_add(retry.max(Duration::from_millis(300)))?;
        if self.envelope.is_none() {
            self.envelope = mailbox.seal(peer, &self.wire).ok();
        }
        Some(mailbox.publish_chat(self.envelope.as_ref()?))
    }
}

struct Check {
    token: Nonce,
    challenge: Nonce,
    binding: [u8; 32],
    started: u64,
    deadline: Instant,
    state: State,
    words: Vec<String>,
    outbound: Option<Outbound>,
}

impl Check {
    fn queue(&mut self, step: Step, now: Instant) -> Option<()> {
        let word = step.word(&self.words)?.to_owned();
        let frame = Frame { token: self.token, challenge: self.challenge, started: self.started, step, word };
        self.outbound = Some(Outbound { wire: frame.wire(), envelope: None, due: now });
        Some(())
    }

    fn expire(&mut self, now: Instant) {
        if now >= self.deadline {
            self.outbound = None;
            if self.state.pending() { self.state = State::Timeout; }
        }
    }

    fn incoming(&mut self, frame: &Frame, now: Instant) -> Option<State> {
        let State::Expect(expected) = self.state else { return None };
        if frame.token != self.token || frame.started != self.started
            || (frame.step != expected && frame.step != Step::Wrong)
            || (self.challenge != NONE && frame.challenge != self.challenge)
        {
            return None;
        }
        self.challenge = frame.challenge;
        self.outbound = None;
        if frame.step == Step::Wrong {
            self.state = State::Mismatch;
        } else if expected.word(&self.words) != Some(frame.word.as_str()) {
            self.state = State::Mismatch;
            self.queue(Step::Wrong, now)?;
        } else if expected == Step::Ack {
            self.state = State::Matches;
        } else {
            let response = expected.after()?;
            self.queue(response, now)?;
            self.state = match response {
                Step::Ack => State::SendingAck,
                _ => State::Expect(response.after()?),
            };
        }
        Some(self.state)
    }
}

struct Notice {
    binding: [u8; 32],
    deadline: Instant,
    outbound: Outbound,
}

pub(super) enum IncomingPhrase {
    Check(&'static str),
    PeerChecked { address: [u8; 32] },
    Recheck,
}

#[derive(Default)]
pub(super) struct Phrases {
    checks: BTreeMap<Peer, Check>,
    recent: VecDeque<(Peer, Nonce)>,
    notices: BTreeMap<Peer, Notice>,
    notice_tokens: BTreeSet<(Peer, Nonce)>,
}

impl Phrases {
    fn install(&mut self, peer: Peer, check: Check) {
        if self.recent.len() >= RECENT_LIMIT { self.recent.pop_front(); }
        self.recent.push_back((peer, check.token));
        self.checks.insert(peer, check);
    }

    fn expire(&mut self, now: Instant) {
        for check in self.checks.values_mut() { check.expire(now); }
        self.notices.retain(|_, notice| now < notice.deadline);
    }

    pub(super) fn clear_transport(&mut self) {
        self.checks.clear();
        self.recent.clear();
        self.notices.clear();
    }

    fn remember_notice(&mut self, peer: Peer, token: Nonce) -> bool {
        // Keep accepted tokens for the entire unlock, including across a
        // transport restart. A full peer cannot evict another peer's tokens.
        self.notice_tokens.len() < MAX_CONTACTS.saturating_mul(RECENT_LIMIT)
            && self.notice_tokens.range((peer, NONE)..=(peer, [u8::MAX; 16])).count() < RECENT_LIMIT
            && self.notice_tokens.insert((peer, token))
    }
}

impl<D: Dir, G: Guard, K: Keychain> Bridge<D, G, K> {
    pub(super) fn invalidate_contact_phrase(&mut self, key: &Peer) {
        let check = self.phrases.checks.get(key).map(|check| check.binding);
        let notice = self.phrases.notices.get(key).map(|notice| notice.binding);
        if check.is_none() && notice.is_none() { return; }
        let binding = self.core.contact_phrase_binding(key).ok();
        if check.is_some_and(|saved| Some(saved) != binding) {
            self.phrases.checks.remove(key);
        }
        if notice.is_some_and(|saved| Some(saved) != binding) {
            self.phrases.notices.remove(key);
        }
    }

    pub(super) fn set_contact_checked(&mut self, key: Peer, on: bool) -> Result<(), CoreError> {
        let changed = on && self.core.contacts().iter().any(|contact| contact.key == key && !contact.checked);
        self.core.contact_check(&key, on)?;
        // The owner has read the words since: an earlier failure is settled.
        if on && self.phrases.checks.get(&key).is_some_and(|check| check.state == State::Mismatch) {
            self.phrases.checks.remove(&key);
        }
        if !on {
            self.phrases.notices.remove(&key);
        } else if changed {
            self.queue_contact_notice(key);
        }
        Ok(())
    }

    fn queue_contact_notice(&mut self, peer: Peer) -> Option<()> {
        self.mailboxes.nostr.as_ref()?;
        let binding = self.core.contact_phrase_binding(&peer).ok()?;
        let words = self.core.contact_code(&peer).ok()?;
        let now = self.ports.local.now();
        let step = Step::Marked;
        let frame = Frame {
            token: random_nonce().ok()?, challenge: random_nonce().ok()?, started: self.ports.local.unix(),
            step, word: step.word(&words)?.to_owned(),
        };
        self.phrases.notices.insert(peer, Notice {
            binding,
            deadline: now.checked_add(NOTICE_TTL)?,
            outbound: Outbound { wire: frame.wire(), envelope: None, due: now },
        });
        Some(())
    }

    fn read_contact_notice(&mut self, peer: Peer, frame: &Frame) -> Option<IncomingPhrase> {
        self.mailboxes.nostr.as_ref()?;
        let wall = self.ports.local.unix();
        if frame.started > wall.saturating_add(CLOCK_SKEW) || wall.saturating_sub(frame.started) > NOTICE_TTL.as_secs() {
            return None;
        }
        let contact = self.core.contacts().into_iter().find(|contact| contact.key == peer)?;
        let address = contact.address?;
        let words = self.core.contact_code(&peer).ok()?;
        if !self.phrases.remember_notice(peer, frame.token) { return None; }
        if Step::Marked.word(&words) != Some(frame.word.as_str()) {
            return Some(IncomingPhrase::Recheck);
        }
        (!contact.checked).then_some(IncomingPhrase::PeerChecked { address })
    }

    pub(super) fn start_contact_phrase(&mut self, key: Peer) -> Result<Value, Fail> {
        let binding = self.core.contact_phrase_binding(&key)?;
        if self.mailboxes.nostr.is_none() { return Err(no_mailbox()); }
        self.invalidate_contact_phrase(&key);
        let now = self.ports.local.now();
        self.phrases.expire(now);
        if self.phrases.checks.get(&key).is_some_and(|check| check.state.pending()) {
            return Ok(json!({ "check": "waiting" }));
        }
        let mut check = Check {
            token: random_nonce()?, challenge: NONE, binding, started: self.ports.local.unix(),
            deadline: now.checked_add(TTL).ok_or(CoreError::Build)?,
            state: State::Expect(Step::Word(2)), words: self.core.contact_code(&key)?, outbound: None,
        };
        check.queue(Step::Word(1), now).ok_or(CoreError::Build)?;
        self.phrases.install(key, check);
        Ok(json!({ "check": "waiting" }))
    }

    /// The wallets compared the words by themselves, and they were not the same.
    pub fn words_differ(&self, key: &Peer) -> bool {
        self.phrases.checks.get(key).is_some_and(|check| matches!(check.state, State::Mismatch)
            && self.core.contact_phrase_binding(key).ok() == Some(check.binding))
    }

    pub(super) fn contact_phrase_state(
        &self, key: &Peer, has_address: bool, is_nostr: bool, now: Instant,
    ) -> &'static str {
        if !has_address || !is_nostr || self.mailboxes.nostr.is_none() || self.core.identity().is_none() {
            return "unavailable";
        }
        let Some(check) = self.phrases.checks.get(key) else { return "idle" };
        if self.core.contact_phrase_binding(key).ok() != Some(check.binding) { return "idle"; }
        if check.state.pending() && now >= check.deadline { return "timeout"; }
        check.state.name()
    }

    pub(super) fn read_contact_phrase(&mut self, msg: &Incoming, body: &str) -> Option<IncomingPhrase> {
        if self.mailboxes.is_current_glaux(&msg.id) { return None; }
        let frame = Frame::read(body)?;
        let key = msg.from;
        if frame.step == Step::Marked {
            return self.read_contact_notice(key, &frame);
        }
        let now = self.ports.local.now();
        let identity = self.core.identity()?.public;
        let binding = self.core.contact_phrase_binding(&key).ok()?;
        self.invalidate_contact_phrase(&key);
        self.phrases.expire(now);
        if frame.step == Step::Word(1) {
            // The local monotonic clock limits a live attempt. The sender's
            // clock only suppresses replay of starts from old transcripts.
            let wall = self.ports.local.unix();
            if frame.started > wall.saturating_add(CLOCK_SKEW)
                || wall.saturating_sub(frame.started) > TTL.as_secs().saturating_add(CLOCK_SKEW)
                || self.phrases.recent.contains(&(key, frame.token))
            {
                return None;
            }
            if self.phrases.checks.get(&key).is_some_and(|check| check.state.pending()
                && (check.state != State::Expect(Step::Word(2)) || identity < key))
            {
                return None;
            }
            let words = self.core.contact_code(&key).ok()?;
            let correct = frame.step.word(&words) == Some(frame.word.as_str());
            let mut check = Check {
                token: frame.token, challenge: random_nonce().ok()?, binding, started: frame.started,
                deadline: now.checked_add(TTL)?, words,
                state: if correct { State::Expect(Step::Word(3)) } else { State::Mismatch },
                outbound: None,
            };
            check.queue(if correct { Step::Word(2) } else { Step::Wrong }, now)?;
            let state = check.state;
            self.phrases.install(key, check);
            return Some(IncomingPhrase::Check(state.name()));
        }
        self.phrases.checks.get_mut(&key)?.incoming(&frame, now).map(|state| IncomingPhrase::Check(state.name()))
    }

    fn publish_contact_notice(&mut self, at: Instant, force: bool) -> Option<()> {
        let key = self.phrases.notices.iter()
            .filter(|(_, notice)| force || at >= notice.outbound.due)
            .min_by_key(|(_, notice)| notice.outbound.due)
            .map(|(key, _)| *key)?;
        self.invalidate_contact_phrase(&key);
        let notice = self.phrases.notices.get_mut(&key)?;
        let mailbox = self.mailboxes.nostr.as_mut()?;
        if matches!(notice.outbound.publish(mailbox.as_mut(), &key, at, self.publish_retry.0),
            Some(Published::Accepted | Published::Expired))
        {
            self.phrases.notices.remove(&key);
        }
        Some(())
    }

    pub(super) fn publish_contact_phrase(&mut self, at: Instant, force: bool) -> Option<Value> {
        self.phrases.expire(at);
        let Some(key) = self.phrases.checks.iter().find_map(|(key, check)| {
            check.outbound.as_ref().filter(|out| force || at >= out.due).map(|_| *key)
        }) else {
            self.publish_contact_notice(at, force);
            return None;
        };
        self.invalidate_contact_phrase(&key);
        let check = self.phrases.checks.get_mut(&key)?;
        let out = check.outbound.as_mut()?;
        let mailbox = self.mailboxes.nostr.as_mut()?;
        let outcome = out.publish(mailbox.as_mut(), &key, at, self.publish_retry.0)?;
        let now = self.ports.local.now();
        if now >= check.deadline {
            check.expire(now);
            return (check.state == State::Timeout)
                .then(|| json!({ "kind": "contact_phrase", "from": hex(&key), "check": "timeout" }));
        }
        match outcome {
            Published::Accepted => {
                check.outbound = None;
                if check.state == State::SendingAck {
                    check.state = State::Matches;
                    return Some(json!({ "kind": "contact_phrase", "from": hex(&key), "check": "matches" }));
                }
            }
            Published::Expired => {
                check.outbound = None;
                if check.state.pending() {
                    check.state = State::Timeout;
                    return Some(json!({ "kind": "contact_phrase", "from": hex(&key), "check": "timeout" }));
                }
            }
            Published::Unknown | Published::Busy | Published::Full => {}
        }
        None
    }
}
