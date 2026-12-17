//! One HTTP/1.x response per TLS connection. No arbitrary redirects,
//! decompression, unbounded reads or response text forwarded to the wallet.
use httparse::{Response, Status};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

const HEAD_LIMIT: u64 = 16 * 1024;

async fn headers<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Option<Vec<u8>> {
    let mut bounded = reader.take(HEAD_LIMIT);
    let mut head = Vec::new();
    loop {
        let n = bounded.read_until(b'\n', &mut head).await.ok()?;
        if n < 2 || !head.ends_with(b"\r\n") {
            return None;
        }
        if n == 2 {
            return Some(head);
        }
    }
}

async fn chunks<R: AsyncRead + Unpin>(reader: &mut BufReader<R>, limit: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut line = Vec::new();
    let mut crlf = [0; 2];
    for _ in 0..1024 {
        line.clear();
        (&mut *reader)
            .take(256)
            .read_until(b'\n', &mut line)
            .await
            .ok()?;
        if !line.first()?.is_ascii_hexdigit() || !line.ends_with(b"\r\n") {
            return None;
        }
        let Status::Complete((_, n)) = httparse::parse_chunk_size(&line).ok()? else {
            return None;
        };
        let start = out.len();
        let end = start.checked_add(usize::try_from(n).ok()?)?;
        if end > limit {
            return None;
        }
        out.resize(end, 0);
        reader.read_exact(out.get_mut(start..)?).await.ok()?;
        reader.read_exact(&mut crlf).await.ok()?;
        if crlf != *b"\r\n" {
            return None;
        }
        if n == 0 {
            return Some(out);
        }
    }
    None
}

#[derive(Debug, PartialEq)]
pub(super) enum Reply {
    Body(Vec<u8>),
    Cdn,
}

pub(super) async fn read<R: AsyncRead + Unpin>(
    stream: R,
    limit: usize,
    upload: bool,
    allowed_location: Option<&str>,
) -> Option<Reply> {
    let mut reader = BufReader::new(stream);
    let head = headers(&mut reader).await?;
    let mut fields = [httparse::EMPTY_HEADER; 64];
    let mut response = Response::new(&mut fields);
    if response.parse(&head).ok()? != Status::Complete(head.len()) {
        return None;
    }
    if !upload && matches!(response.code, Some(302 | 307)) {
        let allowed = allowed_location?;
        let mut locations = response
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("Location"));
        return (locations.next()?.value == allowed.as_bytes() && locations.next().is_none())
            .then_some(Reply::Cdn);
    }
    if !(response.code == Some(200) || (upload && response.code == Some(201))) {
        return None;
    }
    let mut size = None;
    let mut chunked = false;
    let mut typed = false;
    for field in response.headers.iter() {
        let value = std::str::from_utf8(field.value).ok()?.trim();
        if field.name.eq_ignore_ascii_case("Content-Length") {
            if size.is_some() || !value.bytes().all(|x| x.is_ascii_digit()) {
                return None;
            }
            size = Some(value.parse::<usize>().ok()?);
        } else if field.name.eq_ignore_ascii_case("Transfer-Encoding") {
            if chunked || !value.eq_ignore_ascii_case("chunked") {
                return None;
            }
            chunked = true;
        } else if field.name.eq_ignore_ascii_case("Content-Encoding") {
            if !value.eq_ignore_ascii_case("identity") {
                return None;
            }
        } else if field.name.eq_ignore_ascii_case("Content-Type") {
            let mime = value.split(';').next()?.trim();
            let required = if upload {
                "application/json"
            } else {
                "image/jpeg"
            };
            if typed || !mime.eq_ignore_ascii_case(required) {
                return None;
            }
            typed = true;
        }
    }
    if !typed {
        return None;
    }
    match (size, chunked) {
        (Some(n), false) if n <= limit => {
            let mut body = vec![0; n];
            reader.read_exact(&mut body).await.ok()?;
            Some(Reply::Body(body))
        }
        (None, true) => chunks(&mut reader, limit).await.map(Reply::Body),
        _ => None,
    }
}
