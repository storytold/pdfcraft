//! The cabinet's commit endpoint over plain HTTP, as the [`Cabinet`] the app plugs in.
//!
//! Increment 1.12 named the contract (`{fileId, bytes, sha256, version, expectedVersion}` in,
//! `committed {version, etag}` or `409` out) and left the transport to the app. This module is that
//! transport for the desktop shell: it turns one [`CommitRequest`] into a `POST` to the cabinet's
//! commit URL and reads the answer back, so a host can attach [`HostDriver`](crate::host::HostDriver)
//! with a publication target that is not a test double. The request body itself stays in
//! [`CommitRequest::callback`], the version/etag state in [`CabinetLink`](crate::CabinetLink): this
//! half only owns the socket, the status and the JSON envelope.
//!
//! The contract is HTTP/1.1 over a plain connection — the cabinet's own endpoint, as `INTEGRATION.md`
//! §6 describes it. TLS and the browser's `fetch` belong to `craft-cloud` and the page host; a
//! `https://` URL is refused here instead of being silently downgraded. The implementation uses
//! `std` only (house rule 26: no new dependency without a merged licence RFC), keeps no timer and
//! no state between commits, and never reads the response past a bound.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::commit::{Cabinet, CabinetError, CommitRequest, Committed};

/// How long the cabinet has to resolve, connect, take the request and answer it. Small enough that
/// a dead cabinet fails a publication tick rather than stalling the room's host loop.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// The largest answer the cabinet may send; a `409` or `committed` envelope is far below it.
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Where one commit goes: the authority and the path of the cabinet's endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Endpoint {
    host: String,
    port: u16,
    path: String,
}

impl Endpoint {
    /// Parse `http://host[:port]/path`. Credentials in the URL are refused: a token belongs in the
    /// environment or the constructor, never in a URL that a log can print.
    fn parse(url: &str) -> Result<Self, CabinetError> {
        let rest = url
            .strip_prefix("http://")
            .ok_or_else(|| CabinetError::Unavailable(format!("the cabinet URL `{url}` is not plain `http://`; TLS belongs to craft-cloud")))?;
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        if authority.is_empty() {
            return Err(CabinetError::Unavailable(format!("the cabinet URL `{url}` names no host")));
        }
        if authority.contains('@') {
            return Err(CabinetError::Unavailable("the cabinet URL carries credentials; pass a token to with_token instead".to_owned()));
        }
        let (host, port) = split_authority(authority)?;
        Ok(Self { host, port, path: if path.is_empty() { "/".to_owned() } else { path.to_owned() } })
    }

    /// The `Host` header: the port is named only when it is not HTTP's default.
    fn host_header(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == 80 { host } else { format!("{host}:{}", self.port) }
    }
}

/// Split `host[:port]`, with `[...]` for an IPv6 literal.
fn split_authority(authority: &str) -> Result<(String, u16), CabinetError> {
    if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, tail) =
            bracketed.split_once(']').ok_or_else(|| CabinetError::Unavailable(format!("the cabinet host `{authority}` is not closed")))?;
        let port = match tail.strip_prefix(':') {
            Some(port) => parse_port(port)?,
            None if tail.is_empty() => 80,
            None => return Err(CabinetError::Unavailable(format!("the cabinet host `{authority}` has an unexpected suffix"))),
        };
        return Ok((host.to_owned(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Ok((host.to_owned(), parse_port(port)?)),
        _ => Ok((authority.to_owned(), 80)),
    }
}

fn parse_port(text: &str) -> Result<u16, CabinetError> {
    text.parse::<u16>().map_err(|_| CabinetError::Unavailable(format!("the cabinet port `{text}` is not a number")))
}

/// The cabinet's commit endpoint, ready to hand a [`CabinetLink`](crate::CabinetLink).
///
/// One value is one endpoint; it keeps no connection and no version, so a link, a `SessionSave` or
/// a room's `Control` can own it exactly as they own any other [`Cabinet`]. A `Debug` shows the
/// endpoint and whether a token is set, never the token.
pub struct HttpCabinet {
    endpoint: Endpoint,
    token: Option<String>,
    timeout: Duration,
}

impl HttpCabinet {
    /// The endpoint a shell was configured with, e.g. `http://127.0.0.1:8080/cabinet/commit`.
    pub fn new(url: &str) -> Result<Self, CabinetError> {
        Ok(Self { endpoint: Endpoint::parse(url)?, token: None, timeout: DEFAULT_TIMEOUT })
    }

    /// The cabinet's bearer token, when its endpoint asks for one. The shell reads it from the
    /// environment; the adapter never logs it.
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// How long one commit may take, end to end. The publication queue turns a timeout into a
    /// retryable refusal, so this only bounds how long one attempt holds the caller.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Send one callback body and read the cabinet's answer.
    fn post(&self, body: &[u8]) -> Result<Answer, CabinetError> {
        let mut request = Vec::with_capacity(body.len() + 256);
        request.extend_from_slice(
            format!(
                "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                self.endpoint.path,
                self.endpoint.host_header(),
                body.len()
            )
            .as_bytes(),
        );
        if let Some(token) = &self.token {
            request.extend_from_slice(format!("Authorization: Bearer {token}\r\n").as_bytes());
        }
        request.extend_from_slice(b"\r\n");
        request.extend_from_slice(body);

        // One deadline for the whole attempt: per-operation socket timeouts would let a cabinet
        // that sends one byte at a time hold the caller for as long as it liked.
        let deadline = Instant::now() + self.timeout;
        let mut stream = self.connect(deadline)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(CabinetError::Unavailable("the cabinet did not answer before the commit deadline".to_owned()));
        }
        stream
            .set_read_timeout(Some(remaining))
            .and_then(|()| stream.set_write_timeout(Some(remaining)))
            .map_err(|error| CabinetError::Unavailable(format!("the cabinet's socket has no timeout: {error}")))?;
        stream.write_all(&request).map_err(|error| CabinetError::Unavailable(format!("the cabinet's endpoint took no request: {error}")))?;

        let mut response = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(CabinetError::Unavailable("the cabinet did not finish its answer before the commit deadline".to_owned()));
            }
            if let Err(error) = stream.set_read_timeout(Some(remaining)) {
                return Err(CabinetError::Unavailable(format!("the cabinet's socket has no timeout: {error}")));
            }
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    response.extend_from_slice(&chunk[..read]);
                    if response.len() > MAX_RESPONSE_BYTES {
                        return Err(CabinetError::Unavailable(format!("the cabinet's answer is over the {MAX_RESPONSE_BYTES}-byte bound")));
                    }
                }
                Err(error) if matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(CabinetError::Unavailable("the cabinet did not answer before the commit deadline".to_owned()));
                }
                Err(error) => return Err(CabinetError::Unavailable(format!("the cabinet's answer was cut off: {error}"))),
            }
        }
        parse_response(&response)
    }

    fn connect(&self, deadline: Instant) -> Result<TcpStream, CabinetError> {
        let addresses = (self.endpoint.host.as_str(), self.endpoint.port)
            .to_socket_addrs()
            .map_err(|error| CabinetError::Unavailable(format!("the cabinet's address does not resolve: {error}")))?;
        let mut last: Option<String> = None;
        for address in addresses {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match TcpStream::connect_timeout(&address, remaining) {
                Ok(stream) => return Ok(stream),
                Err(error) => last = Some(format!("{address}: {error}")),
            }
        }
        Err(CabinetError::Unavailable(format!(
            "the cabinet could not be reached: {}",
            last.unwrap_or_else(|| "the address resolved to nothing".to_owned())
        )))
    }
}

impl std::fmt::Debug for HttpCabinet {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpCabinet")
            .field("endpoint", &self.endpoint)
            .field("token", &self.token.as_ref().map(|_| "<set>"))
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Cabinet for HttpCabinet {
    fn commit(&mut self, request: &CommitRequest) -> Result<Committed, CabinetError> {
        let body = serde_json::to_vec(&request.callback())
            .map_err(|error| CabinetError::Unavailable(format!("the commit body cannot be written: {error}")))?;
        let answer = self.post(&body)?;
        match answer.status {
            200 | 201 => committed(&answer.body),
            409 => Err(stale(request, &answer.body)),
            status => Err(CabinetError::Unavailable(format!("the cabinet answered {status}: {}", snippet(&answer.body)))),
        }
    }
}

/// One HTTP answer, already de-framed.
struct Answer {
    status: u16,
    body: Vec<u8>,
}

/// Parse the status line, the headers and the body of one HTTP/1.1 answer. `Content-Length` and
/// chunked bodies are both understood; anything else is taken as the rest of the connection, which
/// is why the request asked for `Connection: close`.
fn parse_response(response: &[u8]) -> Result<Answer, CabinetError> {
    let split = find(response, b"\r\n\r\n").ok_or_else(|| CabinetError::Unavailable("the cabinet's answer has no header terminator".to_owned()))?;
    let head =
        std::str::from_utf8(&response[..split]).map_err(|_| CabinetError::Unavailable("the cabinet's header block is not UTF-8".to_owned()))?;
    let raw_body = &response[split + 4..];

    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| CabinetError::Unavailable("the cabinet's answer has no status line".to_owned()))?;
    let mut parts = status_line.split_whitespace();
    let protocol = parts.next().ok_or_else(|| CabinetError::Unavailable("the cabinet's status line is empty".to_owned()))?;
    if !protocol.starts_with("HTTP/") {
        return Err(CabinetError::Unavailable(format!("the cabinet's answer is not HTTP: `{status_line}`")));
    }
    let status = parts
        .next()
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| CabinetError::Unavailable(format!("the cabinet's status line has no code: `{status_line}`")))?;

    let mut length = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        match name.trim().to_ascii_lowercase().as_str() {
            "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => chunked = true,
            "content-length" => {
                length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| CabinetError::Unavailable(format!("the cabinet's Content-Length `{}` is not a number", value.trim())))?,
                );
            }
            _ => {}
        }
    }

    let body = if chunked {
        decode_chunked(raw_body)?
    } else if let Some(length) = length {
        raw_body
            .get(..length)
            .ok_or_else(|| {
                CabinetError::Unavailable(format!("the cabinet's answer is {} bytes, short of its Content-Length {length}", raw_body.len()))
            })?
            .to_vec()
    } else {
        raw_body.to_vec()
    };
    Ok(Answer { status, body })
}

/// Decode a chunked body. A malformed chunk is an unavailable cabinet, not a partial success.
pub(crate) fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, CabinetError> {
    let mut decoded = Vec::new();
    loop {
        let split = find(body, b"\r\n").ok_or_else(|| CabinetError::Unavailable("the cabinet's chunk line is not terminated".to_owned()))?;
        let line = std::str::from_utf8(&body[..split]).map_err(|_| CabinetError::Unavailable("the cabinet's chunk size is not UTF-8".to_owned()))?;
        let size = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size, 16)
            .map_err(|_| CabinetError::Unavailable(format!("the cabinet's chunk size `{size}` is not hexadecimal")))?;
        let remaining = &body[split + 2..];
        if size == 0 {
            return Ok(decoded);
        }
        // The chunk's own bytes plus its trailing CRLF; the addition is checked, so a body that
        // names `usize::MAX` is an unavailable cabinet rather than a panic or a wrapped slice.
        let span = size.checked_add(2).ok_or_else(|| CabinetError::Unavailable("the cabinet's chunk size overflows the address space".to_owned()))?;
        let data = remaining.get(..span).ok_or_else(|| CabinetError::Unavailable("the cabinet's chunk is shorter than its size".to_owned()))?;
        decoded.extend_from_slice(&data[..size]);
        // Advance past this chunk in the remaining body, not past the chunk we just took: the next
        // chunk and the terminating zero-size chunk live there.
        body = &remaining[span..];
    }
}

/// Read `committed {version, etag}`. An answer outside the contract is a retryable refusal: the
/// room's base is still unpublished and the queue keeps it.
fn committed(body: &[u8]) -> Result<Committed, CabinetError> {
    let value: Value =
        serde_json::from_slice(body).map_err(|error| CabinetError::Unavailable(format!("the cabinet's committed answer is not JSON: {error}")))?;
    let version = value
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| CabinetError::Unavailable("the cabinet's committed answer names no version".to_owned()))?;
    let etag = value
        .get("etag")
        .and_then(Value::as_str)
        .ok_or_else(|| CabinetError::Unavailable("the cabinet's committed answer names no etag".to_owned()))?;
    Ok(Committed { version, etag: etag.to_owned() })
}

/// Read the `409`: the copy the cabinet holds now, named by its etag or, failing that, its
/// version. The link keeps the expected tag, so the conflict carries both sides.
fn stale(request: &CommitRequest, body: &[u8]) -> CabinetError {
    let value: Option<Value> = serde_json::from_slice(body).ok();
    let actual = value
        .as_ref()
        .and_then(|value| value.get("etag"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| value.as_ref().and_then(|value| value.get("version")).and_then(Value::as_u64).map(|version| format!("version {version}")))
        .unwrap_or_else(|| if body.is_empty() { "an unnamed copy".to_owned() } else { snippet(body) });
    CabinetError::Stale { expected: request.expected.clone(), actual }
}

/// The first bytes of a body, for a refusal message: one line, bounded, lossy.
fn snippet(body: &[u8]) -> String {
    const LIMIT: usize = 120;
    let text = String::from_utf8_lossy(&body[..body.len().min(LIMIT)]);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}
