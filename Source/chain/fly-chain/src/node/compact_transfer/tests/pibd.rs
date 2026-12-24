//! Replay the public PIBD archive over a separate loopback stream, using
//! Grin's headers, requests and original response bodies. The accepted
//! responses become the source state and are validated by Store.
use super::*;
use fly_chain_state::{
    archive::{Wanted, LARGE_OUTPUT_HEIGHT},
    store::Store,
};
use grin_core::{
    core::hash::Hashed,
    ser::{self, DeserializationMode, ProtocolVersion, Readable},
};
use grin_p2p::msg::{
    self, MsgHeader, MsgHeaderWrapper, OutputBitmapSegmentResponse, OutputSegmentResponse,
    SegmentRequest, SegmentResponse, Type,
};
use std::io::Read;
use std::net::TcpStream;

fn decode<T: Readable>(mut bytes: &[u8]) -> io::Result<T> {
    let decoded = ser::deserialize(
        &mut bytes,
        ProtocolVersion::local(),
        DeserializationMode::default(),
    )
    .map_err(|_| invalid())?;
    if !bytes.is_empty() {
        return Err(invalid());
    }
    Ok(decoded)
}

pub(super) fn replay(dir: &Path, header: &BlockHeader) -> io::Result<(Store, u64)> {
    let fixture = PathBuf::from(std::env::var_os("GRINSIGHT_M35_PUBLIC").ok_or_else(invalid)?)
        .join("public-data");
    let mut store = Store::begin(dir, header.clone()).map_err(|_| invalid())?;
    assert!(store.set_output_height(LARGE_OUTPUT_HEIGHT));
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let mut receiver = TcpStream::connect(listener.local_addr()?)?;
    let (mut sender, _) = listener.accept()?;
    for socket in [&receiver, &sender] {
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        socket.set_nodelay(true)?;
    }
    let mut total = 0u64;
    let mut count = 0usize;
    let version = ProtocolVersion::local();
    loop {
        let wanted = store.wanted();
        let (kind, reply, id) = match wanted {
            Wanted::Bitmap(id) => (Type::GetOutputBitmapSegment, Type::OutputBitmapSegment, id),
            Wanted::Output(id) => (Type::GetOutputSegment, Type::OutputSegment, id),
            Wanted::RangeproofTail(id) => (Type::GetRangeProofSegment, Type::RangeProofSegment, id),
            Wanted::KernelTail(id) => (Type::GetKernelSegment, Type::KernelSegment, id),
            Wanted::Nothing => break,
        };
        // Only the local Store selects the next public response, never the remote bytes.
        let name = format!("{}-{}.bin", kind as u8, id.idx);
        let body = local(&fixture.join(name), 2 * 1024 * 1024)?;
        let request = SegmentRequest {
            block_hash: header.hash(),
            identifier: id,
        };
        let mut frame = ser::ser_vec(&MsgHeader::new(kind, 41), version).map_err(|_| invalid())?;
        frame.extend(ser::ser_vec(&request, version).map_err(|_| invalid())?);
        assert_eq!(frame.len(), 52);
        receiver.write_all(&frame)?;
        let mut actual = [0u8; 52];
        sender.read_exact(&mut actual)?;
        assert_eq!(actual.as_slice(), frame.as_slice());
        let len = u64::try_from(body.len()).map_err(|_| invalid())?;
        let response = ser::ser_vec(&MsgHeader::new(reply, len), version).map_err(|_| invalid())?;
        let mut incoming = vec![0; body.len()];
        thread::scope(|scope| -> io::Result<()> {
            let send = scope.spawn(|| -> io::Result<()> {
                sender.write_all(&response)?;
                sender.write_all(&body)
            });
            let MsgHeaderWrapper::Known(head) =
                msg::read_header(&mut receiver, version).map_err(|_| invalid())?
            else {
                return Err(invalid());
            };
            assert_eq!(head.msg_type, reply);
            assert_eq!(head.msg_len, len);
            receiver.read_exact(&mut incoming)?;
            send.join().map_err(|_| invalid())?
        })?;
        count = count.saturating_add(1);
        total = total.saturating_add(
            u64::try_from(
                actual
                    .len()
                    .saturating_add(MsgHeader::LEN)
                    .saturating_add(incoming.len()),
            )
            .map_err(|_| invalid())?,
        );
        match wanted {
            Wanted::Bitmap(_) => {
                let next: OutputBitmapSegmentResponse = decode(&incoming)?;
                assert_eq!(next.block_hash, header.hash());
                store.add_bitmap(next.segment.into(), next.output_root)
            }
            Wanted::Output(_) => {
                let next: OutputSegmentResponse = decode(&incoming)?;
                assert_eq!(next.response.block_hash, header.hash());
                store.add_output(next.response.segment)
            }
            Wanted::RangeproofTail(_) => {
                let next: SegmentResponse<_> = decode(&incoming)?;
                assert_eq!(next.block_hash, header.hash());
                store.add_rangeproof_tail(next.segment)
            }
            Wanted::KernelTail(_) => {
                let next: SegmentResponse<_> = decode(&incoming)?;
                assert_eq!(next.block_hash, header.hash());
                store.add_kernel_tail(next.segment)
            }
            Wanted::Nothing => return Err(invalid()),
        }
        .map_err(|_| invalid())?;
    }
    assert_eq!(count, 310);
    store.sync()?;
    println!("loopback PIBD accepted={count} protocol bytes={total}");
    Ok((store, total))
}
