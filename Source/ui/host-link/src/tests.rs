use super::*;
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, CheckedError, TestResult};
use std::io::{pipe, BufRead, BufReader, Write};
use std::sync::mpsc;

type FakeHost = (Arc<Client>, mpsc::Receiver<Value>, mpsc::Receiver<Vec<u8>>);

/// A fake host on the other end of two pipes: it hands each request line to
/// `answer`, which writes whatever it wants back.
fn fake(answer: impl Fn(Value, &mut dyn Write) -> TestResult + Send + 'static) -> TestResult<FakeHost> {
    let (to_host_r, to_host_w) = pipe().checked()?;
    let (from_host_r, mut from_host_w) = pipe().checked()?;
    let (raw_tx, raw_rx) = mpsc::channel();
    std::thread::spawn(move || -> TestResult {
        let mut lines = BufReader::new(to_host_r);
        let mut line = Vec::new();
        while lines.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
            let _ = raw_tx.send(line.clone());
            if let Ok(v) = serde_json::from_slice::<Value>(&line) {
                answer(v, &mut from_host_w)?;
                from_host_w.flush().checked()?;
            }
            line.clear();
        }
        Ok(())
    });
    let (note_tx, note_rx) = mpsc::channel();
    let client = Client::start(Box::new(from_host_r), Box::new(to_host_w), Box::new(move |n| {
        let _ = note_tx.send(n);
    }));
    Ok((client, note_rx, raw_rx))
}

fn reply(w: &mut dyn Write, id: &Value, result: Value) -> TestResult {
    writeln!(w, "{}", json!({"jsonrpc":"2.0","id":id,"result":result})).checked()
}

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn a_window_that_failed_to_suspend_cannot_continue_calling_the_host() -> TestResult {
    for state in ["locked", "unlocked"] {
        let (client, _, _) = fake(move |request, writer| {
            let id = request.get("id").checked()?;
            reply(writer, id, json!({ "profile": state }))
        })?;
        let worker = client.clone();
        assert_eq!(client.suspend_window(WAIT).is_ok(), state == "locked");
        assert_eq!(worker.is_closed(), state != "locked");
        if state == "unlocked" {
            assert_eq!(worker.call("paycore.send.prepare", json!({}), WAIT), Err(CallError::Gone));
        }
    }
    Ok(())
}

#[test]
fn an_answer_reaches_its_call_and_a_note_goes_to_the_callback() -> TestResult {
    let (client, notes, _) = fake(|req, w| {
        writeln!(w, "{}", json!({"jsonrpc":"2.0","method":"paycore.event","params":{"source":"chain"}})).checked()?;
        reply(w, req.get("id").checked()?, json!({"method": req.get("method").checked()?}))
    })?;
    let got = client.call("host.status", json!({}), WAIT).checked()?;
    assert_eq!(got.get("method").and_then(Value::as_str), Some("host.status"));
    let note = notes.recv_timeout(WAIT).checked()?;
    assert_eq!(note.get("method").and_then(Value::as_str), Some("paycore.event"));
    Ok(())
}

#[test]
fn answers_out_of_order_find_their_calls() -> TestResult {
    // The host holds the first answer until the second request comes.
    let held = Arc::new(Mutex::new(None::<Value>));
    let (client, _, _) = fake(move |req, w| {
        let mut h = held.lock().checked()?;
        match h.take() {
            None => *h = Some(req.get("id").checked()?.clone()),
            Some(first) => {
                reply(w, req.get("id").checked()?, json!("second"))?;
                reply(w, &first, json!("first"))?;
            }
        }
        Ok(())
    })?;
    let c = client.clone();
    let a = std::thread::spawn(move || c.call("a", json!({}), WAIT));
    std::thread::sleep(Duration::from_millis(100));
    let b = client.call("b", json!({}), WAIT);
    assert_eq!(b.checked()?, json!("second"));
    assert_eq!(a.join().checked()?.checked()?, json!("first"));
    Ok(())
}

#[test]
fn an_error_is_named() -> TestResult {
    let (client, _, _) = fake(|req, w| {
        writeln!(w, "{}", json!({"jsonrpc":"2.0","id":req.get("id").checked()?,"error":{"code":-32043,"message":"wrong password"}})).checked()
    })?;
    let err = client.call("host.unlock", json!({}), WAIT).checked_error()?;
    assert_eq!(err, CallError::Rpc { code: -32043, name: "wrong_password".into(), message: "wrong password".into() });
    Ok(())
}

/// The wallet's own reason for a refusal reaches the window, so that it
/// can say what to do; an empty reason leaves the message.
#[test]
fn the_reason_of_a_refusal_is_kept() -> TestResult {
    let (client, _, _) = fake(|req, w| {
        let reason = if req.get("method").and_then(Value::as_str) == Some("with") { "Tor is not ready yet" } else { "" };
        writeln!(w, "{}", json!({"jsonrpc":"2.0","id":req.get("id").checked()?,"error":{"code":-32011,"message":"refused","data":{"kind":"refused","reason":reason}}})).checked()
    })?;
    let err = client.call("with", json!({}), WAIT).checked_error()?;
    assert_eq!(err, CallError::Rpc { code: -32011, name: "refused".into(), message: "Tor is not ready yet".into() });
    let err = client.call("without", json!({}), WAIT).checked_error()?;
    assert_eq!(err, CallError::Rpc { code: -32011, name: "refused".into(), message: "refused".into() });
    Ok(())
}

#[test]
fn no_answer_is_a_timeout_and_a_late_answer_is_dropped() -> TestResult {
    let (client, _, _) = fake(|req, w| {
        std::thread::sleep(Duration::from_millis(300));
        reply(w, req.get("id").checked()?, json!("late"))
    })?;
    assert_eq!(client.call("slow", json!({}), Duration::from_millis(50)), Err(CallError::Timeout));
    assert!(!client.is_closed());
    // The next call gets its own answer, not the late one.
    assert_eq!(client.call("next", json!({}), WAIT).checked()?, json!("late"));
    assert!(client.link.state.lock().checked()?.pending.is_empty());
    Ok(())
}

/// The fixture waits to flush one ordinary request until the transport is
/// released. Caller deadlines and the transport interruption never wait on
/// the writer's lock.
struct GatedFlush {
    flushing: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
    written: mpsc::Sender<Vec<u8>>,
}

impl Write for GatedFlush {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        self.written.send(line.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flushing.send(()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        self.release.recv_timeout(WAIT).map_err(|_| std::io::ErrorKind::TimedOut)?;
        Ok(())
    }
}

#[test]
fn call_deadline_covers_writing_and_closes_the_transport() -> Result<(), Box<dyn std::error::Error>> {
    let (reader, _output) = pipe()?;
    let (flushing, started) = mpsc::channel();
    let (written, _requests) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (interrupt, interrupted) = mpsc::channel();
    let writer = GatedFlush { flushing, release: gate, written };
    let client = Client::start_with_interrupt(Box::new(reader), Box::new(writer), Box::new(|_| {}), Some(Box::new(move || {
        let _ = release.send(());
        let _ = interrupt.send(());
    })));
    let caller = client.clone();
    let worker = std::thread::spawn(move || caller.call("host.status", json!({}), Duration::from_secs(1)));
    started.recv_timeout(WAIT)?;
    interrupted.recv_timeout(Duration::from_secs(3))?;
    assert_eq!(worker.join().map_err(|_| "caller panicked")?, Err(CallError::Timeout));
    assert_eq!(client.call("host.status", json!({}), WAIT), Err(CallError::Gone));
    Ok(())
}

#[test]
fn an_expired_queued_request_is_never_written() -> Result<(), Box<dyn std::error::Error>> {
    let (reader, mut output) = pipe()?;
    let (flushing, started) = mpsc::channel();
    let (written, requests) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let writer = GatedFlush { flushing, release: gate, written };
    let client = Client::start(Box::new(reader), Box::new(writer), Box::new(|_| {}));
    let caller = client.clone();
    let first = std::thread::spawn(move || caller.call("first", json!({}), WAIT));
    started.recv_timeout(WAIT)?;
    let first_line: Value = serde_json::from_slice(&requests.recv_timeout(WAIT)?)?;
    assert_eq!(client.call("second", json!({}), Duration::from_millis(30)), Err(CallError::Timeout));
    release.send(())?;
    reply(&mut output, first_line.get("id").ok_or("missing id")?, json!("ok"))?;
    assert_eq!(first.join().map_err(|_| "caller panicked")?, Ok(json!("ok")));
    let third = std::thread::spawn(move || client.call("third", json!({}), WAIT));
    let next: Value = serde_json::from_slice(&requests.recv_timeout(WAIT)?)?;
    assert_eq!(next.get("method"), Some(&json!("third")));
    release.send(())?;
    reply(&mut output, next.get("id").ok_or("missing id")?, json!("ok"))?;
    assert_eq!(third.join().map_err(|_| "caller panicked")?, Ok(json!("ok")));
    Ok(())
}

#[test]
fn when_the_host_goes_every_waiting_call_ends() -> TestResult {
    let (to_host_r, to_host_w) = pipe().checked()?;
    let (from_host_r, from_host_w) = pipe().checked()?;
    let client = Client::start(Box::new(from_host_r), Box::new(to_host_w), Box::new(|_| {}));
    let c = client.clone();
    let waiting = std::thread::spawn(move || c.call("x", json!({}), WAIT));
    std::thread::sleep(Duration::from_millis(100));
    drop(from_host_w); // the host's output ends
    assert_eq!(waiting.join().checked()?, Err(CallError::Gone));
    drop(to_host_r);
    assert_eq!(client.call("y", json!({}), WAIT), Err(CallError::Gone));
    assert!(client.is_closed());
    Ok(())
}

#[test]
fn a_line_too_long_is_skipped_and_reading_goes_on() -> TestResult {
    let (client, _, _) = fake(|req, w| {
        let junk = "x".repeat(MAX_LINE.saturating_add(10));
        writeln!(w, "{{\"id\":{},\"result\":\"{junk}\"}}", req.get("id").checked()?).checked()?;
        reply(w, req.get("id").checked()?, json!("ok"))
    })?;
    assert_eq!(client.call("big", json!({}), WAIT).checked()?, json!("ok"));
    Ok(())
}

#[test]
fn several_secrets_go_in_one_proper_line() -> TestResult {
    let (client, _, raw) = fake(|req, w| {
        reply(w, req.get("id").checked()?, req.get("params").checked()?.clone())
    })?;
    let words = "abandon \"ability\" able\u{0}";
    let pass = "p,a:s}s";
    let got = client
        .call_secrets("host.profile.restore", json!({"network": "main", "mnemonic": "not this"}), &[("password", pass), ("mnemonic", words)], WAIT)
        .checked()?;
    assert_eq!(got, json!({"network": "main", "password": pass, "mnemonic": words}));
    let got = client.call_secrets("x", json!(null), &[("a", "1"), ("b", "2")], WAIT).checked()?;
    assert_eq!(got, json!({"a": "1", "b": "2"}));
    let got = client.call_secrets("x", json!({}), &[], WAIT).checked()?;
    assert_eq!(got, json!({}));
    for _ in 0..3 {
        let line = raw.recv_timeout(WAIT).checked()?;
        let _: Value = serde_json::from_slice(&line).checked()?;
        let content = line.strip_suffix(b"\n").checked()?;
        assert!(!content.contains(&b'\n'), "one line");
    }
    Ok(())
}

#[test]
fn a_password_goes_as_a_proper_json_string() -> TestResult {
    let (client, _, raw) = fake(|req, w| {
        reply(w, req.get("id").checked()?, req.get("params").checked()?.clone())
    })?;
    let tricky = "pa\"ss\\word\n€";
    let got = client.call_secret("host.unlock", json!(null), "password", tricky, WAIT).checked()?;
    assert_eq!(got, json!({"password": tricky}));
    let got = client.call_secret("host.profile.create", json!({"network": "test", "password": "not this"}), "password", tricky, WAIT).checked()?;
    assert_eq!(got, json!({"network": "test", "password": tricky}));
    let line = raw.recv_timeout(WAIT).checked()?;
    let _second = raw.recv_timeout(WAIT).checked()?;
    let parsed: Value = serde_json::from_slice(&line).checked()?;
    assert_eq!(parsed.get("method").and_then(Value::as_str), Some("host.unlock"));
    assert_eq!(parsed.get("jsonrpc").and_then(Value::as_str), Some("2.0"));
    let content = line.strip_suffix(b"\n").checked()?;
    assert!(!content.contains(&b'\n'), "one line");
    Ok(())
}

#[test]
fn host_error_names_follow_the_readme() {
    for (code, name) in [(-32040, "locked"), (-32041, "no_profile"), (-32043, "wrong_password"), (-32050, "busy")] {
        assert_eq!(host_error_name(code), name);
    }
    assert_eq!(host_error_name(-1), "");
}


/// A host kept by another process: the window talks over a connected stream,
/// and letting go of it closes the connection, not the host.
#[cfg(unix)]
#[test]
fn a_host_kept_elsewhere_is_attached_and_left_running() -> TestResult {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixStream;
    let (ours, theirs) = UnixStream::pair().checked()?;
    let (closed_tx, closed_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || -> TestResult {
        let mut w = theirs.try_clone().checked()?;
        let mut lines = BufReader::new(theirs).lines();
        while let Some(Ok(line)) = lines.next() {
            let req: Value = serde_json::from_str(&line).checked()?;
            writeln!(w, "{}", json!({"jsonrpc": "2.0", "id": req.get("id").checked()?, "result": {"profile": "unlocked"}})).checked()?;
        }
        // the window let go: the stream ends, and the host is still here
        closed_tx.send(()).checked()
    });
    let host = Host::attach(ours, Box::new(|_| {})).checked()?;
    let client = host.client();
    let status = client.call("host.status", json!({}), WAIT).checked()?;
    assert_eq!(status.get("profile").and_then(Value::as_str), Some("unlocked"));
    drop(client);
    drop(host);
    closed_rx.recv_timeout(WAIT).checked()?;
    Ok(())
}

#[test]
fn service_identity_is_checked_before_creating_the_rpc_client() {
    use std::io::{Error, ErrorKind};
    let mut attached = 0;
    for peer in [Ok(200), Err(Error::from(ErrorKind::NotConnected))] {
        let result = with_service_peer(peer, 100, || { attached += 1; Ok(()) });
        assert!(result.is_err());
    }
    assert_eq!(attached, 0);
    assert!(with_service_peer(Ok(100), 100, || { attached += 1; Ok(()) }).is_ok());
    assert_eq!(attached, 1);
}

// SECURITY PROBE (audit 16.12.2026): a request whose deadline has passed is
// still carried out by the host; the caller who repeats it (a chat message,
// ui/app/src/live/more.rs:99-113) makes the host do it twice.
#[test]
fn sec_probe_expired_request_is_still_executed_by_the_host() -> TestResult {
    let done = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = done.clone();
    let (client, _, _) = fake(move |req, w| {
        // the host is busy longer than the caller waits, then does the work
        if req.get("params").and_then(|p| p.get("n")).and_then(Value::as_u64) == Some(1) {
            std::thread::sleep(Duration::from_millis(400));
        }
        seen.lock().checked()?.push(req.get("params").checked()?.to_string());
        reply(w, req.get("id").checked()?, json!({"sent": true}))
    })?;
    let first = client.call("paycore.messages.send", json!({"key": "npub-test", "text": "pay me back", "n": 1}), Duration::from_millis(100));
    println!("PROBE late: first send -> {first:?}; link closed = {}", client.is_closed());
    // the window keeps the draft and the owner presses «Send» again
    let second = client.call("paycore.messages.send", json!({"key": "npub-test", "text": "pay me back", "n": 2}), WAIT);
    println!("PROBE late: second send (the retry) -> {second:?}");
    let done = done.lock().checked()?.clone();
    println!("PROBE late: the host carried out {} request(s): {done:?}", done.len());
    Ok(())
}

// SECURITY PROBE (audit 16.12.2026): the deadline of a call passing while its
// line is being written interrupts the link (for a spawned host: kills the
// process). Uses a real child process that does not read its input, and
// requests of growing size. Also: how long `Drop for Host` waits and what it
// does to a child that does not leave.
#[test]
fn sec_probe_deadline_during_write_kills_the_wallet_process() -> Result<(), Box<dyn std::error::Error>> {
    let python = std::path::Path::new(r"C:\Users\nurli\AppData\Local\Programs\Python\Python315\python.exe");
    if !python.exists() {
        println!("PROBE kill: no python at {python:?}; NOT RUN");
        return Ok(());
    }
    // a "host" that is busy: it never reads stdin and never answers
    let busy = ["-I".to_string(), "-c".to_string(), "import time; time.sleep(60)".to_string()];
    for kb in [1usize, 4, 16, 64, 128, 256] {
        let host = Host::spawn(python, &busy, Box::new(|_| {}))?;
        let client = host.client();
        let text = "x".repeat(kb.saturating_mul(1024));
        let started = Instant::now();
        let out = client.call("paycore.messages.send", json!({"text": text}), Duration::from_millis(700));
        let took = started.elapsed().as_millis();
        std::thread::sleep(Duration::from_millis(500));
        let child = host.child.as_ref().ok_or("no child")?.clone();
        let exited = child.lock().map_err(|_| "poisoned")?.as_mut().ok_or("taken")?.try_wait()?;
        println!(
            "PROBE kill: request of {kb} KB to a busy host, deadline 700 ms -> {out:?} after {took} ms; half a second later: link closed = {}; child exit status = {:?}",
            client.is_closed(),
            exited.map(|s| s.code())
        );
        // do not wait five seconds per size: end the child ourselves
        if let Some(child) = child.lock().map_err(|_| "poisoned")?.as_mut() {
            let _ = child.kill();
        }
        drop(client);
        drop(host);
    }
    // many small requests to the same busy host: the pipe fills up in the end
    let host = Host::spawn(python, &busy, Box::new(|_| {}))?;
    let client = host.client();
    let text = "x".repeat(900);
    let mut sent = 0usize;
    let mut last = Ok(Value::Null);
    while sent < 400 && !client.is_closed() {
        last = client.call("host.status", json!({"pad": text}), Duration::from_millis(40));
        sent = sent.saturating_add(1);
    }
    std::thread::sleep(Duration::from_millis(500));
    let child = host.child.as_ref().ok_or("no child")?.clone();
    let exited = child.lock().map_err(|_| "poisoned")?.as_mut().ok_or("taken")?.try_wait()?;
    println!(
        "PROBE kill: {sent} timed-out requests of ~1 KB each to one busy host -> last {last:?}; link closed = {}; child exit status = {:?}",
        client.is_closed(),
        exited.map(|s| s.code())
    );
    if let Some(child) = child.lock().map_err(|_| "poisoned")?.as_mut() {
        let _ = child.kill();
    }
    drop(client);
    drop(host);

    // Drop for Host: a child that ignores the end of its input
    let host = Host::spawn(python, &busy, Box::new(|_| {}))?;
    let child = host.child.as_ref().ok_or("no child")?.clone();
    let pid = child.lock().map_err(|_| "poisoned")?.as_ref().ok_or("taken")?.id();
    let started = Instant::now();
    drop(host);
    let taken = child.lock().map_err(|_| "poisoned")?.is_none();
    println!(
        "PROBE kill: dropping Host with a child (pid {pid}) still working took {} ms; child handle taken and killed = {taken}",
        started.elapsed().as_millis()
    );
    Ok(())
}
