//! Stage E2 acceptance tests.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

use fly_paycore_keys::automatic::AutomaticKeys;
use fly_paycore_keys::ledger::{
    legacy_after_search, BranchState, IssueRefused, LedgerError, BRANCH_BUDGET, BRANCH_MASK,
    LEGACY_MARGIN, LEGACY_RESERVED, MAX_BRANCHES,
};
use fly_paycore_keys::path::{classify, KeyPath, RngError, STATELESS_MARKER};
use fly_paycore_keys::scan::rewind;
use grin_core::libtx::proof::{self, ProofBuilder};
use grin_keychain::{ExtKeychain, Identifier, Keychain, SwitchCommitmentType};
use std::collections::BTreeSet;

const EDGE: [u32; 6] = [0, 1, 0x3fff_ffff, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff];

fn all_edge_paths() -> TestResult<Vec<KeyPath>> {
    let mut v = vec![];
    for account in [0u32, 1, 7, 0x7fff_ffff] {
        for a in EDGE {
            v.push(KeyPath::Legacy { account, index: a });
            for b in EDGE {
                v.push(KeyPath::Branch {
                    account,
                    branch: a,
                    index: b,
                });
            }
        }
        for r0 in [0u32, 1, (1 << 27) - 1] {
            for r1 in [0u32, 5, 0x7fff_ffff] {
                for r2 in [0u32, 9, 0x7fff_ffff] {
                    v.push(KeyPath::stateless(account, r0, r1, r2).checked()?);
                }
            }
        }
    }
    Ok(v)
}

#[test]
fn path_classes_roundtrip_and_do_not_overlap() -> TestResult {
    let paths = all_edge_paths()?;
    let mut ids = BTreeSet::new();
    for p in &paths {
        let id = p.to_identifier();
        assert_eq!(classify(&id), Some(*p), "{p:?}");
        assert!(
            ids.insert(id.to_bytes()),
            "two paths share an identifier: {p:?}"
        );
    }
    assert!(paths.len() > 250);

    // out-of-range stateless components are refused
    assert!(KeyPath::stateless(0, 1 << 27, 0, 0).is_none());
    assert!(KeyPath::stateless(0, 0, 0x8000_0000, 0).is_none());
    assert!(KeyPath::stateless(0, 0, 0, 0x8000_0000).is_none());

    // identifiers of no known class
    let unknown = [
        ExtKeychain::derive_key_id(0, 0, 0, 0, 0),
        ExtKeychain::derive_key_id(1, 3, 0, 0, 0),
        ExtKeychain::derive_key_id(2, 3, 0, 0, 0), // an account path, not an output
        ExtKeychain::derive_key_id(3, 3, 1, 5, 0), // depth 3, second component not 0
        ExtKeychain::derive_key_id(4, 3, 5, 6, 7), // depth 4, no marker
        ExtKeychain::derive_key_id(4, 3, 0x4800_0000, 6, 7), // bit above r0
        ExtKeychain::derive_key_id(4, 3, 0xc000_0001, 6, 7), // hardened second component
        ExtKeychain::derive_key_id(4, 3, STATELESS_MARKER, 0x8000_0000, 7), // hardened r1
        ExtKeychain::derive_key_id(4, 3, STATELESS_MARKER, 6, 0x8000_0000), // hardened r2
    ];
    for u in &unknown {
        assert_eq!(classify(u), None, "{u:?}");
    }
    // non-canonical encodings: depth 3 with a non-zero fourth component, bad depth byte
    let mut raw = ExtKeychain::derive_key_id(4, 0, 0, 5, 6).to_bytes();
    raw[0] = 3;
    assert_eq!(classify(&Identifier::from_bytes(&raw)), None);
    raw[0] = 5;
    assert_eq!(classify(&Identifier::from_bytes(&raw)), None);
    raw[0] = 0xff;
    assert_eq!(classify(&Identifier::from_bytes(&raw)), None);
    Ok(())
}

/// The stateless class is byte-for-byte the range of the upstream patch for
/// grin-wallet issue 844: `m/a/(0x40000000 | r0)/r1/r2`.
#[test]
fn stateless_paths_match_the_upstream_range() -> TestResult {
    let p = KeyPath::stateless(2, 0x0123_4567 & ((1 << 27) - 1), 0x1234_5678, 0x7654_3210).checked()?;
    assert_eq!(
        p.to_identifier(),
        ExtKeychain::derive_key_id(
            4,
            2,
            0x4000_0000 | (0x0123_4567 & 0x07ff_ffff),
            0x1234_5678,
            0x7654_3210
        )
    );
    let mut seen = BTreeSet::new();
    for _ in 0..2000 {
        let p = KeyPath::stateless_random(5).checked()?;
        assert_eq!(classify(&p.to_identifier()), Some(p));
        assert!(matches!(p, KeyPath::Stateless { account: 5, .. }));
        assert!(seen.insert(p), "89 random bits repeated");
    }
    Ok(())
}

/// Random identifiers: classification never panics, and whatever it accepts
/// encodes back to the same identifier.
#[test]
fn classify_random_identifiers() {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut known = 0;
    for i in 0..200_000u32 {
        let mut raw = [0u8; 17];
        for b in raw.iter_mut() {
            let [byte, ..] = next().to_le_bytes();
            *b = byte;
        }
        // bias towards plausible depths and zero components
        if i % 2 == 0 {
            let [depth, ..] = next().rem_euclid(6).to_le_bytes();
            raw[0] = depth;
        }
        if i % 3 == 0 {
            raw[5..9].fill(0);
        }
        if i % 5 == 0 {
            raw[13..17].fill(0);
        }
        let id = Identifier::from_bytes(&raw);
        if let Some(p) = classify(&id) {
            known += 1;
            assert_eq!(p.to_identifier(), id);
        }
    }
    assert!(known > 1000, "{known}");
}

/// Real bulletproofs: an output built on a path of each class rewinds under
/// the owner's seed to exactly that path and amount, and under no other seed.
#[test]
fn real_range_proofs_rewind_to_their_path() -> TestResult {
    let owner = ExtKeychain::from_seed(&[0x11; 32], true).checked()?;
    let stranger = ExtKeychain::from_seed(&[0x22; 32], true).checked()?;
    let builder = ProofBuilder::new(&owner);
    let mut paths = vec![
        KeyPath::Legacy {
            account: 0,
            index: 0,
        },
        KeyPath::Legacy {
            account: 3,
            index: 0xffff_ffff,
        },
        KeyPath::Branch {
            account: 0,
            branch: 0,
            index: 0,
        },
        KeyPath::Branch {
            account: 0,
            branch: 0xffff_ffff,
            index: 0xffff_ffff,
        },
        KeyPath::Branch {
            account: 1,
            branch: 0x8000_0000,
            index: 7,
        },
        KeyPath::Branch {
            account: 0x7fff_ffff,
            branch: 0x1234_5678,
            index: 0x7fff_ffff,
        },
        KeyPath::stateless(0, 0, 0, 0).checked()?,
        KeyPath::stateless(0, (1 << 27) - 1, 0x7fff_ffff, 0x7fff_ffff).checked()?,
        KeyPath::stateless(9, 12345, 678, 9).checked()?,
    ];
    for _ in 0..3 {
        paths.push(KeyPath::stateless_random(0).checked()?);
    }
    let mut state = BranchState::default();
    let _ = &mut state;
    for (n, path) in paths.iter().enumerate() {
        let amount = 1_000_000_007u64 + n as u64;
        let key_id = path.to_identifier();
        let commit = owner
            .commit(amount, &key_id, SwitchCommitmentType::Regular)
            .checked()?;
        let rp = proof::create(
            &owner,
            &builder,
            amount,
            &key_id,
            SwitchCommitmentType::Regular,
            commit,
            None,
        )
        .checked()?;
        proof::verify(owner.secp(), commit, rp, None).checked()?;

        let found = rewind(&owner, commit, rp)
            .checked()?
            .ok_or_else(|| TestFailure::new(format_args!("{path:?} not found")))?;
        assert_eq!(found.amount, amount, "{path:?}");
        assert_eq!(found.key_id, key_id, "{path:?}");
        assert_eq!(found.path, Some(*path), "{path:?}");

        assert_eq!(
            rewind(&stranger, commit, rp).checked()?,
            None,
            "{path:?} found by another seed"
        );

        // the proof of one output does not claim another commitment
        let other = owner
            .commit(amount + 1, &key_id, SwitchCommitmentType::Regular)
            .checked()?;
        assert_eq!(rewind(&owner, other, rp).checked()?, None, "{path:?}");
    }

    // an output on a path of no known class is still ours, with no class
    let odd = ExtKeychain::derive_key_id(4, 0, 5, 6, 7);
    let commit = owner
        .commit(5, &odd, SwitchCommitmentType::Regular)
        .checked()?;
    let rp = proof::create(
        &owner,
        &builder,
        5,
        &odd,
        SwitchCommitmentType::Regular,
        commit,
        None,
    )
    .checked()?;
    let found = rewind(&owner, commit, rp).checked()?.checked()?;
    assert_eq!((found.amount, found.path), (5, None));
    Ok(())
}

/// A snapshot that breaks the ledger's rules is refused, not repaired.
#[test]
fn inconsistent_snapshot_is_refused() -> TestResult {
    for bad in [
        &[][..],
        &[1, 0, 0, 0][..],
        &[2, 0, 0, 0, 5, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0][..],
        &[0xff; 8][..],
        &[0, 0, 0, 0, 0, 0, 0, 0, 0][..],
    ] {
        assert!(BranchState::decode(bad).is_err(), "{bad:?}");
    }
    let ok = BranchState::decode(&[0, 0, 0, 0, 0, 0, 0, 0]).checked()?;
    assert_eq!(BranchState::decode(&ok.encode()).checked()?, ok);
    Ok(())
}

/// Audit item 2: the node `m/a/0/B` is both the parent of branch `B` and the
/// legacy key with index `B`. A standard path is not handed out while its
/// counter is unknown (case 1), and never at an index equal to an open
/// branch (case 2).
#[test]
fn legacy_paths_are_never_issued_and_never_shadow_a_branch() -> TestResult {
    let mut st = BranchState::default();
    let branch = st.fresh_branch().checked()?;
    assert!(st.clone().note_issued(branch, 0).is_err(), "no branch is open yet");
    st.note_branch(branch).checked()?;
    st.note_issued(branch, 0).checked()?;
    // K7: a journal hands out the next index of the current branch only
    for (other, index) in [(branch, 0), (branch, 2), (branch ^ 1, 1)] {
        assert!(st.clone().note_issued(other, index).is_err(), "{other} {index}");
    }
    assert!(st.clone().note_branch(branch).is_err(), "a branch is opened once");
    // a new branch is never drawn in the range of sequential legacy indices
    assert!(branch >= LEGACY_RESERVED);
    for _ in 0..2000 {
        assert!(st.fresh_branch().checked()? >= LEGACY_RESERVED);
    }
    // case 1: without a known counter a legacy path is refused whatever its index
    assert_eq!(st.legacy_next(), None);
    for index in [0, 1, LEGACY_RESERVED - 1, branch, u32::MAX] {
        assert_eq!(
            st.check_issue(0, &KeyPath::Legacy { account: 0, index }),
            Err(IssueRefused::CounterUnknown)
        );
    }
    // case 2: the rule a legacy index would have to pass
    assert_eq!(st.check_legacy_index(branch), Err(IssueRefused::LegacyIsBranchParent));
    assert_eq!(st.check_legacy_index(0), Ok(()));
    // only the next path of the current branch may be handed out
    let (b, i) = st.peek().checked()?;
    assert_eq!(i, 1);
    assert_eq!(st.check_issue(0, &KeyPath::Branch { account: 0, branch: b, index: i }), Ok(()));
    assert_eq!(
        st.check_issue(0, &KeyPath::Branch { account: 0, branch: b, index: 0 }),
        Err(IssueRefused::NotNext)
    );
    assert_eq!(
        st.check_issue(0, &KeyPath::Branch { account: 0, branch: b.wrapping_add(1), index: i }),
        Err(IssueRefused::NotNext)
    );
    assert_eq!(
        st.check_issue(1, &KeyPath::Branch { account: 0, branch: b, index: i }),
        Err(IssueRefused::OtherAccount)
    );
    assert_eq!(st.check_issue(0, &KeyPath::stateless_random(0).checked()?), Ok(()));
    // The shared node is a parent key, not an output key: the legacy output
    // at index B and the branch outputs under B never share a commitment.
    let k = ExtKeychain::from_seed(&[1; 32], true).checked()?;
    let legacy = KeyPath::Legacy { account: 0, index: b }.to_identifier();
    let legacy_commit = k.commit(7, &legacy, SwitchCommitmentType::Regular).checked()?;
    for index in [0, 1, 2] {
        let id = KeyPath::Branch { account: 0, branch: b, index }.to_identifier();
        assert_ne!(k.commit(7, &id, SwitchCommitmentType::Regular).checked()?, legacy_commit);
    }
    Ok(())
}

/// Audit item 5: with a failing or stuck generator both kinds of new path
/// are refused with an RNG error. There is no fallback path and no counter.
#[test]
fn a_failing_generator_is_refused_without_a_fallback() -> TestResult {
    // stateless paths
    assert_eq!(KeyPath::stateless_with(0, |_| Err(RngError)), Err(RngError));
    let all_ones = KeyPath::stateless_with(0, |b| {
        b.fill(0xff);
        Ok(())
    })
    .checked()?;
    assert_eq!(all_ones, KeyPath::stateless(0, (1 << 27) - 1, 0x7fff_ffff, 0x7fff_ffff).checked()?);

    // branches: a generator that fails
    let mut st = BranchState::default();
    assert!(matches!(st.fresh_branch_with(&[], |_| Err(LedgerError::Rng)), Err(LedgerError::Rng)));
    // a generator stuck on a branch this journal already opened
    let open = 0x1234_5678u32;
    st.note_branch(open).checked()?;
    let stuck = |v: u32| move |b: &mut [u8; 4]| {
        *b = v.to_le_bytes();
        Ok::<(), LedgerError>(())
    };
    assert!(matches!(st.fresh_branch_with(&[], stuck(open)), Err(LedgerError::Rng)));
    // stuck in the range of legacy indices
    assert!(matches!(st.fresh_branch_with(&[], stuck(7)), Err(LedgerError::Rng)));
    // stuck on a branch seen on the chain
    let seen = 0x2000_0000u32;
    assert!(matches!(st.fresh_branch_with(&[seen], stuck(seen)), Err(LedgerError::Rng)));
    // the same value, not taken, is accepted as drawn
    assert_eq!(st.fresh_branch_with(&[], stuck(seen)).checked()?, seen);
    // a value that cannot be used first, a good one next: the good one, not a counter
    let fresh = seen + 1;
    let mut draws = [7u32, open, seen, fresh].into_iter();
    let next = st
        .fresh_branch_with(&[seen], |b| {
            *b = draws.next().ok_or(LedgerError::Rng)?.to_le_bytes();
            Ok(())
        })
        .checked()?;
    assert_eq!(next, fresh);
    Ok(())
}

/// Audit item 7: the branch budget and the hard stop, 31-bit branches, and
/// the moment the budget counts as exceeded.
#[test]
fn branch_budget_and_width() -> TestResult {
    assert_eq!(BRANCH_BUDGET, 100);
    assert_eq!(MAX_BRANCHES, 4096);
    assert_eq!(BRANCH_MASK, 0x7fff_ffff);
    let mut st = BranchState::default();
    for _ in 0..BRANCH_BUDGET {
        let b = st.fresh_branch().checked()?;
        // a non-hardened component, outside the legacy range
        assert!((LEGACY_RESERVED..=BRANCH_MASK).contains(&b));
        st.note_branch(b).checked()?;
    }
    assert!(!st.budget_exceeded(), "100 branches are within the budget");
    let b = st.fresh_branch().checked()?;
    st.note_branch(b).checked()?;
    assert!(st.budget_exceeded(), "the 101st branch exceeds it");
    // a branch drawn by an earlier version with bit 31 set is still taken
    st.note_branch(0x8000_1234).checked()?;
    // the hard stop
    let mut full = BranchState::default();
    for b in 0..MAX_BRANCHES {
        full.note_branch(u32::try_from(b).checked()?.wrapping_add(LEGACY_RESERVED)).checked()?;
    }
    assert!(matches!(full.fresh_branch(), Err(LedgerError::TooManyBranches)));
    assert!(full.note_branch(1).is_err());
    Ok(())
}

// ----- standard paths `m/a/0/n` (move to the keys of grin-wallet, step 1) ---

/// The counter stops below the parents of branches, and an index equal to a
/// branch this journal opened is never handed out.
#[test]
fn standard_counter_ceiling_and_branch_parents() -> TestResult {
    assert_eq!(legacy_after_search(None), LEGACY_MARGIN);
    assert_eq!(legacy_after_search(Some(0)), LEGACY_MARGIN + 1);
    assert_eq!(legacy_after_search(Some(41)), 42 + LEGACY_MARGIN);
    assert_eq!(legacy_after_search(Some(LEGACY_RESERVED - LEGACY_MARGIN)), LEGACY_RESERVED);
    assert_eq!(legacy_after_search(Some(u32::MAX)), LEGACY_RESERVED);

    let mut top = BranchState::default();
    top.note_branch(LEGACY_RESERVED + 1).checked()?;
    top.legacy_raise(LEGACY_RESERVED - 1).checked()?;
    top.note_legacy_issued(LEGACY_RESERVED - 1).checked()?;
    assert_eq!(top.legacy_next(), Some(LEGACY_RESERVED));
    assert_eq!(top.peek_legacy(), None);
    assert!(top.clone().note_legacy_issued(LEGACY_RESERVED).is_err());
    assert_eq!(
        top.check_issue(0, &KeyPath::Legacy { account: 0, index: LEGACY_RESERVED }),
        Err(IssueRefused::LegacyExhausted)
    );
    assert!(matches!(top.legacy_raise(LEGACY_RESERVED + 1), Err(LedgerError::Corrupt)));
    assert_eq!(BranchState::decode(&top.encode()).checked()?.legacy_next(), Some(LEGACY_RESERVED));

    // a branch below the reserved range (none is drawn there; an older
    // journal is the only way): its parent index is skipped, never issued
    let mut st = BranchState::default();
    st.note_branch(5).checked()?;
    st.legacy_raise(5).checked()?;
    assert_eq!(
        st.check_issue(0, &KeyPath::Legacy { account: 0, index: 5 }),
        Err(IssueRefused::LegacyIsBranchParent)
    );
    assert_eq!(st.peek_legacy(), Some(6));
    assert!(st.note_legacy_issued(5).is_err());
    assert!(st.note_legacy_issued(7).is_err(), "only the next index is recorded");
    st.note_legacy_issued(6).checked()?;
    assert_eq!(st.legacy_next(), Some(7));
    Ok(())
}

/// The counter is written in the snapshot only once it is known: a state of
/// an earlier version keeps its bytes. Bad tails are refused.
#[test]
fn standard_counter_in_the_snapshot() -> TestResult {
    let mut st = BranchState::default();
    st.note_branch(LEGACY_RESERVED + 7).checked()?;
    st.note_issued(LEGACY_RESERVED + 7, 0).checked()?;
    let old = st.encode();
    assert_eq!(old.len(), 12, "unknown counter: the format of 0.5.2B");
    assert_eq!(BranchState::decode(&old).checked()?, st);
    st.legacy_raise(1234).checked()?;
    let new = st.encode();
    assert_eq!(new.len(), 16);
    assert_eq!(new.get(..12), Some(&old[..]));
    assert_eq!(BranchState::decode(&new).checked()?, st);
    let mut bad = new.clone();
    bad.push(0);
    assert!(BranchState::decode(&bad).is_err(), "trailing byte");
    let mut bad = old.clone();
    bad.extend_from_slice(&(LEGACY_RESERVED + 1).to_le_bytes());
    assert!(BranchState::decode(&bad).is_err(), "counter above the ceiling");
    let mut bad = old.clone();
    bad.extend_from_slice(&[1, 0]);
    assert!(BranchState::decode(&bad).is_err(), "short counter");
    Ok(())
}

/// Drawn standard keys are what grin-wallet takes for keys of the account:
/// depth 3 under `m/a/0`, not hardened, with room above for its own counter.
/// Replies without a record have a range of their own.
#[test]
fn drawn_standard_keys_are_keys_of_the_main_account() -> TestResult {
    let mut unrecorded = AutomaticKeys::default();
    unrecorded.take(unrecorded.draw().map_err(|e| format!("{e:?}")).checked()?);
    for automatic in [false, true] {
        for _ in 0..500 {
            let path = if automatic { unrecorded.next(0).checked()? }
                else { KeyPath::standard_random(0).map_err(|e| format!("{e:?}")).checked()? };
            assert_eq!((path.is_automatic(), path.is_drawn()), (automatic, !automatic));
            let id = path.to_identifier();
            assert_eq!(classify(&id), Some(path));
            assert_eq!(id.parent_path().to_bip_32_string(), "m/0/0");
            let index = u32::from(id.to_path().last_path_index());
            assert!((0x1000_0000..0x7ff0_0000).contains(&index), "{index}");
        }
    }
    assert!(!KeyPath::Legacy { account: 0, index: 27_231_054 }.is_automatic(), "a key of another wallet");
    assert!(KeyPath::standard_with(0, |_| Err(fly_paycore_keys::path::RngError)).is_err());
    assert!(KeyPath::standard_with(0, |b| { *b = [0; 4]; Ok(()) }).is_err(), "never outside the range");
    Ok(())
}

/// However many replies are asked for, no number comes twice, across
/// reopenings too; a damaged record only forgets.
#[test]
fn keys_of_unrecorded_replies_never_repeat() -> TestResult {
    let mut record: Vec<u8> = vec![];
    let mut seen = std::collections::BTreeSet::new();
    for opening in 0..40 {
        let mut keys = AutomaticKeys::from_record(&record);
        assert!(keys.next(0).is_none(), "nothing before a block is in the record");
        for _ in 0..5_000 {
            let path = match keys.next(0) {
                Some(path) => path,
                None => {
                    let block = keys.draw().map_err(|e| format!("{e:?}")).checked()?;
                    record.extend_from_slice(&block.entry());
                    keys.take(block);
                    keys.next(0).checked()?
                }
            };
            assert!(path.is_automatic(), "{path:?}");
            assert!(seen.insert(path), "opening {opening}: {path:?} came twice");
        }
    }
    assert_eq!(seen.len(), 200_000);
    assert_eq!(record.len(), 40 * 5 * 8);

    // the number after one that was given out is of another block
    let mut one = AutomaticKeys::default();
    one.take(one.draw().map_err(|e| format!("{e:?}")).checked()?);
    let block: std::collections::BTreeSet<_> = (0..1024).filter_map(|_| one.next(0)).collect();
    assert_eq!(block.len(), 1024);
    assert!(one.next(0).is_none());
    for path in &block {
        let KeyPath::Legacy { index, .. } = path else { return Err(format!("{path:?}")).checked() };
        assert!(!block.contains(&KeyPath::Legacy { account: 0, index: index + 1 }));
    }

    // a copy of the wallet carries the blocks
    let taken = AutomaticKeys::from_record(&record).blocks();
    assert_eq!(taken.len(), 200);
    let copied = AutomaticKeys::record_of(&taken).checked()?;
    assert_eq!(AutomaticKeys::from_record(&copied).blocks(), taken);
    for bad in [vec![2, 1], vec![1, 1], vec![786_432]] { assert!(AutomaticKeys::record_of(&bad).is_none(), "{bad:?}"); }

    // a block in the record is not taken again, one in a damaged entry may be
    let first = |record: &[u8]| {
        let mut turn = 0;
        AutomaticKeys::from_record(record).draw_with(|b| { turn += 1; *b = [u8::from(turn > 1), 0, 0, 0]; Ok(()) })
            .map(|block| block.entry())
    };
    let zero = [0, 0, 0, 0, 255, 255, 255, 255];
    assert_eq!(first(&[]), Ok(zero));
    assert_eq!(first(&zero), Ok([1, 0, 0, 0, 254, 255, 255, 255]));
    assert_eq!(first(&[0, 0, 0, 0, 255, 255, 255, 0]), Ok(zero));
    assert_eq!(first(&zero[..7]), Ok(zero));
    assert!(AutomaticKeys::from_record(&zero).draw_with(|b| { *b = [0; 4]; Ok(()) }).is_err());
    Ok(())
}

/// A journal of an earlier version may hold a branch below the reserved
/// range. The standard counter steps over that index, the parent of the
/// branch, and goes on handing out the keys above it.
#[test]
fn standard_counter_steps_over_the_parent_of_an_old_branch() -> TestResult {
    let mut st = BranchState::default();
    st.note_branch(5).checked()?;
    st.note_branch(6).checked()?;
    st.legacy_raise(4).checked()?;
    assert_eq!(st.peek_legacy(), Some(4));
    st.note_legacy_issued(4).checked()?;
    // 5 and 6 are parents of branches: the next key is 7
    assert_eq!(st.peek_legacy(), Some(7));
    for index in [5, 6] {
        assert_eq!(
            st.check_issue(0, &KeyPath::Legacy { account: 0, index }),
            if index == 5 { Err(IssueRefused::LegacyIsBranchParent) } else { Err(IssueRefused::LegacyNotNext) }
        );
        assert!(st.clone().note_legacy_issued(index).is_err());
    }
    assert_eq!(st.check_issue(0, &KeyPath::Legacy { account: 0, index: 7 }), Ok(()));
    assert_eq!(st.check_issue(0, &KeyPath::Legacy { account: 0, index: 8 }), Err(IssueRefused::LegacyNotNext));
    st.note_legacy_issued(7).checked()?;
    assert_eq!(st.legacy_next(), Some(8));
    assert_eq!(st.peek_legacy(), Some(8));
    // the snapshot carries the counter as before
    assert_eq!(BranchState::decode(&st.encode()).checked()?, st);

    // a parent at the very end of the range leaves nothing to hand out
    let mut last = BranchState::default();
    last.note_branch(LEGACY_RESERVED - 1).checked()?;
    last.legacy_raise(LEGACY_RESERVED - 1).checked()?;
    assert_eq!(last.peek_legacy(), None);
    assert_eq!(
        last.check_issue(0, &KeyPath::Legacy { account: 0, index: LEGACY_RESERVED - 1 }),
        Err(IssueRefused::LegacyIsBranchParent)
    );
    Ok(())
}
