use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use super::*;

fn frame(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![kind, 0, 0, 0];
    f.extend_from_slice(&u32::try_from(data.len()).expect("len").to_be_bytes());
    f.extend_from_slice(data);
    f
}

fn json_reply(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Reads one request; returns its head and body.
async fn read_request(s: &mut UnixStream) -> (String, String) {
    let mut got = Vec::new();
    let mut buf = vec![0u8; 8192];
    let head_end = loop {
        let n = s.read(&mut buf).await.expect("read");
        assert!(n != 0, "closed before head");
        got.extend_from_slice(&buf[..n]);
        if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&got[..head_end]).to_string();
    let len: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .map_or(0, |v| v.trim().parse().expect("len"));
    while got.len() < head_end + len {
        let n = s.read(&mut buf).await.expect("read");
        got.extend_from_slice(&buf[..n]);
    }
    let body = String::from_utf8_lossy(&got[head_end..head_end + len]).to_string();
    (head, body)
}

/// Create → start (echoes stdin to stdout, writes a stderr line) → inspect.
/// Returns the create body and the start head.
async fn fake(listener: UnixListener, with_stdin: bool, exit: i64) -> (String, String) {
    let (mut s, _) = listener.accept().await.expect("accept");
    let (head, create) = read_request(&mut s).await;
    assert!(
        head.starts_with("POST /v1.41/containers/c0ffee/exec "),
        "{head}"
    );
    s.write_all(&json_reply("201 Created", r#"{"Id":"abc123"}"#))
        .await
        .expect("write");
    s.shutdown().await.ok();

    let (mut s, _) = listener.accept().await.expect("accept");
    let (start_head, _) = read_request(&mut s).await;
    // Like the engines: the upgrade is answered first, then stdin is read.
    s.write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n")
        .await
        .expect("write");
    let mut input = Vec::new();
    if with_stdin {
        s.read_to_end(&mut input).await.expect("stdin");
    }
    let mut out = frame(1, b"out:");
    out.extend(frame(1, &input));
    out.extend(frame(2, b"a warning\n"));
    out.extend(frame(1, b":end"));
    s.write_all(&out).await.expect("write");
    s.shutdown().await.ok();

    let (mut s, _) = listener.accept().await.expect("accept");
    let (head, _) = read_request(&mut s).await;
    assert!(head.starts_with("GET /v1.41/exec/abc123/json "), "{head}");
    s.write_all(&json_reply(
        "200 OK",
        &format!(r#"{{"ExitCode":{exit},"Running":false}}"#),
    ))
    .await
    .expect("write");
    s.shutdown().await.ok();
    (create, start_head)
}

fn spec() -> ExecSpec {
    ExecSpec {
        argv: vec!["psql".into(), "-c".into(), "select 1; \\! rm -rf /".into()],
        env: vec!["PGUSER=odoo".into()],
        user: Some("postgres".into()),
    }
}

#[tokio::test]
async fn runs_an_argument_vector_and_splits_the_streams() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let server = tokio::spawn(fake(UnixListener::bind(&path).expect("bind"), true, 0));
    let engine = Engine::at(&path, Duration::from_secs(5));
    let mut out = Vec::new();
    let input = std::io::Cursor::new(b"hello".to_vec());
    let r = run(
        &engine,
        "c0ffee",
        &spec(),
        Some(input),
        &mut out,
        Duration::from_secs(5),
    )
    .await
    .expect("run");
    assert!(r.success());
    assert_eq!(r.stderr, "a warning\n");
    assert_eq!(out, b"out:hello:end");

    let (create, start_head) = server.await.expect("server");
    let v: serde_json::Value = serde_json::from_str(&create).expect("json");
    // The arguments go as a vector, untouched; no shell anywhere.
    assert_eq!(v["Cmd"], json!(["psql", "-c", "select 1; \\! rm -rf /"]));
    assert_eq!(v["Env"], json!(["PGUSER=odoo"]));
    assert_eq!(v["User"], "postgres");
    assert_eq!(v["AttachStdin"], true);
    assert_eq!(v["Tty"], false);
    assert!(start_head.starts_with("POST /v1.41/exec/abc123/start "));
    assert!(start_head.contains("Upgrade: tcp\r\n"), "{start_head}");
}

#[tokio::test]
async fn reports_a_failing_exit_code() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let server = tokio::spawn(fake(UnixListener::bind(&path).expect("bind"), false, 2));
    let engine = Engine::at(&path, Duration::from_secs(5));
    let mut out = Vec::new();
    let r = run(
        &engine,
        "c0ffee",
        &spec(),
        None::<std::io::Cursor<Vec<u8>>>,
        &mut out,
        Duration::from_secs(5),
    )
    .await
    .expect("run");
    assert_eq!(r.exit_code, Some(2));
    assert!(!r.success());
    assert_eq!(out, b"out::end");
    let (create, _) = server.await.expect("server");
    assert!(create.contains(r#""AttachStdin":false"#), "{create}");
}

#[tokio::test]
async fn an_engine_error_on_start_is_reported() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.expect("accept");
        read_request(&mut s).await;
        s.write_all(&json_reply("201 Created", r#"{"Id":"abc"}"#))
            .await
            .expect("write");
        s.shutdown().await.ok();
        let (mut s, _) = listener.accept().await.expect("accept");
        read_request(&mut s).await;
        s.write_all(&json_reply(
            "409 Conflict",
            r#"{"message":"container is not running"}"#,
        ))
        .await
        .expect("write");
        s.shutdown().await.ok();
    });
    let engine = Engine::at(&path, Duration::from_secs(5));
    let mut out = Vec::new();
    let err = run(
        &engine,
        "c0ffee",
        &spec(),
        None::<std::io::Cursor<Vec<u8>>>,
        &mut out,
        Duration::from_secs(5),
    )
    .await
    .expect_err("refused");
    assert!(
        matches!(&err, ContainerError::Api { status: 409, message } if message == "container is not running"),
        "{err:?}"
    );
    server.await.expect("server");
}

#[test]
fn specs_are_checked() {
    let mut s = spec();
    assert!(check_spec(&s).is_ok());
    s.argv = Vec::new();
    assert!(check_spec(&s).is_err());
    for bad in ["", "/bin/sh", "../psql"] {
        s.argv = vec![bad.into()];
        assert!(check_spec(&s).is_err(), "{bad}");
    }
    s.argv = vec!["psql".into(), "a\0b".into()];
    assert!(check_spec(&s).is_err());
    s.argv = vec!["psql".into()];
    for bad in ["NOVALUE", "=x", "A=\0"] {
        s.env = vec![bad.into()];
        assert!(check_spec(&s).is_err(), "{bad}");
    }
}

#[test]
fn frame_headers_are_checked() {
    assert_eq!(
        parse_frame_header([1, 0, 0, 0, 0, 0, 1, 0]).expect("ok"),
        (1, 256)
    );
    assert!(parse_frame_header([3, 0, 0, 0, 0, 0, 0, 1]).is_err());
    assert!(parse_frame_header([1, 1, 0, 0, 0, 0, 0, 1]).is_err());
    assert!(parse_frame_header([1, 0, 0, 0, 0xff, 0, 0, 0]).is_err());
}

#[test]
fn exec_ids_must_be_hex() {
    assert_eq!(parse_exec_id(br#"{"Id":"ab12"}"#).expect("id"), "ab12");
    for bad in [r#"{"Id":""}"#, r#"{"Id":"../x"}"#, r#"{"Id":"a b"}"#, "{}"] {
        assert!(parse_exec_id(bad.as_bytes()).is_err(), "{bad}");
    }
    assert_eq!(
        parse_exit_code(br#"{"ExitCode":0,"Running":true}"#).expect("x"),
        None
    );
}

/// Without stdin the client must not half-close the upgraded connection
/// while the program runs: rootless Podman (4.9) forwards that EOF to conmon
/// as "stdin closed" and, when the program has already ended, resets the
/// connection before the output arrives.
#[tokio::test]
async fn without_stdin_the_connection_stays_open_until_the_output_ends() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.expect("accept");
        let (_, create) = read_request(&mut s).await;
        s.write_all(&json_reply("201 Created", r#"{"Id":"abc123"}"#))
            .await
            .expect("write");
        s.shutdown().await.ok();

        let (mut s, _) = listener.accept().await.expect("accept");
        read_request(&mut s).await;
        s.write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n")
            .await
            .expect("write");
        // Nothing (no EOF either) may come from the client while it runs.
        let mut byte = [0u8; 1];
        let early = tokio::time::timeout(Duration::from_millis(300), s.read(&mut byte)).await;
        let half_closed = matches!(early, Ok(Ok(0)));
        s.write_all(&frame(1, b"dump")).await.expect("write");
        s.shutdown().await.ok();

        let (mut s, _) = listener.accept().await.expect("accept");
        read_request(&mut s).await;
        s.write_all(&json_reply("200 OK", r#"{"ExitCode":0,"Running":false}"#))
            .await
            .expect("write");
        s.shutdown().await.ok();
        (create, half_closed)
    });
    let engine = Engine::at(&path, Duration::from_secs(5));
    let mut out = Vec::new();
    let r = run(
        &engine,
        "c0ffee",
        &spec(),
        None::<&'static [u8]>,
        &mut out,
        Duration::from_secs(5),
    )
    .await
    .expect("run");
    assert!(r.success());
    assert_eq!(out, b"dump");
    let (create, half_closed) = server.await.expect("server");
    let v: serde_json::Value = serde_json::from_str(&create).expect("json");
    assert_eq!(v["AttachStdin"], false);
    assert!(!half_closed, "stdin closed although none was attached");
}

/// A fake start that reads only the first bytes of stdin, sends `frames`
/// and closes with the rest of our input unread (a reset on our side, as
/// rootless Podman does when the program exits early), then answers the
/// inspect with exit code 0.
async fn early_exit(listener: UnixListener, frames: Vec<u8>) {
    let (mut s, _) = listener.accept().await.expect("accept");
    read_request(&mut s).await;
    s.write_all(&json_reply("201 Created", r#"{"Id":"abc123"}"#))
        .await
        .expect("write");
    s.shutdown().await.ok();

    let (mut s, _) = listener.accept().await.expect("accept");
    read_request(&mut s).await;
    s.write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n")
        .await
        .expect("write");
    let mut first = [0u8; 16];
    s.read_exact(&mut first).await.expect("stdin");
    s.write_all(&frames).await.expect("write");
    // Let our input pile up unread, then close: the client sees a reset.
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(s);

    if let Ok(Ok((mut s, _))) =
        tokio::time::timeout(Duration::from_secs(2), listener.accept()).await
    {
        read_request(&mut s).await;
        s.write_all(&json_reply("200 OK", r#"{"ExitCode":0,"Running":false}"#))
            .await
            .expect("write");
        s.shutdown().await.ok();
    }
}

#[tokio::test]
async fn a_program_that_exits_before_reading_all_its_stdin_still_succeeds() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let mut frames = frame(1, b"toc line 1\n");
    frames.extend(frame(1, b"toc line 2\n"));
    let server = tokio::spawn(early_exit(listener, frames));
    let engine = Engine::at(&path, Duration::from_secs(5));
    let mut out = Vec::new();
    // Far more than the socket buffers hold: most of it is never read.
    let input = std::io::Cursor::new(vec![b'x'; 8 << 20]);
    let r = run(
        &engine,
        "c0ffee",
        &spec(),
        Some(input),
        &mut out,
        Duration::from_secs(5),
    )
    .await
    .expect("an early exit is not a transport error");
    assert!(r.success());
    assert_eq!(out, b"toc line 1\ntoc line 2\n");
    server.await.expect("server");
}

#[tokio::test]
async fn a_reset_inside_a_frame_is_still_an_error() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let mut frames = frame(1, b"complete\n");
    // A frame announcing 100 bytes, cut after 3.
    frames.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 100, b'a', b'b', b'c']);
    let server = tokio::spawn(early_exit(listener, frames));
    let engine = Engine::at(&path, Duration::from_secs(5));
    let mut out = Vec::new();
    let input = std::io::Cursor::new(vec![b'x'; 8 << 20]);
    let r = run(
        &engine,
        "c0ffee",
        &spec(),
        Some(input),
        &mut out,
        Duration::from_secs(5),
    )
    .await;
    assert!(r.is_err(), "a cut frame must fail: {r:?}");
    server.await.expect("server");
}

/// Create → start (one stdout frame, then closed) → one inspect per entry
/// of `inspects`. Returns how many inspects were asked for.
async fn late_exit(listener: UnixListener, inspects: Vec<&'static str>) -> usize {
    let (mut s, _) = listener.accept().await.expect("accept");
    read_request(&mut s).await;
    s.write_all(&json_reply("201 Created", r#"{"Id":"abc123"}"#))
        .await
        .expect("write");
    s.shutdown().await.ok();

    let (mut s, _) = listener.accept().await.expect("accept");
    read_request(&mut s).await;
    s.write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n")
        .await
        .expect("write");
    s.write_all(&frame(1, b"done\n")).await.expect("write");
    drop(s);

    let mut asked = 0;
    for body in inspects {
        let Ok(Ok((mut s, _))) =
            tokio::time::timeout(Duration::from_secs(1), listener.accept()).await
        else {
            break;
        };
        let (head, _) = read_request(&mut s).await;
        assert!(head.starts_with("GET /v1.41/exec/abc123/json "), "{head}");
        asked += 1;
        s.write_all(&json_reply("200 OK", body))
            .await
            .expect("write");
        s.shutdown().await.ok();
    }
    asked
}

#[tokio::test]
async fn an_exit_the_engine_records_after_the_output_ended_is_waited_for() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    // Rootless Podman after a reset: the stream has ended, the exec is still
    // "running" until Podman has read conmon's exit status.
    let server = tokio::spawn(late_exit(
        listener,
        vec![
            r#"{"ExitCode":0,"Running":true}"#,
            r#"{"ExitCode":0,"Running":true}"#,
            r#"{"ExitCode":3,"Running":false}"#,
        ],
    ));
    let engine = Engine::at(&path, Duration::from_secs(5));
    let mut out = Vec::new();
    let r = run(
        &engine,
        "c0ffee",
        &spec(),
        None::<std::io::Cursor<Vec<u8>>>,
        &mut out,
        Duration::from_secs(5),
    )
    .await
    .expect("run");
    assert_eq!(r.exit_code, Some(3));
    assert_eq!(out, b"done\n");
    assert_eq!(server.await.expect("server"), 3);
}

#[tokio::test]
async fn a_program_still_running_after_its_output_ended_has_no_exit_code() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("e.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let server = tokio::spawn(late_exit(
        listener,
        vec![r#"{"ExitCode":0,"Running":true}"#; 1000],
    ));
    let engine = Engine::at(&path, Duration::from_secs(5));
    let mut out = Vec::new();
    let started = std::time::Instant::now();
    let r = run(
        &engine,
        "c0ffee",
        &spec(),
        None::<std::io::Cursor<Vec<u8>>>,
        &mut out,
        Duration::from_secs(5),
    )
    .await
    .expect("run");
    assert_eq!(r.exit_code, None);
    assert!(!r.success());
    // Bounded: asked again for EXIT_WAIT, not for ever.
    let took = started.elapsed();
    assert!(took >= EXIT_WAIT - EXIT_POLL, "{took:?}");
    assert!(took < EXIT_WAIT + Duration::from_secs(2), "{took:?}");
    let asked = server.await.expect("server");
    assert!(asked > 2 && asked < 1000, "asked {asked} times");
}
