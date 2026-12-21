#![forbid(unsafe_code)]

include!("../../../../transport/tls_provider.rs");

use fly_tor::SharedTor;
use rustls::{pki_types::ServerName, ClientConfig, RootCertStore};
use serde_json::{json, Value};
use std::{
    error::Error,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_rustls::TlsConnector;
use tokio_util::compat::FuturesAsyncReadCompatExt;

type Failure = Box<dyn Error>;
type Outcome<T> = Result<T, Failure>;
const ONION: &str = "orkoowht3omiom3pvfmsehmiqml5z6nmpo5htj66eozc7lpoomtzfhad.onion";
const PUBLIC: &str = "orkoswap.io";
const MAX_HEADERS: usize = 32 * 1024;
const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_WIRE: u64 = 2_301_952;
const CONNECTION_WAIT: Duration = Duration::from_secs(25);
const REQUEST_WAIT: Duration = Duration::from_secs(40);
const INTERVAL: Duration = Duration::from_millis(700);
const MARKETS_LIMIT: usize = 8;

#[derive(Clone, Copy)]
enum Route {
    Onion,
    Exit,
}

impl Route {
    fn fields(self) -> (&'static str, &'static str, u16) {
        match self {
            Self::Onion => ("onion", ONION, 80),
            Self::Exit => ("exit", PUBLIC, 443),
        }
    }
}

struct Probe {
    output: PathBuf,
    journal: File,
    tls: TlsConnector,
}

impl Probe {
    async fn get(
        &mut self,
        tor: &SharedTor,
        route: Route,
        path: &str,
        label: &str,
    ) -> Outcome<bool> {
        let (name, host, port) = route.fields();
        let began = Instant::now();
        let started = unix_time()?;
        let attempt = tokio::time::timeout(REQUEST_WAIT, async {
            let stream = tor
                .connect_domain(host, port, CONNECTION_WAIT)
                .await?
                .compat();
            match route {
                Route::Onion => request(stream, host, path).await,
                Route::Exit => {
                    let tls = self
                        .tls
                        .connect(ServerName::try_from(host)?, stream)
                        .await?;
                    request(tls, host, path).await
                }
            }
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "request deadline"))
        .and_then(|answer| answer.map_err(|why| io::Error::other(why.to_string())));
        let elapsed = began.elapsed().as_millis();
        let mut event = json!({
            "route": name, "host": host, "port": port, "method": "GET",
            "path": path, "started_unix": started, "elapsed_ms": elapsed
        });
        let stop = match attempt {
            Ok((code, headers, body)) => {
                event["http_status"] = json!(code);
                event["headers"] = json!(headers);
                event["body_bytes"] = json!(body.len());
                let is_json = serde_json::from_slice::<Value>(&body).is_ok();
                event["json"] = json!(is_json);
                if is_json
                    && (200..300).contains(&code)
                    && !matches!(label, "home" | "developer" | "developer-asset")
                {
                    let file = format!("{name}-{label}.json");
                    let mut output = new_file(&self.output.join(&file))?;
                    output.write_all(&body)?;
                    event["raw_json"] = json!(file);
                } else if label == "home" || label == "developer" {
                    event["links"] = json!(developer_links(&body));
                    event["document_mentions"] = json!(document_mentions(&body));
                    event["developers_section"] = developer_section(&body);
                    event["mentions_pinned_onion"] =
                        json!(String::from_utf8_lossy(&body).contains(ONION));
                } else if label == "developer-asset" && code == 200 {
                    event["developer_asset"] = developer_asset(&body);
                }
                code == 429
            }
            Err(failure) => {
                event["error"] = json!(failure.to_string());
                false
            }
        };
        self.record(&event)?;
        tokio::time::sleep(INTERVAL).await;
        Ok(!stop)
    }

    fn record(&mut self, event: &Value) -> Outcome<()> {
        writeln!(self.journal, "{event}")?;
        self.journal.flush()?;
        println!("{event}");
        Ok(())
    }
}

async fn request(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    host: &str,
    path: &str,
) -> Outcome<(u16, std::collections::BTreeMap<String, String>, Vec<u8>)> {
    let query = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json, text/html;q=0.8\r\nAccept-Encoding: identity\r\nUser-Agent: GrinSight-public-api-research/0.1\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(query.as_bytes()).await?;
    stream.flush().await?;
    let mut raw = Vec::new();
    let read = stream.take(MAX_WIRE + 1).read_to_end(&mut raw).await;
    if raw.len() as u64 > MAX_WIRE {
        return Err("HTTP wire size limit".into());
    }
    if let Err(error) = &read {
        if error.kind() != io::ErrorKind::UnexpectedEof {
            return Err(error.to_string().into());
        }
    }
    decode(&raw, read.is_ok())
}

fn decode(
    raw: &[u8],
    clean_eof: bool,
) -> Outcome<(u16, std::collections::BTreeMap<String, String>, Vec<u8>)> {
    let mut buffer = [httparse::EMPTY_HEADER; 96];
    let mut message = httparse::Response::new(&mut buffer);
    let parsed = message.parse(
        raw.get(..raw.len().min(MAX_HEADERS))
            .ok_or("header boundary")?,
    )?;
    let header_size = match parsed {
        httparse::Status::Complete(size) => size,
        httparse::Status::Partial => return Err("missing or oversized HTTP headers".into()),
    };
    let code = message.code.ok_or("missing HTTP status")?;
    let mut headers = std::collections::BTreeMap::new();
    for header in message.headers {
        let name = header.name.to_ascii_lowercase();
        if name == "location" {
            let text = std::str::from_utf8(header.value)?;
            let endpoint = text.split(['?', '#']).next().unwrap_or_default().trim();
            if endpoint.len() <= 160
                && !endpoint.contains(|ch: char| ch.is_control() || ch == '@')
                && (endpoint.starts_with('/') && !endpoint.starts_with("//")
                    || endpoint.starts_with(&format!("https://{PUBLIC}/"))
                    || endpoint.starts_with(&format!("http://{ONION}/"))
                    || endpoint.starts_with(&format!("https://{ONION}/")))
            {
                headers.insert(name, endpoint.to_owned());
            }
            continue;
        }
        if matches!(
            name.as_str(),
            "content-type"
                | "content-encoding"
                | "content-length"
                | "transfer-encoding"
                | "date"
                | "retry-after"
                | "ratelimit"
                | "ratelimit-policy"
        ) || name.starts_with("ratelimit-")
            || name.starts_with("x-ratelimit-")
            || name.starts_with("rate-limit-")
            || name.starts_with("x-rate-limit-")
        {
            let value = std::str::from_utf8(header.value)?.trim();
            if value.len() > 500 || value.contains(|ch: char| ch.is_control()) {
                return Err("invalid response header value".into());
            }
            if headers.insert(name, value.to_owned()).is_some() {
                return Err("ambiguous response headers".into());
            }
        }
    }
    if headers
        .get("content-encoding")
        .is_some_and(|form| form != "identity")
    {
        return Err("unexpected HTTP content encoding".into());
    }
    let rest = raw.get(header_size..).ok_or("body boundary")?;
    let body = match headers.get("transfer-encoding").map(String::as_str) {
        Some("chunked") if !headers.contains_key("content-length") => chunks(rest)?,
        Some(_) => return Err("unsupported or ambiguous HTTP transfer encoding".into()),
        None => {
            if let Some(length) = headers.get("content-length") {
                if length.parse::<usize>()? != rest.len() {
                    return Err("incomplete HTTP body".into());
                }
            } else if !clean_eof {
                return Err("HTTP body completeness is unknown".into());
            }
            if rest.len() > MAX_BODY {
                return Err("HTTP body size limit".into());
            }
            rest.to_vec()
        }
    };
    Ok((code, headers, body))
}

fn chunks(mut raw: &[u8]) -> Outcome<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line = raw
            .windows(2)
            .take(128)
            .position(|bytes| bytes == b"\r\n")
            .ok_or("invalid chunk line")?;
        let text = std::str::from_utf8(raw.get(..line).ok_or("chunk line")?)?;
        let size = usize::from_str_radix(text.split(';').next().ok_or("chunk size")?, 16)?;
        raw = raw.get(line + 2..).ok_or("chunk boundary")?;
        if size == 0 {
            if raw == b"\r\n" || (raw.len() <= MAX_HEADERS && raw.ends_with(b"\r\n\r\n")) {
                return Ok(body);
            }
            return Err("incomplete chunk trailer".into());
        }
        if size > MAX_BODY - body.len() {
            return Err("HTTP body size limit".into());
        }
        body.extend_from_slice(raw.get(..size).ok_or("short chunk")?);
        raw = raw
            .get(size..)
            .and_then(|bytes| bytes.strip_prefix(b"\r\n"))
            .ok_or("missing chunk terminator")?;
    }
}

const DOC_PATHS: [&str; 8] = [
    "/developer",
    "/developers",
    "/developer-api",
    "/docs",
    "/docs/api",
    "/api-docs",
    "/help",
    "/api",
];

fn developer_links(body: &[u8]) -> Vec<String> {
    let page = String::from_utf8_lossy(body);
    let mut paths = std::collections::BTreeSet::new();
    for (position, found) in page.match_indices("href=") {
        let Some(href) = page.get(position + found.len()..) else {
            continue;
        };
        let Some(quote @ ('\"' | '\'')) = href.chars().next() else {
            continue;
        };
        let Some(link) = href
            .get(1..)
            .and_then(|rest| rest.split_once(quote))
            .map(|(link, _)| link)
        else {
            continue;
        };
        let known = [
            format!("https://{PUBLIC}"),
            format!("http://{ONION}"),
            format!("https://{ONION}"),
        ];
        let local = known
            .iter()
            .find_map(|origin| link.strip_prefix(origin))
            .unwrap_or(link);
        let local = local.split('?').next().unwrap_or_default();
        let lower = local.to_ascii_lowercase();
        if local.len() <= 96
            && (local.starts_with('/') || local.starts_with('#'))
            && !local.starts_with("//")
            && !local.contains("..")
            && local.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-' | b'#')
            })
            && (lower.contains("api") || lower.contains("develop") || DOC_PATHS.contains(&local))
        {
            paths.insert(local.to_owned());
            if paths.len() == 16 {
                break;
            }
        }
    }
    paths.into_iter().collect()
}

fn document_mentions(body: &[u8]) -> Vec<&'static str> {
    let page = String::from_utf8_lossy(body).to_ascii_lowercase();
    [
        "developer api",
        "/api/markets",
        "/markets",
        "/book",
        "/depth",
        "/trades",
        "/status",
        "/fees",
        "/reserves/data",
        "tick size",
        "price scale",
        "quantity scale",
        "rate limit",
        "price_decimals",
        "quantity_decimals",
        "price_tick",
        "qty_step",
        "step size",
    ]
    .into_iter()
    .filter(|text| page.contains(text))
    .collect()
}

fn developer_section(body: &[u8]) -> Value {
    let page = String::from_utf8_lossy(body);
    let lower = page.to_ascii_lowercase();
    let anchor = ["id=\"developers\"", "id='developers'"]
        .into_iter()
        .find_map(|marker| lower.find(marker));
    let section = anchor
        .and_then(|at| page.as_bytes().get(at..))
        .map(|tail| {
            let tail = &tail[..tail.len().min(32 * 1024)];
            let end = tail.windows(10).position(|bytes| bytes == b"</section>");
            &tail[..end.unwrap_or(tail.len())]
        })
        .unwrap_or_default();
    let mut script_paths = std::collections::BTreeSet::new();
    for tag in page.split("<script").skip(1).take(16) {
        let Some((head, _)) = tag.split_once('>') else {
            continue;
        };
        let Some((_, attribute)) = head.split_once("src=") else {
            continue;
        };
        let Some(quote @ ('\"' | '\'')) = attribute.chars().next() else {
            continue;
        };
        let Some((path, _)) = attribute.get(1..).and_then(|tail| tail.split_once(quote)) else {
            continue;
        };
        let path = path.split('?').next().unwrap_or_default();
        if path.starts_with('/')
            && !path.starts_with("//")
            && path.to_ascii_lowercase().ends_with(".js")
            && path.len() <= 96
            && !path.contains("..")
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
        {
            script_paths.insert(path);
        }
    }
    json!({
        "anchor_in_html": anchor.is_some(),
        "mentions_after_anchor": document_mentions(section),
        "same_origin_script_paths": script_paths
    })
}

fn developer_asset(body: &[u8]) -> Value {
    let page = String::from_utf8_lossy(body);
    let lower = page.to_ascii_lowercase();
    let paths: std::collections::BTreeSet<_> = page
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-')))
        .filter(|path| {
            path.starts_with('/')
                && !path.starts_with("//")
                && !path.contains("..")
                && path.len() <= 96
                && path.to_ascii_lowercase().contains("developer")
        })
        .take(16)
        .collect();
    let mut named_section = std::collections::BTreeSet::new();
    for (at, _) in lower.match_indices("developer api").take(8) {
        let from = at.saturating_sub(1024);
        let to = at.saturating_add(12 * 1024).min(page.len());
        if let Some(block) = page.as_bytes().get(from..to) {
            named_section.extend(document_mentions(block));
        }
    }
    let exact_patterns = [
        "get /markets",
        "/markets/{market}/book",
        "/markets/{market}/depth",
        "/markets/{market}/trades",
        "/markets/{name}/book",
        "/markets/{name}/depth",
        "/markets/{name}/trades",
        "get /status",
        "get /fees",
        "get /reserves/data",
        "decimal places",
        "9 decimals",
        "8 decimals",
        "6 decimals",
        "price precision",
        "quantity precision",
        "rate limit",
        "100 requests",
        "requests per minute",
    ];
    let patterns: Vec<_> = exact_patterns
        .into_iter()
        .filter(|marker| lower.contains(marker))
        .collect();
    json!({
        "developer_links_as_text": paths,
        "developer_heading_matches": lower.matches("developer api").count(),
        "terms_near_developer_heading": named_section,
        "api_patterns_in_static_asset": patterns
    })
}

fn new_file(path: &Path) -> io::Result<File> {
    OpenOptions::new().create_new(true).write(true).open(path)
}

fn unix_time() -> Outcome<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn market_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn requests(mode: &str, extra: &[String]) -> Outcome<Vec<(String, String)>> {
    if mode == "developer-asset" && extra.is_empty() {
        // Explicitly advertised by the pinned site's Developer API homepage.
        return Ok(vec![("/app.js".to_owned(), "developer-asset".to_owned())]);
    }
    if mode == "home" && extra.is_empty() {
        return Ok(vec![("/".to_owned(), "home".to_owned())]);
    }
    if mode == "discover" && extra.is_empty() {
        return Ok(vec![
            ("/".to_owned(), "home".to_owned()),
            ("/markets".to_owned(), "markets".to_owned()),
        ]);
    }
    if mode == "docs" {
        if let [path] = extra {
            if DOC_PATHS.contains(&path.as_str()) {
                return Ok(vec![(path.clone(), "developer".to_owned())]);
            }
        }
        return Err("expected an allowlisted, manually verified Developer API path".into());
    }
    let prefix = match mode {
        "root" => "",
        "api" => "/api",
        _ => return Err("expected discover, home, docs, developer-asset, root or api".into()),
    };
    if extra.len() > MARKETS_LIMIT || !extra.iter().all(|id| market_id(id)) {
        return Err("invalid market identifier or too many markets".into());
    }
    let mut paths = vec![
        (format!("{prefix}/markets"), "markets".into()),
        (format!("{prefix}/depth"), "depth".into()),
        (format!("{prefix}/trades"), "trades".into()),
        (format!("{prefix}/status"), "status".into()),
        (format!("{prefix}/fees"), "fees".into()),
        (format!("{prefix}/reserves/data"), "reserves".into()),
    ];
    for market in extra {
        let market = market.as_str();
        for endpoint in ["book", "depth", "trades"] {
            paths.push((
                format!("{prefix}/markets/{market}/{endpoint}"),
                format!("{endpoint}-{market}"),
            ));
        }
    }
    Ok(paths)
}

#[tokio::main]
async fn main() -> Outcome<()> {
    let mut args = std::env::args().skip(1);
    let state = PathBuf::from(args.next().ok_or("missing dedicated state directory")?);
    let output = PathBuf::from(args.next().ok_or("missing output directory")?);
    let mode = args.next().ok_or("missing request mode")?;
    let queries = requests(&mode, &args.collect::<Vec<_>>())?;
    if fs::canonicalize(&state)? == fs::canonicalize(&output)? {
        return Err("state directory and output directory must differ".into());
    }
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut config =
        ClientConfig::builder_with_provider(Arc::new(tls_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let mut probe = Probe {
        journal: new_file(&output.join("requests.jsonl"))?,
        output,
        tls: TlsConnector::from(Arc::new(config)),
    };
    let start = Instant::now();
    let tor = SharedTor::bootstrap(&state, Duration::from_secs(120)).await;
    probe.record(&json!({"stage":"bootstrap","elapsed_ms":start.elapsed().as_millis(),"ok":tor.is_ok(),"unix":unix_time()?}))?;
    let tor = tor?;
    let routes: &[Route] = if mode == "developer-asset" {
        &[Route::Exit]
    } else {
        &[Route::Onion, Route::Exit]
    };
    for &route in routes {
        for (path, label) in &queries {
            if !probe.get(&tor, route, path, label).await? {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_paths_and_safe_market_ids() -> Outcome<()> {
        let paths = requests("api", &["GRIN-BTC".into()])?;
        assert!(paths
            .iter()
            .any(|(path, _)| path == "/api/markets/GRIN-BTC/trades"));
        for input in [
            "../orders",
            "GRIN?limit=5",
            "GRIN%2f",
            "http://grin",
            "GRIN\r\n",
        ] {
            assert!(requests("root", &[input.into()]).is_err());
        }
        assert!(requests("docs", &["/orders".into()]).is_err());
        Ok(())
    }

    #[test]
    fn bounded_decoder_reads_chunked_and_rejects_incomplete_data() -> Outcome<()> {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nSet-Cookie: unused\r\n\r\n2\r\n{}\r\n0\r\n\r\n";
        let (code, headers, body) = decode(raw, false)?;
        assert_eq!(code, 200);
        assert_eq!(body, b"{}");
        assert!(!headers.contains_key("set-cookie"));
        assert!(decode(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{", false).is_err());
        Ok(())
    }

    #[test]
    fn only_sanitized_same_origin_document_links_are_recorded() {
        let page = br#"<a href="/help/developer-api.html?a=discard">Developer API</a><a href="https://elsewhere.example/developer">Elsewhere</a><a href="//elsewhere/developer">Elsewhere</a>"#;
        assert_eq!(developer_links(page), ["/help/developer-api.html"]);
    }
}
