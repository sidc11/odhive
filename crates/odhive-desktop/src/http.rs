//! A tiny blocking HTTP/1.1 client for the few requests the desktop app
//! makes itself: the health check and sign-in code before its window
//! opens, and the project list and instance start/stop of the tray.
//!
//! Like the CLI it connects to `127.0.0.1:<port>`, signs in with the bearer
//! token, marks the request with `X-OdHive: 1` and sends no `Origin`.

use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use anyhow::{Context, bail};
use odhive_core::token::Token;

/// Longest a request may usually take, connecting included (per step).
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Largest response (head and body) read.
const MAX_RESPONSE: u64 = 4 * 1024 * 1024;

/// Status code and body of a response.
#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as JSON, or an error naming the API's error message.
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> anyhow::Result<T> {
        if !self.is_success() {
            let message = serde_json::from_slice::<serde_json::Value>(&self.body)
                .ok()
                .and_then(|v| v["message"].as_str().map(str::to_owned))
                .unwrap_or_else(|| format!("the OdHive service answered {}", self.status));
            bail!("{message}");
        }
        serde_json::from_slice(&self.body).context("unexpected answer from the OdHive service")
    }
}

/// Sends `method path` (no body) to the service on `port`.
pub fn request(port: u16, token: &Token, method: &str, path: &str) -> anyhow::Result<Reply> {
    request_within(port, token, method, path, TIMEOUT)
}

/// [`request`] waiting up to `wait` for the answer (a stop takes longer).
pub fn request_within(
    port: u16,
    token: &Token,
    method: &str,
    path: &str,
    wait: Duration,
) -> anyhow::Result<Reply> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT)
        .with_context(|| format!("could not connect to OdHive on port {port}"))?;
    stream.set_read_timeout(Some(wait))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost:{port}\r\nAuthorization: Bearer {}\r\nX-OdHive: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        token.to_hex()
    );
    stream.write_all(head.as_bytes())?;
    let mut raw = Vec::new();
    stream
        .take(MAX_RESPONSE + 1)
        .read_to_end(&mut raw)
        .context("could not read the answer of the OdHive service")?;
    if raw.len() as u64 > MAX_RESPONSE {
        bail!("the answer of the OdHive service is too large");
    }
    parse(&raw)
}

/// Splits a whole `Connection: close` response into status and body.
fn parse(raw: &[u8]) -> anyhow::Result<Reply> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("incomplete answer from the OdHive service")?;
    let head = std::str::from_utf8(&raw[..end]).context("unexpected answer header")?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| {
            let mut parts = line.splitn(3, ' ');
            let version = parts.next()?;
            let code = parts.next()?;
            version.starts_with("HTTP/1.").then_some(code)
        })
        .and_then(|code| code.parse::<u16>().ok())
        .filter(|code| (100..600).contains(code))
        .context("unexpected answer status line")?;
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':').context("unexpected answer header")?;
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            bail!("unexpected chunked answer from the OdHive service");
        }
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.parse::<usize>().context("bad Content-Length")?);
        }
    }
    let body = &raw[end + 4..];
    let body = match length {
        Some(n) if n > body.len() => bail!("incomplete answer from the OdHive service"),
        Some(n) => &body[..n],
        None => body,
    };
    Ok(Reply {
        status,
        body: body.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead as _;
    use std::net::TcpListener;

    #[test]
    fn parses_a_response_with_a_length() {
        let reply = parse(b"HTTP/1.1 201 Created\r\ncontent-length: 2\r\n\r\n{}extra").unwrap();
        assert_eq!(reply.status, 201);
        assert_eq!(reply.body, b"{}");
    }

    #[test]
    fn refuses_broken_answers() {
        for raw in [
            &b"HTTP/1.1 200 OK\r\n"[..],
            b"SSH-2.0 x\r\n\r\n",
            b"HTTP/1.1 999 What\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
        ] {
            assert!(parse(raw).is_err(), "{:?}", String::from_utf8_lossy(raw));
        }
    }

    #[test]
    fn error_replies_name_the_api_message() {
        let reply = Reply {
            status: 401,
            body: br#"{"error":"unauthorized","message":"sign in first"}"#.to_vec(),
        };
        let err = reply.json::<serde_json::Value>().unwrap_err();
        assert_eq!(err.to_string(), "sign in first");
    }

    #[test]
    fn sends_the_token_and_no_origin() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                head.push(line.trim_end().to_owned());
            }
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}")
                .unwrap();
            head
        });
        let token = Token::generate().unwrap();
        let reply = request(port, &token, "POST", "/api/v1/auth/codes").unwrap();
        assert_eq!(reply.json::<serde_json::Value>().unwrap()["ok"], true);
        let head = server.join().unwrap();
        assert_eq!(head[0], "POST /api/v1/auth/codes HTTP/1.1");
        assert!(head.contains(&format!("Authorization: Bearer {}", token.to_hex())));
        assert!(head.contains(&"X-OdHive: 1".to_owned()));
        assert!(
            !head
                .iter()
                .any(|h| h.to_ascii_lowercase().starts_with("origin:"))
        );
    }
}
