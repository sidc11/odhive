use std::time::Duration;

use tokio::sync::mpsc;

use super::*;
use crate::container::fake::{engine_with, reply};

fn frame(kind: u8, text: &str) -> Vec<u8> {
    let mut f = vec![kind, 0, 0, 0];
    f.extend_from_slice(&u32::try_from(text.len()).unwrap().to_be_bytes());
    f.extend_from_slice(text.as_bytes());
    f
}

fn chunked(body: &[u8], size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for c in body.chunks(size) {
        out.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
        out.extend_from_slice(c);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

/// Feeds `data` `step` bytes at a time.
fn decode(chunked: bool, data: &[u8], step: usize) -> Vec<(LogStream, String)> {
    let mut d = LogDecoder::new(chunked);
    let mut out = Vec::new();
    for piece in data.chunks(step) {
        d.feed(piece, &mut out).unwrap();
    }
    d.finish(&mut out);
    out
}

fn frames() -> Vec<u8> {
    let mut body = frame(2, "INFO odoo: starting\nINFO odoo: HTTP ");
    body.extend(frame(1, "print from an addon\r\n"));
    body.extend(frame(2, "service running\n"));
    body.extend(frame(2, "no line end"));
    body
}

fn expected() -> Vec<(LogStream, String)> {
    vec![
        (LogStream::Stderr, "INFO odoo: starting".into()),
        (LogStream::Stdout, "print from an addon".into()),
        (LogStream::Stderr, "INFO odoo: HTTP service running".into()),
        (LogStream::Stderr, "no line end".into()),
    ]
}

#[test]
fn frames_become_lines_per_stream_however_the_bytes_arrive() {
    let body = frames();
    for step in [1, 3, 7, 8, 9, 64, 4096] {
        assert_eq!(decode(false, &body, step), expected(), "step {step}");
    }
}

#[test]
fn chunked_frames_decode_the_same() {
    let body = frames();
    for size in [1, 5, 8, 13, 1000] {
        let data = chunked(&body, size);
        for step in [1, 2, 11, 4096] {
            assert_eq!(decode(true, &data, step), expected(), "{size}/{step}");
        }
    }
    let mut d = LogDecoder::new(true);
    d.feed(&chunked(b"", 1), &mut Vec::new()).unwrap();
    assert!(d.done(), "the last chunk ends the answer");
}

#[test]
fn an_unframed_body_is_plain_text() {
    let out = decode(false, b"Odoo with a tty\nsecond\n", 3);
    assert_eq!(
        out,
        vec![
            (LogStream::Stderr, "Odoo with a tty".into()),
            (LogStream::Stderr, "second".into())
        ]
    );
    assert_eq!(
        decode(false, b"short", 1),
        vec![(LogStream::Stderr, "short".into())],
        "less than a header"
    );
}

#[test]
fn bad_bodies_are_refused() {
    let mut body = frame(2, "ok\n");
    body.extend_from_slice(&[7, 1, 0, 0, 0, 0, 0, 1, b'x']);
    let mut d = LogDecoder::new(false);
    assert!(d.feed(&body, &mut Vec::new()).is_err(), "bad header later");
    let mut d = LogDecoder::new(true);
    assert!(
        d.feed(b"zz\r\n", &mut Vec::new()).is_err(),
        "bad chunk size"
    );
    let mut d = LogDecoder::new(true);
    assert!(
        d.feed(&[b'1'; 2000], &mut Vec::new()).is_err(),
        "endless size line"
    );
}

#[test]
fn an_endless_line_comes_in_pieces() {
    let long = "x".repeat(MAX_LINE_BYTES * 2 + 10);
    let out = decode(false, &frame(2, &format!("{long}\n")), 4096);
    let sizes: Vec<usize> = out.iter().map(|(_, l)| l.len()).collect();
    assert_eq!(sizes, [MAX_LINE_BYTES, MAX_LINE_BYTES, 10]);
}

fn follow_reply(body: &[u8]) -> String {
    let mut head = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.multiplexed-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    head.push_str(&String::from_utf8(chunked(body, 10)).unwrap());
    head
}

#[tokio::test]
async fn follow_reads_until_the_engine_ends_the_answer() {
    let path = "GET /v1.41/containers/c0ffee/logs?follow=1&stdout=1&stderr=1 ";
    let (_d, engine, server) = engine_with(vec![(path.into(), follow_reply(&frames()))]);
    let f = open(&engine, "c0ffee").await.unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let n = tokio::time::timeout(Duration::from_secs(5), f.run(tx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 4);
    let mut got = Vec::new();
    while let Some(l) = rx.recv().await {
        got.push(l);
    }
    assert_eq!(got, expected());
    let seen = server.await.unwrap();
    assert!(seen[0].line.starts_with(path), "{}", seen[0].line);
}

#[tokio::test]
async fn an_engine_refusal_is_its_message() {
    let (_d, engine, server) = engine_with(vec![(
        "GET /v1.41/containers/c0ffee/logs?follow=1".into(),
        reply("404 Not Found", r#"{"message":"no such container"}"#),
    )]);
    let f = open(&engine, "c0ffee").await.unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = f.run(tx).await.unwrap_err();
    assert!(err.to_string().contains("no such container"), "{err}");
    server.await.unwrap();
}

#[tokio::test]
async fn bad_ids_never_reach_the_engine() {
    let (_d, engine, server) = engine_with(Vec::new());
    for id in ["", "../images", "c0 ffee", "a?b"] {
        assert!(matches!(
            open(&engine, id).await,
            Err(ContainerError::Invalid(_))
        ));
    }
    assert!(server.await.unwrap().is_empty());
}

#[tokio::test]
async fn nobody_listening_stops_the_follow() {
    let (_d, engine, server) = engine_with(vec![(
        "GET /v1.41/containers/c0ffee/logs?follow=1".into(),
        follow_reply(&frames()),
    )]);
    let f = open(&engine, "c0ffee").await.unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    drop(rx);
    assert_eq!(f.run(tx).await.unwrap(), 0);
    server.await.unwrap();
}
