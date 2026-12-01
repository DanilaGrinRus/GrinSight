use super::*;
use crate::{inline::Inline, Setup};

const TRON: &str = "TEfhiqsW1SdN44DeHrAWVmbyr8ZbvChrtS";
const SOLANA: &str = "3Cy3YNTFywCmxoxt8n7UH6hg6dLo5uACowX3CFceaSnx";
const PASS: &str = "other-coins-offline-test";
const ENTROPY: [u8; 32] = [0; 32];

#[test]
fn the_z7_words_derive_the_two_fixed_public_addresses() -> Result<(), &'static str> {
    let words = grin_keychain::mnemonic::from_entropy(&ENTROPY).map_err(|_| "Z7 words")?;
    let fixture = std::iter::repeat_n("abandon", 23)
        .chain(["art"])
        .collect::<Vec<_>>()
        .join(" ");
    assert!(words == fixture);
    let addresses = at_unlock(&ENTROPY).ok_or("missing Z7 addresses")?;
    assert_eq!(addresses.tron, TRON);
    assert_eq!(addresses.solana, SOLANA);
    assert!(at_unlock(&[0; 16]).is_none());
    Ok(())
}

fn rpc(host: &mut Inline, method: &str, params: &Value) -> Result<Value, serde_json::Error> {
    let request = Zeroizing::new(
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
    );
    serde_json::from_str(&host.handle(&request))
}

fn kind(reply: &Value) -> Option<&str> {
    reply.pointer("/error/data/kind").and_then(Value::as_str)
}

fn result_key(result: &mut Value) -> Option<Zeroizing<String>> {
    let mut body = result.get_mut("result")?.take();
    let Value::String(key) = body.get_mut("private_key")?.take() else {
        return None;
    };
    (body.as_object()?.len() == 1).then_some(Zeroizing::new(key))
}

#[test]
fn only_the_open_profile_password_can_export_a_single_matching_leaf(
) -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let mut host = Inline::new(
        Setup {
            kdf_log_n: 15,
            ..Setup::product()
        },
        &profile,
        &root.path().join("guard"),
    )?;
    let words =
        Zeroizing::new(grin_keychain::mnemonic::from_entropy(&ENTROPY).map_err(|_| "Z7 words")?);
    let no = json!({});
    let unlock = json!({"password": PASS});
    let tron = json!({"password": PASS, "network": "tron"});
    let solana = json!({"password": PASS, "network": "solana"});
    let restored = rpc(
        &mut host,
        "host.profile.restore",
        &json!({"network": "test", "mnemonic": words.as_str(), "password": PASS}),
    )?;
    assert!(restored.get("result").is_some());
    assert_eq!(
        kind(&rpc(&mut host, "other_coins.addresses", &no)?),
        Some("locked")
    );
    assert_eq!(
        kind(&rpc(&mut host, "other_coins.export", &tron)?),
        Some("locked")
    );
    assert!(rpc(&mut host, "host.unlock", &unlock)?
        .get("result")
        .is_some());
    let vault = profile.join(crate::profile::FILE);
    let sealed = std::fs::read(&vault)?;
    let public = rpc(&mut host, "other_coins.addresses", &no)?;
    assert_eq!(
        public.get("result"),
        Some(&json!({"tron": TRON, "solana": SOLANA}))
    );
    assert_eq!(
        kind(&rpc(
            &mut host,
            "other_coins.addresses",
            &json!({"index": 1})
        )?),
        Some("invalid_params")
    );
    assert_eq!(
        kind(&rpc(
            &mut host,
            "other_coins.export",
            &json!({"network": "tron"})
        )?),
        Some("invalid_params")
    );
    assert_eq!(
        kind(&rpc(
            &mut host,
            "other_coins.export",
            &json!({"password": PASS, "network": "tron", "index": 1})
        )?),
        Some("invalid_params")
    );
    assert_eq!(
        kind(&rpc(
            &mut host,
            "other_coins.export",
            &json!({"password": "wrong-test-password", "network": "tron"})
        )?),
        Some("wrong_password")
    );

    let tron_export =
        result_key(&mut rpc(&mut host, "other_coins.export", &tron)?).ok_or("TRON export")?;
    assert_eq!(tron_export.len(), 64);
    let raw = Zeroizing::new(hex::decode(tron_export.as_str())?);
    let leaf = SecretKey::from_slice(&raw).map_err(|_| "secp leaf")?;
    assert_eq!(tron_address(&leaf).as_deref(), Some(TRON));
    let solana_export =
        result_key(&mut rpc(&mut host, "other_coins.export", &solana)?).ok_or("Solana export")?;
    let raw = Zeroizing::new(bs58::decode(solana_export.as_str()).into_vec()?);
    let raw: &[u8; 64] = raw.as_slice().try_into()?;
    let leaf = SigningKey::from_keypair_bytes(raw).map_err(|_| "ed25519 keypair")?;
    assert_eq!(solana_address(&leaf), SOLANA);
    assert!(sealed == std::fs::read(&vault)?);

    assert!(rpc(&mut host, "host.lock", &no)?.get("result").is_some());
    assert_eq!(
        kind(&rpc(&mut host, "other_coins.addresses", &no)?),
        Some("locked")
    );
    assert_eq!(
        kind(&rpc(&mut host, "other_coins.export", &solana)?),
        Some("locked")
    );
    assert!(rpc(&mut host, "host.unlock", &unlock)?
        .get("result")
        .is_some());
    assert_eq!(
        rpc(&mut host, "other_coins.addresses", &no)?.get("result"),
        public.get("result")
    );
    Ok(())
}
