use super::*;
use sha2::Digest;
#[path = "book_tests.rs"]
mod book_tests;
#[path = "exchange_tests.rs"]
mod exchange_tests;
#[path = "vault_tests.rs"]
mod vault_tests;

pub(crate) fn profile(n: u8) -> Secrets {
    Secrets {
        network: Network::Test,
        seed: Zeroizing::new(vec![n; 32]),
        root: Zeroizing::new([11; 32]),
        guard_wrap: Zeroizing::new([22; 32]),
        instance: [33; 16],
        account: 0,
        backup_pending: false,
    }
}

fn identity(n: u8) -> Result<Identity> {
    Identity::from_profile(&profile(n))
}

pub(crate) fn channels() -> Result<Channels> {
    Ok(Channels {
        name: "Bob".into(),
        nostr: hex::decode("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
            .map_err(|_| "fixture")?
            .try_into()
            .map_err(|_| "fixture")?,
        relays: vec!["wss://relay.test".into()],
        signing: identity(9)?.id(),
        encryption: [9; 32],
        i2p: Some([1; 32]),
        grin: Some(identity(10)?.id()),
    })
}

pub(crate) fn card(n: u8) -> Result<Card> {
    identity(n)?.issue(channels()?, Audience::Personal, 1, 0, |_| Ok(()))
}

#[test]
fn independent_contact_vectors() -> Result<()> {
    // Computed independently using Node.js HKDF, PKCS#8 Ed25519 and SHA-256.
    for (network, account, len, expected) in [
        (
            Network::Main,
            0,
            16,
            "23a04429abac8f3698fd3e85953e069d34585b42fbb51e779fcf4aee6f2d6f64",
        ),
        (
            Network::Test,
            0,
            16,
            "798093cfdf016fdd64a73229d7f577dac9526ebc718a08ca36ec520bddb119e5",
        ),
        (
            Network::Test,
            7,
            20,
            "213f23a9802a26ef01e86f87d8e926f8138652c6045e0dad79e932a66d34b621",
        ),
        (
            Network::Main,
            0,
            24,
            "37f8e3509414e30ce21344b9669a3ecb561df79000324d2121dc4a7396b66edf",
        ),
        (
            Network::Test,
            0,
            28,
            "2e912c15c5d46bb0d2b7476dc48fde9d10fabe6f53e1fb60d571633200725756",
        ),
        (
            Network::Test,
            0,
            32,
            "0da9cd309713e934026aae61fc0b1aa629f43bb07d8affc162930b4cd265eea9",
        ),
    ] {
        let mut s = profile(7);
        s.network = network;
        s.account = account;
        s.seed.truncate(len);
        assert_eq!(hex::encode(Identity::from_profile(&s)?.id()), expected);
    }
    assert_eq!(
        hex::encode(Sha256::digest(card(7)?.bytes())),
        "a69d1e1a7dfa8779a739f78c62b35bd9e2c59672952f9fce0399ed5d0c33c602"
    );
    let m = identity(8)?.countersign(&identity(7)?.propose(identity(8)?.id(), 10)?)?;
    assert_eq!(
        hex::encode(Sha256::digest(m.bytes())),
        "e00e0c56faf37575e3c5ca2f5966eecb7d63006a33eed446c5696806058eaabc"
    );
    Ok(())
}

#[test]
fn card_and_move_reject_truncation_and_every_changed_byte() -> Result<()> {
    let c = card(7)?;
    assert_eq!(Card::parse(&c.link(), Network::Test)?, c);
    assert!(Card::parse(&c.link(), Network::Main).is_err());
    for suffix in ["=", "#fragment", "&extra=1", "&v=2", "&d=abc"] {
        assert!(Card::parse(&format!("{}{suffix}", c.link()), Network::Test).is_err());
    }
    let first = identity(7)?.propose(identity(8)?.id(), 10)?;
    assert!(identity(9)?.countersign(&first).is_err());
    assert!(identity(7)?.propose(identity(7)?.id(), 10).is_err());
    let m = identity(8)?.countersign(&first)?;
    assert!(m.matches(&card(8)?));
    assert!(!m.matches(&c));
    assert!(Move::decode(m.bytes(), Network::Main).is_err());
    for bytes in [c.bytes(), m.bytes()] {
        let reject = |data: &[u8]| {
            assert!(Card::decode(data, Network::Test).is_err());
            assert!(Move::decode(data, Network::Test).is_err());
        };
        for (i, _) in bytes.iter().enumerate() {
            reject(bytes.get(..i).ok_or("fixture")?);
            let mut modified = bytes.to_vec();
            *modified.get_mut(i).ok_or("fixture")? ^= 1;
            reject(&modified);
        }
        let mut longer = bytes.to_vec();
        longer.push(0);
        reject(&longer);
    }
    Ok(())
}

#[test]
fn card_limits_reservations_and_privacy() -> Result<()> {
    let me = identity(7)?;
    let public = me.issue(channels()?, Audience::Public, 12, 20, |n| {
        assert_eq!(n, 21);
        Ok(())
    })?;
    assert!(Card::parse(&public.link(), Network::Test)?
        .channels()
        .i2p
        .is_none());
    assert!(me
        .issue(channels()?, Audience::Personal, 1, 0, |_| Err("not saved"))
        .is_err());
    assert!(me
        .issue(channels()?, Audience::Personal, 0, 0, |_| Ok(()))
        .is_err());
    assert!(me
        .issue(channels()?, Audience::Personal, 1, u64::MAX, |_| Ok(()))
        .is_err());
    let mut full = channels()?;
    full.relays = vec![format!("wss://relay.test/{}", "x".repeat(123))];
    let max = me.issue(full.clone(), Audience::Personal, 1, 0, |_| Ok(()))?;
    assert_eq!(max.bytes().len(), 416);
    assert!(max.present(None)?.1.size() <= 93);
    let (full_link, qr) = max.present(Some([255; 16]))?;
    assert_eq!(full_link.len(), 604);
    assert!(qr.size() <= 93);
    let (parsed, code) = Card::parse_invitation(&full_link, Network::Test)?;
    assert_eq!(code, Some([255; 16]));
    assert_eq!(parsed.link(), max.link());
    assert_eq!(parsed.serial(), max.serial());
    assert_eq!(parsed.bytes(), max.bytes());
    for invalid in [
        "",
        "A",
        "AAAAAAAAAAAAAAAAAAAAAB",
        "AAAAAAAAAAAAAAAAAAAAA=",
        "AAAAAAAAAAAAAAAAAAAAAA&i=AAAAAAAAAAAAAAAAAAAAAA",
        "AAAAAAAAAAAAAAAAAAAAAA&x=y",
    ] {
        assert!(Card::parse(&format!("{}&i={invalid}", card(8)?.link()), Network::Test).is_err());
    }
    let mut reserved = false;
    let mut reject = |bad| {
        assert!(me
            .issue(bad, Audience::Personal, 1, 0, |_| {
                reserved = true;
                Ok(())
            })
            .is_err())
    };
    full.name.push('!');
    reject(full);
    let mut bad = channels()?;
    bad.name = "e\u{301}".into();
    reject(bad);
    let mut bad = channels()?;
    bad.signing = [0; 32];
    reject(bad);
    let mut bad = channels()?;
    bad.nostr = [255; 32];
    reject(bad);
    let mut bad = channels()?;
    bad.encryption = [0; 32];
    reject(bad);
    let mut bad = channels()?;
    bad.relays.push("wss://relay.test/".into());
    reject(bad);
    assert!(!reserved);
    Ok(())
}

/// A known person's new card is taken by itself for the address alone. Every
/// other difference, an address that changes among them, is the owner's to see.
#[test]
fn only_a_missing_address_is_filled_in_by_itself() -> Result<()> {
    let without = Channels { grin: None, ..channels()? };
    let with = Channels { grin: Some([7; 32]), ..without.clone() };
    let takes = |old: &Channels, new: &Channels| rpc::only_the_address_is_new(old, new);
    assert!(takes(&without, &with) && takes(&with, &with));
    assert!(takes(&without, &Channels { name: "Another".into(), ..with.clone() }), "the owner's own name for the contact stays");
    assert!(!takes(&without, &without) && !takes(&with, &without), "nothing to fill in");
    for new in [
        Channels { grin: Some([8; 32]), ..with.clone() },
        Channels { nostr: [8; 32], ..with.clone() },
        Channels { signing: [8; 32], ..with.clone() },
        Channels { encryption: [8; 32], ..with.clone() },
        Channels { i2p: Some([8; 32]), ..with.clone() },
    ] {
        assert!(!takes(&with, &new));
    }
    Ok(())
}

/// A link of a test wallet for one person.
pub(crate) fn link_for_one() -> Result<String> {
    Ok(card(6)?.present(Some([5; 16]))?.0)
}
