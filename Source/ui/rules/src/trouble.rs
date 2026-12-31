//! What is wrong right now, what was, and since when: worked out from the
//! wallet process's own answers. A choice of the owner is not a trouble that
//! asks for anything, and silence proves neither a failure nor its end.

/// One of the wallet's helper processes as `host.status` describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Helper {
    /// It is part of this wallet.
    pub configured: bool,
    /// `none`, `starting`, `ready`, `down`.
    pub phase: String,
    /// Why the process does not work, in its own words.
    pub error: String,
    /// What a working process says about itself, in its own words. The
    /// delivery process names what hinders it; the chain process describes
    /// its whole state, hindered or not.
    pub problem: String,
    /// How many times it was started.
    pub starts: u64,
    /// Failures of the process in a row, as the host counts them.
    pub failures: u64,
}

/// What one look at the wallet said, as far as a trouble can be read from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Signs {
    /// `host.status` answered at all.
    pub answered: bool,
    /// `None`: not asked this time, which ends no earlier failure.
    pub history_read: Option<bool>,
    pub contacts_read: Option<bool>,
    pub anchor_failed: Option<bool>,
    pub archive_failed: Option<bool>,
    pub chain: Helper,
    pub transport: Helper,
    /// Relays that do not answer while others do.
    pub transport_notice: String,
    pub onion: Helper,
    /// Why payments sent to an address did not get through.
    pub onion_failed: Vec<String>,
    pub auto_receive_error: String,
    pub wallet_info_answered: bool,
    pub branch_budget_exceeded: bool,
    pub keys_used_elsewhere: bool,
    /// A coin that was spent is on the chain again.
    pub coin_returned: bool,
    /// The wallet's file could not be written.
    pub storage_stopped: bool,
    /// The copy of contacts and messages has not been renewed for a day.
    pub copy_stopped: bool,
    /// The owner switched it off.
    pub tor_off: bool,
    pub nostr_off: bool,
    pub legacy_bridges_unreadable: bool,
    /// The chain process paused for lack of free space.
    pub no_space: bool,
    /// Headers verified from the first block, while that runs.
    pub verified: Option<u64>,
    pub status_answered: bool,
    pub state: Option<String>,
    pub wallet_height: Option<u64>,
    pub selected_height: Option<u64>,
    /// When each step of the check was done.
    pub steps: [Option<u64>; 6],
    pub search: Option<(String, Option<u64>, u64)>,
    /// Connected nodes, and whether they are reached over Tor.
    pub peers: Option<(u64, bool)>,
    /// This device's clock is wrong, and the chain goes by the time of others.
    pub clock_wrong: bool,
    /// A file of the owner's had asked for a stricter check, which is gone.
    pub stricter_ended: bool,
}

/// Something the signs can be read from.
pub trait Report {
    /// The signs of this look.
    fn signs(&self) -> Signs;
}

impl Report for Signs {
    fn signs(&self) -> Signs { self.clone() }
}

/// What can be wrong, as far as the wallet process tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The wallet process does not answer.
    NoAnswer,
    /// The owner chose to stay offline.
    OfflineConnection,
    /// No relay answered a check.
    RelayProbeFallback,
    /// The bridges of an old version cannot be read.
    LegacyBridgesUnreadable,
    /// The program that checks the chain is missing.
    NoChain,
    /// The chain process stopped once.
    ChainDown,
    /// The chain process was let go because it did not answer in time.
    ChainSilent,
    /// The chain process failed several times in a row.
    ChainFailing,
    /// Another process holds the chain files.
    ChainHeld,
    /// A transaction could not be sent yet.
    NotSent,
    /// The delivery process stopped once.
    DeliveryDown,
    /// The delivery process failed several times in a row.
    DeliveryFailing,
    /// Something hinders the delivery.
    DeliveryProblem,
    /// Some relays do not answer; delivery goes through the others.
    RelaysPartly,
    /// Automatic receiving could not be switched on.
    AutoReceiveSetup,
    /// More key branches than the risk budget (100) were opened.
    BranchBudget,
    /// Another wallet is using the same recovery words.
    KeysElsewhere,
    /// A coin that was spent is on the chain again.
    CoinReturned,
    /// The wallet's file could not be written: it follows nothing until reopened.
    WalletStorage,
    /// The copy of contacts and messages is not renewed any more.
    CopyStopped,
    /// Tor for the wallet's address does not work.
    AddressTor,
    /// Tor for the wallet's address has not announced it for a while.
    AddressQuiet,
    /// A payment sent to an address through Tor did not get through.
    TorSend,
    /// The payments could not be read.
    HistoryRead,
    /// The files of the anchor failed.
    AnchorStorage,
    /// The archive could not be stored.
    ArchiveStorage,
    /// The contacts could not be read.
    ContactsRead,
    /// A payment was asked for and nothing came back.
    PaymentCommand,
    /// A message was asked for and nothing came back.
    MessageSend,
    /// The chain process is up and no Grin node has been connected for a while.
    NoPeers,
    /// Nodes are connected and the check has not moved for a while.
    SyncStalled,
    /// The chain process paused for lack of free disk space.
    DiskSpace,
    /// This device's clock is far from the time of public nodes.
    ClockFar,
    /// A stricter check that a file had asked for is no longer there.
    StricterEnded,
}

impl Kind {
    /// Its result is known only when it is asked for again.
    pub fn is_command(self) -> bool {
        matches!(self, Self::PaymentCommand | Self::MessageSend)
    }

    /// Whether it is named in the header and counted. What the owner chose,
    /// what the wallet mends by itself and advice without a hurry stay in the
    /// problem log only: nothing the owner needs is broken by them.
    pub fn needs_owner(self) -> bool {
        !matches!(self, Self::OfflineConnection | Self::RelayProbeFallback | Self::RelaysPartly
            | Self::ChainDown | Self::ChainSilent | Self::DeliveryDown | Self::BranchBudget
            // the search for a way through Tor goes on with the built-in bridges
            | Self::LegacyBridgesUnreadable)
    }

    /// For so many seconds the wallet mends it by itself without a word in
    /// the header. Then the owner is told: a failure is never hidden, only
    /// not announced while its repair is under way. What the wallet cannot
    /// mend, and what `Watch` has already waited for, is told at once.
    pub fn patience(self) -> u64 {
        match self {
            // asked again every few seconds
            Self::NoAnswer => 20,
            Self::HistoryRead | Self::ContactsRead => 60,
            Self::AnchorStorage | Self::AutoReceiveSetup => 2 * 60,
            // sent again every few minutes; a helper that failed is started again
            Self::NotSent | Self::DeliveryProblem | Self::AddressTor | Self::ArchiveStorage => 5 * 60,
            _ => 0,
        }
    }
}

/// A trouble that was away for less than this is the same one: between two
/// attempts of a failing helper there is a moment without a complaint. The
/// same time without a look at the wallet, a sleeping device for example,
/// says nothing about how long the trouble lasts.
const CALM_AFTER: u64 = 2 * 60;

impl Kind {
    /// Its name for a window.
    pub fn code(self) -> &'static str {
        match self {
            Self::NoAnswer => "no_answer",
            Self::OfflineConnection => "offline_connection",
            Self::RelayProbeFallback => "relay_probe_fallback",
            Self::LegacyBridgesUnreadable => "legacy_bridges_unreadable",
            Self::NoChain => "no_chain",
            Self::ChainDown => "chain_down",
            Self::ChainSilent => "chain_silent",
            Self::ChainFailing => "chain_failing",
            Self::ChainHeld => "chain_held",
            Self::NotSent => "not_sent",
            Self::DeliveryDown => "delivery_down",
            Self::DeliveryFailing => "delivery_failing",
            Self::DeliveryProblem => "delivery_problem",
            Self::RelaysPartly => "relays_partly",
            Self::AutoReceiveSetup => "auto_receive_setup",
            Self::BranchBudget => "branch_budget",
            Self::KeysElsewhere => "keys_elsewhere",
            Self::CoinReturned => "coin_returned",
            Self::WalletStorage => "wallet_storage",
            Self::CopyStopped => "copy_stopped",
            Self::AddressTor => "address_tor",
            Self::AddressQuiet => "address_quiet",
            Self::TorSend => "tor_send",
            Self::HistoryRead => "history_read",
            Self::AnchorStorage => "anchor_storage",
            Self::ArchiveStorage => "archive_storage",
            Self::ContactsRead => "contacts_read",
            Self::PaymentCommand => "payment_command",
            Self::MessageSend => "message_send",
            Self::NoPeers => "no_peers",
            Self::SyncStalled => "sync_stalled",
            Self::DiskSpace => "disk_space",
            Self::ClockFar => "clock_far",
            Self::StricterEnded => "stricter_ended",
        }
    }
}

/// One thing that is wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    /// What it is.
    pub kind: Kind,
    /// The process's own words, already cleaned for showing; may be empty.
    pub detail: String,
}

/// So many failures of a helper process in a row are no longer "it restarts by itself".
const FAILING_AFTER: u64 = 3;

/// How the chain process says that this device's clock is wrong (`fly-chain`, `node/report.rs`).
const CLOCK_FAR: &str = "this computer's clock is far from the time of public nodes";

/// The chain process is up and says that the clock of this device is wrong.
pub fn clock_far(f: &Signs) -> bool {
    f.chain.configured && f.chain.phase == "ready" && f.chain.problem.contains(CLOCK_FAR)
}

/// How the chain process begins its account when a transaction could not be sent.
pub const NOT_SENT: &str = "a transaction is not sent: ";

/// The chain process's words about a transaction it could not send, if it says
/// so now.
pub fn not_sent(problem: &str) -> Option<&str> {
    let said = problem.strip_prefix(NOT_SENT)?;
    let end = said.find("; headers verified").unwrap_or(said.len());
    Some(said.get(..end).unwrap_or(said))
}

/// How the chain process says that another one has its files (`fly-chain`, `node.rs`).
const CHAIN_HELD: &str = "another chain process has the header file open";
/// How the host says that it let the chain process go for silence (`paycore/host`, `chain.rs`).
const CHAIN_SILENT: &str = "the chain process did not answer in time";
/// How the wallet process says that the owner has not chosen a connection yet.
const NOT_CHOSEN: &str = "a network connection has not been selected";

/// Only offer a restart when it could release a stale lock or recover an unresponsive service.
pub fn restart_offered(kind: Kind) -> bool {
    matches!(kind, Kind::NoAnswer | Kind::ChainHeld | Kind::ChainFailing | Kind::WalletStorage)
}

/// What is wrong right now.
pub fn troubles(f: &Signs) -> Vec<Trouble> {
    let one = |kind, detail: &str| Trouble { kind, detail: detail.into() };
    if !f.answered {
        return vec![one(Kind::NoAnswer, "")];
    }
    let mut out = Vec::new();
    if f.legacy_bridges_unreadable {
        out.push(one(Kind::LegacyBridgesUnreadable, ""));
    }
    if f.storage_stopped {
        out.push(one(Kind::WalletStorage, ""));
    }
    if f.history_read == Some(false) {
        out.push(one(Kind::HistoryRead, ""));
    }
    if f.anchor_failed == Some(true) {
        out.push(one(Kind::AnchorStorage, ""));
    }
    if f.archive_failed == Some(true) {
        out.push(one(Kind::ArchiveStorage, ""));
    }
    if f.contacts_read == Some(false) {
        out.push(one(Kind::ContactsRead, ""));
    }
    if !f.chain.configured {
        out.push(one(Kind::NoChain, ""));
    } else if f.chain.problem.contains(CHAIN_HELD) || f.chain.error.contains(CHAIN_HELD) {
        // the chain process stays up and says so; it does not try again by itself
        out.push(one(Kind::ChainHeld, ""));
    } else if f.chain.phase == "down" {
        if f.chain.failures >= FAILING_AFTER {
            out.push(one(Kind::ChainFailing, &f.chain.error));
        } else if f.chain.error.contains(CHAIN_SILENT) {
            out.push(one(Kind::ChainSilent, ""));
        } else {
            // before a connection is chosen nothing has stopped: it has not begun
            if !f.chain.error.contains(NOT_CHOSEN) { out.push(one(Kind::ChainDown, &f.chain.error)); }
        }
    } else if f.chain.phase == "starting" && f.chain.failures >= FAILING_AFTER {
        // one more attempt is not yet a recovery
        out.push(one(Kind::ChainFailing, &f.chain.error));
    } else if let Some(why) = not_sent(&f.chain.problem) {
        out.push(one(Kind::NotSent, why));
    }
    // The rest of what a working chain process says is its state, not a
    // trouble: it is shown whole in the synchronisation block (`chain_words`).
    // Two of its pauses need the owner and are named: no free space, and a
    // wrong clock. Stalls that take time to tell are the `Watch`'s.
    if f.no_space {
        out.push(one(Kind::DiskSpace, ""));
    }
    if clock_far(f) || f.clock_wrong {
        out.push(one(Kind::ClockFar, ""));
    }
    if f.stricter_ended {
        out.push(one(Kind::StricterEnded, ""));
    }
    if f.transport.configured && !f.nostr_off {
        if f.transport.phase == "down" {
            let kind = if f.transport.failures >= FAILING_AFTER { Kind::DeliveryFailing } else { Kind::DeliveryDown };
            out.push(one(kind, &f.transport.error));
        } else if f.transport.phase == "starting" && f.transport.failures >= FAILING_AFTER {
            out.push(one(Kind::DeliveryFailing, &f.transport.error));
        } else if !f.transport.problem.is_empty() {
            out.push(one(Kind::DeliveryProblem, &f.transport.problem));
        } else if f.transport.phase == "ready" && !f.transport_notice.is_empty() {
            out.push(one(Kind::RelaysPartly, &f.transport_notice));
        }
    }
    if !f.auto_receive_error.is_empty() {
        out.push(one(Kind::AutoReceiveSetup, &f.auto_receive_error));
    }
    if f.branch_budget_exceeded {
        out.push(one(Kind::BranchBudget, ""));
    }
    if f.keys_used_elsewhere {
        out.push(one(Kind::KeysElsewhere, ""));
    }
    if f.coin_returned {
        out.push(one(Kind::CoinReturned, ""));
    }
    if f.copy_stopped {
        out.push(one(Kind::CopyStopped, ""));
    }
    if !f.tor_off && f.onion.configured && f.onion.phase == "failed" {
        out.push(one(Kind::AddressTor, &f.onion.problem));
    }
    for why in &f.onion_failed {
        let trouble = one(Kind::TorSend, why);
        if !out.contains(&trouble) {
            out.push(trouble);
        }
    }
    out
}

/// A trouble as it was seen: when it began and whether it is still there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// When it began, in seconds.
    pub at: u64,
    /// What it is.
    pub trouble: Trouble,
    /// It is still there.
    pub open: bool,
    /// It is still there and the owner is told: it is not one the wallet
    /// mends by itself, or the wallet has tried for long enough.
    pub told: bool,
}

impl Entry {
    /// It is still there and the wallet is mending it by itself.
    pub fn mending(&self) -> bool {
        self.open && !self.told && (self.trouble.kind.patience() > 0
            || matches!(self.trouble.kind, Kind::ChainDown | Kind::ChainSilent | Kind::DeliveryDown))
    }
}

/// How long a trouble of one kind has been there, through short pauses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lasting {
    kind: Kind,
    since: u64,
    seen: u64,
}

/// Session summary for one known failure. Only the category and its timeline
/// are retained here; process output and payment/contact data stay out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportEntry {
    /// What it is.
    pub kind: Kind,
    /// When it first came, in seconds.
    pub first_at: u64,
    /// Start of the latest episode, independent of polling frequency.
    pub last_at: u64,
    /// When it was over.
    pub resolved_at: Option<u64>,
    /// How many times it came.
    pub episodes: u32,
    // Current distinct failures of this kind in the last successful snapshot.
    // The detail cards can be evicted while a source is unreachable.
    /// Open ones at the last look.
    pub instances: usize,
}

/// The helper processes in one line for the error report. Nothing a process
/// or another wallet wrote goes into it: a phase is one of the known words
/// or "other", the rest are counts. Only what changes rarely is in it,
/// so the report does not move under a reader.
pub fn services_line(f: &Signs) -> String {
    fn phase(word: &str) -> &'static str {
        match word {
            "none" => "none",
            "starting" => "starting",
            "ready" => "ready",
            "down" => "down",
            "up" => "up",
            "listening" => "listening",
            "failed" => "failed",
            "" => "unknown",
            _ => "other",
        }
    }
    let part = |p: &Helper| if p.configured {
        format!("{}, starts {}, failures {}", phase(&p.phase), p.starts, p.failures)
    } else {
        "not set up".to_string()
    };
    let tor = if f.tor_off { "off" } else if f.onion.configured { phase(&f.onion.phase) } else { "not set up" };
    format!("chain {}; delivery {}; Tor {tor}", part(&f.chain), part(&f.transport))
}

/// The troubles of this session, oldest first, no more than `KEPT`.
#[derive(Clone, Debug, Default)]
pub struct Journal {
    /// When a window of the wallet last failed.
    pub last_ui_failure: Option<u64>,
    /// The state of the helper processes at the last answer of the host,
    /// for the error report: fixed words and counts only.
    pub services: String,
    entries: Vec<Entry>,
    // At most one record per enum variant, regardless of session duration.
    report: Vec<ReportEntry>,
    active_count: usize,
    // New issues waiting for the log reader.
    fresh: Vec<Trouble>,
    // At most one record per enum variant.
    lasting: Vec<Lasting>,
}

/// How many troubles are remembered.
pub const KEPT: usize = 24;
/// How many of them the main screen shows.
pub const SHOWN: usize = 3;

impl Journal {
    /// A complete snapshot (fixtures and previews).
    pub fn note(&mut self, now: u64, current: &[Trouble]) {
        self.record(now, current, |kind| !kind.is_command());
    }

    /// Silence from a failed RPC supplies no evidence that its previous
    /// problem cleared. The two connection choices come from local UI state.
    pub fn note_observed(&mut self, now: u64, current: &[Trouble], facts: &impl Report) {
        let facts = &facts.signs();
        if facts.answered {
            self.services = services_line(facts);
        }
        // While a failing service is started again it has no reason to give:
        // the trouble stays the one already written, not a new one each time.
        let mut current = current.to_vec();
        for trouble in &mut current {
            if trouble.detail.is_empty() && matches!(trouble.kind, Kind::ChainFailing | Kind::DeliveryFailing) {
                if let Some(open) = self.entries.iter().rev().find(|e| e.open && e.trouble.kind == trouble.kind) {
                    trouble.detail.clone_from(&open.trouble.detail);
                }
            }
        }
        self.record(now, &current, |kind| match kind {
            Kind::NoAnswer | Kind::OfflineConnection | Kind::RelayProbeFallback => true,
            Kind::HistoryRead => facts.history_read.is_some(),
            Kind::AnchorStorage => facts.answered && facts.anchor_failed.is_some(),
            Kind::ArchiveStorage => facts.answered && facts.archive_failed.is_some(),
            Kind::ContactsRead => facts.contacts_read.is_some(),
            Kind::AutoReceiveSetup | Kind::BranchBudget | Kind::KeysElsewhere | Kind::CoinReturned | Kind::WalletStorage => facts.answered && facts.wallet_info_answered,
            Kind::NotSent => facts.answered && facts.chain.phase == "ready",
            Kind::DeliveryProblem | Kind::RelaysPartly => facts.answered && (facts.nostr_off || !facts.transport.configured
                || facts.transport.phase == "ready"),
            // One more attempt, which may last minutes, is not yet a recovery
            Kind::AddressTor if facts.onion.phase == "starting" && facts.onion.configured && !facts.tor_off => false,
            Kind::AddressTor | Kind::AddressQuiet | Kind::TorSend => facts.answered
                && (!facts.onion.configured || !facts.onion.phase.is_empty()),
            Kind::PaymentCommand | Kind::MessageSend => false,
            Kind::NoPeers | Kind::SyncStalled => Watch::observed(facts),
            _ => facts.answered,
        });
    }

    /// A payment/message command has a result only when explicitly attempted.
    pub fn operation(&mut self, now: u64, kind: Kind, failed: bool) {
        debug_assert!(kind.is_command());
        let result = Trouble { kind, detail: String::new() };
        self.record(now, if failed { std::slice::from_ref(&result) } else { &[] }, |k| k == kind);
    }

    fn record(&mut self, now: u64, current: &[Trouble], observed: impl Fn(Kind) -> bool) {
        for entry in &mut self.entries {
            if entry.open && observed(entry.trouble.kind) && !current.contains(&entry.trouble) {
                entry.open = false;
            }
        }
        for row in &mut self.report {
            if row.resolved_at.is_none() && observed(row.kind) && !current.iter().any(|t| t.kind == row.kind) {
                row.resolved_at = Some(now.max(row.last_at));
            }
        }
        for trouble in current {
            if !self.entries.iter().any(|e| e.open && &e.trouble == trouble) {
                self.entries.push(Entry { at: now, trouble: trouble.clone(), open: true, told: false });
                if self.fresh.len() < KEPT { self.fresh.push(trouble.clone()); }
            }
            if trouble.kind == Kind::OfflineConnection {
                continue; // The owner chose to use saved data.
            }
            if let Some(row) = self.report.iter_mut().find(|r| r.kind == trouble.kind) {
                if let Some(end) = row.resolved_at.take() {
                    row.last_at = now.max(end);
                    row.episodes = row.episodes.saturating_add(1);
                }
            } else {
                self.report.push(ReportEntry {
                    kind: trouble.kind, first_at: now, last_at: now, resolved_at: None, episodes: 1,
                    instances: 0,
                });
            }
        }
        for row in &mut self.report {
            if observed(row.kind) || current.iter().any(|t| t.kind == row.kind) {
                row.instances = self.entries.iter().filter(|e| e.open && e.trouble.kind == row.kind).count();
            }
        }
        // Silence about an open trouble does not end it, so it lasts on.
        let open: Vec<Kind> = self.report.iter().filter(|row| row.resolved_at.is_none()).map(|row| row.kind).collect();
        self.last(now, &open);
        for index in 0..self.entries.len() {
            let Some(entry) = self.entries.get(index) else { break };
            let told = entry.open && self.told(now, entry.trouble.kind);
            if let Some(entry) = self.entries.get_mut(index) { entry.told = told; }
        }
        self.active_count = self.report.iter().filter(|row| self.told(now, row.kind))
            .fold(0, |count, row| count.saturating_add(row.instances));
        self.trim_entries();
    }

    fn last(&mut self, now: u64, open: &[Kind]) {
        for &kind in open {
            if let Some(row) = self.lasting.iter_mut().find(|row| row.kind == kind) {
                if now < row.since || now.saturating_sub(row.seen) > CALM_AFTER { row.since = now; }
                row.seen = now;
            } else {
                self.lasting.push(Lasting { kind, since: now, seen: now });
            }
        }
    }

    /// Whether the owner hears of an open trouble of this kind.
    fn told(&self, now: u64, kind: Kind) -> bool {
        kind.needs_owner() && self.lasting.iter().find(|row| row.kind == kind)
            .is_some_and(|row| now.saturating_sub(row.since) >= kind.patience())
    }

    fn trim_entries(&mut self) {
        let mut extra = self.entries.len().saturating_sub(KEPT);
        if extra == 0 { return; }
        // Retire old closed cards first.
        self.entries.retain(|entry| {
            if extra > 0 && !entry.open {
                extra = extra.saturating_sub(1);
                return false;
            }
            true
        });
        if extra == 0 { return; }
        // More than KEPT simultaneous failures. Preserve the most recent
        // representative of each kind so its action remains reachable.
        let mut protected = Vec::new();
        for (index, entry) in self.entries.iter().enumerate().rev() {
            if !protected.iter().any(|(kind, _)| kind == &entry.trouble.kind) {
                protected.push((entry.trouble.kind, index));
                if protected.len() == KEPT { break; }
            }
        }
        let mut index = 0usize;
        self.entries.retain(|_| {
            let keep = extra == 0 || protected.iter().any(|(_, i)| *i == index);
            index = index.saturating_add(1);
            if !keep { extra = extra.saturating_sub(1); }
            keep
        });
    }

    /// Drain issues that began since the previous read.
    pub fn take_fresh(&mut self) -> Vec<Trouble> {
        std::mem::take(&mut self.fresh)
    }

    /// Unresolved first, most recent change first within either group.
    pub fn report(&self) -> Vec<&ReportEntry> {
        let mut rows: Vec<_> = self.report.iter().collect();
        rows.sort_by_key(|r| (r.resolved_at.is_some(), std::cmp::Reverse(r.resolved_at.unwrap_or(r.last_at))));
        rows
    }

    /// The newest first.
    pub fn newest(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().rev().take(SHOWN)
    }

    /// All that is remembered, the newest first.
    pub fn recent(&self) -> impl Iterator<Item = &Entry> { self.entries.iter().rev() }

    /// A resolved problem can be newer than one that still needs attention.
    pub fn featured(&self) -> Option<&Entry> {
        self.entries.iter().rev().find(|entry| entry.told)
            .or_else(|| self.entries.iter().rev().find(|entry| entry.open)).or_else(|| self.entries.last())
    }

    /// How many are remembered.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// What the header says instead of "Everything works": the newest problem
    /// that needs the owner, or that the owner chose to stay offline.
    pub fn headline(&self) -> Option<Kind> {
        let open = |wanted: fn(&Entry) -> bool| self.entries.iter().rev()
            .find(|entry| wanted(entry)).map(|entry| entry.trouble.kind);
        open(|entry| entry.told).or_else(|| open(|entry| entry.open && entry.trouble.kind == Kind::OfflineConnection))
    }

    /// Nothing went wrong in this session.
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    /// The current count is independent of the retained session history.
    pub fn active_count(&self) -> usize {
        self.active_count
    }
}

/// A trouble that takes time to tell, and since when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stall {
    /// What it is.
    pub kind: Kind,
    /// In seconds.
    pub since: u64,
}

/// A direct connection without one node for this long is a trouble.
pub const NO_PEERS_AFTER: u64 = 2 * 60;
/// Through Tor the first node takes longer to reach.
pub const NO_PEERS_AFTER_TOR: u64 = 5 * 60;
/// Connected and behind the tip, with nothing in the report changing for
/// this long.
pub const STALLED_AFTER: u64 = 15 * 60;
/// Tor for the wallet's address that has neither announced it nor failed
/// for this long.
pub const ADDRESS_AFTER: u64 = 10 * 60;

/// Tells a wait from a stall: what was last seen to move, and since when no
/// node is connected. It guesses nothing and restarts nothing.
#[derive(Clone, Debug, Default)]
pub struct Watch {
    seen: Option<(Signs, u64)>,
    peerless_since: Option<u64>,
    unannounced_since: Option<u64>,
}

impl Watch {
    /// Everything in the report that changes while the check moves.
    fn marks(f: &Signs) -> Signs {
        Signs {
            wallet_height: f.wallet_height, selected_height: f.selected_height, verified: f.verified, steps: f.steps, search: f.search.clone(),
            chain: Helper { starts: f.chain.starts, problem: f.chain.problem.clone(), ..Helper::default() }, ..Signs::default()
        }
    }

    /// Whether this refresh says anything about the chain's nodes and
    /// progress. Without it an earlier stall is neither confirmed nor over.
    pub fn observed(f: &Signs) -> bool {
        f.answered && f.chain.configured && f.chain.phase == "ready"
    }

    /// The stalls of this refresh. `offline`: the owner chose to stay
    /// offline, which is said by its own trouble.
    pub fn observe(&mut self, now: u64, f: &Signs, offline: bool) -> Vec<Stall> {
        let mut out = self.address(now, f, offline);
        if !Self::observed(f) || offline {
            self.seen = None;
            self.peerless_since = None;
            return out;
        }
        let peerless = f.peers.filter(|(connected, _)| *connected == 0);
        match peerless {
            Some((_, tor)) => {
                let since = *self.peerless_since.get_or_insert(now);
                let limit = if tor { NO_PEERS_AFTER_TOR } else { NO_PEERS_AFTER };
                if now.saturating_sub(since) >= limit {
                    out.push(Stall { kind: Kind::NoPeers, since });
                }
            }
            None => self.peerless_since = None,
        }
        let mark = Self::marks(f);
        let moved_at = match &self.seen {
            Some((last, at)) if *last == mark => *at,
            _ => now,
        };
        self.seen = Some((mark, moved_at));
        // A pause the chain process explains, and a wallet at the tip, are
        // not stalls. Without nodes the trouble above already says why.
        let waiting = f.status_answered && f.state.as_deref().is_some_and(|state| state != "at_tip")
            && peerless.is_none() && !f.no_space && !clock_far(f);
        if waiting && now.saturating_sub(moved_at) >= STALLED_AFTER {
            out.push(Stall { kind: Kind::SyncStalled, since: moved_at });
        }
        out
    }
}

impl Watch {
    /// Tor for the wallet's address that stays between "started" and
    /// "announced". A failure is another trouble, named at once.
    fn address(&mut self, now: u64, f: &Signs, offline: bool) -> Vec<Stall> {
        if offline || f.tor_off || (f.answered && !f.onion.configured) {
            self.unannounced_since = None;
            return Vec::new();
        }
        if !f.answered {
            // silence neither confirms the wait nor ends it
            return Vec::new();
        }
        match f.onion.phase.as_str() {
            // "none" is a wallet without a Tor process, a locked one for example
            "starting" | "up" => {
                let since = *self.unannounced_since.get_or_insert(now);
                if now.saturating_sub(since) >= ADDRESS_AFTER {
                    return vec![Stall { kind: Kind::AddressQuiet, since }];
                }
            }
            // the status of the Tor process was not read this time
            "" => {}
            _ => self.unannounced_since = None,
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up() -> Signs { Signs { answered: true, chain: Helper { configured: true, phase: "ready".into(), ..Helper::default() }, ..Signs::default() } }

    #[test]
    fn a_choice_of_the_owner_is_no_trouble() {
        let mut signs = up();
        signs.tor_off = true;
        signs.nostr_off = true;
        signs.transport = Helper { configured: true, phase: "down".into(), ..Helper::default() };
        signs.onion = Helper { configured: true, phase: "failed".into(), ..Helper::default() };
        assert!(troubles(&signs).is_empty());
        signs.tor_off = false;
        assert_eq!(troubles(&signs).first().map(|t| t.kind), Some(Kind::AddressTor));
        assert!(!Kind::OfflineConnection.needs_owner());
    }

    #[test]
    fn silence_neither_ends_a_trouble_nor_starts_one_again() {
        let mut journal = Journal::default();
        let mut signs = up();
        signs.no_space = true;
        journal.note_observed(10, &troubles(&signs), &signs);
        assert_eq!((journal.active_count(), journal.headline()), (1, Some(Kind::DiskSpace)));
        let silent = Signs::default();
        journal.note_observed(20, &troubles(&silent), &silent);
        assert_eq!((journal.active_count(), journal.headline()), (1, Some(Kind::DiskSpace)), "the pause is still there, the silence is young");
        signs.no_space = false;
        journal.note_observed(30, &troubles(&signs), &signs);
        assert_eq!((journal.active_count(), journal.headline()), (0, None));
        assert!(journal.report().iter().all(|row| row.resolved_at == Some(30) && row.episodes == 1));
    }

    fn tor(phase: &str) -> Signs {
        Signs { onion: Helper { configured: true, phase: phase.into(), ..Helper::default() }, ..up() }
    }

    #[test]
    fn what_the_wallet_mends_is_told_only_when_it_lasts() {
        let mut journal = Journal::default();
        let mut look = |now, signs: &Signs| {
            journal.note_observed(now, &troubles(signs), signs);
            (journal.active_count(), journal.headline(), journal.featured().is_some_and(Entry::mending))
        };
        let silent = Signs::default();
        assert_eq!(look(100, &silent), (0, None, true));
        assert_eq!(look(119, &silent), (0, None, true));
        assert_eq!(look(120, &silent), (1, Some(Kind::NoAnswer), false));
        assert_eq!(look(123, &up()), (0, None, false));
        // the same failure a while after a recovery begins from nothing
        assert_eq!(look(400, &silent), (0, None, true));
    }

    #[test]
    fn attempts_of_a_failing_helper_do_not_start_the_time_again() {
        let mut journal = Journal::default();
        let mut now = 1000;
        while now < 1000 + Kind::AddressTor.patience() {
            for phase in ["failed", "starting"] {
                let signs = tor(phase);
                journal.note_observed(now, &troubles(&signs), &signs);
                assert_eq!((journal.active_count(), journal.headline()), (0, None), "{now}");
                now += 30;
            }
        }
        let signs = tor("failed");
        journal.note_observed(now, &troubles(&signs), &signs);
        assert_eq!((journal.active_count(), journal.headline()), (1, Some(Kind::AddressTor)));
    }

    /// Tor for the address tries for three minutes and fails for half of one:
    /// each attempt is not a new trouble, and the owner hears of it.
    #[test]
    fn long_attempts_do_not_hide_a_helper_that_never_works() {
        let mut journal = Journal::default();
        let mut now = 1000;
        let mut look = |journal: &mut Journal, phase: &str, seconds: u64| {
            for _ in 0..seconds / 5 {
                let signs = tor(phase);
                journal.note_observed(now, &troubles(&signs), &signs);
                now += 5;
            }
        };
        look(&mut journal, "starting", 180);
        assert!(journal.recent().next().is_none(), "a first attempt is no trouble");
        look(&mut journal, "failed", 30);
        look(&mut journal, "starting", 180);
        assert_eq!(journal.active_count(), 0);
        look(&mut journal, "failed", 30);
        look(&mut journal, "starting", 180);
        assert_eq!((journal.active_count(), journal.headline()), (1, Some(Kind::AddressTor)));
        look(&mut journal, "up", 5);
        assert_eq!(journal.active_count(), 0, "over at once when it works");
    }

    #[test]
    fn a_device_that_slept_gives_the_wallet_its_time_again() {
        let mut journal = Journal::default();
        let signs = tor("failed");
        journal.note_observed(1000, &troubles(&signs), &signs);
        journal.note_observed(9000, &troubles(&signs), &signs);
        assert_eq!(journal.active_count(), 0);
        // a clock set back neither hides the trouble for ever nor tells it early
        for now in [500, 600, 700, 799] {
            journal.note_observed(now, &troubles(&signs), &signs);
            assert_eq!(journal.active_count(), 0, "{now}");
        }
        journal.note_observed(800, &troubles(&signs), &signs);
        assert_eq!(journal.active_count(), 1);
    }

    #[test]
    fn a_wrong_clock_the_wallet_gets_by_with_is_named_but_excuses_no_stall() {
        let wrong = Signs { clock_wrong: true, ..up() };
        assert_eq!(troubles(&wrong), vec![Trouble { kind: Kind::ClockFar, detail: String::new() }]);
        assert!(!clock_far(&wrong) && troubles(&up()).is_empty());
        let ended = Signs { stricter_ended: true, ..up() };
        assert_eq!(troubles(&ended), vec![Trouble { kind: Kind::StricterEnded, detail: String::new() }]);
    }

    #[test]
    fn what_only_the_owner_can_mend_is_told_at_once() {
        for kind in [Kind::DiskSpace, Kind::ClockFar, Kind::ChainHeld, Kind::ChainFailing, Kind::DeliveryFailing, Kind::NoChain,
            Kind::KeysElsewhere, Kind::CoinReturned, Kind::WalletStorage, Kind::CopyStopped, Kind::TorSend, Kind::NoPeers, Kind::SyncStalled, Kind::AddressQuiet, Kind::PaymentCommand] {
            let mut journal = Journal::default();
            journal.note(10, &[Trouble { kind, detail: String::new() }]);
            assert_eq!((journal.active_count(), journal.headline()), (1, Some(kind)));
        }
    }

    #[test]
    fn a_transaction_that_waits_is_named_with_the_reason_alone() {
        assert_eq!(not_sent("a transaction is not sent: no node took it; headers verified to 5"), Some("no node took it"));
        assert_eq!(not_sent("headers verified to 5"), None);
    }
}
