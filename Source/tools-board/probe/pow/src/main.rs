#![forbid(unsafe_code)]

use fly_board_pow::{leading_zero_bits, mine, EventTemplate};
use serde_json::{json, Value};
use std::io::{self, Write};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

const TRIALS: usize = 10;
const DIFFICULTIES: [u16; 5] = [16, 18, 20, 22, 24];
const PUBLIC: &str = "a48380f4cfcc1ad5378294fcac36439770f9c878dd880ffa94bb74ea54a6f243";
const CONTENT: &str = "Synthetic listing for an offline timing test.\n\"Offer\" in GRIN. Пример объявления. 日本語. No offers are published.";

fn emit(output: &mut impl Write, row: Value) -> io::Result<()> {
    writeln!(output, "{row}")?;
    output.flush()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut output = io::stdout().lock();
    let cancelled = AtomicBool::new(false);
    emit(
        &mut output,
        json!({
            "record": "environment", "format": 1, "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH, "release": !cfg!(debug_assertions),
            "workers": 1, "trials_per_difficulty": TRIALS, "time_unit": "ns",
            "fixture": "listing-v1", "sha2": "0.10.9"
        }),
    )?;
    for difficulty in DIFFICULTIES {
        let mut times = [0; TRIALS];
        for (sample, elapsed) in times.iter_mut().enumerate() {
            let tags = vec![
                vec!["d".into(), format!("synthetic-listing-{sample:02}")],
                vec!["title".into(), "Proof-of-work benchmark".into()],
                vec!["published_at".into(), "1770000000".into()],
                vec!["expiration".into(), "1772592000".into()],
                vec!["price".into(), "1.0".into(), "GRIN".into()],
                vec!["location".into(), "test only".into()],
                vec!["t".into(), "sell".into()],
                vec!["t".into(), "grin".into()],
                vec!["a".into(), format!("30078:{PUBLIC}:synthetic-board")],
            ];
            let event = EventTemplate {
                pubkey: PUBLIC,
                created_at: 1_770_000_000,
                kind: 30_402,
                tags: &tags,
                content: CONTENT,
            };
            let started = Instant::now();
            let proof = mine(&event, difficulty, 0, &cancelled)?;
            *elapsed = started.elapsed().as_nanos();
            let id: String = proof.id.iter().map(|byte| format!("{byte:02x}")).collect();
            emit(
                &mut output,
                json!({
                    "record": "trial", "difficulty": difficulty, "fixture_index": sample,
                    "elapsed_ns": *elapsed, "first_nonce": 0, "nonce": proof.nonce,
                    "attempts": proof.attempts, "id": id, "bits": leading_zero_bits(&proof.id),
                    "encoded_bytes": proof.encoded_bytes
                }),
            )?;
        }
        times.sort_unstable();
        let [_, _, _, _, fifth, sixth, _, _, ninth, _] = times;
        emit(
            &mut output,
            json!({
                "record": "summary", "difficulty": difficulty, "trials": TRIALS,
                "p50_ns": fifth.saturating_add(sixth) / 2, "p90_ns": ninth
            }),
        )?;
    }
    Ok(())
}
