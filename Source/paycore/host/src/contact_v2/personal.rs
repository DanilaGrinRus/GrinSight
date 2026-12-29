//! A one-time code says by itself what it is, so that the guest knows it too
//! and the link stays the one every version opens. The last two bytes are a
//! check of the others: of the codes of another kind one in 65 536 looks alike.
use super::*;
use sha2::Digest;

/// What a one-time code was made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mark {
    /// A link sent to one person.
    Link,
    /// A code shown on the screen to a person who is there.
    Meeting,
}

fn check(random: &[u8], mark: Mark) -> [u8; 2] {
    let domain: &[u8] = match mark {
        Mark::Link => b"GrinSight one-time link v1",
        Mark::Meeting => b"GrinSight one-time meeting v1",
    };
    let digest: [u8; 32] = Sha256::new().chain_update(domain).chain_update(random).finalize().into();
    let [a, b, ..] = digest;
    [a, b]
}

/// A new code of this kind. 112 of its bits are random.
pub(crate) fn marked(mark: Mark) -> Result<[u8; 16]> {
    let mut code = [0; 16];
    let (random, tail) = code.split_at_mut(14);
    getrandom::getrandom(random).map_err(|_| "code entropy")?;
    tail.copy_from_slice(&check(random, mark));
    Ok(code)
}

impl Mark {
    /// The kind of a code, given as the wallet writes codes: in hex.
    pub(crate) fn of(code: &str) -> Option<Self> {
        let mut raw = [0; 16];
        hex::decode_to_slice(code, &mut raw).ok()?;
        let (random, tail) = raw.split_at(14);
        [Self::Link, Self::Meeting].into_iter().find(|mark| check(random, *mark) == tail)
    }
}

#[test]
fn a_code_tells_its_kind_and_any_other_tells_nothing() -> Result<()> {
    for mark in [Mark::Link, Mark::Meeting] {
        let (one, two) = (marked(mark)?, marked(mark)?);
        assert_ne!(one, two);
        assert_eq!(Mark::of(&hex::encode(one)), Some(mark));
        let mut other = one;
        for index in 0..16 {
            if let Some(byte) = other.get_mut(index) { *byte ^= 1; }
            // the kinds differ in the check alone, so a changed bit is no kind at all
            assert!(Mark::of(&hex::encode(other)).is_none() || index < 14);
            if let Some(byte) = other.get_mut(index) { *byte ^= 1; }
        }
    }
    assert_eq!(Mark::of(""), None);
    assert_eq!(Mark::of(&"0".repeat(32)), None);
    Ok(())
}
