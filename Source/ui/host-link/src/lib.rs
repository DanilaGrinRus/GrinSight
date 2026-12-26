//! Talking to `fly-paycore-host`: JSON-RPC 2.0, one line per request and one
//! per answer, on the host's standard input and output (paycore/host/README.md).
//!
//! Answers are matched to requests by id. Lines without an id are
//! notifications (`paycore.event`, `host.events_dropped`) and go to a
//! callback. When the host goes away every waiting call ends with
//! [`CallError::Gone`]. A password is written straight into the request line
//! and the buffer is wiped after writing; no other copy is kept here.
//! The assembled reply line is wiped after parsing. Secret fields are
//! scrubbed when their parsed reply cannot be delivered.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    missing_docs
)]

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

/// Longest line read from the host; longer lines are skipped (the host's
/// own limit for a request is 257 KB). The list of outputs of a wallet that
/// received thousands of payments, or a long conversation, is over 1 MiB.
pub const MAX_LINE: usize = 8 << 20;

/// Why a call has no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// The host answered with an error: its code, the name the host gives it
    /// (`wrong_password`, `locked`, …) and its message.
    Rpc {
        /// JSON-RPC error code.
        code: i64,
        /// The host's name for it, or empty.
        name: String,
        /// The message, as the host wrote it.
        message: String,
    },
    /// The write queue was full or the request or answer did not finish in time.
    Timeout,
    /// The host's output ended or the request could not be written.
    Gone,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Rpc { name, message, .. } if !name.is_empty() => write!(f, "{name}: {message}"),
            CallError::Rpc { code, message, .. } => write!(f, "{code}: {message}"),
            CallError::Timeout => write!(f, "the wallet process did not answer in time"),
            CallError::Gone => write!(f, "the wallet process is not running"),
        }
    }
}

const WRITE_QUEUE: usize = 32;

struct Request {
    id: u64,
    line: Zeroizing<Vec<u8>>,
    started: Instant,
    wait: Duration,
}

struct Waiting {
    request: Option<Request>,
    reply: Sender<Result<Value, CallError>>,
}

#[derive(Default)]
struct Connection {
    outbox: Option<SyncSender<u64>>,
    pending: HashMap<u64, Waiting>,
    writing: Option<u64>,
}

impl Connection {
    fn close(&mut self) {
        self.outbox = None;
        for (_, waiter) in self.pending.drain() {
            let _ = waiter.reply.send(Err(CallError::Gone));
        }
    }
}

type Interrupt = Box<dyn Fn() + Send + Sync>;

struct Link {
    state: Mutex<Connection>,
    interrupt: Option<Interrupt>,
}

impl Link {
    fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.close();
        }
    }

    fn interrupt(&self) {
        if let Some(interrupt) = &self.interrupt {
            interrupt();
        }
    }
}

/// A connection to a JSON-RPC peer over a pair of byte streams.
pub struct Client {
    link: Arc<Link>,
    next: AtomicU64,
}

impl Client {
    /// A terminal stream failure. An RPC deadline does not close the link.
    pub fn is_closed(&self) -> bool {
        self.link.state.lock().map_or(true, |state| state.outbox.is_none())
    }

    /// Withdraw the window's authority without terminating the service. If the
    /// barrier is not acknowledged, retire every clone of this window's link.
    #[cfg(any(target_os = "android", test))]
    pub fn suspend_window(&self, wait: Duration) -> Result<Value, CallError> {
        let result = self.call("host.window.suspend", json!({}), wait);
        if matches!(result.as_ref().ok().and_then(|v| v.get("profile")).and_then(Value::as_str), Some("locked" | "none")) {
            return result;
        }
        self.link.close();
        self.link.interrupt();
        Err(CallError::Gone)
    }

    /// Starts a reader and an independent writer for the JSON-RPC streams.
    pub fn start(reader: Box<dyn Read + Send>, writer: Box<dyn Write + Send>, on_note: Box<dyn Fn(Value) + Send>) -> Arc<Client> {
        Self::start_with_interrupt(reader, writer, on_note, None)
    }

    fn start_with_interrupt(
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        on_note: Box<dyn Fn(Value) + Send>,
        interrupt: Option<Interrupt>,
    ) -> Arc<Client> {
        let (outbox, inbox) = sync_channel(WRITE_QUEUE);
        let link = Arc::new(Link {
            state: Mutex::new(Connection { outbox: Some(outbox), ..Connection::default() }),
            interrupt,
        });
        let read_link = link.clone();
        std::thread::spawn(move || read_loop(reader, &read_link, on_note.as_ref()));
        let write_link = link.clone();
        std::thread::spawn(move || write_loop(writer, inbox, &write_link));
        Arc::new(Client { link, next: AtomicU64::new(1) })
    }

    /// Calls `method` with a deadline covering queueing, writing and the answer.
    pub fn call(&self, method: &str, params: Value, wait: Duration) -> Result<Value, CallError> {
        let started = Instant::now();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut line = Zeroizing::new(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string().into_bytes());
        line.push(b'\n');
        let result = self.send(Request { id, line, started, wait });
        note(method, started, &result);
        result
    }

    /// Calls `method` with ordinary `params` (an object, or null) and one
    /// secret parameter `key` (a password). The request line is built here
    /// and wiped after it is written.
    pub fn call_secret(&self, method: &str, params: Value, key: &str, secret: &str, wait: Duration) -> Result<Value, CallError> {
        self.call_secrets(method, params, &[(key, secret)], wait)
    }

    /// Like [`Client::call_secret`] with several secret parameters (a
    /// password and the words of a wallet). Each is written straight into the
    /// request line, which is wiped after it is written.
    pub fn call_secrets(&self, method: &str, params: Value, secrets: &[(&str, &str)], wait: Duration) -> Result<Value, CallError> {
        let started = Instant::now();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut fields = match params {
            Value::Object(map) => map,
            Value::Null => serde_json::Map::new(),
            _ => return Err(CallError::Gone),
        };
        for (key, _) in secrets {
            fields.remove(*key);
        }
        let head = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": Value::Object(fields) }).to_string();
        // `head` ends with "}}": the params object and the request. Reopen
        // the params object and add the secrets as its last fields.
        let Some(open) = head.strip_suffix("}}") else {
            return Err(CallError::Gone);
        };
        // Reserve space before writing secrets, including JSON's longest
        // escape, so a later parameter cannot reallocate the buffer.
        let capacity = secrets.iter().fold(head.len().saturating_add(1), |total, (key, secret)| {
            total.saturating_add(key.len().saturating_add(secret.len()).saturating_mul(6)).saturating_add(6)
        });
        let mut line = Zeroizing::new(Vec::with_capacity(capacity));
        line.extend_from_slice(open.as_bytes());
        let mut first = open.ends_with('{');
        for (key, secret) in secrets {
            if !first {
                line.push(b',');
            }
            first = false;
            serde_json::to_writer(&mut *line, key).map_err(|_| CallError::Gone)?;
            line.push(b':');
            serde_json::to_writer(&mut *line, secret).map_err(|_| CallError::Gone)?;
        }
        line.extend_from_slice(b"}}\n");
        let result = self.send(Request { id, line, started, wait });
        note(method, started, &result);
        result
    }

    fn send(&self, request: Request) -> Result<Value, CallError> {
        let Request { id, started, wait, .. } = request;
        if started.elapsed() >= wait {
            return Err(CallError::Timeout);
        }
        let (tx, rx) = channel();
        {
            let mut state = self.link.state.lock().map_err(|_| CallError::Gone)?;
            let outbox = state.outbox.as_ref().ok_or(CallError::Gone)?;
            match outbox.try_send(id) {
                Ok(()) => { state.pending.insert(id, Waiting { request: Some(request), reply: tx }); }
                Err(TrySendError::Full(_)) => return Err(CallError::Timeout),
                Err(TrySendError::Disconnected(_)) => return Err(CallError::Gone),
            }
        }
        match rx.recv_timeout(wait.saturating_sub(started.elapsed())) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Disconnected) => Err(CallError::Gone),
            Err(RecvTimeoutError::Timeout) => {
                let mut state = self.link.state.lock().map_err(|_| CallError::Gone)?;
                if state.writing == Some(id) && state.outbox.is_some() {
                    // A partially written line cannot be withdrawn or
                    // followed by another request on the same connection.
                    state.close();
                    drop(state);
                    let link = self.link.clone();
                    let _ = std::thread::Builder::new().spawn(move || link.interrupt());
                } else {
                    state.pending.remove(&id);
                }
                Err(CallError::Timeout)
            }
        }
    }
}

/// The debug log of a call (`GRINSIGHT_LOG=ui=...`): the method, how long
/// it took and how it ended. Never the parameters, the answer or the
/// host's message: only the error's name and code.
fn note(method: &str, started: Instant, result: &Result<Value, CallError>) {
    let ms = started.elapsed().as_millis();
    match result {
        Ok(_) => fly_debug_log::dlog!(Ui, Trace, "call {method} ok {ms} ms"),
        Err(CallError::Rpc { code, name, .. }) => fly_debug_log::dlog!(Ui, Debug, "call {method} refused {name} ({code}) {ms} ms"),
        Err(CallError::Timeout) => fly_debug_log::dlog!(Ui, Warn, "call {method} timed out after {ms} ms"),
        Err(CallError::Gone) => fly_debug_log::dlog!(Ui, Warn, "call {method}: the wallet process is gone ({ms} ms)"),
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.link.close();
    }
}

fn write_loop(mut writer: Box<dyn Write + Send>, inbox: Receiver<u64>, link: &Link) {
    while let Ok(id) = inbox.recv() {
        let line = {
            let Ok(mut state) = link.state.lock() else { return };
            if state.outbox.is_none() {
                return;
            }
            let Some(Request { line, started, wait, .. }) =
                state.pending.get_mut(&id).and_then(|waiting| waiting.request.take()) else { continue };
            if started.elapsed() >= wait {
                if let Some(waiter) = state.pending.remove(&id) {
                    let _ = waiter.reply.send(Err(CallError::Timeout));
                }
                continue;
            }
            state.writing = Some(id);
            line
        };
        let written = writer.write_all(&line).and_then(|()| writer.flush());
        drop(line);
        let Ok(mut state) = link.state.lock() else { return };
        state.writing = None;
        if written.is_err() {
            let was_open = state.outbox.is_some();
            state.close();
            drop(state);
            if was_open {
                link.interrupt();
            }
            return;
        }
    }
}

fn read_loop(reader: Box<dyn Read + Send>, link: &Link, on_note: &(dyn Fn(Value) + Send)) {
    let mut reader = BufReader::new(reader);
    let mut buf = Zeroizing::new(Vec::new());
    loop {
        match read_line_bounded(&mut reader, &mut buf) {
            Ok(None) | Err(_) => break,
            Ok(Some(false)) => continue, // too long: skipped
            Ok(Some(true)) => {}
        }
        let parsed = serde_json::from_slice::<Value>(&buf);
        buf.as_mut_slice().zeroize();
        buf.clear();
        let Ok(mut message) = parsed else {
            continue;
        };
        let Ok(mut state) = link.state.lock() else {
            wipe_private_reply(&mut message);
            return;
        };
        if state.outbox.is_none() {
            wipe_private_reply(&mut message);
            return;
        }
        match message.get("id").and_then(Value::as_u64) {
            Some(id) => {
                let waiter = state.pending.remove(&id);
                drop(state);
                if let Some(waiter) = waiter {
                    if let Err(undelivered) = waiter.reply.send(outcome(&mut message)) {
                        if let Ok(mut result) = undelivered.0 {
                            wipe_private_result(&mut result);
                        }
                    }
                }
                wipe_private_reply(&mut message);
            }
            None if message.get("method").is_some() => {
                drop(state);
                on_note(message);
            }
            None => wipe_private_reply(&mut message),
        }
    }
    // The host is gone: wake everyone still waiting.
    fly_debug_log::dlog!(Ui, Info, "the wallet process's output ended");
    if let Ok(mut state) = link.state.lock() {
        let interrupted_write = state.outbox.is_some() && state.writing.is_some();
        state.close();
        drop(state);
        if interrupted_write {
            link.interrupt();
        }
    }
}

/// Reads one line into `buf` without the newline. `None` at the end of
/// input; `Some(false)` when the line was longer than [`MAX_LINE`] and was
/// skipped.
fn read_line_bounded(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    let mut too_long = false;
    let mut any = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(if any { Some(!too_long) } else { None });
        }
        any = true;
        let (part, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(at) => (chunk.get(..at).unwrap_or_default(), Some(at)),
            None => (chunk, None),
        };
        if !too_long {
            if buf.len().saturating_add(part.len()) > MAX_LINE {
                too_long = true;
                buf.as_mut_slice().zeroize();
                buf.clear();
            } else {
                buf.extend_from_slice(part);
            }
        }
        let used = done.map_or(chunk.len(), |at| at.saturating_add(1));
        reader.consume(used);
        if done.is_some() {
            return Ok(Some(!too_long));
        }
    }
}

fn wipe_private_result(value: &mut Value) {
    for field in ["mnemonic", "private_key", "nsec"] {
        if let Some(Value::String(secret)) = value.get_mut(field) {
            secret.zeroize();
        }
    }
}

fn wipe_private_reply(message: &mut Value) {
    if let Some(result) = message.get_mut("result") {
        wipe_private_result(result);
    }
}

fn outcome(message: &mut Value) -> Result<Value, CallError> {
    if let Some(error) = message.get("error") {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
        // the wallet's reason, where it gives one: fixed words of its own
        // that say why ("Tor is not ready yet"); otherwise the message
        let reason = error.get("data").and_then(|d| d.get("reason")).and_then(Value::as_str).filter(|r| !r.is_empty());
        let message = reason.or_else(|| error.get("message").and_then(Value::as_str)).unwrap_or("").to_string();
        let name = error
            .get("data")
            .and_then(|d| d.get("name").or_else(|| d.get("kind")))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| host_error_name(code).to_string());
        return Err(CallError::Rpc { code, name, message });
    }
    Ok(message.get_mut("result").map(Value::take).unwrap_or(Value::Null))
}

#[test]
fn secret_result_is_moved_and_abandoned_results_are_cleared() -> Result<(), CallError> {
    let mut reply = json!({"id": 1, "result": {"private_key": "test-only reply", "nsec": "test-only key"}});
    let mut result = outcome(&mut reply)?;
    assert_eq!(reply.get("result"), Some(&Value::Null));
    assert_eq!(result.get("private_key").and_then(Value::as_str), Some("test-only reply"));
    wipe_private_result(&mut result);
    assert_eq!(result.get("private_key").and_then(Value::as_str), Some(""));
    assert_eq!(result.get("nsec").and_then(Value::as_str), Some(""));
    Ok(())
}

/// Names of the host's own error codes (paycore/host/README.md).
pub fn host_error_name(code: i64) -> &'static str {
    match code {
        -32040 => "locked",
        -32041 => "no_profile",
        -32042 => "profile_exists",
        -32043 => "wrong_password",
        -32044 => "guard",
        -32045 => "already_unlocked",
        -32046 => "bad_mnemonic",
        -32047 => "no_journal",
        -32048 => "profile_damaged",
        -32049 => "profile_io",
        -32050 => "busy",
        _ => "",
    }
}

/// The host process with its client. Dropping it closes the host's input:
/// the host locks the profile and exits.
pub struct Host {
    client: Arc<Client>,
    /// The process, when this window started it.
    child: Option<Arc<Mutex<Option<Child>>>>,
    /// The connection, when another process keeps the host (Android's
    /// service); closing it leaves the host running.
    #[cfg(unix)]
    socket: Option<std::os::unix::net::UnixStream>,
}

// Keep the identity decision before constructing a JSON-RPC client.
#[cfg(any(test, target_os = "android"))]
fn with_service_peer<T>(
    peer_uid: std::io::Result<u32>,
    own_uid: u32,
    attach: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T> {
    if peer_uid? != own_uid {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    attach()
}

impl Host {
    /// Starts `program` with `args` (none of them secret).
    pub fn spawn(program: &std::path::Path, args: &[String], on_note: Box<dyn Fn(Value) + Send>) -> std::io::Result<Host> {
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                fly_debug_log::dlog!(Ui, Error, "the wallet process did not start: {:?}", error.kind());
                return Err(error);
            }
        };
        fly_debug_log::dlog!(Ui, Info, "the wallet process started (pid {})", child.id());
        let stdout = child.stdout.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
        let stdin = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
        let child = Arc::new(Mutex::new(Some(child)));
        let watched = child.clone();
        let client = Client::start_with_interrupt(Box::new(stdout), Box::new(stdin), on_note, Some(Box::new(move || {
            if let Ok(mut child) = watched.lock() {
                if let Some(child) = child.as_mut() {
                    let _ = child.kill();
                }
            }
        })));
        Ok(Host {
            client,
            child: Some(child),
            #[cfg(unix)]
            socket: None,
        })
    }

    /// Talks to a host another process keeps, over a connected stream (the
    /// same lines as over a pipe). Dropping the `Host` closes the connection
    /// only; the host goes on.
    #[cfg(unix)]
    pub fn attach(stream: std::os::unix::net::UnixStream, on_note: Box<dyn Fn(Value) + Send>) -> std::io::Result<Host> {
        let reader = stream.try_clone()?;
        let writer = stream.try_clone()?;
        let closer = stream.try_clone()?;
        let client = Client::start_with_interrupt(Box::new(reader), Box::new(writer), on_note, Some(Box::new(move || {
            let _ = closer.shutdown(std::net::Shutdown::Both);
        })));
        Ok(Host { client, child: None, socket: Some(stream) })
    }

    /// Connects to the host the app's service keeps on Android: an abstract
    /// local socket that only this app's own processes are let through (the
    /// service checks the caller's uid).
    #[cfg(target_os = "android")]
    pub fn connect_service(name: &str, on_note: Box<dyn Fn(Value) + Send>) -> std::io::Result<Host> {
        use std::os::android::net::SocketAddrExt;
        let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
        let stream = std::os::unix::net::UnixStream::connect_addr(&addr)?;
        let peer = rustix::net::sockopt::socket_peercred(&stream)
            .map(|cred| cred.uid.as_raw()).map_err(std::io::Error::from);
        with_service_peer(peer, rustix::process::getuid().as_raw(), || Host::attach(stream, on_note))
    }

    /// The JSON-RPC client.
    pub fn client(&self) -> Arc<Client> {
        self.client.clone()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.client.link.close();
        #[cfg(unix)]
        if let Some(socket) = self.socket.take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
        let Some(mut child) = self.child.as_ref().and_then(|child| child.lock().ok()?.take()) else { return };
        for _ in 0..50 {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests;
