//! An independent loopback peer with deliberately false, fully rehashed claims.
use super::{client::authenticate, wire, VerifiedPair};
use crate::node::zerorisk::{OLD_M3, OLD_M5, RELEASE_KERNELS, RELEASE_RECEIPT};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};

const NOW: u64 = 2_000_000_000;
const PREFIX: &[u8; 6] = b"GSZK\x01\x01";

fn forged(offer: wire::Offer, m3: &[u8], m5: &[u8]) -> io::Result<wire::Candidate> {
    let mut metadata = gpu_point::IMAGE_ID.to_vec();
    metadata.extend(grin_kernel_verify::JOIN_IMAGE);
    metadata.extend(offer.height.to_be_bytes());
    metadata.extend(offer.hash);
    metadata.extend(offer.work.to_be_bytes());
    for data in [m3, m5] {
        metadata.extend(
            u32::try_from(data.len())
                .map_err(io::Error::other)?
                .to_be_bytes(),
        );
        metadata.extend(Sha256::digest(data));
    }
    let id: [u8; 32] = Sha256::new()
        .chain_update(PREFIX)
        .chain_update(&metadata)
        .finalize()
        .into();
    let mut catalog = vec![1];
    catalog.extend(id);
    catalog.extend(metadata);
    let mut steps = [(1u8, catalog.as_slice()), (3, m3), (5, m5)].into_iter();
    thread::scope(|scope| {
        let (_, candidate) = wire::fetch(
            &["controlled".into()],
            |_, within| {
                let (kind, data) = steps.next().ok_or_else(|| io::Error::other("extra dial"))?;
                let listener = TcpListener::bind(("127.0.0.1", 0))?;
                let client = TcpStream::connect_timeout(&listener.local_addr()?, within)?;
                let (mut peer, _) = listener.accept()?;
                peer.set_read_timeout(Some(Duration::from_secs(5)))?;
                peer.set_write_timeout(Some(Duration::from_secs(5)))?;
                let mut request = PREFIX.to_vec();
                request.push(kind);
                let mut reply = PREFIX.to_vec();
                reply.push(kind | 0x80);
                if kind != 1 {
                    request.extend(id);
                    reply.extend(id);
                    reply.extend(
                        u32::try_from(data.len())
                            .map_err(io::Error::other)?
                            .to_be_bytes(),
                    );
                }
                reply.extend(data);
                scope.spawn(move || {
                    let mut actual = vec![0; request.len()];
                    assert!(peer.read_exact(&mut actual).is_ok());
                    assert_eq!(actual, request);
                    assert!(peer.write_all(&reply).is_ok());
                });
                Ok(client)
            },
            |_| true,
            &AtomicBool::new(false),
            &wire::Traffic::default(),
        )?;
        assert_eq!(candidate.offer.id, id);
        assert_eq!((candidate.m3.as_slice(), candidate.m5.as_slice()), (m3, m5));
        Ok(candidate)
    })
}

#[test]
fn recomputed_transport_hashes_cannot_authenticate_mixed_files_or_false_claims() -> io::Result<()> {
    let original = VerifiedPair::verify_candidate(OLD_M3, OLD_M5, NOW)?;
    let offer = wire::Offer::new(&original)?;
    assert!(authenticate(forged(offer, OLD_M3, OLD_M5)?, NOW).is_ok());
    for (m3, m5) in [(OLD_M3, RELEASE_KERNELS), (RELEASE_RECEIPT, OLD_M5)] {
        assert_eq!(
            authenticate(forged(offer, m3, m5)?, NOW).err(),
            Some("boundary")
        );
    }
    for field in ["height", "work", "hash"] {
        let mut claim = offer;
        match field {
            "height" => claim.height = u64::MAX,
            "work" => claim.work = u64::MAX,
            _ => claim.hash = [0; 32],
        }
        let received = forged(claim, OLD_M3, OLD_M5)?;
        assert_eq!(
            authenticate(received, NOW).err(),
            Some("metadata"),
            "{field}"
        );
    }
    Ok(())
}
