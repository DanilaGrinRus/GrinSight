//! The limits of the port, which both sides of it rely on.
use fly_paycore_chain_port::{
    plain_problem, BlockFacts, ChainFeed, Mark, OldOutputs, OutputFact, Posted, Status, Step, Tip, Unknown, MAX_INPUTS, MAX_KERNELS,
    MAX_OLD_OUTPUTS, MAX_OUTPUTS, MAX_PROBLEM_LEN, MAX_PROOF_LEN,
};

#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

fn output(proof: usize) -> OutputFact {
    OutputFact { commit: [2; 33], proof: vec![1; proof], pos: 1, coinbase: false }
}

#[test]
fn a_block_is_within_limits_or_it_is_not_a_block() -> TestResult {
    let full = BlockFacts {
        height: 1,
        hash: [1; 32],
        outputs: vec![output(MAX_PROOF_LEN); MAX_OUTPUTS],
        inputs: vec![[3; 33]; MAX_INPUTS],
        kernels: vec![[4; 33]; MAX_KERNELS],
    };
    assert!(full.within_limits());
    assert!(BlockFacts::default().within_limits());
    let mut b = full.clone();
    b.outputs.push(output(1));
    assert!(!b.within_limits());
    let mut b = full.clone();
    b.inputs.push([3; 33]);
    assert!(!b.within_limits());
    let mut b = full.clone();
    b.kernels.push([4; 33]);
    assert!(!b.within_limits());
    for proof in [0, MAX_PROOF_LEN + 1] {
        let mut b = full.clone();
        *b.outputs.get_mut(7).checked()? = output(proof);
        assert!(!b.within_limits(), "a proof of {proof} bytes");
    }
    Ok(())
}

#[test]
fn a_problem_is_short_plain_text() {
    assert_eq!(plain_problem("only one peer answers"), "only one peer answers");
    assert_eq!(plain_problem("line\none\u{7}"), "line?one?");
    assert_eq!(plain_problem(&"y".repeat(1000)).len(), MAX_PROBLEM_LEN);
}

fn piece(next: Option<u64>, pieces: u64) -> OldOutputs {
    OldOutputs {
        outputs: vec![output(MAX_PROOF_LEN); MAX_OLD_OUTPUTS],
        at: Tip { height: 900, hash: [9; 32] },
        before: 900,
        next,
        pieces,
        bare: false,
    }
}

/// A piece of the old outputs is the answer to one question: it is within
/// the limits, it is one of the pieces there are, it is complete up to a
/// block that has been applied, and it names the piece after itself - or
/// none, if it is the last.
#[test]
fn an_old_piece_answers_its_question_or_it_is_not_a_piece() -> TestResult {
    assert!(piece(Some(4), 10).answers(3));
    assert!(piece(None, 4).answers(3), "the last piece");
    assert!(piece(None, 1).answers(0), "the only piece");
    assert!(OldOutputs { outputs: Vec::new(), ..piece(Some(1), 2) }.answers(0), "an empty piece");
    assert!(OldOutputs { before: 0, ..piece(Some(4), 10) }.answers(3));

    assert!(!piece(Some(4), 10).answers(2), "the answer to another question");
    assert!(!piece(Some(4), 10).answers(4));
    assert!(!piece(Some(5), 10).answers(3), "a piece is skipped");
    assert!(!piece(Some(3), 10).answers(3), "the same piece again");
    assert!(!piece(None, 10).answers(3), "the end before the last piece");
    assert!(!piece(Some(4), 4).answers(3), "a piece after the last");
    assert!(!piece(None, 3).answers(3), "a piece that is not there");
    assert!(!piece(None, 0).answers(0), "a piece of nothing");
    assert!(!piece(None, u64::MAX).answers(u64::MAX), "no piece has this number");
    assert!(!OldOutputs { before: 901, ..piece(Some(4), 10) }.answers(3), "complete up to a block that is not applied");
    let mut p = piece(Some(4), 10);
    p.outputs.push(output(1));
    assert!(!p.answers(3), "an output too many");
    for proof in [0, MAX_PROOF_LEN + 1] {
        let mut p = piece(Some(4), 10);
        *p.outputs.get_mut(7).checked()? = output(proof);
        assert!(!p.answers(3), "a proof of {proof} bytes");
    }
    Ok(())
}

/// A chain layer that was not taught to give old outputs says so: "I
/// cannot say", never "there are none".
#[test]
fn a_layer_without_old_outputs_does_not_say_there_are_none() {
    struct Plain;
    impl ChainFeed for Plain {
        fn status(&mut self) -> Option<Status> {
            None
        }
        fn next(&mut self, _at: Option<Tip>) -> Result<Step, Unknown> {
            Ok(Step::Nothing)
        }
        fn post(&mut self, _tx: &[u8]) -> Posted {
            Posted::Unknown
        }
    }
    assert_eq!(Plain.old_outputs(0), Err(Unknown));
}

/// A piece without range proofs is an answer only to a question that
/// named a block the wallet knew its outputs up to: in answer to any
/// other it would read as "nothing of yours here". A piece is bare or
/// whole, never a mix, and every other rule of a piece holds for both.
#[test]
fn a_bare_piece_answers_only_a_question_that_named_a_block() -> TestResult {
    let mut bare = piece(Some(4), 10);
    bare.outputs.iter_mut().for_each(|o| o.proof.clear());
    bare.bare = true;
    assert!(bare.answers_since(3));
    assert!(!bare.answers(3), "no block was named");
    assert!(piece(Some(4), 10).answers_since(3), "a whole piece answers such a question too");
    assert!(OldOutputs { outputs: Vec::new(), ..bare.clone() }.answers_since(3), "an empty one");

    let mut mixed = bare.clone();
    *mixed.outputs.get_mut(7).checked()? = output(40);
    assert!(!mixed.answers_since(3), "bare, with a range proof");
    let mut hollow = piece(Some(4), 10);
    hollow.outputs.get_mut(7).checked()?.proof.clear();
    assert!(!hollow.answers_since(3), "whole, with a range proof missing");
    assert!(!hollow.answers(3));

    assert!(!bare.answers_since(2), "the answer to another question");
    assert!(!OldOutputs { next: None, ..bare.clone() }.answers_since(3), "the end before the last piece");
    assert!(!OldOutputs { before: 901, ..bare.clone() }.answers_since(3));
    let mut many = bare.clone();
    many.outputs.push(many.outputs.first().checked()?.clone());
    assert!(!many.answers_since(3), "an output too many");

    // A chain layer that was not taught to tell what a wallet knew gives
    // the piece whole: always right, only more to read.
    struct Whole(Vec<u64>);
    impl ChainFeed for Whole {
        fn status(&mut self) -> Option<Status> {
            None
        }
        fn next(&mut self, _at: Option<Tip>) -> Result<Step, Unknown> {
            Ok(Step::Nothing)
        }
        fn post(&mut self, _tx: &[u8]) -> Posted {
            Posted::Unknown
        }
        fn old_outputs(&mut self, asked: u64) -> Result<OldOutputs, Unknown> {
            self.0.push(asked);
            Ok(piece(Some(asked.checked_add(1).ok_or(Unknown)?), 10))
        }
    }
    let mut layer = Whole(Vec::new());
    let answer = layer.old_outputs_since(3, Tip { height: 5, hash: [5; 32] }).checked()?;
    assert!(!answer.bare && answer.answers(3));
    assert_eq!(layer.0, [3]);
    Ok(())
}

#[test]
fn an_offline_profile_can_rule_out_a_waypoint_only_in_an_accessible_directory() -> TestResult {
    use fly_paycore_chain_port::bootstrap::{no_waypoint, WAYPOINT_DIRECTORY};
    let root = std::env::temp_dir().join(format!("fly-waypoint-offline-{}", std::process::id()));
    std::fs::create_dir(&root).checked()?;
    assert!(no_waypoint(&root));
    let installed = root.join(WAYPOINT_DIRECTORY);
    std::fs::create_dir(&installed).checked()?;
    assert!(!no_waypoint(&root));
    std::fs::remove_dir(&installed).checked()?;
    // A damaged waypoint must also be treated as a constraint until repaired.
    std::fs::write(&installed, b"damaged fixture").checked()?;
    assert!(!no_waypoint(&root));
    std::fs::remove_file(installed).checked()?;
    std::fs::remove_dir(&root).checked()?;
    assert!(!no_waypoint(&root));
    Ok(())
}

/// The choice to verify from genesis is kept for one network, said again it
/// changes nothing, and a damaged one is refused and left as it is.
#[test]
fn the_genesis_choice_is_kept_and_a_damaged_one_is_refused() -> TestResult {
    use fly_paycore_chain_port::bootstrap::{schedule, selected};
    let root = std::env::temp_dir().join(format!("grinsight-genesis-choice-{}", std::process::id()));
    assert!(!selected(&root, 3).checked()?);
    for _ in 0..2 {
        schedule(&root, 3).checked()?;
    }
    assert!(selected(&root, 3).checked()?);
    assert!(selected(&root, 1).is_err());
    let marker = root.join("genesis-automated-v1.intent");
    std::fs::write(&marker, b"damaged").checked()?;
    assert!(schedule(&root, 3).is_err());
    assert_eq!(std::fs::read(&marker).checked()?, b"damaged");
    std::fs::remove_file(marker).checked()?;
    std::fs::remove_dir(&root).checked()?;
    Ok(())
}

/// A search begins at least a month before the words, never later for earlier
/// words, and always at a block the chain process knows by its hash.
#[test]
fn the_months_lead_to_a_block_a_month_earlier() -> TestResult {
    let next = |month: u32| if month % 100 == 12 { month + 89 } else { month + 1 };
    for testnet in [false, true] {
        let first = Mark::launch(testnet);
        assert_eq!(Mark::for_words_of(testnet, first), None, "the first month is searched from the beginning");
        assert_eq!(Mark::for_words_of(testnet, next(first)), None, "and so is the second");
        let (mut month, mut count) = (next(first), 0);
        let mut last: Option<&Mark> = None;
        while month <= 202_701 {
            month = next(month);
            let mark = Mark::for_words_of(testnet, month).checked()?;
            assert!(next(mark.month) <= month, "{month}");
            assert_eq!(Mark::at(mark.height, &mark.hash), Some(mark));
            assert_eq!(Mark::at(mark.height + 1, &mark.hash), None);
            if last.is_some_and(|last| last != mark) || last.is_none() {
                assert!(last.is_none_or(|last| mark.height > last.height && mark.leaves > last.leaves && mark.month > last.month), "{month}");
                count += 1;
            }
            last = Some(mark);
        }
        assert!(count > 90, "{count}");
        // later than the table: its last block
        assert_eq!(Mark::for_words_of(testnet, 209_901), last);
    }
    for (time, month) in [(0, 197_001), (951_782_400, 200_002), (951_868_800, 200_003), (1_735_689_599, 202_412), (1_735_689_600, 202_501), (1_740_787_199, 202_502)] {
        assert_eq!(Mark::month_of(time), month, "{time}");
    }
    Ok(())
}
