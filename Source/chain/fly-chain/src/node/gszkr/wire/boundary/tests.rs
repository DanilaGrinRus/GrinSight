//! Captured GSZKR 0.4.8 Mainnet wire frames from m6-wire/vector, served only over loopback.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::super::tests::local;
use super::*;
use std::{
    io::{BufRead, Write},
    net::TcpListener,
    thread,
};

const CAT: &str = concat!(
    "47535a4b02018101bab1c2ecf7185c4628096e21b51ad7cc46dcddc092eeefff",
    "04f58f7d58c877d51c99e2d29577e11b24d5b95379068a39bbbeed7d6b5c0c9f",
    "b9013e3d54cd1da7c3f405d060510ae6edef2f804c67393a397aff24cdad36c5",
    "365749ab4a26a95600000000003f529000086472d872650e7d6b7c4c3fdcdcaa",
    "781e632eee09dadf59f874957426e66c00087563899573310003d1ce9b490a0f",
    "1605ce43d1e3b32ad339f5c947497dcebed6525947d4a8c0df48515b00036c9d",
    "aab86d9f050ccf8cd7d433fdda5896b3ef6633a1b651cbd71b6bb95b9aced683",
);
const QUERY: &str = concat!(
    "47535a4b020162bab1c2ecf7185c4628096e21b51ad7cc46dcddc092eeefff04",
    "f58f7d58c877d5ff74ecfbfb942775736dd2abc00fcb8da260da5579072bc034",
    "686dad3595158c0000000000901c990000000000901c980000000000901c9a00",
    "00000000901c980000000000901c9a",
);
const ANSWER: &str = concat!(
    "47535a4b0201e20d111c4d15092d840072b3a0191b0bccfe2d7b9536155a3b69",
    "a21d79697b87e17c4d23dbd533e9e828299491ffb08175bacae3e1badcea9d65",
    "4987e8e8a4243cffa3dc0ac6beb6f3769887bd2d49520acc58226aed701efbe3",
    "d88cb2f9dfe9b3",
);
const WITNESS: &str = concat!(
    "7c4d23dbd533e9e828299491ffb08175bacae3e1badcea9d654987e8e8a4243c",
    "ffa3dc0ac6beb6f3769887bd2d49520acc58226aed701efbe3d88cb2f9dfe9b3",
);
const POSITIONS: [u64; 5] = [9_444_505, 9_444_504, 9_444_506, 9_444_504, 9_444_506];

fn bytes(s: &str) -> Vec<u8> {
    grin_util::from_hex(s).unwrap()
}

fn context() -> [u8; 32] {
    bytes(QUERY)[39..71].try_into().unwrap()
}

fn check_capture(reply: &BoundaryReply) {
    let raw = bytes(WITNESS);
    assert_eq!((reply.sent, reply.received), (111, 103));
    assert_eq!(reply.outputs, [Hash::from_vec(&raw[..32])]);
    assert_eq!(reply.proofs, [Hash::from_vec(&raw[32..])]);
}

fn attempt(catalog: Vec<u8>, answer: Option<Vec<u8>>) -> io::Result<BoundaryReply> {
    let traffic = Traffic::default();
    let mut steps = vec![(b"GSZK\x02\x01\x01".to_vec(), catalog)];
    if let Some(frame) = answer {
        steps.push((bytes(QUERY), frame));
    }
    let mut frames = steps.into_iter();
    let result = thread::scope(|scope| {
        fetch_boundary(
            "approved",
            context(),
            POSITIONS,
            |source, _| {
                assert_eq!(source, "approved");
                let (request, response) = frames.next().unwrap();
                let listener = TcpListener::bind(("127.0.0.1", 0))?;
                let stream = TcpStream::connect(listener.local_addr()?)?;
                let (mut server, _) = listener.accept()?;
                server.set_read_timeout(Some(REQUEST))?;
                scope.spawn(move || {
                    let mut buf = vec![0; request.len()];
                    server.read_exact(&mut buf).unwrap();
                    assert_eq!(buf, request);
                    server.write_all(&response).unwrap();
                });
                Ok(stream)
            },
            &AtomicBool::new(false),
            &traffic,
            deadline(ROUND)?,
        )
    });
    assert!(frames.next().is_none());
    if result.is_ok() {
        assert_eq!((traffic.sent(), traffic.received()), (7 + 111, 224 + 103));
    }
    result
}

#[test]
fn captured_wire_and_incomplete_or_mismatched_frames() -> io::Result<()> {
    check_capture(&attempt(bytes(CAT), Some(bytes(ANSWER)))?);
    for idx in [0, 4, 5, 6, 7, 8, 40, 223] {
        let mut cat = bytes(CAT);
        cat[idx] ^= 1;
        assert!(attempt(cat, None).is_err());
    }
    for idx in [0, 4, 5, 6, 7, 38] {
        let mut reply = bytes(ANSWER);
        reply[idx] ^= 1;
        assert!(attempt(bytes(CAT), Some(reply)).is_err());
    }
    for len in [1, 6, 7, 38, 39, 71, 102, 104] {
        let mut reply = bytes(ANSWER);
        reply.resize(len, 0);
        assert!(attempt(bytes(CAT), Some(reply)).is_err());
    }
    // A donor with no index (or an older worker) may close this request.
    let e = attempt(bytes(CAT), Some(Vec::new())).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::Unsupported);
    Ok(())
}

#[test]
fn reject_before_dial_and_no_route_fallback() -> io::Result<()> {
    let mut calls = 0;
    let mut attempt = |ctx, pos, stopped| {
        fetch_boundary(
            "approved",
            ctx,
            pos,
            |name, _| {
                assert_eq!(name, "approved");
                calls += 1;
                Err(io::ErrorKind::ConnectionRefused.into())
            },
            &AtomicBool::new(stopped),
            &Traffic::default(),
            deadline(ROUND)?,
        )
    };
    for coords in [
        [0, 0, 2, 0, 2],
        [1, 1, 1, 1, 1],
        [1, 0, 3, 0, 2],
        [3, 1, 5, 2, 4],
        [3, 2, 4, 3, 4],
        [3, 2, 4, 2, 3],
        [1, 0, u64::MAX, 0, 2],
        [1, 0, 2, 0, MAX_LEAVES * 2],
    ] {
        assert_eq!(
            attempt(context(), coords, false).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    assert!(attempt([0; 32], POSITIONS, false).is_err());
    assert_eq!(
        attempt(context(), POSITIONS, true).unwrap_err().kind(),
        io::ErrorKind::ConnectionAborted
    );
    assert_eq!(
        attempt(context(), POSITIONS, false).unwrap_err().kind(),
        io::ErrorKind::ConnectionRefused
    );
    assert_eq!(calls, 1);
    Ok(())
}

#[test]
fn asymmetric_interleaving_and_protocol_limit() -> io::Result<()> {
    let shape = Shape::checked([1, 0, MAX_LEAVES, 0, MAX_LEAVES])?;
    assert_eq!((shape.outputs, shape.proofs, shape.bytes), (27, 27, 1767));
    for (pos, left, right) in [
        ([1, 0, 8, 0, 4], vec![1, 3, 5], vec![2, 4]),
        ([1, 0, 4, 0, 8], vec![1, 3], vec![2, 4, 5]),
        ([1, 1, 1, 0, 8], vec![], vec![1, 2, 3]),
        ([1, 0, 8, 1, 1], vec![1, 2, 3], vec![]),
    ] {
        let shape = Shape::checked(pos)?;
        let mut response = Sha256::digest(b"request").to_vec();
        for i in 1..=left.len() + right.len() {
            response.extend([u8::try_from(i).unwrap(); 32]);
        }
        let mut body = response.as_slice();
        let got = shape.read(&mut body, b"request")?;
        assert!(body.is_empty());
        let hashes = |v: Vec<u8>| {
            v.into_iter()
                .map(|b| Hash::from_vec(&[b; 32]))
                .collect::<Vec<_>>()
        };
        assert_eq!(got.outputs, hashes(left));
        assert_eq!(got.proofs, hashes(right));
    }
    Ok(())
}

#[test]
fn every_coordinate_and_context_are_bound_to_request() -> io::Result<()> {
    let shape = Shape::checked(POSITIONS)?;
    for idx in [7, 39, 71, 79, 87, 95, 103] {
        let mut req = bytes(QUERY);
        req[idx] ^= 1;
        assert!(shape.read(&mut &bytes(ANSWER)[7..], &req).is_err());
    }
    Ok(())
}

#[test]
#[ignore = "requires GSZKR_048_WORKER cpu.exe and GSZKR_047_KIT with m6-wire/producer"]
fn gszkr_048_worker() -> io::Result<()> {
    use std::{
        env, fs,
        path::PathBuf,
        process::{Child, Command, Stdio},
        sync::mpsc,
    };
    struct Worker(Child);
    impl Drop for Worker {
        fn drop(&mut self) {
            if !matches!(self.0.try_wait(), Ok(Some(_))) {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }
    let exe = PathBuf::from(env::var_os("GSZKR_048_WORKER").unwrap());
    assert!(exe.is_absolute());
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(&exe)?, &mut hash)?;
    assert_eq!(
        format!("{:x}", hash.finalize()),
        "fda378d5db2f618609f84d59661eba54c9d2e80a53a0e3973d376e8b0c1d42f5"
    );
    let kit = PathBuf::from(env::var_os("GSZKR_047_KIT").unwrap());
    let dir = tempfile::tempdir()?;
    let stem = "GrinSight-Mainnet-4149904";
    for ext in ["gsz", "gskpoint", "gsk51", "gsrpoint"] {
        let name = format!("{stem}.{ext}");
        fs::copy(
            kit.join("points/4149904").join(&name),
            dir.path().join(name),
        )?;
    }
    for name in ["changes.bin", "changes.sha256"] {
        fs::copy(
            kit.join("m6-wire/producer").join(name),
            dir.path().join(name),
        )?;
    }
    let mut worker = Worker(
        Command::new(exe)
            .args(["--node", "serve", "127.0.0.1:0"])
            .arg(dir.path().join(format!("{stem}.gsz")))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let stdout = worker.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in io::BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str::<serde_json::Value>(&line) {
                if event["event"] == "serving" {
                    let _ = tx.send(event);
                }
            }
        }
    });
    let event = rx
        .recv_timeout(Duration::from_secs(45))
        .map_err(io::Error::other)?;
    assert_eq!(event["boundary"], true);
    let reply = fetch_boundary(
        event["listen"].as_str().unwrap(),
        context(),
        POSITIONS,
        local,
        &AtomicBool::new(false),
        &Traffic::default(),
        deadline(ROUND)?,
    )?;
    check_capture(&reply);
    drop(worker);
    reader.join().unwrap();
    Ok(())
}
