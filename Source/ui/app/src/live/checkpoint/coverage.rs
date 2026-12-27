//! H (receipt), A (archive) and T (selected headers) can all differ.
//! Never infer a checked kernel, excess sum or exportable pair from A or T.
use super::*;
use crate::live::gszkr::{recovery, Bundle, BundleWords};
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

/// The shared rule's reading of the proofs, and the check of newer outputs
/// this window names besides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Coverage {
    newer: Option<Newer>,
    facts: fly_ui_rules::coverage::Coverage,
}

impl std::ops::Deref for Coverage {
    type Target = fly_ui_rules::coverage::Coverage;

    fn deref(&self) -> &Self::Target { &self.facts }
}

impl Coverage {
    pub(super) fn read(status: &Value) -> Option<Self> {
        Some(Self { newer: Newer::read(&field(status, "ranges")["local_m6"]), facts: fly_ui_rules::coverage::Coverage::read(status)? })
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
