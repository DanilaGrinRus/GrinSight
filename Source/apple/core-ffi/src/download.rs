//! "Download the update" (ADR-081) for the SwiftUI window: the same checks as
//! in the Slint one, over `fly_update::fetch`. The owner installs the package.

use crate::calls::{text, Answer};
use fly_update::fetch::{fetch, forget, place, renamed, Failure, Order};
use fly_update::{Asset, VerifiedAsset};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

enum Stage {
    Idle,
    Running { stop: Arc<AtomicBool>, done: u64, total: u64 },
    Ready { path: PathBuf, trusted: VerifiedAsset },
    Failed(&'static str),
}

static STAGE: Mutex<Stage> = Mutex::new(Stage::Idle);

/// The owner stops it, the wallet locks or its route changes.
pub(crate) fn stop() {
    if let Ok(stage) = STAGE.lock() {
        if let Stage::Running { stop, .. } = &*stage { stop.store(true, Ordering::SeqCst); }
    }
}

pub(crate) fn state() -> Answer {
    Ok(match &*STAGE.lock().map_err(|_| "internal")? {
        Stage::Idle => json!({ "stage": "idle" }),
        #[allow(clippy::cast_precision_loss)]
        Stage::Running { done, total, .. } => json!({ "stage": "running", "share": if *total > 0 { *done as f64 / *total as f64 } else { 0. },
            "done": done.div_ceil(1_000_000), "total": total.div_ceil(1_000_000) }),
        Stage::Ready { path, trusted } => json!({ "stage": "ready", "file": path, "renamed": renamed(path, trusted) }),
        Stage::Failed(why) => json!({ "stage": "failed", "why": why }),
    })
}

/// `way`, `bridges`: the route of the open wallet; `into`: its owner's Downloads.
pub(crate) fn start(args: &Value) -> Answer {
    if !fly_update::public_key_configured() { return Err("unavailable"); }
    let direct = match text(args, "way")? { "pending" | "" => return Err("bad_call"), way => way == "direct" };
    let root = crate::place::settings_folder(args)?;
    let (helper, into) = (crate::place::path(args, "chain")?, crate::place::path(args, "into")?);
    let (bridges, current, version) = (text(args, "bridges")?.to_owned(), text(args, "current")?.to_owned(), text(args, "version")?.to_owned());
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut stage = STAGE.lock().map_err(|_| "internal")?;
        if matches!(*stage, Stage::Running { .. }) { return Err("busy"); }
        *stage = Stage::Running { stop: stop.clone(), done: 0, total: 0 };
    }
    let begun = std::thread::Builder::new().name("update-download".into()).spawn(move || {
        let (folder, tor) = (root.join("updates"), root.join("release-tor"));
        let order = Order {
            helper: &helper, folder: &folder, tor: &tor, bridges: &bridges, direct, current: &current, version: &version, asset: Asset::MacOsDmg,
        };
        let result = fetch(&order, &|| !stop.load(Ordering::SeqCst), &mut |now, whole| {
            if let Ok(mut stage) = STAGE.lock() {
                if let Stage::Running { done, total, .. } = &mut *stage { (*done, *total) = (now, whole); }
            }
        }).and_then(|(package, trusted)| {
            let path = place(&package, &trusted, &into)?;
            forget(&package);
            Ok((path, trusted))
        });
        if let Ok(mut stage) = STAGE.lock() {
            *stage = match result {
                Ok((path, trusted)) => Stage::Ready { path, trusted },
                Err(Failure::Cancelled) => Stage::Idle,
                Err(why) => Stage::Failed(why.code()),
            };
        }
    });
    if begun.is_err() {
        if let Ok(mut stage) = STAGE.lock() { *stage = Stage::Failed(Failure::Storage.code()); }
    }
    state()
}

/// The file, if it is still the one that was checked: another program could
/// have changed it since.
pub(crate) fn checked() -> Answer {
    let (path, trusted) = match &*STAGE.lock().map_err(|_| "internal")? {
        Stage::Ready { path, trusted } => (path.clone(), trusted.clone()),
        _ => return Err("bad_call"),
    };
    if trusted.verify_file(&path).is_ok() { return Ok(json!(path)); }
    if let Ok(mut stage) = STAGE.lock() { *stage = Stage::Failed("changed"); }
    Err("changed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_needs_a_chosen_route_and_nothing_is_shown_before_it_is_checked() {
        let args = json!({ "first": "/x/profile", "way": "pending", "bridges": "", "chain": "/x/chain", "into": "/x", "current": "0.6.7", "version": "0.6.8" });
        assert!(start(&args).is_err());
        assert_eq!(state().map(|now| now["stage"].clone()), Ok(json!("idle")));
        assert_eq!(checked(), Err("bad_call"));
        stop();
    }
}
