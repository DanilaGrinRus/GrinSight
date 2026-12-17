//! Count complete frames on a single loopback Grin connection. No payloads
//! or addresses are kept. One digest set counts repeated GetBlock requests.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Default, Copy, Clone, Debug)]
pub struct Counters {
    pub frames: u64,
    pub bytes: u64,
}
#[derive(Default, Copy, Clone, Debug)]
pub struct Stats {
    pub headers: [Counters; 2],
    pub blocks: [Counters; 2],
    pub segments: [Counters; 2],
    pub other: [Counters; 2],
    pub repeated_blocks: u64,
}
fn copy_frames(
    mut input: TcpStream,
    mut output: TcpStream,
    counters: &Mutex<Stats>,
    direction: usize,
) -> TestResult {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let version = ProtocolVersion::local();
    let mut seen = BTreeSet::new();
    while let Ok(MsgHeaderWrapper::Known(header)) = msg::read_header(&mut input, version) {
        let size = usize::try_from(header.msg_len).checked()?;
        assert!(size <= 64 * 1024 * 1024);
        let mut body = vec![0; size];
        input.read_exact(&mut body).checked()?;
        {
            let mut counts = counters.lock().checked()?;
            if header.msg_type == Type::GetBlock && !seen.insert(Sha256::digest(&body)) {
                counts.repeated_blocks += 1;
            }
            let group = match header.msg_type {
                Type::GetHeaders | Type::Header | Type::Headers => &mut counts.headers,
                Type::GetBlock | Type::Block | Type::GetCompactBlock | Type::CompactBlock => {
                    &mut counts.blocks
                }
                Type::GetOutputBitmapSegment
                | Type::OutputBitmapSegment
                | Type::GetOutputSegment
                | Type::OutputSegment
                | Type::GetRangeProofSegment
                | Type::RangeProofSegment
                | Type::GetKernelSegment
                | Type::KernelSegment => &mut counts.segments,
                _ => &mut counts.other,
            };
            let meter = group.get_mut(direction).checked()?;
            meter.frames += 1;
            meter.bytes += header.msg_len + MsgHeader::LEN as u64;
        }
        ser::serialize(&mut output, version, &header).checked()?;
        output.write_all(&body).checked()?;
    }
    let _ = output.shutdown(Shutdown::Write);
    Ok(())
}
pub fn metered(addr: SocketAddr) -> TestResult<(SocketAddr, Arc<Mutex<Stats>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").checked()?;
    let bind = listener.local_addr().checked()?;
    let counts = Arc::new(Mutex::new(Stats::default()));
    let traffic = counts.clone();
    std::thread::spawn(move || {
        let _ = (|| -> TestResult {
            let (wallet, _) = listener.accept().checked()?;
            drop(listener);
            let peer = TcpStream::connect(addr).checked()?;
            peer.set_nodelay(true).checked()?;
            wallet.set_nodelay(true).checked()?;
            let tx = traffic.clone();
            let input = wallet.try_clone().checked()?;
            let output = peer.try_clone().checked()?;
            std::thread::spawn(move || {
                let _ = copy_frames(input, output, &tx, 0);
            });
            copy_frames(peer, wallet, &traffic, 1)
        })();
    });
    Ok((bind, counts))
}
