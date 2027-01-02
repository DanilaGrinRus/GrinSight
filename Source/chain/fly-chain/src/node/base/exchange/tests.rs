use super::*;
use std::net::Ipv4Addr;

const QUICK: Limits =
    Limits { connect: Duration::from_secs(2), head: Duration::from_millis(600), file: Duration::from_millis(900) };

fn here() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
}

fn at(addr: SocketAddr) -> Source {
    Source::read(&addr.to_string()).unwrap()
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
    let result = fetch(&at(from), &Route::Native, |_| wanted, QUICK, &received, &AtomicBool::new(false));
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
        Ok(Received::File(offer, got)) => assert_eq!((offer, got), (told(file.len(), &file), file.clone())),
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
    assert!(matches!(result, Ok(Received::Skipped(_))));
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
fn a_source_is_one_address_or_one_public_name() {
    for good in ["127.0.0.1:1024", "[::1]:65535", "192.168.1.5:2000", "8.8.8.8:19451", "[2001:db8::7]:19451",
        "points.example.org:19451", "xn--e1afmkfd.xn--p1ai:2000"] {
        assert_eq!(Source::read(good).as_ref().map(Source::text), Some(good));
    }
    assert_eq!(Source::read("Points.Example.ORG:19451"), Source::read("points.example.org:19451"));
    for bad in ["", "127.0.0.1", "127.0.0.1:0", "127.0.0.1:1023", "127.0.0.1:65536", "0.0.0.0:2000", "[::]:2000",
        "224.0.0.1:2000", "255.255.255.255:2000", "[ff02::1]:2000", "[fe80::1%3]:2000", "[::ffff:127.0.0.1]:2000",
        "localhost:2000", "127.1:2000", " 127.0.0.1:2000", "127.0.0.1:2000,127.0.0.1:2001", "http://127.0.0.1:2000",
        "127.0.0.1:02000", "points.example.org", "points.example.org:80", "points.example.org:+2000", "points..org:2000",
        "-a.org:2000", "a_b.org:2000", "user@a.org:2000", "a.org/x:2000", "invalid.onion:2000", "точка.рф:2000"] {
        assert_eq!(Source::read(bad), None, "{bad}");
    }
    let long = format!("{}org:2000", "a.".repeat(130));
    assert_eq!(Source::read(&long), None);
}

#[test]
fn over_tor_nobody_is_asked_before_tor_works_and_home_is_out_of_reach() {
    let folder = tempfile::tempdir().unwrap();
    let route = Route::tor(folder.path().into(), String::new(), Duration::from_secs(1));
    let mut client = Client::default();
    for (text, phase) in [
        ("127.0.0.1:19451", "home_over_tor"), ("192.168.1.5:19451", "home_over_tor"), ("[fd00::5]:19451", "home_over_tor"),
        ("8.8.8.8:19451", "asking"), ("points.example.org:19451", "asking"),
    ] {
        client.set(Source::read(text));
        assert!(matches!(client.tick(&route, Instant::now(), None, Vec::new(), None, None), News::Nothing));
        assert!(client.job.is_none(), "{text}");
        assert_eq!(client.phase, phase, "{text}");
    }
    // the same address is asked as soon as the route is a direct one
    client.set(Source::read("127.0.0.1:19451"));
    let _ = client.tick(&Route::Native, Instant::now(), None, Vec::new(), None, None);
    assert!(client.job.is_some());
}

#[test]
fn a_stopped_request_opens_no_connection() {
    let listener = TcpListener::bind(here()).unwrap();
    listener.set_nonblocking(true).unwrap();
    let from = at(listener.local_addr().unwrap());
    let error = from.connect(&Route::Native, QUICK.connect, &AtomicBool::new(true)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(listener.accept().is_err());
}

fn judge(client: &mut Client, sha256: [u8; 32], verdict: &'static str, refused: bool, now: Instant) {
    client.judging = client.source().cloned().map(|source| (source, false));
    client.judged(sha256, verdict, refused, now);
}

fn wait(client: &mut Client, now: Instant, work: Option<u64>, held: &[[u8; 32]]) -> News {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let news = client.tick(&Route::Native, now, work, held.to_vec(), None, None);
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
    assert!(matches!(client.tick(&Route::Native, now, None, Vec::new(), None, None), News::Nothing));
    assert!(client.job.is_none(), "nobody is asked without a source");

    let server = Server::open(here(), |_, _| true).unwrap();
    let file = vec![3; 5_000];
    let digest = <[u8; 32]>::from(Sha256::digest(&file));
    client.set(Some(at(server.address())));
    // nothing to give yet: closed without a word, again after 10 s, 60 s, 10 min
    for pause in [10, 60, 600, 600] {
        client.own.as_mut().unwrap().next = None;
        assert!(matches!(wait(&mut client, now, None, &[]), News::Nothing));
        assert_eq!((client.phase, client.own.as_ref().unwrap().next), ("broken", now.checked_add(Duration::from_secs(pause))));
    }
    assert!(matches!(client.tick(&Route::Native, now, None, Vec::new(), None, None), News::Nothing));
    assert!(client.job.is_none());

    server.put(Some(Served::new(8, [1; 32], 50, file.clone()).unwrap()));
    client.own.as_mut().unwrap().next = None;
    match wait(&mut client, now, Some(49), &[]) {
        News::File(offer, got) => assert_eq!((offer.height, offer.work, got), (8, 50, file.clone())),
        News::Nothing => panic!("no file"),
    }
    assert_eq!(client.received(), (HEAD + file.len()) as u64);
    assert_eq!(server.sent(), client.received());
    // no more work, held already, refused before: only the description is read
    judge(&mut client, digest, "point_unbalanced", true, now);
    for (work, held) in [(None, vec![]), (Some(50), vec![]), (None, vec![digest])] {
        if work.is_some() || !held.is_empty() {
            client.refused.clear();
        }
        let before = client.received();
        client.own.as_mut().unwrap().next = None;
        assert!(matches!(wait(&mut client, now, work, &held), News::Nothing));
        let said = match (work, held.is_empty()) {
            (None, true) => "point_unbalanced",
            (None, false) => "held",
            _ => "nothing_new",
        };
        assert_eq!((client.phase, client.received() - before), (said, HEAD as u64));
    }
    // refused for the branch the wallet stood on: not at once, and again later
    client.refused.clear();
    judge(&mut client, digest, "point_other_branch", true, now);
    client.own.as_mut().unwrap().next = None;
    assert!(matches!(wait(&mut client, now, None, &[]), News::Nothing));
    client.own.as_mut().unwrap().next = None;
    let later = now.checked_add(CHAIN_VERDICT).unwrap();
    assert!(matches!(wait(&mut client, later, None, &[]), News::File(..)));
    // taking the source away ends everything
    client.own.as_mut().unwrap().next = None;
    let _ = client.tick(&Route::Native, now, None, Vec::new(), None, None);
    client.set(None);
    assert!(client.job.is_none() && client.source().is_none());
    assert!(matches!(client.tick(&Route::Native, now, None, Vec::new(), None, None), News::Nothing));
    assert!(client.job.is_none());
}

#[test]
fn a_source_that_only_sends_what_is_refused_is_asked_ever_more_seldom() {
    let (mut client, now) = (Client::default(), Instant::now());
    client.set(Source::read("192.0.2.1:3000"));
    let hours: Vec<_> = (0..12u8).map(|turn| {
        judge(&mut client, [turn; 32], "point_refused", true, now);
        client.own.as_ref().unwrap().next.unwrap().duration_since(now).as_secs() / 600
    }).collect();
    assert_eq!(hours, [1, 2, 4, 8, 16, 32, 64, 128, 144, 144, 144, 144]);
    judge(&mut client, [99; 32], "in_force", false, now);
    judge(&mut client, [98; 32], "point_refused", true, now);
    assert_eq!(client.own.as_ref().unwrap().next, now.checked_add(HOUR_PART));
}

#[test]
fn a_good_point_refused_for_the_branch_again_is_not_put_off_ever_longer() {
    let (mut client, now) = (Client::default(), Instant::now());
    client.set(Source::read("192.0.2.1:3000"));
    for _ in 0..12 {
        judge(&mut client, [7; 32], "point_other_branch", true, now);
        assert_eq!(client.own.as_ref().unwrap().next, now.checked_add(HOUR_PART));
    }
    // one file after another is a source that only sends what is refused
    judge(&mut client, [8; 32], "point_other_branch", true, now);
    judge(&mut client, [9; 32], "point_other_branch", true, now);
    assert!(client.own.as_ref().unwrap().next > now.checked_add(HOUR_PART));
}

#[test]
fn a_slow_guest_gets_a_large_file_whole() {
    let server = Server::open(here(), |_, _| true).unwrap();
    let file: Vec<u8> = (0..MAX_LENGTH).map(|at| (at % 251) as u8).collect();
    server.put(Some(Served::new(8, [1; 32], 50, file.clone()).unwrap()));
    let mut stream = TcpStream::connect(server.address()).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(&REQUEST).unwrap();
    // nothing is read for longer than any single wait of the server
    thread::sleep(Duration::from_millis(700));
    let mut got = Vec::new();
    let mut part = vec![0; 90_000];
    loop {
        let read = stream.read(&mut part).unwrap();
        if read == 0 { break; }
        got.extend_from_slice(&part[..read]);
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(got.len(), HEAD + file.len());
    assert!(got[HEAD..] == file[..]);
}

#[test]
fn all_guests_share_one_pace_and_a_home_network_is_one_guest() {
    let pace = Pace(Mutex::new(Instant::now()));
    let first = pace.turn(CHUNK);
    let last = (0..64).map(|_| pace.turn(CHUNK)).last().unwrap();
    assert!((last - first).as_millis().abs_diff(1_000) <= 20, "{:?}", last - first);
    let ip = |text: &str| home(text.parse().unwrap());
    assert_eq!(ip("2001:db8:1:2::5"), ip("2001:db8:1:2:ffff::9"));
    assert_ne!(ip("2001:db8:1:2::5"), ip("2001:db8:1:3::5"));
    assert_ne!(ip("192.168.1.5"), ip("192.168.1.6"));
    assert_eq!(ip("::ffff:192.168.1.5"), ip("192.168.1.5"));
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

/// One turn of a wallet at block 10 000 whose point is of block `point`, with
/// what the source asked in it had to say.
fn round(client: &mut Client, now: Instant, work: u64, point: u64) -> News {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let news = client.tick(&Route::Native, now, Some(work), Vec::new(), Some(10_000), Some(point));
        if matches!(news, News::File(..)) || client.job.is_none() {
            return news;
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
}

fn serving(height: u64, work: u64, file: Vec<u8>) -> Server {
    let server = Server::open(here(), |_, _| true).unwrap();
    server.put(Some(Served::new(height, [1; 32], work, file).unwrap()));
    server
}

#[test]
fn a_silent_and_a_wrong_source_do_not_keep_the_good_one_away() {
    let silent = TcpListener::bind(here()).unwrap();
    let nobody = silent.local_addr().unwrap();
    drop(silent);
    let (rubbish, worker) = answers(vec![vec![9; HEAD]], Duration::ZERO);
    let good = serving(9_990, 50, vec![3; 900]);
    let (mut client, now) = (Client::default(), Instant::now());
    client.set_list(vec![at(nobody), at(rubbish), at(good.address())]);
    // not before the wallet stands at the tip, and not while the point is fresh
    for (tip, point) in [(None, Some(1)), (Some(10_000), Some(10_000 - DAY + 1))] {
        assert!(matches!(client.tick(&Route::Native, now, Some(1), Vec::new(), tip, point), News::Nothing));
        assert!(client.job.is_none() && client.round.is_none());
    }
    // the order is random, so it is set here: the last is asked first
    assert!(client.next_listed(now, Some(10_000), Some(1)).is_some());
    client.left = vec![at(good.address()), at(rubbish), at(nobody)];
    for _ in 0..2 {
        assert!(matches!(round(&mut client, now, 1, 1), News::Nothing));
    }
    worker.join().unwrap();
    match round(&mut client, now, 1, 1) {
        News::File(offer, file) => assert_eq!((offer.height, file.len()), (9_990, 900)),
        News::Nothing => panic!("no file"),
    }
    client.judged([5; 32], "in_force", false, now);
    assert_eq!(client.phase, "", "nothing is told of the list");
    // each has its own fault
    let of = |addr: SocketAddr| client.list.iter().find(|one| one.source == at(addr)).unwrap();
    assert_eq!((of(nobody).broken, of(nobody).wrong), (1, 0));
    assert_eq!((of(rubbish).broken, of(rubbish).wrong), (0, 1));
    assert_eq!(of(rubbish).next, now.checked_add(ROUND));
    assert_eq!((of(good.address()).broken, of(good.address()).wrong), (0, 0));
    // asked no more: the point in force is a fresh one, and later the round is not due
    assert!(client.next_listed(now, Some(10_000), Some(9_990)).is_none());
    assert!(client.next_listed(now + ROUND - Duration::from_secs(1), Some(10_000), Some(1)).is_none());
    assert!(client.next_listed(now + ROUND + Duration::from_secs(SPREAD), Some(10_000), Some(1)).is_some());
}

#[test]
fn a_liar_does_not_close_a_good_file_to_the_others() {
    let file = vec![3; 900];
    let digest = <[u8; 32]>::from(Sha256::digest(&file));
    // the same file under another height, and as it is
    let (liar, honest) = (serving(9_999, 60, file.clone()), serving(9_990, 50, file));
    let (mut client, now) = (Client::default(), Instant::now());
    client.set_list(vec![at(liar.address()), at(honest.address())]);
    assert!(client.next_listed(now, Some(10_000), Some(1)).is_some());
    client.left = vec![at(honest.address()), at(liar.address())];
    assert!(matches!(round(&mut client, now, 1, 1), News::File(..)));
    client.judged(digest, "point_described", true, now);
    assert!(client.refused.is_empty());
    match round(&mut client, now, 1, 1) {
        News::File(offer, _) => assert_eq!(offer.height, 9_990),
        News::Nothing => panic!("the good file is closed"),
    }
    client.judged(digest, "in_force", false, now);
    let wrong: Vec<_> = client.list.iter().map(|one| one.wrong).collect();
    assert_eq!(wrong, [1, 0]);
    // a file that fails itself is closed to all
    client.left = vec![at(honest.address())];
    assert!(matches!(round(&mut client, now, 1, 1), News::File(..)));
    client.judged(digest, "point_refused", true, now);
    client.left = vec![at(honest.address())];
    assert!(matches!(round(&mut client, now, 1, 1), News::Nothing));
}

#[test]
fn a_name_that_leads_home_is_not_connected() {
    let home: Vec<SocketAddr> = ["127.0.0.1:3000", "192.168.1.5:3000", "10.1.2.3:3000", "172.16.0.9:3000", "169.254.1.1:3000", "100.64.0.1:3000",
        "0.0.0.0:3000", "[::1]:3000", "[fd00::5]:3000", "[fe80::1]:3000", "[::ffff:192.168.1.5]:3000"].iter().map(|text| text.parse().unwrap()).collect();
    let public: SocketAddr = "8.8.8.8:3000".parse().unwrap();
    let name = Source::read("points.example.org:3000").unwrap();
    assert!(name.kept(home.clone()).is_empty());
    assert_eq!(name.kept([home.as_slice(), &[public]].concat()), [public]);
    // an address of the home network is asked when the owner typed it in
    assert_eq!(Source::read("192.168.1.5:3000").unwrap().kept(vec![home[1]]), [home[1]]);
}

#[test]
fn a_silent_source_is_asked_again_but_three_requests_are_a_round() {
    let server = Server::open(here(), |_, _| true).unwrap();
    let (mut client, now) = (Client::default(), Instant::now());
    client.set_list(vec![at(server.address())]);
    let at_second = |second: u64| now + Duration::from_secs(second);
    let broken = |client: &Client| client.list[0].broken;
    // nothing to give: asked at once, after 10 s and after 60 s, and then no more
    for (second, requests) in [(0, 1), (9, 1), (10, 2), (69, 2), (70, 3), (700, 3), (20_000, 3)] {
        assert!(matches!(round(&mut client, at_second(second), 1, 1), News::Nothing));
        assert_eq!(broken(&client), requests, "{second} s");
    }
    // the next round begins anew
    let _ = round(&mut client, now + ROUND + Duration::from_secs(SPREAD), 1, 1);
    assert_eq!((broken(&client), client.requests), (4, 1));
}

#[test]
fn an_old_point_lets_the_next_source_be_asked_and_three_are_the_most() {
    let servers: Vec<_> = (0..5u8).map(|i| serving(8_000 + u64::from(i), 50 + u64::from(i), vec![i; 500])).collect();
    let (mut client, now) = (Client::default(), Instant::now());
    client.set_list(servers.iter().map(|server| at(server.address())).collect());
    let mut taken = 0;
    for _ in 0..8 {
        if let News::File(offer, _) = round(&mut client, now, 1, 1) {
            client.judged(offer.sha256, "in_force", false, now);
            taken += 1;
        }
    }
    assert_eq!(taken, AT_ONCE, "all are older than a day: three in a round and no more");
    assert_eq!(servers.iter().filter(|server| server.sent() > 0).count(), AT_ONCE);
}

#[test]
fn the_own_source_comes_first_and_stays_when_the_list_is_switched_off() {
    let (own, other) = (serving(9_990, 50, vec![1; 500]), serving(9_991, 51, vec![2; 500]));
    let (mut client, now) = (Client::default(), Instant::now());
    client.set(Some(at(own.address())));
    client.set_list(vec![at(own.address()), at(other.address())]);
    let News::File(offer, _) = round(&mut client, now, 1, 1) else { panic!("no file") };
    assert_eq!(offer.height, 9_990);
    client.judged(offer.sha256, "point_refused", true, now);
    // the own one is not asked a second time as one of the list
    let News::File(offer, _) = round(&mut client, now, 1, 1) else { panic!("no file") };
    assert_eq!(offer.height, 9_991);
    client.judged(offer.sha256, "point_refused", true, now);
    assert!(matches!(round(&mut client, now, 1, 1), News::Nothing));
    assert_eq!(client.phase, "point_refused");
    client.set_list(Vec::new());
    let later = now + ROUND * 2;
    let sent = other.sent();
    let _ = round(&mut client, later, 1, 1);
    let _ = round(&mut client, later, 1, 1);
    assert_eq!(other.sent(), sent);
    assert!(own.sent() > 0 && client.source() == Some(&at(own.address())));
}

#[test]
fn switching_the_list_off_ends_what_is_under_way() {
    let listener = TcpListener::bind(here()).unwrap();
    let (mut client, now) = (Client::default(), Instant::now());
    client.set_list(vec![at(listener.local_addr().unwrap())]);
    let _ = client.tick(&Route::Native, now, Some(1), Vec::new(), Some(10_000), Some(1));
    // it is connected and waits for an answer
    let (mut guest, _) = listener.accept().unwrap();
    guest.read_exact(&mut [0; REQUEST.len()]).unwrap();
    client.set_list(Vec::new());
    assert!(client.job.is_none());
    guest.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    assert!(!matches!(guest.read(&mut [0; 1]), Err(error) if waits(&error)), "the connection is closed");
    assert!(matches!(client.tick(&Route::Native, now, Some(1), Vec::new(), Some(10_000), Some(1)), News::Nothing));
    assert!(client.job.is_none());
}

#[test]
fn the_list_of_the_program_names_public_sources_only() {
    let read = source_text::listed;
    assert_eq!(read("# nobody\n\n"), Ok(Vec::new()));
    assert_eq!(read(" Points.Example.org:19451 \n8.8.8.8:3000").unwrap(), ["points.example.org:19451", "8.8.8.8:3000"]);
    for bad in ["127.0.0.1:3000", "192.168.1.2:3000", "10.0.0.1:3000", "[::1]:3000", "8.8.8.8:80", "http://a.org:3000", "a.onion:3000",
        "a.org:3000\na.org:3000", "a.org"] {
        assert!(read(bad).is_err(), "{bad}");
    }
    let many = |count: usize| (0..count).map(|i| format!("p{i}.example.org:3000\n")).collect::<String>();
    assert!(read(&many(LISTED_MOST)).is_ok() && read(&many(LISTED_MOST + 1)).is_err());
    let _ = Source::listed();
}

/// The list asked over Tor alone: the file comes whole and its receipt is good.
#[test]
#[ignore = "starts Tor; needs GRINSIGHT_TRIAL_SOURCES"]
fn a_point_comes_from_the_named_nodes_over_tor() {
    let list = Source::listed();
    assert!(!list.is_empty());
    let state = tempfile::tempdir().unwrap();
    let none = fly_chain_tor::TorBridges::parse("").unwrap();
    let route = Route::probe_tor(state.path().to_owned(), none, Duration::from_secs(180)).unwrap();
    assert!(route.is_tor());
    println!("Tor is ready");
    let mut came = 0;
    for source in list {
        // a circuit of Tor may fail by itself: what came of each try is told
        for turn in 1..=6 {
            let began = Instant::now();
            match fetch(&source, &route, |_| true, OVER_TOR, &AtomicU64::new(0), &AtomicBool::new(false)) {
                Ok(Received::File(offer, file)) => {
                    let point = base_point::BasePoint::open(&file).unwrap();
                    assert_eq!((point.height(), point.hash(), point.work()), (offer.height, offer.hash, offer.work));
                    println!("try {turn}: the point of block {} and {} bytes after {:?}", offer.height, file.len(), began.elapsed());
                    came += 1;
                    break;
                }
                Ok(Received::Skipped(_)) => unreachable!("every file is wanted"),
                Err(why) => println!("try {turn}: {why:?} after {:?}", began.elapsed()),
            }
        }
    }
    assert!(came > 0);
}

const LISTED_MOST: usize = source_text::LISTED;
