//! A verified preview binds the owner’s comparison point to the exact file.
use super::*;

#[derive(Deserialize)]
struct Preview {
    kind: String,
    height: u64,
    hash: String,
    samples: u64,
    // Required in the worker response, omitted from the public summary.
    #[serde(rename = "id")]
    _id: String,
}

/// What the `.gszkr` format allows. The chain worker alone decides whether a
/// file is a point; here only its place and size are looked at.
const MAX_POINT: u64 = 3 * (3 << 20) + (128 << 10);

/// Why the worker did not take a file, word for word for the window.
const NOT_TAKEN: [&str; 8] = ["point_retired", "point_unbalanced", "point_refused", "point_other_branch",
    "point_not_better", "point_storage", "point_unreadable", "point_path"];

fn extension(file: &Path, suffix: &str) -> bool {
    file.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(suffix))
}

/// Bind the operation to the offer the owner saw: the point in force, and the
/// coins of the wallet in balance with it.
fn point_offered(status: &Value, height: u64) -> bool {
    let at = |field| status.pointer(field).and_then(Value::as_u64) == Some(height);
    height != 0
        && status.get("export_kind").and_then(Value::as_str) == Some("gszkr")
        && status.pointer("/gpu_point/state").and_then(Value::as_str) == Some("current")
        && at("/height") && at("/gpu_point/proof_height") && at("/gpu_point/m5/height")
        && status.pointer("/gpu_point/m5/phase").and_then(Value::as_str) == Some("ready")
        && status.pointer("/gpu_point/m5/verified_height").and_then(Value::as_u64)
            .is_some_and(|v| v >= height
                && Some(v) == status.pointer("/gpu_point/selected_height").and_then(Value::as_u64))
}

fn digest(path: &Path, limit: u64) -> Option<(u64, String)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    if !local_import_path(path) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject junctions as well as file links before opening their targets.
        let components: Vec<_> = path.ancestors().collect();
        for entry in components.into_iter().rev() {
            if entry.symlink_metadata().ok()?.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
    }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > limit {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut hash = Sha256::new();
    let len = std::io::copy(&mut file.take(limit.saturating_add(1)), &mut hash).ok()?;
    (len == meta.len()).then(|| (len, hex::encode(hash.finalize())))
}

// Validate every path that comes from the window lexically, before even
// querying its metadata: a local disk only, no share, no device and no `..`.
// The chain checks the same boundary again when installing the pair.
pub(super) fn local_import_path(path: &Path) -> bool {
    use std::path::Component;
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || path.components().any(|c| matches!(c, Component::Normal(s) if s.to_string_lossy().contains(':')))
        {
            return false;
        }
    }
    true
}

fn import_request(p: &HostParams) -> Result<Value, HostFail> {
    let invalid = || bad_params("select a .gszkr file");
    if p.expected_height.is_some() || p.checkpoint_path.is_some() || p.proof_path.is_some() {
        return Err(invalid());
    }
    let file = p.file_path.as_deref().filter(|p| extension(p, "gszkr")).ok_or_else(invalid)?;
    // refuses a share, a link and a file of an impossible size before the worker opens it
    digest(file, MAX_POINT).ok_or_else(invalid)?;
    Ok(json!({"action":"import_point","file_path":file}))
}

fn import_reply(reply: &Value) -> Result<Value, HostFail> {
    let state = reply.get("state").and_then(Value::as_str)
        .filter(|state| matches!(*state, "in_force" | "waiting_headers" | "ahead_of_clock" | "below_start"))
        .ok_or_else(|| fail(-32033, "checkpoint_import_refused", ""))?;
    // An older point may be in force while this one waits.
    let field = if state == "in_force" { "/point/proof_height" } else { "/point/waiting_height" };
    Ok(json!({"imported":true,"state":state,"height":reply.pointer(field).and_then(Value::as_u64)}))
}

fn hex_digest(text: &str) -> bool {
    profile::is_lower_hex(text, 64)
}

pub(super) fn file_start_disabled() -> HostFail {
    fail(-32033, "checkpoint_start_import_disabled", "a starting point from a file is not accepted")
}

fn preserved_destination(p: &HostParams) -> Result<&PathBuf, HostFail> {
    p.file_path.as_ref().filter(|path| {
        local_import_path(path) && path.extension().and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gshp"))
    }).ok_or_else(|| bad_params("select a .gshp destination"))
}

fn export_destination(p: &HostParams) -> Result<&PathBuf, HostFail> {
    let file = p
        .file_path
        .as_ref()
        .ok_or_else(|| bad_params("select a destination"))?;
    if !local_import_path(file)
        || file.file_name().is_none()
        || p.checkpoint_path.is_some()
        || p.proof_path.is_some()
    {
        return Err(bad_params("select a destination"));
    }
    // a height goes with the point in force and only with it
    if p.expected_height.is_some() != extension(file, "gszkr") || p.expected_height == Some(0) {
        return Err(bad_params("select a .gszkr file for the point in force"));
    }
    Ok(file)
}

fn same_folder(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (a.metadata(), b.metadata()) {
            return (a.dev(), a.ino()) == (b.dev(), b.ino());
        }
    }
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Whether a new file at `destination` stays out of every folder with the data of the wallet,
/// its chain and its guard. A file there with the name of a journal would be taken for the
/// newest one, and the wallet would never open again. The file does not exist yet, so its
/// folder is what gets resolved.
fn outside_wallet(places: &Places, instance: &[u8; 16], destination: &Path) -> std::io::Result<bool> {
    let parent = destination.parent().ok_or(std::io::ErrorKind::InvalidInput)?.canonicalize()?;
    // the wallet's own folders by name as well: each of them can be a link out of the profile
    let mut kept = vec![places.profile.clone(), places.guard_root.clone(),
        session::journal_dir(&places.profile, instance), session::chain_dir(&places.profile, instance)];
    kept.extend(places.previous_guard_root.clone());
    kept.extend(session::guard_path(places, instance).ok());
    for folder in kept {
        match folder.canonicalize() {
            Ok(folder) => {
                if parent.ancestors().any(|above| same_folder(above, &folder)) {
                    return Ok(false);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

impl Host {
    pub(super) fn previous_chain(&self) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let profile = &self.places.profile;
        let instance = &wallet.instance;
        let (copies, bytes) = session::previous_chain::inventory(profile, instance)
            .map_err(|_| fail(-32033, "previous_chain_unavailable", ""))?;
        let export = self.places.chain.is_some()
            && session::previous_chain::published_pairs(profile, instance, wallet.network.name())
                .is_ok_and(|pairs| !pairs.is_empty());
        Ok(json!({"copies": copies, "bytes": bytes, "can_export": export}))
    }

    pub(super) fn delete_previous_chain(&self, p: &HostParams) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        if p.confirmed != Some(true) {
            return Err(bad_params("confirm deletion"));
        }
        session::previous_chain::delete(&self.places.profile, &wallet.instance)
            .map_err(|_| fail(-32033, "previous_chain_delete_refused", ""))?;
        self.previous_chain()
    }

    pub(super) fn export_preserved_checkpoint(&self, p: &HostParams) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let destination = preserved_destination(p)?;
        let refused = || fail(-32033, "checkpoint_export_refused", "");
        if !outside_wallet(&self.places, &wallet.instance, destination).unwrap_or(false)
            || destination.symlink_metadata().is_ok()
        {
            return Err(refused());
        }
        let pairs = session::previous_chain::published_pairs(&self.places.profile, &wallet.instance, wallet.network.name())
            .map_err(|_| refused())?;
        for (point, proof) in pairs {
            let output = self.checkpoint_tool("pack-checkpoint", "checkpoint_export_unavailable")?
                .arg(point).arg(proof).arg(destination).output().map_err(|_| refused())?;
            if !output.status.success() {
                continue;
            }
            let result: Preview = serde_json::from_slice(&output.stdout).map_err(|_| refused())?;
            if result.kind == "sampled" && result.samples > 0 && hex_digest(&result.hash) {
                return Ok(json!({"exported": true, "height": result.height, "hash": result.hash,
                    "samples": result.samples, "kind": result.kind}));
            }
            return Err(refused());
        }
        Err(refused())
    }

    pub(super) fn import_point(&self, p: &HostParams) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let request = import_request(p)?;
        if wallet.network != Network::Main {
            return Err(fail(-32033, "checkpoint_import_refused", ""));
        }
        // Without a verdict of the worker nothing is known about the file.
        let reply = self.checkpoint_live(request).map_err(|err| {
            if err.kind == "checkpoint_control_refused" {
                fail(-32033, "chain_busy", "")
            } else { err }
        })?;
        import_reply(&reply)
    }

    pub(super) fn checkpoint_live(&self, request: Value) -> Result<Value, HostFail> {
        let wallet = self
            .runner
            .as_ref()
            .ok_or_else(|| fail(-32040, "locked", ""))?;
        let line = json!({"jsonrpc":"2.0","id":1,"method":"paycore.chain.checkpoint_control",
            "params":{"request":request}})
        .to_string();
        let reply = wallet
            .runner
            .call(&line)
            .map_err(|_| fail(-32033, "checkpoint_unavailable", ""))?;
        let value: Value =
            serde_json::from_str(&reply).map_err(|_| fail(-32033, "checkpoint_unavailable", ""))?;
        value.get("result").cloned().ok_or_else(|| {
            let message = value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let detail = value
                .pointer("/error/data/reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(kind) = NOT_TAKEN.iter().copied().find(|kind| detail == *kind || message == *kind) {
                fail(-32033, kind, "")
            } else if detail.contains("a starting point from a file is not accepted") {
                file_start_disabled()
            } else if message.contains("different starting point")
                || detail.contains("different starting point")
            {
                fail(-32033, "checkpoint_different_start", "")
            } else {
                fail(-32033, "checkpoint_control_refused", "")
            }
        })
    }

    pub(super) fn make_own_point(&self) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let owner = wallet.own_point.as_ref().ok_or_else(|| fail(-32033, "no_point", ""))?;
        let status = self.checkpoint_live(json!({"action":"status"}))?;
        if !matches!(status.get("origin").and_then(Value::as_str), Some("release" | "own")) {
            return Err(fail(-32033, "no_point", ""));
        }
        let line = json!({"jsonrpc":"2.0","id":1,"method":"paycore.chain.point","params":{}}).to_string();
        let reply = wallet.runner.call(&line).map_err(|_| fail(-32033, "no_point", "did not answer"))?;
        let value: Value = serde_json::from_str(&reply).map_err(|_| fail(-32033, "no_point", ""))?;
        let record = value.pointer("/result/point").and_then(Value::as_str).ok_or_else(|| {
            let reason = value.pointer("/error/data/reason").and_then(Value::as_str).unwrap_or_default();
            fail(-32033, "no_point", reason)
        })?;
        let height = owner.save(record.to_string()).map_err(|_| fail(-32033, "own_point_save_unconfirmed", ""))?;
        Ok(json!({"saved":true,"height":height}))
    }

    pub(super) fn export_checkpoint(&self, p: &HostParams) -> Result<Value, HostFail> {
        let wallet = self.runner.as_ref().ok_or_else(|| fail(-32040, "locked", ""))?;
        let file = export_destination(p)?;
        let refused = || fail(-32033, "checkpoint_export_refused", "");
        if !outside_wallet(&self.places, &wallet.instance, file).unwrap_or(false) {
            return Err(refused());
        }
        let offered = self
            .checkpoint_live(json!({"action":"status"}))
            .map_err(|_| fail(-32033, "checkpoint_export_unavailable", ""))?;
        if !matches!(
            offered.get("export_kind").and_then(Value::as_str),
            Some("sampled" | "extended" | "gszkr")
        ) {
            return Err(fail(-32033, "checkpoint_export_unavailable", ""));
        }
        let mut request = json!({"action":"export","file_path":file});
        if let Some(height) = p.expected_height {
            if !point_offered(&offered, height) {
                return Err(fail(-32033, "checkpoint_export_unavailable", ""));
            }
            let fields = request.as_object_mut().ok_or_else(refused)?;
            fields.insert("expected_height".into(), json!(height));
        }
        let out = self
            .checkpoint_live(request)
            .map_err(|_| refused())?;
        let kind = out
            .get("kind")
            .and_then(Value::as_str)
            .filter(|k| match p.expected_height {
                Some(_) => *k == "gszkr",
                None => matches!(*k, "sampled" | "extended"),
            })
            .ok_or_else(refused)?;
        let height = out
            .get("height")
            .and_then(Value::as_u64)
            .ok_or_else(refused)?;
        let hash = out
            .get("hash")
            .and_then(Value::as_str)
            .filter(|hash| hex_digest(hash))
            .ok_or_else(refused)?;
        // The point has no samples: the whole history is in its proof.
        let samples = if let Some(expected) = p.expected_height {
            let confirmed = digest(file, MAX_POINT).is_some_and(|(bytes, sha256)|
                out.get("bytes").and_then(Value::as_u64) == Some(bytes) && out.get("sha256").and_then(Value::as_str) == Some(sha256.as_str()));
            if height != expected || !confirmed {
                return Err(refused());
            }
            0
        } else {
            out.get("samples").and_then(Value::as_u64).filter(|n| *n > 0).ok_or_else(refused)?
        };
        Ok(json!({"exported":true,"height":height,"hash":hash,"samples":samples,"kind":kind}))
    }

    pub(super) fn decline_genesis_transfer(&self) -> Result<Value, HostFail> {
        let refused = || fail(-32033, "checkpoint_decline_refused", "");
        let output = self
            .checkpoint_command("decline-genesis-transfer", "checkpoint_decline_refused")?
            .output()
            .map_err(|_| refused())?;
        if !output.status.success() {
            return Err(refused());
        }
        let result: Value = serde_json::from_slice(&output.stdout).map_err(|_| refused())?;
        if result.get("state").and_then(Value::as_str) != Some("declined") {
            return Err(refused());
        }
        Ok(json!({"declined":true}))
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;

    fn offer() -> Value {
        json!({"export_kind":"gszkr","height":100,"gpu_point":{
            "state":"current","proof_height":100,"selected_height":112,
            "m5":{"phase":"ready","height":100,"verified_height":112}}})
    }

    #[test]
    fn only_the_point_in_force_and_in_balance_is_offered() {
        assert!(point_offered(&offer(), 100));
        assert!(!point_offered(&offer(), 99) && !point_offered(&offer(), 0));
        for (field, value) in [
            ("/export_kind", json!("gspoint")), ("/height", json!(101)), ("/gpu_point/state", json!("catching_up")),
            ("/gpu_point/proof_height", Value::Null), ("/gpu_point/selected_height", json!(113)),
            ("/gpu_point/m5", Value::Null), ("/gpu_point/m5/phase", json!("checking")),
            ("/gpu_point/m5/height", json!(101)), ("/gpu_point/m5/verified_height", json!(99)),
        ] {
            let mut changed = offer();
            if let Some(old) = changed.pointer_mut(field) { *old = value; }
            assert!(!point_offered(&changed, 100), "{field}");
        }
    }

    #[test]
    fn a_height_goes_only_with_a_gszkr_file() {
        let dir = std::env::temp_dir();
        let ask = |name: &str, height| export_destination(&HostParams {
            file_path: Some(dir.join(name)), expected_height: height, ..Default::default() }).is_ok();
        assert!(ask("base.gszkr", Some(100)) && ask("BASE.GSZKR", Some(100)) && ask("point.gshp", None));
        assert!(!ask("base.gszkr", None) && !ask("point.gshp", Some(100)) && !ask("base.gszkr", Some(0)));
        assert!(!ask("old.gsz", Some(100)));
    }

    #[test]
    fn an_import_takes_one_plain_file_of_a_possible_size() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("base.gszkr");
        let ask = |p: &HostParams| import_request(p).map_err(|e| e.kind);
        let mut p = HostParams { file_path: Some(file.clone()), ..Default::default() };
        assert!(ask(&p).is_err(), "missing");
        std::fs::write(&file, b"")?;
        assert!(ask(&p).is_err(), "empty");
        std::fs::write(&file, b"point")?;
        assert_eq!(ask(&p), Ok(json!({"action":"import_point","file_path":file})));
        std::fs::File::create(&file)?.set_len(MAX_POINT + 1)?;
        assert!(ask(&p).is_err(), "too long");
        std::fs::write(&file, b"point")?;
        p.expected_height = Some(1);
        assert!(ask(&p).is_err());
        let old = dir.path().join("point.gsz");
        std::fs::write(&old, b"GRINPT1")?;
        assert!(ask(&HostParams { file_path: Some(old), ..Default::default() }).is_err());
        Ok(())
    }

    #[test]
    fn an_import_is_confirmed_only_by_a_known_answer() {
        let taken = json!({"state":"in_force","point":{"proof_height":100}});
        assert!(import_reply(&taken).is_ok_and(|v| v == json!({"imported":true,"state":"in_force","height":100})));
        let waits = json!({"state":"waiting_headers","point":{"proof_height":null,"waiting_height":200}});
        assert!(import_reply(&waits).is_ok_and(|v| v["height"] == 200));
        // an older point is in force: the height told is of the new one
        let newer = json!({"state":"waiting_headers","point":{"proof_height":100,"waiting_height":200}});
        assert!(import_reply(&newer).is_ok_and(|v| v["height"] == 200));
        for bad in [json!({}), json!({"state":"other_branch"}), json!({"state":7})] {
            assert!(import_reply(&bad).is_err());
        }
    }

    #[test]
    fn history_file_selection_must_be_absolute_and_unambiguous() -> std::io::Result<()> {
        let root = std::env::current_dir()?;
        assert!(local_import_path(&root.join("proof.gsz")));
        assert!(!local_import_path(&root.join("dir").join("..").join("proof.gsk51")));
        assert!(!local_import_path(Path::new("proof.gsz")));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn history_selection_accepts_drives_only_without_accessing_files() {
        for name in [r"C:\proof.gsz", r"\\?\C:\proof.gsk51"] {
            assert!(local_import_path(Path::new(name)));
        }
        for name in [
            r"\\server\share\proof.gsz", r"//server/share/proof.gsk51",
            r"\\?\UNC\server\share\proof.gsz", r"\\.\C:\proof.gsk51",
            r"C:\proof:stream.gsz", r"C:relative.gsk51",
        ] {
            assert!(!local_import_path(Path::new(name)));
        }
    }

    /// A file named like a journal in the wallet's folder would keep the wallet from opening.
    #[test]
    fn an_export_never_lands_among_the_data_of_the_wallet() -> crate::checked::TestResult {
        use crate::checked::Checked;
        let (home, mut places, secrets) = crate::module_file::fixture(crate::connection::Route::pending(1))?;
        let id = secrets.instance;
        let previous = home.path().join("older-guard");
        places.previous_guard_root = Some(previous.clone());
        let journal = session::journal_dir(&places.profile, &id);
        let chain = session::chain_dir(&places.profile, &id);
        let guard = places.guard_root.join("one-wallet");
        let out = home.path().join("profile-exports");
        for folder in [&journal, &chain, &guard, &previous, &out] {
            std::fs::create_dir_all(folder).checked()?;
        }
        let name = "journal-ffffffffffffffff.fly";
        let allowed = |folder: &Path| outside_wallet(&places, &id, &folder.join(name)).unwrap_or(false);
        assert!(allowed(&out), "a neighbour with a similar name is not the profile");
        assert!(allowed(home.path()));
        for folder in [&places.profile, &journal, &chain, &places.guard_root, &guard, &previous] {
            assert!(!allowed(folder), "{}", folder.display());
        }
        assert!(!allowed(&out.join("..").join("profile")));
        assert!(!allowed(&home.path().join("missing")), "a folder that cannot be resolved");
        #[cfg(windows)]
        assert!(!allowed(Path::new(&journal.to_string_lossy().to_uppercase())));
        #[cfg(unix)]
        {
            let link = out.join("link");
            std::os::unix::fs::symlink(&journal, &link).checked()?;
            assert!(!allowed(&link), "a link into the wallet");
            // the wallet's folder is itself a link to another place
            let moved = home.path().join("moved");
            std::fs::rename(&journal, &moved).checked()?;
            std::os::unix::fs::symlink(&moved, &journal).checked()?;
            assert!(!allowed(&moved), "the place the wallet's folder leads to");
        }
        Ok(())
    }

    // Every checkpoint input that takes a path from the window refuses a share, a device
    // namespace and `..` lexically, before anything is opened. The only UNC host an unfixed
    // build would open here is the loopback address of this machine.
    #[cfg(windows)]
    #[test]
    fn checkpoint_inputs_refuse_shares_and_parent_dirs_without_opening_them() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("sub"))?;
        let local = dir.path().join("point.gszkr");
        std::fs::write(&local, b"abc")?;
        let export = |file: &Path| export_destination(&HostParams {
            file_path: Some(file.into()), expected_height: Some(100), ..Default::default() }).is_ok();
        let import = |file: &Path| import_request(&HostParams { file_path: Some(file.into()), ..Default::default() }).is_ok();
        assert!(import(&local));
        assert!(export(&local));
        assert!(preserved_destination(&HostParams { file_path: Some(local.with_extension("gshp")), ..Default::default() }).is_ok());
        for path in [
            dir.path().join("sub").join("..").join("point.gszkr"),
            PathBuf::from(r"\\127.0.0.1\C$\Windows\win.ini"),
            PathBuf::from("//127.0.0.1/C$/Windows/win.ini"),
            PathBuf::from(r"\\?\UNC\127.0.0.1\C$\Windows\win.ini"),
            PathBuf::from(r"\\.\C:\Windows\win.ini"),
            PathBuf::from(r"\\server\share\point.gszkr"),
        ] {
            let name = path.display().to_string();
            let file = path.with_extension("gszkr");
            assert!(!export(&file), "export took {name}");
            assert!(!import(&file), "import took {name}");
            assert!(preserved_destination(&HostParams { file_path: Some(path.with_extension("gshp")), ..Default::default() }).is_err(),
                "the export of a kept point took {name}");
        }
        Ok(())
    }
}
