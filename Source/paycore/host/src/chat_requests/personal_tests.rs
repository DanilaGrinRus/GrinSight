use super::*;
use crate::checked::{Checked, TestResult};

const NET: Network = Network::Test;
const NOW: u64 = 1_000_000;

fn owner(mode: Mode) -> TestResult<Saved> {
    let epoch = if mode == Mode::Card { random_id().ok().checked()? } else { String::new() };
    Ok(Saved { owner: [3; 32], mode, epoch, ..Saved::default() })
}

fn share(s: &mut Saved, purpose: &str) -> TestResult<String> {
    Ok(field(&s.share(&json!({"purpose":purpose}), NOW).ok().checked()?, "code").to_owned())
}

fn ask(s: &mut Saved, code: &str, from: Key, now: u64) -> TestResult<bool> {
    let mut p = Packet {
        network: NET.name().into(), id: random_id().ok().checked()?, at: now, accept: false,
        name: "Boris".into(), text: String::new(), address: String::new(), tag: String::new(), work: 0,
    };
    p.prepare(NET, code, from, s.owner).ok().checked()?;
    Ok(s.receive(NET, (from, p.encode().ok().checked()?), now).is_some())
}

fn proof(s: &Saved, from: Key) -> Option<Purpose> {
    s.items.iter().find(|i| i.peer == from).and_then(|i| i.proof.as_ref()).map(|(_, p)| *p)
}

fn second(s: &Saved) -> Option<Key> {
    s.separate.iter().find_map(|c| c.personal.as_ref()?.second)
}

#[test]
fn only_the_first_answer_in_time_proves_anything() -> TestResult {
    for mode in [Mode::Card, Mode::Any] {
        for (purpose, proves, lasts) in [("link", Purpose::Link, TTL), ("meeting", Purpose::Meeting, 600)] {
            let mut s = owner(mode)?;
            let code = share(&mut s, purpose)?;
            let mut late = s.clone();
            assert!(ask(&mut s, &code, [1; 32], NOW + lasts - 1)?);
            assert_eq!(proof(&s, [1; 32]), Some(proves));
            // out of time: the request is not lost, it only proves nothing
            assert!(ask(&mut late, &code, [1; 32], NOW + lasts)?);
            assert_eq!(proof(&late, [1; 32]), None);
        }
    }
    Ok(())
}

#[test]
fn other_codes_and_no_code_prove_nothing() -> TestResult {
    let mut s = owner(Mode::Card)?;
    share(&mut s, "link")?;
    let epoch = s.epoch.clone();
    let plain = field(&s.issue(&json!({"epoch":epoch})).ok().checked()?, "code").to_owned();
    let board = field(&s.issue(&json!({"epoch":epoch,"limit":"unlimited"})).ok().checked()?, "code").to_owned();
    let foreign = random_id().ok().checked()?;
    assert!(ask(&mut s, &plain, [1; 32], NOW)?);
    assert!(ask(&mut s, &board, [2; 32], NOW)?);
    assert!(!ask(&mut s, &foreign, [4; 32], NOW)?);
    assert!(!ask(&mut s, "", [5; 32], NOW)?);
    assert!(s.items.iter().all(|i| i.proof.is_none()));
    // where anyone may ask, a foreign code is no worse than none, and no better
    let mut s = owner(Mode::Any)?;
    share(&mut s, "link")?;
    assert!(ask(&mut s, &foreign, [4; 32], NOW)?);
    assert!(ask(&mut s, "", [5; 32], NOW)?);
    assert!(s.items.iter().all(|i| i.proof.is_none() && i.packet.tag.is_empty()));
    assert_eq!(s.items.len(), 2);
    Ok(())
}

#[test]
fn a_second_person_with_the_same_code_is_noticed_once_and_proves_nothing() -> TestResult {
    for mode in [Mode::Card, Mode::Any] {
        let mut s = owner(mode)?;
        let code = share(&mut s, "link")?;
        assert!(ask(&mut s, &code, [1; 32], NOW)?);
        // the same person again is not somebody else
        let id = s.items[0].handle.clone();
        s.decide(&id, "decline").ok().checked()?;
        ask(&mut s, &code, [1; 32], NOW + 1)?;
        assert_eq!(second(&s), None);
        // the wallet is started anew in between
        let mut s: Saved = serde_json::from_slice(&serde_json::to_vec(&s).ok().checked()?).ok().checked()?;
        assert!(ask(&mut s, &code, [2; 32], NOW + 2)?);
        assert_eq!((second(&s), proof(&s, [2; 32])), (Some([2; 32]), None));
        // and a third changes nothing: there is one question to the owner
        let taken = ask(&mut s, &code, [4; 32], NOW + 3)?;
        assert_eq!(taken, mode == Mode::Any);
        assert_eq!((second(&s), proof(&s, [4; 32])), (Some([2; 32]), None));
    }
    Ok(())
}

#[test]
fn a_code_for_one_person_stays_for_one_and_is_not_given_when_requests_are_off() -> TestResult {
    let mut s = owner(Mode::Card)?;
    let code = share(&mut s, "link")?;
    assert!(s.set_limit(&json!({"code":code,"limit":"unlimited"})).is_err());
    assert!(s.share(&json!({"purpose":"board"}), NOW).is_err());
    assert!(s.share(&json!({}), NOW).is_err());
    assert!(owner(Mode::Off)?.share(&json!({"purpose":"link"}), NOW).is_err());
    assert!(!s.status(NET).ok().checked()?.to_string().contains(&code), "the code itself is never listed");
    Ok(())
}

#[test]
fn a_full_list_gives_up_used_codes_and_never_an_open_one() -> TestResult {
    let mut s = owner(Mode::Card)?;
    let code = share(&mut s, "link")?;
    assert!(ask(&mut s, &code, [1; 32], NOW)?);
    let epoch = s.epoch.clone();
    let plain = field(&s.issue(&json!({"epoch":epoch})).ok().checked()?, "code").to_owned();
    assert!(ask(&mut s, &plain, [2; 32], NOW)?);
    while s.separate.len() < MAX_SEPARATE { share(&mut s, "link")?; }
    share(&mut s, "link")?;
    assert!(s.separate.iter().any(|c| c.code == code) && !s.separate.iter().any(|c| c.code == plain));
    share(&mut s, "link")?;
    assert!(!s.separate.iter().any(|c| c.code == code));
    assert!(s.share(&json!({"purpose":"link"}), NOW).is_err(), "all the others are still open");
    // long after their time they are forgotten
    assert!(s.share(&json!({"purpose":"link"}), NOW + TTL + REMEMBERED).is_ok());
    assert_eq!(s.separate.len(), 1);
    Ok(())
}

/// The witness of the invitations is a hash of the saved codes: were an old
/// code written with a new field, every link given out by 0.6.6 would die.
#[test]
fn codes_of_an_earlier_version_are_written_as_before() -> TestResult {
    let text = r#"{"handle":"aa","code":"bb","limit":{"Count":1},"used":0}"#;
    let card: SeparateCard = serde_json::from_str(text).ok().checked()?;
    assert_eq!(serde_json::to_string(&card).ok().checked()?, text);
    Ok(())
}
