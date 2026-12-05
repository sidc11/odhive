//! A fake container engine on a unix socket, for tests in this crate.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use super::Engine;

/// A request the fake engine saw.
#[derive(Debug)]
pub(crate) struct Seen {
    pub(crate) line: String,
    pub(crate) body: String,
}

pub(crate) fn reply(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Marks a step whose answer is held back ([`held`]).
const HELD: &str = "\u{1}held:";

/// Answers requests in order: each request line must start with the next
/// expected prefix, or the fake answers 500 and the test sees it. A
/// [`held`] step's answer is sent only once the given number of later
/// steps were answered (a long `/wait` while other calls go on).
pub(crate) async fn fake_engine(
    listener: UnixListener,
    script: Vec<(String, String)>,
) -> Vec<Seen> {
    let mut seen = Vec::new();
    let mut pending: Vec<(usize, tokio::net::UnixStream, String)> = Vec::new();
    for (want, answer) in script {
        let (hold, want) = match want.strip_prefix(HELD) {
            Some(rest) => {
                let (n, prefix) = rest.split_once(':').expect("held step");
                (Some(n.parse::<usize>().expect("count")), prefix.to_owned())
            }
            None => (None, want),
        };
        let (mut s, _) = listener.accept().await.expect("accept");
        let mut got = Vec::new();
        let mut buf = vec![0u8; 8192];
        let head_end = loop {
            let n = s.read(&mut buf).await.expect("read");
            got.extend_from_slice(&buf[..n]);
            if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            assert!(n != 0, "closed before the head ended");
        };
        let head = String::from_utf8_lossy(&got[..head_end]).to_string();
        let len: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |v| v.trim().parse().expect("length"));
        while got.len() < head_end + len {
            let n = s.read(&mut buf).await.expect("read");
            assert!(n != 0, "closed before the body ended");
            got.extend_from_slice(&buf[..n]);
        }
        let line = head.lines().next().unwrap_or_default().to_owned();
        let body = String::from_utf8_lossy(&got[head_end..head_end + len]).to_string();
        let out = if line.starts_with(&want) {
            answer
        } else {
            reply(
                "500 Internal Server Error",
                &format!(r#"{{"message":"expected {want}"}}"#),
            )
        };
        seen.push(Seen { line, body });
        if let Some(n) = hold {
            pending.push((n, s, out));
            continue;
        }
        s.write_all(out.as_bytes()).await.expect("write");
        s.shutdown().await.ok();
        let mut still = Vec::new();
        for (n, mut held, out) in pending.drain(..) {
            if n <= 1 {
                // The client may have given up on it already.
                let _ = held.write_all(out.as_bytes()).await;
                held.shutdown().await.ok();
            } else {
                still.push((n - 1, held, out));
            }
        }
        pending = still;
    }
    for (_, mut held, out) in pending {
        let _ = held.write_all(out.as_bytes()).await;
        held.shutdown().await.ok();
    }
    seen
}

pub(crate) fn engine_with(
    script: Vec<(String, String)>,
) -> (
    tempfile::TempDir,
    Engine,
    tokio::task::JoinHandle<Vec<Seen>>,
) {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("engine.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let server = tokio::spawn(fake_engine(listener, script));
    let engine = Engine::at(&path, Duration::from_secs(5));
    (dir, engine, server)
}

pub(crate) fn step(prefix: &str, status: &str, body: &str) -> (String, String) {
    (prefix.to_owned(), reply(status, body))
}

/// A step answered only after `after` later steps were answered.
pub(crate) fn held(prefix: &str, after: usize, status: &str, body: &str) -> (String, String) {
    held_raw(prefix, after, reply(status, body))
}

/// [`held`] with a whole raw `answer` (head and body).
pub(crate) fn held_raw(prefix: &str, after: usize, answer: String) -> (String, String) {
    (format!("{HELD}{after}:{prefix}"), answer)
}
