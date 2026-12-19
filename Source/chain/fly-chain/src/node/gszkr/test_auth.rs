//! Independent loopback responses with internally consistent SHA-256 values.
//! A forged catalog or companion file must fail the same verifier as an import.
use super::{client, wire, VerifiedPair};
use crate::node::zerorisk::{OLD_M5, RELEASE_HISTORY, RELEASE_KERNELS, RELEASE_RECEIPT};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

const NOW: u64 = 2_000_000_000;
const PREFIX: &[u8; 6] = b"GSZK\x02\x01";
const RAW: &[u8] = include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint");

fn part(raw: &[u8]) -> Vec<u8> {
    let mut data = (raw.len() as u32).to_be_bytes().to_vec();
    data.extend(Sha256::digest(raw));
    data
}

fn send(listener: TcpListener, claim: wire::Offer, files: [&[u8]; 4]) -> io::Result<()> {
    let [m3, m5, m6, m51] = files;
    let mut metadata = gpu_point::IMAGE_ID.to_vec();
    metadata.extend(grin_kernel_verify::JOIN_IMAGE);
    metadata.extend(claim.height.to_be_bytes());
    metadata.extend(claim.hash);
    metadata.extend(claim.work.to_be_bytes());
    metadata.extend(part(m3));
    metadata.extend(part(m5));
    let id: [u8; 32] = Sha256::new()
        .chain_update(PREFIX)
        .chain_update(&metadata)
        .finalize()
        .into();
    let mut catalog = vec![1];
    catalog.extend(id);
    catalog.extend(metadata);
    listener.set_nonblocking(true)?;
    for (kind, data) in [
        (1u8, catalog.as_slice()),
        (3, m3),
        (5, m5),
        (6, m6),
        (0x51, m51),
    ] {
        let start = Instant::now();
        let (mut peer, _) = loop {
            match listener.accept() {
                Ok(socket) => break socket,
                Err(err)
                    if err.kind() == io::ErrorKind::WouldBlock && start.elapsed() < wire::ROUND =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(err) => return Err(err),
            }
        };
        peer.set_nonblocking(false)?;
        peer.set_read_timeout(Some(Duration::from_secs(5)))?;
        peer.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut request = PREFIX.to_vec();
        request.push(kind);
        let mut reply = PREFIX.to_vec();
        reply.push(kind | 0x80);
        if kind != 1 {
            request.extend(id);
            if matches!(kind, 6 | 0x51) {
                reply.extend(part(data));
            }
            reply.extend(id);
            reply.extend((data.len() as u32).to_be_bytes());
        }
        let mut received = vec![0; request.len()];
        peer.read_exact(&mut received)?;
        assert_eq!(received, request);
        peer.write_all(&reply)?;
        peer.write_all(data)?;
    }
    Ok(())
}

#[test]
fn rehashed_forgeries_do_not_activate_or_poison_the_next_source() -> io::Result<()> {
    let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_HISTORY, NOW)?;
    let original = wire::Offer::new(&pair)?;
    let mut false_claim = original;
    false_claim.height += 1;
    false_claim.work += 1;
    let mut bad_range = RAW.to_vec();
    bad_range.pop();
    let healthy = [RELEASE_RECEIPT, RELEASE_KERNELS, RAW, RELEASE_HISTORY];
    for fault in ["metadata", "m5", "m51", "m6", "retry"] {
        let first = TcpListener::bind("127.0.0.1:0")?;
        let mut sources = vec![first.local_addr()?.to_string()];
        let mut files = healthy;
        let mut claim = original;
        let backup = if fault == "retry" {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            sources.push(listener.local_addr()?.to_string());
            Some(listener)
        } else {
            None
        };
        match fault {
            "m5" => files[1] = OLD_M5,
            "m51" => files[3] = &RELEASE_HISTORY[..RELEASE_HISTORY.len() - 1],
            "m6" => files[2] = &bad_range,
            _ => claim = false_claim,
        }
        let job = client::Job::start(client::Source::Remote {
            route: crate::net::Route::Native,
            sources,
            minimum: (0, 0),
            range_base: None,
            have_complete: false,
            traffic: wire::Traffic::default(),
        })?;
        send(first, claim, files)?;
        if let Some(backup) = backup {
            send(backup, original, healthy)?;
        }
        let result = job.finish().ok_or_else(|| io::Error::other("cancelled"))?;
        if fault == "retry" {
            let (received, m6, reason) = result.map_err(io::Error::other)?;
            assert_eq!(received.export_history(), pair.export_history());
            assert_eq!(m6.unwrap().raw(), RAW);
            assert!(reason.is_none());
        } else if fault == "metadata" {
            assert_eq!(result.err(), Some("metadata"));
        } else {
            assert!(result.is_err(), "accepted {fault}");
        }
    }
    Ok(())
}
