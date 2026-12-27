//! Typed projection of the current chain worker's checkpoint capabilities.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    offer: Option<(Kind, u64, u64)>,
    origin: String,
    retired_points: String,
    reason: String,
    gpu_replay_height: Option<u64>,
    gpu_catchup: Option<(u64, u64)>,
    gpu_header_gap: Option<(u64, u64)>,
    gpu_wait_detail: Option<String>,
    pub(crate) gpu_storage_failure: Option<bool>,
    pub(crate) archive_storage_failure: Option<bool>,
    transfer: String,
    published: Option<(u64, u64)>,
    transfer_reason: String,
    restarted: bool,
    waypoint: Option<(String, u64)>,
    sampled_history: Option<(u32, u16)>,
    /// The height the zero-knowledge proof of the header history
    /// reaches, and whether the selected chain was already matched with it.
    gpu_proof: Option<(u64, bool)>,
    coverage: Option<coverage::Coverage>,
    receipt: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Sampled,
    Extended,
    /// The ZeroRisk receipt itself, a `.gspoint` file
    Gspoint,
}

impl Kind {
    pub(super) fn read(value: &str) -> Option<Self> {
        match value {
            "sampled" => Some(Self::Sampled),
            "extended" => Some(Self::Extended),
            "gspoint" => Some(Self::Gspoint),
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
            Self::Gspoint => tr("ZeroRisk point", "Точка ZeroRisk"),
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
                    && v.get("export_kind").and_then(Value::as_str) == Some("gspoint")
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
            gpu_catchup: v.pointer("/gpu_point/selected_height").and_then(Value::as_u64)
                .zip(v.pointer("/gpu_point/anchor_height").and_then(Value::as_u64))
                .filter(|(selected, anchor)| selected < anchor &&
                    v.pointer("/gpu_point/state").and_then(Value::as_str) == Some("catching_up")),
            gpu_header_gap: v.pointer("/gpu_point/anchor_height").and_then(Value::as_u64)
                .zip(v.pointer("/gpu_point/selected_start_height").and_then(Value::as_u64))
                .filter(|(anchor, first)| anchor < first &&
                    v.pointer("/gpu_point/state").and_then(Value::as_str) == Some("awaiting_overlap")),
            gpu_replay_height: v.pointer("/gpu_point/height").and_then(Value::as_u64)
                .filter(|_| v.pointer("/gpu_point/state").and_then(Value::as_str) == Some("replaying")),
            gpu_wait_detail: v.pointer("/gpu_point/error").and_then(Value::as_str)
                .filter(|_| v.pointer("/gpu_point/kernel_history_needed").and_then(Value::as_u64).is_none())
                .filter(|detail| !detail.is_empty()).map(str::to_owned),
            gpu_storage_failure: match (v.pointer("/gpu_point/state").and_then(Value::as_str), v.pointer("/gpu_point/error_kind")) {
                (Some("error"), Some(kind)) if kind.as_str() == Some("storage") => Some(true),
                (Some("current" | "advancing" | "rebasing" | "catching_up" | "awaiting_overlap" | "checking"), Some(Value::Null)) => Some(false),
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
            gpu_proof: v.pointer("/gpu_point/proof_height").and_then(Value::as_u64).and_then(|height| {
                match v.pointer("/gpu_point/state").and_then(Value::as_str)? {
                    "current" | "advancing" | "rebasing" => Some((height, true)),
                    "checking" => Some((height, false)),
                    _ => None,
                }
            }),
        }
    }

    /// The block the zero-knowledge proof reaches, once the wallet's chain
    /// was matched with it.
    pub(crate) fn proved_height(&self) -> Option<u64> {
        self.gpu_proof.filter(|(_, matched)| *matched).map(|(height, _)| height)
    }

    /// What the history before the starting point rests on, when the
    /// program carries the zero-knowledge proof of it.
    pub(crate) fn proof_words(&self) -> Option<(String, i32)> {
        let (height, matched) = self.gpu_proof?;
        let height = crate::sync::spaced(height);
        Some(if matched {
            (fill(tr(
                "Headers from the first block to block {} are covered by a zero-knowledge proof (RISC Zero). The wallet checked the proof on this device, and its chain passes through that block.",
                "Заголовки от первого блока до блока {} покрыты доказательством с нулевым разглашением (RISC Zero). Кошелёк проверил его на этом устройстве, и его цепь проходит через этот блок.",
            ), &[&height]), 1)
        } else {
            (fill(tr(
                "Matching the chain with the zero-knowledge proof up to block {}.",
                "Сверяем цепь с доказательством с нулевым разглашением до блока {}.",
            ), &[&height]), 0)
        })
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
            let title = tr("Could not open the verified ZeroRisk point. Check access to the files or restore the point file.",
                "Не удалось открыть проверенную точку ZeroRisk. Проверьте доступ к файлам или восстановите файл точки.");
            return match &self.gpu_wait_detail {
                Some(detail) => format!("{title} {detail}"),
                None => title.to_owned(),
            };
        }
        if self.reason == "gpu_pending" {
            if let Some((selected, anchor)) = self.gpu_catchup {
                return fill(tr("Checking headers up to the saved ZeroRisk anchor. Block {} of {}.",
                    "Проверяем заголовки до сохранённого якоря ZeroRisk. Блок {} из {}."),
                    &[&crate::sync::spaced(selected), &crate::sync::spaced(anchor)]);
            }
            if let Some(note) = self.header_gap_note() {
                return note;
            }
            if let Some(height) = self.gpu_replay_height {
                return fill(tr("Checking the saved ZeroRisk anchor at block {}.",
                    "Проверяем сохранённый якорь ZeroRisk на блоке {}."), &[&crate::sync::spaced(height)]);
            }
            let mut note = tr("Waiting to open the verified ZeroRisk point.",
                "Ожидаем открытия проверенной точки ZeroRisk.").to_owned();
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

    fn header_gap_note(&self) -> Option<String> {
        let (anchor, first) = self.gpu_header_gap?;
        Some(fill(tr(
            "The ZeroRisk anchor is at block {}. Saved headers start at block {}. Load a newer verified point that overlaps these headers.",
            "Якорь ZeroRisk находится на блоке {}. Сохранённые заголовки начинаются с блока {}. Загрузите более свежую проверенную точку с общей историей.",
        ), &[&crate::sync::spaced(anchor), &crate::sync::spaced(first)]))
    }

    pub(crate) fn kernels_cover(&self, tip: Option<u64>) -> bool {
        self.coverage.as_ref().is_none_or(|info| info.covers(tip))
    }

    fn can_export_pair(&self) -> bool {
        self.receipt.zip(self.coverage.as_ref()).is_some_and(|(height, info)| info.legacy_export(height))
    }

    fn history_export(&self) -> Option<u64> {
        self.receipt?;
        self.coverage.as_ref()?.history_export()
    }

    pub(crate) fn rows(&self) -> Vec<crate::sync::Row> {
        let mut rows = Vec::new();
        if let Some(info) = &self.coverage {
            info.rows(&mut rows);
        }
        if self.gpu_header_gap.is_some() || matches!(self.reason.as_str(), "gpu_pending" | "gpu_rejected") {
            rows.push(crate::sync::Row {
                label: "ZeroRisk".into(), value: self.header_gap_note().unwrap_or_else(|| self.note()),
                tone: if self.gpu_replay_height.is_some() || self.gpu_catchup.is_some() { 0 } else { 2 },
            });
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
    app.set_zerorisk_height(info.receipt.map(|height| height.to_string()).unwrap_or_default().into());
    app.set_zerorisk_pair(info.can_export_pair());
    app.set_zerorisk_range(info.receipt.is_some() && info.coverage.as_ref().is_some_and(|c| c.range_export()));
    app.set_zerorisk_history(info.history_export().map(|h| h.to_string()).unwrap_or_default().into());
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

    #[test]
    fn m51_sheet_shows_verified_history_and_independent_sync_status_in_both_languages() -> Result<(), Box<dyn std::error::Error>> {
        const NAME: &str = "live::checkpoint::summary::tests::m51_sheet_shows_verified_history_and_independent_sync_status_in_both_languages";
        // Slint and Rust locale are process-wide. Isolate this rendering
        // test from readers of the default English language.
        const CHILD: &str = "GRINSIGHT_M51_RENDER_TEST";
        if std::env::var_os(CHILD).is_none() {
            let run = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", NAME, "--nocapture"]).env(CHILD, "1").output()?;
            assert!(run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
                "{} {}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
            return Ok(());
        }
        let window = crate::keys_tests::window()?;
        let app = App::new()?;
        let status = json!({"height":4149868,"export_kind":"gspoint",
            "gpu_point":{"state":"current","proof_height":4149868,"selected_height":4149869,
                "proof_kind":"m3_m5","pair_required":true,"pair_height":4149868,
                "kernel_history_required":true,"kernel_history_height":4149868,"kernel_history_error":null,
                "m5":{"required":true,"height":4149868,"phase":"ready","verified_height":4149869,
                    "kernels":6487075,"archive_height":4146480,"excess_height":4149868,
                    "sum_height":4149869,"carried_excess_height":4149869,
                    "sum_status":"verified","sum_hash":"a".repeat(64),"selected_hash":"a".repeat(64)}},
            "ranges":{"required":true,"ready":true,"receipt_height":4149868}});
        let summary = Summary::read(&status);
        assert_eq!(summary.history_export(), Some(4149868));
        assert!(!summary.can_export_pair());
        app.set_live(true);
        app.set_page(1);
        app.set_zerorisk_import(true);
        app.set_sheet(15);
        app.show()?;
        window.set_size(slint::PhysicalSize::new(870, 1040));
        for lang in ["en","ru"] {
            crate::set_language(&app, lang);
            show_status(&app, &summary);
            let rows = summary.rows();
            let label = if lang == "ru" { "История корней ядер проверена до блока 4 149 868" }
                else { "Kernel root history verified through block 4 149 868" };
            assert!(rows.iter().any(|row| row.label.starts_with("M5.1 · ") && row.value == label));
            assert!(rows.iter().any(|row| row.value == "1 / 1"));
            app.set_sync_rows(model(rows.into_iter().map(|row| crate::ui::SyncRow {
                label: row.label.into(), value: row.value.into(), tone: row.tone,
            }).collect()));
            assert!(!app.get_verified_good());
            if let Some(dir) = std::env::var_os("GRINSIGHT_M51_SHOTS") {
                crate::snapshot::draw(&window, &Path::new(&dir).join(format!("m51-fixture-{lang}.bmp")))?;
            }
        }
        Ok(())
    }

    #[test]
    fn gszkr_046_verified_bundle_exports_without_claiming_local_m6_or_readiness() {
        let mut status = json!({"height":4149868,"export_kind":"gspoint",
            "gpu_point":{"state":"current","proof_height":4149868,"selected_height":4149904,
                "proof_kind":"m3_m5","pair_required":true,"pair_height":4149903,
                "kernel_history_required":false,"kernel_history_height":4149903,"kernel_history_error":null,
                "bundle_height":4149903,"bundle_status":"waiting","bundle_reason":"m6_before_archive",
                "m5":{"required":true,"height":4149903,"phase":"ready","verified_height":4149904,
                    "kernels":6487111,"sum_height":4149904,"carried_excess_height":4149904,
                    "sum_status":"verified","sum_hash":"a".repeat(64),"selected_hash":"a".repeat(64)}},
            "ranges":{"required":true,"ready":false,"receipt_height":null,"reason":"m6_before_archive"}});
        let view = Summary::read(&status);
        assert_eq!(view.history_export(), Some(4149903));
        assert!(view.coverage.as_ref().unwrap().range_export());
        assert!(!view.kernels_cover(Some(4149904)));
        let rows = view.rows();
        assert!(rows.iter().any(|row| row.label == "GSZKR 0.4.6–0.4.8"));
        for code in ["M3 · ", "M5 · ", "M5.1 · ", "M6 · "] {
            assert!(rows.iter().any(|row| row.label.starts_with(code)));
        }
        assert!(rows.iter().any(|r| r.label.starts_with("M3 · ") && r.value == "4 149 903"));
        assert!(rows.iter().any(|r| r.label.starts_with("M6 · ") && r.value.contains("4 149 903") && r.tone == 0));
        assert!(rows.iter().any(|r| r.label == tr("Active range proof", "Действующее доказательство диапазонов") && r.value == "—"));
        status["gpu_point"]["bundle_height"] = json!(4149902);
        assert!(!Summary::read(&status).coverage.unwrap().range_export());
        let damaged = Summary::read(&json!({"export_reason":"gpu_rejected","gpu_point":{
            "state":"error","kernel_history_needed":4149903,"error":"private.example"
        }}));
        assert!(!damaged.kernels_cover(Some(4149904)));
        assert!(damaged.rows().iter().any(|r| r.tone == 2 && r.value.contains("4 149 903")
            && r.value.contains(".gsz") && r.value.contains(".gsk51")));
        assert!(!damaged.rows().iter().any(|r| r.value.contains("private.example")));
    }

    #[test]
    fn m51_follows_the_active_pair_and_reports_the_tail_separately() {
        let mut status = json!({"height":100,"export_kind":"gspoint",
            "gpu_point":{"state":"current","proof_height":100,"selected_height":130,
                "proof_kind":"m3_m5","pair_required":true,"pair_height":120,
                "kernel_history_required":true,"kernel_history_height":120,"kernel_history_error":null,
                "m5":{"required":true,"height":120,"phase":"checking","verified_height":123,
                    "kernels":400,"sum_height":130,"carried_excess_height":130,
                    "sum_status":"verified","sum_hash":"a".repeat(64),"selected_hash":"a".repeat(64)}}});
        let partial = Summary::read(&status);
        assert!(!partial.kernels_cover(Some(130)));
        assert!(partial.history_export().is_none());
        assert!(partial.rows().iter().any(|r| r.label.starts_with("M5.1 · ") && r.value.ends_with("120")));
        assert!(partial.rows().iter().any(|r| r.value == "3 / 10"));
        status["gpu_point"]["m5"]["phase"] = json!("ready");
        status["gpu_point"]["m5"]["verified_height"] = json!(130);
        let ready = Summary::read(&status);
        assert!(ready.kernels_cover(Some(130)));
        assert_eq!(ready.history_export(), Some(120));
        for (height, allowed) in [(None, false), (Some(100), false), (Some(120), true)] {
            let mut offered = status.clone();
            offered["ranges"] = json!({"required":true,"ready":true,"receipt_height":height});
            let view = Summary::read(&offered);
            assert_eq!(view.coverage.as_ref().unwrap().range_export(), allowed);
        }
        assert!(!ready.can_export_pair());
        for (key,value) in [("kernel_history_height", Value::Null), ("kernel_history_height", json!(100)),
            ("pair_height", json!(110)), ("kernel_history_error", json!("private diagnostic")),
            ("proof_kind", json!("awaiting_pair_overlap"))] {
            let mut bad = status.clone();
            bad["gpu_point"][key] = value;
            let model = Summary::read(&bad);
            assert!(!model.kernels_cover(Some(130)));
            assert!(model.history_export().is_none());
            assert!(!model.rows().iter().any(|r| r.value.contains("private diagnostic")));
        }
        status["gpu_point"] = json!({"state":"error","kernel_history_required":true,
            "kernel_history_height":null,"kernel_history_error":"history_required"});
        let blocked = Summary::read(&status);
        assert!(!blocked.kernels_cover(Some(130)));
        assert!(blocked.rows().iter().any(|r| r.label.starts_with("M5.1 · ") && r.value.contains(".gsk51")));
    }

    #[test]
    fn m5_displays_receipt_archive_tip_and_excess_independently() {
        let mut status = json!({"height":4149868, "created":null, "export_kind":"gspoint",
            "gpu_point":{"state":"current","proof_height":4149868,"selected_height":4149869,
                "m5":{"phase":"ready","required":true,"height":4149868,"verified_height":4149869,
                      "kernels":6487075,"archive_height":4146480,"excess_height":4149868,"reason":"ready",
                      "sum_height":4149869,"carried_excess_height":4149869,"sum_status":"verified",
                      "sum_hash":"a".repeat(64),"selected_hash":"a".repeat(64)}}});
        let model = Summary::read(&status);
        assert!(model.can_export_pair());
        assert!(model.history_export().is_none());
        assert!(!model.rows().iter().any(|r| r.label.starts_with("M5.1 · ")));
        assert!(model.kernels_cover(Some(4149869)));
        let rows = model.rows();
        for (label, value) in [
            ("M3 · Proof through block", "4 149 868"), ("Kernels checked through", "4 149 869"),
            ("Checked kernels", "6 487 075"), ("Excess sum through", "4 149 868"),
            ("Archive", "4 146 480"), ("Network tip", "4 149 869"),
        ] {
            assert!(rows.iter().any(|r| r.label == label && r.value == value), "{label}");
        }
        // the range row says what was checked, and why when it was not
        for (local, proof, newer) in [
            (json!({"stage":"verified","reason":null,"r":4149868,"a":4152240}), "4 149 868",
                Some("Verified on this device through block 4 152 240")),
            (json!({"stage":"segments","reason":null,"r":4149868,"a":4152240}), "Not verified", Some("Checking on this device…")),
            (json!({"stage":"waiting","reason":null,"r":4149868,"a":4152240}), "Not verified", Some("Not verified: waiting for a newer archive of the chain")),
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
            assert_eq!(value("M6 · Range proof at block"), Some(proof));
            assert_eq!(value("Outputs newer than the proof"), newer);
        }
        let mut pending = status.clone();
        pending["ranges"] = json!({"required":true,"ready":false,"receipt_height":null});
        assert!(!Summary::read(&pending).kernels_cover(Some(4149869)));
        let mut partial = status.clone();
        partial["native_history"] = json!({"required":true,"complete":false,"roots_height":1604});
        assert!(!Summary::read(&partial).kernels_cover(Some(4149869)));
        for (key, bad) in [
            ("sum_hash", json!("b".repeat(64))),
            ("sum_status", json!("waiting")),
            ("sum_height", json!(4149868)),
            ("carried_excess_height", json!(4149868)),
            ("sum_hash", Value::Null),
        ] {
            let mut damaged = status.clone();
            damaged["gpu_point"]["m5"][key] = bad;
            let view = Summary::read(&damaged);
            assert!(!view.kernels_cover(Some(4149869)));
            assert!(!view.can_export_pair());
        }
        status["gpu_point"]["m5"]["height"] = json!(4134220);
        assert!(!Summary::read(&status).can_export_pair());
        status["gpu_point"]["m5"] = json!({"phase":"legacy","required":false,"reason":"m3_only"});
        let legacy = Summary::read(&status);
        assert_eq!(legacy.receipt, Some(4149868));
        assert!(!legacy.can_export_pair());
        assert!(legacy.kernels_cover(Some(4149869)));
        assert!(legacy.rows().iter().any(|r| r.value.contains("Block headers only")));
    }

    #[test]
    fn missing_or_conflicting_m5_cannot_downgrade_a_mandatory_profile() {
        let mut status = json!({"height":100, "export_kind":"gspoint",
            "gpu_point":{"state":"current","proof_height":100,"selected_height":104,
                "proof_kind":"m3_m5","pair_required":true,"pair_height":100}});
        assert!(!Summary::read(&status).kernels_cover(Some(104)));
        status["gpu_point"]["m5"] = json!({"phase":"legacy","required":false});
        assert!(!Summary::read(&status).kernels_cover(Some(104)));
        status["gpu_point"]["m5"] = json!({"phase":"ready","required":true,"height":100,
            "verified_height":104,"kernels":240});
        // A legacy "ready" report lacks proof that U/K reached the selected tip.
        assert!(!Summary::read(&status).can_export_pair());
        assert!(!Summary::read(&status).kernels_cover(Some(104)));
        status["gpu_point"]["m5"]["sum_status"] = json!("verified");
        status["gpu_point"]["m5"]["sum_height"] = json!(104);
        status["gpu_point"]["m5"]["carried_excess_height"] = json!(104);
        status["gpu_point"]["m5"]["sum_hash"] = json!("a".repeat(64));
        status["gpu_point"]["m5"]["selected_hash"] = json!("a".repeat(64));
        assert!(Summary::read(&status).can_export_pair());
        status["gpu_point"]["pair_height"] = json!(101);
        assert!(!Summary::read(&status).can_export_pair());
        assert!(!Summary::read(&status).kernels_cover(Some(104)));
    }

    #[test]
    fn incomplete_kernel_coverage_never_implies_a_verified_tip() {
        let mut status = json!({"height":100, "export_kind":"gspoint",
            "gpu_point":{"state":"current","proof_height":100,"selected_height":104,
                "m5":{"phase":"ready","required":true,"height":100,"verified_height":103,
                      "kernels":240,"archive_height":102,"excess_height":104,"reason":"ready"}}});
        let stale = Summary::read(&status);
        assert!(!stale.can_export_pair());
        assert!(!stale.kernels_cover(Some(104)));
        assert!(!stale.rows().iter().any(|r| r.label == "Excess sum through"));
        for (phase, reason, message) in [("checking", "m5_segments", "Checking archive segments"),
            ("waiting", "waiting_headers", "Waiting for headers"),
            ("blocked", "m5_signature", "Kernel verification failed"),
            ("blocked", "private diagnostic", "The proof pair is unverified")] {
            status["gpu_point"]["m5"]["phase"] = json!(phase);
            status["gpu_point"]["m5"]["reason"] = json!(reason);
            let model = Summary::read(&status);
            assert!(!model.can_export_pair());
            assert!(!model.kernels_cover(Some(104)));
            assert!(model.rows().iter().any(|r| r.label.starts_with("M5 · ") && r.value.contains(message)));
        }
    }

    #[test]
    fn the_zero_knowledge_proof_is_said_once_the_chain_matches_it() {
        let current = Summary::read(&json!({"gpu_point":{"state":"current","proof_height":4134220,"anchor_height":4137000}}));
        assert_eq!(current.proved_height(), Some(4134220));
        let (words, tone) = current.proof_words().unwrap_or_default();
        assert!(words.contains("4 134 220") && words.contains("RISC Zero") && tone == 1, "{words}");
        let checking = Summary::read(&json!({"gpu_point":{"state":"checking","proof_height":4134220}}));
        assert_eq!(checking.proved_height(), None);
        assert_eq!(checking.proof_words().map(|(_, tone)| tone), Some(0));
        for state in ["absent", "error", "catching_up", "awaiting_overlap", "replaying"] {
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
    fn gpu_startup_reports_the_checked_height_or_storage_reason() {
        let catching_up = Summary::read(&json!({"origin":"gpu_point","export_reason":"gpu_pending",
            "gpu_point":{"state":"catching_up","selected_height":32,"anchor_height":48}}));
        let rows = catching_up.rows();
        assert!(rows.iter().any(|row| row.label == "ZeroRisk" && row.tone == 0
            && row.value.contains("32") && row.value.contains("48")));
        assert!(!catching_up.permits_own_point());
        let reading = Summary::read(&json!({"origin":"gpu_point","export_reason":"gpu_pending",
            "gpu_point":{"state":"replaying","height":415}}));
        assert!(reading.rows().iter().any(|row| row.value.contains("415") && row.value.contains("ZeroRisk")));
        let waiting = Summary::read(&json!({"export_reason":"gpu_pending",
            "gpu_point":{"state":"waiting","error":"locked"}}));
        assert!(waiting.note().contains("locked"));
        assert!(!waiting.permits_own_point());
        let failed = Summary::read(&json!({"origin":"gpu_point", "export_reason":"gpu_rejected",
            "gpu_point":{"state":"error","error":"both point files are missing"}}));
        assert!(failed.rows().iter().any(|r| r.label == "ZeroRisk" && r.value.contains("both point files are missing")));
        assert!(!failed.permits_own_point());
    }

    #[test]
    fn disjoint_gpu_history_has_an_action_even_when_checkpoint_export_is_available() -> Result<(), &'static str> {
        let mut status = json!({"export_kind":"extended", "height":750, "created":86400,
            "gpu_point":{"state":"awaiting_overlap","anchor_height":40,"selected_start_height":720}});
        let model = Summary::read(&status);
        assert_eq!(model.export_height(), Some(750));
        assert!(model.rows().iter().any(|r| r.label == "ZeroRisk" && r.tone == 2 &&
            r.value.contains("40") && r.value.contains("720") && r.value.contains("Load")));
        *status.pointer_mut("/gpu_point/selected_start_height").ok_or("missing test height")? = json!(20);
        assert!(!Summary::read(&status).rows().iter().any(|r| r.label == "ZeroRisk"));
        Ok(())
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
