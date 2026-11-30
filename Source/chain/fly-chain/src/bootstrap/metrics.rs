//! Measurement of the local verifier and its regular P2P sessions.
use crate::probe::Traffic;
use fly_chain_headers::write_header;
use grin_core::core::BlockHeader;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

#[derive(Debug, Default)]
pub(crate) struct Metrics {
    pub(crate) wire: Arc<Traffic>,
    pub(crate) verified_header_bytes: AtomicU64,
    pub(crate) staged_bytes: Arc<AtomicU64>,
}

#[derive(Default)]
pub(super) struct Sizes(HashMap<u8, u64>);

impl Sizes {
    pub(super) fn note(&mut self, header: &BlockHeader, metrics: &Metrics) {
        // The standard full encoding has a fixed prefix, followed by the
        // packed proof of this edge width. Measure each width using Grin.
        let bytes = self.0.entry(header.pow.edge_bits()).or_insert_with(|| {
            write_header(header).and_then(|encoded| u64::try_from(encoded.len()).ok()).unwrap_or(0)
        });
        metrics.verified_header_bytes.fetch_add(*bytes, Ordering::Relaxed);
    }
}
