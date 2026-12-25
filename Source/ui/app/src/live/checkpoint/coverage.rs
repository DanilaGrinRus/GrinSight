//! H (receipt), A (archive) and T (selected headers) can all differ.
//! Never infer a checked kernel, excess sum or exportable pair from A or T.
use super::*;
use crate::live::gszkr::{recovery, Bundle};
use crate::sync::{spaced, Row};

/// The outputs made after the built-in range proof, which this device checks
/// by itself. Without this line the window would call them unverified when
/// they are checked, and would not say why when they cannot be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Newer {
    Checked { from: u64, through: u64 },
    Checking,
    /// The nodes no longer give out the archive it began with.
    Waiting,
    TooMany,
    Refused,
    Unfinished,
}

impl Newer {
    fn read(local: &Value) -> Option<Self> {
        let reason = local["reason"].as_str().unwrap_or_default();
        Some(match local["stage"].as_str()? {
            "verified" | "storing" => Self::Checked {
                from: local["r"].as_u64()?,
                through: local["a"].as_u64()?,
            },
            "segments" | "boundary" | "checking" => Self::Checking,
            "waiting" => Self::Waiting,
            _ if reason == "m6_tail_unavailable" => Self::TooMany,
            "refused" if reason == "m6_native_proof" => Self::Refused,
            "refused" => Self::Unfinished,
            _ => return None,
        })
    }

    fn row(self) -> Row {
        let (value, tone) = match self {
            Self::Checked { through, .. } => (fill(
                tr("Verified on this device through block {}", "Проверены на этом устройстве до блока {}"),
                &[&spaced(through)],
            ), 1),
            Self::Checking => (tr("Checking on this device…", "Проверяются на этом устройстве…").into(), 0),
            Self::Waiting => (tr("Not verified: waiting for a newer archive of the chain", "Не проверены: ждут более нового архива цепи").into(), 0),
            Self::TooMany => (tr(
                "Not verified: the built-in proof is out of date. Update the wallet.",
                "Не проверены: встроенное доказательство устарело. Обновите кошелёк.",
            ).into(), 2),
            Self::Refused => (tr("A range proof did not pass the check", "Доказательство диапазона не прошло проверку").into(), 2),
            Self::Unfinished => (tr("The check did not finish", "Проверка не завершена").into(), 2),
        };
        Row { label: tr("Outputs newer than the proof", "Выходы новее доказательства").into(), value, tone }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Coverage {
    newer: Option<Newer>,
    current: bool,
    bound: bool,
    required: bool,
    phase: String,
    reason: String,
    proof: Option<u64>,
    pair: Option<u64>,
    history: Option<u64>,
    history_needed: Option<u64>,
    bundle: Option<Bundle>,
    history_failed: bool,
    history_required: bool,
    verified: Option<u64>,
    kernels: Option<u64>,
    archive: Option<u64>,
    selected: Option<u64>,
    excess: Option<u64>,
    sum: Option<u64>,
    carried: Option<u64>,
    sum_valid: bool,
    range_reason: String,
    ranges_ok: bool,
    range_receipt: Option<u64>,
    range_native: Option<u64>,
    native_required: bool,
    native_ready: bool,
    roots: Option<u64>,
}

impl Coverage {
    pub(super) fn read(status: &Value) -> Option<Self> {
        let missing = Value::Null;
        let native = field(status, "native_history");
        let ranges = field(status, "ranges");
        let native_required = native["required"].as_bool() == Some(true);
        let ranges_required = ranges["required"].as_bool() == Some(true);
        let extra_policy = native_required || ranges_required;
        let gpu = status
            .get("gpu_point")
            .or_else(|| extra_policy.then_some(&missing))?;
        let kind = gpu.get("proof_kind").and_then(Value::as_str);
        let history_required = gpu["kernel_history_required"].as_bool() == Some(true);
        let history_needed = gpu["kernel_history_needed"].as_u64().filter(|h| *h > 0);
        let history_error = !gpu["kernel_history_error"].is_null() || history_needed.is_some();
        let bundle = Bundle::read(gpu);
        let history_present = !gpu["kernel_history_height"].is_null();
        let mandatory = history_required
            || history_error
            || history_present
            || gpu.get("pair_required").and_then(Value::as_bool) == Some(true)
            || matches!(kind, Some("m3_m5" | "awaiting_pair_overlap"));
        let m5 = gpu
            .get("m5")
            .or_else(|| (mandatory || extra_policy || bundle.is_some()).then_some(&missing))?;
        let phase = m5.get("phase").and_then(Value::as_str).unwrap_or_default();
        let required = mandatory || m5.get("required").and_then(Value::as_bool).unwrap_or(true);
        let pair = m5.get("height").and_then(Value::as_u64);
        // H belongs to the active pair. A newly selected pair can be newer
        // than the original M3 from which header synchronisation started.
        let history = gpu["kernel_history_height"].as_u64().filter(|height| {
            *height > 0
                && !history_error
                && gpu["pair_height"].as_u64() == Some(*height)
                && pair == Some(*height)
                && m5["required"].as_bool() == Some(true)
                && gpu["pair_required"].as_bool() == Some(true)
                && gpu["proof_kind"].as_str() == Some("m3_m5")
                && !matches!(
                    gpu["state"].as_str(),
                    None | Some("error" | "absent" | "awaiting_overlap")
                )
                && gpu["selected_height"]
                    .as_u64()
                    .is_none_or(|tip| tip >= *height)
        });
        if !required
            && !extra_policy
            && bundle.is_none()
            && phase == "disabled"
            && gpu.get("proof_height").and_then(Value::as_u64).is_none()
        {
            return None;
        }
        let hash = m5.get("sum_hash").and_then(Value::as_str);
        Some(Self {
            newer: Newer::read(&ranges["local_m6"]),
            range_reason: ranges["reason"].as_str().unwrap_or_default().into(),
            ranges_ok: !ranges_required || ranges["ready"].as_bool() == Some(true),
            range_receipt: ranges["receipt_height"].as_u64(),
            range_native: ranges["native_height"].as_u64(),
            native_required,
            native_ready: native["complete"].as_bool() == Some(true),
            roots: native["roots_height"].as_u64(),
            sum: m5.get("sum_height").and_then(Value::as_u64),
            carried: m5.get("carried_excess_height").and_then(Value::as_u64),
            sum_valid: m5.get("sum_status").and_then(Value::as_str) == Some("verified")
                && hash.is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                && hash == m5.get("selected_hash").and_then(Value::as_str),
            current: gpu.get("state").and_then(Value::as_str) == Some("current"),
            bound: matches!(kind, None | Some("m3_m5"))
                && gpu
                    .get("pair_height")
                    .is_none_or(|height| height.as_u64() == pair)
                && gpu
                    .get("pair_required")
                    .is_none_or(|flag| flag.as_bool() == Some(true))
                && m5.get("required").and_then(Value::as_bool) == Some(true),
            required,
            phase: phase.into(),
            reason: m5
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            proof: gpu.get("proof_height").and_then(Value::as_u64),
            pair,
            history,
            history_needed,
            bundle,
            history_failed: history_error || (history_present && history.is_none()),
            history_required,
            verified: m5.get("verified_height").and_then(Value::as_u64),
            kernels: m5.get("kernels").and_then(Value::as_u64),
            archive: m5.get("archive_height").and_then(Value::as_u64),
            selected: gpu.get("selected_height").and_then(Value::as_u64),
            excess: m5.get("excess_height").and_then(Value::as_u64),
        })
    }

    pub(super) fn paired(&self) -> bool {
        self.ranges_ok && self.kernel_chain_ready()
    }

    fn kernel_chain_ready(&self) -> bool {
        !self.history_failed
            && (!self.history_required || self.history.is_some())
            && (!self.native_required || self.native_ready)
            && self.current
            && self.bound
            && self.phase == "ready"
            && self.proof.is_some()
            && (self.history.is_some() || self.proof == self.pair)
            && self.verified.zip(self.pair).is_some_and(|(v, h)| v >= h)
            && self.verified == self.selected
            && self.sum_valid
            && self.sum == self.selected
            && self.carried == self.sum
            && self.kernels.is_some_and(|count| count != 0)
    }

    pub(super) fn legacy_export(&self, height: u64) -> bool {
        self.history.is_none()
            && self.paired()
            && self.pair == Some(height)
            && self.proof == Some(height)
    }

    pub(super) fn range_export(&self) -> bool {
        self.bundle_export()
            || (self.paired() && self.range_receipt.is_some() && self.range_receipt == self.pair)
    }

    // A stored bundle can be exported while its M6 awaits local state.
    // This must never enable the payment or synchronization readiness path.
    fn bundle_export(&self) -> bool {
        self.history.is_some()
            && self.history == self.bundle.as_ref().and_then(Bundle::active_height)
            && self.kernel_chain_ready()
    }

    pub(super) fn history_export(&self) -> Option<u64> {
        self.history
            .filter(|_| self.paired() || self.bundle_export())
    }

    pub(super) fn covers(&self, tip: Option<u64>) -> bool {
        self.ranges_ok
            && (!self.native_required || self.native_ready)
            && (!self.required || (self.paired() && self.selected == tip))
    }

    fn state(&self) -> (&'static str, i32) {
        if !self.ranges_ok {
            let reason = match self.range_reason.as_str() {
                "m6_before_archive" => tr(
                    "The range proof predates the archive. A continuous history is required.",
                    "Доказательство диапазонов старше архива. Нужна непрерывная история.",
                ),
                "m6_bitmap" | "m6_branch" => tr(
                    "The range proof does not match this chain",
                    "Доказательство диапазонов не соответствует выбранной цепи",
                ),
                "range_policy" => tr(
                    "Restore the range verification policy",
                    "Восстановите настройки проверки диапазонов",
                ),
                _ => tr(
                    "Waiting for range proofs",
                    "Ждём проверку доказательств диапазона",
                ),
            };
            return (reason, 0);
        }
        if self.native_required && !self.native_ready {
            return (tr("Checking kernel history", "Проверяем историю ядер"), 0);
        }
        if self.paired() {
            return (tr("Verified", "Проверено"), 1);
        }
        if !self.required && matches!(self.phase.as_str(), "legacy" | "disabled") {
            return (tr("Block headers only", "Только заголовки блоков"), 0);
        }
        let reason = match self.reason.as_str() {
            "checking_sum" => tr(
                "Checking UTXO and kernel sums",
                "Сверяем суммы выходов и ядер",
            ),
            "sum_failed" => tr(
                "Sum check stopped. State does not match the header",
                "Сверка сумм остановлена. Состояние не совпало с заголовком",
            ),
            "m3_only" => tr("Block headers only", "Только заголовки блоков"),
            "waiting_headers" | "m5_headers" => tr("Waiting for headers", "Ждём заголовки"),
            "incompatible_branch" | "m5_branch" => tr(
                "The proof is for another chain",
                "Доказательство относится к другой цепи",
            ),
            "waiting_archive" => tr("Waiting for the archive", "Ждём архив"),
            "checking_segments" | "m5_segments" => {
                tr("Checking archive segments", "Проверяем сегменты архива")
            }
            "waiting_blocks" => tr("Waiting for blocks", "Ждём блоки"),
            "checking_headers" => tr("Checking headers", "Проверяем заголовки"),
            "verifying_kernels" | "m5_replay" => tr("Checking kernels", "Проверяем ядра"),
            "invalid_kernels" | "m5_size" | "m5_root" | "m5_signature" | "m5_segment" => {
                tr("Kernel verification failed", "Ядра не прошли проверку")
            }
            "storage" | "m5_disk" => tr(
                "Check access to the proof files",
                "Проверьте доступ к файлам доказательств",
            ),
            "recovery" if self.phase == "blocked" => {
                tr("Restore the proof pair", "Восстановите пару доказательств")
            }
            "recovery" => tr("Waiting for kernel data", "Ждём данные ядер"),
            _ if self.phase == "checking" => tr("Checking kernels", "Проверяем ядра"),
            _ if self.phase == "waiting" => tr("Waiting for kernel data", "Ждём данные ядер"),
            _ => tr(
                "The proof pair is unverified",
                "Пара доказательств не проверена",
            ),
        };
        (
            reason,
            if matches!(self.phase.as_str(), "waiting" | "checking") {
                0
            } else {
                2
            },
        )
    }

    pub(super) fn rows(&self, rows: &mut Vec<Row>) {
        let mut push = |label: &str, value: String, tone| {
            rows.push(Row {
                label: label.into(),
                value,
                tone,
            })
        };
        let number = |n: Option<u64>| n.map(spaced).unwrap_or_else(|| "—".to_owned());
        if let Some(bundle) = &self.bundle {
            let (message, tone) = bundle.message();
            push("GSZKR 0.4.6–0.4.8", message, tone);
        }
        push(
            &format!(
                "M3 · {}",
                tr("Proof through block", "Доказательство до блока")
            ),
            number(self.history.or(self.proof)),
            i32::from(self.current),
        );
        let (state, tone) = self.state();
        let value = match self.pair.filter(|_| self.required || self.paired()) {
            Some(height) => format!("{} · {state}", spaced(height)),
            None => state.to_string(),
        };
        push(
            &format!("M5 · {}", tr("Transaction kernels", "Ядра транзакций")),
            value,
            tone,
        );
        let history_label = format!("M5.1 · {}", tr("Kernel history", "История ядер"));
        if let Some(height) = self.history {
            push(
                &history_label,
                fill(
                    tr(
                        "Kernel root history verified through block {}",
                        "История корней ядер проверена до блока {}",
                    ),
                    &[&spaced(height)],
                ),
                1,
            );
            if let Some(tip) = self.selected.filter(|tip| *tip > height) {
                let checked = self.verified.filter(|v| *v >= height && *v <= tip);
                push(
                    tr("Blocks after checkpoint", "Блоки после точки"),
                    format!(
                        "{} / {}",
                        number(checked.map(|v| v.saturating_sub(height))),
                        spaced(tip.saturating_sub(height))
                    ),
                    i32::from(checked == Some(tip)),
                );
            }
        } else if let Some(height) = self.history_needed {
            push(&history_label, recovery(height), 2);
        } else if self.history_failed {
            push(
                &history_label,
                tr(
                    "Kernel root history not verified. Import the matching .gsz and .gsk51 files again.",
                    "История корней ядер не проверена. Загрузите заново файлы .gsz и .gsk51 одной точки.",
                ).into(),
                2,
            );
        } else if self.history_required {
            push(
                &history_label,
                tr("Checking kernel history", "Проверяем историю ядер").into(),
                0,
            );
        }
        if self.required || self.paired() {
            push(
                tr("Kernels checked through", "Ядра проверены до"),
                number(self.verified),
                tone,
            );
            push(
                tr("Checked kernels", "Проверено ядер"),
                number(self.kernels),
                0,
            );
            if let Some(excess) = self
                .excess
                .filter(|height| self.verified.is_some_and(|v| *height <= v))
            {
                push(
                    tr("Excess sum through", "Сумма excess до блока"),
                    spaced(excess),
                    0,
                );
            }
        }
        if self.required {
            push(
                tr("Kernel excess carried to", "Сумма ядер перенесена до блока"),
                number(self.carried),
                0,
            );
            push(
                tr("Global sums", "Сверка сумм"),
                if self.paired() {
                    format!(
                        "{} {}",
                        tr("Verified at block", "Проверено на блоке"),
                        number(self.sum)
                    )
                } else {
                    state.to_owned()
                },
                tone,
            );
        }
        if self.native_required || self.pair.is_some() {
            push(
                tr("Native kernel checks", "Проверка ядер на устройстве"),
                if self.native_required {
                    format!(
                        "{} · {}",
                        if self.native_ready {
                            tr("Verified", "Проверено")
                        } else {
                            tr("Incomplete", "Не завершено")
                        },
                        number(self.roots)
                    )
                } else {
                    tr("Not requested", "Не запрошена").to_owned()
                },
                i32::from(self.native_ready),
            );
        }
        let range_label = format!(
            "M6 · {}",
            tr("Range proof at block", "Доказательство диапазонов на блоке")
        );
        let stored = self.bundle.as_ref().and_then(Bundle::active_height);
        if let Some(height) = stored.filter(|h| Some(*h) != self.range_receipt) {
            push(
                &range_label,
                format!("{} · {}", spaced(height), tr("Verified", "Проверено")),
                0,
            );
            push(
                tr("Active range proof", "Действующее доказательство диапазонов"),
                number(self.range_receipt),
                i32::from(self.range_receipt.is_some()),
            );
        } else {
            // the check of newer outputs starts from this proof, itself verified
            let checked = self.range_receipt.or(match self.newer {
                Some(Newer::Checked { from, .. }) => Some(from),
                _ => None,
            });
            push(
                &range_label,
                checked.map(spaced).unwrap_or_else(|| tr("Not verified", "Не проверена").into()),
                i32::from(checked.is_some()),
            );
        }
        if let Some(height) = self.range_native {
            push(
                tr(
                    "Live proofs checked on device",
                    "Живые выходы проверены на устройстве",
                ),
                spaced(height),
                1,
            );
        }
        push(tr("Archive", "Архив"), number(self.archive), 0);
        push(tr("Network tip", "Вершина сети"), number(self.selected), 0);
        if let Some(newer) = self.newer {
            rows.push(newer.row());
        }
    }
}
