//! One HTTP/1.1 request in and one answer out, for the health/metrics listener and the cabinet's
//! control plane. The daemon has no HTTP framework: both endpoints read one request and close,
//! which is all a health probe and a cabinet callback need.
//!
//! Every read is bounded: the header block, the body and the time a client may take. A chunked
//! body is refused rather than de-framed, and `Content-Length` must be a number no larger than the
//! caller's limit.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::Value;

/// The largest header block either endpoint accepts. Request lines and headers are short; a block
/// this size is already a client that is not speaking the protocol.
pub const MAX_HEADER_BYTES: usize = 32 * 1024;

/// How long a client may take to send one request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub struct HttpError(pub String);

impl std::fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for HttpError {}

/// Read one request from `stream`, taking at most `max_body` bytes of body.
pub fn read_request(stream: &mut TcpStream, max_body: usize) -> Result<Request, HttpError> {
    stream.set_read_timeout(Some(REQUEST_TIMEOUT)).map_err(|error| HttpError(format!("the request socket has no timeout: {error}")))?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT)).map_err(|error| HttpError(format!("the answer socket has no timeout: {error}")))?;
    let (header_block, leftover) = read_header_end(stream)?;
    let head = std::str::from_utf8(&header_block).map_err(|_| HttpError("the request header block is not UTF-8".to_owned()))?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or_else(|| HttpError("the request has no request line".to_owned()))?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or_else(|| HttpError("the request line is empty".to_owned()))?.to_owned();
    let path = parts.next().ok_or_else(|| HttpError("the request line names no path".to_owned()))?.to_owned();
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(HttpError(format!("the request is not HTTP/1.x: `{request_line}`")));
    }

    let mut headers = Vec::new();
    let mut length: Option<usize> = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_owned();
        if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            return Err(HttpError("a chunked body is not accepted; send Content-Length".to_owned()));
        }
        if name == "content-length" {
            let parsed = value.parse::<usize>().map_err(|_| HttpError("Content-Length is not a number".to_owned()))?;
            length = Some(parsed);
        }
        headers.push((name, value));
    }
    let length = length.unwrap_or(0);
    if length > max_body {
        return Err(HttpError(format!("the request body is {length} bytes, over the {max_body} bound")));
    }
    if leftover.len() > length {
        return Err(HttpError("the request body is longer than Content-Length".to_owned()));
    }
    let mut body = leftover;
    let remaining = length - body.len();
    if remaining > 0 {
        let start = body.len();
        body.resize(length, 0);
        stream.read_exact(&mut body[start..]).map_err(|error| HttpError(format!("the request body was cut off: {error}")))?;
    }
    Ok(Request { method, path, headers, body })
}

/// Read up to and including the header terminator, and hand back whatever read past it (the first
/// bytes of a body that arrived in the same packet).
fn read_header_end(stream: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>), HttpError> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return Err(HttpError("the request ended before its header block".to_owned())),
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error) if matches!(error.kind(), ErrorKind::Interrupted) => continue,
            Err(error) => return Err(HttpError(format!("the request could not be read: {error}"))),
        }
        if let Some(end) = find(&buffer, b"\r\n\r\n") {
            let leftover = buffer.split_off(end + 4);
            return Ok((buffer, leftover));
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(HttpError(format!("the request header block is over the {MAX_HEADER_BYTES}-byte bound")));
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// One answer. `status` is the code; the reason phrase is conventional.
#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(status: u16, value: &Value) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_default();
        Self { status, content_type: "application/json", body }
    }

    pub fn text(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self { status, content_type: "text/plain; version=0.0.4", body: body.into() }
    }

    pub fn write(self, stream: &mut TcpStream) -> std::io::Result<()> {
        let reason = reason(self.status);
        let head = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.status,
            self.content_type,
            self.body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(&self.body)?;
        stream.flush()
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    }
}
