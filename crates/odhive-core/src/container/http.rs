//! A small HTTP/1.1 client for the container engine's API on a unix socket.
//!
//! Docker and Podman both serve the Docker Engine API on a unix socket. OdHive
//! only needs a handful of JSON calls, so it speaks the protocol itself instead
//! of pulling in an HTTP stack: one request per connection (`Connection:
//! close`), a JSON body with `Content-Length`, and a response read with a size
//! cap and a deadline. Bodies sent with `Content-Length`, chunked, or until the
//! peer closes are all understood.

use std::path::Path;
use std::time::Duration;

use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// Response heads larger than this are refused.
pub const MAX_HEAD_BYTES: usize = 64 * 1024;

/// Response bodies larger than this are refused.
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Default time a whole request may take, from connect to the last byte.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Request methods OdHive uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `GET`
    Get,
    /// `POST`
    Post,
    /// `DELETE`
    Delete,
}

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }
}

/// A complete response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// Status code.
    pub status: u16,
    /// Headers in order, names lower-cased.
    pub headers: Vec<(String, String)>,
    /// Body, de-chunked.
    pub body: Vec<u8>,
}

impl Response {
    /// The first header named `name` (lower-case), if any.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// True for a `2xx` status.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Errors from a request.
#[derive(Debug, Error)]
pub enum HttpError {
    /// The request target holds characters that could split the request.
    #[error("invalid request path")]
    BadPath,
    /// Connecting to or talking over the socket failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The request did not finish in time.
    #[error("the container engine did not answer in time")]
    Timeout,
    /// The response is not valid HTTP/1.x.
    #[error("bad response from the container engine: {0}")]
    Malformed(&'static str),
    /// The response is larger than the caps allow.
    #[error("response from the container engine is too large")]
    TooLarge,
}

/// Checks a request target: absolute path plus optional query, printable ASCII
/// without spaces, so it can never add a header or a second request.
#[must_use]
pub fn valid_target(target: &str) -> bool {
    target.starts_with('/') && target.bytes().all(|b| b.is_ascii_graphic())
}

/// Builds the request bytes.
///
/// # Errors
/// [`HttpError::BadPath`] when `target` fails [`valid_target`].
pub fn encode_request(
    method: Method,
    target: &str,
    body: Option<&[u8]>,
) -> Result<Vec<u8>, HttpError> {
    encode(method, target, body, JSON, "Connection: close\r\n")
}

/// `Content-Type` of JSON bodies.
pub const JSON: &str = "application/json";

/// `Content-Type` of an image build context.
pub const TAR: &str = "application/x-tar";

/// Builds a request that asks the engine to hand the connection over to a
/// raw stream (`Connection: Upgrade`, `Upgrade: tcp`), as an exec start does.
///
/// # Errors
/// [`HttpError::BadPath`] when `target` fails [`valid_target`].
pub fn encode_upgrade_request(
    method: Method,
    target: &str,
    body: Option<&[u8]>,
) -> Result<Vec<u8>, HttpError> {
    encode(
        method,
        target,
        body,
        JSON,
        "Connection: Upgrade\r\nUpgrade: tcp\r\n",
    )
}

fn encode(
    method: Method,
    target: &str,
    body: Option<&[u8]>,
    content_type: &'static str,
    connection: &str,
) -> Result<Vec<u8>, HttpError> {
    if !valid_target(target) {
        return Err(HttpError::BadPath);
    }
    let mut out = format!(
        "{} {target} HTTP/1.1\r\nHost: localhost\r\nUser-Agent: odhive\r\nAccept: application/json\r\n{connection}",
        method.as_str()
    );
    match body {
        Some(b) => {
            out.push_str(&format!("Content-Type: {content_type}\r\n"));
            out.push_str(&format!("Content-Length: {}\r\n\r\n", b.len()));
            let mut bytes = out.into_bytes();
            bytes.extend_from_slice(b);
            Ok(bytes)
        }
        None => {
            if method != Method::Get {
                out.push_str("Content-Length: 0\r\n");
            }
            out.push_str("\r\n");
            Ok(out.into_bytes())
        }
    }
}

/// Parses a complete response (the peer has closed the connection).
///
/// # Errors
/// [`HttpError::Malformed`] or [`HttpError::TooLarge`].
pub fn parse_response(raw: &[u8]) -> Result<Response, HttpError> {
    let head_end = find(raw, b"\r\n\r\n").ok_or(if raw.len() > MAX_HEAD_BYTES {
        HttpError::TooLarge
    } else {
        HttpError::Malformed("incomplete head")
    })?;
    if head_end > MAX_HEAD_BYTES {
        return Err(HttpError::TooLarge);
    }
    let head = std::str::from_utf8(&raw[..head_end])
        .map_err(|_| HttpError::Malformed("head not UTF-8"))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(HttpError::Malformed("status line"));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| (s.len() == 3).then_some(s))
        .and_then(|s| s.parse().ok())
        .filter(|s| (100..600).contains(s))
        .ok_or(HttpError::Malformed("status code"))?;

    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or(HttpError::Malformed("header line"))?;
        if name.is_empty() || name.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(HttpError::Malformed("header name"));
        }
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    let resp_head = Response {
        status,
        headers,
        body: Vec::new(),
    };
    let rest = &raw[head_end + 4..];

    let body = if resp_head
        .header("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        dechunk(rest)?
    } else if let Some(len) = resp_head.header("content-length") {
        let len: usize = len
            .parse()
            .map_err(|_| HttpError::Malformed("content-length"))?;
        if len > MAX_BODY_BYTES {
            return Err(HttpError::TooLarge);
        }
        if rest.len() < len {
            return Err(HttpError::Malformed("body shorter than content-length"));
        }
        rest[..len].to_vec()
    } else if status == 204 || status == 304 || status < 200 {
        Vec::new()
    } else {
        if rest.len() > MAX_BODY_BYTES {
            return Err(HttpError::TooLarge);
        }
        rest.to_vec()
    };
    Ok(Response { body, ..resp_head })
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    loop {
        let line_end = find(data, b"\r\n").ok_or(HttpError::Malformed("chunk size"))?;
        let size_line = std::str::from_utf8(&data[..line_end])
            .map_err(|_| HttpError::Malformed("chunk size"))?;
        let size_hex = size_line.split(';').next().unwrap_or_default().trim();
        let size =
            usize::from_str_radix(size_hex, 16).map_err(|_| HttpError::Malformed("chunk size"))?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err(HttpError::TooLarge);
        }
        if data.len() < size + 2 || &data[size..size + 2] != b"\r\n" {
            return Err(HttpError::Malformed("chunk data"));
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

pub(crate) fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Sends one request over the unix socket at `socket` and reads the whole
/// response, within `timeout`.
///
/// # Errors
/// Connect/I/O errors, [`HttpError::Timeout`], or a parse error.
pub async fn request(
    socket: &Path,
    method: Method,
    target: &str,
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<Response, HttpError> {
    request_typed(socket, method, target, body, JSON, timeout).await
}

/// [`request`] with a body of `content_type` ([`JSON`] or [`TAR`]).
///
/// # Errors
/// See [`request`].
pub async fn request_typed(
    socket: &Path,
    method: Method,
    target: &str,
    body: Option<&[u8]>,
    content_type: &'static str,
    timeout: Duration,
) -> Result<Response, HttpError> {
    let bytes = encode(method, target, body, content_type, "Connection: close\r\n")?;
    let run = async {
        let mut stream = UnixStream::connect(socket).await?;
        stream.write_all(&bytes).await?;
        stream.flush().await?;
        let cap = MAX_HEAD_BYTES + MAX_BODY_BYTES + 64 * 1024;
        let mut raw = Vec::new();
        let mut limited = (&mut stream).take(u64::try_from(cap).unwrap_or(u64::MAX) + 1);
        limited.read_to_end(&mut raw).await?;
        if raw.len() > cap {
            return Err(HttpError::TooLarge);
        }
        parse_response(&raw)
    };
    tokio::time::timeout(timeout, run)
        .await
        .map_err(|_| HttpError::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_request_has_no_body_headers() {
        let req = encode_request(Method::Get, "/v1.41/_ping", None).expect("encode");
        let text = String::from_utf8(req).expect("utf8");
        assert!(text.starts_with("GET /v1.41/_ping HTTP/1.1\r\n"));
        assert!(text.contains("Host: localhost\r\n"));
        assert!(text.contains("Connection: close\r\n"));
        assert!(!text.contains("Content-Length"));
        assert!(text.ends_with("\r\n\r\n"));
    }

    #[test]
    fn a_build_context_is_sent_as_tar() {
        let req = encode(
            Method::Post,
            "/v1.41/build?t=x",
            Some(b"\0\0"),
            TAR,
            "Connection: close\r\n",
        )
        .expect("encode");
        let text = String::from_utf8(req).expect("utf8");
        assert!(text.contains("Content-Type: application/x-tar\r\n"));
        assert!(!text.contains("application/json\r\nContent-Length"));
        assert!(text.ends_with("Content-Length: 2\r\n\r\n\0\0"));
    }

    #[test]
    fn post_request_carries_json_body() {
        let req = encode_request(Method::Post, "/v1.41/containers/create?name=x", Some(b"{}"))
            .expect("encode");
        let text = String::from_utf8(req).expect("utf8");
        assert!(text.contains("Content-Type: application/json\r\n"));
        assert!(text.contains("Content-Length: 2\r\n\r\n{}"));
        let empty = encode_request(Method::Delete, "/v1.41/containers/x", None).expect("encode");
        assert!(
            String::from_utf8(empty)
                .expect("utf8")
                .contains("Content-Length: 0\r\n")
        );
    }

    #[test]
    fn targets_that_could_split_the_request_are_refused() {
        for bad in ["v1.41/_ping", "/a b", "/a\r\nX-Evil: 1", "/a\nb", "/é", ""] {
            assert!(!valid_target(bad), "{bad:?}");
            assert!(matches!(
                encode_request(Method::Get, bad, None),
                Err(HttpError::BadPath)
            ));
        }
        assert!(valid_target("/v1.41/containers/json?all=1&filters=%7B%7D"));
    }

    #[test]
    fn content_length_body_is_read() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\nOKtrailing";
        let r = parse_response(raw).expect("parse");
        assert_eq!(r.status, 200);
        assert!(r.is_success());
        assert_eq!(r.header("content-type"), Some("application/json"));
        assert_eq!(r.body, b"OK");
    }

    #[test]
    fn chunked_body_is_joined() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;ext=1\r\npedia\r\n0\r\n\r\n";
        let r = parse_response(raw).expect("parse");
        assert_eq!(r.body, b"Wikipedia");
    }

    #[test]
    fn body_until_close_and_no_content() {
        let r =
            parse_response(b"HTTP/1.0 404 Not Found\r\n\r\n{\"message\":\"no\"}").expect("parse");
        assert_eq!(r.status, 404);
        assert!(!r.is_success());
        assert_eq!(r.body, b"{\"message\":\"no\"}");
        let r = parse_response(b"HTTP/1.1 204 No Content\r\n\r\n").expect("parse");
        assert!(r.body.is_empty());
    }

    #[test]
    fn malformed_responses_are_refused() {
        for raw in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n"[..],
            b"HTTP/2 200 OK\r\n\r\n",
            b"HTTP/1.1 2000 OK\r\n\r\n",
            b"HTTP/1.1 abc OK\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nno-colon\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nbad name: x\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nab",
            b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWikiXX",
        ] {
            assert!(
                matches!(parse_response(raw), Err(HttpError::Malformed(_))),
                "{:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }

    #[test]
    fn oversized_responses_are_refused() {
        let big = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        assert!(matches!(
            parse_response(big.as_bytes()),
            Err(HttpError::TooLarge)
        ));
        let chunk = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            MAX_BODY_BYTES + 1
        );
        assert!(matches!(
            parse_response(chunk.as_bytes()),
            Err(HttpError::TooLarge)
        ));
        let mut head = b"HTTP/1.1 200 OK\r\n".to_vec();
        head.extend(std::iter::repeat_n(b'a', MAX_HEAD_BYTES + 10));
        assert!(matches!(parse_response(&head), Err(HttpError::TooLarge)));
    }
}
