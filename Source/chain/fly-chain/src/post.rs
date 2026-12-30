//! Handing the wallet's finished transactions to the network.
//!
//! A node does not say whether it took a transaction: the protocol has no
//! answer to one. What this program can know, and how:
//!
//! * before anything is sent, whether the transaction can be valid at all
//!   on the chain this program has verified: it is well formed, its
//!   signatures, range proofs and sums hold, every input is among the
//!   unspent outputs of the verified state, no output is there already,
//!   its fee is not below what nodes take, and it is not locked to a later
//!   height. A transaction that fails is not sent, and the wallet is told
//!   it was refused;
//! * after it was sent, whether nodes have it: a node that hands this
//!   program the transaction - by itself, as nodes pass transactions on,
//!   or when asked for it - holds it in its pool;
//! * whether it is in a block: the kernels of the blocks this program
//!   applies.
//!
//! A transaction goes out the way a Grin node sends its own: first to one
//! node only, as a stem transaction, which that node passes on along a
//! path before it is announced to everybody (Dandelion). This program
//! passes no transactions of others on, so the node the stem goes to could
//! tell whose it is from the address it came from. It therefore goes
//! through Tor (`send`): to a public node's API or to a node of the
//! network, never over the connections this program follows the chain on.
//! If it has not come back from the network when the stem's time is up,
//! it is sent through Tor once more, to be announced at once, and again
//! every so often until a node hands it back or it is in a block. Nothing
//! about it - neither the transaction nor a question for it - goes over
//! this program's own connections.
//!
//! Only if the user agreed to it does a transaction that cannot be sent
//! through Tor go out over those connections, from this computer's
//! address: as a stem to one of them, and when the stem's time is up
//! announced to all of them, after which one at a time is asked whether it
//! holds it, and it is announced again every so often until one does. The
//! node the stem went to can hand it straight back without passing it on,
//! so its word alone does not stop the announcement.
//!
//! This program does not remember what it sent when it is started again:
//! a list of the wallet's transactions is not left on disk. The wallet
//! remembers, in its own journal, and hands a transaction over again. One
//! that is not in a block yet is new to this program and goes out as a
//! stem once more; one that is in the chain already is recognised by its
//! outputs and is not sent anywhere.
//!
//! Not checked here: that a coinbase input is mature. The verified state
//! does not keep the height of an output; the wallet does not spend an
//! immature output, and a node refuses one.
use fly_chain_state::advance::Live;
use fly_paycore_chain_port::{Posted, Tip};
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::transaction::{KernelFeatures, Transaction, Weighting};
use grin_core::core::CommitWrapper;
use grin_core::ser::{self, DeserializationMode, ProtocolVersion};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// Transactions kept track of at a time. When there is no room, one that
/// is in a block makes way, or else one whose inputs are gone from the
/// verified chain; if there is neither, a new transaction is not taken.
pub const MAX_SENT: usize = 16;

mod observation;
/// How long a stem transaction is given to come back from the network
/// before it is announced to every node: what a node gives its own.
pub const STEM_FOR: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 3 } else { 180 });
/// Between two questions to a node whether it holds an announced
/// transaction.
pub const ASK_EVERY: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 1 } else { 20 });
/// Between two announcements through Tor of a transaction no node has
/// handed back.
pub const RESEND_EVERY: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 2 } else { 300 });
/// Between two announcements over this program's own connections of a
/// transaction no node was found to hold: the first can be lost, and nodes
/// connected later have not heard of it.
pub const ANNOUNCE_EVERY: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 5 } else { 300 });
/// How long a node's word that it holds a directly sent transaction is
/// relied on while the transaction is in no block.
pub const SEEN_FOR: Duration = Duration::from_secs(30 * 60);
/// Said when a new transaction is not taken for want of room.
pub const FULL: &str = "too many transactions are waiting to be confirmed";
/// Said when the inputs of a transaction are not in the verified chain.
pub const SPENT: &str = "the coins it spends are no longer in the verified chain, another transaction may have spent them";
/// After a try through Tor failed, before the next.
pub const RETRY_AFTER: Duration = Duration::from_secs(if cfg!(feature = "test-net") { 1 } else { 60 });

/// The blocks whose kernels were last looked at, the newest last. When the
/// chain turns onto another branch, this is how the block where the two
/// part is found: nothing else remembers the hashes of the branch that is
/// gone.
pub const TRAIL: usize = 128;

/// See [`TRAIL`].
#[derive(Default)]
pub struct Trail(VecDeque<Tip>);

impl Trail {
    /// The block looked at last.
    pub fn at(&self) -> Option<Tip> {
        self.0.back().copied()
    }

    /// One more block was looked at.
    pub fn push(&mut self, tip: Tip) {
        if self.0.len() >= TRAIL {
            self.0.pop_front();
        }
        self.0.push_back(tip);
    }

    /// Start over: nothing was looked at.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The chain has turned: `on_chain` gives the hash the verified chain
    /// has at a height now. Everything looked at that is not on it is
    /// dropped. The height of the newest block that is still on the chain,
    /// or `None` if none of the remembered ones is.
    pub fn back_to(&mut self, on_chain: impl Fn(u64) -> Option<[u8; 32]>) -> Option<u64> {
        while let Some(last) = self.0.back() {
            if on_chain(last.height) == Some(last.hash) {
                return Some(last.height);
            }
            self.0.pop_back();
        }
        None
    }
}

/// Why a transaction is not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The bytes are not one transaction.
    Unreadable,
    /// It is not a valid transaction: structure, weight, signatures, range
    /// proofs or sums.
    Invalid,
    /// A kernel of a kind a wallet's payment does not have.
    Kernel,
    /// It may not be in a block yet.
    Locked,
    /// Its fee is below what nodes take.
    Fee,
    /// An input is not among the unspent outputs of the verified state.
    Input,
    /// An output is among the unspent outputs already.
    Output,
}

/// The commitments of the kernels, in order: what a transaction is known by.
fn excesses(tx: &Transaction) -> Vec<[u8; 33]> {
    let mut all: Vec<[u8; 33]> = tx.kernels().iter().map(|kernel| kernel.excess.0).collect();
    all.sort_unstable();
    all
}

/// Read the transaction the wallet handed over: exactly one, nothing after it.
pub fn read(bytes: &[u8]) -> Result<Transaction, Refusal> {
    let mut rest = bytes;
    let tx: Transaction = ser::deserialize(&mut rest, ProtocolVersion::local(), DeserializationMode::default()).map_err(|_| Refusal::Unreadable)?;
    if !rest.is_empty() || tx.kernels().is_empty() {
        return Err(Refusal::Unreadable);
    }
    Ok(tx)
}

/// Whether `tx` can be valid on top of the verified state `live`.
pub fn fits(tx: &Transaction, live: &Live) -> Result<(), Refusal> {
    tx.validate(Weighting::AsTransaction).map_err(|_| Refusal::Invalid)?;
    let next = live.header().height.saturating_add(1);
    for kernel in tx.kernels() {
        match kernel.features {
            KernelFeatures::Plain { .. } => {}
            KernelFeatures::HeightLocked { lock_height, .. } if lock_height <= next => {}
            KernelFeatures::HeightLocked { .. } => return Err(Refusal::Locked),
            KernelFeatures::Coinbase | KernelFeatures::NoRecentDuplicate { .. } => return Err(Refusal::Kernel),
        }
    }
    if tx.shifted_fee() < tx.accept_fee() {
        return Err(Refusal::Fee);
    }
    let inputs: Vec<CommitWrapper> = tx.inputs().into();
    if inputs.is_empty() || inputs.iter().any(|input| live.unspent(&input.commitment().0).is_none()) {
        return Err(Refusal::Input);
    }
    if tx.outputs().iter().any(|output| live.unspent(&output.commitment().0).is_some()) {
        return Err(Refusal::Output);
    }
    Ok(())
}

/// Whether `tx` is in the verified chain already, as far as the state
/// `live` can show it: every output it makes is unspent there, and none
/// of its inputs is. A transaction that was valid when it was signed and
/// looks like this now has been mined; this one, or one that made the
/// very same outputs.
pub fn in_chain(tx: &Transaction, live: &Live) -> bool {
    let inputs: Vec<CommitWrapper> = tx.inputs().into();
    !inputs.is_empty()
        && !tx.outputs().is_empty()
        && tx.outputs().iter().all(|output| live.unspent(&output.commitment().0).is_some())
        && inputs.iter().all(|input| live.unspent(&input.commitment().0).is_none())
}

/// Whether an input of `tx` is gone from the verified state and `tx` is not
/// what took it. It can be mined only if the chain turns.
fn spent_elsewhere(tx: &Transaction, live: &Live) -> bool {
    let inputs: Vec<CommitWrapper> = tx.inputs().into();
    inputs.iter().any(|input| live.unspent(&input.commitment().0).is_none()) && !in_chain(tx, live)
}

/// Why `tx` is not to be handed to the sending thread now, in words, or
/// `None` if it may go.
pub fn held_back(tx: &Transaction, live: Option<&Live>) -> Option<&'static str> {
    let Some(live) = live else { return Some(crate::send::HELD) };
    match fits(tx, live) {
        Ok(()) => None,
        Err(Refusal::Input) if spent_elsewhere(tx, live) => Some(SPENT),
        Err(_) => Some(crate::send::HELD),
    }
}

/// Where a transaction that was sent stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Given to one node as a stem transaction.
    Stem { at: Instant },
    /// Announced by this program; `at` is when it last was over its own
    /// connections, or first was through Tor.
    Open { at: Instant, asked: Option<Instant> },
}

/// Which way a transaction goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// Through Tor.
    Tor {
        /// A try is under way.
        busy: bool,
        /// When the last try failed, if it did.
        failed: Option<Instant>,
        /// Tries made, to start each at another node.
        tries: usize,
    },
    /// Over this program's own connections: the user agreed to it, and Tor
    /// failed.
    Direct,
}

struct Sent {
    observation: observation::Window,
    excesses: Vec<[u8; 33]>,
    tx: Transaction,
    stage: Stage,
    route: Route,
    /// A node handed it to this program: it is in that node's pool.
    seen: bool,
    /// The height of the block it is in.
    mined: Option<u64>,
    /// The owner agreed that this one transaction goes out from this
    /// computer's address if Tor fails to send it (K192).
    direct: bool,
    /// An agreed fallback was held while the payment basis was unavailable.
    deferred_direct: bool,
    /// The last try through Tor did not fail for Tor's sake: this program
    /// held the transaction back, or the node would not take it. No
    /// agreement sends it directly for that.
    not_tor: bool,
}

impl Sent {
    /// From now on over this program's own connections, `peers`: the stem
    /// to one of them, or the announcement to all once the stem's time is
    /// up. Nothing if it is in a block, was seen in a node's pool, or there
    /// is nobody connected.
    fn go_direct(&mut self, now: Instant, peers: &[SocketAddr], paused: bool) -> Option<Do> {
        self.deferred_direct = paused;
        if paused || peers.is_empty() || self.mined.is_some() || self.seen {
            return None;
        }
        let spread = self.excesses.first().and_then(|excess| excess.last()).copied().map_or(0, usize::from);
        let to = spread.checked_rem(peers.len()).and_then(|at| peers.get(at)).copied()?;
        self.route = Route::Direct;
        Some(match self.stage {
            Stage::Stem { .. } => {
                self.stage = Stage::Stem { at: now };
                Do::Stem {
                    to,
                    tx: Box::new(self.tx.clone()),
                }
            }
            Stage::Open { .. } => {
                self.stage = Stage::Open { at: now, asked: None };
                Do::Announce {
                    to: peers.to_vec(),
                    tx: Box::new(self.tx.clone()),
                }
            }
        })
    }

    /// A try through Tor, now.
    fn through_tor(&mut self, fluff: bool) -> Do {
        self.deferred_direct = false;
        let tries = match self.route {
            Route::Tor { tries, .. } => tries,
            Route::Direct => 0,
        };
        self.route = Route::Tor {
            busy: true,
            failed: None,
            tries: tries.saturating_add(1),
        };
        Do::Send {
            key: self.excesses.clone(),
            tx: Box::new(self.tx.clone()),
            fluff,
            turn: tries.saturating_add(usize::from(self.excesses.first().and_then(|e| e.last()).copied().unwrap_or(0))),
        }
    }
}

/// What is to be done with a transaction now.
#[derive(Debug)]
pub enum Do {
    /// Give it to this node as a stem transaction.
    Stem {
        /// The node.
        to: SocketAddr,
        /// The transaction.
        tx: Box<Transaction>,
    },
    /// Announce it to these nodes.
    Announce {
        /// The nodes.
        to: Vec<SocketAddr>,
        /// The transaction.
        tx: Box<Transaction>,
    },
    /// Send it through Tor.
    Send {
        /// Its kernels.
        key: Vec<[u8; 33]>,
        /// The transaction.
        tx: Box<Transaction>,
        /// To be announced at once.
        fluff: bool,
        /// Where among the nodes to start.
        turn: usize,
    },
    /// Ask this node for the transaction with this kernel.
    Ask {
        /// The node.
        to: SocketAddr,
        /// The hash of the kernel.
        kernel: Hash,
    },
}

/// The transactions this program has sent and what it knows of each.
#[derive(Default)]
pub struct Outbox {
    salt: std::collections::hash_map::RandomState,
    sent: Vec<Sent>,
    turn: usize,
    paused: bool,
    /// The user agreed that a transaction Tor fails to send goes out over
    /// this program's own connections.
    direct: bool,
    /// The owner switched Tor off (K189, K193): the direct way is the only
    /// one for as long as it is.
    tor_off: bool,
    /// Why the last try through Tor failed, until one succeeds.
    trouble: Option<String>,
    /// Whether that trouble was a failure of Tor, and not a node's refusal
    /// or this program holding the transaction back.
    trouble_tor: bool,
    /// The last new transaction was not taken: there was no room.
    turned_away: bool,
    /// There was a gap in the blocks: the coins are to be looked at again.
    unsettled: bool,
}

impl Outbox {
    pub(crate) fn permitted_now(&self, key:&[[u8;33]], live:&Live) -> bool {
        !self.paused && self.sent.iter().any(|item| item.excesses == key
            && item.mined.is_none() && fits(&item.tx, live).is_ok())
    }

    /// The owner of the chain refreshes this before each delivery decision.
    /// Results from attempts already in flight and route choices still apply.
    pub fn set_delivery_ready(&mut self, ready: bool) {
        self.paused = !ready;
    }

    /// Nothing sent yet. `direct`: the user agreed that a transaction Tor
    /// fails to send goes out from this computer's address.
    pub fn new(direct: bool) -> Outbox {
        Outbox {
            direct,
            ..Outbox::default()
        }
    }

    /// The same, with Tor switched off from the start or not.
    pub fn with_tor(direct: bool, tor_off: bool) -> Outbox {
        Outbox {
            direct,
            tor_off,
            ..Outbox::default()
        }
    }

    /// Whether a transaction Tor fails to send goes the direct way: the
    /// user agreed to it, or switched Tor off.
    pub fn direct(&self) -> bool {
        self.direct || self.tor_off
    }

    /// K193: the owner switched Tor off or back on while the program runs.
    /// Off: every transaction whose try through Tor has failed and that no
    /// try is under way for goes over the program's own connections now;
    /// one a try is under way for goes when that try ends. Back on: what
    /// has not gone out yet is tried through Tor again, and the direct way
    /// is open only where the owner agreed to it - for everything, or for
    /// one transaction (K192). A transaction that went out directly is not
    /// taken back; a direct stem whose time is up without the direct way
    /// being agreed to is sent through Tor to be announced.
    pub fn tor_switched(&mut self, off: bool, now: Instant, peers: &[SocketAddr]) -> Vec<Do> {
        self.tor_off = off;
        if !off {
            return Vec::new();
        }
        // what Tor could not do is no trouble any more: it is not asked to
        self.trouble = None;
        self.sent.iter_mut().filter(|sent| matches!(sent.route, Route::Tor { busy: false, failed: Some(_), .. })).filter_map(|sent| sent.go_direct(now, peers, self.paused)).collect()
    }

    /// Why a transaction is not out, in words, while it is not.
    pub fn trouble(&self) -> Option<&str> {
        let tried = self.try_trouble();
        // a failure of Tor is said first: the owner can answer it
        if self.turned_away && !(self.trouble_tor && tried.is_some())
            && self.sent.len() >= MAX_SENT && self.sent.iter().all(|sent| sent.mined.is_none()) {
            return Some(FULL);
        }
        tried
    }

    /// Why the last try through Tor did not send, while that matters.
    fn try_trouble(&self) -> Option<&str> {
        self.trouble.as_deref().filter(|_| self.sent.iter().any(|sent| matches!(sent.route, Route::Tor { .. }) && sent.mined.is_none() && !sent.seen))
    }

    /// Whether the trouble said by [`trouble`](Self::trouble) is Tor's: only
    /// then is the owner asked about the direct way.
    pub fn tor_trouble(&self) -> bool {
        self.trouble_tor && self.try_trouble().is_some()
    }

    /// Whether any transaction is kept track of that is not in a block.
    pub fn waiting(&self) -> bool {
        self.sent.iter().any(|sent| sent.mined.is_none())
    }

    /// Local delivery phases only. No IDs, destinations or inferred relay hops.
    pub(crate) fn propagation(&self) -> (usize, usize) {
        let active = self.sent.iter().filter(|tx| tx.mined.is_none() && !tx.seen);
        let stem = active.clone().filter(|tx| matches!(tx.stage, Stage::Stem { .. })).count();
        (stem, active.count().saturating_sub(stem))
    }

    /// Whether any transaction is kept track of at all.
    pub fn is_empty(&self) -> bool {
        self.sent.is_empty()
    }

    /// The kernels to look out for among what nodes send.
    pub fn watched(&self) -> Vec<([u8; 33], Hash)> {
        self.sent.iter().filter(|sent| sent.mined.is_none() && !sent.seen)
            .flat_map(|sent| sent.tx.kernels().iter().map(|kernel| (kernel.excess.0, kernel.hash()))).collect()
    }

    /// The transactions a node may ask this program for: those it has
    /// announced itself over its own connections, by the hash of each
    /// kernel. A stem transaction is given to nobody but the node it was
    /// sent to, and one sent through Tor to nobody over these connections.
    pub fn announced(&self) -> Vec<(Hash, Transaction)> {
        self.announced_transactions().map(|(kernel, tx)| (kernel, tx.clone())).collect()
    }

    pub(crate) fn announced_transactions(&self) -> impl Iterator<Item = (Hash, &Transaction)> {
        self.sent
            .iter()
            .filter(|sent| {
                !self.paused && (self.direct() || sent.direct)
                    && sent.mined.is_none()
                    && sent.route == Route::Direct
                    && matches!(sent.stage, Stage::Open { .. })
            })
            .flat_map(|sent| sent.tx.kernels().iter().map(|kernel| (kernel.hash(), &sent.tx)))
    }

    /// The wallet hands a transaction over. `live` is the verified state,
    /// if there is one; `at_tip` whether it stands at the tip of the header
    /// chain with no node claiming more; `peers` the nodes connected now.
    ///
    /// The answer is what is known at this moment. For a transaction this
    /// program has sent before it is "accepted" once a node was found to
    /// hold it or it is in a block, and "unknown" until then; it is not
    /// sent again. A new transaction is checked against the verified
    /// state: one that cannot be valid is "rejected" and not sent. One
    /// that can is sent through Tor as a stem transaction and is
    /// "unknown": whether a node took it is seen only when one hands it
    /// back or it is in a block. Without a verified state at the tip
    /// a well-formed transaction is not sent and the answer is "unknown".
    ///
    /// A transaction this program does not know that is in the verified
    /// chain already - handed over again after this program was started
    /// anew - is "accepted": it is in a block. It is sent nowhere and not
    /// kept track of; the wallet finds its kernel in the blocks.
    pub fn post(&mut self, bytes: &[u8], now: Instant, live: Option<&Live>, at_tip: bool) -> (Posted, Option<Do>) {
        let Ok(tx) = read(bytes) else {
            return (Posted::Rejected, None);
        };
        if self.paused { return (Posted::Unknown, None); }
        let known = excesses(&tx);
        if let Some(sent) = self.sent.iter().find(|sent| sent.excesses == known) {
            let accepted = sent.seen || sent.mined.is_some();
            return (if accepted { Posted::Accepted } else { Posted::Unknown }, None);
        }
        let (Some(live), true) = (live, at_tip) else {
            return (Posted::Unknown, None);
        };
        if tx.validate(Weighting::AsTransaction).is_ok() && in_chain(&tx, live) {
            return (Posted::Accepted, None);
        }
        if fits(&tx, live).is_err() {
            return (Posted::Rejected, None);
        }
        if self.sent.len() >= MAX_SENT {
            // the one longest in a block makes way; or the oldest whose
            // inputs are gone - not before room is needed, because a turn
            // of the chain can bring them back
            let mined = (0..self.sent.len()).filter(|at| self.sent.get(*at).is_some_and(|sent| sent.mined.is_some())).min_by_key(|at| self.sent.get(*at).and_then(|sent| sent.mined));
            let Some(oldest) = mined.or_else(|| self.sent.iter().position(|sent| spent_elsewhere(&sent.tx, live))) else {
                self.turned_away = true;
                return (Posted::Unknown, None);
            };
            self.sent.remove(oldest);
        }
        self.turned_away = false;
        let mut sent = Sent {
            observation: Default::default(),
            excesses: known,
            tx,
            stage: Stage::Stem { at: now },
            route: Route::Tor {
                busy: false,
                failed: None,
                tries: 0,
            },
            seen: false,
            mined: None,
            direct: false,
            deferred_direct: false,
            not_tor: false,
        };
        let todo = sent.through_tor(false);
        // trouble with an earlier payment that a node has shown since is not this one's
        if self.try_trouble().is_none() {
            self.trouble = None;
            self.trouble_tor = false;
        }
        self.sent.push(sent);
        (Posted::Unknown, Some(todo))
    }

    /// K192: the owner agrees that this one transaction - one this program
    /// keeps track of - goes out from this computer's address when Tor
    /// fails to send it. If a try through Tor has failed already and none
    /// is under way, it goes over the program's own connections at once;
    /// otherwise when the try under way fails. A transaction that Tor does
    /// send is not sent directly as well. Says whether the transaction is
    /// one this program keeps track of.
    pub fn agree_direct(&mut self, bytes: &[u8], now: Instant, peers: &[SocketAddr]) -> (bool, Option<Do>) {
        let Ok(tx) = read(bytes) else {
            return (false, None);
        };
        let known = excesses(&tx);
        let Some(sent) = self.sent.iter_mut().find(|sent| sent.excesses == known) else {
            return (false, None);
        };
        sent.direct = true;
        let todo = match sent.route {
            Route::Tor { busy: false, failed: Some(_), .. } if !sent.not_tor => sent.go_direct(now, peers, self.paused),
            _ => None,
        };
        (true, todo)
    }

    /// How a try through Tor for the transaction with these kernels went.
    /// When Tor failed it and the user agreed, the transaction goes out
    /// over this program's own connections, `peers`, from then on. A try
    /// this program held back itself, or one a node refused, is no failure
    /// of Tor: the transaction stays with Tor and is tried again.
    pub fn sent(&mut self, key: &[[u8; 33]], result: Result<(), crate::send::Failed>, now: Instant, peers: &[SocketAddr]) -> Option<Do> {
        let direct = self.direct();
        // Tor still keeps another payment back: a try this program held back
        // itself must not hide the reason the owner can answer.
        let tor_keeps_another = self.trouble_tor && self.trouble.is_some() && self.sent.iter().any(|other| {
            other.excesses != key && !other.not_tor && !other.seen && other.mined.is_none()
                && matches!(other.route, Route::Tor { failed: Some(_), .. } | Route::Tor { busy: true, .. })
        });
        let sent = self.sent.iter_mut().find(|sent| sent.excesses == key)?;
        let Route::Tor { tries, .. } = sent.route else {
            return None;
        };
        // Announced again after a node had shown it: whatever came of it, the
        // payment is no trouble. It is looked at again after the same while.
        if sent.seen {
            // Tor failed it and the owner agreed to the direct way: that one is left
            if matches!(&result, Err(failed) if failed.cause == crate::send::Cause::Tor)
                && (direct || sent.direct) && !self.paused && !peers.is_empty() {
                sent.seen = false;
                return sent.go_direct(now, peers, false);
            }
            sent.observation.seen(now);
            sent.route = Route::Tor { busy: false, failed: None, tries };
            return None;
        }
        match result {
            Ok(()) => {
                sent.observation.sent(now);
                sent.deferred_direct = false;
                sent.not_tor = false;
                self.trouble = None;
                sent.route = Route::Tor {
                    busy: false,
                    failed: None,
                    tries,
                };
                // the time of the stem runs from when it went
                if let Stage::Stem { .. } = sent.stage {
                    sent.stage = Stage::Stem { at: now };
                }
                None
            }
            Err(failed) => {
                sent.route = Route::Tor {
                    busy: false,
                    failed: Some(now),
                    tries,
                };
                sent.not_tor = failed.cause != crate::send::Cause::Tor;
                // the direct way: agreed to for everything, or for this one (K192),
                // and only for what Tor failed to send
                if !sent.not_tor && (direct || sent.direct) {
                    if let Some(todo) = sent.go_direct(now, peers, self.paused) {
                        return Some(todo);
                    }
                }
                if failed.cause == crate::send::Cause::Held && tor_keeps_another {
                    return None;
                }
                self.trouble_tor = failed.cause == crate::send::Cause::Tor;
                self.trouble = Some(failed.why);
                None
            }
        }
    }

    /// A node handed this program a transaction with these kernels, not as
    /// a stem: it holds it. True if one of the transactions kept track of
    /// is in it - alone, or joined with others on its way.
    pub fn heard(&mut self, kernels: &[Hash]) -> bool {
        self.observe(kernels, None, Instant::now())
    }

    pub(crate) fn observe(&mut self, kernels: &[Hash], source: Option<u64>, received: Instant) -> bool {
        let mut any = false;
        for sent in &mut self.sent {
            if sent.mined.is_some() || !sent.observation.current(received)
                || !sent.tx.kernels().iter().all(|kernel| kernels.contains(&kernel.hash())) {
                continue;
            }
            // Every match must be complete within this single verified transaction.
            sent.observation.add(source, received, crate::node::clock_ms() / 60_000);
            // The node that got the stem can hand it back without passing
            // it on: that does not show that the network has it.
            if sent.observation.echo(source) {
                continue;
            }
            any |= !sent.seen;
            sent.seen = true;
            sent.observation.seen(received);
        }
        any
    }

    /// The block at `height` was applied, with these kernels.
    pub fn block(&mut self, height: u64, kernels: &[[u8; 33]]) {
        for sent in &mut self.sent {
            if sent.mined.is_none() && sent.excesses.iter().all(|excess| kernels.contains(excess)) {
                sent.mined = Some(height);
            }
        }
    }

    /// A block took these coins. A transaction that wanted one of them and is
    /// in no block is forgotten: should the coin be there again, only the
    /// wallet knows whether it still wants it sent, and hands it over anew.
    pub fn spent(&mut self, inputs: &[[u8; 33]]) {
        self.sent.retain(|sent| {
            let mine: Vec<CommitWrapper> = sent.tx.inputs().into();
            sent.mined.is_some() || !mine.iter().any(|input| inputs.contains(&input.commitment().0))
        });
    }

    /// After a gap in the blocks, with the verified state at the tip: a
    /// transaction whose coin was taken in the gap is forgotten as well.
    pub fn settle(&mut self, live: &Live) {
        if std::mem::take(&mut self.unsettled) {
            self.sent.retain(|sent| sent.mined.is_some() || !spent_elsewhere(&sent.tx, live));
        }
    }

    /// The chain turned onto another branch at the block `to`: what was in a
    /// block above it is in no block until it is found in one again. `None`:
    /// somewhere below everything remembered. Whether what was in a block is
    /// still wanted only the wallet knows then, and hands it over anew; the
    /// coins of the others are looked at by [`Self::settle`].
    pub fn taken_back(&mut self, to: Option<u64>) {
        if to.is_none() {
            self.sent.retain(|sent| sent.mined.is_none());
            self.unsettled = true;
            return;
        }
        for sent in &mut self.sent {
            if sent.mined.is_some_and(|height| to.is_none_or(|to| height > to)) {
                sent.mined = None;
                // Inclusion consumed the old pool observation. Await fresh evidence.
                sent.seen = false;
                sent.observation.reset(Instant::now());
            }
        }
    }

    /// What is due at `now`. Through Tor: a try that failed is made again
    /// after a while; a stem whose time is up is sent once more to be
    /// announced, and so again every so often. Over this program's own
    /// connections `peers`: a stem whose time is up is announced to all of
    /// them; an announced transaction no node was found to hold is asked
    /// for, one node at a time, and announced again every so often. One that
    /// a node held long ago and that is in no block is treated so again.
    pub fn tend(&mut self, now: Instant, peers: &[SocketAddr]) -> Vec<Do> {
        let mut due = Vec::new();
        if self.paused { return due; }
        let direct = self.direct();
        for sent in &mut self.sent {
            // One seen long ago and in no block can have fallen out of the pools.
            if sent.seen && sent.route == Route::Direct && (direct || sent.direct)
                && !peers.is_empty() && sent.observation.stale(now) {
                sent.seen = false;
            }
            // Through Tor it is announced once more, and stays "seen" until the
            // answer: a node that refuses it holds it still (see `sent`).
            if sent.seen && sent.mined.is_none() && sent.observation.stale(now)
                && matches!(sent.route, Route::Tor { busy: false, .. }) {
                sent.stage = Stage::Open { at: now, asked: Some(now) };
                due.push(sent.through_tor(true));
                continue;
            }
            if sent.mined.is_some() || sent.seen {
                continue;
            }
            if let Route::Tor { busy, failed, .. } = sent.route {
                if busy {
                    continue;
                }
                let open = matches!(sent.stage, Stage::Open { .. });
                if let Some(failed) = failed {
                    if sent.deferred_direct && (direct || sent.direct) && !peers.is_empty() {
                        due.extend(sent.go_direct(now, peers, false));
                    } else if now.saturating_duration_since(failed) >= RETRY_AFTER {
                        due.push(sent.through_tor(open));
                    }
                    continue;
                }
                match sent.stage {
                    Stage::Stem { at } if now.saturating_duration_since(at) >= STEM_FOR => {
                        sent.stage = Stage::Open { at: now, asked: None };
                        due.push(sent.through_tor(true));
                    }
                    Stage::Open { at, asked } if now.saturating_duration_since(asked.unwrap_or(at)) >= RESEND_EVERY => {
                        sent.stage = Stage::Open { at, asked: Some(now) };
                        due.push(sent.through_tor(true));
                    }
                    Stage::Stem { .. } | Stage::Open { .. } => {}
                }
                continue;
            }
            // Keep the history of a stem sent while Tor was off, but
            // require current permission for another direct transmission.
            if !(direct || sent.direct) {
                // Tor is on again and the direct way is closed: a stem nobody
                // handed back is not left with no one, it is sent through
                // Tor to be announced.
                if matches!(sent.stage, Stage::Stem { at } if now.saturating_duration_since(at) >= STEM_FOR) {
                    sent.stage = Stage::Open { at: now, asked: None };
                    due.push(sent.through_tor(true));
                }
                continue;
            }
            if peers.is_empty() {
                continue;
            }
            match sent.stage {
                Stage::Stem { at } if now.saturating_duration_since(at) >= STEM_FOR => {
                    sent.stage = Stage::Open { at: now, asked: None };
                    due.push(Do::Announce {
                        to: peers.to_vec(),
                        tx: Box::new(sent.tx.clone()),
                    });
                }
                // only after a question since the last announcement had
                // its time to be answered
                Stage::Open { at, asked: Some(asked) } if now.saturating_duration_since(asked) >= ASK_EVERY
                    && now.saturating_duration_since(at) >= ANNOUNCE_EVERY => {
                    sent.stage = Stage::Open { at: now, asked: None };
                    due.push(Do::Announce {
                        to: peers.to_vec(),
                        tx: Box::new(sent.tx.clone()),
                    });
                }
                Stage::Open { at, asked } if now.saturating_duration_since(asked.unwrap_or(at)) >= ASK_EVERY => {
                    self.turn = self.turn.wrapping_add(1);
                    let to = self.turn.checked_rem(peers.len()).and_then(|at| peers.get(at)).copied();
                    let kernel = sent.tx.kernels().first().map(Hashed::hash);
                    if let (Some(to), Some(kernel)) = (to, kernel) {
                        sent.stage = Stage::Open { at, asked: Some(now) };
                        due.push(Do::Ask { to, kernel });
                    }
                }
                Stage::Stem { .. } | Stage::Open { .. } => {}
            }
        }
        due
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn local_phases_exclude_confirmed_and_seen_transactions() {
        let now = Instant::now();
        let mut out = Outbox::new(false);
        out.sent.push(Sent {
            observation: Default::default(),
            tx: Transaction::empty(), excesses: vec![], stage: Stage::Stem { at: now },
            route: Route::Tor { busy: false, failed: None, tries: 1 },
            seen: false, mined: None, direct: false, deferred_direct: false, not_tor: false,
        });
        assert_eq!(out.propagation(), (1, 0));
        out.set_delivery_ready(false);
        assert!(out.tend(now + STEM_FOR, &[]).is_empty());
        assert_eq!(out.propagation(), (1, 0));
        out.set_delivery_ready(true);
        assert_eq!(out.tend(now + STEM_FOR, &[]).len(), 1);
        assert_eq!(out.propagation(), (0, 1));
        out.sent[0].seen = true;
        assert_eq!(out.propagation(), (0, 0));
        out.sent[0].seen = false;
        out.sent[0].mined = Some(1);
        assert_eq!(out.propagation(), (0, 0));
    }

    const HOUR: Duration = Duration::from_secs(3600);

    fn two_peers() -> Vec<SocketAddr> {
        vec!["203.0.113.1:3414".parse().unwrap(), "203.0.113.2:3414".parse().unwrap()]
    }

    /// One transaction a try through Tor is under way for. `all`: the
    /// direct way is agreed to for everything; `one`: for this one (K192).
    fn under_way(all: bool, one: bool, open: bool, now: Instant) -> (Outbox, Vec<[u8; 33]>) {
        let key = vec![[7u8; 33]];
        let mut out = Outbox::new(all);
        out.sent.push(Sent {
            observation: Default::default(),
            tx: Transaction::empty(), excesses: key.clone(),
            stage: if open { Stage::Open { at: now, asked: None } } else { Stage::Stem { at: now } },
            route: Route::Tor { busy: true, failed: None, tries: 1 },
            seen: false, mined: None, direct: one, deferred_direct: false, not_tor: false,
        });
        (out, key)
    }

    /// Every try through Tor that `tend` asks for from `from` on, for two
    /// hours, ends with `failed`. How many tries through Tor were asked
    /// for, and how many things were to be done over the program's own
    /// connections.
    fn two_hours(out: &mut Outbox, key: &[[u8; 33]], failed: &crate::send::Failed, from: Instant, peers: &[SocketAddr]) -> (usize, usize) {
        let (mut through_tor, mut direct) = (0, 0);
        let mut at = from;
        while at < from + 2 * HOUR {
            let due = out.tend(at, peers);
            let tries = due.iter().filter(|todo| matches!(todo, Do::Send { .. })).count();
            through_tor += tries;
            direct += due.len() - tries;
            if tries > 0 {
                direct += out.sent(key, Err(failed.clone()), at, peers).iter().count();
            }
            at += RETRY_AFTER.min(Duration::from_secs(30));
        }
        (through_tor, direct)
    }

    /// This program's own check held the transaction back - the wallet is
    /// not at the verified tip, the main loop did not answer. Tor did not
    /// fail, so no agreement to the direct way sends it from this
    /// computer's address: it stays with Tor, is tried again as usual, and
    /// the reason is said.
    #[test]
    fn a_try_held_back_here_never_takes_the_direct_way() {
        let held = crate::send::Failed::held(crate::send::HELD);
        let peers = two_peers();
        for (all, one, open) in [(true, false, false), (false, true, false), (true, false, true), (true, true, true), (false, false, false)] {
            let now = Instant::now();
            let (mut out, key) = under_way(all, one, open, now);
            assert!(out.sent(&key, Err(held.clone()), now, &peers).is_none(), "{all} {one} {open}");
            assert!(matches!(out.sent[0].route, Route::Tor { busy: false, failed: Some(_), .. }), "{all} {one} {open}");
            assert!(!out.sent[0].deferred_direct);
            assert_eq!(out.trouble(), Some(crate::send::HELD));
            assert!(!out.tor_trouble());
            assert!(out.announced().is_empty());
            assert!(out.tend(now + RETRY_AFTER - Duration::from_millis(1), &peers).is_empty());
            let (through_tor, direct) = two_hours(&mut out, &key, &held, now + RETRY_AFTER, &peers);
            assert!(through_tor >= 100, "tried again through Tor: {through_tor}");
            assert_eq!(direct, 0, "{all} {one} {open}");
            assert!(matches!(out.sent[0].route, Route::Tor { .. }));
            assert_eq!(out.trouble(), Some(crate::send::HELD));
        }
    }

    /// The same while the basis of payment is unavailable: nothing is put
    /// off for the direct way, and when the basis is back the transaction
    /// waits for its next try through Tor.
    #[test]
    fn a_try_held_back_here_while_paused_defers_no_direct_sending() {
        let held = crate::send::Failed::held(crate::send::HELD);
        let peers = two_peers();
        for (all, one) in [(true, false), (false, true)] {
            let now = Instant::now();
            let (mut out, key) = under_way(all, one, false, now);
            out.set_delivery_ready(false);
            assert!(out.sent(&key, Err(held.clone()), now, &peers).is_none());
            assert!(!out.sent[0].deferred_direct, "{all} {one}");
            out.set_delivery_ready(true);
            assert!(out.tend(now + Duration::from_millis(1), &peers).is_empty(), "{all} {one}");
            assert!(matches!(out.sent[0].route, Route::Tor { .. }));
            let (through_tor, direct) = two_hours(&mut out, &key, &held, now + RETRY_AFTER, &peers);
            assert!(through_tor >= 100);
            assert_eq!(direct, 0, "{all} {one}");
            assert!(matches!(out.sent[0].route, Route::Tor { .. }));
        }
    }

    /// A node that was reached through Tor and would not take the
    /// transaction: Tor works. What the node refused is not announced
    /// from this computer's address, whatever was agreed.
    #[test]
    fn a_transaction_a_node_refused_never_takes_the_direct_way() {
        let words = crate::send::pushed(br#"{"id":1,"jsonrpc":"2.0","result":{"Err":{"Internal":"tx pool: DuplicateCommitment"}}}"#).unwrap_err();
        let refused = crate::send::Failed::node(words.clone());
        let peers = two_peers();
        for (all, one, open) in [(true, false, true), (false, true, true), (true, false, false)] {
            for paused in [false, true] {
                let now = Instant::now();
                let (mut out, key) = under_way(all, one, open, now);
                out.set_delivery_ready(!paused);
                assert!(out.sent(&key, Err(refused.clone()), now, &peers).is_none(), "{all} {one} {open}");
                assert!(!out.sent[0].deferred_direct);
                out.set_delivery_ready(true);
                assert!(matches!(out.sent[0].route, Route::Tor { busy: false, failed: Some(_), .. }));
                assert_eq!(out.trouble(), Some(words.as_str()));
                assert!(out.tend(now + Duration::from_millis(1), &peers).is_empty());
                let (through_tor, direct) = two_hours(&mut out, &key, &refused, now + RETRY_AFTER, &peers);
                assert!(through_tor >= 100);
                assert_eq!(direct, 0, "{all} {one} {open} {paused}");
                assert!(matches!(out.sent[0].route, Route::Tor { .. }));
                assert!(out.announced().is_empty());
            }
        }
    }

    /// Tor itself failed, and the user agreed: the direct way, as ever -
    /// at once, or as soon as the basis of payment is back.
    #[test]
    fn a_failure_of_tor_takes_the_direct_way_that_was_agreed_to() {
        let down = crate::send::Failed::tor(crate::send::TOR_DOWN);
        let peers = two_peers();
        for (all, one) in [(true, false), (false, true)] {
            let now = Instant::now();
            let (mut out, key) = under_way(all, one, false, now);
            assert!(matches!(out.sent(&key, Err(down.clone()), now, &peers), Some(Do::Stem { .. })), "{all} {one}");
            assert_eq!(out.sent[0].route, Route::Direct);
            assert_eq!(out.trouble(), None);
            let (mut out, key) = under_way(all, one, true, now);
            assert!(matches!(out.sent(&key, Err(down.clone()), now, &peers), Some(Do::Announce { .. })), "{all} {one}");
            assert_eq!(out.sent[0].route, Route::Direct);
            // put off while the basis of payment is unavailable
            let (mut out, key) = under_way(all, one, false, now);
            out.set_delivery_ready(false);
            assert!(out.sent(&key, Err(down.clone()), now, &peers).is_none());
            assert!(out.sent[0].deferred_direct);
            out.set_delivery_ready(true);
            let due = out.tend(now + Duration::from_millis(1), &peers);
            assert!(matches!(&due[..], [Do::Stem { .. }]), "{due:?}");
            assert_eq!(out.sent[0].route, Route::Direct);
        }
        // without the agreement nothing goes directly
        let now = Instant::now();
        let (mut out, key) = under_way(false, false, false, now);
        assert!(out.sent(&key, Err(down.clone()), now, &peers).is_none());
        assert_eq!(out.trouble(), Some(crate::send::TOR_DOWN));
        assert!(out.tor_trouble());
        assert_eq!(two_hours(&mut out, &key, &down, now + RETRY_AFTER, &peers).1, 0);
    }

    /// K192 given after a try ended: the transaction goes directly at once
    /// only if it was Tor that failed. After a try this program held back
    /// the agreement waits for a failure of Tor.
    #[test]
    fn an_agreement_given_after_a_try_held_back_here_waits_for_a_failure_of_tor() {
        use grin_core::core::transaction::TxKernel;
        grin_core::global::set_local_chain_type(grin_core::global::ChainTypes::AutomatedTesting);
        let tx = Transaction::empty().with_kernel(TxKernel::empty());
        let bytes = ser::ser_vec(&tx, ProtocolVersion::local()).unwrap();
        let peers = two_peers();
        let now = Instant::now();
        let waiting = |failed: crate::send::Failed| {
            let mut out = Outbox::new(false);
            out.sent.push(Sent {
                observation: Default::default(),
                excesses: excesses(&tx), tx: tx.clone(), stage: Stage::Stem { at: now },
                route: Route::Tor { busy: true, failed: None, tries: 1 },
                seen: false, mined: None, direct: false, deferred_direct: false, not_tor: false,
            });
            assert!(out.sent(&excesses(&tx), Err(failed), now, &peers).is_none());
            out
        };
        let mut out = waiting(crate::send::Failed::held(crate::send::HELD));
        assert!(matches!(out.agree_direct(&bytes, now, &peers), (true, None)));
        assert!(matches!(out.sent[0].route, Route::Tor { .. }));
        let due = out.tend(now + RETRY_AFTER, &peers);
        assert!(matches!(&due[..], [Do::Send { .. }]), "{due:?}");
        // that try fails for Tor's sake: now it goes
        let todo = out.sent(&excesses(&tx), Err(crate::send::Failed::tor(crate::send::TOR_DOWN)), now + RETRY_AFTER, &peers);
        assert!(matches!(todo, Some(Do::Stem { .. })));
        let mut out = waiting(crate::send::Failed::node("the node would not take it"));
        assert!(matches!(out.agree_direct(&bytes, now, &peers), (true, None)));
        let mut out = waiting(crate::send::Failed::tor(crate::send::TOR_DOWN));
        assert!(matches!(out.agree_direct(&bytes, now, &peers), (true, Some(Do::Stem { .. }))));
        assert_eq!(out.sent[0].route, Route::Direct);
    }

    /// The trail of blocks looked at: the newest is where to go on from;
    /// when the chain turns, everything that is not on it any more is
    /// dropped and the block where the branches part is found - or nothing
    /// is, when the turn is below everything remembered. Only so many
    /// blocks are remembered.
    #[test]
    fn the_trail_finds_where_the_branches_part() {
        let tip = |height: u64, branch: u8| Tip { height, hash: [branch; 32] };
        let mut trail = Trail::default();
        assert_eq!((trail.at(), trail.back_to(|_| Some([1; 32]))), (None, None));
        for height in 10..=15 {
            trail.push(tip(height, 1));
        }
        assert_eq!(trail.at(), Some(tip(15, 1)));
        // nothing turned
        assert_eq!(trail.back_to(|_| Some([1; 32])), Some(15));
        // the chain is another branch above 12
        let turned = |height: u64| Some(if height <= 12 { [1; 32] } else { [2; 32] });
        assert_eq!(trail.back_to(turned), Some(12));
        assert_eq!(trail.at(), Some(tip(12, 1)));
        trail.push(tip(13, 2));
        assert_eq!(trail.back_to(turned), Some(13));
        // a chain that is shorter now, and one that is another all the way down
        assert_eq!(trail.back_to(|height| (height <= 11).then_some([1; 32])), Some(11));
        assert_eq!((trail.back_to(|_| Some([3; 32])), trail.at()), (None, None));
        // no more than TRAIL blocks
        for height in 0..(TRAIL as u64 + 50) {
            trail.push(tip(height, 1));
        }
        assert_eq!(trail.back_to(|_| Some([1; 32])), Some(TRAIL as u64 + 49));
        let low = |height: u64| Some(if height < 50 { [1; 32] } else { [2; 32] });
        assert_eq!(trail.back_to(low), None, "the block where they part is not remembered any more");
        trail.push(tip(7, 1));
        trail.clear();
        assert_eq!(trail.at(), None);
    }
}
