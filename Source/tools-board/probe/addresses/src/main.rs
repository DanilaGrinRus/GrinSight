#![forbid(unsafe_code)]

use ed25519_dalek::SigningKey;
use grin_keychain::extkey_bip32::{BIP32Hasher, ChildNumber, ExtendedPrivKey};
use grin_keychain::mnemonic;
use grin_util::secp::{key::PublicKey, Secp256k1};
use hmac::{Hmac, Mac};
use ripemd160::Digest as Digest09;
use serde_json::json;
use sha2::{Digest, Sha256, Sha512};
use sha3::Digest as Digest08;
use zeroize::Zeroizing;

type HmacSha512 = Hmac<Sha512>;
type ProbeResult<T> = Result<T, &'static str>;

const SOLANA_PATH: [u32; 4] = [44, 501, 0, 0];
const GRINSIGHT_ENTROPY: [u8; 32] = [0; 32];
const HARDENED_BIT: u32 = 1 << 31;

#[derive(Default)]
struct StandardBip32(Option<HmacSha512>);

impl BIP32Hasher for StandardBip32 {
    fn network_priv(&self) -> [u8; 4] {
        [0x04, 0x88, 0xad, 0xe4]
    }

    fn network_pub(&self) -> [u8; 4] {
        [0x04, 0x88, 0xb2, 0x1e]
    }

    fn master_seed() -> [u8; 12] {
        *b"Bitcoin seed"
    }

    fn init_sha512(&mut self, seed: &[u8]) {
        self.0 = Some(hmac_sha512(seed));
    }

    fn append_sha512(&mut self, value: &[u8]) {
        self.0
            .as_mut()
            .expect("BIP32 initializes HMAC")
            .update(value);
    }

    fn result_sha512(&mut self) -> [u8; 64] {
        self.0
            .take()
            .expect("BIP32 initializes HMAC")
            .finalize()
            .into_bytes()
            .into()
    }

    fn sha_256(&self, input: &[u8]) -> [u8; 32] {
        Sha256::digest(input).into()
    }

    fn ripemd_160(&self, input: &[u8]) -> [u8; 20] {
        ripemd160::Ripemd160::digest(input).into()
    }
}

fn hmac_sha512(key: &[u8]) -> HmacSha512 {
    HmacSha512::new_from_slice(key).expect("HMAC accepts any key length")
}

fn bip39_from_grinsight_entropy(
    entropy: &[u8],
    passphrase: &str,
) -> ProbeResult<Zeroizing<[u8; 64]>> {
    let phrase = Zeroizing::new(mnemonic::from_entropy(entropy).map_err(|_| "encode words")?);
    let decoded = Zeroizing::new(mnemonic::to_entropy(&phrase).map_err(|_| "decode words")?);
    if decoded.as_slice() != entropy || phrase.split_whitespace().count() * 4 != entropy.len() * 3 {
        return Err("GrinSight words did not round trip");
    }
    mnemonic::to_seed(&phrase, passphrase)
        .map(Zeroizing::new)
        .map_err(|_| "derive BIP39 seed")
}

fn secp_public(seed: &[u8], path: &[ChildNumber], compressed: bool) -> ProbeResult<Vec<u8>> {
    let secp = Secp256k1::new();
    let mut hasher = StandardBip32::default();
    let master =
        ExtendedPrivKey::new_master(&secp, &mut hasher, seed).map_err(|_| "derive BIP32 master")?;
    let leaf = master
        .derive_priv(&secp, &mut hasher, path)
        .map_err(|_| "derive BIP32 child")?;
    let key = PublicKey::from_secret_key(&secp, &leaf.secret_key)
        .map_err(|_| "obtain secp256k1 public key")?;
    Ok(key.serialize_vec(&secp, compressed).to_vec())
}

fn tron_address(seed: &[u8]) -> ProbeResult<String> {
    let path = [
        ChildNumber::from_hardened_idx(44),
        ChildNumber::from_hardened_idx(195),
        ChildNumber::from_hardened_idx(0),
        ChildNumber::from_normal_idx(0),
        ChildNumber::from_normal_idx(0),
    ];
    let public = secp_public(seed, &path, false)?;
    let coordinates = public
        .strip_prefix(&[4])
        .ok_or("secp256k1 uncompressed tag")?;
    let hash = sha3::Keccak256::digest(coordinates);
    let account = hash.get(12..).ok_or("Keccak256 address bytes")?;
    let mut payload = Vec::with_capacity(25);
    payload.push(0x41);
    payload.extend_from_slice(account);
    let checksum = Sha256::digest(Sha256::digest(&payload));
    payload.extend_from_slice(checksum.get(..4).ok_or("Base58Check checksum")?);
    Ok(bs58::encode(payload).into_string())
}

fn slip10_public(seed: &[u8], path: &[u32]) -> ProbeResult<[u8; 32]> {
    let mut mac = hmac_sha512(b"ed25519 seed");
    mac.update(seed);
    let mut extended_key = Zeroizing::new(<[u8; 64]>::from(mac.finalize().into_bytes()));
    for index in path {
        if index & HARDENED_BIT != 0 {
            return Err("invalid plain SLIP-10 child index");
        }
        let (secret, chain) = extended_key.split_at(32);
        let mut mac = hmac_sha512(chain);
        mac.update(&[0]);
        mac.update(secret);
        mac.update(&(index | HARDENED_BIT).to_be_bytes());
        *extended_key = mac.finalize().into_bytes().into();
    }
    let secret = extended_key
        .first_chunk::<32>()
        .ok_or("SLIP-10 private key length")?;
    Ok(SigningKey::from_bytes(secret).verifying_key().to_bytes())
}

fn verify(condition: bool, label: &'static str) -> ProbeResult<()> {
    if condition {
        Ok(())
    } else {
        Err(label)
    }
}

fn main() -> ProbeResult<()> {
    verify(
        std::env::args_os().count() == 1,
        "this probe accepts no inputs",
    )?;

    let vector_seed: [u8; 16] = std::array::from_fn(|index| index as u8);
    let bip32_path = [
        ChildNumber::from_hardened_idx(0),
        ChildNumber::from_normal_idx(1),
    ];
    verify(
        hex::encode(secp_public(&vector_seed, &bip32_path, true)?)
            == "03501e454bf00751f24b1b489aa925215d66af2234e3891c3b21a52bedb3cd711c",
        "BIP32 vector 1 m/0'/1",
    )?;
    verify(
        hex::encode(slip10_public(&vector_seed, &[0])?)
            == "8c8a13df77a28f3445213a0f432fde644acaa215fc72dcdf300d5efaa85d350c",
        "SLIP-10 ed25519 vector 1 m/0'",
    )?;
    let bip39_seed = bip39_from_grinsight_entropy(&GRINSIGHT_ENTROPY, "TREZOR")?;
    verify(
        hex::encode(Sha256::digest(bip39_seed.as_ref()))
            == "ed13162c1b895a199de20ef92b74d0b56185fbb8ec8ccb8860be2aeb24981a85",
        "BIP39 zero entropy 24 words with TREZOR passphrase",
    )?;

    let tronlink_entropy = Zeroizing::new(
        hex::decode("df9bf37e6fcdf9bf37e6fcdf9bf37e3c").map_err(|_| "TronLink test vector")?,
    );
    let tronlink_seed = bip39_from_grinsight_entropy(&tronlink_entropy, "")?;
    let tronlink_public = tron_address(tronlink_seed.as_ref())?;
    verify(
        tronlink_public == "TWer2Ygk5TEheHp3TPuYeqxmB6SsGZmaL6",
        "TronLink Extension Core public address",
    )?;

    let cookbook_entropy = Zeroizing::new(
        hex::decode("9430756285c65f6b944ee90ffa5bb93a")
            .map_err(|_| "Solana Cookbook test vector")?,
    );
    let cookbook_seed = bip39_from_grinsight_entropy(&cookbook_entropy, "")?;
    let cookbook_address =
        bs58::encode(slip10_public(cookbook_seed.as_ref(), &SOLANA_PATH)?).into_string();
    verify(
        cookbook_address == "5vftMkHL72JaJG6ExQfGAsT2uGVHpRR7oTNUPMs68Y2N",
        "Solana Cookbook 12 words independent Node/OpenSSL calculation",
    )?;

    let same_seed = bip39_from_grinsight_entropy(&GRINSIGHT_ENTROPY, "")?;
    let tron = tron_address(same_seed.as_ref())?;
    verify(
        tron == "TEfhiqsW1SdN44DeHrAWVmbyr8ZbvChrtS",
        "TRON 24 words independent Python calculation",
    )?;
    let solana = bs58::encode(slip10_public(same_seed.as_ref(), &SOLANA_PATH)?).into_string();
    verify(
        solana == "3Cy3YNTFywCmxoxt8n7UH6hg6dLo5uACowX3CFceaSnx",
        "Solana 24 words independent Node/OpenSSL calculation",
    )?;

    let result = json!({
        "checks": {
            "grinsight_24_word_round_trip": "PASS",
            "bip39_zero_entropy_24_words_with_trezor_passphrase": "PASS",
            "bip32_vector_1": "PASS",
            "slip10_ed25519_vector_1": "PASS",
            "solana_cookbook_12_word_public_address": "PASS",
            "tronlink_extension_core_12_word_public_address": "PASS",
            "solana_24_word_independent_comparison": "PASS",
            "tron_24_word_independent_comparison": "PASS"
        },
        "public_addresses": {
            "tronlink_extension_core_12_words": tronlink_public,
            "solana_cookbook_12_words": cookbook_address,
            "grinsight_24_words": {
                "TRON_m/44'/195'/0'/0/0": tron,
                "Solana_m/44'/501'/0'/0'": solana
            }
        },
        "installed_clients": {
            "TronLink": "NOT VERIFIED",
            "Phantom": "NOT VERIFIED"
        }
    });
    println!("{result:#}");
    Ok(())
}
