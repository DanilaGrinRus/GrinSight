//! Creating and opening the wallet, the journal, sealed commits and key paths.
//! Methods of `Core`, moved out of lib.rs unchanged (0.5.3).

use super::*;

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Create a wallet journal for `account` and open its first branch.
    /// `coinbase_maturity` is the network's value (mainnet 1440).
    pub fn create(
        dir: D,
        guard: G,
        root: &RootKey,
        id: Identity,
        keychain: K,
        account: u32,
        coinbase_maturity: u64,
    ) -> Result<Self, CoreError> {
        let locked = LockedDir::acquire(dir).map_err(OpenError::from)?;
        Self::create_locked(locked, guard, root, id, keychain, account, coinbase_maturity)
    }

    /// Create a wallet under the journal lock already held by its caller.
    pub fn create_locked(
        locked: LockedDir<D>,
        guard: G,
        root: &RootKey,
        id: Identity,
        keychain: K,
        account: u32,
        coinbase_maturity: u64,
    ) -> Result<Self, CoreError> {
        let store = Store::create_locked(locked, guard, root, id)?;
        let mut core = Core {
            store,
            network: id.network,
            genesis: id.genesis,
            keychain,
            st: State::new(account),
            reopened_arms: BTreeSet::new(),
            local_returns: BTreeSet::new(),
            maturity: coinbase_maturity,
            signs: 0,
            send_contexts: BTreeMap::new(),
            deferred_arms: BTreeMap::new(),
            invoice_contexts: BTreeMap::new(),
            received_in_session: BTreeMap::new(),
            timing: Timing::default(),
            gather: 0,
            keys_elsewhere: false,
            mined_in_history: Default::default(),
            history_checked: Default::default(),
            words_due: Default::default(),
            automatic_keys: Default::default(),
        };
        let branch = core.st.branch.fresh_branch().map_err(ledger_error)?;
        core.commit_sealed(Event::Init { account, branch, archive_conflict_undo: true, archive_instances: true })?;
        Ok(core)
    }

    /// Open a wallet journal and replay it.
    pub fn open(
        dir: D,
        guard: G,
        root: &RootKey,
        id: Identity,
        keychain: K,
        coinbase_maturity: u64,
    ) -> Result<(Self, OpenReport), CoreError> {
        let locked = LockedDir::acquire(dir).map_err(OpenError::from)?;
        Self::open_locked(locked, guard, root, id, keychain, coinbase_maturity)
    }

    /// Replay a wallet under the journal lock already held by its caller.
    pub fn open_locked(
        locked: LockedDir<D>,
        guard: G,
        root: &RootKey,
        id: Identity,
        keychain: K,
        coinbase_maturity: u64,
    ) -> Result<(Self, OpenReport), CoreError> {
        let opened = Store::open_locked(locked, guard, root, id)?;
        let st = replay(opened.snapshot.as_deref().map(Vec::as_slice), &opened.frames)?;
        let mut core = Core {
            store: opened.store,
            network: id.network,
            genesis: id.genesis,
            keychain,
            reopened_arms: st.interrupted_arms(),
            local_returns: st.sends.values().filter(|s| s.invoice_return).map(|s| s.slate_id).collect(),
            st,
            maturity: coinbase_maturity,
            signs: 0,
            send_contexts: BTreeMap::new(),
            deferred_arms: BTreeMap::new(),
            invoice_contexts: BTreeMap::new(),
            received_in_session: BTreeMap::new(),
            timing: Timing::default(),
            gather: 0,
            keys_elsewhere: false,
            mined_in_history: Default::default(),
            history_checked: Default::default(),
            words_due: Default::default(),
            automatic_keys: Default::default(),
        };
        let recovered = opened.guard.recovery_required();
        if recovered {
            let seen = core.st.branches_on_chain();
            let branch = core.st.branch.fresh_branch_avoiding(&seen).map_err(ledger_error)?;
            let ev = Event::Recovery { branch };
            let body = ev.encode()?;
            core.store.commit_recovery(&body)?;
            core.st.apply(&ev)?;
        } else if core.st.branch.current().is_none() {
            // creation did not get as far as its first frame
            let branch = core.st.branch.fresh_branch().map_err(ledger_error)?;
            let account = core.st.account;
            core.commit_sealed(Event::Init { account, branch, archive_conflict_undo: true, archive_instances: true })?;
        }
        if core.st.legacy_chain_evidence && core.st.old.is_some() && core.st.tip.is_some() {
            core.commit_plain(Event::ResetLegacyChainEvidence)?;
        }
        if !core.st.archive_conflict_undo {
            core.commit_plain(Event::EnableArchiveConflictUndo)?;
        }
        if !core.st.archive_instances {
            core.commit_plain(Event::EnableArchiveInstances)?;
        }
        if core.st.has_unfinished_session() {
            core.commit_sealed(Event::SigningSessionEnded)?;
        }
        // A stop after a block was taken and before its outputs were weighed
        // must not leave a key to be handed out that the chain already shows.
        core.after_outputs_found()?;
        Ok((
            core,
            OpenReport {
                guard: opened.guard,
                recovered,
            },
        ))
    }

    /// Golden journal (step 0 of the move to `m/0/0/n`): the state a journal
    /// replays to, encoded, with nothing written by the wallet. Unlike
    /// [`Core::open`] it commits no frame of its own (no recovery, no end of
    /// a signing session), so the bytes depend on the files alone. A later
    /// version must turn a journal written by 0.5.2B into the same bytes.
    #[doc(hidden)]
    pub fn replay_state(dir: D, guard: G, root: &RootKey, id: Identity) -> Result<Vec<u8>, CoreError> {
        let opened = Store::open(dir, guard, root, id)?;
        replay(opened.snapshot.as_deref().map(Vec::as_slice), &opened.frames)?.encode()
    }

    /// Golden journal: the state of this open wallet, encoded as a snapshot
    /// would be. For tests only; it holds the transport identity's secret.
    #[doc(hidden)]
    pub fn state_bytes(&self) -> Result<Vec<u8>, CoreError> {
        self.st.encode()
    }

    /// Commit an event that unlocks a disclosure, then apply it.
    pub(crate) fn commit_sealed(&mut self, ev: Event) -> Result<Sealed, CoreError> {
        // reject before writing anything the state machine would not accept
        let next = self.st.staged(&ev)?;
        let body = zeroize::Zeroizing::new(ev.encode()?);
        let sealed = self.store.commit_sealed(KIND_EVENT, &body)?;
        self.st = next;
        fly_debug_log::dlog!(Wallet, Debug, "journal: {} (sealed)", ev.kind());
        Ok(sealed)
    }

    /// K7: the path the next output key gets, with the `(branch, index)` its
    /// record carries.
    ///
    /// The key is a standard one drawn at random (ADR-075), so grin-wallet with
    /// the same words finds the money in its main account. The record still
    /// takes the next number of the branch: it orders the records, and earlier
    /// versions read the journal by it. They take the key itself from the
    /// record, not from that number.
    pub(crate) fn next_key_path(&self) -> Result<(u32, u32, KeyPath), CoreError> {
        let (branch, index) = self.st.branch.peek().ok_or(CoreError::Refused("branch exhausted"))?;
        Ok((branch, index, self.new_standard_key()?))
    }

    /// A standard key that no output or record of this wallet uses, and that is
    /// not the parent of a branch.
    pub(crate) fn new_standard_key(&self) -> Result<KeyPath, CoreError> {
        for _ in 0..16 {
            let path = KeyPath::standard_random(self.st.account).map_err(|_| CoreError::Rng)?;
            let KeyPath::Legacy { index, .. } = path else { return Err(CoreError::Rng) };
            if self.st.branch.check_legacy_index(index).is_ok() && !self.st.key_known(&path.to_identifier().to_bytes()) {
                return Ok(path);
            }
        }
        Err(CoreError::Rng)
    }

    /// A standard key for a reply without a record. No number is given out
    /// twice, whatever became of the replies before: a stranger can ask for any
    /// number of them, and two outputs alike let an old spend be sent again.
    /// Without the record of the numbers there is no reply.
    pub(crate) fn new_automatic_key(&self) -> Result<KeyPath, CoreError> {
        self.with_automatic_keys(|keys| {
            // A wallet made again from its words can meet blocks that are on the chain.
            for _ in 0..4096 {
                let Some(path) = keys.next(self.st.account) else {
                    let block = keys.draw().map_err(|_| CoreError::Rng)?;
                    self.store.append_aside(AUTOMATIC_KEYS, AUTOMATIC_ENTRY, &block.entry())
                        .map_err(|_| CoreError::Refused(NO_KEY_RECORD))?;
                    keys.take(block);
                    continue;
                };
                if !self.st.key_known(&path.to_identifier().to_bytes()) {
                    return Ok(path);
                }
            }
            Err(CoreError::Rng)
        })
    }

    fn with_automatic_keys<T>(&self, work: impl FnOnce(&mut fly_paycore_keys::automatic::AutomaticKeys) -> Result<T, CoreError>)
        -> Result<T, CoreError> {
        let mut held = self.automatic_keys.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if held.is_none() {
            let record = self.store.read_aside(AUTOMATIC_KEYS).map_err(|_| CoreError::Refused(NO_KEY_RECORD))?;
            *held = Some(fly_paycore_keys::automatic::AutomaticKeys::from_record(&record));
        }
        work(held.as_mut().ok_or(CoreError::Rng)?)
    }

    /// The blocks of numbers taken for replies without a record, for a copy.
    pub(crate) fn automatic_blocks(&self) -> Result<Vec<u32>, CoreError> {
        self.with_automatic_keys(|keys| Ok(keys.blocks()))
    }

    /// Takes over the blocks of a copy, for good, before anything else of it.
    pub(crate) fn restore_automatic_blocks(&self, blocks: &[u32]) -> Result<(), CoreError> {
        let record = fly_paycore_keys::automatic::AutomaticKeys::record_of(blocks).ok_or(CoreError::Corrupt)?;
        if record.is_empty() { return Ok(()); }
        let mut held = self.automatic_keys.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        self.store.append_aside(AUTOMATIC_KEYS, AUTOMATIC_ENTRY, &record).map_err(|_| CoreError::Refused(NO_KEY_RECORD))?;
        // read anew, with these in it, when next needed
        *held = None;
        Ok(())
    }

    /// Make the counter of the standard keys `m/0/0/n` known, or move it up.
    /// New keys are drawn, not counted; the counter tells whether another
    /// wallet of the same words gives out keys one after another, and earlier
    /// versions go on from it. Refused while the
    /// search for old outputs is not over: until then the wallet does not
    /// know which of these keys were handed out before. A lower value than the
    /// counter has changes nothing.
    pub fn standard_keys_from(&mut self, next: u32) -> Result<(), CoreError> {
        if self.st.old_search_running() {
            return Err(CoreError::Refused("the search for old outputs is not over"));
        }
        if next > fly_paycore_keys::ledger::LEGACY_RESERVED {
            return Err(CoreError::Refused("the standard keys m/0/0/n end at 65535"));
        }
        self.commit_sealed(Event::LegacyCounter { next }).map(|_| ())
    }

    /// Audit item 4: the same key and the same amount make the same
    /// commitment, and a repeated commitment is a replay hazard. Before a key
    /// path is used for an output the wallet computes that output and refuses
    /// when it is already one of the wallet's outputs. Those are every output
    /// of this seed found in verified blocks and by the search for old
    /// outputs, so a match on the chain is caught as soon as the wallet has
    /// seen it. An output only promised in the wallet's own records counts
    /// too. The refusal is an error, never a silent repeat.
    pub(crate) fn refuse_known_commitment(&self, key_id: &Identifier, amount: u64) -> Result<(), CoreError> {
        let commit = self
            .keychain
            .commit(amount, key_id, SwitchCommitmentType::Regular)
            .map_err(|_| CoreError::Build)?;
        if self.st.commitment_known(&commit.0) {
            return Err(CoreError::RepeatedCommitment);
        }
        Ok(())
    }

    /// Commit an event that unlocks nothing, then apply it.
    pub(crate) fn commit_plain(&mut self, ev: Event) -> Result<(), CoreError> {
        let began = std::time::Instant::now();
        let next = self.st.staged(&ev)?;
        let checked = std::time::Instant::now();
        let body = zeroize::Zeroizing::new(ev.encode()?);
        self.store.commit(KIND_EVENT, &body)?;
        let written = std::time::Instant::now();
        self.st = next;
        fly_debug_log::dlog!(Wallet, Trace, "journal: {}", ev.kind());
        let t = &mut self.timing;
        t.check = t.check.saturating_add(checked.saturating_duration_since(began));
        t.write = t.write.saturating_add(written.saturating_duration_since(checked));
        t.apply = t.apply.saturating_add(written.elapsed());
        t.events = t.events.saturating_add(1);
        Ok(())
    }

    /// Where the time of following the chain went; see [`Timing`].
    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// Frames written since the last fold of the journal (5.5).
    pub fn journal_frames(&self) -> u64 {
        self.store.frames_in_generation()
    }

    /// Fold the journal into a snapshot. `v_snapshot` is the caller's opaque
    /// snapshot of the verified state V at the current tip; with it, the
    /// per-block changes of V kept so far are dropped. It is written in the
    /// same atomic step as the wallet state.
    pub fn checkpoint(&mut self, v_snapshot: Option<Vec<u8>>) -> Result<(), CoreError> {
        let mut next = self.st.clone();
        next.checkpoint_invoice_arms.append(&mut next.journal_invoice_arms);
        if let Some(v) = v_snapshot {
            let tip = next
                .tip
                .as_ref()
                .map(|t| t.0)
                .ok_or(CoreError::Refused("chain state unknown"))?;
            next.v_base = Some((tip, v));
            next.v_deltas.clear();
        }
        let snap = Zeroizing::new(next.encode()?);
        self.store.checkpoint(&snap)?;
        self.st = next;
        Ok(())
    }

    /// The stored snapshot of V (with its height) and the per-block changes
    /// recorded after it, oldest first.
    #[allow(clippy::type_complexity)]
    pub fn v_state(&self) -> (Option<(u64, &[u8])>, Vec<(u64, &[u8])>) {
        (
            self.st.v_base.as_ref().map(|(h, v)| (*h, v.as_slice())),
            self.st
                .v_deltas
                .iter()
                .map(|(h, d)| (*h, d.as_slice()))
                .collect(),
        )
    }

    pub(crate) fn account_id(&self) -> Identifier {
        ExtKeychain::derive_key_id(2, self.st.account, 0, 0, 0)
    }

    /// The x-only public key of a transport secret, if the secret is usable.
    pub(crate) fn transport_public(&self, secret: &[u8; 32]) -> Result<[u8; 32], CoreError> {
        use grin_util::secp::key::{PublicKey, SecretKey};
        let bad = CoreError::BadSlate("not a usable key");
        let secp = self.keychain.secp();
        let sk = SecretKey::from_slice(secp, secret).map_err(|_| CoreError::BadSlate("not a usable key"))?;
        let pk = PublicKey::from_secret_key(secp, &sk).map_err(|_| CoreError::BadSlate("not a usable key"))?;
        let bytes = pk.serialize_vec(secp, true);
        let x = bytes.get(1..33).ok_or(bad)?;
        <[u8; 32]>::try_from(x).map_err(|_| CoreError::BadSlate("not a usable key"))
    }

    /// Whether 32 bytes are the x-only form of a point on the curve.
    pub(crate) fn transport_key_valid(&self, key: &[u8; 32]) -> bool {
        let mut full = [2u8; 33];
        if let Some(tail) = full.get_mut(1..) {
            tail.copy_from_slice(key);
        }
        grin_util::secp::key::PublicKey::from_slice(self.keychain.secp(), &full).is_ok()
    }
}
