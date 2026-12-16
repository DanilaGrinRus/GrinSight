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
//! holds it.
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
/// is in a block makes way; if none is, a new transaction is not taken.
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

/// Where a transaction that was sent stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Given to one node as a stem transaction.
    Stem { at: Instant },
    /// Announced by this program.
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
    /// taken back.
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
        self.trouble.as_deref().filter(|_| self.sent.iter().any(|sent| matches!(sent.route, Route::Tor { .. }) && sent.mined.is_none() && !sent.seen))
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
            // the one longest in a block makes way
            let Some(oldest) = (0..self.sent.len()).filter(|at| self.sent.get(*at).is_some_and(|sent| sent.mined.is_some())).min_by_key(|at| self.sent.get(*at).and_then(|sent| sent.mined)) else {
                return (Posted::Unknown, None);
            };
            self.sent.remove(oldest);
        }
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
        };
        let todo = sent.through_tor(false);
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
            Route::Tor { busy: false, failed: Some(_), .. } => sent.go_direct(now, peers, self.paused),
            _ => None,
        };
        (true, todo)
    }

    /// How a try through Tor for the transaction with these kernels went.
    /// When it failed and the user agreed, the transaction goes out over
    /// this program's own connections, `peers`, from then on.
    pub fn sent(&mut self, key: &[[u8; 33]], result: Result<(), String>, now: Instant, peers: &[SocketAddr]) -> Option<Do> {
        let direct = self.direct();
        let sent = self.sent.iter_mut().find(|sent| sent.excesses == key)?;
        let Route::Tor { tries, .. } = sent.route else {
            return None;
        };
        match result {
            Ok(()) => {
                sent.observation.sent(now);
                sent.deferred_direct = false;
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
            Err(why) => {
                sent.route = Route::Tor {
                    busy: false,
                    failed: Some(now),
                    tries,
                };
                // the direct way: agreed to for everything, or for this one (K192)
                if direct || sent.direct {
                    if let Some(todo) = sent.go_direct(now, peers, self.paused) {
                        return Some(todo);
                    }
                }
                self.trouble = Some(why);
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
            any |= !sent.seen;
            sent.seen = true;
            sent.observation.add(source, received, crate::node::clock_ms() / 60_000);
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

    /// The chain turned onto another branch at the block `to` (`None`:
    /// somewhere below everything remembered): what was in a block above
    /// it is in no block until it is found in one again.
    pub fn taken_back(&mut self, to: Option<u64>) {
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
    /// for, one node at a time.
    pub fn tend(&mut self, now: Instant, peers: &[SocketAddr]) -> Vec<Do> {
        let mut due = Vec::new();
        if self.paused { return due; }
        let direct = self.direct();
        for sent in &mut self.sent {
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
            if !(direct || sent.direct) || peers.is_empty() {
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
            seen: false, mined: None, direct: false, deferred_direct: false,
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

    // SECURITY PROBE (audit 16.12.2026): report-05 A1/A2/A3. Feeds Outbox::sent
    // the exact error texts a try through Tor can end with while Tor itself
    // works - the local gate refusal of send.rs Gate::check (P2P path), the
    // same refusal as the API path words it ("no connection"), and a public
    // node's refusal produced by the real send::pushed - and prints the
    // route afterwards and what tend asks for. It asserts nothing about
    // good or bad; it only shows the facts.
    #[test]
    fn sec_probe_tor_try_errors_and_the_direct_way() {
        const GATE: &str = "transaction delivery is waiting for verified chain state";
        let node_refused = crate::send::pushed(br#"{"id":1,"jsonrpc":"2.0","result":{"Err":{"Internal":"tx pool: DuplicateCommitment"}}}"#).unwrap_err();
        println!("PROBE node refusal text from send::pushed: {node_refused:?}");
        let peers: Vec<SocketAddr> = vec!["203.0.113.1:3414".parse().unwrap(), "203.0.113.2:3414".parse().unwrap()];
        let key = vec![[7u8; 33]];
        let name = |todo: &Do| match todo {
            Do::Stem { to, .. } => format!("Stem(direct, to {to})"),
            Do::Announce { to, .. } => format!("Announce(direct, to {} nodes)", to.len()),
            Do::Send { fluff, .. } => format!("Send(through Tor, fluff={fluff})"),
            Do::Ask { to, .. } => format!("Ask(direct, {to})"),
        };
        let names = |list: &[Do]| list.iter().map(name).collect::<Vec<_>>();
        // (label, agreed for everything, agreed for this one, stage is Open, error)
        let cases: [(&str, bool, bool, bool, &str); 8] = [
            ("gate refusal, no consent, stem", false, false, false, GATE),
            ("gate refusal, direct_post consent, stem", true, false, false, GATE),
            ("gate refusal, K192 consent for this tx, stem", false, true, false, GATE),
            ("gate refusal, direct_post consent, fluff retry", true, false, true, GATE),
            ("gate refusal as worded on the API path, direct_post consent", true, false, false, "no connection"),
            ("node refusal, no consent, fluff retry", false, false, true, &node_refused),
            ("node refusal, direct_post consent, fluff retry", true, false, true, &node_refused),
            ("node refusal, K192 consent, fluff retry", false, true, true, &node_refused),
        ];
        for (label, all, one, open, error) in cases {
            let now = Instant::now();
            let mut out = Outbox::new(all);
            out.sent.push(Sent {
                observation: Default::default(),
                tx: Transaction::empty(), excesses: key.clone(),
                stage: if open { Stage::Open { at: now, asked: None } } else { Stage::Stem { at: now } },
                // a try through Tor is under way
                route: Route::Tor { busy: true, failed: None, tries: 1 },
                seen: false, mined: None, direct: one, deferred_direct: false,
            });
            let todo = out.sent(&key, Err(error.to_string()), now, &peers);
            println!("PROBE [{label}] error={error:?}");
            println!("PROBE [{label}] right after: route={:?} action={:?} trouble={:?}", out.sent[0].route, todo.as_ref().map(name), out.trouble());
            // a later success report of a Tor try changes nothing once Direct
            if out.sent[0].route == Route::Direct {
                let late_ok = out.sent(&key, Ok(()), now + Duration::from_secs(1), &peers);
                println!("PROBE [{label}] a later Ok from a Tor try: action={:?} route={:?}", late_ok.as_ref().map(name), out.sent[0].route);
            }
            let after_retry = names(&out.tend(now + RETRY_AFTER, &peers));
            println!("PROBE [{label}] tend at +RETRY_AFTER ({RETRY_AFTER:?}): {after_retry:?} route={:?}", out.sent[0].route);
            if after_retry.iter().any(|d| d.starts_with("Send")) {
                let _ = out.sent(&key, Err(error.to_string()), now + RETRY_AFTER, &peers);
            }
            let mut through_tor = 0usize;
            let mut direct = usize::from(todo.as_ref().is_some_and(|t| !matches!(t, Do::Send { .. })));
            let mut at = now + RETRY_AFTER;
            for _ in 0..240 {
                at += Duration::from_secs(30);
                let due = out.tend(at, &peers);
                through_tor += due.iter().filter(|d| matches!(d, Do::Send { .. })).count();
                direct += due.iter().filter(|d| !matches!(d, Do::Send { .. })).count();
                // a try through Tor that tend started ends with the same error again
                if due.iter().any(|d| matches!(d, Do::Send { .. })) {
                    direct += out.sent(&key, Err(error.to_string()), at, &peers).iter().filter(|d| !matches!(d, Do::Send { .. })).count();
                }
            }
            println!("PROBE [{label}] over the next 2 hours: tries through Tor={through_tor} direct actions={direct} final route={:?}", out.sent[0].route);
        }

        // The basis of payment is unavailable when the failure is reported:
        // the direct way is deferred and taken at once when it returns.
        for (label, all) in [("paused, direct_post consent", true), ("paused, no consent", false)] {
            let now = Instant::now();
            let mut out = Outbox::new(all);
            out.sent.push(Sent {
                observation: Default::default(),
                tx: Transaction::empty(), excesses: key.clone(), stage: Stage::Stem { at: now },
                route: Route::Tor { busy: true, failed: None, tries: 1 },
                seen: false, mined: None, direct: false, deferred_direct: false,
            });
            out.set_delivery_ready(false);
            let todo = out.sent(&key, Err(GATE.to_string()), now, &peers);
            println!("PROBE [{label}] while paused: route={:?} action={:?} deferred_direct={}", out.sent[0].route, todo.as_ref().map(name), out.sent[0].deferred_direct);
            out.set_delivery_ready(true);
            // one millisecond later: far before RETRY_AFTER
            let due = names(&out.tend(now + Duration::from_millis(1), &peers));
            println!("PROBE [{label}] first tend after the basis returned (+1 ms, RETRY_AFTER={RETRY_AFTER:?}): {due:?} route={:?}", out.sent[0].route);
        }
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
