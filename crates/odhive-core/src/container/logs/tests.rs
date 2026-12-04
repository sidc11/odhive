use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use super::*;
use crate::container::postgres::labels;

fn frame(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![kind, 0, 0, 0];
    f.extend_from_slice(&u32::try_from(data.len()).expect("len").to_be_bytes());
    f.extend_from_slice(data);
    f
}

#[test]
fn times_are_read_in_utc() {
    assert_eq!(
        parse_time("1970-01-01T00:00:00Z"),
        Some(LogTime { secs: 0, nanos: 0 })
    );
    assert_eq!(
        parse_time("2026-12-04T10:00:00.123456789Z"),
        Some(LogTime {
            secs: 1_796_378_400,
            nanos: 123_456_789
        })
    );
    // Podman trims trailing zeros; an offset is moved to UTC.
    assert_eq!(
        parse_time("2026-12-04T10:00:00.5Z").map(|t| t.nanos),
        Some(500_000_000)
    );
    assert_eq!(
        parse_time("2026-12-04T11:00:00+01:00"),
        parse_time("2026-12-04T10:00:00Z")
    );
    assert_eq!(
        parse_time("2026-12-04T10:00:00.250Z").map(LogTime::unix_millis),
        Some(1_796_378_400_250)
    );
    for bad in [
        "",
        "2026-12-04",
        "2026-13-04T10:00:00Z",
        "2026-12-04T10:00:00",
        "2026-12-04T10:00:00.Z",
        "2026-12-04T10:00:00.1234567890Z",
        "2026-12-04 10:00:00Z",
        "x026-12-04T10:00:00Z",
    ] {
        assert_eq!(parse_time(bad), None, "{bad}");
    }
}

#[test]
fn framed_and_plain_bodies_give_lines() {
    let mut body = frame(
        2,
        b"2026-12-04T10:00:00.000000001Z 2026-12-04 10:00:00.000 UTC [1] LOG:  starting\n",
    );
    body.extend(frame(1, b"2026-12-04T10:00:01Z initdb: done\r\n"));
    body.extend(frame(2, b"no time here\n"));
    let lines = parse_body(&body);
    assert_eq!(lines.len(), 3);
    assert_eq!(
        lines[0].time,
        Some(LogTime {
            secs: 1_796_378_400,
            nanos: 1
        })
    );
    assert_eq!(
        lines[0].text,
        "2026-12-04 10:00:00.000 UTC [1] LOG:  starting"
    );
    assert_eq!(lines[1].text, "initdb: done");
    assert_eq!(lines[2].time, None);
    assert_eq!(lines[2].text, "no time here");

    // A TTY container's log is not framed.
    let plain = parse_body(b"2026-12-04T10:00:00Z hello\n");
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].text, "hello");
    assert!(parse_body(b"").is_empty());
}

#[test]
fn the_request_never_follows() {
    assert_eq!(
        logs_path("c0ffee", None, 2000),
        "/containers/c0ffee/logs?stdout=1&stderr=1&timestamps=1&tail=2000"
    );
    assert_eq!(
        logs_path("c0ffee", Some(1_796_378_400), 5000),
        "/containers/c0ffee/logs?stdout=1&stderr=1&timestamps=1&tail=5000&since=1796378400"
    );
    assert!(!logs_path("c0ffee", Some(-5), 1).contains("follow"));
    assert!(logs_path("c0ffee", Some(-5), 1).ends_with("since=0"));
}

/// Answers one inspect and, when `labels_ok`, one logs request.
async fn fake(listener: UnixListener, labels_ok: bool) -> Vec<String> {
    let mut seen = Vec::new();
    let rounds = if labels_ok { 2 } else { 1 };
    for i in 0..rounds {
        let (mut s, _) = listener.accept().await.expect("accept");
        let mut got = Vec::new();
        let mut buf = vec![0u8; 4096];
        while !got.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut buf).await.expect("read");
            assert!(n != 0);
            got.extend_from_slice(&buf[..n]);
        }
        seen.push(
            String::from_utf8_lossy(&got)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned(),
        );
        let body: Vec<u8> = if i == 0 {
            let l = if labels_ok {
                json!(labels("shop", 17))
            } else {
                json!({ "other": "x" })
            };
            json!({
                "Id": "c0ffee",
                "State": { "Status": "running" },
                "Config": { "Labels": l },
                "HostConfig": { "PortBindings": {} }
            })
            .to_string()
            .into_bytes()
        } else {
            frame(2, b"2026-12-04T10:00:00Z LOG: ready\n")
        };
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend(body);
        s.write_all(&out).await.expect("write");
        s.shutdown().await.ok();
    }
    seen
}

#[tokio::test]
async fn reads_only_our_container() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let server = tokio::spawn(fake(UnixListener::bind(&path).expect("bind"), true));
    let engine = Engine::at(&path, Duration::from_secs(5));
    let lines = read(&engine, "shop", Some(10), 50).await.expect("read");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "LOG: ready");
    let seen = server.await.expect("server");
    assert!(seen[0].starts_with("GET /v1.41/containers/odhive-pg-shop/json "));
    assert!(
        seen[1].starts_with(
            "GET /v1.41/containers/c0ffee/logs?stdout=1&stderr=1&timestamps=1&tail=50&since=10 "
        ),
        "{}",
        seen[1]
    );

    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let server = tokio::spawn(fake(UnixListener::bind(&path).expect("bind"), false));
    let engine = Engine::at(&path, Duration::from_secs(5));
    let err = read(&engine, "shop", None, 50).await.expect_err("foreign");
    assert!(matches!(err, ContainerError::NotOurs(_)), "{err:?}");
    // No logs request was made.
    assert_eq!(server.await.expect("server").len(), 1);
}
