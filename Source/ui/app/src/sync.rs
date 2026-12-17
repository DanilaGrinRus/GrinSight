//! What the main screen says about following the chain, and the list of
//! troubles with two lines of help each (interface, О14 and О15).
//!
//! Everything here is worked out from what the wallet process already
//! answers (`host.status`, `paycore.wallet.chain_status`,
//! `paycore.search.status`): nothing is guessed, and
//! a number the wallet did not give is shown as a dash, not as zero.

use crate::{fill, tr};
#[cfg(not(target_os = "android"))]
use crate::app_layout::Notice;
#[cfg(not(target_os = "android"))]
use std::cell::Cell;

#[cfg(not(target_os = "android"))]
thread_local! {
    static LAYOUT_NOTICE: Cell<Option<Notice>> = const { Cell::new(None) };
}

#[cfg(not(target_os = "android"))]
pub(crate) fn set_layout_notice(notice: Option<Notice>) {
    LAYOUT_NOTICE.set(notice);
}

#[cfg(not(target_os = "android"))]
fn layout_notice_row(notice: Notice) -> Row {
    let text = match notice {
        Notice::Occupied => tr(
            "The new wallet folder belongs to another installation. Using the previous folder.",
            "Новая папка кошелька занята другой установкой. Используется прежняя папка.",
        ),
        Notice::Deferred => tr(
            "The wallet folder move is paused. Close other copies and restart GrinSight.",
            "Перенос папки кошелька приостановлен. Закройте другие копии и перезапустите GrinSight.",
        ),
        Notice::SharedGuards => tr(
            "The wallet keeps its previous folder: other wallet profiles share it. Nothing to do.",
            "Кошелёк остаётся в прежней папке: её используют и другие профили. Делать ничего не нужно.",
        ),
    };
    // only a folder that could not be taken asks for something
    let tone = if matches!(notice, Notice::SharedGuards) { 0 } else { 2 };
    row(tr("Wallet storage", "Файлы кошелька"), text.into(), tone)
}

/// A historical first-arrival timeline, independent of the current verification verdict.
/// 0.5.1G: said in seconds, the wallet first, then each stage of the run.
pub(crate) fn phase_summary(value: &serde_json::Value) -> Option<String> {
    let phases = value.as_object()?;
    let mark = |key: &str| -> Option<(u64, u64, u64)> {
        let mark = phases.get(key)?;
        Some((mark.get("elapsed_ms")?.as_u64()?, mark.get("p2p_payload_bytes")?.as_u64()?, mark.get("peers")?.as_u64()?))
    };
    let stages = [
        ("peer", tr("first peer", "первый пир")),
        ("headers", tr("headers", "заголовки")),
        ("state", tr("state", "состояние")),
        ("blocks", tr("blocks", "блоки")),
        ("quorum", tr("quorum", "кворум")),
    ];
    let wallet = mark("wallet");
    if wallet.is_none() && stages.iter().all(|(key, _)| mark(key).is_none()) { return None; }
    let seconds = |ms: u64| {
        let tenths = ms.saturating_add(50) / 100;
        format!("{}{}{} {}", tenths / 10, tr(".", ","), tenths % 10, tr("s", "с"))
    };
    let head = match wallet {
        Some((ms, _, _)) => fill(tr("Wallet ready in {}", "Кошелёк готов за {}"), &[&seconds(ms)]),
        None => tr("The wallet is not ready yet", "Кошелёк ещё не готов").to_owned(),
    };
    let mut line = head;
    for (key, name) in stages {
        line.push_str(" · ");
        line.push_str(name);
        line.push(' ');
        line.push_str(&mark(key).map_or_else(|| "—".to_owned(), |(ms, _, _)| seconds(ms)));
    }
    let last = wallet.or_else(|| stages.iter().rev().find_map(|(key, _)| mark(key)));
    if let Some((_, bytes, peers)) = last {
        if bytes > 0 {
            let kib = bytes.div_ceil(1024);
            let size = if kib < 1024 { format!("{} {}", spaced(kib), tr("KB", "КБ")) }
                else { format!("{}{}{} {}", kib / 1024, tr(".", ","), (kib % 1024).saturating_mul(10) / 1024, tr("MB", "МБ")) };
            line.push_str(&fill(tr(" · data {}", " · данные {}"), &[&size]));
        }
        line.push_str(&fill(tr(" · peers {}", " · пиров {}"), &[&peers.to_string()]));
    }
    Some(line)
}

/// One of the wallet's helper processes as `host.status` describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Part {
    pub configured: bool,
    /// `none`, `starting`, `ready`, `down`.
    pub phase: String,
    /// Why the process does not work, in its own words.
    pub error: String,
    /// What a working process says about itself, in its own words. The
    /// delivery process names what hinders it; the chain process describes
    /// its whole state, hindered or not.
    pub problem: String,
    pub starts: u64,
}

/// The search for outputs older than the wallet's blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Search {
    /// `none`, `reading`, `done`.
    pub state: String,
    pub next: Option<u64>,
    pub pieces: u64,
    pub found: u64,
    pub gone: u64,
}

impl Search {
    pub(crate) fn fraction(&self) -> Option<f32> {
        let next = self.next?;
        (self.state == "reading" && self.pieces > 0 && next <= self.pieces)
            .then(|| next as f32 / self.pieces as f32)
    }
}

/// 0.5.3: the first arrival at each step of this run, in the order the
/// window lists them (a node, headers, state, blocks, the tip confirmed,
/// the wallet at the tip), and how long the run has gone on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Steps {
    pub marks: [Option<u64>; 6],
    pub now_ms: Option<u64>,
}

const STEP_KEYS: [&str; 6] = ["peer", "headers", "state", "blocks", "quorum", "wallet"];

pub(crate) fn phase_steps(value: &serde_json::Value) -> Option<Steps> {
    let phases = value.as_object()?;
    let mut steps = Steps { now_ms: phases.get("now_ms").and_then(serde_json::Value::as_u64), ..Steps::default() };
    for (slot, key) in steps.marks.iter_mut().zip(STEP_KEYS) {
        *slot = phases.get(key).and_then(|mark| mark.get("elapsed_ms")).and_then(serde_json::Value::as_u64);
    }
    Some(steps)
}

/// A span of the run: tenths of a second under a minute, minutes after.
fn duration_words(ms: u64) -> String {
    if ms >= 60_000 {
        return crate::live::span_words(ms / 1000);
    }
    let tenths = ms.saturating_add(50) / 100;
    format!("{}{}{} {}", tenths / 10, tr(".", ","), tenths % 10, tr("s", "с"))
}

/// 0.5.3: while the wallet is not at the tip yet, the way to «Verified» as a
/// list: each step with the time it was reached at, the one worked on with
/// its own running time and what it has got so far, and the time in all.
fn step_rows(f: &Facts, steps: &Steps) -> Vec<Row> {
    let names = [
        tr("Connected to a Grin node", "Связь с нодой Grin"),
        tr("Headers verified", "Заголовки проверены"),
        tr("Network state collected", "Состояние сети собрано"),
        tr("Blocks up to the tip", "Блоки до вершины"),
        tr("Chain tip verified", "Вершина цепи проверена"),
        tr("Wallet at the tip", "Кошелёк на вершине"),
    ];
    let told = said(&f.chain.problem);
    let total = steps.now_ms.map_or_else(|| tr("in progress", "идёт").to_owned(),
        |ms| fill(tr("going on for {}", "идёт {}"), &[&duration_words(ms)]));
    let mut out = vec![row(tr("Until verified", "До «Проверено»"), total, 1)];
    // the step worked on: the first not reached; its time runs from the
    // last step reached before it
    let current = steps.marks.iter().position(Option::is_none);
    for (i, name) in names.into_iter().enumerate() {
        let (value, tone) = match steps.marks[i] {
            Some(ms) => (fill(tr("✓ in {}", "✓ за {}"), &[&duration_words(ms)]), 1),
            None if Some(i) == current => {
                let since = steps.marks[..i].iter().flatten().max().copied().unwrap_or(0);
                let mut words = steps.now_ms.map_or_else(|| tr("in progress", "идёт").to_owned(),
                    |now| fill(tr("in progress {}", "идёт {}"), &[&duration_words(now.saturating_sub(since))]));
                let got = match i {
                    1 => told.headers.map(|at| fill(tr("up to {}", "до {}"), &[&spaced(at)])),
                    2 => told.collecting.map(|(have, all)| fill(tr("{} of {} pieces", "{} из {} частей"), &[&have.to_string(), &all.to_string()])),
                    3 => told.blocks.map(|(at, _)| fill(tr("at block {}", "на блоке {}"), &[&spaced(at)])),
                    _ => None,
                };
                if let Some(got) = got {
                    words.push_str(" · ");
                    words.push_str(&got);
                }
                (words, 1)
            }
            None => (tr("not yet", "ещё нет").to_owned(), 0),
        };
        out.push(row(name, value, tone));
    }
    out
}

/// The chain process's statements, split at "; " but never inside brackets:
/// "no node is connected (65 known; last at …)" is one statement.
fn statements(problem: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    let bytes = problem.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            b';' if depth == 0 && bytes.get(i + 1) == Some(&b' ') => {
                out.push(problem[start..i].trim());
                start = i + 2;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(problem[start..].trim());
    out.retain(|part| !part.is_empty());
    out
}

// Accept only canonical socket endpoints or the v3 names used by the chain
// worker. A raw reason, URL, relay, credential or arbitrary label is not a peer.
fn peer_endpoint(value: &serde_json::Value) -> Option<String> {
    let text = value.as_str()?;
    if text.len() > 68 { return None; }
    if let Ok(addr) = text.parse::<std::net::SocketAddr>() {
        return (addr.port() != 0 && !addr.ip().is_unspecified()).then(|| addr.to_string());
    }
    let (name, port) = text.split_once(':')?;
    let host = name.strip_suffix(".onion")?;
    let port = port.parse::<u16>().ok()?;
    (port != 0 && host.len() == 56 && host.bytes().all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c)))
        .then(|| format!("{name}:{port}"))
}

#[test]
fn accepts_only_p2p_endpoints_for_export() {
    let onion = format!("{}.onion:3414", "a".repeat(56));
    assert_eq!(peer_endpoint(&serde_json::json!(onion)), Some(onion));
    for bad in ["localhost:3414", "token@example.invalid", "1.1.1.1:0", "0.0.0.0:3414", "wss://private.example", "abc.onion:3414"] {
        assert!(peer_endpoint(&serde_json::json!(bad)).is_none());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerDiscovery {
    pub connected: u64,
    pub known: u64,
    pub pending: u64,
    pub resolving: bool,
    pub tor: bool,
    pub last_failure: Option<PeerFailure>,
    pub addresses: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerFailure { Dns, Timeout, Refused, Unreachable, Handshake, Transport }

/// A previous handover may concern a different task from the current one.
/// Only display locally translated codes. A worker from an older release can
/// omit the entire report without affecting the existing peer controls.
pub(crate) fn peer_work(data: &serde_json::Value, ru: bool) -> (String, String) {
    let say = |en: &'static str, russian: &'static str| if ru { russian } else { en };
    let code = |key: &str| data.get(key).and_then(serde_json::Value::as_str).unwrap_or_default();
    let task = match code("work") {
        "headers" => say("Downloading headers", "Получаем заголовки"),
        "blocks" => say("Downloading blocks", "Получаем блоки"),
        "pibd" => say("Downloading PIBD segments", "Получаем сегменты PIBD"),
        "m5" => say("Downloading transaction kernels", "Получаем ядра транзакций"),
        _ => "",
    };
    let work = if code("work") == "idle" {
        say("No active downloads", "Нет активных загрузок").to_owned()
    } else if let Some(n) = data.get("eligible").and_then(serde_json::Value::as_u64)
        .filter(|&n| !task.is_empty() && n <= u64::from(u16::MAX)) {
        let sources = if ru {
            match (n % 100, n % 10) {
                (11..=14, _) => "подходящих источников",
                (_, 1) => "подходящий источник",
                (_, 2..=4) => "подходящих источника",
                _ => "подходящих источников",
            }
        } else if n == 1 { "eligible source" } else { "eligible sources" };
        format!("{task} · {n} {sources}")
    } else {
        task.to_owned()
    };
    let result = match code("recovery") {
        "headers" => say("Headers received from another peer.", "Заголовки получены от другого узла."),
        "blocks" => say("Block received from another peer.", "Блок получен от другого узла."),
        "pibd" => say("PIBD segment received from another peer.", "Сегмент PIBD получен от другого узла."),
        "m5" => say("Transaction kernels received from another peer.", "Ядра транзакций получены от другого узла."),
        _ => return (work, String::new()),
    };
    let reason = match code("reason") {
        "stalled" => say("Response delayed.", "Ответ задержался."),
        "timeout" => say("The peer did not respond in time.", "Пир не ответил вовремя."),
        "invalid" => say("Response failed verification.", "Ответ не прошёл проверку."),
        _ => return (work, result.to_owned()),
    };
    (work, format!("{reason} {result}"))
}

impl PeerDiscovery {
    pub(crate) fn read(data: &serde_json::Value) -> Option<Self> {
        let counter = |key: &str| data.get(key)?.as_u64().filter(|n| *n <= u16::MAX as u64);
        let connected = counter("connected")?;
        let known = counter("known")?;
        let pending = counter("pending")?;
        if connected > known || pending > known { return None; }
        let resolving = data.get("resolving")?;
        let addresses = if connected > 0 {
            data.get("addresses").and_then(serde_json::Value::as_array).into_iter().flatten()
                .take(connected.min(64) as usize).filter_map(peer_endpoint).collect()
        } else {
            data.get("failed_address").and_then(peer_endpoint).into_iter().collect()
        };
        Some(Self {
            connected, known, pending, addresses,
            resolving: resolving.as_bool().or_else(|| resolving.as_u64().map(|n| n > 0))?,
            tor: data.get("tor")?.as_bool()?,
            last_failure: match data.get("last_failure").and_then(serde_json::Value::as_str) {
                Some("dns") => Some(PeerFailure::Dns),
                Some("timeout") => Some(PeerFailure::Timeout),
                Some("refused") => Some(PeerFailure::Refused),
                Some("unreachable") => Some(PeerFailure::Unreachable),
                Some("handshake") => Some(PeerFailure::Handshake),
                Some("transport") => Some(PeerFailure::Transport),
                _ => None,
            },
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub sync_phases: Option<String>,
    pub sync_steps: Option<Steps>,
    /// Current connections, never the historical peak from sync_phases.
    pub peer_discovery: Option<PeerDiscovery>,
    pub genesis: GenesisDetails,
    pub maturity: MaturityDetails,
    /// `host.status` answered at all.
    pub answered: bool,
    /// Snapshot read observations. A missing observation cannot resolve a prior failure.
    pub history_read: Option<bool>,
    pub contacts_read: Option<bool>,
    pub chain: Part,
    pub checkpoint: crate::live::checkpoint::Summary,
    pub transport: Part,
    /// Empty and unknown values use the legacy joint health indication.
    pub problem_channel: String,
    /// A failed write when trying to enable unattended receive by default.
    pub auto_receive_error: String,
    pub wallet_info_answered: bool,
    /// The wallet opened more key branches than the risk budget allows.
    pub branch_budget_exceeded: bool,
    /// 0.5.3: the words of this wallet are in use in another wallet too.
    pub keys_used_elsewhere: bool,
    /// The Tor process for payments to and from the wallet's address, as
    /// `paycore.onion.status` describes it: `phase` is `none`, `starting`,
    /// `up`, `listening` or `failed`.
    pub onion: Part,
    /// Why payments sent to an address through Tor did not get through,
    /// one line per payment that is still waiting.
    pub onion_failed: Vec<String>,
    /// `at_tip`, `behind`, `unknown`; `None` when the wallet did not say.
    pub state: Option<String>,
    pub wallet_height: Option<u64>,
    pub selected_height: Option<u64>,
    /// The wallet supplied its balance and chain snapshot in this refresh.
    pub status_answered: bool,
    pub confirmed_time: Option<u64>,
    pub k_conf: Option<u64>,
    pub search: Option<Search>,
    /// The owner switched Tor off (O42): nothing of it is started.
    pub tor_off: bool,
    /// The owner switched Nostr off: the message program is not started.
    pub nostr_off: bool,
    pub direct_chat: bool,
    pub socks_chat: bool,
    pub payments_without_tor: bool,
    pub legacy_bridges_unreadable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MaturityDetails {
    waiting: Option<(u64, u64, Option<u64>)>,
    stopped_at: Option<u64>,
}

impl MaturityDetails {
    pub(crate) fn read(status: &serde_json::Value) -> Self {
        let waiting = status.get("coinbase_archive_wait").and_then(|wait| {
            Some((wait.get("earliest_required")?.as_u64()?, wait.get("remaining")?.as_u64()?,
                  wait.get("release").and_then(serde_json::Value::as_u64)))
        });
        let stopped_at = status.get("coinbase_maturity_failure").and_then(serde_json::Value::as_u64);
        Self { waiting, stopped_at }
    }

    fn rows(&self) -> impl Iterator<Item = Row> {
        // 0.5.2: Recovery no longer moves the start back: the wallet waits
        let wait = self.waiting.map(|(height, remaining, _release)| {
            let height = spaced(height);
            let remaining = spaced(remaining);
            let words = fill(tr(
                "Coinbase maturity needs headers from block {} or earlier. Wait {} blocks.",
                "Для проверки зрелости награды нужны заголовки с блока {} или раньше. Подождите ещё {} блоков.",
            ), &[&height, &remaining]);
            row(tr("Coinbase maturity", "Зрелость награды"), words, 3)
        });
        let stopped = self.stopped_at.map(|height| row(
            tr("Coinbase maturity", "Зрелость награды"),
            fill(tr(
                "A wallet error prevented the reward maturity check at block {}. Block synchronization stopped.",
                "Из-за ошибки кошелёк не смог проверить зрелость награды в блоке {}. Синхронизация блоков остановилась.",
            ), &[&spaced(height)]),
            2,
        ));
        wait.into_iter().chain(stopped)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GenesisDetails {
    progress: Option<GenesisProgress>,
    space: Option<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GenesisProgress {
    migrating: bool,
    verified: u64,
    target: Option<u64>,
    eta_minutes: Option<u64>,
}

impl GenesisDetails {
    pub(crate) fn read(status: &serde_json::Value) -> Self {
        let space = status.get("bootstrap_space").and_then(|space| {
            let required = space.get("required")?.as_u64()?;
            let available = space.get("available")?.as_u64()?;
            (available < required).then_some((required, available))
        });
        let progress = status.get("genesis_progress").and_then(|progress| {
            let migrating = match progress.get("stage")?.as_str()? {
                "checking" => false,
                "migrating" => true,
                _ => return None,
            };
            let verified = progress.get("verified")?.as_u64()?;
            let target = progress.get("target").and_then(serde_json::Value::as_u64).filter(|h| *h >= verified);
            let eta_minutes = progress.get("eta_minutes").and_then(serde_json::Value::as_u64)
                .filter(|m| *m > 0 && !migrating && space.is_none() && target.is_some_and(|h| h > verified));
            Some(GenesisProgress { migrating, verified, target, eta_minutes })
        });
        Self { progress, space }
    }

    fn progress_row(&self) -> Option<Row> {
        let progress = self.progress.as_ref()?;
        let verified = spaced(progress.verified);
        let target = progress.target.map(spaced);
        let (label, value) = if progress.migrating {
            let value = match target {
                Some(target) => fill(tr("{} of about {} headers", "{} из ≈ {} заголовков"), &[&verified, &target]),
                None => fill(tr("{} headers converted", "перенесено заголовков: {}"), &[&verified]),
            };
            (tr("Converting saved history", "Перенос сохранённой истории"), value)
        } else {
            let value = match (target, progress.eta_minutes) {
                (Some(target), Some(eta)) => fill(tr("Verified {} of about {} headers · about {} min left",
                    "Проверено {} из ≈ {} заголовков, осталось ≈ {} мин"), &[&verified, &target, &spaced(eta)]),
                (Some(target), None) => fill(tr("Verified {} of about {} headers", "Проверено {} из ≈ {} заголовков"), &[&verified, &target]),
                (None, _) => fill(tr("Verified {} headers", "Проверено {} заголовков"), &[&verified]),
            };
            (tr("Block headers", "Заголовки блоков"), value)
        };
        Some(row(label, value, 3))
    }

    fn space_row(&self) -> Option<Row> {
        let (required, available) = self.space?;
        let unit = if tr("en", "ru") == "ru" { ',' } else { '.' };
        let gigabytes = |hundredths: u64| {
            let whole = hundredths.checked_div(100).unwrap_or_default();
            let decimal = hundredths.checked_rem(100).unwrap_or_default();
            format!("{}{unit}{decimal:02}", spaced(whole))
        };
        // Keep a shortfall visible even when the numbers differ by less than 0.01 GB.
        let required = gigabytes(required.div_ceil(10_000_000));
        let available = gigabytes(available.checked_div(10_000_000).unwrap_or_default());
        Some(row(tr("Paused for disk space", "Пауза из-за нехватки места"), fill(tr("Need about {} GB, {} GB free",
            "Нужно ≈ {} ГБ, свободно {} ГБ"), &[&required, &available]), 2))
    }
}

/// A line of the "Synchronisation" block. `tone`: 0 plain, 1 good, 2 needs attention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub label: String,
    pub value: String,
    pub tone: i32,
}

fn row(label: &str, value: String, tone: i32) -> Row {
    Row { label: label.into(), value, tone }
}

fn number(n: Option<u64>) -> String {
    n.map_or_else(|| "—".into(), spaced)
}

/// 4118626 as "4 118 626".
pub(crate) fn spaced(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len.saturating_mul(2));
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && len.saturating_sub(i).checked_rem(3) == Some(0) {
            out.push(' ');
        }
        out.push(d);
    }
    out
}

/// Hours and minutes of a Unix time, UTC.
fn clock(at: u64) -> String {
    let day = at.checked_rem(86_400).unwrap_or(0);
    let hours = day.checked_div(3600).unwrap_or(0);
    let minutes = day.checked_rem(3600).unwrap_or(0).checked_div(60).unwrap_or(0);
    format!("{hours:02}:{minutes:02} UTC")
}

fn phase_words(part: &Part) -> (String, i32) {
    if !part.configured {
        return (tr("not set", "не задана").into(), 2);
    }
    let (word, tone) = match part.phase.as_str() {
        "ready" => (tr("working", "работает"), 1),
        "starting" => (tr("starting", "запускается"), 0),
        "down" => (tr("stopped", "остановлена"), 2),
        _ => (tr("not started", "не запущена"), 0),
    };
    if part.starts > 1 {
        (fill(tr("{} · started {} times", "{} · запусков: {}"), &[word, &part.starts.to_string()]), tone.max(if part.phase == "ready" { 1 } else { 2 }))
    } else {
        (word.into(), tone)
    }
}

impl Facts {
    /// A local chain process can be ready long before the wallet reaches a confirmed tip.
    pub(crate) fn verified_sync(&self) -> bool {
        self.answered && self.status_answered && self.chain.configured && self.chain.phase == "ready"
            && self.state.as_deref() == Some("at_tip") && self.confirmed_time.is_some()
            && self.selected_height.is_some() && self.wallet_height == self.selected_height
            && self.checkpoint.kernels_cover(self.selected_height)
    }

    /// Configuration only. Never use this as proof of delivery or consent.
    pub(crate) fn configured_nostr_route(&self) -> &'static str {
        if !self.answered || !self.transport.configured || self.nostr_off {
            return "";
        }
        match (self.socks_chat, self.direct_chat, self.tor_off) {
            (true, false, _) => "socks5",
            (false, true, _) => "direct",
            (false, false, false) => "tor",
            _ => "",
        }
    }

    pub(crate) fn payment_hindered(&self) -> bool {
        !self.transport.problem.is_empty() && self.problem_channel != "chat"
    }

    fn chat_hindered(&self) -> bool {
        !self.transport.problem.is_empty() && self.problem_channel != "payments"
    }

    pub(crate) fn tor_delivery_failed(&self) -> bool {
        self.answered && !self.tor_off && !self.nostr_off && !self.direct_chat && !self.socks_chat
            && self.transport.configured && self.transport.phase != "ready"
            && self.transport.problem.is_empty() && self.onion.phase == "failed"
    }
}

/// Only an explicit receipt from the active host can authorize a non-Tor route.
pub(crate) fn non_tor_payment_route(facts: &Facts) -> &'static str {
    if !facts.answered || !facts.transport.configured || facts.nostr_off || !facts.payments_without_tor {
        return "";
    }
    match (facts.direct_chat, facts.socks_chat) {
        (true, false) => "direct",
        (false, true) => "socks5",
        _ => "",
    }
}

/// The whole path, top to bottom, in the order it is walked.
/// 0.4.6: what the chain process says of the history before its starting
/// point. Only a build that carries the proof of history says anything; the
/// others have no such line. "Checked" is said for one statement only -
/// anything else the process may say of it is "not checked".
pub(crate) fn history_row(f: &Facts) -> Option<Row> {
    if !f.answered || f.chain.phase != "ready" {
        return None;
    }
    // 0.5.1G: the zero-knowledge proof says more than a sample of the work
    if let Some((words, tone)) = f.checkpoint.proof_words() {
        return Some(row(tr("History before the starting point", "История до стартовой точки"), words, tone));
    }
    if let Some(words) = f.checkpoint.sampled_history_words() {
        return Some(row(tr("History before the starting point", "История до стартовой точки"), words, 1));
    }
    let detail = &f.chain.problem;
    let history = detail.split("; ").find_map(|part| part.trim().strip_prefix("history:"));
    let imported = detail.split(';').next()?.split_once("imported starting point: GSHP1 sample verified for this checkpoint (")
        .and_then(|(_, tail)| tail.strip_suffix(')')).and_then(|height| height.parse::<u64>().ok());
    if let Some(height) = imported {
        // The exact provenance survives truncation of the later history field.
        if history.is_none_or(|h| "sampled".starts_with(h.trim())) {
            return Some(row(tr("History before the starting point", "История до стартовой точки"),
                fill(tr("Imported checkpoint at block {}. Its GSHP1 history sample was verified on this device.",
                    "Импортирована точка на блоке {}. Выборка истории GSHP1 проверена на этом устройстве."), &[&spaced(height)]), 1));
        }
    }
    // The host can truncate the final history field. The selected compact
    // point also carries its provenance at the start of the chain report.
    let compact = "locally saved after sequential verification from genesis";
    let said = history
        .or_else(|| f.chain.problem.contains(" from a locally saved point: headers checked from network genesis (").then_some(compact))?;
    // K202: the words come last and may be cut at the length limit: words
    // that are not one of the four whole say nothing, never "not passed"
    let (value, tone) = match said.trim() {
        "sequentially verified from network genesis" => (tr("Headers checked from genesis. Historical transactions were not replayed.", "Заголовки проверены от первого блока. Проверка истории транзакций не проводилась."), 1),
        "locally saved after sequential verification from genesis" => (tr("Started from this wallet’s compact point after its own header check from genesis.", "Запуск с компактной точки этого кошелька после собственной проверки заголовков от первого блока."), 1),
        "sampled" => (tr("Release starting point. History up to it was checked by sampling its work.", "Точка из выпуска. История до неё проверена выборкой по накопленной работе."), 1),
        // 0.5.2: with an active ZeroRisk receipt the sample is not checked at all
        "gated by ZeroRisk receipt" => (tr("Release starting point. The zero-knowledge proof covers the history: the wallet gets its tip once the chain reaches the proved block.", "Точка из выпуска. Историю покрывает доказательство с нулевым разглашением: вершина появится, когда цепь дойдёт до доказанного блока."), 1),
        "sampled to the program's point" => (
            tr("checked by sampling its work up to the program's point; from there checked by the wallet that made your point", "проверена выборкой работы до точки программы; дальше — кошельком, который сделал вашу точку"),
            1,
        ),
        "not proved for this point" => (
            tr("not checked: the proof in the program is for another starting point", "не проверена: доказательство в программе — для другой стартовой точки"),
            0,
        ),
        "the proof did not pass" => (tr("not checked: the proof in the program did not pass", "не проверена: доказательство в программе не прошло проверку"), 2),
        _ => return None,
    };
    Some(row(tr("History before the starting point", "История до стартовой точки"), value.into(), tone))
}

pub(crate) fn rows(f: &Facts) -> Vec<Row> {
    if !f.answered && !f.status_answered {
        return vec![row(tr("Wallet", "Кошелёк"), tr("does not answer", "не отвечает").into(), 2)];
    }
    let mut out = Vec::with_capacity(8);
    let (value, tone) = phase_words(&f.chain);
    out.push(row(tr("Network check", "Проверка сети"), value, tone));
    if f.chain.phase == "down" {
        let issue = &f.chain.error;
        let notice = if issue.contains("the previous starting point belongs to another network") {
            Some(tr("The previous starting point belongs to another network. The files are still in place.",
                "Прежняя точка относится к другой сети. Файлы остались на месте."))
        } else if issue.contains("previous starting points could not be archived: ") {
            Some(tr("The previous starting point could not be archived. Check the profile permissions.",
                "Не удалось перенести прежнюю точку в архив. Проверьте права на файлы профиля."))
        } else if issue.contains("the saved starting point could not be authenticated") {
            Some(tr("The saved starting point could not be authenticated. The files are still in place.",
                "Не удалось проверить происхождение сохранённой точки. Файлы остались на месте."))
        } else {
            None
        };
        if let Some(notice) = notice {
            out.push(row(tr("Starting point", "Стартовая точка"), notice.into(), 2));
        }
    }
    out.extend(f.genesis.space_row());
    out.extend(f.genesis.progress_row());
    out.extend(f.maturity.rows());
    #[cfg(not(target_os = "android"))]
    out.extend(LAYOUT_NOTICE.get().map(layout_notice_row));
    out.extend(history_row(f));
    out.extend(f.checkpoint.rows());
    // 0.5.3: the steps one by one until the wallet is at the tip; after
    // that the run in one line
    match f.sync_steps.as_ref().filter(|steps| steps.marks[5].is_none() && f.chain.phase == "ready") {
        Some(steps) => out.extend(step_rows(f, steps)),
        None => if let Some(stamps) = &f.sync_phases {
            out.push(row(tr("First sync milestones", "Этапы этого запуска"), stamps.clone(), 0));
        },
    }
    if f.chain.phase == "ready" {
        let detail = &f.chain.problem;
        if detail.contains("built-in starting point after old file points were archived") {
            out.push(row(tr("Starting point", "Стартовая точка"),
                tr("Built-in checkpoint selected after the former start was archived.",
                    "Прежняя стартовая точка в архиве. Используется встроенная точка.").into(), 0));
        } else if detail.contains("built-in starting point: vouched for by the program") {
            out.push(if f.checkpoint.proved_height().is_some() {
                row(tr("Starting point", "Стартовая точка"),
                    tr("Built-in checkpoint. The zero-knowledge proof covers the history up to it.",
                        "Встроенная точка. История до неё покрыта доказательством с нулевым разглашением.").into(), 1)
            } else {
                row(tr("Starting point", "Стартовая точка"),
                    tr("The program vouches for the built-in checkpoint.", "За встроенную стартовую точку ручается программа.").into(), 0)
            });
        } else if detail.contains("starting point made by this wallet from its verified chain") {
            out.push(row(tr("Starting point", "Стартовая точка"),
                tr("Checkpoint made by this wallet from its verified chain.",
                    "Точка сделана этим кошельком из проверенной им цепи.").into(), 0));
        } else if detail.contains("release starting point after damaged GSHP1 import was archived") {
            out.push(row(tr("Starting point", "Стартовая точка"),
                tr("Damaged imported checkpoint archived. Using the release checkpoint.", "Повреждённая импортированная точка сохранена в архиве. Используется точка выпуска.").into(), 2));
        } else if detail.contains("starting point you gave this program") {
            out.push(row(tr("Starting point", "Стартовая точка"),
                tr("Legacy user checkpoint. You can return to the release checkpoint in Settings.", "Используется прежняя пользовательская точка. Вернуться к точке выпуска можно в настройках.").into(), 0));
        }
        if let Some((_, tail)) = detail.split_once("headers checked from network genesis (") {
            if let Some(height) = tail.split_once(')').and_then(|(h, _)| h.parse::<u64>().ok()) {
                out.push(row(tr("Local checkpoint", "Локальная точка"), spaced(height), 0));
            }
        }
        if let Some(work) = detail.split_once("; work=").and_then(|(_, tail)| tail.split_once(';'))
            .and_then(|(value, _)| value.parse::<u64>().ok()) {
            out.push(row(tr("Verified header work", "Проверенная работа заголовков"), spaced(work), 0));
        }
    }

    let (value, tone) = match (f.state.as_deref(), f.selected_height) {
        (_, Some(h)) => (fill(tr("block {}", "блок {}"), &[&spaced(h)]), 1),
        (Some("unknown") | None, None) if f.chain.configured => (tr("not chosen yet: headers are being checked", "ещё не выбрана: проверяются заголовки").into(), 0),
        _ => ("—".into(), 0),
    };
    out.push(row(tr("Chosen tip", "Выбранная вершина"), value, tone));

    let (value, tone) = match (f.state.as_deref(), f.wallet_height, f.selected_height) {
        (Some("at_tip"), Some(w), _) => (fill(tr("at the tip, block {}", "на вершине, блок {}"), &[&spaced(w)]), 1),
        (Some("behind"), Some(w), Some(s)) => (
            fill(tr("block {} of {} · {} left", "блок {} из {} · осталось {}"), &[&spaced(w), &spaced(s), &spaced(s.saturating_sub(w))]),
            0,
        ),
        (_, w, _) => (fill(tr("block {} · waiting for the chain", "блок {} · ждёт цепь"), &[&number(w)]), 0),
    };
    out.push(row(tr("Wallet", "Кошелёк"), value, tone));

    let (value, tone) = match &f.search {
        None => ("—".into(), 0),
        Some(s) => match s.state.as_str() {
            "reading" => (
                fill(
                    tr("part {} of {} · found {}", "часть {} из {} · найдено {}"),
                    &[&s.next.map_or_else(|| spaced(s.pieces), spaced), &spaced(s.pieces), &spaced(s.found)],
                ),
                0,
            ),
            "done" => (fill(tr("finished · found {} · spent {}", "закончен · найдено {} · потрачено {}"), &[&spaced(s.found), &spaced(s.gone)]), 1),
            _ => (tr("not needed", "не нужен").into(), 1),
        },
    };
    out.push(row(tr("Search for old money", "Поиск давних денег"), value, tone));

    let (value, tone) = match (f.status_answered, f.confirmed_time) {
        (true, Some(at)) => (fill(tr("network time verified, {}", "сетевое время проверено, {}"), &[&clock(at)]), 1),
        (true, None) => (tr("not confirmed yet", "ещё не подтверждено").into(), 2),
        (false, _) => ("—".into(), 0),
    };
    out.push(row(tr("Time", "Время"), value, tone));

    if let Some(k) = f.k_conf {
        out.push(row(tr("Confirmation", "Подтверждение"), fill(tr("after {} blocks", "через {} блоков"), &[&k.to_string()]), 0));
    }

    let (value, tone) = phase_words(&f.transport);
    out.push(row(tr("Message delivery", "Доставка сообщений"), value, if f.transport.configured { tone } else { 0 }));
    out
}

/// What the chain process said, taken apart: every statement it is known
/// to make (`fly-chain`, `feed.rs::describe` and `accept.rs`) becomes a
/// stage with its numbers; whatever else it says is kept whole in `rest`,
/// so that nothing it said is lost and nothing is guessed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Said {
    stored: bool,
    headers: Option<u64>,
    nodes_at: Option<u64>,
    collecting: Option<(u64, u64)>,
    collected: bool,
    blocks: Option<(u64, bool)>,
    no_block: bool,
    confirmed: Option<bool>,
    tip_why: Option<String>,
    nodes: Option<String>,
    rest: Vec<String>,
}

fn leading_number(text: &str) -> Option<u64> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Why the tip is not confirmed, in the user's language. A statement that
/// is not one of the known ones comes back as `None`.
fn known_tip_words(said: &str) -> Option<(String, i32)> {
    let known: [(&str, &str, i32); 16] = [
        ("checking the tip with Grin peers", "сверяем вершину с пирами Grin", 3),
        ("the peer survey disagrees with the local tip", "ответы пиров расходятся с локальной вершиной", 2),
        ("not at the tip yet", "ещё не у вершины", 3),
        ("asking public nodes about the tip", "спрашиваю публичные ноды", 3),
        ("public nodes have not been asked yet", "публичные ноды ещё не спрошены", 3),
        ("the time is not confirmed yet", "время ещё не подтверждено", 3),
        ("the time is not confirmed: too few public nodes answered", "время не подтверждено: ответило слишком мало публичных нод", 2),
        ("the time is not confirmed: public nodes disagree about it", "время не подтверждено: публичные ноды называют разное", 2),
        ("this computer's clock is far from the time of public nodes: check the clock", "часы этого компьютера далеко от времени публичных нод: проверьте часы", 2),
        ("public nodes name a time before one confirmed earlier", "публичные ноды называют время раньше уже подтверждённого", 2),
        ("no secure channel to public nodes: no tip is confirmed", "нет защищённого канала к публичным нодам: вершина не подтверждена", 2),
        ("no public nodes are listed for this network: no tip is confirmed", "для этой сети нет списка публичных нод: вершина не подтверждена", 2),
        ("too many unsettled claims of more work: no tip is confirmed", "слишком много неразрешённых заявлений о большей работе: вершина не подтверждена", 2),
        ("a public node names more work than is verified here", "публичная нода называет больше работы, чем проверено здесь", 2),
        ("the list of public nodes is too small to confirm a tip", "список публичных нод слишком мал, чтобы подтвердить вершину", 2),
        ("the numbers for asking public nodes ran out: no tip is confirmed", "кончились числа для опроса публичных нод: вершина не подтверждена", 2),
    ];
    if let Some((en, ru, tone)) = known.iter().find(|(en, _, _)| *en == said) {
        return Some((tr(en, ru).to_string(), *tone));
    }
    if let Some(counts) = said.strip_prefix("public nodes did not confirm the tip (").and_then(|s| s.strip_suffix(" named it)")) {
        if let Some(((answered, needed), confirming)) = counts.split_once(" needed, ")
            .and_then(|(left, right)| Some((left.split_once(" answered, ")?, right))) {
            if [answered, needed, confirming].iter().all(|n| n.parse::<u64>().is_ok()) {
                return Some((fill(tr("public nodes did not confirm the tip ({} answered, {} needed, {} named it)",
                    "публичные ноды не подтвердили вершину (ответили: {}, требуется: {}, указали эту вершину: {})"),
                    &[answered, needed, confirming]), 2));
            }
        }
    }
    None
}

// Export only translated, known reasons and validated numbers. In particular,
// the verbatim fallback below belongs exclusively to the local detail view.
pub(crate) fn tip_log_reason(f: &Facts) -> Option<String> {
    if f.chain.phase != "ready" || f.selected_height.is_some() { return None; }
    let why = said(&f.chain.problem).tip_why?;
    if !compatible_tip_reason(f, &why) { return None; }
    known_tip_words(&why).map(|(text, _)| text)
}

fn tip_why_words(said: &str) -> Option<(String, i32)> {
    if let Some(reason) = known_tip_words(said) { return Some(reason); }
    // Unrecognized diagnostics may carry an operator name.
    let about_the_tip = said.starts_with("public node ") || said.starts_with("public nodes did not confirm the tip") || said.ends_with(": no tip is confirmed");
    about_the_tip.then(|| (said.to_string(), 2))
}

fn said(problem: &str) -> Said {
    let mut out = Said::default();
    for part in statements(problem) {
        if part == "verifying the stored headers" {
            out.stored = true;
        } else if part == "converting the saved genesis history" {
            out.rest.push(tr("Converting saved history to the new format. The wallet checks every saved header.", "Переносим сохранённую историю в новый формат. Кошелёк проверяет каждый сохранённый заголовок.").into());
        } else if part == "saved genesis state was damaged" {
            out.rest.push(tr("The saved state was damaged. Verification restarted from the first block.", "Сохранённое состояние повреждено. Проверка началась заново с первого блока.").into());
        } else if part == "a piece of the state passes the node's own check and this program cannot read it: a fault of this program" {
            out.rest.push(tr(
                "Archive collection stopped because the wallet could not assemble the state.",
                "Не удалось собрать состояние архива. Сбор остановлен из-за ошибки кошелька.",
            ).into());
        } else if let Some((attempt, limit)) = part.strip_prefix("restarting archive collection (attempt ")
            .and_then(|tail| tail.strip_suffix(')')).and_then(|tail| tail.split_once(" of "))
            .filter(|(attempt, limit)| attempt.parse::<u8>().is_ok() && limit.parse::<u8>().is_ok()) {
            out.rest.push(fill(tr(
                "The archive did not assemble. Collecting it again (attempt {} of {}).",
                "Не удалось собрать состояние архива. Собираем заново (попытка {} из {}).",
            ), &[attempt, limit]));
        } else if part == "starting again from genesis" {
            // Shown in the same translated message as the reason above.
        } else if let Some(rest) = part.strip_prefix("headers verified to ") {
            out.headers = leading_number(rest);
            if out.headers.is_none() {
                out.rest.push(part.to_string());
            }
        } else if let Some(rest) = part.strip_prefix("nodes are at about ") {
            out.nodes_at = leading_number(rest);
        } else if let Some(rest) = part.strip_prefix("collecting the state at ") {
            let counts = rest.split_once(": ").and_then(|(_, counts)| counts.strip_suffix(" pieces")).and_then(|counts| counts.split_once(" of "));
            match counts.and_then(|(done, all)| Some((done.parse().ok()?, all.parse().ok()?))) {
                Some(counts) => out.collecting = Some(counts),
                None => out.rest.push(part.to_string()),
            }
        } else if part.starts_with("the state at ") && part.ends_with(" is collected and checked") {
            out.collected = true;
        } else if let Some(rest) = part.strip_prefix("blocks applied to ") {
            let (rest, at_tip) = rest.strip_prefix("the tip, ").map_or((rest, false), |rest| (rest, true));
            match leading_number(rest) {
                Some(height) => out.blocks = Some((height, at_tip)),
                None => out.rest.push(part.to_string()),
            }
        } else if part == "no block has been applied yet" {
            out.no_block = true;
        } else if let Some(rest) = part.strip_prefix("the tip is confirmed by public nodes") {
            out.confirmed = Some(!rest.is_empty());
        } else if part.starts_with("no node is connected") || part.starts_with("no node address is known") {
            out.nodes = Some(part.to_string());
        } else if part.starts_with("history:") || "history:".starts_with(part) {
            // K202: said in a line of its own (`history_row`), never as a trouble
        } else if out.tip_why.is_none() && tip_why_words(part).is_some() {
            out.tip_why = Some(part.to_string());
        } else {
            out.rest.push(part.to_string());
        }
    }
    out
}

/// The stages of following the network, in the order they happen, each
/// with where it stands: 0 not begun, 3 under way, 1 done, 2 needs
/// attention. Made from what the chain process says of itself and from
/// the wallet's own numbers; a stage nobody has spoken of is "not begun",
/// never "done".
pub(crate) fn stages(f: &Facts) -> Vec<Row> {
    if !f.answered && !f.status_answered {
        return vec![row(tr("Wallet", "Кошелёк"), tr("does not answer", "не отвечает").into(), 2)];
    }
    if !f.chain.configured {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(7);
    let working = f.chain.phase == "ready";
    if !working {
        let (value, tone) = phase_words(&f.chain);
        out.push(row(tr("Network check", "Проверка сети"), value, if tone == 2 { 2 } else { 3 }));
    }
    out.extend(f.genesis.space_row());
    let said = if working { said(&f.chain.problem) } else { Said::default() };
    // host.status was gathered before the chain snapshot. A fresh live peer
    // supersedes the earlier "no node" warning, but never confirms the tip.
    if let Some(nodes) = said.nodes.as_ref().filter(|_| !f.peer_discovery.as_ref().is_some_and(|p| p.connected > 0)) {
        let words = if nodes.starts_with("no node address is known") {
            tr("no node address is known: the names of the network's nodes did not resolve", "адреса нод неизвестны: имена нод сети не нашлись").to_string()
        } else if nodes.starts_with("no node is connected yet") {
            tr("no node is connected yet", "пока не подключена ни одна нода").to_string()
        } else {
            tr("no node is connected", "не подключена ни одна нода").to_string()
        };
        out.push(row(tr("Nodes", "Ноды"), words, if nodes.starts_with("no node is connected yet") { 3 } else { 2 }));
    }
    let (value, tone) = match (said.stored, said.headers, said.nodes_at) {
        (true, _, _) => (tr("checking the stored ones", "проверяются сохранённые").to_string(), 3),
        (_, Some(at), Some(nodes)) if nodes > at => (fill(tr("{} of about {}", "{} из примерно {}"), &[&spaced(at), &spaced(nodes)]), 3),
        (_, Some(at), _) => (fill(tr("verified to {}", "проверены до {}"), &[&spaced(at)]), 1),
        _ => ("—".into(), 0),
    };
    if f.genesis.progress.as_ref().is_none_or(|p| p.migrating) {
        out.push(row(tr("Block headers", "Заголовки блоков"), value, tone));
    }
    out.extend(f.genesis.progress_row());
    let (value, tone) = match (said.collecting, said.collected || said.blocks.is_some()) {
        (Some((done, all)), _) => (fill(tr("part {} of {}", "часть {} из {}"), &[&spaced(done), &spaced(all)]), 3),
        (None, true) => (tr("collected and checked", "собрано и проверено").to_string(), 1),
        (None, false) => ("—".into(), 0),
    };
    out.push(row(tr("Network state", "Состояние сети"), value, tone));
    let (value, tone) = match (said.blocks, said.headers) {
        (Some((height, true)), _) => (fill(tr("to the tip, {}", "до вершины, {}"), &[&spaced(height)]), 1),
        (Some((height, false)), Some(headers)) if headers >= height => (
            fill(tr("{} of {} · {} left", "{} из {} · осталось {}"), &[&spaced(height), &spaced(headers), &spaced(headers.saturating_sub(height))]),
            3,
        ),
        (Some((height, false)), _) => (fill(tr("to {}", "до {}"), &[&spaced(height)]), 3),
        (None, _) if said.no_block => (tr("not applied yet", "ещё не применялись").to_string(), 0),
        (None, _) => ("—".into(), 0),
    };
    out.push(row(tr("Blocks", "Блоки"), value, tone));
    // The host's progress text was gathered before the wallet snapshot. It
    // may explain a compatible result, but cannot select or revoke a tip.
    let selected = f.selected_height.is_some() && f.confirmed_time.is_some();
    let reason = said.tip_why.as_deref().filter(|why| compatible_tip_reason(f, why)).and_then(tip_why_words);
    let (value, tone) = match (selected, reason) {
        (true, _) if said.confirmed == Some(true) && said.headers == f.selected_height => (
            tr("confirmed, with a caveat: a claim of more work went unsettled not long ago", "подтверждена, с оговоркой: недавно осталось неразрешённым заявление о большей работе").to_string(),
            2,
        ),
        (true, _) => (tr("verified against the network", "сверена с сетью").into(), 1),
        (false, Some(why)) => why,
        (false, None) if f.status_answered && f.confirmed_time.is_none() =>
            (tr("time is not confirmed", "время не подтверждено").into(), 2),
        (false, None) if f.status_answered =>
            (tr("checking the chain tip", "сверяем вершину цепи").into(), 2),
        _ => ("—".into(), 0),
    };
    out.push(row(tr("Tip", "Вершина"), value, tone));
    let (value, tone) = match (f.state.as_deref(), f.wallet_height, f.selected_height) {
        (Some("at_tip"), Some(w), _) => (fill(tr("at the tip, block {}", "на вершине, блок {}"), &[&spaced(w)]), 1),
        (Some("behind"), Some(w), Some(s)) => (fill(tr("block {} of {} · {} left", "блок {} из {} · осталось {}"), &[&spaced(w), &spaced(s), &spaced(s.saturating_sub(w))]), 3),
        (Some("behind"), Some(w), None) => (fill(tr("block {}", "блок {}"), &[&spaced(w)]), 3),
        _ => (tr("waiting for the chain", "ждёт цепь").to_string(), 0),
    };
    out.push(row(tr("Wallet", "Кошелёк"), value, tone));
    if let Some(search) = &f.search {
        if search.state == "reading" {
            let at = search.next.map_or_else(|| spaced(search.pieces), spaced);
            out.push(row(tr("Search for old money", "Поиск давних денег"), fill(tr("part {} of {} · found {}", "часть {} из {} · найдено {}"), &[&at, &spaced(search.pieces), &spaced(search.found)]), 3));
        }
    }
    out
}

/// What the chain process says beyond the stages, as it said it: shown
/// under "details" so that nothing is hidden.
pub(crate) fn chain_rest(f: &Facts) -> Vec<String> {
    if !f.answered || f.chain.phase != "ready" {
        return Vec::new();
    }
    said(&f.chain.problem).rest
}

/// Clock failures from an earlier poll cannot explain a snapshot with a valid clock.
fn compatible_tip_reason(f: &Facts, why: &str) -> bool {
    f.selected_height.is_none() && (f.confirmed_time.is_none() ||
        !(why.starts_with("the time ") || why.starts_with("this computer's clock ") || why.starts_with("public nodes name a time ")))
}

/// The chain process's own account of itself, one statement to a line:
/// how far the headers are verified and from which point, the pieces of
/// the state, the blocks applied, whether the tip is confirmed and, if
/// not, why. Nothing when the process is not working or says nothing.
pub(crate) fn chain_words(f: &Facts) -> Vec<String> {
    if !f.answered || f.chain.phase != "ready" {
        return Vec::new();
    }
    statements(&f.chain.problem).into_iter().filter(|part| {
        if part.starts_with("the tip is confirmed by public nodes") {
            return f.selected_height.is_some() && f.confirmed_time.is_some() && said(&f.chain.problem).headers == f.selected_height;
        }
        !part.is_empty() && (tip_why_words(part).is_none() || compatible_tip_reason(f, part))
    }).map(str::to_string).collect()
}

/// What came to the wallet's address, as the address process counts it:
/// shown while the address listens, so that a payment somebody says they
/// sent can be told from one that never arrived. Counts only.
pub(crate) fn address_words(f: &Facts) -> Option<String> {
    if !f.answered || f.onion.phase != "listening" || !f.onion.problem.starts_with("came to the address: ") {
        return None;
    }
    if tr("en", "ru") == "ru" {
        return Some(address_words_ru(&f.onion.problem));
    }
    Some(f.onion.problem.clone())
}

/// The address process's count in Russian. The process speaks English
/// (`fly-onion`, `Seen::words`); every part it is known to say is put
/// into Russian with its number, and anything else is left as it came —
/// so the first line of a foreign request, which may hold commas of its
/// own, is shown whole and unchanged.
pub(crate) fn address_words_ru(said: &str) -> String {
    const PARTS: [(&str, &str); 7] = [
        ("handed to the wallet", "передано кошельку"),
        ("left without the wallet's answer", "осталось без ответа кошелька"),
        ("not a wallet's request", "не запрос кошелька"),
        ("silent", "молча"),
        ("malformed", "с неверной формой"),
        ("too large", "слишком большие"),
        ("cut short", "оборваны"),
    ];
    let Some(rest) = said.strip_prefix("came to the address: ") else {
        return said.to_string();
    };
    let mut out: Vec<String> = Vec::new();
    for part in rest.split(", ") {
        let (number, what) = part.split_once(' ').unwrap_or((part, ""));
        let counted = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
        let known = PARTS.iter().find(|(en, _)| counted && *en == what).map(|(_, ru)| format!("{number} {ru}"));
        let port = what.strip_prefix("to another port (last: ").and_then(|p| p.strip_suffix(')')).filter(|p| counted && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        if let Some(known) = known {
            out.push(known);
        } else if let Some(port) = port {
            out.push(format!("{number} на другой порт (последний: {port})"));
        } else if let Some(method) = part.strip_prefix("the last of them: a ").and_then(|m| m.strip_suffix(" request")) {
            // 0.5.3: only a method from a short list comes from the address process
            let method = if method.bytes().all(|b| b.is_ascii_uppercase()) { method } else { "?" };
            out.push(if method == "other" || method == "?" { "последний из них: другой запрос".to_string() } else { format!("последний из них: запрос {method}") });
        } else {
            out.push(part.to_string());
        }
    }
    format!("пришло на адрес: {}", out.join(", "))
}

/// How the chain process begins its account when a transaction could not
/// be sent (`fly-chain`, `node.rs`).
const NOT_SENT: &str = "a transaction is not sent: ";

/// The chain process's words about a transaction it could not send, if it
/// says so now.
pub(crate) fn not_sent(f: &Facts) -> Option<String> {
    let said = f.chain.problem.strip_prefix(NOT_SENT)?;
    let end = said.find("; headers verified").unwrap_or(said.len());
    Some(said.get(..end).unwrap_or(said).to_string())
}

/// O60: whether Tor looks unable to carry a transaction to the network
/// now, said before a payment is signed. The Tor for transactions starts
/// only with a sending, so the signs are indirect: an earlier transaction
/// the chain process says it could not send, or a Tor of this wallet that
/// is down. `None`: nothing speaks against it, or Tor is switched off.
pub(crate) fn tor_doubt(f: &Facts) -> Option<&'static str> {
    if f.tor_off {
        return None;
    }
    if not_sent(f).is_some() {
        return Some(tr("An earlier payment could not be sent through Tor and is still waiting", "Прежний платёж не удалось отправить через Tor, он всё ещё ждёт"));
    }
    let tor_relay_down = !f.direct_chat && !f.socks_chat && !f.nostr_off && f.transport.configured && f.transport.phase == "down";
    if tor_relay_down || (f.onion.configured && f.onion.phase == "failed") {
        return Some(tr("Tor is not working on this device now", "Tor на этом устройстве сейчас не работает"));
    }
    None
}

/// The state of the two Tors in plain words, each with whether it is well:
/// the one that carries messages and payments to contacts (the delivery
/// process) and the one that carries transactions to the network (the
/// chain process starts it with the first payment). `direct` is the
/// owner's consent to send a transaction without Tor when Tor fails.
pub(crate) fn tor_lines(f: &Facts, direct: bool) -> ((String, bool), (String, bool)) {
    let messages = if f.nostr_off {
        (tr("Messages (Nostr): switched off — payments to contacts go by hand", "Сообщения (Nostr): выключены — платежи контактам передаются вручную"), false)
    } else if (f.direct_chat || f.socks_chat) && f.answered {
        match f.transport.phase.as_str() {
            "ready" if f.socks_chat && !f.chat_hindered() => ("SOCKS5", true),
            "ready" if !f.chat_hindered() => (tr("Chat service ready. Direct connections expose your IP to the relay.", "Служба чата готова. При прямом подключении релей видит ваш IP."), true),
            "none" => (tr("Create a message key under My details to start chat.", "Для переписки создайте ключ сообщений в «Моих реквизитах»."), false),
            "starting" if f.socks_chat => ("SOCKS5…", false),
            _ if f.socks_chat => (tr("Check the relay list and proxy address (IP:port).", "Проверьте список релеев и адрес прокси (IP:порт)."), false),
            "starting" => (tr("Connecting directly to the chat relay…", "Подключение к релею чата напрямую…"), false),
            _ => (tr("Direct chat is unavailable. Check the relay settings.", "Прямой чат недоступен. Проверьте настройки релея."), false),
        }
    } else if f.tor_off {
        (tr("Messages (Nostr): do not work without Tor — payments go by hand", "Сообщения (Nostr): без Tor не работают — платежи передаются вручную"), false)
    } else if !f.answered {
        (tr("Tor for messages: unknown — the wallet does not answer", "Tor для сообщений: неизвестно — кошелёк не отвечает"), false)
    } else if !f.transport.configured {
        (tr("Tor for messages: not set up — payments go by hand", "Tor для сообщений: не настроен — платежи передаются вручную"), false)
    } else {
        match f.transport.phase.as_str() {
            "ready" if !f.chat_hindered() => (tr("Chat service ready. Messages use Tor.", "Служба чата готова. Сообщения идут через Tor."), true),
            "ready" => (tr("Tor for messages: connected, but delivery is hindered — see Problems", "Tor для сообщений: подключён, но доставке что-то мешает — см. «Неполадки»"), false),
            "starting" => (tr("Tor for messages: connecting…", "Tor для сообщений: подключается…"), false),
            // no message key yet: there is nothing to start it for, and nothing is wrong
            "none" => (tr("Tor for messages: not started — create a message key under My details", "Tor для сообщений: не запущен — создайте ключ для сообщений в «Моих реквизитах»"), false),
            _ => (tr("Tor for messages: not working — see Problems", "Tor для сообщений: не работает — см. «Неполадки»"), false),
        }
    };
    let transactions = if !f.answered || !f.chain.configured {
        (tr("Tor for transactions: the network check is missing", "Tor для транзакций: нет проверки сети"), false)
    } else if f.tor_off {
        (tr("Tor is switched off: transactions go to the network directly, the node sees your address", "Tor выключен: транзакции идут в сеть напрямую, нода видит ваш адрес"), false)
    } else if not_sent(f).is_some() {
        (tr("Tor for transactions: the last sending failed, trying again — see Problems", "Tor для транзакций: последняя отправка не прошла, идут повторы — см. «Неполадки»"), false)
    } else if direct {
        (tr("Tor for transactions: connects when you send; directly only if Tor fails — you allowed it", "Tor для транзакций: подключается при отправке; напрямую — только если Tor не сработал, вы это разрешили"), true)
    } else {
        (tr("Tor for transactions: connects when you send; never directly", "Tor для транзакций: подключается при отправке; напрямую — никогда"), true)
    };
    ((messages.0.to_string(), messages.1), (transactions.0.to_string(), transactions.1))
}

/// How each of the three Tors stands, for its mark beside the line: 0 not
/// in use, 3 coming up, 1 working, 2 needs attention. The same marks as
/// the stages of synchronisation, so that "starting" is not shown like
/// "broken" (О35). In the order: messages, transactions, your address.
/// 0.4.9A: a lamp of the main screen: its tone (0 off or not in use,
/// 3 coming up, 1 working, 2 needs attention), its word, and a hint that
/// says what it means and what to do about it.
pub(crate) type Lamp = (i32, &'static str, &'static str);

fn no_answer() -> Lamp {
    (2, tr("no answer", "нет ответа"),
     tr("The wallet process does not answer. Wait a minute; if it lasts, see Problems or restart the wallet.",
        "Кошелёк не отвечает. Подождите минуту; если не пройдёт — смотрите «Неполадки» или перезапустите кошелёк."))
}

/// 0.4.9A: the Tor lamp. "Working" needs a proof: the wallet's address is
/// listening over Tor, or the message service is connected through Tor. A
/// Tor that failed, or a transaction Tor could not send, is said as
/// unavailable; one that is still starting, as such.
pub(crate) fn tor_lamp(f: &Facts) -> Lamp {
    if f.tor_off {
        return (0, tr("switched off", "выключен"),
            tr("Tor is switched off: payments to an address go by hand, and transactions reach nodes directly. Switch Tor on in this window.",
               "Tor выключен: платежи на адрес передаются вручную, транзакции идут к нодам напрямую. Включите Tor в этом окне."));
    }
    if !f.answered {
        return no_answer();
    }
    let messages_over_tor = !f.nostr_off && !f.direct_chat && !f.socks_chat && f.transport.configured;
    let onion = if f.onion.configured { f.onion.phase.as_str() } else { "none" };
    let messages = if messages_over_tor { f.transport.phase.as_str() } else { "none" };
    let service_failed = onion == "failed" || messages == "down" || not_sent(f).is_some();
    if service_failed && (matches!(onion, "listening" | "up") || messages == "ready") {
        return (2, tr("hindered", "с помехами"),
            tr("Tor has started. See Problems for the affected service.",
               "Tor запущен. В «Неполадках» указано, какой службе нужна помощь."));
    }
    if onion == "listening" {
        return (1, tr("working", "работает"),
            tr("Your wallet address is listening on Tor.", "Адрес кошелька принимает подключения через Tor."));
    }
    // Both services finish Arti bootstrap before reporting up/ready. A
    // mailbox problem (including a full reply store) cannot undo that fact.
    if messages == "ready" || onion == "up" {
        return (1, tr("started", "запущен"),
            tr("Tor has started. See the address and Nostr statuses for delivery.",
               "Tor запущен. Доступность приёма и доставки показана в статусах адреса и Nostr."));
    }
    if service_failed {
        return (2, tr("unavailable", "недоступен"),
            tr("Tor cannot connect. Press «Check» by Auto-receive; if your network blocks Tor, try Tor bridges.",
               "Tor не может подключиться. Нажмите «Проверить» у «Автоприёма»; если сеть блокирует Tor, попробуйте мосты Tor."));
    }
    if onion == "starting" || messages == "starting" {
        return (3, tr("connecting", "подключается"),
            tr("Tor is starting. The first connection can take a few minutes.",
               "Tor запускается. Первое подключение может занять несколько минут."));
    }
    (0, tr("not started", "не запущен"),
     tr("Nothing uses Tor yet. It starts when your address or the messages need it.",
        "Tor пока ничем не занят. Он запустится, когда понадобится вашему адресу или сообщениям."))
}

/// 0.4.9A: the Nostr lamp: whether messages and contact payments get
/// through now, by the message service and the route chosen for it.
pub(crate) fn nostr_lamp(f: &Facts) -> Lamp {
    if f.nostr_off {
        return (0, tr("switched off", "выключен"),
            tr("Nostr is switched off: no messages, and payments to contacts go by hand. Switch Nostr on in this window.",
               "Nostr выключен: переписки нет, платежи контактам передаются вручную. Включите Nostr в этом окне."));
    }
    if !f.answered {
        return no_answer();
    }
    if f.tor_off && !f.direct_chat && !f.socks_chat {
        return (2, tr("needs Tor", "нужен Tor"),
            tr("Nostr is set to go through Tor, and Tor is off. Switch Tor on, or choose a direct or SOCKS5 route in Nostr relays.",
               "Nostr настроен идти через Tor, а Tor выключен. Включите Tor или выберите прямой путь или SOCKS5 в «Релеях Nostr»."));
    }
    if !f.transport.configured {
        return (0, tr("not set up", "не настроен"),
            tr("The message service is not set up. Choose relays in Nostr relays.",
               "Служба сообщений не настроена. Выберите релеи в «Релеях Nostr»."));
    }
    match f.transport.phase.as_str() {
        "ready" if f.transport.problem.is_empty() => (1, tr("working", "работает"),
            tr("The message service is ready.", "Служба сообщений готова.")),
        "ready" if f.problem_channel == "payments" => (2, tr("hindered", "с помехами"),
            tr("Payment delivery is affected. See Problems for details.", "Проблема с доставкой платежей. Подробности в «Неполадках».")),
        "ready" if f.problem_channel == "chat" => (2, tr("hindered", "с помехами"),
            tr("Chat delivery is affected. See Problems for details.", "Проблема с доставкой сообщений. Подробности в «Неполадках».")),
        "ready" => (2, tr("hindered", "с помехами"),
            tr("Message delivery is hindered. See Problems for the cause.",
               "Доставке сообщений что-то мешает. Причина указана в «Неполадках».")),
        "starting" => (3, tr("connecting", "подключается"),
            tr("Connecting to the relays. It usually takes less than a minute.",
               "Подключение к релеям. Обычно это меньше минуты.")),
        "none" => (0, tr("no message key", "нет ключа"),
            tr("Create a message key under My details to start chat.",
               "Для переписки создайте ключ сообщений в «Моих реквизитах».")),
        _ => (2, tr("not working", "не работает"),
            tr("The message service stopped. See Problems, press «Check», or choose other relays.",
               "Служба сообщений остановилась. Смотрите «Неполадки», нажмите «Проверить» или выберите другие релеи.")),
    }
}

pub(crate) fn tor_tones(f: &Facts) -> (i32, i32, i32) {
    if !f.answered {
        return (2, 2, 2);
    }
    let messages = if (f.tor_off && !f.direct_chat && !f.socks_chat) || f.nostr_off || !f.transport.configured {
        0
    } else {
        match f.transport.phase.as_str() {
            "ready" if f.transport.problem.is_empty() => 1,
            "starting" => 3,
            "none" => 0,
            _ => 2,
        }
    };
    // switched off by the owner, the direct way shows the computer's address: said in the colour of a warning
    let transactions = if !f.chain.configured {
        0
    } else if f.tor_off || not_sent(f).is_some() {
        2
    } else {
        1
    };
    let address = if f.tor_off || !f.onion.configured {
        0
    } else {
        match f.onion.phase.as_str() {
            "listening" => 1,
            "up" | "starting" | "none" => 3,
            _ => 2,
        }
    };
    (messages, transactions, address)
}

/// The third Tor, said outright: the one that carries payments to a Grin
/// address and takes them at the wallet's own.
pub(crate) fn address_line(f: &Facts) -> (String, bool) {
    let (words, good) = if f.tor_off {
        (tr("Your address: does not work without Tor — payments to an address go by hand", "Ваш адрес: без Tor не работает — платежи на адрес передаются вручную"), false)
    } else if !f.answered {
        (tr("Tor for your address: unknown — the wallet does not answer", "Tor для вашего адреса: неизвестно — кошелёк не отвечает"), false)
    } else if !f.onion.configured {
        (tr("Tor for your address: not set up — payments to an address go by hand", "Tor для вашего адреса: не настроен — платежи на адрес передаются вручную"), false)
    } else {
        match f.onion.phase.as_str() {
            "listening" => (tr("Tor for your address: on — payments can be sent to an address and arrive at yours", "Tor для вашего адреса: работает — можно отправлять на адрес и принимать на свой"), true),
            "up" if f.onion.problem.is_empty() || f.onion.problem.contains("being announced") => (tr("Tor for your address: connected, your address is being announced…", "Tor для вашего адреса: подключён, ваш адрес объявляется…"), false),
            "up" => (tr("Tor for your address: connected — sending works, your address is not reachable yet", "Tor для вашего адреса: подключён — отправка работает, ваш адрес пока недоступен"), false),
            "starting" | "none" => (tr("Tor for your address: connecting…", "Tor для вашего адреса: подключается…"), false),
            _ => (tr("Tor for your address: not working — see Problems", "Tor для вашего адреса: не работает — см. «Неполадки»"), false),
        }
    };
    (words.to_string(), good)
}

/// What can be wrong, as far as the wallet process tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    NoAnswer,
    OfflineConnection,
    RelayProbeFallback,
    LegacyBridgesUnreadable,
    NoChain,
    ChainDown,
    /// O66: the chain process cannot start because another one holds its files.
    ChainHeld,
    NotSent,
    DeliveryDown,
    DeliveryProblem,
    AutoReceiveSetup,
    /// More key branches than the risk budget (100) were opened.
    BranchBudget,
    /// 0.5.3: the words are used in another wallet at the same time.
    KeysElsewhere,
    /// Tor for the wallet's address does not work.
    AddressTor,
    /// A payment sent to an address through Tor did not get through.
    TorSend,
    HistoryRead,
    AnchorStorage,
    ArchiveStorage,
    ContactsRead,
    PaymentCommand,
    MessageSend,
}

impl Kind {
    pub(crate) fn is_command(self) -> bool {
        matches!(self, Self::PaymentCommand | Self::MessageSend)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Trouble {
    pub kind: Kind,
    /// The process's own words, already cleaned for showing; may be empty.
    pub detail: String,
}

/// O67: how far the chain is checked above the starting point the chain
/// process began from, as that process says itself ("headers verified to
/// N from a ... starting point (S)"). `None`: it does not say so now.
pub(crate) fn point_gap(f: &Facts) -> Option<u64> {
    if !f.answered || f.chain.phase != "ready" {
        return None;
    }
    let number_after = |mark: &str| -> Option<u64> {
        let rest = f.chain.problem.split_once(mark)?.1;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    let checked = number_after("headers verified to ")?;
    let start = number_after("starting point (")?;
    checked.checked_sub(start)
}

/// O67: below this many blocks a new starting point saves little.
pub(crate) const POINT_LITTLE: u64 = 20_000;
/// O67: above this many blocks a new starting point is offered.
pub(crate) const POINT_OLD: u64 = 30_000;

/// O67: what is said next to the button that makes a starting point,
/// by how far the present one lies below the checked chain.
pub(crate) fn point_hint(gap: Option<u64>) -> String {
    let Some(gap) = gap else { return String::new() };
    let blocks = spaced(gap);
    if gap < POINT_LITTLE {
        crate::fill(tr("The present point is {} blocks below the checked chain: a new one would save almost nothing now. It pays off past 20 000 blocks.", "Нынешняя точка на {} блоков ниже проверенной цепи: новая сейчас почти ничего не даст. Она окупается после 20 000 блоков."), &[&blocks])
    } else if gap > POINT_OLD {
        crate::fill(tr("The present point is {} blocks below the checked chain: a new one will make the next opening noticeably faster.", "Нынешняя точка на {} блоков ниже проверенной цепи: с новой следующий вход будет заметно быстрее."), &[&blocks])
    } else {
        crate::fill(tr("The present point is {} blocks below the checked chain: a new one would save some time at the next opening.", "Нынешняя точка на {} блоков ниже проверенной цепи: новая немного ускорит следующий вход."), &[&blocks])
    }
}

/// How the chain process says that another one has its files (`fly-chain`, `node.rs`).
const CHAIN_HELD: &str = "another chain process has the header file open";

/// O66: whether starting the wallet's processes anew is offered for this
/// trouble: where the wallet does not answer, and where the files of the
/// chain are held by a process of an earlier run.
pub(crate) fn restart_offered(kind: Kind) -> bool {
    matches!(kind, Kind::NoAnswer | Kind::ChainHeld)
}

/// What is wrong right now.
pub(crate) fn troubles(f: &Facts) -> Vec<Trouble> {
    let one = |kind, detail: &str| Trouble { kind, detail: detail.into() };
    if !f.answered {
        return vec![one(Kind::NoAnswer, "")];
    }
    let mut out = Vec::new();
    if f.legacy_bridges_unreadable {
        out.push(one(Kind::LegacyBridgesUnreadable, ""));
    }
    if f.history_read == Some(false) {
        out.push(one(Kind::HistoryRead, ""));
    }
    if f.checkpoint.gpu_storage_failure == Some(true) {
        out.push(one(Kind::AnchorStorage, ""));
    }
    if f.checkpoint.archive_storage_failure == Some(true) {
        out.push(one(Kind::ArchiveStorage, ""));
    }
    if f.contacts_read == Some(false) {
        out.push(one(Kind::ContactsRead, ""));
    }
    if !f.chain.configured {
        out.push(one(Kind::NoChain, ""));
    } else if f.chain.problem.contains(CHAIN_HELD) || f.chain.error.contains(CHAIN_HELD) {
        // the chain process stays up and says so; it does not try again by itself
        out.push(one(Kind::ChainHeld, ""));
    } else if f.chain.phase == "down" {
        out.push(one(Kind::ChainDown, &f.chain.error));
    } else if let Some(why) = not_sent(f) {
        out.push(one(Kind::NotSent, &why));
    }
    // The rest of what a working chain process says is its state, not a
    // trouble: it is shown whole in the synchronisation block (`chain_words`).
    if f.transport.configured && !f.nostr_off {
        if f.transport.phase == "down" {
            out.push(one(Kind::DeliveryDown, &f.transport.error));
        } else if !f.transport.problem.is_empty() {
            out.push(one(Kind::DeliveryProblem, &f.transport.problem));
        }
    }
    if !f.auto_receive_error.is_empty() {
        out.push(one(Kind::AutoReceiveSetup, &f.auto_receive_error));
    }
    if f.branch_budget_exceeded {
        out.push(one(Kind::BranchBudget, ""));
    }
    if f.keys_used_elsewhere {
        out.push(one(Kind::KeysElsewhere, ""));
    }
    if !f.tor_off && f.onion.configured && f.onion.phase == "failed" {
        out.push(one(Kind::AddressTor, &f.onion.problem));
    }
    for why in &f.onion_failed {
        let trouble = one(Kind::TorSend, why);
        if !out.contains(&trouble) {
            out.push(trouble);
        }
    }
    out
}

/// What it is called and what to do about it: two short lines.
pub(crate) fn words(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::AnchorStorage => (
            tr("The wallet could not access the anchor files", "Не удалось открыть или записать файлы якоря"),
            tr("Check free space and access to the wallet folder, then retry sync.", "Проверьте свободное место и доступ к папке кошелька, затем повторите синхронизацию."),
        ),
        Kind::ArchiveStorage => (
            tr("The new archive could not be saved", "Не удалось закрепить новый архив"),
            tr("Check free space and access to the wallet folder, then retry sync.", "Проверьте свободное место и доступ к папке кошелька, затем повторите синхронизацию."),
        ),
        Kind::HistoryRead => (
            tr("Payment history could not be refreshed", "Не удалось обновить историю платежей"),
            tr("Check All payments again after the wallet responds.", "Когда кошелёк ответит, снова откройте «Все операции»."),
        ),
        Kind::ContactsRead => (
            tr("Contacts could not be refreshed", "Не удалось обновить контакты"),
            tr("Open Contacts again after the wallet responds.", "Когда кошелёк ответит, снова откройте «Контакты»."),
        ),
        Kind::PaymentCommand => (
            tr("Payment preparation could not be confirmed", "Кошелёк не подтвердил подготовку платежа"),
            tr("Check All payments before starting another payment.", "Перед новой попыткой проверьте платёж в разделе «Все операции»."),
        ),
        Kind::MessageSend => (
            tr("Message submission could not be confirmed", "Кошелёк не подтвердил отправку сообщения"),
            tr("Check the conversation before sending the message again.", "Проверьте переписку перед повторной отправкой сообщения."),
        ),
        Kind::NoAnswer => (
            tr("The wallet does not answer", "Кошелёк не отвечает"),
            tr("Wait a few seconds. If it stays, lock the wallet and open it again.", "Подождите несколько секунд. Если не проходит — выйдите и откройте кошелёк снова."),
        ),
        Kind::OfflineConnection => (
            tr("No connection", "Нет подключения"),
            tr("The wallet shows saved data.", "Кошелёк показывает сохранённые данные."),
        ),
        Kind::RelayProbeFallback => (
            tr("No Nostr relays answered", "Ни один релей Nostr не ответил"),
            tr("The wallet will use its built-in relays. Check them in connection settings.", "Кошелёк будет использовать встроенные релеи. Их можно проверить в настройках подключения."),
        ),
        Kind::LegacyBridgesUnreadable => (
            tr("Could not import the old Tor bridges", "Не удалось перенести прежние мосты Tor"),
            tr("The old bridge file could not be read. Choose a connection method to continue.", "Старый файл мостов не удалось прочитать. Чтобы продолжить, выберите способ подключения."),
        ),
        Kind::NoChain => (
            tr("The network check is missing", "Нет проверки сети"),
            tr("A part of the program is missing, so the balance cannot be checked. Start the program from its own folder or install it again.", "Не хватает части программы, поэтому баланс проверить нечем. Запустите программу из её папки или установите заново."),
        ),
        Kind::ChainDown => (
            tr("The network check stopped", "Проверка сети остановилась"),
            tr("The wallet starts it again by itself. If this repeats, check the internet connection and free disk space.", "Кошелёк запускает её снова сам. Если повторяется — проверьте интернет и свободное место на диске."),
        ),
        Kind::ChainHeld => (
            tr("Another GrinSight process holds the files of the network check", "Файлы проверки сети держит другой процесс GrinSight"),
            tr("This wallet is open in another window, or a process of the last run has not ended yet — it happens when the wallet is opened again right after it was closed. Close the other window if there is one, then press “Restart the wallet”: its processes are started anew and the password is asked for again. One wallet is opened in one place at a time.", "Этот кошелёк открыт в другом окне, или ещё не завершился процесс прошлого запуска — так бывает, если открыть кошелёк сразу после закрытия. Закройте другое окно, если оно есть, и нажмите «Перезапустить кошелёк»: его процессы запустятся заново, пароль спросят снова. Один кошелёк открывают в одном месте."),
        ),
        Kind::NotSent => (
            tr("A transaction is not sent yet", "Транзакция ещё не отправлена"),
            tr("It is sent again by itself. Check the connection. Open the payment in Recent payments: there you can send it to the network again now. If Tor is closed on this network: try Tor bridges, allow direct sending in the options of the first screen, or switch Tor off — the node then sees your address.", "Она отправляется снова сама. Проверьте соединение. Откройте платёж в «Последних операциях»: там его можно отправить в сеть ещё раз сейчас. Если в этой сети закрыт Tor: попробуйте мосты Tor, разрешите прямую отправку в опциях первого экрана или выключите Tor — тогда нода увидит ваш адрес."),
        ),
        Kind::DeliveryDown => (
            tr("Message delivery stopped", "Доставка сообщений остановилась"),
            tr("Payments still go by hand (Slatepack). It is started again by itself; Tor may be blocked on this network.", "Платежи по-прежнему можно передать вручную (Slatepack). Она запускается снова сама; возможно, в этой сети закрыт Tor."),
        ),
        Kind::DeliveryProblem => (
            tr("Message delivery is hindered", "Доставке сообщений что-то мешает"),
            tr("The delivery server or Tor does not answer. Sending is retried; a payment can go by hand meanwhile.", "Не отвечает сервер доставки или Tor. Отправка повторяется; платёж пока можно передать вручную."),
        ),
        Kind::BranchBudget => (
            tr("This wallet has opened many key branches", "Кошелёк открыл много ветвей ключей"),
            tr("More than 100 key branches were opened: after restores from the words, rollbacks of the wallet files or copies on other devices. Each new branch adds a very small chance that a key repeats. Payments still work. When convenient, move the money to a wallet made from new words.", "Открыто больше 100 ветвей ключей: после восстановлений по словам, откатов файлов кошелька или копий на других устройствах. Каждая новая ветвь немного повышает очень малый шанс повтора ключа. Платежи работают. Когда будет удобно, переведите деньги в кошелёк с новыми словами."),
        ),
        Kind::KeysElsewhere => (
            tr("These words are used in another wallet too", "Эти слова используются ещё в одном кошельке"),
            tr("Keys of these words that this wallet did not give out appeared on the chain: another wallet (grin-wallet or a second GrinSight) uses the same words. This wallet moved past those keys. Do not keep both open at the same time: two wallets may give out the same key, and a payment can fail.", "В цепи появились ключи этих слов, которые этот кошелёк не выдавал: те же слова использует другой кошелёк (grin-wallet или второй GrinSight). Этот кошелёк перешёл дальше этих ключей. Не держите оба открытыми одновременно: два кошелька могут выдать один и тот же ключ, и платёж не пройдёт."),
        ),
        Kind::AutoReceiveSetup => (
            tr("Automatic receive could not be enabled", "Не удалось включить автоприём"),
            tr("The wallet could not save the setting. Check access to the wallet files. Incoming payments can still be approved manually.", "Кошелёк не смог сохранить настройку. Проверьте доступ к файлам кошелька. Входящие платежи можно принять вручную."),
        ),
        Kind::AddressTor => (
            tr("Tor for your address does not work", "Tor для вашего адреса не работает"),
            tr("The wallet starts it again by itself. Meanwhile payments to an address go by hand: the Slatepack text. Check the internet connection if this stays.", "Кошелёк запускает его снова сам. Пока платежи на адрес передаются вручную — текстом Slatepack. Если не проходит — проверьте интернет."),
        ),
        Kind::TorSend => (
            tr("A payment did not reach the address over Tor", "Платёж не дошёл до адреса через Tor"),
            tr("The money stays reserved. Open “All payments”, show the payment's text and send it over Tor again or pass it by hand; or cancel the payment under “Waiting for you”.", "Деньги остаются в резерве. Откройте «Все операции», покажите текст платежа и отправьте его через Tor ещё раз или передайте вручную; либо отмените платёж в «Ждут вас»."),
        ),
    }
}

/// A trouble as it was seen: when it began and whether it is still there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub at: u64,
    pub trouble: Trouble,
    pub open: bool,
}

/// Session summary for one known failure. Only the category and its timeline
/// are retained here; process output and payment/contact data stay out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReportEntry {
    pub kind: Kind,
    pub first_at: u64,
    /// Start of the latest episode, independent of polling frequency.
    pub last_at: u64,
    pub resolved_at: Option<u64>,
    pub episodes: u32,
    // Current distinct failures of this kind in the last successful snapshot.
    // The detail cards can be evicted while a source is unreachable.
    instances: usize,
}

/// The troubles of this session, oldest first, no more than `KEPT`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Journal {
    pub(crate) last_ui_failure: Option<u64>,
    entries: Vec<Entry>,
    // At most one record per enum variant, regardless of session duration.
    report: Vec<ReportEntry>,
    active_count: usize,
    // 0.5.1G: troubles that began since the window last took them, for Logs
    fresh: Vec<Trouble>,
}

/// How many troubles are remembered.
pub(crate) const KEPT: usize = 24;
/// How many of them the main screen shows.
pub(crate) const SHOWN: usize = 3;

impl Journal {
    /// A complete snapshot (fixtures and previews).
    pub(crate) fn note(&mut self, now: u64, current: &[Trouble]) {
        self.record(now, current, |kind| !kind.is_command());
    }

    /// Silence from a failed RPC supplies no evidence that its previous
    /// problem cleared. The two connection choices come from local UI state.
    pub(crate) fn note_observed(&mut self, now: u64, current: &[Trouble], facts: &Facts) {
        self.record(now, current, |kind| match kind {
            Kind::NoAnswer | Kind::OfflineConnection | Kind::RelayProbeFallback => true,
            Kind::HistoryRead => facts.history_read.is_some(),
            Kind::AnchorStorage => facts.answered && facts.checkpoint.gpu_storage_failure.is_some(),
            Kind::ArchiveStorage => facts.answered && facts.checkpoint.archive_storage_failure.is_some(),
            Kind::ContactsRead => facts.contacts_read.is_some(),
            Kind::AutoReceiveSetup | Kind::BranchBudget | Kind::KeysElsewhere => facts.answered && facts.wallet_info_answered,
            Kind::NotSent => facts.answered && facts.chain.phase == "ready",
            Kind::DeliveryProblem => facts.answered && (facts.nostr_off || !facts.transport.configured
                || facts.transport.phase == "ready"),
            Kind::AddressTor | Kind::TorSend => facts.answered
                && (!facts.onion.configured || !facts.onion.phase.is_empty()),
            Kind::PaymentCommand | Kind::MessageSend => false,
            _ => facts.answered,
        });
    }

    /// A payment/message command has a result only when explicitly attempted.
    pub(crate) fn operation(&mut self, now: u64, kind: Kind, failed: bool) {
        debug_assert!(kind.is_command());
        let result = Trouble { kind, detail: String::new() };
        self.record(now, if failed { std::slice::from_ref(&result) } else { &[] }, |k| k == kind);
    }

    fn record(&mut self, now: u64, current: &[Trouble], observed: impl Fn(Kind) -> bool) {
        for entry in &mut self.entries {
            if entry.open && observed(entry.trouble.kind) && !current.contains(&entry.trouble) {
                entry.open = false;
            }
        }
        for row in &mut self.report {
            if row.resolved_at.is_none() && observed(row.kind) && !current.iter().any(|t| t.kind == row.kind) {
                row.resolved_at = Some(now.max(row.last_at));
            }
        }
        for trouble in current {
            if !self.entries.iter().any(|e| e.open && &e.trouble == trouble) {
                self.entries.push(Entry { at: now, trouble: trouble.clone(), open: true });
                if self.fresh.len() < KEPT { self.fresh.push(trouble.clone()); }
            }
            if trouble.kind == Kind::OfflineConnection {
                continue; // The owner chose to use saved data.
            }
            if let Some(row) = self.report.iter_mut().find(|r| r.kind == trouble.kind) {
                if let Some(end) = row.resolved_at.take() {
                    row.last_at = now.max(end);
                    row.episodes = row.episodes.saturating_add(1);
                }
            } else {
                self.report.push(ReportEntry {
                    kind: trouble.kind, first_at: now, last_at: now, resolved_at: None, episodes: 1,
                    instances: 0,
                });
            }
        }
        for row in &mut self.report {
            if observed(row.kind) || current.iter().any(|t| t.kind == row.kind) {
                row.instances = self.entries.iter().filter(|e| e.open && e.trouble.kind == row.kind).count();
            }
        }
        let offline = self.entries.iter().filter(|e| e.open && e.trouble.kind == Kind::OfflineConnection).count();
        self.active_count = self.report.iter().fold(offline, |count, row| count.saturating_add(row.instances));
        self.trim_entries();
    }

    fn trim_entries(&mut self) {
        let mut extra = self.entries.len().saturating_sub(KEPT);
        if extra == 0 { return; }
        // Retire old closed cards first.
        self.entries.retain(|entry| {
            if extra > 0 && !entry.open {
                extra = extra.saturating_sub(1);
                return false;
            }
            true
        });
        if extra == 0 { return; }
        // More than KEPT simultaneous failures. Preserve the most recent
        // representative of each kind so its action remains reachable.
        let mut protected = Vec::new();
        for (index, entry) in self.entries.iter().enumerate().rev() {
            if !protected.iter().any(|(kind, _)| kind == &entry.trouble.kind) {
                protected.push((entry.trouble.kind, index));
                if protected.len() == KEPT { break; }
            }
        }
        let mut index = 0usize;
        self.entries.retain(|_| {
            let keep = extra == 0 || protected.iter().any(|(_, i)| *i == index);
            index = index.saturating_add(1);
            if !keep { extra = extra.saturating_sub(1); }
            keep
        });
    }

    /// 0.5.1G: the troubles that began since the last call, once each.
    pub(crate) fn take_fresh(&mut self) -> Vec<Trouble> {
        std::mem::take(&mut self.fresh)
    }

    /// Unresolved first, most recent change first within either group.
    pub(crate) fn report(&self) -> Vec<&ReportEntry> {
        let mut rows: Vec<_> = self.report.iter().collect();
        rows.sort_by_key(|r| (r.resolved_at.is_some(), std::cmp::Reverse(r.resolved_at.unwrap_or(r.last_at))));
        rows
    }

    /// The newest first.
    pub(crate) fn newest(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().rev().take(SHOWN)
    }

    /// A resolved problem can be newer than one that still needs attention.
    pub(crate) fn featured(&self) -> Option<&Entry> {
        self.entries.iter().rev().find(|entry| entry.open).or_else(|| self.entries.last())
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// The current count is independent of the retained session history.
    pub(crate) fn active_count(&self) -> usize {
        self.active_count
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[test]
fn phase_details_distinguish_an_observed_zero_from_an_unreached_milestone() {
    let value = serde_json::json!({"peer":{"elapsed_ms":51,"p2p_payload_bytes":0,"peers":2},"wallet":null});
    let summary = phase_summary(&value);
    assert!(summary.as_deref().is_some_and(|s| s.contains("not ready") && s.contains("first peer 0.1 s")
        && s.contains("headers —") && s.contains("peers 2") && !s.contains("data")), "{summary:?}");
    let ready = phase_summary(&serde_json::json!({"peer":{"elapsed_ms":11825,"p2p_payload_bytes":0,"peers":1},
        "wallet":{"elapsed_ms":15350,"p2p_payload_bytes":3_500_000,"peers":4}}));
    assert!(ready.as_deref().is_some_and(|s| s.starts_with("Wallet ready in 15.4 s") && s.contains("first peer 11.8 s")
        && s.contains("data 3.3 MB") && s.contains("peers 4")), "{ready:?}");
    let facts = Facts { answered: true, sync_phases: summary.clone(), ..Facts::default() };
    assert!(rows(&facts).iter().any(|r| Some(&r.value) == summary.as_ref() && r.tone == 0));
    assert!(phase_summary(&serde_json::json!({"wallet":null})).is_none());
}

#[cfg(test)]
#[test]
fn the_way_to_verified_is_a_list_with_running_times_until_the_wallet_is_at_the_tip() {
    let mark = |ms: u64| serde_json::json!({"elapsed_ms": ms, "p2p_payload_bytes": 0, "peers": 2});
    let value = serde_json::json!({"peer": mark(17_600), "headers": mark(17_600), "state": null, "blocks": null,
        "quorum": mark(20_300), "wallet": null, "now_ms": 84_000});
    let mut f = Facts {
        answered: true,
        sync_phases: phase_summary(&value),
        sync_steps: phase_steps(&value),
        chain: Part { configured: true, phase: "ready".into(),
            problem: "headers verified to 4143723 from a built-in starting point (4115520); collecting the state at 4140720: 288 of 308 pieces; no node is connected (65 known; last at 10:39)".into(),
            ..Part::default() },
        ..Facts::default()
    };
    let shown = rows(&f);
    let value_of = |label: &str| shown.iter().find(|r| r.label == label).map(|r| r.value.clone());
    assert_eq!(value_of("Until verified").as_deref(), Some("going on for 1 min 24 s"));
    assert_eq!(value_of("Connected to a Grin node").as_deref(), Some("✓ in 17.6 s"));
    // the state is worked on: its time runs from the last step reached before it
    assert_eq!(value_of("Network state collected").as_deref(), Some("in progress 1 min 06 s · 288 of 308 pieces"));
    assert_eq!(value_of("Blocks up to the tip").as_deref(), Some("not yet"));
    assert_eq!(value_of("Chain tip verified").as_deref(), Some("✓ in 20.3 s"));
    assert!(value_of("First sync milestones").is_none());
    // a statement with "; " inside its brackets is one line
    assert!(chain_words(&f).iter().any(|line| line == "no node is connected (65 known; last at 10:39)"));
    assert_eq!(statements("a; b (c; d); e"), vec!["a", "b (c; d)", "e"]);
    // at the tip: the run in one line again
    let done = serde_json::json!({"peer": mark(17_600), "headers": mark(17_600), "state": mark(70_000), "blocks": mark(90_000),
        "quorum": mark(20_300), "wallet": mark(95_000), "now_ms": 96_000});
    f.sync_steps = phase_steps(&done);
    f.sync_phases = phase_summary(&done);
    let shown = rows(&f);
    assert!(shown.iter().any(|r| r.label == "First sync milestones"));
    assert!(!shown.iter().any(|r| r.label == "Until verified"));
}

#[cfg(test)]
mod lamp_tests {
    use super::{nostr_lamp, tor_lamp, Facts, Part};

    fn part(phase: &str) -> Part {
        Part { configured: true, phase: phase.into(), ..Part::default() }
    }

    fn facts(onion: &str, transport: &str) -> Facts {
        Facts { answered: true, onion: part(onion), transport: part(transport), chain: part("ready"), ..Facts::default() }
    }

    #[test]
    fn the_tor_lamp_needs_a_proof_to_say_working() {
        assert_eq!(tor_lamp(&facts("listening", "starting")).0, 1);
        assert_eq!(tor_lamp(&facts("starting", "ready")).0, 1);
        // Mailbox readiness already required Tor bootstrap on this route.
        let mut hindered = facts("starting", "ready");
        hindered.transport.problem = "relay: no answer".into();
        assert_eq!(tor_lamp(&hindered), tor_lamp(&facts("starting", "ready")));
        assert_ne!(tor_lamp(&hindered).2, tor_lamp(&facts("listening", "ready")).2);
        assert_eq!(nostr_lamp(&hindered).0, 2);
        assert_eq!(tor_lamp(&facts("failed", "starting")).0, 2);
        assert_eq!(tor_lamp(&facts("up", "down")).0, 2);
        assert_eq!(tor_lamp(&facts("up", "starting")).0, 1);
        assert_eq!(tor_lamp(&facts("none", "none")).0, 0);
        // a message service reached directly says nothing about Tor
        let mut direct = facts("none", "ready");
        direct.direct_chat = true;
        assert_eq!(tor_lamp(&direct).0, 0);
        direct.direct_chat = false;
        direct.socks_chat = true;
        assert_eq!(tor_lamp(&direct).0, 0);
        // a transaction Tor could not send
        let mut unsent = facts("up", "starting");
        unsent.chain.problem = format!("{}tx 1", super::NOT_SENT);
        assert_eq!(tor_lamp(&unsent).0, 2);
        let mut off = facts("listening", "ready");
        off.tor_off = true;
        assert_eq!(tor_lamp(&off).0, 0);
        assert_eq!(tor_lamp(&Facts::default()).0, 2, "no answer from the wallet");
    }

    #[test]
    fn every_lamp_says_what_to_do() {
        let mut cases = vec![facts("listening", "ready"), facts("failed", "down"), facts("up", "starting"), facts("none", "none"), Facts::default()];
        let mut off = facts("listening", "ready");
        off.tor_off = true;
        off.nostr_off = true;
        cases.push(off);
        let mut needs_tor = facts("none", "down");
        needs_tor.tor_off = true;
        cases.push(needs_tor);
        let mut hindered = facts("listening", "ready");
        hindered.transport.problem = "relay: no answer".into();
        cases.push(hindered);
        let mut unset = facts("none", "none");
        unset.transport.configured = false;
        cases.push(unset);
        for f in &cases {
            for (tone, word, hint) in [tor_lamp(f), nostr_lamp(f)] {
                assert!((0..=3).contains(&tone));
                assert!(!word.is_empty() && hint.len() > word.len(), "{word}: a hint for every case");
            }
        }
    }

    #[test]
    fn relay_problems_preserve_the_other_channel() {
        let mut facts = Facts::default();
        facts.transport.problem = "unreachable".into();
        assert!(facts.chat_hindered() && facts.payment_hindered());
        facts.problem_channel = "chat".into();
        assert!(facts.chat_hindered() && !facts.payment_hindered());
        facts.problem_channel = "payments".into();
        assert!(!facts.chat_hindered() && facts.payment_hindered());
        facts.transport.problem.clear();
        assert!(!facts.chat_hindered() && !facts.payment_hindered());
    }

    #[test]
    fn the_nostr_lamp_follows_the_message_service() {
        assert_eq!(nostr_lamp(&facts("listening", "ready")).0, 1);
        let mut hindered = facts("listening", "ready");
        hindered.transport.problem = "relay: no answer".into();
        assert_eq!(nostr_lamp(&hindered).0, 2);
        assert_eq!(nostr_lamp(&facts("listening", "starting")).0, 3);
        assert_eq!(nostr_lamp(&facts("listening", "down")).0, 2);
        assert_eq!(nostr_lamp(&facts("listening", "none")).0, 0);
        let mut off = facts("listening", "ready");
        off.nostr_off = true;
        assert_eq!(nostr_lamp(&off).0, 0);
        // over Tor with Tor switched off it cannot work; directly it can
        let mut no_tor = facts("none", "down");
        no_tor.tor_off = true;
        assert_eq!(nostr_lamp(&no_tor).0, 2);
        let mut direct = facts("none", "ready");
        direct.tor_off = true;
        direct.direct_chat = true;
        assert_eq!(nostr_lamp(&direct).0, 1);
        assert_eq!(nostr_lamp(&Facts::default()).0, 2, "no answer from the wallet");
    }
}
