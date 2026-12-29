//! Typed projection of the current chain worker's checkpoint capabilities.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    offer: Option<(Kind, u64, u64)>,
    origin: String,
    retired_points: String,
    reason: String,
    /// What keeps the point from being in force, and its block.
    point_waits: Option<(PointState, Option<u64>)>,
    gpu_wait_detail: Option<String>,
    pub(crate) gpu_storage_failure: Option<bool>,
    pub(crate) archive_storage_failure: Option<bool>,
    transfer: String,
    published: Option<(u64, u64)>,
    transfer_reason: String,
    restarted: bool,
    waypoint: Option<(String, u64)>,
    sampled_history: Option<(u32, u16)>,
    /// The block of the point in force on the selected chain.
    gpu_proof: Option<u64>,
    coverage: Option<coverage::Coverage>,
    receipt: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointState {
    Missing,
    Headers,
    Clock,
    Branch,
    Gap,
}

impl PointState {
    fn read(state: &str) -> Option<Self> {
        Some(match state {
            "missing" => Self::Missing,
            "catching_up" => Self::Headers,
            "ahead_of_clock" => Self::Clock,
            "other_branch" => Self::Branch,
            "awaiting_overlap" => Self::Gap,
            _ => return None,
        })
    }

    /// The same words as after a file was chosen.
    fn code(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Headers => "waiting_headers",
            Self::Clock => "ahead_of_clock",
            Self::Branch => "other_branch",
            Self::Gap => "below_start",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Sampled,
    Extended,
    /// The point of the chain itself, a `.gszkr` file
    Point,
}

impl Kind {
    pub(super) fn read(value: &str) -> Option<Self> {
        match value {
            "sampled" => Some(Self::Sampled),
            "extended" => Some(Self::Extended),
            "gszkr" => Some(Self::Point),
            _ => None,
        }
    }
    pub(super) fn words(self) -> &'static str {
        match self {
            Self::Sampled => tr(
                "Own check from the first block",
                "Своя проверка от первого блока",
            ),
            Self::Extended => tr(
                "Extension of the starting point",
                "Продолжение стартовой точки",
            ),
            Self::Point => tr("Point of the chain", "Точка цепи"),
        }
    }
}

impl Summary {
    pub(crate) fn read(v: &Value) -> Self {
        let sampled_history = v.get("sampled_history").and_then(|sample| {
            let points = u32::try_from(sample.get("points")?.as_u64()?).ok()?;
            let bound = u16::try_from(sample.get("minimum_work_basis_points")?.as_u64()?).ok()?;
            (points > 0 && (1..10_000).contains(&bound)).then_some((points, bound))
        });
        let reason = v
            .get("export_reason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let offer = v
            .get("export_kind")
            .and_then(Value::as_str)
            .and_then(Kind::read)
            .zip(v.get("height").and_then(Value::as_u64))
            .zip(v.get("created").and_then(Value::as_u64))
            .filter(|_| reason.is_empty())
            .map(|((kind, h), t)| (kind, h, t));
        let waypoint = v
            .get("waypoint")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "waiting" | "matched" | "conflict"))
            .zip(v.get("waypoint_height").and_then(Value::as_u64))
            .map(|(s, h)| (s.into(), h));
        Self {
            offer,
            coverage: coverage::Coverage::read(v),
            // The timestamp is optional after pruning the receipt header.
            receipt: v.get("height").and_then(Value::as_u64).filter(|height| {
                reason.is_empty() && *height > 0
                    && v.get("export_kind").and_then(Value::as_str) == Some("gszkr")
                    && v.pointer("/gpu_point/state").and_then(Value::as_str) == Some("current")
                    && v.pointer("/gpu_point/proof_height").and_then(Value::as_u64) == Some(*height)
            }),
            origin: v
                .get("origin")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            retired_points: v.get("retired_points").and_then(Value::as_str).unwrap_or_default().into(),
            reason: reason.into(),
            point_waits: v.pointer("/gpu_point/state").and_then(Value::as_str).and_then(PointState::read)
                .map(|state| (state, v.pointer("/gpu_point/waiting_height").and_then(Value::as_u64))),
            gpu_wait_detail: v.pointer("/gpu_point/error").and_then(Value::as_str)
                .filter(|detail| !detail.is_empty()).map(str::to_owned),
            gpu_storage_failure: match (v.pointer("/gpu_point/state").and_then(Value::as_str), v.pointer("/gpu_point/error_kind")) {
                (Some("error"), Some(kind)) if kind.as_str() == Some("storage") => Some(true),
                (Some("current" | "catching_up" | "awaiting_overlap" | "ahead_of_clock" | "other_branch" | "missing"), Some(Value::Null)) => Some(false),
                _ => None,
            },
            archive_storage_failure: v.get("archive_storage_error").and_then(Value::as_bool),
            waypoint,
            published: v
                .pointer("/transfer/height")
                .and_then(Value::as_u64)
                .zip(v.pointer("/transfer/created_at").and_then(Value::as_u64)),
            transfer: v
                .pointer("/transfer/state")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            transfer_reason: v
                .pointer("/transfer/reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            restarted: v.pointer("/transfer/restarted").and_then(Value::as_bool).unwrap_or(false),
            sampled_history,
            gpu_proof: v.pointer("/gpu_point/proof_height").and_then(Value::as_u64)
                .filter(|_| v.pointer("/gpu_point/state").and_then(Value::as_str) == Some("current")),
        }
    }

    /// The block the zero-knowledge proof reaches, once the wallet's chain
    /// was matched with it.
    pub(crate) fn proved_height(&self) -> Option<u64> {
        self.gpu_proof
    }

    /// What the history before the starting point rests on, when the
    /// program carries the zero-knowledge proof of it.
    pub(crate) fn proof_words(&self) -> Option<(String, i32)> {
        let height = crate::sync::spaced(self.gpu_proof?);
        Some((fill(tr(
            "Headers from the first block to block {} are covered by a zero-knowledge proof (RISC Zero). The wallet checked the proof on this device, and its chain passes through that block.",
            "Заголовки от первого блока до блока {} покрыты доказательством с нулевым разглашением (RISC Zero). Кошелёк проверил его на этом устройстве, и его цепь проходит через этот блок.",
        ), &[&height]), 1))
    }

    pub(crate) fn sampled_history_words(&self) -> Option<String> {
        let (points, bound) = self.sampled_history?;
        let whole = bound.checked_div(100)?.to_string();
        let decimals = bound.checked_rem(100)?;
        Some(fill(tr(
            "History checked at {} sampled points. Under the sampling assumptions, at least {}.{}% of the claimed work is backed by valid PoW.",
            "История проверена выборкой из {} точек. При допущениях выборки не менее {},{} % заявленной работы подкреплено корректным PoW.",
        ), &[&crate::sync::spaced(u64::from(points)), &whole, &format!("{decimals:02}")]))
    }

    // The checkpoint file is no longer offered in Settings; the
    // tests still read the offer the chain process gives
    #[cfg(test)]
    pub(crate) fn export_height(&self) -> Option<u64> {
        self.offer.map(|(_, h, _)| h)
    }

    pub(crate) fn permits_own_point(&self) -> bool {
        matches!(self.origin.as_str(), "release" | "own")
    }

    fn transfer_note(&self) -> Option<&'static str> {
        match self.transfer.as_str() {
            "preparing" => Some(tr("Preparing the transfer file.", "Готовится файл для переноса.")),
            "migrating" => Some(tr("Converting saved history to the new format. The wallet checks every saved header.",
                "Переносим сохранённую историю в новый формат. Кошелёк проверяет каждый сохранённый заголовок.")),
            "retry" => Some(match self.transfer_reason.as_str() {
                "no_historical_headers" => tr("Transfer file unavailable. No peer supplied the required headers.", "Файл для переноса пока недоступен. Ни один пир не предоставил нужные заголовки."),
                "no_matching_pair" => tr("No published checkpoint belongs to the active chain.", "На активной цепи нет опубликованной точки."),
                "storage" => tr("Transfer file could not be stored. The wallet will retry after restart.", "Не удалось записать файл переноса. Кошелёк повторит попытку при следующем запуске."),
                "proof" => tr("The history proof could not be created. The wallet will retry after restart.", "Не удалось создать доказательство истории. Кошелёк повторит попытку при следующем запуске."),
                _ => tr("Transfer file unavailable. The wallet will retry after restart.", "Файл для переноса не создан. Кошелёк повторит попытку при следующем запуске."),
            }),
            "declined" => Some(tr("The owner chose to skip the transfer file.", "Вы отказались от создания файла для переноса.")),
            _ => None
        }
    }

    fn note(&self) -> String {
        if let Some((kind, height, created)) = self.offer {
            let label = if kind == Kind::Extended && self.origin == "release" {
                tr(
                    "Extension of the release checkpoint",
                    "Продолжение точки выпуска",
                )
            } else {
                kind.words()
            };
            return fill(
                tr(
                    "{} · block {} · created {} UTC",
                    "{} · блок {} · создана {} UTC",
                ),
                &[label, &height.to_string(), &civil_date(created)],
            );
        }
        if self.reason == "gpu_rejected" {
            let title = tr("The points of this wallet cannot be read. Check access to the files.",
                "Не удалось прочитать точки этого кошелька. Проверьте доступ к файлам.");
            return match &self.gpu_wait_detail {
                Some(detail) => format!("{title} {detail}"),
                None => title.to_owned(),
            };
        }
        if self.reason == "gpu_pending" {
            let mut note = tr("Waiting to read the points of this wallet.",
                "Ждём чтения точек этого кошелька.").to_owned();
            if let Some(detail) = &self.gpu_wait_detail {
                note.push(' ');
                note.push_str(detail);
            }
            return note;
        }
        match self.reason.as_str() {
            "no_proof" => tr(
                "This network has no built-in history proof for export.",
                "Для этой сети в сборке нет доказательства истории для экспорта.",
            ),
            "archive_too_low" => tr(
                "The archive has not advanced beyond this profile’s starting point.",
                "Архив ещё не продвинулся дальше стартовой точки этого профиля.",
            ),
            "no_matching_pair" => tr(
                "No published checkpoint belongs to the active chain.",
                "На активной цепи нет опубликованной точки.",
            ),
            "genesis_pending" | "genesis_declined" => self.transfer_note().unwrap_or(tr(
                "No checkpoint is ready yet. The check from the first block must finish first.",
                "Точка ещё не готова. Дождитесь окончания проверки от первого блока.",
            )),
            _ => tr(
                "Waiting for chain tip and time verification.",
                "Ждём проверки вершины цепи и времени.",
            ),
        }
        .into()
    }

    fn point_note(&self) -> Option<(String, i32)> {
        let (state, height) = self.point_waits?;
        Some(crate::live::gszkr::point_words(state.code(), height))
    }

    pub(crate) fn kernels_cover(&self, tip: Option<u64>) -> bool {
        self.coverage.as_ref().is_none_or(|info| info.covers(tip))
    }

    /// The point that can be saved, in force and in balance.
    fn point_export(&self) -> Option<u64> {
        self.receipt.filter(|height| self.coverage.as_ref().and_then(|c| c.point_export()) == Some(*height))
    }

    pub(crate) fn rows(&self) -> Vec<crate::sync::Row> {
        let mut rows = Vec::new();
        if let Some(info) = &self.coverage {
            info.rows(&mut rows);
        }
        if let Some((value, tone)) = self.point_note() {
            rows.push(crate::sync::Row { label: tr("Point of the chain", "Точка цепи").into(), value, tone });
        } else if matches!(self.reason.as_str(), "gpu_pending" | "gpu_rejected") {
            rows.push(crate::sync::Row { label: tr("Point of the chain", "Точка цепи").into(), value: self.note(), tone: 2 });
        }
        if self.restarted {
            rows.push(crate::sync::Row {
                label: tr("Checking from the first block", "Проверка от первого блока").into(),
                value: tr("The saved state was damaged. Verification restarted from the first block.", "Сохранённое состояние повреждено. Проверка началась заново с первого блока.").into(),
                tone: 2,
            });
        }
        if let Some((state, height)) = &self.waypoint {
            let (line,tone) = match state.as_str() {
                "matched" => (tr("Matched at block {}.", "Совпала на блоке {}."),1),
                "conflict" => (tr("The peers’ chain differs from the comparison point at block {}. Payments are not confirmed automatically for now.", "Цепь пиров расходится с точкой с другого устройства на блоке {}. Автоподтверждение платежей приостановлено."),2),
                _ => (tr("Waiting for block {}.", "Ожидается блок {}."),0),
            };
            rows.push(crate::sync::Row {
                label: tr(
                    "Comparison with another device",
                    "Сверка с другим устройством",
                )
                .into(),
                value: fill(line, &[&crate::sync::spaced(*height)]),
                tone,
            });
        }
        if (self.offer.is_some() && self.coverage.is_none()) || self.transfer_note().is_some() || self.transfer == "ready" {
            rows.push(crate::sync::Row {
                label: tr("Transferable checkpoint", "Точка для переноса").into(),
                value: match (self.transfer.as_str(), self.published) {
                    ("ready", Some((height, date))) => fill(
                        tr(
                            "{} · block {} · created {} UTC",
                            "{} · блок {} · создана {} UTC",
                        ),
                        &[
                            Kind::Sampled.words(),
                            &height.to_string(),
                            &civil_date(date),
                        ],
                    ),
                    _ => self
                        .transfer_note()
                        .map(str::to_owned)
                        .unwrap_or_else(|| self.note()),
                },
                tone: if self.transfer == "retry" { 2 } else { 0 },
            });
        }
        rows
    }
}

pub(crate) fn show_status(app: &App, info: &Summary) {
    app.set_point_height(info.point_export().map(|height| height.to_string()).unwrap_or_default().into());
    app.set_checkpoint_has_waypoint(info.waypoint.is_some());
    app.set_checkpoint_can_decline(matches!(info.transfer.as_str(), "preparing" | "retry"));
    app.set_checkpoint_can_retry(info.transfer == "retry");
    app.set_own_point_source(info.permits_own_point());
    let acknowledged = with(|flow| flow.retired_point_ack.as_deref() == Some(info.retired_points.as_str()));
    let retired_path = if acknowledged { "" } else { info.retired_points.as_str() };
    if app.get_retired_point_path().as_str() != retired_path {
        app.set_retired_point_path(retired_path.into());
        app.set_retired_point_error(SharedString::new());
        app.set_retired_point_busy(false);
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn whole() -> Value {
        json!({"height":4169700,"created":1767000000,"export_kind":"gszkr",
            "gpu_point":{"state":"current","proof_height":4169700,"pair_height":4169700,"pair_required":true,"selected_height":4169710,
                "m5":{"required":true,"height":4169700,"phase":"ready","reason":"ready","verified_height":4169710,
                    "kernels":6509000,"archive_height":4167360,"excess_height":4169700,
                    "sum_height":4169710,"carried_excess_height":4169710,
                    "sum_status":"verified","sum_hash":"a".repeat(64),"selected_hash":"a".repeat(64)}}})
    }

    #[test]
    fn the_sheet_shows_the_point_and_the_blocks_after_it_in_both_languages() -> Result<(), Box<dyn std::error::Error>> {
        const NAME: &str = "live::checkpoint::summary::tests::the_sheet_shows_the_point_and_the_blocks_after_it_in_both_languages";
        // Slint and Rust locale are process-wide. Isolate this rendering
        // test from readers of the default English language.
        const CHILD: &str = "GRINSIGHT_POINT_RENDER_TEST";
        if std::env::var_os(CHILD).is_none() {
            let run = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", NAME, "--nocapture"]).env(CHILD, "1").output()?;
            assert!(run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
                "{} {}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
            return Ok(());
        }
        let window = crate::keys_tests::window()?;
        let app = App::new()?;
        let summary = Summary::read(&whole());
        app.set_live(true);
        app.set_page(1);
        app.set_point_import(true);
        app.set_sheet(15);
        app.show()?;
        window.set_size(slint::PhysicalSize::new(870, 1040));
        for (lang, label) in [("en", "Point of the chain"), ("ru", "Точка цепи")] {
            crate::set_language(&app, lang);
            show_status(&app, &summary);
            assert_eq!(app.get_point_height().as_str(), "4169700");
            let rows = summary.rows();
            assert!(rows.iter().any(|row| row.label == label && row.value == "4 169 700" && row.tone == 1));
            assert!(rows.iter().any(|row| row.value == "10 / 10"));
            app.set_sync_rows(model(rows.into_iter().map(|row| crate::ui::SyncRow {
                label: row.label.into(), value: row.value.into(), tone: row.tone,
            }).collect()));
            if let Some(dir) = std::env::var_os("GRINSIGHT_M51_SHOTS") {
                crate::snapshot::draw(&window, &Path::new(&dir).join(format!("point-{lang}.bmp")))?;
            }
        }
        Ok(())
    }

    #[test]
    fn a_point_is_offered_only_in_force_and_in_balance() {
        let good = Summary::read(&whole());
        assert_eq!(good.point_export(), Some(4169700));
        assert!(good.kernels_cover(Some(4169710)) && !good.kernels_cover(Some(4169711)));
        for (at, bad) in [
            ("/export_kind", json!("gspoint")), ("/height", json!(4169701)), ("/export_reason", json!("unconfirmed")),
            ("/gpu_point/state", json!("catching_up")), ("/gpu_point/pair_height", json!(4169701)),
            ("/gpu_point/m5/phase", json!("checking")), ("/gpu_point/m5/verified_height", json!(4169709)),
            ("/gpu_point/m5/height", json!(4149868)), ("/gpu_point/m5/sum_status", json!("waiting")),
            ("/gpu_point/m5/sum_height", json!(4169709)), ("/gpu_point/m5/carried_excess_height", json!(4169700)),
            ("/gpu_point/m5/sum_hash", json!("b".repeat(64))), ("/gpu_point/m5/sum_hash", Value::Null),
            ("/gpu_point/m5", Value::Null),
        ] {
            let mut status = whole();
            status["export_reason"] = json!("");
            if let Some(old) = status.pointer_mut(at) { *old = bad; }
            assert_eq!(Summary::read(&status).point_export(), None, "{at}");
            if at.starts_with("/gpu_point") {
                assert!(!Summary::read(&status).kernels_cover(Some(4169710)), "{at}");
            }
        }
    }

    #[test]
    fn the_details_name_the_point_the_archive_the_tip_and_the_sums() {
        let status = whole();
        let rows = Summary::read(&status).rows();
        for (label, value) in [
            ("Point of the chain", "4 169 700"), ("Kernels checked through", "4 169 710"),
            ("Checked kernels", "6 509 000"), ("Excess sum through", "4 169 700"),
            ("Archive", "4 167 360"), ("Network tip", "4 169 710"),
        ] {
            assert!(rows.iter().any(|r| r.label == label && r.value == value), "{label}");
        }
        // the range row says what was checked, and why when it was not
        for (local, proof, newer) in [
            (json!({"stage":"verified","reason":null,"r":4169700,"a":4172000}), "4 169 700",
                Some("Verified on this device through block 4 172 000")),
            (json!({"stage":"segments","reason":null,"r":4169700,"a":4172000}), "Not verified", Some("Checking on this device…")),
            (json!({"stage":"waiting","reason":null,"r":4169700,"a":4172000}), "Not verified", Some("Not verified: waiting for a newer archive of the chain")),
            (json!({"stage":"inactive","reason":"m6_tail_unavailable"}), "Not verified",
                Some("Not verified: the built-in proof is out of date. Update the wallet.")),
            (json!({"stage":"refused","reason":"m6_native_proof"}), "Not verified", Some("A range proof did not pass the check")),
            (json!({"stage":"refused","reason":"m6_unusable_segment"}), "Not verified", Some("The check did not finish")),
            (json!({"stage":"inactive","reason":"m6_waiting_archive"}), "Not verified", None),
        ] {
            let mut status = status.clone();
            status["ranges"] = json!({"required":false,"ready":true,"receipt_height":null,"local_m6":local});
            let rows = Summary::read(&status).rows();
            let value = |label: &str| rows.iter().find(|r| r.label == label).map(|r| r.value.as_str());
            assert_eq!(value("Range proof at block"), Some(proof));
            assert_eq!(value("Outputs newer than the proof"), newer);
        }
        for (field, bad) in [("ranges", json!({"required":true,"ready":false,"receipt_height":null})),
            ("native_history", json!({"required":true,"complete":false,"roots_height":1604}))] {
            let mut pending = status.clone();
            pending[field] = bad;
            assert!(!Summary::read(&pending).kernels_cover(Some(4169710)), "{field}");
        }
        for (phase, reason, message) in [("checking", "m5_segments", "Checking archive segments"),
            ("waiting", "waiting_headers", "Waiting for headers"),
            ("blocked", "m5_signature", "Kernel verification failed"),
            ("blocked", "private diagnostic", "The point is not verified yet")] {
            let mut status = status.clone();
            status["gpu_point"]["m5"]["phase"] = json!(phase);
            status["gpu_point"]["m5"]["reason"] = json!(reason);
            let rows = Summary::read(&status).rows();
            assert!(rows.iter().any(|r| r.label == "Transaction kernels" && r.value.contains(message)), "{reason}");
            assert!(!rows.iter().any(|r| r.value.contains("private")));
        }
    }

    #[test]
    fn a_point_that_waits_says_for_what() {
        for (state, code, tone) in [("missing", "missing", 2), ("catching_up", "waiting_headers", 0), ("ahead_of_clock", "ahead_of_clock", 2),
            ("other_branch", "other_branch", 2), ("awaiting_overlap", "below_start", 0)] {
            let info = Summary::read(&json!({"gpu_point":{"state":state,"pair_required":true,"waiting_height":4169700}}));
            let words = crate::live::gszkr::point_words(code, Some(4169700));
            assert_eq!(words.1, tone);
            assert!(info.rows().iter().any(|r| r.label == "Point of the chain" && r.value == words.0 && r.tone == tone), "{state}");
            assert!(!info.kernels_cover(Some(1)) && info.point_export().is_none() && info.proof_words().is_none());
        }
    }

    #[test]
    fn the_zero_knowledge_proof_is_said_once_the_chain_matches_it() {
        let current = Summary::read(&json!({"gpu_point":{"state":"current","proof_height":4134220}}));
        assert_eq!(current.proved_height(), Some(4134220));
        let (words, tone) = current.proof_words().unwrap_or_default();
        assert!(words.contains("4 134 220") && words.contains("RISC Zero") && tone == 1, "{words}");
        for state in ["absent", "error", "catching_up", "awaiting_overlap", "missing"] {
            let other = Summary::read(&json!({"gpu_point":{"state":state,"proof_height":4134220}}));
            assert!(other.proof_words().is_none(), "{state}");
        }
    }

    #[test]
    fn detail_keeps_the_published_pair_date_while_export_waits_for_a_tip() {
        let model = Summary::read(&json!({"export_kind":null,"export_reason":"unconfirmed",
            "transfer":{"state":"ready","height":720,"created_at":86400}}));
        assert_eq!(model.export_height(),None);
        assert!(model.rows().iter().any(|r| r.value.contains("720") && r.value.contains("1970")));
        assert!(model.note().contains("chain tip"));
    }

    #[test]
    fn a_start_that_waits_for_the_files_or_cannot_read_them_says_so() {
        let waiting = Summary::read(&json!({"origin":"gpu_point","export_reason":"gpu_pending",
            "gpu_point":{"state":"waiting","error":"locked"}}));
        assert!(waiting.note().contains("locked") && !waiting.permits_own_point());
        let failed = Summary::read(&json!({"origin":"gpu_point","export_reason":"gpu_rejected",
            "gpu_point":{"state":"error","error":"no access"}}));
        assert!(failed.rows().iter().any(|r| r.label == "Point of the chain" && r.tone == 2 && r.value.contains("no access")));
        assert!(!failed.permits_own_point());
    }

    #[test]
    fn waypoint_reports_the_verified_height_in_each_state() {
        for (state, label, tone) in [("waiting","Waiting for block",0),("matched","Matched at block",1),
            ("conflict","not confirmed automatically for now",2)] {
            let model=Summary::read(&json!({"waypoint":state,"waypoint_height":720}));
            assert!(model.rows().iter().any(|r|r.tone==tone && r.value.contains(label) && r.value.contains("720")));
        }
        let malformed=Summary::read(&json!({"waypoint":"matched","waypoint_height":"unknown"}));
        assert!(malformed.rows().is_empty());
    }

    #[test]
    fn checkpoint_summary_reports_missing_headers_and_index_recovery() {
        let model = Summary::read(&json!({
            "export_reason":"genesis_pending",
            "transfer":{"state":"retry","reason":"no_historical_headers","restarted":true}
        }));
        assert!(model.note().contains("No peer supplied"));
        assert!(model.rows().iter().any(|row| row.value.contains("Verification restarted")));
        assert!(model.export_height().is_none());
        let migrating = Summary::read(&json!({"export_reason":"genesis_pending","transfer":{"state":"migrating"}}));
        assert!(migrating.note().contains("Converting saved history"));
    }
}
