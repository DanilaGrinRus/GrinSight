//! Synthetic archive handoff shared by the producer and consumer tests.
//! The header hash belongs to a dummy PoW, there is no assertion of mined work.
//! Build the expected wire bytes independently of the chain-pipe functions.
use grin_core::core::{hash::Hashed, BlockHeader};
use grin_core::global::{self, ChainTypes};

pub const HEIGHT: u64 = 4_146_480;
pub const OUTPUTS: [(u64, bool, &[u8; 708]); 3] = [
    (0, false, include_bytes!("../v1/legacy.bin")),
    (1, true, include_bytes!("../v1/reward.bin")),
    (3, false, include_bytes!("../v1/other.bin")),
];

pub fn frame() -> Vec<u8> {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0u64.to_le_bytes()); // piece
    bytes.extend_from_slice(&HEIGHT.to_le_bytes());
    bytes.extend_from_slice(BlockHeader::default().hash().as_bytes());
    bytes.extend_from_slice(&HEIGHT.to_le_bytes()); // coverage
    bytes.extend_from_slice(&1u64.to_le_bytes()); // pieces
    bytes.extend_from_slice(&[0, 0]); // last piece, proofs included
    bytes.extend_from_slice(&3u32.to_le_bytes());
    for (pos, coinbase, data) in OUTPUTS {
        let (commitment, proof) = data.split_at(33);
        bytes.extend_from_slice(commitment);
        bytes.extend_from_slice(&pos.to_le_bytes());
        bytes.push(u8::from(coinbase));
        bytes.extend_from_slice(&675u16.to_le_bytes());
        bytes.extend_from_slice(proof);
    }
    bytes
}
