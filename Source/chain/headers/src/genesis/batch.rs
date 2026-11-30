//! Stateless prechecks for genesis batches. The sequential verifier decides
//! when to use each result and whether that header follows its current state.
use crate::{rules, Net};
use grin_core::core::BlockHeader;
use std::thread;

const HEADERS_PER_WORKER: usize = 64;
const MAX_WORKERS: usize = if cfg!(target_os = "android") { 4 } else { 8 };

/// An independent check tied to one borrowed header and the checked network.
pub struct PrecheckedHeader<'a> {
    net: Net,
    header: &'a BlockHeader,
    result: Result<(), rules::Reject>,
}

impl<'a> PrecheckedHeader<'a> {
    /// The exact header to which the stored check applies.
    pub fn header(&self) -> &'a BlockHeader {
        self.header
    }

    pub(super) fn result(&self, net: Net) -> Result<(), rules::Reject> {
        if self.net == net {
            self.result
        } else {
            rules::check_any_era(self.header)
        }
    }
}

fn inspect(net: Net, headers: &mut [PrecheckedHeader<'_>]) {
    net.enter();
    for item in headers {
        item.result = rules::check_any_era(item.header);
    }
}

pub(super) fn precheck(net: Net, headers: &[BlockHeader]) -> Vec<PrecheckedHeader<'_>> {
    let mut checked: Vec<_> = headers
        .iter()
        .map(|header| PrecheckedHeader { net, header, result: Err(rules::Reject::Pow) })
        .collect();
    let cores = thread::available_parallelism().map_or(1, |count| count.get());
    let workers = MAX_WORKERS.min(cores).min(headers.len().div_ceil(HEADERS_PER_WORKER));
    if workers <= 1 {
        inspect(net, &mut checked);
        return checked;
    }

    let chunk_size = headers.len().div_ceil(workers);
    let complete = thread::scope(|scope| {
        let mut chunks = checked.chunks_mut(chunk_size);
        let Some(local) = chunks.next() else { return true };
        for chunk in chunks {
            if thread::Builder::new().spawn_scoped(scope, move || inspect(net, chunk)).is_err() {
                return false;
            }
        }
        inspect(net, local);
        true
    });
    if !complete {
        // Scoped workers have already joined. If the OS would not start a
        // worker, repeat the stateless checks on this thread.
        inspect(net, &mut checked);
    }
    checked
}
