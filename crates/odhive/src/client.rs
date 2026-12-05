//! A small HTTP client for the API of the running OdHive service.
//!
//! It connects to `127.0.0.1:<port>` and signs in with the bearer token
//! (`Authorization: Bearer …`), marks every request with `X-OdHive: 1` and
//! sends no `Origin`, like any non-browser client.

use std::time::Duration;

use anyhow::{Context, bail};
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::{Method, Request, Response, StatusCode, header};
use hyper_util::rt::TokioIo;
use odhive_core::token::Token;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;

/// Longest a request may take, connecting included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// For requests that wait for work: starting or stopping an instance. The
/// service answers within its own 60 s request limit.
pub const SLOW_TIMEOUT: Duration = Duration::from_secs(70);

/// Largest response body read.
const MAX_BODY: usize = 4 * 1024 * 1024;

/// Size of the chunks a file is uploaded in.
const UPLOAD_CHUNK: usize = 256 * 1024;

/// Where the API lives.
pub const API: &str = odhive_server::api::PREFIX;

/// A client of the service on `port`.
#[derive(Debug, Clone)]
pub struct Client {
    port: u16,
    authorization: String,
}

/// Status and body of a response.
#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub body: Bytes,
}

impl Reply {
    /// Reads a response of at most [`MAX_BODY`] bytes.
    async fn read(resp: Response<Incoming>) -> anyhow::Result<Self> {
        Self::read_up_to(resp, MAX_BODY).await
    }

    /// Reads a response of at most `max` bytes.
    async fn read_up_to(resp: Response<Incoming>, max: usize) -> anyhow::Result<Self> {
        let status = resp.status();
        let body = Limited::new(resp.into_body(), max)
            .collect()
            .await
            .map_err(|e| anyhow::anyhow!("could not read the answer: {e}"))?
            .to_bytes();
        Ok(Self { status, body })
    }

    /// The body as JSON, or an error naming the API's error message.
    pub fn json<T: DeserializeOwned>(&self) -> anyhow::Result<T> {
        self.check()?;
        serde_json::from_slice(&self.body).context("unexpected answer from the OdHive service")
    }

    /// Fails with the API's error message unless the request succeeded.
    pub fn check(&self) -> anyhow::Result<()> {
        if !self.status.is_success() {
            bail!("{}", self.error_text());
        }
        Ok(())
    }

    /// The API's error `code`, if the reply is an error.
    pub fn error_code(&self) -> Option<String> {
        if self.status.is_success() {
            return None;
        }
        serde_json::from_slice::<serde_json::Value>(&self.body)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_owned))
    }

    /// The API's `message` (or the status) of an error reply.
    pub fn error_text(&self) -> String {
        serde_json::from_slice::<serde_json::Value>(&self.body)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_owned))
            .unwrap_or_else(|| format!("the OdHive service answered {}", self.status))
    }
}

impl Client {
    pub fn new(port: u16, token: &Token) -> Self {
        Self {
            port,
            authorization: format!("Bearer {}", token.to_hex()),
        }
    }

    pub async fn get(&self, path: &str) -> anyhow::Result<Reply> {
        self.request(Method::GET, path).await
    }

    /// A GET whose answer may be up to `max` bytes (a test run's results),
    /// waiting at most `timeout`.
    pub async fn get_large(
        &self,
        path: &str,
        max: usize,
        timeout: Duration,
    ) -> anyhow::Result<Reply> {
        let read = async {
            let resp = self
                .open(Method::GET, path, None, None, Full::new(Bytes::new()))
                .await?;
            Reply::read_up_to(resp, max).await
        };
        tokio::time::timeout(timeout, read)
            .await
            .unwrap_or_else(|_| bail!("the OdHive service did not answer in time"))
    }

    pub async fn post(&self, path: &str) -> anyhow::Result<Reply> {
        self.request(Method::POST, path).await
    }

    /// Sends a request without a body.
    pub async fn request(&self, method: Method, path: &str) -> anyhow::Result<Reply> {
        self.call(method, path, None::<&()>, REQUEST_TIMEOUT).await
    }

    /// Sends a request, with `body` as JSON when given, and waits at most
    /// `timeout` for the answer.
    pub async fn call<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        timeout: Duration,
    ) -> anyhow::Result<Reply> {
        let body = body
            .map(serde_json::to_vec)
            .transpose()
            .context("could not encode the request")?;
        tokio::time::timeout(timeout, self.send(method, path, body))
            .await
            .unwrap_or_else(|_| bail!("the OdHive service did not answer in time"))
    }

    async fn connect(&self) -> anyhow::Result<TcpStream> {
        TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, self.port))
            .await
            .with_context(|| format!("could not reach the OdHive service on port {}", self.port))
    }

    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> anyhow::Result<Reply> {
        let json = body.is_some();
        let resp = self
            .open(
                method,
                path,
                json.then_some("application/json"),
                None,
                Full::new(Bytes::from(body.unwrap_or_default())),
            )
            .await?;
        Reply::read(resp).await
    }

    /// Sends a request with `body` and returns the response as it arrives.
    async fn open<B>(
        &self,
        method: Method,
        path: &str,
        content_type: Option<&str>,
        content_length: Option<u64>,
        body: B,
    ) -> anyhow::Result<Response<Incoming>>
    where
        B: hyper::body::Body<Data = Bytes> + Send + 'static,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let stream = self.connect().await?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .context("could not talk to the OdHive service")?;
        // Ends with the connection: when the response body is read or dropped.
        tokio::spawn(conn);
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, self.host())
            .header(header::AUTHORIZATION, &self.authorization)
            .header("x-odhive", "1");
        if let Some(t) = content_type {
            req = req.header(header::CONTENT_TYPE, t);
        }
        if let Some(n) = content_length {
            req = req.header(header::CONTENT_LENGTH, n);
        }
        let req = req.body(body).context("bad request")?;
        sender
            .send_request(req)
            .await
            .context("the OdHive service closed the connection")
    }

    /// Sends `file` (`len` bytes) as the body of a POST, read in chunks, and
    /// waits for the answer as long as the service takes.
    pub async fn upload(
        &self,
        path: &str,
        file: tokio::fs::File,
        len: u64,
    ) -> anyhow::Result<Reply> {
        let chunks = futures_util::stream::unfold(Some(file), |file| async move {
            let mut file = file?;
            let mut buf = vec![0u8; UPLOAD_CHUNK];
            match file.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok(Frame::data(Bytes::from(buf))), Some(file)))
                }
                Err(e) => Some((Err(e), None)),
            }
        });
        let resp = self
            .open(
                Method::POST,
                path,
                Some("application/octet-stream"),
                Some(len),
                StreamBody::new(chunks),
            )
            .await?;
        Reply::read(resp).await
    }

    /// Sends a GET and, when it succeeds, writes the body to `out` as it
    /// arrives; returns the `Content-Disposition` file name, if any. An
    /// error answer is returned as a [`Reply`] instead.
    pub async fn download(
        &self,
        path: &str,
        out: &mut (impl AsyncWrite + Unpin),
    ) -> anyhow::Result<Result<Option<String>, Reply>> {
        let resp = tokio::time::timeout(
            SLOW_TIMEOUT,
            self.open(Method::GET, path, None, None, Full::new(Bytes::new())),
        )
        .await
        .unwrap_or_else(|_| bail!("the OdHive service did not answer in time"))?;
        if !resp.status().is_success() {
            return Ok(Err(Reply::read(resp).await?));
        }
        let name = resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(attachment_name);
        let mut body = resp.into_body();
        while let Some(frame) = body.frame().await {
            let frame = frame.context("could not read the answer")?;
            if let Ok(data) = frame.into_data() {
                out.write_all(&data).await.context("could not write")?;
            }
        }
        out.flush().await.context("could not write")?;
        Ok(Ok(name))
    }

    /// Opens the API's WebSocket.
    pub async fn websocket(&self) -> anyhow::Result<WebSocketStream<TcpStream>> {
        let stream = self.connect().await?;
        let req = Request::builder()
            .uri(format!("ws://{}{API}/ws", self.host()))
            .header(header::HOST, self.host())
            .header(header::AUTHORIZATION, &self.authorization)
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(
                header::SEC_WEBSOCKET_KEY,
                tokio_tungstenite::tungstenite::handshake::client::generate_key(),
            )
            .body(())
            .context("bad request")?;
        let (ws, _) = tokio::time::timeout(
            REQUEST_TIMEOUT,
            tokio_tungstenite::client_async(req, stream),
        )
        .await
        .map_err(|_| anyhow::anyhow!("the OdHive service did not answer in time"))?
        .context("could not open the OdHive event stream")?;
        Ok(ws)
    }
}

/// The file name of a `Content-Disposition: attachment; filename="…"`
/// header, when it is a plain name (letters, digits, `.`, `_`, `-`).
pub fn attachment_name(value: &str) -> Option<String> {
    let rest = value.split_once("filename=\"")?.1;
    let name = rest.split_once('"')?.0;
    let plain = !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    plain.then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncBufReadExt;
    use tokio::net::TcpListener;

    /// Answers one request with `status` and `body`; returns what it got.
    async fn one_shot(
        status: &'static str,
        headers: &'static str,
        body: &'static [u8],
    ) -> (u16, tokio::task::JoinHandle<(String, Vec<u8>)>) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut r = tokio::io::BufReader::new(stream);
            let mut head = String::new();
            loop {
                let mut line = String::new();
                r.read_line(&mut line).await.expect("read");
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                head.push_str(&line);
            }
            let len: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(str::to_owned)
                })
                .map_or(0, |v| v.trim().parse().expect("len"));
            let mut got = vec![0; len];
            r.read_exact(&mut got).await.expect("body");
            let mut stream = r.into_inner();
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\n{headers}connection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.expect("write");
            stream.write_all(body).await.expect("write");
            (head, got)
        });
        (port, task)
    }

    fn client(port: u16) -> Client {
        Client {
            port,
            authorization: "Bearer x".into(),
        }
    }

    #[tokio::test]
    async fn uploads_stream_the_whole_file_with_its_length() {
        let tmp = tempfile::tempdir().expect("tmp");
        let path = tmp.path().join("dump.sql");
        let data: Vec<u8> = (0..UPLOAD_CHUNK * 2 + 17)
            .map(|i| (i % 251) as u8)
            .collect();
        std::fs::write(&path, &data).expect("write");
        let (port, server) = one_shot("202 Accepted", "", b"{\"id\":1}").await;
        let file = tokio::fs::File::open(&path).await.expect("open");
        let reply = client(port)
            .upload("/api/v1/x?name=a", file, data.len() as u64)
            .await
            .expect("upload");
        assert_eq!(reply.status, StatusCode::ACCEPTED);
        let (head, got) = server.await.expect("server");
        assert!(head.starts_with("POST /api/v1/x?name=a HTTP/1.1"), "{head}");
        assert!(
            head.contains("content-type: application/octet-stream"),
            "{head}"
        );
        assert!(head.contains("x-odhive: 1"), "{head}");
        assert_eq!(got, data);
    }

    #[tokio::test]
    async fn downloads_are_written_out_and_errors_returned() {
        let (port, _server) = one_shot(
            "200 OK",
            "content-disposition: attachment; filename=\"b.zip\"\r\n",
            b"PK zip",
        )
        .await;
        let mut out = Vec::new();
        let name = client(port)
            .download("/b", &mut out)
            .await
            .expect("download")
            .expect("ok");
        assert_eq!(name.as_deref(), Some("b.zip"));
        assert_eq!(out, b"PK zip");

        let (port, _server) = one_shot(
            "404 Not Found",
            "",
            b"{\"error\":\"project_not_found\",\"message\":\"no project named nope\"}",
        )
        .await;
        let mut out = Vec::new();
        let reply = client(port)
            .download("/b", &mut out)
            .await
            .expect("download")
            .expect_err("an error");
        assert!(out.is_empty());
        assert_eq!(reply.error_text(), "no project named nope");
    }

    #[test]
    fn attachment_names_are_plain_file_names_only() {
        assert_eq!(
            attachment_name("attachment; filename=\"odhive-debug-shop-20261202-101500.zip\""),
            Some("odhive-debug-shop-20261202-101500.zip".to_owned())
        );
        for bad in [
            "attachment",
            "attachment; filename=\"\"",
            "attachment; filename=\"../x.zip\"",
            "attachment; filename=\"a/b.zip\"",
            "attachment; filename=\".hidden\"",
            "attachment; filename=\"open",
        ] {
            assert_eq!(attachment_name(bad), None, "{bad}");
        }
    }
}
