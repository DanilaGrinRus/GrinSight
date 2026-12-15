use super::*;
use grin_core::global::{set_local_chain_type, ChainTypes};

#[test]
fn compact_exact_cover_multiple_peaks_pruned_siblings_and_bad_parts() -> io::Result<()> {
    set_local_chain_type(ChainTypes::AutomatedTesting);
    let secp = Secp256k1::with_caps(ContextFlag::Commit);
    let mut bitmap = BitmapAccumulator::new();
    bitmap.init([0, 4, 6], 7).map_err(|_| invalid())?;
    let mut outputs = Builder::new();
    let mut nodes = Vec::new();
    let mut unspent = Vec::new();
    for i in 0u64..7 {
        let commit = secp
            .commit_value(i.saturating_add(1))
            .map_err(|_| invalid())?;
        let id = OutputIdentifier::new(
            if i == 0 {
                OutputFeatures::Coinbase
            } else {
                OutputFeatures::Plain
            },
            &commit,
        );
        let pos = outputs.push_leaf(&id).map_err(|_| invalid())?;
        nodes.push((pos, id.hash_with_index(pos)));
        if matches!(i, 0 | 4 | 6) {
            unspent.push((pos, id));
        }
    }
    let mut header = BlockHeader::default();
    header.version.0 = 3;
    header.output_mmr_size = outputs.size();
    header.kernel_mmr_size = outputs.size();
    header.output_root = (outputs.root(), bitmap.root()).hash_with_index(outputs.size());
    header.kernel_root = outputs.root();
    header.range_proof_root = outputs.root();
    let state = State {
        header: header.clone(),
        bitmap,
        unspent,
        outputs: outputs.clone(),
        rangeproofs: outputs.clone(),
        kernels: outputs,
    };
    let encoded = export::encode(&state, &nodes, &|| false)?;
    let verified = decode(&header, &encoded, &|| false)?;
    let streamed = decode_stream(&header, std::io::BufReader::with_capacity(1, encoded.as_slice()), encoded.len(), &|| false)?;
    assert_eq!(verified.unspent, streamed.unspent);
    assert_eq!(verified.outputs, streamed.outputs);
    assert_eq!(verified.rangeproofs, streamed.rangeproofs);
    assert_eq!(verified.kernels, streamed.kernels);
    for length in [encoded.len() - 1, encoded.len() + 1, MAX_BYTES + 1] {
        assert!(decode_stream(&header, encoded.as_slice(), length, &|| false).is_err());
    }
    assert!(decode_stream(&header, encoded.as_slice(), encoded.len(), &|| true).is_err());
    assert_eq!(verified.unspent, state.unspent);
    assert_eq!(verified.outputs, state.outputs);
    assert_eq!(verified.kernels, state.kernels);
    assert_eq!(verified.rangeproofs, state.rangeproofs);
    // 3 live leaves, 3 maximum spent subtrees, 3 peaks per tail.
    assert_eq!(encoded.len(), 48 + 1 + 3 * 34 + 3 * 32 + 6 * 32);
    for i in [
        0,
        9,
        48,
        49,
        145,
        241,
        275,
        307,
        encoded.len().saturating_sub(1),
    ] {
        let mut bad = encoded.clone();
        *bad.get_mut(i).ok_or_else(invalid)? ^= 1;
        assert!(decode(&header, &bad, &|| false).is_err(), "byte {i}");
    }
    let mut swapped = encoded.clone();
    for i in 0usize..34 {
        swapped.swap(241usize.saturating_add(i), 339usize.saturating_add(i));
    }
    assert!(decode(&header, &swapped, &|| false).is_err());
    let mut bad = encoded.clone();
    bad.pop();
    assert!(decode(&header, &bad, &|| false).is_err());
    bad.extend_from_slice(&[0, 0]);
    assert!(decode(&header, &bad, &|| false).is_err());
    assert!(decode(&header, &encoded, &|| true).is_err());
    header.version.0 = 2;
    assert!(decode(&header, &encoded, &|| false).is_err());
    Ok(())
}
