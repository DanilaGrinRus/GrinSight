//! A deterministic local SAM bridge shared by host and transport tests.
use super::{Checked, TestResult};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

// Artificial SAM destinations: 128 repetitions of [0, 0, 1] or [0, 0, 2],
// followed by a key certificate. These are their precomputed b32 names.
pub(super) const NAMES: [&str; 2] = [
    "b4cof74bofaceu4qgyfvsethfwxy44zdprkcs7k63s3qstdfhpza.b32.i2p",
    "efqu3jwuzeji6x5jwcilnakmh2mxx363vxee6pcgm5cqjk6f5zdq.b32.i2p",
];

fn destination(n: usize, private: bool) -> String {
    let head = if n == 0 { "AAAB" } else { "AAAC" };
    let tail = if private {
        "A".repeat(384)
    } else {
        String::new()
    };
    format!("{}BQAEAAcAAA{tail}==", head.repeat(128))
}

#[derive(Default)]
pub(super) struct Router {
    pub(super) generated: usize,
    pub(super) sessions: HashMap<String, usize>,
    pub(super) pending: HashMap<usize, TcpStream>,
    pub(super) connected: usize,
    pub(super) attempts: usize,
    pub(super) refuse: bool,
    pub(super) drop_receipt: bool,
}

pub(super) fn router() -> TestResult<(u16, Arc<Mutex<Router>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").checked()?;
    let port = listener.local_addr().checked()?.port();
    listener.set_nonblocking(true).checked()?;
    let state = Arc::new(Mutex::new(Router::default()));
    let weak = Arc::downgrade(&state);
    thread::spawn(move || {
        while weak.strong_count() > 0 {
            match listener.accept() {
                Ok((stream, _)) => {
                    let Some(shared) = weak.upgrade() else { break };
                    // Shutdown can interrupt any pending command.
                    thread::spawn(move || {
                        let _ = sam(stream, shared);
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(_) => break,
            }
        }
    });
    Ok((port, state))
}

fn sam(mut stream: TcpStream, router: Arc<Mutex<Router>>) -> TestResult {
    stream.set_nonblocking(false).checked()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .checked()?;
    let mut lines = BufReader::new(stream.try_clone().checked()?).lines();
    let hello = lines.next().checked()?.checked()?;
    if !hello.starts_with("HELLO VERSION ") {
        return Err("missing SAM greeting".into());
    }
    writeln!(stream, "HELLO REPLY RESULT=OK VERSION=3.1").checked()?;
    let cmd = lines.next().checked()?.checked()?;
    let attr = |name: &str| {
        cmd.split_whitespace()
            .find_map(|word| word.strip_prefix(name))
            .checked()
    };
    if cmd.starts_with("DEST GENERATE ") {
        let mut state = router.lock().checked()?;
        let n = state.generated;
        state.generated += 1;
        if n >= NAMES.len() {
            return Err("unexpected regeneration".into());
        }
        writeln!(
            stream,
            "DEST REPLY PUB={} PRIV={}",
            destination(n, false),
            destination(n, true)
        )
        .checked()?;
        return Ok(());
    }
    let id = attr("ID=")?;
    if cmd.starts_with("SESSION CREATE ") {
        let key = attr("DESTINATION=")?;
        let n = (0..NAMES.len())
            .find(|&n| destination(n, true) == key)
            .checked()?;
        router.lock().checked()?.sessions.insert(id.to_owned(), n);
        writeln!(stream, "SESSION STATUS RESULT=OK DESTINATION={key}").checked()?;
        stream.set_read_timeout(None).checked()?;
        let _ = stream.read(&mut [0]);
        let mut state = router.lock().checked()?;
        state.sessions.remove(id);
        if !state.sessions.values().any(|&active| active == n) {
            state.pending.remove(&n);
        }
        return Ok(());
    }
    let from = *router.lock().checked()?.sessions.get(id).checked()?;
    if cmd.starts_with("STREAM ACCEPT ") {
        let mut state = router.lock().checked()?;
        if state.sessions.get(id) != Some(&from) {
            return Err("session was closed".into());
        }
        writeln!(stream, "STREAM STATUS RESULT=OK").checked()?;
        state.pending.insert(from, stream);
        return Ok(());
    }
    if !cmd.starts_with("STREAM CONNECT ") {
        return Err("unexpected SAM command".into());
    }
    let to = attr("DESTINATION=")?;
    let n = NAMES.iter().position(|name| *name == to).checked()?;
    let pending = {
        let mut state = router.lock().checked()?;
        state.attempts += 1;
        if state.refuse {
            None
        } else {
            state.pending.remove(&n)
        }
    };
    let Some(mut receiver) = pending else {
        writeln!(stream, "STREAM STATUS RESULT=CANT_REACH_PEER").checked()?;
        return Ok(());
    };
    router.lock().checked()?.connected += 1;
    writeln!(receiver, "{}", destination(from, false)).checked()?;
    writeln!(stream, "STREAM STATUS RESULT=OK").checked()?;
    if router.lock().checked()?.drop_receipt {
        return Ok(());
    }
    let mut input = stream.try_clone().checked()?;
    let mut output = receiver.try_clone().checked()?;
    thread::spawn(move || {
        let _ = io::copy(&mut input, &mut output);
        let _ = output.shutdown(Shutdown::Write);
    });
    let _ = io::copy(&mut receiver, &mut stream);
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}
