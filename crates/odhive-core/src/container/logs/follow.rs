//! Following a container's log while it runs: `GET
//! /containers/{id}/logs?follow=1&stdout=1&stderr=1`.
//!
//! The engine keeps the connection open and sends each new line as it comes,
//! from the container's first line on, until the container stops; then it
//! ends the answer. The body is chunked (Docker) or runs until the engine
//! closes the connection (Podman), and without a TTY it is made of frames
//! (see [`super::super::exec`]) that tell stdout from stderr.
//!
//! [`open`] connects and sends the request (so a caller that opens other
//! connections afterwards knows this one reached the engine first);
//! [`LogFollow::run`] reads the answer and sends whole lines on a channel.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::mpsc::UnboundedSender;

use super::super::exec::{parse_frame_header, read_head_full};
use super::super::http::{self, HttpError, Method};
use super::super::{API_PREFIX, ContainerError, Engine, classify};

/// A line longer than this is sent in pieces of this size, so one endless
/// line cannot fill memory.
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// Which of the container's outputs a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream {
    /// Standard output (frame kind `1`).
    Stdout,
    /// Standard error (frame kind `2`, and an unframed body: the engine
    /// merged both, and Odoo logs to stderr).
    Stderr,
}

/// The `logs` request that follows container `id` from its first line.
#[must_use]
pub fn follow_path(id: &str) -> String {
    format!("/containers/{id}/logs?follow=1&stdout=1&stderr=1")
}

/// An open follow request whose answer is not read yet.
#[derive(Debug)]
pub struct LogFollow {
    stream: UnixStream,
    engine: Engine,
}

/// Connects to the engine and asks it to follow container `id`'s log. The
/// caller checked that `id` is one of OdHive's containers.
///
/// # Errors
/// A bad id, or the engine socket can't be reached or written.
pub async fn open(engine: &Engine, id: &str) -> Result<LogFollow, ContainerError> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(ContainerError::Invalid(format!(
            "container id {id:?} is not plain"
        )));
    }
    let target = format!("{API_PREFIX}{}", follow_path(id));
    let req = http::encode_request(Method::Get, &target, None)?;
    let socket = engine.socket().to_path_buf();
    let mut stream = tokio::time::timeout(engine.timeout, UnixStream::connect(&socket))
        .await
        .map_err(|_| ContainerError::Http(HttpError::Timeout))?
        .map_err(|e| classify(HttpError::Io(e), &socket))?;
    stream.write_all(&req).await.map_err(HttpError::Io)?;
    stream.flush().await.map_err(HttpError::Io)?;
    Ok(LogFollow {
        stream,
        engine: engine.clone(),
    })
}

impl LogFollow {
    /// Reads the answer until the engine ends it and sends every line to
    /// `lines`; returns how many were sent. Stops early, without an error,
    /// once nobody receives them any more. A line cut off by the end of the
    /// answer is sent too.
    ///
    /// # Errors
    /// The engine refused (an error status, with its message), the head took
    /// longer than the engine's timeout, or the body is not a log stream.
    pub async fn run(
        mut self,
        lines: UnboundedSender<(LogStream, String)>,
    ) -> Result<u64, ContainerError> {
        let (_, head, rest) =
            tokio::time::timeout(self.engine.timeout, read_head_full(&mut self.stream))
                .await
                .map_err(|_| ContainerError::Http(HttpError::Timeout))??;
        let mut decoder = LogDecoder::new(is_chunked(&head));
        let mut sent = 0u64;
        let mut out = Vec::new();
        decoder.feed(&rest, &mut out)?;
        if !pass_on(&mut out, &lines, &mut sent) {
            return Ok(sent);
        }
        let mut buf = vec![0u8; 16 * 1024];
        while !decoder.done() {
            let n = self.stream.read(&mut buf).await.map_err(HttpError::Io)?;
            if n == 0 {
                break;
            }
            decoder.feed(&buf[..n], &mut out)?;
            if !pass_on(&mut out, &lines, &mut sent) {
                return Ok(sent);
            }
        }
        decoder.finish(&mut out);
        pass_on(&mut out, &lines, &mut sent);
        Ok(sent)
    }
}

/// Sends `out`'s lines on; `false` once nobody receives them.
fn pass_on(
    out: &mut Vec<(LogStream, String)>,
    lines: &UnboundedSender<(LogStream, String)>,
    sent: &mut u64,
) -> bool {
    for line in out.drain(..) {
        if lines.send(line).is_err() {
            return false;
        }
        *sent += 1;
    }
    true
}

/// Whether a response head says its body is chunked.
fn is_chunked(head: &str) -> bool {
    head.lines().skip(1).any(|l| {
        l.split_once(':').is_some_and(|(n, v)| {
            n.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    })
}

/// Where the chunked decoding is.
#[derive(Debug)]
enum Chunk {
    /// Reading a size line (bytes so far).
    Size(Vec<u8>),
    /// This many payload bytes left in the chunk.
    Data(usize),
    /// This many bytes of the CRLF after a chunk left.
    End(usize),
    /// The last (empty) chunk was read.
    Done,
}

/// Turns the bytes of a follow answer into lines, as they come.
#[derive(Debug)]
pub struct LogDecoder {
    chunk: Option<Chunk>,
    /// `None` until the first 8 bytes tell whether frames are used.
    framed: Option<bool>,
    /// Header bytes of the next frame.
    header: Vec<u8>,
    /// The current frame's stream and bytes left.
    frame: Option<(LogStream, usize)>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl LogDecoder {
    /// A decoder for a chunked body or a body that runs until the
    /// connection closes.
    #[must_use]
    pub fn new(chunked: bool) -> Self {
        Self {
            chunk: chunked.then(|| Chunk::Size(Vec::new())),
            framed: None,
            header: Vec::new(),
            frame: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }

    /// Whether a chunked body has ended.
    #[must_use]
    pub fn done(&self) -> bool {
        matches!(self.chunk, Some(Chunk::Done))
    }

    /// Takes the next bytes of the body; whole lines go to `out`.
    ///
    /// # Errors
    /// [`HttpError::Malformed`] for a bad chunk size or frame header,
    /// [`HttpError::TooLarge`] for a frame past the limit.
    pub fn feed(
        &mut self,
        mut data: &[u8],
        out: &mut Vec<(LogStream, String)>,
    ) -> Result<(), ContainerError> {
        let Some(chunk) = self.chunk.as_mut() else {
            return self.payload(data, out);
        };
        let mut payload = Vec::new();
        while !data.is_empty() {
            match chunk {
                Chunk::Size(line) => {
                    let Some(i) = data.iter().position(|b| *b == b'\n') else {
                        line.extend_from_slice(data);
                        if line.len() > 1024 {
                            return Err(HttpError::Malformed("chunk size").into());
                        }
                        break;
                    };
                    line.extend_from_slice(&data[..i]);
                    data = &data[i + 1..];
                    let text = String::from_utf8_lossy(line);
                    let hex = text.trim_end_matches('\r');
                    let hex = hex.split(';').next().unwrap_or_default().trim();
                    let size = usize::from_str_radix(hex, 16)
                        .map_err(|_| HttpError::Malformed("chunk size"))?;
                    *chunk = if size == 0 {
                        Chunk::Done
                    } else {
                        Chunk::Data(size)
                    };
                }
                Chunk::Data(left) => {
                    let take = (*left).min(data.len());
                    payload.extend_from_slice(&data[..take]);
                    data = &data[take..];
                    *left -= take;
                    if *left == 0 {
                        *chunk = Chunk::End(2);
                    }
                }
                Chunk::End(left) => {
                    let take = (*left).min(data.len());
                    data = &data[take..];
                    *left -= take;
                    if *left == 0 {
                        *chunk = Chunk::Size(Vec::new());
                    }
                }
                Chunk::Done => break,
            }
        }
        self.payload(&payload, out)
    }

    /// Takes payload bytes (frames, or plain text).
    fn payload(
        &mut self,
        mut data: &[u8],
        out: &mut Vec<(LogStream, String)>,
    ) -> Result<(), ContainerError> {
        while !data.is_empty() {
            if self.framed == Some(false) {
                Self::text(&mut self.stderr, LogStream::Stderr, data, out);
                return Ok(());
            }
            if let Some((stream, left)) = self.frame.as_mut() {
                let take = (*left).min(data.len());
                let stream = *stream;
                let buf = match stream {
                    LogStream::Stdout => &mut self.stdout,
                    LogStream::Stderr => &mut self.stderr,
                };
                Self::text(buf, stream, &data[..take], out);
                data = &data[take..];
                *left -= take;
                if *left == 0 {
                    self.frame = None;
                }
                continue;
            }
            let want = 8 - self.header.len();
            let take = want.min(data.len());
            self.header.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.header.len() < 8 {
                break;
            }
            let head: [u8; 8] = std::mem::take(&mut self.header)
                .try_into()
                .unwrap_or_default();
            match (self.framed, parse_frame_header(head)) {
                (_, Ok((kind, len))) => {
                    self.framed = Some(true);
                    let stream = if kind == 1 {
                        LogStream::Stdout
                    } else {
                        LogStream::Stderr
                    };
                    let len = usize::try_from(len).unwrap_or(usize::MAX);
                    if len > 0 {
                        self.frame = Some((stream, len));
                    }
                }
                (None, Err(_)) => {
                    // Not frames (a TTY): the body is the text itself.
                    self.framed = Some(false);
                    Self::text(&mut self.stderr, LogStream::Stderr, &head, out);
                }
                (Some(_), Err(e)) => return Err(e),
            }
        }
        Ok(())
    }

    /// Adds `data` to a stream's open line; whole lines go to `out`.
    fn text(buf: &mut Vec<u8>, stream: LogStream, data: &[u8], out: &mut Vec<(LogStream, String)>) {
        for piece in data.split_inclusive(|b| *b == b'\n') {
            let (body, ends) = match piece.strip_suffix(b"\n") {
                Some(b) => (b, true),
                None => (piece, false),
            };
            let mut body = body;
            while buf.len() + body.len() > MAX_LINE_BYTES {
                let room = MAX_LINE_BYTES - buf.len();
                buf.extend_from_slice(&body[..room]);
                out.push((stream, line_of(buf)));
                body = &body[room..];
            }
            buf.extend_from_slice(body);
            if ends {
                out.push((stream, line_of(buf)));
            }
        }
    }

    /// Sends what is left of open lines (the answer ended).
    pub fn finish(&mut self, out: &mut Vec<(LogStream, String)>) {
        if !self.header.is_empty() && self.framed != Some(true) {
            let h = std::mem::take(&mut self.header);
            self.stderr.extend_from_slice(&h);
        }
        for (buf, stream) in [
            (&mut self.stdout, LogStream::Stdout),
            (&mut self.stderr, LogStream::Stderr),
        ] {
            if !buf.is_empty() {
                out.push((stream, line_of(buf)));
            }
        }
    }
}

/// The line in `buf` (lossy UTF-8, without a trailing `\r`); empties `buf`.
fn line_of(buf: &mut Vec<u8>) -> String {
    let bytes = std::mem::take(buf);
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(&bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests;
