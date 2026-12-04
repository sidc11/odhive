use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use super::*;
use crate::container::postgres::{
    PgContainer, connection_for, labels, load_or_create_password, volume_name,
};

fn frame(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![kind, 0, 0, 0];
    f.extend_from_slice(&u32::try_from(data.len()).expect("len").to_be_bytes());
    f.extend_from_slice(data);
    f
}

fn reply(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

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
    (head.lines().next().unwrap_or_default().to_owned(), body)
}

/// One tool run: inspect → exec create → start (stdin echoed back as
/// "got:<stdin>" on stdout, a line on stderr) → exec inspect. Returns the
/// exec create body.
async fn fake_tool(listener: UnixListener, exit: i64) -> String {
    let (mut s, _) = listener.accept().await.expect("accept");
    let (line, _) = read_request(&mut s).await;
    assert!(
        line.starts_with("GET /v1.41/containers/odhive-pg-shop/json "),
        "{line}"
    );
    let inspect = json!({
        "Id": "c0ffee",
        "State": { "Status": "running" },
        "Config": { "Labels": labels("shop", 17) },
        "HostConfig": { "PortBindings": {
            "5432/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "15432" }]
        } }
    });
    s.write_all(&reply("200 OK", &inspect.to_string()))
        .await
        .expect("write");
    s.shutdown().await.ok();

    let (mut s, _) = listener.accept().await.expect("accept");
    let (line, create) = read_request(&mut s).await;
    assert!(
        line.starts_with("POST /v1.41/containers/c0ffee/exec "),
        "{line}"
    );
    s.write_all(&reply("201 Created", r#"{"Id":"abc123"}"#))
        .await
        .expect("write");
    s.shutdown().await.ok();

    let (mut s, _) = listener.accept().await.expect("accept");
    let _ = read_request(&mut s).await;
    s.write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n")
        .await
        .expect("write");
    let v: serde_json::Value = serde_json::from_str(&create).expect("json");
    let mut input = Vec::new();
    if v["AttachStdin"] == true {
        s.read_to_end(&mut input).await.expect("stdin");
    }
    let mut out = frame(1, b"got:");
    out.extend(frame(1, &input));
    out.extend(frame(2, b"pg_tool: a notice\n"));
    s.write_all(&out).await.expect("write");
    s.shutdown().await.ok();

    let (mut s, _) = listener.accept().await.expect("accept");
    let (line, _) = read_request(&mut s).await;
    assert!(line.starts_with("GET /v1.41/exec/abc123/json "), "{line}");
    s.write_all(&reply(
        "200 OK",
        &format!(r#"{{"ExitCode":{exit},"Running":false}}"#),
    ))
    .await
    .expect("write");
    s.shutdown().await.ok();
    create
}

fn conn(dir: &Path) -> PgConnection {
    load_or_create_password(dir, "shop").expect("pw");
    let c = PgContainer {
        name: "shop".into(),
        id: "c0ffee".into(),
        major: Some(17),
        state: "running".into(),
        port: Some(15432),
        loopback_only: true,
        volume: volume_name("shop"),
    };
    connection_for(&c, dir).expect("conn")
}

fn local(version: Option<(u32, u32)>) -> PgTools {
    PgTools {
        createdb: PathBuf::from("/usr/bin/createdb"),
        psql: PathBuf::from("/usr/bin/psql"),
        pg_restore: PathBuf::from("/usr/bin/pg_restore"),
        pg_dump: PathBuf::from("/usr/bin/pg_dump"),
        psql_version: version,
    }
}

fn tools_at(path: &Path, dir: &Path) -> ContainerTools {
    ContainerTools {
        engine: Engine::at(path, Duration::from_secs(5)),
        conn: conn(dir),
        psql_version: Some((17, 6)),
    }
}

#[tokio::test]
async fn local_tools_are_used_unless_the_container_needs_its_own() {
    let dir = tempfile::tempdir().expect("tmp");
    // Off: the engine is never reached, so choosing it fails with Disabled.
    let off = ContainerSettings::default();

    let c = PgClient::choose(Ok(local(Some((16, 4)))), None, &off)
        .await
        .expect("no container");
    assert!(!c.in_container());
    let missing = PgClient::choose(Err(RestoreError::MissingTool { name: "psql" }), None, &off)
        .await
        .expect_err("missing");
    assert!(matches!(missing, RestoreError::MissingTool { .. }));

    // Local 17.6 serves a 17 server: no engine call.
    let c = PgClient::choose(Ok(local(Some((17, 6)))), Some(conn(dir.path())), &off)
        .await
        .expect("fits");
    assert!(!c.in_container());
    assert_eq!(c.psql_version(), Some((17, 6)));

    // Older or missing local tools: the container's (the engine is asked).
    for l in [
        Ok(local(Some((16, 10)))),
        Ok(local(None)),
        Err(RestoreError::MissingTool { name: "psql" }),
    ] {
        let e = PgClient::choose(l, Some(conn(dir.path())), &off)
            .await
            .expect_err("engine off");
        assert!(
            matches!(e, RestoreError::Container(ContainerError::Disabled)),
            "{e:?}"
        );
    }
}

#[tokio::test]
async fn a_file_is_streamed_in_and_output_lines_are_reported() {
    let dir = tempfile::tempdir().expect("tmp");
    let sock = dir.path().join("e.sock");
    let server = tokio::spawn(fake_tool(UnixListener::bind(&sock).expect("bind"), 0));
    let tools = tools_at(&sock, dir.path());
    let dump = dir.path().join("in.sql");
    std::fs::write(&dump, "SELECT 1;\n").expect("write");
    let mut lines = Vec::new();
    let done = tools
        .run(
            PgTool::Psql,
            &["-f".into(), "-".into()],
            ToolInput::File(&dump),
            ToolOutput::Lines,
            &mut |l| lines.push(l),
        )
        .await
        .expect("run");
    assert!(done.success());
    assert_eq!(lines, ["got:SELECT 1;", "pg_tool: a notice"]);
    assert_eq!(done.tail, "got:SELECT 1;\npg_tool: a notice");
    let create: serde_json::Value =
        serde_json::from_str(&server.await.expect("server")).expect("json");
    assert_eq!(create["Cmd"], json!(["psql", "-f", "-"]));
    assert_eq!(create["User"], "postgres");
}

#[tokio::test]
async fn stdout_goes_to_a_new_private_file() {
    let dir = tempfile::tempdir().expect("tmp");
    let sock = dir.path().join("e.sock");
    let server = tokio::spawn(fake_tool(UnixListener::bind(&sock).expect("bind"), 1));
    let tools = tools_at(&sock, dir.path());
    let out = dir.path().join("x.dump");
    let mut lines = Vec::new();
    let done = tools
        .run(
            PgTool::PgDump,
            &["--format=custom".into(), "--dbname=shop".into()],
            ToolInput::Bytes(b"in"),
            ToolOutput::File(&out),
            &mut |l| lines.push(l),
        )
        .await
        .expect("run");
    server.await.expect("server");
    assert!(!done.success());
    assert_eq!(done.exit_code(), Some(1));
    assert_eq!(std::fs::read(&out).expect("read"), b"got:in");
    let mode = std::fs::metadata(&out).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    // Only stderr is reported: stdout is the archive.
    assert_eq!(lines, ["pg_tool: a notice"]);

    // An existing file is never overwritten (no engine call is made).
    let e = tools
        .run(
            PgTool::PgDump,
            &[],
            ToolInput::None,
            ToolOutput::File(&out),
            &mut |_| {},
        )
        .await
        .expect_err("exists");
    assert!(matches!(e, ContainerError::Io { .. }), "{e:?}");
}

#[tokio::test]
async fn restrict_support_follows_the_psql_version() {
    let dir = tempfile::tempdir().expect("tmp");
    let mut t = tools_at(&dir.path().join("none.sock"), dir.path());
    t.psql_version = Some((17, 5));
    assert!(!PgClient::Container(t.clone()).psql_can_restrict());
    t.psql_version = Some((17, 6));
    let c = PgClient::Container(t);
    assert!(c.psql_can_restrict());
    assert!(c.in_container());
}
