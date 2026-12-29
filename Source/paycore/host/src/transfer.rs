//! Profile migration is deliberately separate from book, backup and identity RPCs.
//! The runner returns only an acknowledgement. The one-use slot is never serialized.
pub(crate) mod copies;
mod file;
mod reader;
mod settings;
#[cfg(test)]
mod tests;

use crate::{bad_params, fail, Host, HostFail, Network, Secret};
use fly_paycore_wallet::transfer::{Changes, WalletSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

const VERSION: &str = "0.5.5";
const LIMIT: usize = 64 * 1024 * 1024;
const CHANGES: &str = r#"{"jsonrpc":"2.0","id":0,"method":"host.transfer.changes"}"#;
const CAPTURE: &str = r#"{"jsonrpc":"2.0","id":0,"method":"host.transfer.capture"}"#;

#[derive(Deserialize)]
struct Request {
    params: Params,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    password: Secret,
    new_password: Secret,
    repeat_password: Secret,
    path: PathBuf,
    /// The owner confirmed a file without the exchange, after
    /// `transfer_exchange_unreadable`. Changes nothing when it can be read.
    #[serde(default)]
    without_exchange: bool,
}

impl Params {
    fn check(&self) -> Result<(), HostFail> {
        let pass = &*self.new_password.0;
        if pass.len() > 512
            || pass.chars().count() < 12
            || pass != &*self.repeat_password.0
            || pass == &*self.password.0
            || self.password.0.is_empty()
            || self.password.0.len() > crate::profile::MAX_PASSWORD_LEN
        {
            return Err(fail(-32056, "transfer_password", ""));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct CheckRequest {
    params: CheckParams,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckParams {
    /// The password of the file, not of the profile. A copy the wallet made by
    /// itself has none.
    #[serde(default)]
    transfer_password: Option<Secret>,
    path: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    version: String,
    network: String,
    created: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    header: Header,
    snapshot: Snapshot,
    settings: settings::Settings,
}

#[cfg(feature = "exchange-orkoswap")]
type Exchange = crate::exchange::ExchangeSnapshot;
#[cfg(all(not(test), not(feature = "exchange-orkoswap")))]
type Exchange = ();

// The 0.5.5 desktop fixture includes an empty exchange object even when
// no account was used. The offline reference reader in a no-exchange test
// build may decode only that shape. No credentials or history are accepted.
#[cfg(all(test, not(feature = "exchange-orkoswap")))]
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Exchange {
    enabled: bool,
    token: (),
    remembered_owner: (),
    history: [(); 0],
    movement: (),
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    pub wallet: WalletSnapshot,
    pub automatic: Vec<crate::senders::Receipt>,
    pub glaux: crate::glaux::GlauxSnapshot,
    pub board: crate::board::BoardSnapshot,
    #[serde(deserialize_with = "present")]
    pub exchange: Option<Exchange>,
}

impl Document {
    fn validate(&self, network: Network) -> Result<(), String> {
        if self.header.version != VERSION
            || self.header.network != network.name()
            || self.header.created == 0
        {
            return Err("invalid:header".into());
        }
        let s = &self.snapshot;
        s.wallet.validate()?;
        crate::senders::validate_receipts(&s.automatic, &s.wallet)?;
        s.glaux.validate()?;
        s.board.validate()?;
        #[cfg(feature = "exchange-orkoswap")]
        if let Some(exchange) = &s.exchange {
            exchange.validate()?;
        }
        self.settings.validate()
    }
}

enum State {
    /// The root, the messages' folder, and whether an unreadable exchange is left out.
    Requested(Zeroizing<[u8; 32]>, PathBuf, bool),
    Done(Result<Box<Snapshot>, String>),
    /// A checked copy waiting to be compared, then what came of it.
    Compare(Box<WalletSnapshot>),
    Compared(Option<Changes>),
}

#[derive(Clone, Default)]
pub(super) struct Slot(Arc<Mutex<Option<State>>>);

impl Slot {
    pub(super) fn capture(
        &self,
        snapshot: impl FnOnce(&[u8; 32], &Path, bool) -> Result<Snapshot, String>,
    ) -> Result<Value, HostFail> {
        let mut state = self.0.lock().map_err(|_| invalid())?;
        let Some(State::Requested(root, dir, without_exchange)) = state.take() else {
            return Err(invalid());
        };
        *state = Some(State::Done(snapshot(&root, &dir, without_exchange).map(Box::new)));
        Ok(Value::Null)
    }

    fn read(
        &self,
        root: Zeroizing<[u8; 32]>,
        dir: PathBuf,
        without_exchange: bool,
        call: impl FnOnce() -> Result<String, crate::RunnerError>,
    ) -> Result<Box<Snapshot>, HostFail> {
        *self.0.lock().map_err(|_| invalid())? = Some(State::Requested(root, dir, without_exchange));
        let result = call();
        let state = self.0.lock().map_err(|_| invalid())?.take();
        result?;
        match state {
            Some(State::Done(result)) => result.map_err(refusal),
            _ => Err(invalid()),
        }
    }
}

impl Slot {
    /// The worker's half of `changes`: only a copy put here by the check is compared.
    pub(super) fn compare(
        &self,
        changes: impl FnOnce(&WalletSnapshot) -> Option<Changes>,
    ) -> Result<Value, HostFail> {
        let mut state = self.0.lock().map_err(|_| invalid())?;
        let Some(State::Compare(copy)) = state.take() else {
            return Err(invalid());
        };
        *state = Some(State::Compared(changes(&copy)));
        Ok(Value::Null)
    }

    /// What the open wallet has and this copy does not. Nothing when the copy
    /// is of another wallet or the wallet did not answer: the check of the
    /// file itself does not depend on it.
    fn changes(
        &self,
        copy: WalletSnapshot,
        call: impl FnOnce() -> Result<String, crate::RunnerError>,
    ) -> Option<Changes> {
        *self.0.lock().ok()? = Some(State::Compare(Box::new(copy)));
        let answered = call().is_ok();
        match self.0.lock().ok()?.take() {
            Some(State::Compared(found)) if answered => found,
            _ => None,
        }
    }
}

/// Restore from the words and add what a copy of the same wallet holds. Only
/// where no profile is yet; a refusal or a crash leaves none behind.
pub(super) fn restore(host: &mut Host, p: &crate::HostParams) -> Result<Value, HostFail> {
    if crate::profile::exists(&host.places.profile) {
        return Err(crate::ProfileError::Exists.into());
    }
    let missing = || bad_params("transfer_password or transfer_path: missing");
    let path = p.transfer_path.as_ref().ok_or_else(missing)?;
    let bytes = file::source(path)?;
    let network = host.network(p)?;
    let (wallet, automatic, window, unfinished) = if copies::is(&bytes) {
        let key = copies::Key::derive(&crate::seed_of(p)?, network).ok_or_else(invalid)?;
        let copy = copies::open(&bytes, network, &key).map_err(copies::refused)?;
        (copy.wallet, 0, copy.window, Some(copy.unfinished))
    } else {
        let Secret(password) = p.transfer_password.as_ref().ok_or_else(missing)?;
        let document = reader::read(bytes.as_slice(), network, password)
            .map_err(|why| fail(-32056, why.kind(), ""))?;
        let automatic = document.snapshot.automatic.len();
        (document.snapshot.wallet, automatic, document.settings.into_window(), None)
    };
    let taken = host.restore(p, Some(wallet))?.ok_or_else(invalid)?;
    let mut found = json!(taken);
    if let Some(fields) = found.as_object_mut() {
        // told, because these are in the file and not in the new profile
        fields.insert("automatic_left".into(), json!(automatic));
        fields.insert("window".into(), json!(window));
        // only of a copy the wallet made by itself
        if let Some(unfinished) = unfinished { fields.insert("unfinished".into(), json!(unfinished)); }
    }
    Ok(found)
}

fn invalid() -> HostFail {
    fail(-32056, "transfer_invalid", "")
}

fn refusal(issue: String) -> HostFail {
    #[cfg(feature = "exchange-orkoswap")]
    if issue == crate::exchange::UNREADABLE {
        return fail(-32056, "transfer_exchange_unreadable", "");
    }
    // Only locally constructed codes and bounded, non-secret operation identifiers.
    if let Some((kind, ids)) = issue.split_once(':') {
        if kind == "order" && ids.bytes().all(|b| b.is_ascii_digit()) && ids.parse::<u64>().is_ok()
        {
            return fail(-32056, "transfer_pending", &issue);
        }
        if matches!(
            issue.as_str(),
            "mail:active"
                | "mail:queue"
                | "board:active"
                | "board:backup"
                | "exchange:order"
                | "exchange:active"
                | "exchange:movement"
        ) {
            return fail(-32056, "transfer_pending", &issue);
        }
        // Payment rows use 16-byte operation or slate IDs. Requests awaiting a
        // decision use 32-byte message IDs and can occur in the same batch.
        if ids.split(',').all(|id| {
            matches!(
                (kind, id.len()),
                ("payment", 32 | 64) | ("exchange", 32) | ("board" | "mail", 64)
            ) && id.bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            let shown = ids.split(',').take(30).collect::<Vec<_>>().join(",");
            return fail(-32056, "transfer_pending", &format!("{kind}:{shown}"));
        }
    }
    invalid()
}

pub(super) fn export(host: &Host, line: &str) -> Result<Value, HostFail> {
    let wallet = host
        .runner
        .as_ref()
        .filter(|_| !host.window_suspended)
        .ok_or_else(|| fail(-32040, "locked", ""))?;
    let Request { params } = serde_json::from_str(line).map_err(|_| bad_params("transfer"))?;
    params.check()?;
    let secrets = host.profile_for_session(params.password.0.as_bytes())?;
    let path = file::destination(&params.path, &host.places)?;
    let dir = crate::session::glaux_dir(&host.places.profile, &wallet.instance);
    let network = wallet.network;
    let snapshot = wallet
        .transfer
        .read(secrets.root.clone(), dir, params.without_exchange, || wallet.runner.call(CAPTURE))?;
    drop(secrets);
    let own = host.places.profile.join(crate::session::ui_directory(&wallet.instance))
        .join(if matches!(network, crate::profile::Network::Main) { "main.txt" } else { "test.txt" });
    let settings = settings::read(&host.places.profile, Some(&own), wallet.own_point.as_deref())?;
    let created = crate::connection::timestamp().ok_or_else(invalid)?;
    let document = Document {
        header: Header {
            version: VERSION.to_owned(),
            network: network.name().to_owned(),
            created,
        },
        snapshot: *snapshot,
        settings,
    };
    document.validate(network).map_err(refusal)?;
    let sealed = file::seal(&document, network, params.new_password.0.as_bytes())?;
    file::publish(&path, |f| std::io::Write::write_all(f, &sealed))?;
    Ok(json!({"bytes": sealed.len()}))
}

/// Read a transfer file with its password and say what is in it. Nothing is
/// written anywhere and the open profile is not touched: the answer holds
/// the header, the wallet's address and counts, never names, messages or keys.
/// `since` counts what this wallet got after the copy; null for another wallet.
pub(super) fn verify(host: &Host, line: &str) -> Result<Value, HostFail> {
    let wallet = host
        .runner
        .as_ref()
        .filter(|_| !host.window_suspended)
        .ok_or_else(|| fail(-32040, "locked", ""))?;
    let CheckRequest { params } = serde_json::from_str(line).map_err(|_| bad_params("transfer"))?;
    let bytes = file::source(&params.path)?;
    let (header, copied, automatic, unfinished) = if copies::is(&bytes) {
        let key = wallet.copy_key.as_ref().ok_or_else(invalid)?;
        let copies::Copy { version, network, created, unfinished, wallet, window: _ } =
            copies::open(&bytes, wallet.network, key).map_err(copies::refused)?;
        (Header { version, network, created }, wallet, 0, Some(unfinished))
    } else {
        let password = params.transfer_password.as_ref().ok_or_else(|| bad_params("transfer_password: missing"))?;
        let Document { header, snapshot, settings: _ } = reader::read(bytes.as_slice(), wallet.network, &password.0)
            .map_err(|why| fail(-32056, why.kind(), ""))?;
        (header, snapshot.wallet, snapshot.automatic.len(), None)
    };
    let w = &copied;
    let mut found = json!({
        "bytes": bytes.len(),
        "version": header.version,
        "network": header.network,
        "created": header.created,
        "address": w.address,
        "messenger": w.nostr.is_some(),
        "contacts": w.contacts.len(),
        "messages": w.messages.len(),
        "groups": w.groups.len(),
        "payments": w.payments.len(),
        "kept": w.kept.len(),
        "automatic": automatic,
        "since": null,
    });
    let since = wallet.transfer.changes(copied, || wallet.runner.call(CHANGES));
    if let Some(place) = found.get_mut("since") {
        *place = json!(since);
    }
    // only of a copy the wallet made by itself
    if let (Some(unfinished), Some(fields)) = (unfinished, found.as_object_mut()) {
        fields.insert("unfinished".into(), json!(unfinished));
    }
    Ok(found)
}
