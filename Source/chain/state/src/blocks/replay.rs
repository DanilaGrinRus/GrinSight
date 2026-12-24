//! Bounded, ordered replay of the block journal. Only independent body
//! validation runs on worker threads. The owner retains the file and Live.
use super::*;
use grin_core::global;
use std::collections::VecDeque;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::thread;

const MAX_LANES: usize = if cfg!(target_os = "ios") { 2 } else { 4 };
// At most one record per lane, including completed results. Larger records
// run alone on the owner, up to the existing MAX_RECORD limit.
const LANE_BYTES: u32 = 128 * 1024;

// Split the original two-record Android budget between the actual workers.
// A large block still drains the whole queue before it is read.
fn lane_limit(workers: usize, android: bool) -> u32 {
    if android && workers > 2 {
        (2 * LANE_BYTES).checked_div(u32::try_from(workers).unwrap_or(u32::MAX)).unwrap_or(0)
    } else {
        LANE_BYTES
    }
}

pub(super) fn lanes() -> usize {
    thread::available_parallelism().map_or(1, |n| n.get().min(MAX_LANES))
}

struct Job {
    bytes: Vec<u8>,
    previous: BlockHeader,
    header: BlockHeader,
}

struct CheckedBlock {
    block: Block,
    header: BlockHeader,
    receipt: BodyReceipt,
    size: u64,
}

impl Job {
    fn check(self) -> Option<CheckedBlock> {
        let (block, receipt) = BodyReceipt::check_body(&self.bytes, &self.header, self.previous).ok()?;
        Some(CheckedBlock {
            block,
            header: self.header,
            receipt,
            size: self.bytes.len() as u64,
        })
    }
}

struct Lane {
    input: SyncSender<Job>,
    result: Receiver<Option<CheckedBlock>>,
}

fn worker_lost() -> BlocksError {
    BlocksError::Io(io::Error::other("block replay worker stopped"))
}

impl Blocks {
    pub(super) fn replay(
        &mut self,
        verified: impl Fn(u64) -> io::Result<Option<BlockHeader>>,
        count: usize,
    ) -> Result<(), BlocksError> {
        if count < 2 {
            return self.read_journal(&verified, Vec::new());
        }
        let net = global::get_chain_type();
        let nrd = global::is_nrd_enabled();
        thread::scope(|scope| {
            let mut lanes = Vec::new();
            let mut handles = Vec::new();
            for _ in 0..count.min(MAX_LANES) {
                let (input, jobs) = sync_channel::<Job>(0);
                // A buffered reply lets every worker finish even when an
                // earlier block ends the valid prefix and the owner leaves.
                let (replies, result) = sync_channel(1);
                let worker = thread::Builder::new()
                    .name("block-replay".into())
                    .spawn_scoped(scope, move || {
                        global::set_local_chain_type(net);
                        global::set_local_nrd_enabled(nrd);
                        grin_util::secp_static::init_verification_thread();
                        while let Ok(job) = jobs.recv() {
                            if replies.send(job.check()).is_err() {
                                break;
                            }
                        }
                    });
                let Ok(handle) = worker else { break };
                handles.push(handle);
                lanes.push(Lane { input, result });
            }
            // If the OS refused thread creation, run on the caller.
            let result = self.read_journal(&verified, lanes);
            let mut failed = false;
            for handle in handles {
                failed |= handle.join().is_err();
            }
            if failed {
                return Err(worker_lost());
            }
            result
        })
    }

    fn read_journal(
        &mut self,
        verified: impl Fn(u64) -> io::Result<Option<BlockHeader>>,
        mut free: Vec<Lane>,
    ) -> Result<(), BlocksError> {
        let mut pending = VecDeque::<Lane>::new();
        let limit = lane_limit(free.len(), cfg!(target_os = "android"));
        let mut previous = self.live.header().clone();
        loop {
            let mut head = [0u8; 4];
            if read_up_to(&mut self.file, &mut head).map_err(BlocksError::Io)? != head.len() {
                break;
            }
            let length = u32::from_be_bytes(head);
            let Some(size) = usize::try_from(length).ok().filter(|_| length <= MAX_RECORD) else {
                break;
            };
            while free.is_empty() || length > limit {
                let Some(lane) = pending.pop_front() else { break };
                if !self.apply_checked(lane.result.recv().map_err(|_| worker_lost())?, &verified)? {
                    return Ok(());
                }
                free.push(lane);
            }
            let mut bytes = vec![0; size];
            if read_up_to(&mut self.file, &mut bytes).map_err(BlocksError::Io)? != size {
                break;
            }
            let Some(next) = previous.height.checked_add(1) else {
                break;
            };
            let Some(header) = verified(next).map_err(BlocksError::Io)? else {
                break;
            };
            let job = Job {
                bytes,
                previous,
                header,
            };
            previous = job.header.clone();
            let lane = if length <= limit { free.pop() } else { None };
            if let Some(lane) = lane {
                lane.input.send(job).map_err(|_| worker_lost())?;
                pending.push_back(lane);
            } else if !self.apply_checked(job.check(), &verified)? {
                return Ok(());
            }
        }
        for lane in pending {
            if !self.apply_checked(lane.result.recv().map_err(|_| worker_lost())?, &verified)? {
                break;
            }
        }
        Ok(())
    }

    fn apply_checked(
        &mut self,
        checked: Option<CheckedBlock>,
        verified: impl Fn(u64) -> io::Result<Option<BlockHeader>>,
    ) -> Result<bool, BlocksError> {
        let Some(CheckedBlock {
            block,
            header,
            receipt,
            size,
        }) = checked
        else {
            return Ok(false);
        };
        if receipt.previous != *self.live.header() {
            return Ok(false);
        }
        // The decoded block and digest came from the same owned bytes.
        // No second file read or append between validation and application.
        let maturity = Maturity::try_at(header.height, verified).map_err(BlocksError::Io)?;
        match self.live.apply(&block, &header, Check::Kept, maturity) {
            Ok(_) => {}
            Err(Rejected::MaturityUnknown) => return Err(BlocksError::MaturityUnknown(header.height)),
            Err(_) => return Ok(false),
        }
        self.capture_range();
        self.live.forget_before(UNDO_KEPT);
        self.records.push(Record {
            end: self.len().saturating_add(4).saturating_add(size),
            digest: receipt.digest,
        });
        Ok(true)
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::{Source, Temp};
    use std::fs;

    #[test]
    fn verifier_context_belongs_only_to_its_thread() -> Result<(), &'static str> {
        use grin_util::secp_static::{init_verification_thread, static_secp_instance};
        use std::sync::Arc;
        let original = static_secp_instance();
        let worker = thread::spawn(|| {
            init_verification_thread();
            let ctx = static_secp_instance();
            assert!(Arc::ptr_eq(&ctx, &static_secp_instance()));
            ctx
        })
        .join()
        .map_err(|_| "verifier failed")?;
        assert!(!Arc::ptr_eq(&original, &worker));
        assert!(Arc::ptr_eq(&original, &static_secp_instance()));
        Ok(())
    }

    #[test]
    fn android_replay_keeps_the_two_record_byte_budget() {
        for n in 0..=4 {
            assert_eq!(lane_limit(n, false), LANE_BYTES);
            let per_worker = lane_limit(n, true);
            assert!(per_worker <= LANE_BYTES);
            assert!(n.saturating_mul(per_worker as usize) <= 256 * 1024);
        }
        assert_eq!(lane_limit(2, true), 128 * 1024);
        assert_eq!(lane_limit(4, true), 64 * 1024);
    }

    #[test]
    fn replay_preserves_order_prefix_and_read_errors() -> Result<(), Box<dyn std::error::Error>> {
        let source = Source::thin(40);
        let dir = Temp::new("parallel-replay");
        let path = dir.0.join(FILE_NAME);
        let header = |h: u64| source.blocks.get(usize::try_from(h).ok()?).map(|b| b.header.clone());
        let fresh = || {
            Blocks::open(&dir.0, source.collect(), false, header)
                .map(|(blocks, _)| blocks)
                .map_err(|err| format!("{err:?}"))
        };
        let mut original = fresh()?;
        let mut ends = Vec::new();
        for h in 21..=32 {
            let b = source.blocks.get(h).ok_or("missing block")?;
            original
                .add(b, &b.header, Maturity::at(b.header.height, header))
                .map_err(|err| format!("{err:?}"))?;
            ends.push(original.len());
        }
        original.sync()?;
        let roots = original.live.roots();
        drop(original);
        let full = fs::read(&path)?;
        let start = usize::try_from(*ends.get(4).ok_or("prefix")?)?;
        let end = usize::try_from(*ends.get(5).ok_or("record")?)?;
        let mut damaged = full.clone();
        // Keep the framing and later valid records intact. Replace the
        // signature of block 26 with another block's signature.
        let mut bad = source.blocks.get(26).ok_or("block")?.clone();
        bad.body.kernels.first_mut().ok_or("kernel")?.excess_sig = source
            .blocks
            .get(25)
            .and_then(|b| b.kernels().first())
            .ok_or("kernel")?
            .excess_sig;
        let bytes = ser::ser_vec(&bad, ProtocolVersion::local())?;
        damaged
            .get_mut(start.saturating_add(4)..end)
            .ok_or("body")?
            .copy_from_slice(&bytes);
        for count in [1, 2, 3, MAX_LANES] {
            for (data, expected) in [(&full, 12usize), (&damaged, 5usize)] {
                // Replay directly from a new journal so the test can force
                // worker counts even on a single-core runner.
                fs::write(&path, full.get(..usize::try_from(START_LEN)?).ok_or("start")?)?;
                let mut blocks = fresh()?;
                blocks
                    .file
                    .write_all(data.get(usize::try_from(START_LEN)?..).ok_or("records")?)?;
                blocks.file.seek(SeekFrom::Start(START_LEN))?;
                blocks.replay(|h| Ok(header(h)), count).map_err(|e| format!("{e:?}"))?;
                assert_eq!(blocks.records.len(), expected);
                assert_eq!(blocks.len(), *ends.get(expected.saturating_sub(1)).ok_or("length")?);
                if expected == 12 {
                    assert_eq!(blocks.live.roots(), roots);
                    assert!(blocks.back()?);
                    assert_eq!(blocks.live.header().height, 31);
                }
            }
        }
        fs::write(&path, &full)?;
        let failed = Blocks::open_with_state(
            &dir.0,
            || Ok(source.collect()),
            false,
            |h| {
                if h == 27 {
                    return Err(io::Error::other("test read error"));
                }
                Ok(header(h))
            },
        );
        assert!(matches!(failed, Err(BlocksError::Io(_))));
        assert_eq!(fs::read(&path)?, full);
        fs::write(&path, &damaged)?;
        let (blocks, status) = Blocks::open(&dir.0, source.collect(), false, header).map_err(|e| format!("{e:?}"))?;
        assert_eq!(status.kept, 5);
        assert_eq!(blocks.live.header().height, 25);
        drop(blocks);
        assert_eq!(fs::read(&path)?, full.get(..start).ok_or("prefix")?);

        // A record beyond the queue budget runs alone. Pad a real body so
        // it fails decoding. All earlier jobs must commit, and opening
        // must stop before requesting the next header.
        let large = LANE_BYTES.saturating_add(1);
        let body_start = start.checked_add(4).ok_or("body offset")?;
        let mut padded = full.get(..start).ok_or("prefix")?.to_vec();
        padded.extend_from_slice(&large.to_be_bytes());
        padded.extend_from_slice(full.get(body_start..end).ok_or("body")?);
        padded.resize(body_start.checked_add(usize::try_from(large)?).ok_or("size")?, 0);
        padded.extend_from_slice(full.get(end..).ok_or("suffix")?);
        fs::write(&path, &padded)?;
        let (blocks, status) = Blocks::open_with_state(
            &dir.0,
            || Ok(source.collect()),
            false,
            |h| {
                assert!(h <= 26, "read ahead past a large invalid record");
                Ok(header(h))
            },
        )
        .map_err(|err| format!("{err:?}"))?;
        assert_eq!(status.kept, 5);
        assert_eq!(blocks.live.header().height, 25);
        drop(blocks);
        assert_eq!(fs::read(&path)?, full.get(..start).ok_or("prefix")?);
        Ok(())
    }
}
