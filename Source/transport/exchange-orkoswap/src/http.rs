#[cfg(feature = "native-tor")]
include!("../../tls_provider.rs");

#[cfg(feature = "native-tor")]
use fly_paycore_exchange_pipe::DIRECT_HOST;
use fly_paycore_exchange_pipe::{order_id, simple_id, Amount, LimitOrder, Secret, Side, ONION};
use serde::{Deserialize, Serialize};
#[cfg(any(feature = "native-tor", test))]
use std::time::Duration;
use std::time::SystemTime;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(feature = "native-tor")]
use tokio_util::compat::FuturesAsyncReadCompatExt;
use zeroize::Zeroizing;

#[cfg(feature = "native-tor")]
const CONNECTION_BUDGET: Duration = Duration::from_secs(12);
#[cfg(feature = "native-tor")]
const HTTP_BUDGET: Duration = Duration::from_secs(20);
const MAX_HEADERS: usize = 32 * 1024;
const MAX_BODY: usize = 512 * 1024;
const MAX_WIRE: u64 = 600 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Unavailable,
    /// The connection for an account call was never made: no stream, so not
    /// one byte of the request can have left. A loss after that is `Unavailable`.
    NotSent,
    InvalidResponse,
    InvalidCredentials,
    SessionExpired,
    Unsupported,
    OutcomeUnknown,
    RateLimited(Option<u64>),
    /// The exchange answered with a plain refusal: an order call, a deposit
    /// or the start of a withdrawal.
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Markets,
    Status,
    Fees,
    Reserves,
    Depth(String),
    Trades(String),
}

impl Endpoint {
    fn path(&self) -> Option<String> {
        Some(match self {
            Self::Markets => "/markets".into(),
            Self::Status => "/status".into(),
            Self::Fees => "/fees".into(),
            Self::Reserves => "/reserves/data".into(),
            Self::Depth(market) if simple_id(market) => format!("/markets/{market}/depth"),
            Self::Trades(market) if simple_id(market) => format!("/markets/{market}/trades"),
            _ => return None,
        })
    }
}

pub struct Reply {
    pub date: Option<u64>,
    pub body: Zeroizing<Vec<u8>>,
}

pub enum AccountCall<'a> {
    Login {
        username: &'a Secret,
        password: &'a Secret,
        totp: &'a Secret,
    },
    Balances {
        token: &'a Secret,
    },
    DepositAddress {
        token: &'a Secret,
        asset: &'a str,
        network: &'a str,
    },
    Logout {
        token: &'a Secret,
    },
    Deposit {
        token: &'a Secret,
        slatepack: &'a Secret,
    },
    WithdrawStart {
        token: &'a Secret,
        amount: Amount,
        totp: &'a Secret,
    },
    WithdrawFinish {
        token: &'a Secret,
        finish_key: &'a Secret,
        slatepack: &'a Secret,
    },
    TorWithdrawal {
        token: &'a Secret,
        amount: Amount,
        receive: Amount,
        address: &'a str,
        totp: &'a Secret,
    },
    Withdrawals {
        token: &'a Secret,
    },
    WithdrawCancel {
        token: &'a Secret,
    },
    PlaceOrder {
        token: &'a Secret,
        order: &'a LimitOrder,
    },
    Orders {
        token: &'a Secret,
    },
    CancelOrder {
        token: &'a Secret,
        id: &'a str,
    },
    MyTrades {
        token: &'a Secret,
    },
}

/// Typed endpoint source. Tests can use an isolated fake server.
pub trait Api {
    fn fetch(
        &mut self,
        endpoint: Endpoint,
    ) -> impl std::future::Future<Output = Result<Reply, Failure>>;

    fn account(
        &mut self,
        _call: AccountCall<'_>,
    ) -> impl std::future::Future<Output = Result<Reply, Failure>> {
        std::future::ready(Err(Failure::Unsupported))
    }
}

#[cfg(feature = "native-tor")]
pub struct TorApi(fly_tor::SharedTor);

#[cfg(feature = "native-tor")]
impl TorApi {
    pub fn new(tor: fly_tor::SharedTor) -> Self {
        Self(tor)
    }
}

#[cfg(feature = "native-tor")]
impl Api for TorApi {
    async fn fetch(&mut self, endpoint: Endpoint) -> Result<Reply, Failure> {
        tokio::time::timeout(HTTP_BUDGET, async {
            let stream = self
                .0
                .connect_domain(ONION, 80, CONNECTION_BUDGET)
                .await
                .map_err(|_| Failure::Unavailable)?;
            request(stream.compat(), endpoint).await
        })
        .await
        .map_err(|_| Failure::Unavailable)?
    }

    async fn account(&mut self, call: AccountCall<'_>) -> Result<Reply, Failure> {
        let connect = async {
            self.0
                .connect_domain(ONION, 80, CONNECTION_BUDGET)
                .await
                .map(|stream| stream.compat())
        };
        account_over(HTTP_BUDGET, ONION, connect, call).await
    }
}

/// The exchange under its public name over TLS, for a wallet that works
/// without Tor. The name is built in; certificates are checked against the
/// bundled web roots.
#[cfg(feature = "native-tor")]
pub struct DirectApi(tokio_rustls::TlsConnector);

#[cfg(feature = "native-tor")]
impl DirectApi {
    pub fn new() -> Result<Self, Failure> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = std::sync::Arc::new(tls_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| Failure::Unavailable)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self(tokio_rustls::TlsConnector::from(std::sync::Arc::new(
            config,
        ))))
    }

    async fn stream(
        &self,
    ) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, Failure> {
        let name = rustls::pki_types::ServerName::try_from(DIRECT_HOST)
            .map_err(|_| Failure::Unavailable)?;
        tokio::time::timeout(CONNECTION_BUDGET, async {
            #[allow(clippy::disallowed_methods, reason = "the direct way the owner chose, to the exchange alone")]
            let plain = tokio::net::TcpStream::connect((DIRECT_HOST, 443))
                .await
                .map_err(|_| Failure::Unavailable)?;
            self.0
                .connect(name, plain)
                .await
                .map_err(|_| Failure::Unavailable)
        })
        .await
        .map_err(|_| Failure::Unavailable)?
    }
}

#[cfg(feature = "native-tor")]
impl Api for DirectApi {
    async fn fetch(&mut self, endpoint: Endpoint) -> Result<Reply, Failure> {
        tokio::time::timeout(HTTP_BUDGET, async {
            request_to(self.stream().await?, DIRECT_HOST, endpoint).await
        })
        .await
        .map_err(|_| Failure::Unavailable)?
    }

    async fn account(&mut self, call: AccountCall<'_>) -> Result<Reply, Failure> {
        account_over(HTTP_BUDGET, DIRECT_HOST, self.stream(), call).await
    }
}

/// One account call over a connection of its own. Only a failed `connect` is
/// `NotSent`; the overall time running out says nothing about what had left.
#[cfg(any(feature = "native-tor", test))]
pub(crate) async fn account_over<S: AsyncRead + AsyncWrite + Unpin, E>(
    budget: Duration,
    host: &'static str,
    connect: impl std::future::Future<Output = Result<S, E>>,
    call: AccountCall<'_>,
) -> Result<Reply, Failure> {
    tokio::time::timeout(budget, async {
        let stream = connect.await.map_err(|_| Failure::NotSent)?;
        account_request_to(stream, host, call).await
    })
    .await
    .map_err(|_| Failure::Unavailable)?
}

#[derive(Serialize)]
struct Credentials<'a> {
    username: &'a str,
    password: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    totp: &'a str,
}

pub(crate) fn valid_token(token: &Secret) -> bool {
    let text = token.expose();
    (1..=1024).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic())
}

/// Constructs the authenticated wire form over a stream already on the pinned route.
pub async fn account_request(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    call: AccountCall<'_>,
) -> Result<Reply, Failure> {
    account_request_to(stream, ONION, call).await
}

/// The same call under the given built-in name of the exchange.
pub async fn account_request_to(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    host: &'static str,
    call: AccountCall<'_>,
) -> Result<Reply, Failure> {
    match call {
        AccountCall::Login {
            username,
            password,
            totp,
        } => {
            let config = Credentials {
                username: username.expose(),
                password: password.expose(),
                totp: totp.expose(),
            };
            let mut body = Zeroizing::new(Vec::new());
            serde_json::to_writer(&mut *body, &config).map_err(|_| Failure::InvalidResponse)?;
            request_wire(stream, host, "POST", "/login", None, Some(&body), false).await
        }
        AccountCall::Balances { token } => {
            request_wire(stream, host, "GET", "/balances", Some(token), None, false).await
        }
        AccountCall::DepositAddress { token, asset, network } => {
            if !fly_paycore_exchange_pipe::deposit_target(asset, network) {
                return Err(Failure::Unsupported);
            }
            let path = if network.is_empty() {
                format!("/deposit-address/{asset}")
            } else {
                format!("/deposit-address/{asset}?network={network}")
            };
            request_wire(stream, host, "GET", &path, Some(token), None, false).await
        }
        AccountCall::Logout { token } => {
            request_wire(stream, host, "POST", "/logout", Some(token), None, false).await
        }
        AccountCall::PlaceOrder { token, order } => {
            let mut body = Zeroizing::new(Vec::new());
            let payload = NewOrder {
                market: &order.market,
                side: order.side,
                price: order.price,
                qty: order.qty,
            };
            serde_json::to_writer(&mut *body, &payload).map_err(|_| Failure::InvalidResponse)?;
            request_wire(stream, host, "POST", "/orders", Some(token), Some(&body), true).await
        }
        AccountCall::Orders { token } => {
            request_wire(stream, host, "GET", "/orders", Some(token), None, false).await
        }
        AccountCall::CancelOrder { token, id } => {
            if !order_id(id) {
                return Err(Failure::InvalidCredentials);
            }
            let path = format!("/orders/{id}");
            request_wire(stream, host, "DELETE", &path, Some(token), None, true).await
        }
        AccountCall::MyTrades { token } => {
            request_wire(stream, host, "GET", "/trades/mine", Some(token), None, false).await
        }
        AccountCall::Deposit { token, slatepack } => {
            // no Slatepack comes back with a refusal, so nothing can be finalized
            post(stream, host, "/grin/deposit", token, &Slatepack { slatepack }, true).await
        }
        AccountCall::WithdrawStart {
            token,
            amount,
            totp,
        } => {
            post(
                stream,
                host,
                "/grin/withdraw/start",
                token,
                &Withdrawal { amount, totp },
                // no offer comes back with a refusal, so nothing can be signed
                true,
            )
            .await
        }
        AccountCall::WithdrawFinish {
            token,
            finish_key,
            slatepack,
        } => {
            post(
                stream,
                host,
                "/grin/withdraw/finish",
                token,
                &WithdrawalReply {
                    finish_key,
                    slatepack,
                },
                // the signed Slatepack has been handed over: a refusal read
                // here does not prove what the exchange did with it
                false,
            )
            .await
        }
        AccountCall::TorWithdrawal { token, amount, receive, address, totp } => {
            // a plain refusal means that no withdrawal was made
            post(stream, host, "/withdrawals", token, &TorWithdrawal { asset: "GRIN", amount, receive, address, totp }, true).await
        }
        AccountCall::Withdrawals { token } => {
            request_wire(stream, host, "GET", "/withdrawals", Some(token), None, false).await
        }
        AccountCall::WithdrawCancel { token } => {
            post(stream, host, "/grin/withdraw/cancel", token, &Empty {}, false).await
        }
    }
}

#[derive(Serialize)]
struct Slatepack<'a> {
    slatepack: &'a Secret,
}

#[derive(Serialize)]
struct Withdrawal<'a> {
    amount: Amount,
    totp: &'a Secret,
}

#[derive(Serialize)]
struct TorWithdrawal<'a> {
    asset: &'static str,
    amount: Amount,
    receive: Amount,
    address: &'a str,
    totp: &'a Secret,
}

#[derive(Serialize)]
struct WithdrawalReply<'a> {
    slatepack: &'a Secret,
    finish_key: &'a Secret,
}

#[derive(Serialize)]
struct Empty {}

#[derive(Serialize)]
struct NewOrder<'a> {
    market: &'a str,
    side: Side,
    price: Amount,
    qty: Amount,
}

async fn post(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    host: &'static str,
    path: &str,
    token: &Secret,
    payload: &impl Serialize,
    refusals: bool,
) -> Result<Reply, Failure> {
    let mut body = Zeroizing::new(Vec::new());
    serde_json::to_writer(&mut *body, payload).map_err(|_| Failure::InvalidResponse)?;
    request_wire(stream, host, "POST", path, Some(token), Some(&body), refusals).await
}

/// Uses an already connected stream. In production only TorApi and
/// DirectApi connect, each to its built-in name.
pub async fn request(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    endpoint: Endpoint,
) -> Result<Reply, Failure> {
    request_to(stream, ONION, endpoint).await
}

/// The same public read under the given built-in name of the exchange.
pub async fn request_to(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    host: &'static str,
    endpoint: Endpoint,
) -> Result<Reply, Failure> {
    let path = endpoint.path().ok_or(Failure::InvalidResponse)?;
    request_wire(stream, host, "GET", &path, None, None, false).await
}

/// `refusals`: the call tells a plain refusal of the exchange apart from an
/// answer that cannot be read. Only for calls where a refusal leaves nothing
/// in doubt.
async fn request_wire(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    host: &'static str,
    method: &'static str,
    path: &str,
    bearer: Option<&Secret>,
    body: Option<&[u8]>,
    refusals: bool,
) -> Result<Reply, Failure> {
    let mut header = Zeroizing::new(format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\n\
         Accept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n"
    ));
    if let Some(token) = bearer {
        if !valid_token(token) {
            return Err(Failure::InvalidCredentials);
        }
        header.push_str("Authorization: Bearer ");
        header.push_str(token.expose());
        header.push_str("\r\n");
    }
    if let Some(body) = body {
        header.push_str("Content-Type: application/json\r\nContent-Length: ");
        header.push_str(&body.len().to_string());
        header.push_str("\r\n");
    } else if method == "POST" {
        header.push_str("Content-Length: 0\r\n");
    }
    header.push_str("\r\n");
    stream
        .write_all(header.as_bytes())
        .await
        .map_err(|_| Failure::Unavailable)?;
    if let Some(body) = body {
        stream
            .write_all(body)
            .await
            .map_err(|_| Failure::Unavailable)?;
    }
    stream.flush().await.map_err(|_| Failure::Unavailable)?;
    let mut bytes = Zeroizing::new(Vec::new());
    let read = stream
        .take(MAX_WIRE.saturating_add(1))
        .read_to_end(&mut bytes)
        .await;
    let wire_size = u64::try_from(bytes.len()).map_err(|_| Failure::InvalidResponse)?;
    if wire_size > MAX_WIRE {
        return Err(Failure::InvalidResponse);
    }
    if let Err(error) = &read {
        if error.kind() != std::io::ErrorKind::UnexpectedEof {
            return Err(Failure::Unavailable);
        }
    }
    decode_response(
        &bytes,
        read.is_ok(),
        SystemTime::now(),
        bearer.is_some(),
        refusals,
    )
}

fn header<'a>(headers: &'a [httparse::Header<'a>], name: &str) -> Result<Option<&'a str>, Failure> {
    let mut values = headers
        .iter()
        .filter(|field| field.name.eq_ignore_ascii_case(name));
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some(field), None) if field.value.len() <= 1024 => std::str::from_utf8(field.value)
            .map(|value| Some(value.trim()))
            .map_err(|_| Failure::InvalidResponse),
        _ => Err(Failure::InvalidResponse),
    }
}

#[cfg(test)]
pub(crate) fn decode(raw: &[u8], clean_eof: bool, now: SystemTime) -> Result<Reply, Failure> {
    decode_response(raw, clean_eof, now, false, false)
}

#[derive(Deserialize)]
struct Unauthorized {
    error: String,
}

fn decode_response(
    raw: &[u8],
    clean_eof: bool,
    now: SystemTime,
    authenticated: bool,
    refusals: bool,
) -> Result<Reply, Failure> {
    let mut header_storage = [httparse::EMPTY_HEADER; 96];
    let mut response = httparse::Response::new(&mut header_storage);
    let header_bytes = raw
        .get(..raw.len().min(MAX_HEADERS))
        .ok_or(Failure::InvalidResponse)?;
    let offset = match response.parse(header_bytes) {
        Ok(httparse::Status::Complete(read)) => read,
        _ => return Err(Failure::InvalidResponse),
    };
    let code = response.code.ok_or(Failure::InvalidResponse)?;
    let body = raw.get(offset..).ok_or(Failure::InvalidResponse)?;
    match code {
        200 | 201 | 401 => (),
        204 if body.is_empty() => {
            return Ok(Reply {
                date: None,
                body: Zeroizing::new(Vec::new()),
            })
        }
        429 => {
            let seconds = header(response.headers, "retry-after")?.and_then(|value| {
                value.parse::<u64>().ok().or_else(|| {
                    let date = httpdate::parse_http_date(value).ok()?;
                    Some(date.duration_since(now).unwrap_or_default().as_secs())
                })
            });
            return Err(Failure::RateLimited(seconds));
        }
        500..=599 => return Err(Failure::Unavailable),
        400 | 403 | 404 | 409 | 422 if refusals => return Err(Failure::Rejected),
        _ => return Err(Failure::InvalidResponse),
    }
    let content_type =
        header(response.headers, "content-type")?.and_then(|value| value.split(';').next());
    if !content_type.is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
        || header(response.headers, "content-encoding")?
            .is_some_and(|value| !value.eq_ignore_ascii_case("identity"))
    {
        return Err(Failure::InvalidResponse);
    }
    let date = header(response.headers, "date")?
        .and_then(|text| httpdate::parse_http_date(text).ok())
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|span| span.as_secs());
    let length = header(response.headers, "content-length")?;
    let bytes = match header(response.headers, "transfer-encoding")? {
        Some(value) if value.eq_ignore_ascii_case("chunked") && length.is_none() => chunks(body)?,
        Some(_) => return Err(Failure::InvalidResponse),
        None => {
            if body.len() > MAX_BODY {
                return Err(Failure::InvalidResponse);
            }
            if let Some(length) = length {
                if length.parse::<usize>().ok() != Some(body.len()) {
                    return Err(Failure::InvalidResponse);
                }
            } else if !clean_eof {
                return Err(Failure::InvalidResponse);
            }
            Zeroizing::new(body.to_vec())
        }
    };
    if code == 401 {
        if authenticated
            && serde_json::from_slice::<Unauthorized>(&bytes)
                .is_ok_and(|value| value.error == "missing or invalid session")
        {
            return Err(Failure::SessionExpired);
        }
        return Err(Failure::InvalidCredentials);
    }
    Ok(Reply { date, body: bytes })
}

fn chunks(mut raw: &[u8]) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let mut body = Zeroizing::new(Vec::new());
    loop {
        let line = raw
            .windows(2)
            .take(128)
            .position(|bytes| bytes == b"\r\n")
            .ok_or(Failure::InvalidResponse)?;
        let text = std::str::from_utf8(raw.get(..line).ok_or(Failure::InvalidResponse)?)
            .map_err(|_| Failure::InvalidResponse)?;
        let count = text
            .split(';')
            .next()
            // RFC 9112 7.1: chunk-size = 1*HEXDIG; `from_str_radix` alone also takes a leading '+'
            .filter(|number| number.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|number| usize::from_str_radix(number, 16).ok())
            .ok_or(Failure::InvalidResponse)?;
        raw = raw
            .get(line.saturating_add(2)..)
            .ok_or(Failure::InvalidResponse)?;
        if count == 0 {
            return if raw == b"\r\n" {
                Ok(body)
            } else {
                Err(Failure::InvalidResponse)
            };
        }
        if count > MAX_BODY.saturating_sub(body.len()) {
            return Err(Failure::InvalidResponse);
        }
        body.extend_from_slice(raw.get(..count).ok_or(Failure::InvalidResponse)?);
        raw = raw
            .get(count..)
            .and_then(|tail| tail.strip_prefix(b"\r\n"))
            .ok_or(Failure::InvalidResponse)?;
    }
}
