//! The key to the coins, and locking it away while the wallet stays open
//! (ADR-098).
//!
//! The key is in this module only, and nobody else can name the field: every
//! use asks [`Money::key`], which refuses while the money is locked. A place
//! that forgets about the lock does not compile, because what it gets is a
//! `Result`.

use super::*;

/// The key, or only the address it stands for.
pub(crate) struct Money<K> {
    /// On the heap, so that handing it over moves a pointer and not the key.
    key: Option<Box<K>>,
    /// Public. Known while the key is away: letters and contacts show it, and
    /// it tells whether the key that comes back is the same one.
    address: [u8; 32],
}

impl<K: Keychain> Money<K> {
    pub(crate) fn new(key: Box<K>, account: &Identifier) -> Result<Self, CoreError> {
        let address = address_of(key.as_ref(), account)?;
        Ok(Money { key: Some(key), address })
    }

    pub(crate) fn key(&self) -> Result<&K, CoreError> {
        self.key.as_deref().ok_or(CoreError::MoneyLocked)
    }
}

/// How much of a stack an operation with the key reaches, with room to spare.
const KEY_STACK: usize = 256 * 1024;

/// Write over the part of this thread's stack that lies below the caller.
/// Arithmetic with keys leaves copies there, which stay until something else
/// happens to reach as deep. The thread must have the room.
pub fn wipe_stack(bytes: usize) {
    const STEP: usize = 8 * 1024;
    #[inline(never)]
    fn step(left: usize) {
        let mut page = [0u8; STEP];
        std::hint::black_box(&mut page);
        if let Some(left) = left.checked_sub(STEP) {
            step(left);
        }
        // the page is still in use here, so the call above is not its end
        std::hint::black_box(&mut page);
    }
    step(bytes);
}

/// Do something with the words or a key of theirs where nothing of it stays
/// behind: what it leaves on the stack of a thread that lives on is carried
/// away in the gaps of whatever is built over it, and then lies where nobody
/// wipes. `None`: there was no thread for it, or it failed.
pub fn on_a_stack_of_its_own<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
    std::thread::scope(|scope| {
        std::thread::Builder::new().name("key".into()).spawn_scoped(scope, || {
            let made = work();
            // Linux keeps the stacks of finished threads for the next ones.
            wipe_stack(KEY_STACK);
            made
        }).ok()?.join().ok()
    })
}

/// The secret behind the receive address of `account` (index 0).
fn address_secret_of<K: Keychain>(key: &K, account: &Identifier) -> Result<Zeroizing<[u8; 32]>, CoreError> {
    let secret = grin_wallet_libwallet::address::address_from_derivation_path(key, account, 0)
        .map_err(|_| CoreError::Build)?;
    Ok(Zeroizing::new(secret.0))
}

fn address_of<K: Keychain>(key: &K, account: &Identifier) -> Result<[u8; 32], CoreError> {
    // The wallet itself is put together right after this.
    on_a_stack_of_its_own(|| {
        Ok(ed25519_dalek::SigningKey::from_bytes(&*address_secret_of(key, account)?).verifying_key().to_bytes())
    }).ok_or(CoreError::Build)?
}

impl<D: Dir, G: Guard, K: Keychain> Core<D, G, K> {
    /// Whether the key to the coins is away.
    pub fn money_locked(&self) -> bool {
        self.money.key.is_none()
    }

    /// What needs the key asks first, so that the refusal is this one and not
    /// whatever else is wrong at the moment.
    pub fn require_money(&self) -> Result<(), CoreError> {
        self.money.key().map(|_| ())
    }

    /// Payments and invoices whose numbers for the signature live in this
    /// session: locking now would mean giving them up.
    pub fn money_under_way(&self) -> (Vec<OpId>, Vec<SlateId>) {
        let sends = self.send_contexts.keys().copied()
            .filter(|op| self.send_waiting_for_chain(op) || self.st.send_status(op) == Some(SendStatus::Prepared))
            .collect();
        let invoices = self.invoice_contexts.keys().copied()
            .filter(|id| self.st.drafts.get(&state::hex(id)).is_some_and(|d| !d.abandoned && !d.session_expired && d.fin.is_none()))
            .collect();
        (sends, invoices)
    }

    /// Put the key away: it and everything made from it is wiped. The journal,
    /// the contacts and the letters go on.
    ///
    /// Refused while a payment is under way. Whoever locks gives those up first
    /// ([`Core::send_cancel`], [`Core::draft_abandon`]); one that is being
    /// signed cannot be given up and has to finish.
    pub fn money_lock(&mut self) -> Result<(), CoreError> {
        if self.money_locked() {
            return Ok(());
        }
        let (sends, invoices) = self.money_under_way();
        if !self.deferred_arms.is_empty() || !sends.is_empty() || !invoices.is_empty() {
            return Err(CoreError::Refused(PAYMENT_UNDER_WAY));
        }
        // A payment that cannot go on now may be able to after a change of
        // branch. Its numbers are wiped below, so the journal says first, as it
        // does when a wallet is closed and opened, that it is not signed again.
        if self.st.has_unfinished_session() {
            self.commit_sealed(Event::SigningSessionEnded)?;
        }
        self.send_contexts.clear();
        self.invoice_contexts.clear();
        self.money.key = None;
        fly_debug_log::dlog!(Wallet, Info, "money: locked");
        Ok(())
    }

    /// Take the key back. Another wallet's key is refused and wiped.
    pub fn money_unlock(&mut self, key: Box<K>) -> Result<(), CoreError> {
        if address_of(key.as_ref(), &self.account_id())? != self.money.address {
            return Err(CoreError::Conflict);
        }
        self.money.key = Some(key);
        fly_debug_log::dlog!(Wallet, Info, "money: unlocked");
        Ok(())
    }

    /// The secret behind the receive address. Lives only for one call.
    pub(crate) fn address_secret(&self) -> Result<Zeroizing<[u8; 32]>, CoreError> {
        address_secret_of(self.money.key()?, &self.account_id())
    }

    /// Public key of the account's receive address (index 0), as used in
    /// Slatepack addresses and payment proofs. Known with the money locked.
    pub fn receive_address(&self) -> Result<[u8; 32], CoreError> {
        Ok(self.money.address)
    }
}
