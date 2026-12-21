//! First arrivals during this run. A past milestone does not attest to the current tip.
use super::{row, said, spaced, Facts, Row};
use crate::{fill, tr};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Steps {
    pub marks: [Option<u64>; STEP_KEYS.len()],
    pub now_ms: Option<u64>,
}

const STEP_KEYS: [&str; 6] = ["peer", "headers", "state", "blocks", "quorum", "wallet"];

pub(crate) fn phase_steps(value: &serde_json::Value) -> Option<Steps> {
    let phases = value.as_object()?;
    let now_ms = phases.get("now_ms").and_then(serde_json::Value::as_u64);
    let marks = STEP_KEYS.map(|key| phases.get(key)?.get("elapsed_ms")?.as_u64());
    Some(Steps { marks, now_ms })
}

fn seconds(ms: u64) -> String {
    let tenths = ms.saturating_add(50) / 100;
    format!("{}{}{} {}", tenths / 10, tr(".", ","), tenths % 10, tr("s", "с"))
}

/// A span of the run: tenths of a second under a minute, minutes after.
fn duration_words(ms: u64) -> String {
    if ms >= 60_000 {
        return crate::live::span_words(ms / 1000);
    }
    seconds(ms)
}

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
    let mut line = match wallet {
        Some((ms, _, _)) => fill(tr("Wallet ready in {}", "Кошелёк готов за {}"), &[&seconds(ms)]),
        None => tr("The wallet is not ready yet", "Кошелёк ещё не готов").to_owned(),
    };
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

/// Only the first unfinished stage gets a running timer. Later stages can
/// already have a timestamp because chain checks run concurrently.
fn step_rows(f: &Facts, steps: &Steps) -> Vec<Row> {
    let names: [&str; STEP_KEYS.len()] = [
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
    let current = steps.marks.iter().position(Option::is_none);
    for (i, (name, mark)) in names.into_iter().zip(steps.marks).enumerate() {
        let (value, tone) = match mark {
            Some(ms) => (fill(tr("✓ in {}", "✓ за {}"), &[&duration_words(ms)]), 1),
            None if Some(i) == current => {
                let since = steps.marks.iter().take(i).flatten().max().copied().unwrap_or(0);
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

pub(super) fn rows(f: &Facts) -> Vec<Row> {
    if let Some(steps) = &f.sync_steps {
        if steps.marks.last() == Some(&None) && f.chain.phase == "ready" {
            return step_rows(f, steps);
        }
    }
    match &f.sync_phases {
        Some(stamps) => vec![row(tr("First sync milestones", "Этапы этого запуска"), stamps.clone(), 0)],
        None => Vec::new(),
    }
}
