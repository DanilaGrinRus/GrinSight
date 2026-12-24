//! The two fixed receive addresses, independent of the Grin keychain.

use crate::{answer, bad_params, fail, password, HostFail, Secret};
use bip32::secp256k1::{elliptic_curve::sec1::ToSec1Point, SecretKey};
use ed25519_dalek_bip32::{ChildIndex, ExtendedSigningKey, SigningKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha3::{Digest, Keccak256};
use zeroize::{Zeroize, Zeroizing};

#[cfg(test)]
mod tests;

const TRON_PATH: &str = "m/44'/195'/0'/0/0";
const SOLANA_PATH: [ChildIndex; 4] = [
    ChildIndex::Hardened(44),
    ChildIndex::Hardened(501),
    ChildIndex::Hardened(0),
    ChildIndex::Hardened(0),
];
const TRON_PREFIX: u8 = 0x41;

#[derive(Serialize)]
pub(crate) struct Addresses {
    tron: String,
    solana: String,
}

/// Run the independent address derivation while the journal and guard are checked.
/// Borrow the already unlocked seed only within this scope. On thread exhaustion
/// the same work runs inline, and no background job survives a failed open.
pub(crate) fn alongside_open<T>(entropy: &[u8], open: impl FnOnce() -> T) -> (T, Option<Addresses>) {
    if entropy.len() != 32 {
        return (open(), None);
    }
    std::thread::scope(|scope| {
        let task = std::thread::Builder::new()
            .name("public-addresses".into())
            .spawn_scoped(scope, || at_unlock(entropy));
        let result = open();
        let addresses = match task {
            Ok(worker) => match worker.join() {
                Ok(addresses) => addresses,
                Err(reason) => std::panic::resume_unwind(reason),
            },
            Err(_) => at_unlock(entropy),
        };
        (result, addresses)
    })
}

pub(crate) fn at_unlock(entropy: &[u8]) -> Option<Addresses> {
    let seed = bip39_seed(entropy).ok()?;
    let tron = tron_address(&tron_leaf(seed.as_ref()).ok()?)?;
    let solana = solana_address(&solana_leaf(seed.as_ref()).ok()?);
    Some(Addresses { tron, solana })
}

fn unavailable() -> HostFail {
    fail(-32069, "other_coins_unavailable", "")
}

#[derive(Deserialize)]
struct Request<P> {
    params: Option<P>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportParams {
    password: Option<Secret>,
    network: Network,
}

pub(crate) fn call(
    method: &str,
    id: &Value,
    line: &str,
    addresses: Option<Option<&Addresses>>,
    load_profile: impl FnOnce(&[u8]) -> Result<crate::profile::Secrets, HostFail>,
) -> Zeroizing<String> {
    let Some(addresses) = addresses else {
        return answer(id, Err(fail(-32040, "locked", "")));
    };
    let result = match method {
        "other_coins.addresses" => serde_json::from_str::<Request<EmptyParams>>(line)
            .map_err(|_| bad_params("params"))
            .and_then(|_| Ok(json!(addresses.ok_or_else(unavailable)?))),
        "other_coins.export" => match serde_json::from_str::<Request<ExportParams>>(line)
            .ok()
            .and_then(|request| request.params)
            .ok_or_else(|| bad_params("params"))
            .and_then(|params| export_answer(id, params, load_profile))
        {
            Ok(line) => return line,
            Err(error) => Err(error),
        },
        _ => Err(fail(-32601, "method_not_found", "")),
    };
    answer(id, result)
}

fn export_answer(
    id: &Value,
    params: ExportParams,
    load: impl FnOnce(&[u8]) -> Result<crate::profile::Secrets, HostFail>,
) -> Result<Zeroizing<String>, HostFail> {
    let pass = password(&params.password, "password")?;
    let secrets = load(&pass)?;
    let seed = bip39_seed(&secrets.seed)?;
    let encoded = match params.network {
        Network::Tron => {
            let raw = Zeroizing::new(tron_leaf(seed.as_ref())?.to_bytes());
            let bytes: &[u8] = &raw;
            Zeroizing::new(hex::encode(bytes))
        }
        Network::Solana => {
            let raw = Zeroizing::new(solana_leaf(seed.as_ref())?.to_keypair_bytes());
            Zeroizing::new(bs58::encode(raw.as_ref()).into_string())
        }
    };
    // Both encodings are ASCII alphanumeric. Avoid a JSON tree with a
    // separately allocated copy of the private key.
    Ok(Zeroizing::new(format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"private_key\":\"{}\"}}}}",
        encoded.as_str()
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Network {
    Tron,
    Solana,
}

fn bip39_seed(entropy: &[u8]) -> Result<Zeroizing<[u8; 64]>, HostFail> {
    if entropy.len() != 32 {
        return Err(unavailable());
    }
    let words =
        Zeroizing::new(grin_keychain::mnemonic::from_entropy(entropy).map_err(|_| unavailable())?);
    grin_keychain::mnemonic::to_seed(&words, "")
        .map(Zeroizing::new)
        .map_err(|_| unavailable())
}

fn tron_leaf(seed: &[u8]) -> Result<SecretKey, HostFail> {
    let path = TRON_PATH.parse().map_err(|_| unavailable())?;
    let leaf = bip32::XPrv::derive_from_path(seed, &path).map_err(|_| unavailable())?;
    let raw = Zeroizing::new(leaf.to_bytes());
    SecretKey::from_slice(raw.as_ref()).map_err(|_| unavailable())
}

fn tron_address(leaf: &SecretKey) -> Option<String> {
    let point = leaf.public_key().to_sec1_point(false);
    let coordinates = point.as_bytes().strip_prefix(&[4])?;
    tron_encode(coordinates)
}

fn tron_encode(coordinates: &[u8]) -> Option<String> {
    let digest = Keccak256::digest(coordinates);
    let mut payload = Vec::with_capacity(21);
    payload.push(TRON_PREFIX);
    payload.extend_from_slice(digest.get(12..)?);
    Some(bs58::encode(payload).with_check().into_string())
}

fn solana_leaf(seed: &[u8]) -> Result<SigningKey, HostFail> {
    let root = ExtendedSigningKey::from_seed(seed).map_err(|_| unavailable())?;
    let mut leaf = SOLANA_PATH
        .into_iter()
        .try_fold(root, |mut parent, child| {
            let derived = parent.derive_child(child);
            parent.chain_code.zeroize();
            derived.map_err(|_| unavailable())
        })?;
    leaf.chain_code.zeroize();
    Ok(leaf.signing_key)
}

fn solana_address(leaf: &SigningKey) -> String {
    bs58::encode(leaf.verifying_key().to_bytes()).into_string()
}
