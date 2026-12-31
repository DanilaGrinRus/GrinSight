//! Regression vectors for streaming verification, including the first WTEMA
//! blocks where both predecessors still belong to an older consensus era.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use fly_chain_headers::genesis::{GenesisError, GenesisVerifier};
use fly_chain_headers::{hash_bytes, read_header, rules::Reject, Net};
use grin_core::core::BlockHeader;

#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

fn main_headers() -> impl Iterator<Item = BlockHeader> {
    Net::Main.enter();
    let mut input: &[u8] = include_bytes!("mainnet/first-4100-headers.bin");
    std::iter::from_fn(move || {
        if input.is_empty() {
            return None;
        }
        let n = u16::from_be_bytes([input[0], input[1]]) as usize;
        let header = read_header(&input[2..2 + n]).unwrap();
        input = &input[2 + n..];
        Some(header)
    })
}

#[test]
fn mainnet_first_4100_from_exact_genesis() {
    let mut chain = GenesisVerifier::new(Net::Main).unwrap();
    let mut raw = main_headers();
    chain.check_genesis(&raw.next().unwrap()).unwrap();
    for h in raw {
        chain.push(&h, 2_000_000_000).unwrap();
    }
    assert_eq!(chain.tip().height, 4099);
    assert_eq!(chain.peaks().leaves(), 4100);
    assert!(
        chain.record(0).is_none(),
        "the checkpoint reader needs post-HF4 context"
    );
}

#[test]
fn resumes_mainnet_dma_with_real_pre_hf4_headers() -> TestResult {
    let mut chain = GenesisVerifier::new(Net::Main).checked()?;
    let mut real = main_headers().skip(1);
    for header in real.by_ref().take(128) {
        chain.push(&header, 2_000_000_000).checked()?;
    }
    let peaks = chain.peaks().clone();
    let work = chain.tip().total_difficulty().to_num();
    let window: Vec<_> = real.by_ref().take(61).collect();
    assert_eq!(window.len(), 61);
    for header in &window {
        chain.push(header, 2_000_000_000).checked()?;
    }
    let mut resumed = GenesisVerifier::resume_local(Net::Main, &window, peaks, Some(work)).checked()?;
    for header in real.take(64) {
        chain.push(&header, 2_000_000_000).checked()?;
        resumed.push(&header, 2_000_000_000).checked()?;
        assert_eq!(resumed.tip(), chain.tip());
        assert_eq!(resumed.peaks(), chain.peaks());
    }
    Ok(())
}

#[test]
fn network_and_full_genesis_are_pinned() {
    let main = GenesisVerifier::new(Net::Main).unwrap();
    let other = GenesisVerifier::new(Net::Test).unwrap();
    other.check_genesis(other.tip()).unwrap();
    assert_eq!(
        other.check_genesis(main.tip()),
        Err(GenesisError::WrongGenesis)
    );
    let mut changed = main.tip().clone();
    changed.output_mmr_size += 1;
    assert_eq!(hash_bytes(&changed), hash_bytes(main.tip()));
    assert_eq!(
        main.check_genesis(&changed),
        Err(GenesisError::WrongGenesis)
    );
}

#[test]
fn failures_leave_the_entire_verified_prefix_usable() {
    let mut chain = GenesisVerifier::new(Net::Main).unwrap();
    let mut raw = main_headers();
    let first = raw.nth(1).unwrap();
    assert_eq!(chain.push(&first, 0), Err(GenesisError::Future));
    let mut bad = first.clone();
    bad.version.0 += 1;
    assert_eq!(
        chain.push(&bad, 2_000_000_000),
        Err(GenesisError::Header(Reject::Version))
    );
    bad = first.clone();
    bad.prev_root = grin_core::core::hash::ZERO_HASH;
    assert_eq!(
        chain.push(&bad, 2_000_000_000),
        Err(GenesisError::Header(Reject::Root))
    );
    bad = first.clone();
    bad.pow.nonce ^= 1;
    assert_eq!(
        chain.push(&bad, 2_000_000_000),
        Err(GenesisError::Header(Reject::Pow))
    );
    assert_eq!(chain.tip().height, 0);
    assert_eq!(chain.peaks().leaves(), 1);
    chain.push(&first, 2_000_000_000).unwrap();
    chain.push(&raw.next().unwrap(), 2_000_000_000).unwrap();
}

#[test]
fn prechecked_batch_rejects_first_bad_pow_and_keeps_the_same_prefix() -> TestResult {
    const CLOCK: u64 = 2_000_000_000;
    let mut input: Vec<_> = main_headers().skip(1).take(512).collect();
    input.get_mut(73).checked()?.pow.nonce ^= 1;
    input.get_mut(100).checked()?.version.0 = 0;
    let mut sequential = GenesisVerifier::new(Net::Main).checked()?;
    let mut batched = sequential.clone();
    let checks = batched.precheck(&input);

    for checked in &checks {
        let header = checked.header();
        let direct = sequential.push(header, CLOCK);
        assert_eq!(batched.push_checked(checked, CLOCK), direct);
        assert_eq!(batched.tip(), sequential.tip());
        assert_eq!(batched.peaks(), sequential.peaks());
        if direct.is_err() {
            assert_eq!(direct, Err(GenesisError::Header(Reject::Pow)));
            assert_eq!(batched.tip().height, 73);
            return Ok(());
        }
    }
    Err("the corrupt header did not stop the batch".into())
}

#[test]
fn bad_stateless_check_does_not_mask_an_earlier_rule() -> TestResult {
    const CLOCK: u64 = 2_000_000_000;
    let origin = GenesisVerifier::new(Net::Main).checked()?;
    let mut bad_pow = main_headers().nth(1).checked()?;
    bad_pow.pow.nonce ^= 1;
    let mut bad_height = bad_pow.clone();
    bad_height.height = 27;
    let mut bad_link = bad_pow.clone();
    bad_link.prev_hash = grin_core::core::hash::ZERO_HASH;
    let mut bad_root = bad_pow.clone();
    bad_root.prev_root = grin_core::core::hash::ZERO_HASH;
    let mut bad_version = bad_pow.clone();
    bad_version.version.0 = 0;
    let mut bad_edge_bits = bad_pow.clone();
    bad_edge_bits.pow.proof.edge_bits = 0;

    for (header, clock, expected) in [
        (bad_height, CLOCK, GenesisError::Header(Reject::Height)),
        (bad_link, CLOCK, GenesisError::Header(Reject::Link)),
        (bad_root, CLOCK, GenesisError::Header(Reject::Root)),
        (bad_pow, 0, GenesisError::Future),
        (bad_version, CLOCK, GenesisError::Header(Reject::Version)),
        (bad_edge_bits, CLOCK, GenesisError::Header(Reject::EdgeBits)),
    ] {
        let mut sequential = origin.clone();
        let mut batched = origin.clone();
        let input = std::slice::from_ref(&header);
        let checks = batched.precheck(input);
        assert_eq!(sequential.push(&header, clock), Err(expected));
        assert_eq!(batched.push_checked(checks.first().checked()?, clock), Err(expected));
        assert_eq!(batched.tip(), origin.tip());
        assert_eq!(batched.peaks(), origin.peaks());
    }
    Ok(())
}

#[test]
#[ignore = "opt-in local timing on original Mainnet headers"]
fn compare_genesis_precheck_on_4100_headers() -> TestResult {
    use std::time::{Duration, Instant};
    const ROUNDS: usize = 40;
    const CLOCK: u64 = 2_000_000_000;
    let input: Vec<_> = main_headers().collect();
    let rest = input.get(1..).checked()?;
    assert_eq!(input.len(), 4_100);
    let mut elapsed = [Duration::ZERO; 2];

    for round in 0..ROUNDS {
        // Alternate the order to reduce thermal and scheduler bias.
        for batched in [round.is_multiple_of(2), !round.is_multiple_of(2)] {
            let start = Instant::now();
            let mut verified = GenesisVerifier::new(Net::Main).checked()?;
            verified.check_genesis(input.first().checked()?).checked()?;
            for chunk in rest.chunks(512) {
                if batched {
                    for checked in verified.precheck(chunk) {
                        verified.push_checked(&checked, CLOCK).checked()?;
                    }
                } else {
                    for header in chunk {
                        verified.push(header, CLOCK).checked()?;
                    }
                }
            }
            let duration = start.elapsed();
            assert_eq!(verified.tip(), input.last().checked()?);
            assert_eq!(verified.peaks().leaves(), 4_100);
            let total = elapsed.get_mut(usize::from(batched)).checked()?;
            *total = total.checked_add(duration).checked()?;
        }
    }
    println!(
        "4100 headers × {ROUNDS}, batch 512, available CPUs {}: sequential {} ms, precheck {} ms",
        std::thread::available_parallelism().map_or(1, |cores| cores.get()),
        elapsed.first().checked()?.as_millis(),
        elapsed.get(1).checked()?.as_millis(),
    );
    Ok(())
}

// Mine real low-cost proofs on Grin's automated-test network. Build the
// reference difficulty iterator from *all* preceding headers, independently
// of the verifier's bounded window.
#[cfg(feature = "testkit")]
mod fork {
    use super::*;
    use fly_chain_headers::checkpoint;
    use grin_core::{
        consensus::{self, HeaderDifficultyInfo},
        core::{hash::Hashed, pmmr},
        global,
        pow::{self, Difficulty},
    };

    fn next(
        chain: &[BlockHeader],
        peaks: &fly_chain_headers::peaks::Peaks,
        extra: u64,
    ) -> BlockHeader {
        let prev = chain.last().unwrap();
        let mut h = BlockHeader::default();
        h.height = prev.height + 1;
        h.version = consensus::header_version(h.height);
        h.prev_hash = prev.hash();
        h.prev_root = peaks.root();
        h.timestamp = prev.timestamp + chrono::Duration::seconds(60);
        h.output_mmr_size = pmmr::insertion_to_pmmr_index(prev.output_mmr_count() + 1);
        h.kernel_mmr_size = pmmr::insertion_to_pmmr_index(prev.kernel_mmr_count() + 1);
        let iter = chain.iter().enumerate().rev().map(|(i, header)| {
            let before = i
                .checked_sub(1)
                .map_or(0, |at| chain[at].total_difficulty().to_num());
            HeaderDifficultyInfo::new(
                None,
                header.timestamp.timestamp() as u64,
                Difficulty::from_num(header.total_difficulty().to_num() - before),
                header.pow.secondary_scaling,
                header.pow.is_secondary(),
            )
        });
        let next = consensus::next_difficulty(h.height, iter);
        let work = Difficulty::from_num(next.difficulty.to_num() + extra);
        h.pow.secondary_scaling = next.secondary_scaling;
        h.pow.total_difficulty = prev.total_difficulty() + work;
        pow::pow_size(&mut h, work, global::proofsize(), global::min_edge_bits()).unwrap();
        h
    }

    #[test]
    fn all_eras_including_first_two_hf4_steps_and_checkpoint_round_trip() {
        let mut verify = GenesisVerifier::new(Net::Automated).unwrap();
        let mut history = vec![verify.tip().clone()];
        for height in 1..=18 {
            if matches!(height, 11..=13) {
                // Valid proof, incorrect target. Check both sides of the fork.
                let wrong = next(&history, verify.peaks(), 1);
                assert_eq!(
                    verify.push(&wrong, 2_000_000_000),
                    Err(GenesisError::Header(Reject::Difficulty))
                );
            }
            let h = next(&history, verify.peaks(), 0);
            verify.push(&h, 2_000_000_000).unwrap();
            history.push(h);
        }
        assert_eq!(history[11].version.0, 4);
        assert_eq!(history[12].version.0, 5);
        let record = verify.record(2_000_000_000).unwrap();
        let start = checkpoint::check(&record, Net::Automated).unwrap();
        assert_eq!(start.hash(), hash_bytes(verify.tip()));
        assert_eq!(start.peaks, *verify.peaks());
    }

    #[test]
    fn prechecked_eras_keep_daa_failures_and_exact_checkpoint() -> TestResult {
        const CLOCK: u64 = 2_000_000_000;
        let mut sequential = GenesisVerifier::new(Net::Automated).checked()?;
        let mut batched = sequential.clone();
        let mut history = vec![sequential.tip().clone()];
        for height in 1..=18 {
            if matches!(height, 11..=13) {
                let bad = next(&history, sequential.peaks(), 1);
                let input = vec![bad; 128];
                let checks = batched.precheck(&input);
                let checked = checks.first().checked()?;
                let expected = Err(GenesisError::Header(Reject::Difficulty));
                assert_eq!(sequential.push(checked.header(), CLOCK), expected);
                assert_eq!(batched.push_checked(checked, CLOCK), expected);
            }
            let h = next(&history, sequential.peaks(), 0);
            let input = vec![h.clone(); 128];
            // Worker threads also enter the correct network independently.
            Net::Main.enter();
            let checks = batched.precheck(&input);
            batched.push_checked(checks.first().checked()?, CLOCK).checked()?;
            sequential.push(&h, CLOCK).checked()?;
            assert_eq!(batched.tip(), sequential.tip());
            assert_eq!(batched.peaks(), sequential.peaks());
            history.push(h);
        }
        assert_eq!(batched.record(CLOCK).checked()?, sequential.record(CLOCK).checked()?);
        Ok(())
    }

    #[test]
    fn prechecked_linked_rules_keep_rejects_with_a_valid_pow() -> TestResult {
        const CLOCK: u64 = 2_000_000_000;
        let mut origin = GenesisVerifier::new(Net::Automated).checked()?;
        let mut history = vec![origin.tip().clone()];
        for _ in 0..12 {
            let header = next(&history, origin.peaks(), 0);
            origin.push(&header, CLOCK).checked()?;
            history.push(header);
        }
        let child = next(&history, origin.peaks(), 0);
        let (prev, mut fields) = (origin.tip(), Vec::new());
        let mut time = child.clone();
        time.timestamp = prev.timestamp;
        fields.push((time, Reject::Time));
        let mut sizes = child.clone();
        sizes.output_mmr_size = prev.output_mmr_size;
        fields.push((sizes, Reject::Sizes));
        let mut weight = child.clone();
        let extra = global::max_block_weight()
            .checked_div(consensus::OUTPUT_WEIGHT)
            .and_then(|value| value.checked_add(1))
            .checked()?;
        weight.output_mmr_size = pmmr::insertion_to_pmmr_index(
            prev.output_mmr_count().checked_add(extra).checked()?,
        );
        fields.push((weight, Reject::Weight));
        let mut work = child;
        work.pow.total_difficulty = prev.total_difficulty();
        fields.push((work, Reject::Work));

        for (mut header, expected) in fields {
            pow::pow_size(&mut header, Difficulty::from_num(1), global::proofsize(), global::min_edge_bits()).checked()?;
            pow::verify_size(&header).checked()?;
            let mut sequential = origin.clone();
            let mut batched = origin.clone();
            let checks = batched.precheck(std::slice::from_ref(&header));
            assert_eq!(sequential.push(&header, CLOCK), Err(GenesisError::Header(expected)));
            assert_eq!(batched.push_checked(checks.first().checked()?, CLOCK), Err(GenesisError::Header(expected)));
            assert_eq!(batched.tip(), origin.tip());
            assert_eq!(batched.peaks(), origin.peaks());
        }
        Ok(())
    }

    /// A sample whose fifth header was changed by `spoil` and mined again. All
    /// the later headers follow it by the rules, so nothing but the check of
    /// that one early header can refuse the sample.
    fn sample_over(spoil: impl Fn(&BlockHeader, &mut BlockHeader) -> TestResult) -> TestResult<Vec<BlockHeader>> {
        let origin = GenesisVerifier::new(Net::Automated).checked()?;
        let (mut run, mut peaks) = (vec![origin.tip().clone()], origin.peaks().clone());
        for height in 1..=7 {
            let mut header = next(&run, &peaks, 0);
            if height == 5 {
                spoil(run.last().checked()?, &mut header)?;
            }
            pow::verify_size(&header).checked()?;
            peaks.append(&header).checked()?;
            run.push(header);
        }
        Ok(run)
    }

    #[test]
    fn a_sample_with_an_early_header_outside_the_rules_of_its_era_is_refused() -> TestResult {
        use fly_chain_headers::proof::{verify_sample_run, Why};
        use grin_core::pow::PoWContext;
        assert_eq!(verify_sample_run(&sample_over(|_, _| Ok(()))?), Ok(()));

        // the header version of the era before
        let old = sample_over(|_, header| {
            header.version = consensus::header_version(1);
            pow::pow_size(header, Difficulty::from_num(100), global::proofsize(), global::min_edge_bits()).checked()
        })?;
        assert_eq!(verify_sample_run(&old), Err(Why::Header(Reject::Version)));

        // a real cycle, but in a graph smaller than the network allows
        let small = sample_over(|_, header| {
            let edge_bits = global::min_edge_bits().checked_sub(1).checked()?;
            for nonce in 0..10_000 {
                header.pow.nonce = nonce;
                let mut graph = global::create_pow_context::<u64>(header.height, edge_bits, global::proofsize(), 10).checked()?;
                graph.set_header_nonce(header.pre_pow(), None, true).checked()?;
                if let Some(cycle) = graph.find_cycles().ok().and_then(|found| found.into_iter().next()) {
                    header.pow.proof = cycle;
                    header.pow.proof.edge_bits = edge_bits;
                    return Ok(());
                }
            }
            Err("no cycle was found in the small graph".into())
        })?;
        assert_eq!(verify_sample_run(&small), Err(Why::Header(Reject::EdgeBits)));
        Ok(())
    }

    #[test]
    fn a_sample_with_an_early_header_that_claims_unpaid_work_is_refused() -> TestResult {
        use fly_chain_headers::proof::{verify_sample_run, Why};
        // More than the proof of work pays for. The headers after it take the
        // claim as given: without this check it would count as work done.
        const CLAIMED: u64 = 100;
        let run = sample_over(|prev, header| {
            header.pow.total_difficulty = prev.total_difficulty() + Difficulty::from_num(CLAIMED);
            for nonce in (0..1_000_000).step_by(1_000) {
                header.pow.nonce = nonce;
                pow::pow_size(header, Difficulty::from_num(1), global::proofsize(), global::min_edge_bits()).checked()?;
                if header.pow.to_difficulty(header.height).to_num() < CLAIMED {
                    return Ok(());
                }
            }
            Err("every proof of work paid for the claim".into())
        })?;
        assert_eq!(verify_sample_run(&run), Err(Why::Header(Reject::Work)));
        Ok(())
    }

    #[test]
    fn batch_never_bypasses_the_daa_arithmetic_guard() -> TestResult {
        const CLOCK: u64 = 2_000_000_000;
        let net = Net::Automated;
        let mut genuine = GenesisVerifier::new(net).checked()?;
        let mut history = vec![genuine.tip().clone()];
        for _ in 0..12 {
            let header = next(&history, genuine.peaks(), 0);
            genuine.push(&header, CLOCK).checked()?;
            history.push(header);
        }
        let mut child = next(&history, genuine.peaks(), 0);
        // Inject an out-of-range last DAA input into a synthetic local
        // resume fixture. Generating such work on a real chain is unnecessary.
        let previous = genuine.tip().total_difficulty().to_num();
        let prior = history.iter().rev().nth(1).checked()?.total_difficulty().to_num();
        let giant = u64::MAX.checked_div(consensus::WTEMA_HALF_LIFE)
            .and_then(|v| v.checked_add(1))
            .and_then(|v| v.checked_add(prior))
            .checked()?;
        history.last_mut().checked()?.pow.total_difficulty = Difficulty::from_num(giant);
        let mut sequential = GenesisVerifier::resume_local(
            net, &history, fly_chain_headers::peaks::Peaks::empty(), None,
        ).checked()?;
        let mut batched = sequential.clone();
        let added = child.total_difficulty().to_num().checked_sub(previous).checked()?;
        child.pow.total_difficulty = Difficulty::from_num(giant.checked_add(added).checked()?);
        child.prev_root = sequential.peaks().root();
        child.prev_hash = sequential.tip().hash();
        pow::pow_size(&mut child, Difficulty::from_num(added), global::proofsize(), global::min_edge_bits()).checked()?;
        let checks = batched.precheck(std::slice::from_ref(&child));
        let expected = Err(GenesisError::Header(Reject::Arithmetic));
        assert_eq!(sequential.push(&child, CLOCK), expected);
        assert_eq!(batched.push_checked(checks.first().checked()?, CLOCK), expected);
        assert_eq!(batched.tip(), sequential.tip());
        assert_eq!(batched.peaks(), sequential.peaks());
        Ok(())
    }
}

// Deterministic bounded fuzz corpus: serialized first successor and every
// one-bit change to it. Alternate encodings of the same decoded header are
// immaterial. Every genuinely altered header must leave the prefix untouched.
#[test]
fn single_bit_mutations_of_first_mainnet_successor_preserve_verified_state() {
    let mut chain = GenesisVerifier::new(Net::Main).unwrap();
    let first = main_headers().nth(1).unwrap();
    let mut bytes = fly_chain_headers::write_header(&first).unwrap();
    for index in 0..bytes.len() {
        for bit in 0..8 {
            bytes[index] ^= 1u8 << bit;
            if let Some(other) = read_header(&bytes) {
                if other != first {
                    assert!(
                        chain.push(&other, 2_000_000_000).is_err(),
                        "byte {index}, bit {bit}"
                    );
                }
            }
            bytes[index] ^= 1u8 << bit;
        }
    }
    assert_eq!(chain.tip().height, 0);
    chain.push(&first, 2_000_000_000).unwrap();
}
