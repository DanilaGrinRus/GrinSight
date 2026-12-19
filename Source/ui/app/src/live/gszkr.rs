//! Session-only controls. Chain verification, routing and the listener belong
//! to the worker. A read never resubmits an address or enables a transfer.
use super::*;
use crate::ui::{Device, Gszkr};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct Session {
    active: Option<Arc<AtomicBool>>,
    retry: Option<Value>,
    sent: Option<Instant>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(flag) = self.active.take() {
            flag.store(false, Ordering::Release);
        }
    }
}

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 192 && b == 0 && c == 0)
                && !(a == 198 && (18..=19).contains(&b))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a) && a != 0x2002 && !matches!((a, b), (0x2001, 0 | 0xdb8))
        }
    }
}

fn endpoint(raw: &str, tor: bool) -> bool {
    if let Ok(addr) = raw.parse::<SocketAddr>() {
        let ip = addr.ip().to_canonical();
        return addr.port() >= 1024
            && !raw.contains('%')
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && !matches!(ip, IpAddr::V4(v) if v.is_broadcast())
            && (!tor || public(ip));
    }
    let Some((host, port)) = raw.rsplit_once(':') else {
        return false;
    };
    tor && port.parse::<u16>().is_ok_and(|n| n >= 1024)
        && host.strip_suffix(".onion").is_some_and(|id| {
            id.len() == 56
                && id
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c))
        })
}

fn seed(raw: &str) -> bool {
    let Some((host, port)) = raw.strip_prefix("dns:").and_then(|s| s.rsplit_once(':')) else {
        return false;
    };
    raw.len() <= 255
        && host.contains('.')
        && !host.ends_with('.')
        && !matches!(
            host.rsplit('.')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "onion" | "local" | "localhost" | "i2p" | "internal" | "arpa"
        )
        && host
            .rsplit('.')
            .next()
            .is_some_and(|t| t.bytes().all(|b| b.is_ascii_alphabetic()))
        && host.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && port.parse::<u16>().is_ok_and(|p| p >= 1024)
}

fn configure(
    mode: i32,
    input: &str,
    listen: &str,
    tor: bool,
    share: bool,
) -> Result<Value, &'static str> {
    if mode == 0 {
        return Ok(json!({"action":"gszkr","mode":"local","sources":[]}));
    }
    let sources: Vec<_> = input.split_whitespace().take(9).collect();
    if input.len() > 1024
        || sources.len() > 8
        || (sources.is_empty() && mode == 1)
        || !sources
            .iter()
            .all(|s| endpoint(s, tor) || (!tor && seed(s)))
    {
        return Err(if tor {
            tr(
                "Enter up to 8 public IP or v3 onion addresses with ports 1024–65535.",
                "Укажите до 8 публичных IP или адресов onion v3 с портами 1024–65535.",
            )
        } else {
            tr(
                "Enter up to 8 IP:port or dns:host:port sources (1024–65535).",
                "До 8 источников IP:порт или dns:имя:порт (1024–65535).",
            )
        });
    }
    let addr = listen.trim();
    match mode {
        1 => Ok(json!({"action":"gszkr","mode":"receive","sources":sources})),
        2 if share && !tor && endpoint(addr, false) => {
            Ok(json!({"action":"gszkr","mode":"share","sources":sources,"listen":addr}))
        }
        _ => Err(tr(
            "Select a specific local IP and a port from 1024 to 65535.",
            "Укажите конкретный IP этого устройства и порт от 1024 до 65535.",
        )),
    }
}

fn phase(code: &str) -> (&'static str, bool) {
    match code {
        "lan_failed" => (tr("No private IPv4 address or free local port. Check your network.", "Нет частного IPv4 или свободного порта. Проверьте сеть."), true),
        "lan_expired" => (tr("Local sharing stopped", "Раздача по локальной сети остановлена"), false),
        "lan_live" => (tr("Sharing verified checkpoints locally", "Раздаём проверенные точки по локальной сети"), false),
        "history_unavailable" => (
            tr(
                "This checkpoint predates the available sums. Try a newer checkpoint.",
                "Точка старше доступной истории сумм. Запросите более свежую точку.",
            ),
            true,
        ),
        "m6_waiting" => (
            tr(
                "Rechecking sums before applying the range proof…",
                "Повторно проверяем суммы перед применением доказательства диапазонов…",
            ),
            false,
        ),
        "m6_applied" => (
            tr("Range proof verified and saved", "Доказательство диапазонов проверено и сохранено"),
            false,
        ),
        "m6_rejected" => (
            tr("The range proof could not be applied", "Не удалось применить доказательство диапазонов"),
            true,
        ),
        "idle" => (tr("No active transfer", "Обмен не идёт"), false),
        "search" => (tr("Looking for checkpoints", "Ищем точки"), false),
        "received" => (
            tr(
                "Pair received. Checking proofs…",
                "Пара получена. Проверяем доказательства…",
            ),
            false,
        ),
        "verified" => (
            tr(
                "Proofs verified. Checking the selected chain…",
                "Доказательства проверены. Сверяем с выбранной цепью…",
            ),
            false,
        ),
        "linked" => (
            tr(
                "Link to the selected chain verified",
                "Связь с выбранной цепью подтверждена",
            ),
            false,
        ),
        "applied" => (tr("Checkpoint pair applied", "Пара точек применена"), false),
        "clock" => (
            tr(
                "Check the device clock before continuing.",
                "Проверьте время на устройстве.",
            ),
            true,
        ),
        "storage" => (
            tr(
                "Could not save the pair. Check available storage.",
                "Не удалось сохранить пару. Проверьте свободное место.",
            ),
            true,
        ),
        "wrong_network" => (
            tr(
                "The source serves a different network.",
                "Источник работает в другой сети.",
            ),
            true,
        ),
        "program" => (
            tr(
                "Unsupported proof program.",
                "Неизвестная программа доказательства.",
            ),
            true,
        ),
        "framing" => (
            tr(
                "Malformed or unsupported service response.",
                "Некорректный формат ответа сервиса.",
            ),
            true,
        ),
        "digest" => (
            tr(
                "File checksum mismatch.",
                "Контрольная сумма файла не совпала.",
            ),
            true,
        ),
        "metadata" => (
            tr(
                "The proofs contradict the catalogue.",
                "Данные каталога расходятся с доказательствами.",
            ),
            true,
        ),
        "boundary" => (
            tr(
                "Header and kernel proofs refer to different blocks.",
                "Доказательства заголовков и ядер относятся к разным блокам.",
            ),
            true,
        ),
        "proof_m3" => (
            tr(
                "Header proof failed verification.",
                "Не прошло проверку доказательство заголовков.",
            ),
            true,
        ),
        "proof_m5" => (
            tr(
                "Kernel proof failed verification.",
                "Не прошло проверку доказательство ядер.",
            ),
            true,
        ),
        "proof_m51" | "history_required" => (
            tr("Import matching .gsz and .gsk51 files from GSZKR 0.4.6.",
               "Импортируйте файлы .gsz и .gsk51 одной точки GSZKR 0.4.6."),
            true,
        ),
        "proof_m6" | "m6_invalid" => (tr("Range proof failed verification.", "Доказательство диапазонов не прошло проверку."), true),
        "verification" | "incomplete" | "proof" => (
            tr("Checkpoint rejected. Use matching GSZKR 0.4.6 files on the selected chain.",
               "Точка отклонена. Выберите файлы одной точки GSZKR 0.4.6 на выбранной цепи."),
            true,
        ),
        "invalid" => (
            tr("The pair failed verification.", "Пара не прошла проверку."),
            true,
        ),
        "no_source" => (
            tr(
                "No compatible sources available.",
                "Нет доступных совместимых источников.",
            ),
            true,
        ),
        "old" => (
            tr(
                "The candidate does not improve the current checkpoint.",
                "Предложенная пара не улучшает текущую точку.",
            ),
            false,
        ),
        "conflict" => (
            tr(
                "The pair conflicts with the selected chain.",
                "Пара противоречит выбранной цепи.",
            ),
            true,
        ),
        "import" => (
            tr(
                "Keeping the checkpoint you imported.",
                "Сохраняем выбранную вами точку.",
            ),
            false,
        ),
        "network" => (
            tr(
                "Transfer interrupted. Check the connection.",
                "Обмен прервался. Проверьте соединение.",
            ),
            true,
        ),
        "configuration" => (
            tr(
                "Check the route, addresses and ports.",
                "Проверьте маршрут, адреса и порты.",
            ),
            true,
        ),
        "busy" => (
            tr(
                "The service is busy. Try again in a few seconds.",
                "Служба занята. Повторите через несколько секунд.",
            ),
            true,
        ),
        _ => (tr("Status unavailable", "Статус недоступен"), true),
    }
}

// The pair can succeed while M6 fails. Only show local translations of
// recognized codes. No raw source strings or worker errors reach the screen.
fn range_issue(reason: &str, detail: &str) -> Option<&'static str> {
    Some(match reason {
        "" => return None,
        "m6_missing" => tr(
            "No source supplied a range proof for this pair.",
            "Источники не предоставили доказательство диапазонов для этой пары.",
        ),
        "m6_network" => tr(
            "Could not download the range proof. Check the connection.",
            "Не удалось загрузить доказательство диапазонов. Проверьте соединение.",
        ),
        "m6_timeout" => tr("Range proof request timed out.", "Истекло время ожидания доказательства диапазонов."),
        "m6_storage" => tr(
            "Could not save the range proof. Check available storage.",
            "Не удалось сохранить доказательство диапазонов. Проверьте свободное место.",
        ),
        "m6_rejected" => match detail {
            "m6_branch" | "m6_header_roots" | "m6_bitmap" => tr(
                "The range proof does not match the selected chain.",
                "Доказательство диапазонов не соответствует выбранной цепи.",
            ),
            "m6_before_archive" => tr(
                "The range proof predates the archive. Later changes require local verification.",
                "Доказательство диапазонов старше архива. Последующие изменения требуют локальной проверки.",
            ),
            "m6_bitmap_unavailable" => tr(
                "The output bitmap at the range proof height is unavailable.",
                "Нет карты выходов на высоте доказательства диапазонов.",
            ),
            "m6_waiting_blocks" | "m6_headers" | "m6_unavailable" => tr(
                "The range proof could not be applied. Retry after sync.",
                "Не удалось применить доказательство диапазонов. Повторите запрос после синхронизации.",
            ),
            _ => tr("Range proof failed verification.", "Доказательство диапазонов не прошло проверку."),
        },
        _ => tr("Range proof status unavailable.", "Статус доказательства диапазонов недоступен."),
    })
}

fn report_mode(data: &Value) -> Option<i32> {
    data.get("main")?.as_bool()?;
    data.get("tor")?.as_bool()?;
    data.get("serving")?.as_bool()?;
    data.get("phase")?.as_str()?;
    match data.get("mode")?.as_str()? {
        "local" => Some(0),
        "receive" => Some(1),
        "share" => Some(2),
        "lan" => Some(3),
        _ => None,
    }
}

fn number(n: u64) -> String {
    crate::sync::spaced(n)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Received,
    Verified,
    Waiting,
    Applied,
    Rejected,
}

/// A transfer report describes one set of public files. Wallet readiness
/// and the active M6 height are determined independently by the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Bundle {
    stage: Stage,
    height: Option<u64>,
    reason: String,
}

impl Bundle {
    pub(super) fn read(data: &Value) -> Option<Self> {
        let height = data["bundle_height"].as_u64().filter(|h| *h > 0);
        let stage = match data["bundle_status"].as_str()? {
            "received" => Stage::Received,
            "verified" => Stage::Verified,
            "waiting" => Stage::Waiting,
            "applied" if height.is_some() => Stage::Applied,
            "rejected" => Stage::Rejected,
            _ => return None,
        };
        Some(Self {
            stage,
            height,
            reason: data["bundle_reason"].as_str().filter(|s| s.len() <= 48).unwrap_or_default().into(),
        })
    }

    pub(super) fn active_height(&self) -> Option<u64> {
        self.height
    }

    pub(super) fn message(&self) -> (String, i32) {
        let (stage, tone) = match self.stage {
            Stage::Received => (tr("Files received. Checking four proofs.", "Файлы получены. Проверяем четыре доказательства."), 0),
            Stage::Verified => (tr("Proofs verified. Checking the selected chain…", "Доказательства проверены. Сверяем с выбранной цепью…"), 0),
            Stage::Waiting if self.reason == "m6_before_archive" =>
                (tr("Checkpoint proofs verified.", "Доказательства точки проверены."), 0),
            Stage::Waiting => (tr("Proofs verified. Waiting for local state.", "Доказательства проверены. Ждём локальные данные."), 0),
            Stage::Applied => (tr("Checkpoint applied", "Точка применена"), 1),
            Stage::Rejected => (tr("Checkpoint rejected", "Точка отклонена"), 2),
        };
        let mut message = stage.to_owned();
        // Only locally translated codes reach the window. Worker diagnostics
        // can include paths or addresses and must stay out of these labels.
        let detail = match self.reason.as_str() {
            "m6_before_archive" | "m6_bitmap_unavailable" | "m6_bitmap" | "m6_branch" | "m6_header_roots" =>
                range_issue("m6_rejected", &self.reason),
            "m6_headers" => Some(tr("Waiting for headers", "Ждём заголовки")),
            "m6_waiting_blocks" => Some(tr("Waiting for blocks", "Ждём блоки")),
            "m6_unavailable" => Some(tr("Waiting for the archive", "Ждём архив")),
            "m6_storage" => range_issue("m6_storage", ""),
            "conflict" | "history_unavailable" | "storage" | "history_required" |
            "metadata" | "proof_m3" | "proof_m5" | "proof_m51" | "proof_m6" =>
                Some(phase(&self.reason).0),
            "m6_invalid" | "m6_rejected" => Some(phase("proof_m6").0),
            _ => None,
        };
        if let Some(detail) = detail {
            message.push(' ');
            message.push_str(detail);
        } else if self.stage == Stage::Rejected {
            message = phase("verification").0.into();
        }
        // The active snapshot may be older than a candidate being checked.
        if let Some(height) = self.height {
            message.push_str(&format!("\n{} · {}", tr("Active set", "Действующий комплект"), number(height)));
        }
        (message, tone)
    }
}

pub(super) fn recovery(height: u64) -> String {
    fill(tr(
        "Restore block {} with the matching .gsz and .gsk51 files from GSZKR 0.4.6.",
        "Для восстановления на блоке {} импортируйте файлы .gsz и .gsk51 одной точки GSZKR 0.4.6.",
    ), &[&number(height)])
}

pub(super) fn render(app: &App, data: &Value, mode: i32) {
    let ui = app.global::<Gszkr>();
    let flag = |k: &str| data.get(k).and_then(Value::as_bool) == Some(true);
    let count = |k: &str| data.get(k).and_then(Value::as_u64);
    let code = |k: &str| data.get(k).and_then(Value::as_str).unwrap_or_default();
    let height = |k| count(k).map(number).unwrap_or_else(|| "—".to_string());
    let tor = flag("tor");
    let mobile =
        cfg!(any(target_os = "android", target_os = "ios")) || app.global::<Device>().get_phone();
    ui.set_available(true);
    ui.set_tor(tor);
    ui.set_main(flag("main"));
    ui.set_can_lan(!tor && flag("main") && flag("can_lan"));
    if mode != 3 || !flag("serving") || tor {
        ui.set_lan_address("".into());
    }
    ui.set_can_share(!tor && !mobile && flag("can_share"));
    ui.set_mode(mode);
    ui.set_serving(flag("serving"));
    let (state, mut warning) = phase(code("phase"));
    let issue = range_issue(code("m6_reason"), code("m6_detail"));
    let mut state = match (code("phase"), issue) {
        ("m6_rejected", Some(message)) => message.to_string(),
        (_, Some(message)) => format!("{state}\n{message}"),
        _ => state.to_string(),
    };
    let bundle = Bundle::read(data);
    if let Some(set) = &bundle {
        let (message, tone) = set.message();
        if matches!(code("phase"), "idle" | "received" | "verified" | "applied" | "m6_waiting" | "m6_applied" | "m6_rejected") {
            state = message;
            warning = tone == 2;
        } else {
            state.push_str(&format!("\n{message}"));
            warning |= tone == 2;
        }
    }
    let needed = count("kernel_history_needed").filter(|h| *h > 0);
    if let Some(height) = needed {
        state.push_str(&format!("\n{}", recovery(height)));
        warning = true;
    }
    if let Some(n) = count("m6_height") {
        state.push_str(&format!(
            "\n{} · {}",
            tr("Active range proof", "Действующее доказательство диапазонов"),
            number(n)
        ));
    }
    if flag("serving") {
        state.push_str(if flag("sharing_m6") {
            tr("\nSharing headers, kernels and range proofs", "\nРаздача заголовков, ядер и доказательств диапазонов")
        } else {
            tr("\nSharing headers and kernels only", "\nРаздача только заголовков и ядер")
        });
    }
    ui.set_warning(warning || issue.is_some());
    let message = if flag("ready") && app.get_verified_good() && needed.is_none()
        && bundle.as_ref().is_none_or(|set| set.stage == Stage::Applied) {
        format!(
            "{state}\n{}",
            tr("Wallet ready for payments", "Кошелёк готов к платежам")
        )
    } else {
        state.to_string()
    };
    ui.set_phase(message.into());
    ui.set_candidate(
        count("candidate")
            .map(|n| {
                format!(
                    "{} · {}",
                    tr("Candidate height", "Высота кандидата"),
                    number(n)
                )
            })
            .unwrap_or_default()
            .into(),
    );
    ui.set_source(
        match code("source") {
            "local" => tr("Local", "Локальная"),
            "peer" => tr("Received from a peer", "Получена от пира"),
            _ => "—",
        }
        .into(),
    );
    ui.set_proof(height("height").into());
    ui.set_history(height("kernel_history_height").into());
    ui.set_range_proof(height("m6_height").into());
    ui.set_archive(height("archive").into());
    ui.set_tip(height("tip").into());
    let hash = code("hash");
    ui.set_hash(
        if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            hash
        } else {
            ""
        }
        .into(),
    );
    ui.set_checked(
        count("checked")
            .filter(|&ts| ts > 0)
            .map(|ts| {
                format!(
                    "{} {:02}:{:02} UTC",
                    civil_date(ts),
                    ts / 3600 % 24,
                    ts / 60 % 60
                )
            })
            .unwrap_or_else(|| "—".to_string())
            .into(),
    );
    let bytes = tr("B", "Б");
    ui.set_traffic(
        format!(
            "↓ {} {bytes}    ↑ {} {bytes}",
            height("received"),
            height("sent")
        )
        .into(),
    );
}

fn unavailable(app: &App) {
    let ui = app.global::<Gszkr>();
    ui.set_available(false);
    ui.set_error(
        tr(
            "Checkpoint service unavailable. Ordinary sync can continue.",
            "Служба точек недоступна. Обычная синхронизация может продолжаться.",
        )
        .into(),
    );
}

fn request(app: &App, query: Value) {
    if app.get_page() != 1
        || app.get_private_screen()
        || !app.global::<crate::ui::ConnectionCheck>().get_center_open()
    {
        return;
    }
    let ui = app.global::<Gszkr>();
    let change = query.get("mode").is_some();
    let stop = query.get("mode").and_then(Value::as_str) == Some("local");
    if ui.get_stopping() || (ui.get_changing() && !stop) {
        return;
    }
    let Some(host) = client() else {
        return unavailable(app);
    };
    let token = Arc::new(AtomicBool::new(true));
    if !with(|f| {
        let session = &mut f.gszkr;
        if !change && session.active.is_some() {
            return false;
        }
        // An explicit action supersedes a read. Stop supersedes either and
        // does not wait for the retry interval or the next polling tick.
        if let Some(old) = session.active.replace(token.clone()) {
            old.store(false, Ordering::Release);
        }
        if change {
            session.retry = None;
            session.sent = (!stop).then(Instant::now);
        }
        true
    }) {
        return;
    }
    if change {
        ui.set_changing(true);
        ui.set_stopping(stop);
        ui.set_can_retry(false);
        ui.set_error("".into());
    }
    let params = json!({"request":query});
    let live = token.clone();
    spawn(
        app,
        move || {
            if !live.load(Ordering::Acquire) {
                return None;
            }
            host.call("paycore.chain.checkpoint_control", params, QUICK)
                .ok()
        },
        move |app, reply| {
            if !token.load(Ordering::Acquire) {
                return;
            }
            with(|f| f.gszkr.active = None);
            let ui = app.global::<Gszkr>();
            ui.set_changing(false);
            ui.set_stopping(false);
            let Some((data, mode)) = reply.as_ref().and_then(|v| report_mode(v).map(|m| (v, m)))
            else {
                // Keep a previously known listener's stop control accessible.
                unavailable(app);
                if stop {
                    ui.set_error(
                        tr(
                            "Could not confirm that transfers stopped. Try again.",
                            "Не удалось подтвердить остановку обмена. Повторите попытку.",
                        )
                        .into(),
                    );
                }
                return;
            };
            let switched = ui.get_tor() != (data["tor"] == true) || ui.get_mode() != mode;
            if !ui.get_available() || change || switched {
                ui.set_error("".into());
            }
            let accepted = change
                && query.get("mode") == data.get("mode")
                && !matches!(data["phase"].as_str(), Some("configuration" | "busy"));
            if accepted && mode == 3 {
                if let Some(addr) = data["lan_address"].as_str().and_then(|s| s.parse::<SocketAddr>().ok())
                    .filter(|a| matches!(a.ip(), IpAddr::V4(ip) if ip.is_private()) && a.port() >= 1024)
                {
                    ui.set_lan_address(addr.to_string().into());
                }
            }
            if switched || accepted {
                ui.set_reset(ui.get_reset().wrapping_add(1));
            }
            let (again, cooling) = with(|f| {
                let session = &mut f.gszkr;
                if switched || mode == 0 {
                    session.retry = None;
                }
                if accepted
                    && mode != 0
                    && query
                        .get("sources")
                        .and_then(Value::as_array)
                        .is_some_and(|s| !s.is_empty())
                {
                    session.retry = Some(query);
                }
                (
                    session.retry.is_some(),
                    session
                        .sent
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(5)),
                )
            });
            ui.set_can_retry(again && (mode == 1 || data["serving"] == true));
            ui.set_cooling(cooling);
            render(app, data, mode);
        },
    );
}

pub(super) fn clear(app: &App) {
    let ui = app.global::<Gszkr>();
    ui.set_reset(ui.get_reset().wrapping_add(1));
    ui.set_mode(0);
    ui.set_changing(false);
    ui.set_stopping(false);
    ui.set_serving(false);
    ui.set_available(false);
    ui.set_can_retry(false);
    ui.set_can_share(false);
    ui.set_can_lan(false);
    ui.set_lan_address("".into());
    ui.set_error("".into());
    ui.set_hash("".into());
    ui.set_history("".into());
    ui.set_range_proof("".into());
}

pub(super) fn wire(app: &App) {
    let ui = app.global::<Gszkr>();
    let weak = app.as_weak();
    ui.on_refresh(move || {
        if let Some(app) = weak.upgrade() {
            request(&app, json!({"action":"gszkr"}));
        }
    });
    let weak = app.as_weak();
    ui.on_keep_lan(move || {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<Gszkr>();
        if ui.get_mode() == 3 && ui.get_serving() && !ui.get_tor() && !ui.get_lan_address().is_empty() {
            request(&app, json!({"action":"gszkr","keep_lan":ui.get_lan_address().as_str()}));
        } else {
            request(&app, json!({"action":"gszkr"}));
        }
    });
    let weak = app.as_weak();
    ui.on_configure(move |mode, sources, listen| {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<Gszkr>();
        if mode != 0 && (!ui.get_available() || !ui.get_main()) {
            return;
        }
        if mode == 3 {
            if ui.get_can_lan() && !ui.get_tor() && ui.get_mode() == 0 && sources.is_empty() && listen.is_empty() {
                request(&app, json!({"action":"gszkr","mode":"lan"}));
            }
            return;
        }
        match configure(mode, &sources, &listen, ui.get_tor(), ui.get_can_share()) {
            Ok(query) => request(&app, query),
            Err(message) => ui.set_error(message.into()),
        }
    });
    let weak = app.as_weak();
    ui.on_retry(move || {
        let Some(app) = weak.upgrade() else { return };
        let ui = app.global::<Gszkr>();
        if !ui.get_available() || !ui.get_can_retry() || ui.get_cooling() {
            return;
        }
        if let Some(query) = with(|f| f.gszkr.retry.clone()) {
            request(&app, query);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gszkr_046_transfer_stages_keep_the_active_height_separate() {
        let mut seen = std::collections::HashSet::new();
        for (stage, tone) in [
            ("received", 0),
            ("verified", 0),
            ("waiting", 0),
            ("applied", 1),
            ("rejected", 2),
        ] {
            let bundle = Bundle::read(&json!({
                "bundle_height":4149868,"bundle_status":stage,
                "candidate":4149903,"bundle_reason":"private.example"
            })).unwrap();
            let (message, actual) = bundle.message();
            assert_eq!(actual, tone);
            assert!(message.contains("4 149 868"));
            assert!(!message.contains("4 149 903"));
            assert!(!message.contains("private.example"));
            assert!(seen.insert(message));
        }
        assert!(Bundle::read(&json!({"bundle_height":0,"bundle_status":"applied"})).is_none());
        assert!(Bundle::read(&json!({"bundle_status":"private.example"})).is_none());
        assert!(Bundle::read(&json!({"bundle_status":"received"})).is_some());
        let (message, _) = Bundle::read(&json!({
            "bundle_height":4149868,"bundle_status":"waiting","bundle_reason":"m6_before_archive"
        })).unwrap().message();
        assert!(message.contains(range_issue("m6_rejected", "m6_before_archive").unwrap()));
    }

    #[test]
    fn gszkr_only_an_explicit_share_may_open_a_specific_port() {
        let listener = "127.0.0.1:30444";
        let draft = |mode, input: &str, bind: &str| configure(mode, input, bind, false, true);
        assert_eq!(
            draft(0, "bad", "bad"),
            Ok(json!({"action":"gszkr","mode":"local","sources":[]}))
        );
        assert!(draft(1, "", listener).is_err());
        assert_eq!(
            draft(1, "127.0.0.1:2456\n[::1]:65535", listener),
            Ok(json!({
                "action":"gszkr","mode":"receive","sources":["127.0.0.1:2456","[::1]:65535"]
            }))
        );
        assert!(draft(1, &"127.0.0.1:2456\n".repeat(9), "").is_err());
        assert!(draft(1, &"127.0.0.1:2456\n".repeat(8), "").is_ok());
        assert_eq!(
            draft(2, "", listener),
            Ok(json!({
                "action":"gszkr","mode":"share","sources":[],"listen":listener
            }))
        );
        assert!(configure(2, "", listener, true, true).is_err());
        assert!(configure(2, "", listener, false, false).is_err());
        for addr in [
            "",
            "0.0.0.0:2345",
            "[::]:2345",
            "192.168.0.2:80",
            "example.com:2345",
            "[::ffff:0.0.0.0]:2345",
            "224.0.0.1:2345",
            "127.0.0.1:65536",
        ] {
            assert!(draft(2, "", addr).is_err(), "{addr}");
        }
    }

    #[test]
    fn gszkr_tor_rejects_local_destinations_and_never_resolves_a_hostname() {
        assert!(configure(1, "dns:points.example:19451", "", false, false).is_ok());
        assert!(configure(1, "dns:points.example:19451", "", true, false).is_err());
        assert!(configure(2, "", "dns:points.example:19451", false, true).is_err());
        let onion = format!("{}.onion:3344", "a".repeat(56));
        assert!(endpoint(&onion, true));
        assert!(!endpoint(&onion, false));
        assert!(endpoint("8.8.8.8:1024", true));
        for addr in [
            "127.0.0.1:3333",
            "10.0.0.1:3333",
            "[::ffff:192.168.1.2]:3333",
            "169.254.9.2:3333",
            "[fc00::1]:3333",
            "[fe80::1]:3333",
            "example.org:3333",
            "invalid.onion:3333",
            "8.8.8.8:1023",
        ] {
            assert!(!endpoint(addr, true), "{addr}");
        }
    }

    #[test]
    fn gszkr_shows_independent_range_diagnostics_without_source_text() {
        let messages: std::collections::HashSet<_> = [
            "m6_missing",
            "m6_network",
            "m6_timeout",
            "m6_storage",
            "m6_rejected",
        ]
        .map(|code| range_issue(code, "private.example").unwrap())
        .into_iter()
        .collect();
        assert_eq!(messages.len(), 5);
        assert!(messages.iter().all(|s| !s.contains("private.example")));
        assert!(!range_issue("private.example", "")
            .unwrap()
            .contains("private.example"));
        assert_eq!(range_issue("", ""), None);
        assert!(phase("history_unavailable").1);
        assert!(!phase("m6_waiting").1);
    }

    #[test]
    fn gszkr_requires_an_actual_status_and_never_displays_arbitrary_worker_text() {
        assert_eq!(report_mode(&json!({"mode":"share"})), None);
        assert_eq!(
            report_mode(
                &json!({"mode":"local","tor":true,"main":true,"phase":"idle","serving":false})
            ),
            Some(0)
        );
        assert_eq!(report_mode(&Value::Null), None);
        let stages: std::collections::HashSet<_> = ["received", "verified", "linked", "applied"]
            .map(|code| phase(code).0)
            .into_iter()
            .collect();
        assert_eq!(stages.len(), 4);
        for code in [
            "clock",
            "storage",
            "wrong_network",
            "program",
            "framing",
            "digest",
            "metadata",
            "boundary",
            "proof_m3",
            "proof_m5",
            "invalid",
            "no_source",
            "conflict",
            "network",
            "configuration",
            "busy",
            "private.example",
        ] {
            assert!(phase(code).1);
        }
        assert!(!phase("private.example").0.contains("private.example"));
    }
}
