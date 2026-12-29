use super::*;

const QUICK: Limits =
    Limits { connect: Duration::from_secs(2), head: Duration::from_millis(600), file: Duration::from_millis(900) };

fn here() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
}

fn told(length: usize, file: &[u8]) -> Offer {
    Offer { height: 4_169_700, hash: [7; 32], work: 9, length, sha256: Sha256::digest(file).into() }
}

/// A source that answers one request with these pieces, a pause after each.
fn answers(pieces: Vec<Vec<u8>>, pause: Duration) -> (SocketAddr, JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind(here()).unwrap();
    let addr = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = vec![0; REQUEST.len()];
        stream.read_exact(&mut request).unwrap();
        for piece in pieces {
            if stream.write_all(&piece).is_err() {
                break;
            }
            thread::sleep(pause);
        }
        request
    });
    (addr, worker)
}

fn ask(from: SocketAddr, wanted: bool) -> (Result<Received, Fault>, u64) {
    let received = AtomicU64::new(0);
    let result = fetch(from, |_| wanted, QUICK, &received, &AtomicBool::new(false));
    (result, received.into_inner())
}

fn whole(head: Vec<u8>, file: &[u8]) -> Result<Received, Fault> {
    let (addr, worker) = answers(vec![head, file.to_vec()], Duration::ZERO);
    let result = ask(addr, true).0;
    assert_eq!(worker.join().unwrap(), REQUEST);
    result
}

#[test]
fn the_bytes_are_the_ones_agreed_on() {
    assert_eq!(REQUEST, [0x47, 0x53, 0x5a, 0x4b, 3, 1, 7]);
    let head = told(300, b"x").write().unwrap();
    assert_eq!(head.len(), HEAD);
    assert_eq!(head[..7], [0x47, 0x53, 0x5a, 0x4b, 3, 1, 0x87]);
    assert_eq!(head[7..39], IMAGE);
    assert_eq!(head[39..47], 4_169_700u64.to_be_bytes());
    assert_eq!(head[47..79], [7; 32]);
    assert_eq!(head[79..87], 9u64.to_be_bytes());
    assert_eq!(head[87..91], 300u32.to_be_bytes());
    assert_eq!(head[91..], *Sha256::digest(b"x"));
}

#[test]
fn a_whole_file_comes_only_with_its_own_description() {
    let file = vec![5; 70_000];
    let good = told(file.len(), &file).write().unwrap();
    match whole(good.clone(), &file) {
        Ok(Some((offer, got))) => assert_eq!((offer, got), (told(file.len(), &file), file.clone())),
        other => panic!("{:?}", other.map(|_| ())),
    }
    // version, network, kind, program
    for (at, why) in [(0, "reply"), (4, "reply"), (5, "reply"), (6, "reply"), (7, "program"), (38, "program"), (91, "sha256")] {
        let mut bad = good.clone();
        bad[at] ^= 1;
        assert!(matches!(whole(bad, &file), Err(Fault::Refused(said)) if said == why), "byte {at}");
    }
    let mut changed = file.clone();
    changed[40_000] ^= 1;
    assert!(matches!(whole(good.clone(), &changed), Err(Fault::Refused("sha256"))));
    assert!(matches!(whole(good.clone(), &[&file[..], &[0]].concat()), Err(Fault::Refused("trailing"))));
    for length in [0u32, MAX_LENGTH as u32 + 1, u32::MAX] {
        let mut bad = good.clone();
        bad[87..91].copy_from_slice(&length.to_be_bytes());
        assert!(matches!(whole(bad, &file), Err(Fault::Refused("length"))));
    }
}

#[test]
fn an_unwanted_file_is_not_read() {
    let file = vec![5; 200_000];
    let (addr, worker) = answers(vec![told(file.len(), &file).write().unwrap(), file], Duration::ZERO);
    let (result, received) = ask(addr, false);
    assert!(matches!(result, Ok(None)));
    assert_eq!(received, HEAD as u64);
    worker.join().unwrap();
}

#[test]
fn a_cut_a_silence_and_a_drip_end_in_time_and_are_worth_another_try() {
    let file = vec![5; 1_000];
    let head = told(file.len(), &file).write().unwrap();
    let began = Instant::now();
    for (pieces, pause) in [
        (vec![], Duration::ZERO),
        (vec![head[..60].to_vec()], Duration::ZERO),
        (vec![head.clone(), file[..500].to_vec()], Duration::ZERO),
        (vec![Vec::new()], Duration::from_millis(1_200)),
        (head.iter().map(|byte| vec![*byte]).collect(), Duration::from_millis(30)),
        ([vec![head.clone()], file.chunks(1).map(<[u8]>::to_vec).collect()].concat(), Duration::from_millis(5)),
    ] {
        let (addr, worker) = answers(pieces, pause);
        assert!(matches!(ask(addr, true).0, Err(Fault::Broken(_))));
        drop(worker);
    }
    let closed = TcpListener::bind(here()).unwrap().local_addr().unwrap();
    assert!(matches!(ask(closed, true).0, Err(Fault::Broken(_))));
    assert!(began.elapsed() < Duration::from_secs(12));
}

#[test]
fn only_this_device_can_be_named_as_the_source() {
    for good in ["127.0.0.1:1024", "127.0.0.1:19451", "[::1]:65535"] {
        assert_eq!(source(good).map(|addr| addr.to_string()).as_deref(), Some(good));
    }
    for bad in ["", "127.0.0.1", "127.0.0.1:0", "127.0.0.1:1023", "127.0.0.1:65536", "127.0.0.2:2000", "0.0.0.0:2000",
        "192.168.1.5:2000", "[::]:2000", "[::ffff:127.0.0.1]:2000", "localhost:2000", "127.1:2000", " 127.0.0.1:2000",
        "127.0.0.1:2000,127.0.0.1:2001", "http://127.0.0.1:2000", "127.0.0.1:02000"] {
        assert_eq!(source(bad), None, "{bad}");
    }
}

fn wait(client: &mut Client, now: Instant, work: Option<u64>, held: &[[u8; 32]]) -> News {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let news = client.tick(now, work, held.to_vec());
        if matches!(news, News::File(..)) || client.job.is_none() {
            return news;
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_client_asks_only_the_named_source_and_not_too_often() {
    let mut client = Client::default();
    let now = Instant::now();
    assert!(matches!(client.tick(now, None, Vec::new()), News::Nothing));
    assert!(client.job.is_none(), "nobody is asked without a source");

    let server = Server::open(here(), |_, _| true).unwrap();
    let file = vec![3; 5_000];
    let digest = <[u8; 32]>::from(Sha256::digest(&file));
    client.set(Some(server.address()));
    // nothing to give yet: closed without a word, again after 10 s, 60 s, 10 min
    for pause in [10, 60, 600, 600] {
        client.next = None;
        assert!(matches!(wait(&mut client, now, None, &[]), News::Nothing));
        assert_eq!((client.phase, client.next), ("broken", now.checked_add(Duration::from_secs(pause))));
    }
    assert!(matches!(client.tick(now, None, Vec::new()), News::Nothing));
    assert!(client.job.is_none());

    server.put(Some(Served::new(8, [1; 32], 50, file.clone()).unwrap()));
    client.next = None;
    match wait(&mut client, now, Some(49), &[]) {
        News::File(offer, got) => assert_eq!((offer.height, offer.work, got), (8, 50, file.clone())),
        News::Nothing => panic!("no file"),
    }
    assert_eq!(client.received(), (HEAD + file.len()) as u64);
    assert_eq!(server.sent(), client.received());
    // no more work, held already, refused before: only the description is read
    client.judged(digest, false);
    for (work, held) in [(None, vec![]), (Some(50), vec![]), (None, vec![digest])] {
        if work.is_some() || !held.is_empty() {
            client.refused.clear();
        }
        let before = client.received();
        client.next = None;
        assert!(matches!(wait(&mut client, now, work, &held), News::Nothing));
        assert_eq!((client.phase, client.received() - before), ("nothing_new", HEAD as u64));
    }
    // taking the source away ends everything
    client.next = None;
    let _ = client.tick(now, None, Vec::new());
    client.set(None);
    assert!(client.job.is_none() && client.source().is_none());
    assert!(matches!(client.tick(now, None, Vec::new()), News::Nothing));
    assert!(client.job.is_none());
}

#[test]
fn the_server_says_nothing_to_strangers_and_limits_its_guests() {
    let server = Server::open(here(), |_, _| true).unwrap();
    server.put(Some(Served::new(8, [1; 32], 50, vec![3; 100]).unwrap()));
    let talk = |request: &[u8]| {
        let mut stream = TcpStream::connect(server.address()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        stream.write_all(request).unwrap();
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        answer.len()
    };
    assert_eq!(talk(&REQUEST), HEAD + 100);
    for stranger in [*b"GSZK\x02\x01\x07", *b"GSZK\x01\x01\x01", *b"GSZK\x03\x02\x07", *b"GSZK\x03\x01\x08", *b"GET / H"] {
        assert_eq!(talk(&stranger), 0);
    }
    // two silent guests hold both places of this address, but not for long
    let silent = [TcpStream::connect(server.address()).unwrap(), TcpStream::connect(server.address()).unwrap()];
    thread::sleep(Duration::from_millis(300));
    assert_eq!(talk(&REQUEST), 0);
    thread::sleep(ASK);
    assert_eq!(talk(&REQUEST), HEAD + 100);
    drop(silent);
    server.put(None);
    assert_eq!(talk(&REQUEST), 0);
    let addr = server.address();
    drop(server);
    assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err());
    assert!(Served::new(1, [0; 32], 1, Vec::new()).is_err());
    assert!(Served::new(1, [0; 32], 1, vec![0; MAX_LENGTH + 1]).is_err());

    let closed = Server::open(here(), |_, _| false).unwrap();
    closed.put(Some(Served::new(8, [1; 32], 50, vec![3; 100]).unwrap()));
    let mut stream = TcpStream::connect(closed.address()).unwrap();
    let _ = stream.write_all(&REQUEST);
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    assert!(answer.is_empty());
}
