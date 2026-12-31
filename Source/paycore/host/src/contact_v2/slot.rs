//! Commit a reviewed snapshot on the same worker that owns the live transport.
//! The RPC line carries neither credentials nor a caller-defined routing table.
use super::*;
use crate::{session::HostBridge, Host, OpenWallet, Secret};
use std::sync::{Arc, Mutex};

type Task = Box<dyn FnOnce(&mut HostBridge) + Send>;

#[derive(Default, Clone)]
pub(crate) struct Slot(Arc<Mutex<Option<Task>>>);
impl Slot {
    pub(crate) fn run(&self, bridge: &mut HostBridge) -> Result<()> {
        let task = self
            .0
            .lock()
            .map_err(|_| "contact worker")?
            .take()
            .ok_or("no pending contact operation")?;
        task(bridge);
        Ok(())
    }
    pub(super) fn execute<T: Send + 'static>(
        wallet: &OpenWallet,
        operation: impl FnOnce(&mut HostBridge) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let outcome = Arc::new(Mutex::new(None));
        let saved = Arc::clone(&outcome);
        let slot = &wallet.contact_slot.0;
        {
            let mut pending = slot.lock().map_err(|_| "contact worker")?;
            if pending.is_some() {
                return Err("contact operation in progress");
            }
            *pending = Some(Box::new(move |bridge| {
                let result = operation(bridge);
                if let Ok(mut out) = saved.lock() {
                    *out = Some(result);
                }
            }));
        }
        let sent = wallet
            .runner
            .call(r#"{"jsonrpc":"2.0","id":1,"method":"host.contact_commit","params":{}}"#);
        slot.lock().map_err(|_| "contact worker")?.take();
        sent.map_err(|_| "contact worker")?;
        let result = outcome
            .lock()
            .map_err(|_| "contact result")?
            .take()
            .ok_or("contact operation unavailable")?;
        result
    }
}

/// With no password the keys of the unlocked window are used.
pub(super) fn change<T: Send + 'static>(
    host: &Host,
    wallet: &OpenWallet,
    password: Option<&Secret>,
    activate: bool,
    operation: impl FnOnce(&Keys, &mut Draft, &HostBridge) -> Result<T> + Send + 'static,
) -> Result<T> {
    let access = wallet.contact_access();
    let minimum = host.setup.kdf_min_log_n;
    let pass = password.map(|p| Zeroizing::new(p.0.as_bytes().to_vec()));
    Slot::execute(wallet, move |bridge| access.change(bridge, pass.as_ref().map(|p| (p, minimum, activate)), operation))
}

/// What the worker of the wallet needs to change the book: the same lease, the
/// same open window. Behind a locked one there is nothing in `display`.
#[derive(Clone)]
pub(crate) struct Access {
    pub(crate) lease: Arc<crate::profile::Lease>,
    pub(crate) display: Arc<Mutex<Option<Display>>>,
    pub(crate) session: (Network, [u8; 16]),
}

impl Access {
    pub(crate) fn open(&self) -> bool {
        self.display.try_lock().is_ok_and(|display| display.is_some())
    }

    /// On the worker itself. `password`: with the least work accepted and
    /// whether the profile may get its first book.
    pub(super) fn change<T>(
        &self,
        bridge: &mut HostBridge,
        password: Option<(&Zeroizing<Vec<u8>>, u8, bool)>,
        operation: impl FnOnce(&Keys, &mut Draft, &HostBridge) -> Result<T>,
    ) -> Result<T> {
    let (lease, display, expected) = (&self.lease, &self.display, self.session);
    // The first card moves the profile to its own book: later previews of this session read it.
        let mut proposed = None;
        let mut earlier = None;
        let step = |keys: &Keys, draft: &mut Draft| {
                let before = draft.book().routes()?;
                let result = operation(keys, draft, bridge)?;
                let routes = draft.book().routes()?;
                // Mail already accepted from a contact could not be read after its
                // channel closes, and a moved contact never opens that channel again.
                let open = |routes: &fly_paycore_bridge::PersonRoutes, key: &Key| {
                    routes.get(key).is_none_or(|c| c.active && c.glaux)
                };
                let mail = crate::session::glaux_dir(lease.contact_directory(), &keys.instance);
                let waiting = crate::glaux_transport::mail_waiting(&mail, &keys.glaux, |from| {
                    open(&before, from) && !open(&routes, from)
                })
                .map_err(|_| "GlauxMail unavailable")?;
                if waiting || !bridge.person_transition_ready(&routes) {
                    return Err("finish pending mail or payments before switching contacts");
                }
                proposed = Some(routes);
                earlier = Some(before);
                Ok(result)
        };
        let result = match password {
            Some((pass, minimum, activate)) => vault::with_display(lease, pass, minimum, expected, activate, Some(display), step),
            None => vault::unlocked(lease, display, expected, step),
        };
        if let Some(routes) = proposed {
            if result.is_ok() {
                // If the wallet cannot write now, the payment window still
                // compares the address with the one of the card.
                let _ = bridge.forget_left_addresses(&earlier.unwrap_or_default(), &routes);
                bridge.set_person_routes(routes);
            } else if matches!(&result, Err(e) if *e == vault::MAY_HAVE_COMMITTED) {
                bridge.suspend_person_changes(&routes);
            }
        }
        result
    }
}
