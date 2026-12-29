use super::*;
use crate::checked::{Checked, TestResult};
use crate::contact_v2::tests::card;

fn reopened(s: &Saved) -> TestResult<Saved> {
    Ok(serde_json::from_slice(&serde_json::to_vec(s).ok().checked()?).ok().checked()?)
}

/// A code that one person answered, and `second` too if given.
fn state(second: Option<Key>) -> TestResult<(Saved, String)> {
    let mut s = Saved { owner: [3; 32], mode: Mode::Any, ..Saved::default() };
    let id = field(&s.share(&json!({"purpose":"link"}), 100).ok().checked()?, "id").to_owned();
    let personal = s.separate.first_mut().checked()?.personal.as_mut().checked()?;
    personal.came = std::iter::once([1; 32]).chain(second).collect();
    Ok((s, id))
}

/// Whichever is written down first, the arrival of the second or the proof of
/// the first, the first is on hold, also after a restart.
#[test]
fn a_second_person_puts_the_first_on_hold_in_either_order() -> TestResult {
    let boris = card(7).ok().checked()?;
    let (mut early, id) = state(None)?;
    early.prove(&boris, (id.clone(), Mark::Link));
    assert_eq!(early.proofs().len(), 1);
    early.hold(&id);
    let (mut late, other) = state(Some([2; 32]))?;
    late.prove(&boris, (other.clone(), Mark::Link));
    for (s, id) in [(early, None), (late, Some(other))] {
        let mut s = reopened(&s)?;
        assert!(s.proofs().is_empty());
        let Some(id) = id else { continue };
        assert_eq!(s.doubts(Network::Test).len(), 1);
        let first = hex::encode(boris.channels().nostr);
        s.separate.first_mut().checked()?.personal.as_mut().checked()?.came[0] = boris.channels().nostr;
        assert!(s.whose("other", &first, Some(2)).is_err());
        assert!(s.whose(&id, &hex::encode([2u8; 32]), Some(2)).is_err(), "the second is not among the requests any more");
        assert_eq!(s.doubts(Network::Test).len(), 1, "a wrong answer settles nothing");
        s.whose(&id, &first, Some(2)).ok().checked()?;
        assert!(s.doubts(Network::Test).is_empty());
        assert_eq!(reopened(&s)?.proofs().len(), 1);
    }
    Ok(())
}

/// A code that was revoked while its person waited proves nothing, and neither
/// does a person whose words were compared and differ.
#[test]
fn a_revoked_code_and_words_that_differ_prove_nothing() -> TestResult {
    let boris = card(7).ok().checked()?;
    let (mut s, id) = state(Some([2; 32]))?;
    s.separate.clear();
    s.prove(&boris, (id, Mark::Link));
    assert!(s.proved.is_empty());
    let (mut s, id) = state(None)?;
    s.prove(&boris, (id, Mark::Link));
    assert_eq!(s.proofs().len(), 1);
    s.unprove(|p| p.is(&boris.id()));
    assert!(s.proofs().is_empty());
    Ok(())
}

/// A proof is of the card that was accepted, one for a person, and the oldest
/// goes when there are too many.
#[test]
fn a_person_has_one_proof_and_the_list_has_an_end() -> TestResult {
    let mut s = Saved::default();
    let boris = card(7).ok().checked()?;
    s.prove(&boris, (String::new(), Mark::Link));
    s.prove(&boris, (String::new(), Mark::Meeting));
    assert_eq!(s.proved.len(), 1);
    let proofs = s.proofs();
    let proof = proofs.get(&boris.id()).checked()?;
    assert_eq!((proof.proof, proof.address, proof.keys), (Proof::Meeting, boris.channels().grin, [boris.channels().nostr, boris.channels().signing]));
    let sample = s.proved.first().checked()?.clone();
    for n in 0..MAX_PROVED {
        let mut person = [9; 32];
        person[..8].copy_from_slice(&n.to_be_bytes());
        s.proved.push(Proved { person, ..sample.clone() });
    }
    s.prove(&card(8).ok().checked()?, (String::new(), Mark::Link));
    assert!(s.proved.len() <= MAX_PROVED + 1 && !s.proved.iter().any(|p| p.person == boris.id()));
    // no proof, nothing written: the file stays as an earlier version wrote it
    assert!(!serde_json::to_string(&Saved::default()).ok().checked()?.contains("proved"));
    Ok(())
}
