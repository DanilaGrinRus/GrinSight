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

fn proof(s: &Saved, from: Key) -> Option<Mark> {
    s.items.iter().find(|i| i.peer == from).and_then(|i| i.proof.as_ref()).map(|(_, p)| *p)
}

fn others(s: &Saved) -> Vec<Key> {
    s.separate.iter().find_map(|c| Some(c.personal.as_ref()?.came.get(1..)?.to_vec())).unwrap_or_default()
}

#[test]
fn only_the_first_answer_in_time_proves_anything() -> TestResult {
    for mode in [Mode::Card, Mode::Any] {
        for (purpose, proves, lasts) in [("link", Mark::Link, TTL), ("meeting", Mark::Meeting, 600)] {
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
fn everybody_else_with_the_same_code_is_noticed_and_proves_nothing() -> TestResult {
    for mode in [Mode::Card, Mode::Any] {
        let mut s = owner(mode)?;
        let code = share(&mut s, "link")?;
        assert!(ask(&mut s, &code, [1; 32], NOW)?);
        // the same person again is not somebody else, and is let in again: their card has changed
        let id = s.items[0].handle.clone();
        s.decide(&id, "decline").ok().checked()?;
        assert!(ask(&mut s, &code, [1; 32], NOW + 1)?);
        assert!(others(&s).is_empty());
        // the wallet is started anew in between
        let mut s: Saved = serde_json::from_slice(&serde_json::to_vec(&s).ok().checked()?).ok().checked()?;
        assert!(ask(&mut s, &code, [2; 32], NOW + 2)?);
        assert_eq!((others(&s), proof(&s, [2; 32])), (vec![[2; 32]], None));
        // Two names of one stranger must not hide the person who comes third.
        assert!(ask(&mut s, &code, [4; 32], NOW + 3)?);
        assert_eq!((others(&s), proof(&s, [4; 32])), (vec![[2; 32], [4; 32]], None));
        assert_eq!(s.doubts(NET)[0]["people"].as_array().checked()?.len(), 3);
    }
    Ok(())
}

/// A full list must not hide that the code is in other hands, and the person it
/// was made for waits for a place instead of being lost.
#[test]
fn strangers_who_fill_the_list_hide_nobody_with_a_code() -> TestResult {
    let mut s = owner(Mode::Any)?;
    let (used, fresh) = (share(&mut s, "link")?, share(&mut s, "link")?);
    assert!(ask(&mut s, &used, [1; 32], NOW)?);
    for n in 0..70u8 {
        let mut key = [9; 32];
        key[0] = n;
        ask(&mut s, "", key, NOW)?;
    }
    assert!(s.crowded());
    ask(&mut s, &used, [2; 32], NOW)?;
    assert_eq!(others(&s), [[2; 32]]);
    assert_eq!(s.doubts(NET).len(), 1);
    let mut p = Packet {
        network: NET.name().into(), id: random_id().ok().checked()?, at: NOW, accept: false,
        name: "Boris".into(), text: String::new(), address: String::new(), tag: String::new(), work: 0,
    };
    p.prepare(NET, &fresh, [5; 32], s.owner).ok().checked()?;
    let mut waiting = Vec::new();
    s.receive_all(NET, vec![([5; 32], p.encode().ok().checked()?)], &mut waiting, NOW);
    assert_eq!(waiting.len(), 1, "kept until there is a place");
    Ok(())
}

/// Whose it was is said about those who were on the screen. One who comes later
/// is a new question, and a code that everybody has is nobody's.
#[test]
fn an_answer_is_about_those_who_were_shown() -> TestResult {
    let mut s = owner(Mode::Any)?;
    let code = share(&mut s, "link")?;
    let id = s.separate[0].handle.clone();
    ask(&mut s, &code, [1; 32], NOW)?;
    ask(&mut s, &code, [2; 32], NOW)?;
    let second = hex::encode([2u8; 32]);
    assert!(s.whose(&id, &second, Some(1)).is_err() && s.whose(&id, &second, None).is_err());
    assert!(s.whose(&id, &hex::encode([7u8; 32]), Some(2)).is_err());
    s.whose(&id, &second, Some(2)).ok().checked()?;
    assert!(s.doubts(NET).is_empty());
    assert_eq!((proof(&s, [1; 32]), proof(&s, [2; 32])), (None, Some(Mark::Link)));
    assert!(s.whose(&id, &second, Some(2)).is_err(), "one question, one answer");
    for n in 3..20u8 { ask(&mut s, &code, [n; 32], NOW)?; }
    let open = s.doubts(NET);
    assert_eq!((open.len(), open[0]["many"].as_bool()), (1, Some(true)));
    let shown = u64::try_from(open[0]["people"].as_array().checked()?.len()).ok();
    assert!(s.whose(&id, &second, shown).is_err());
    s.whose(&id, "nobody", shown).ok().checked()?;
    assert!(s.items.iter().all(|i| i.proof.is_none()) && s.doubts(NET).is_empty());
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
    // one that nobody opened gives its place as soon as its time is over
    assert!(s.share(&json!({"purpose":"link"}), NOW + TTL).is_ok());
    // long after their time they are forgotten
    assert!(s.share(&json!({"purpose":"link"}), NOW + TTL + REMEMBERED).is_ok());
    assert_eq!(s.separate.len(), 2);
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
