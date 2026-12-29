//! A proof of work of the second era whose edges lead into a loop. The verifier
//! follows the edges until it is back at the first one; in a loop without that
//! edge it never is, and one header from a stranger would stop the program.
use blake2::blake2b::blake2b;
use fly_chain_headers::Net;
use grin_core::global;
use grin_core::pow::{new_cuckarood_ctx, PoWContext, Proof};
use std::sync::mpsc;
use std::time::Duration;

#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

/// A graph of 64 edges on 32 nodes a side: small enough to search at once.
const EDGE_BITS: u8 = 6;
const EDGES: u64 = 1 << EDGE_BITS;
const NODE_MASK: u64 = (1 << (EDGE_BITS - 1)) - 1;

#[derive(Clone, Copy)]
struct Edge {
    nonce: u64,
    u: u64,
    v: u64,
}

fn sip_round(state: &mut [u64; 4]) {
    let [a, b, c, d] = state;
    *a = a.wrapping_add(*b);
    *c = c.wrapping_add(*d);
    *b = b.rotate_left(13) ^ *a;
    *d = d.rotate_left(16) ^ *c;
    *a = a.rotate_left(32);
    *c = c.wrapping_add(*b);
    *a = a.wrapping_add(*d);
    // the rotation by 25 is what Cuckarood changed
    *b = b.rotate_left(17) ^ *c;
    *d = d.rotate_left(25) ^ *a;
    *c = c.rotate_left(32);
}

/// The edges the verifier will see for this header. Its own function for them is
/// private; a mistake here shows as another refusal than the one expected below.
fn edges(header: &[u8]) -> TestResult<Vec<Edge>> {
    let digest = blake2b(32, &[], header);
    let (words, _) = digest.as_bytes().as_chunks::<8>();
    let mut state: [u64; 4] = words.iter().map(|w| u64::from_le_bytes(*w)).collect::<Vec<_>>().try_into().checked()?;
    let mut hashes = Vec::new();
    // all the edges are one block of the hash: each continues from the one before
    for nonce in 0..EDGES {
        let [_, _, _, d] = &mut state;
        *d ^= nonce;
        sip_round(&mut state);
        sip_round(&mut state);
        let [a, _, c, _] = &mut state;
        *a ^= nonce;
        *c ^= 0xff;
        for _ in 0..4 {
            sip_round(&mut state);
        }
        hashes.push(state.iter().fold(0u64, |all, word| all ^ word));
    }
    let last = *hashes.last().checked()?;
    Ok((0..EDGES)
        .zip(hashes)
        .map(|(nonce, hash)| {
            let edge = if nonce == EDGES - 1 { hash } else { hash ^ last };
            Edge { nonce, u: edge & NODE_MASK, v: (edge >> 32) & NODE_MASK }
        })
        .collect())
}

/// Eight edges, four even and four odd. An even and an odd one join the same two
/// nodes: that is the loop. The first even edge leads into it and is not part of
/// it. The other five make the ends add up to zero, which is checked before the walk.
fn edges_into_a_loop(all: &[Edge]) -> Option<Vec<u64>> {
    let (even, odd): (Vec<Edge>, Vec<Edge>) = all.iter().copied().partition(|e: &Edge| e.nonce % 2 == 0);
    for back in &odd {
        for there in even.iter().filter(|e| (e.u, e.v) == (back.u, back.v)) {
            for first in even.iter().filter(|e| e.nonce < there.nonce && e.u == back.u && e.v != back.v) {
                // no third edge at the nodes of the loop: that would be a branch
                let evens: Vec<_> = even.iter().copied().filter(|e| e.nonce > first.nonce && e.nonce != there.nonce && e.v != back.v).collect();
                let odds: Vec<_> = odd.iter().copied().filter(|e| e.u != back.u).collect();
                for (i, a) in evens.iter().enumerate() {
                    for b in evens.iter().skip(i + 1) {
                        for (j, c) in odds.iter().enumerate() {
                            for (k, d) in odds.iter().enumerate().skip(j + 1) {
                                for e in odds.iter().skip(k + 1) {
                                    let set = [first, there, back, a, b, c, d, e];
                                    if set.iter().fold((0u64, 0u64), |sum, x| (sum.0 ^ x.u, sum.1 ^ x.v)) == (0, 0) {
                                        return Some(set.iter().map(|x| x.nonce).collect());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

#[test]
fn a_walk_that_enters_a_loop_without_the_first_edge_ends_in_an_error() -> TestResult {
    let mut found = None;
    for tag in 0..32u8 {
        if let Some(nonces) = edges_into_a_loop(&edges(&[tag])?) {
            found = Some((vec![tag], nonces));
            break;
        }
    }
    let (header, nonces) = found.checked()?;
    // On a thread of its own: a walk without an end must fail the test, not hold it.
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        // the network of automated tests has proofs of eight edges
        Net::Automated.enter();
        let answer = new_cuckarood_ctx(EDGE_BITS, global::proofsize()).and_then(|mut graph| {
            graph.set_header_nonce(header, None, false)?;
            graph.verify(&Proof::new(nonces))
        });
        let _ = tell.send(answer.map_err(|why| why.to_string()));
    });
    let answer = told.recv_timeout(Duration::from_secs(10)).checked()?;
    // this refusal comes only from the walk, so the loop was really entered
    assert_eq!(answer, Err("Verification Error: cycle does not close".to_string()));
    Ok(())
}
