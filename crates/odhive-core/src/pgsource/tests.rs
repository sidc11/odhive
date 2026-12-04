use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use super::*;

fn project(container: Option<&str>) -> ProjectConfig {
    let mut p = ProjectConfig::new("shop", "odoo-19");
    p.postgres.container = container.map(str::to_owned);
    p
}

fn on(socket: &Path) -> ContainerSettings {
    ContainerSettings {
        enabled: true,
        socket: Some(socket.to_path_buf()),
        ..ContainerSettings::default()
    }
}

fn reply(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Answers each request with the first answer whose prefix matches.
async fn fake_engine(
    listener: UnixListener,
    answers: Vec<(&'static str, String)>,
    calls: usize,
) -> Vec<String> {
    let mut seen = Vec::new();
    for _ in 0..calls {
        let (mut s, _) = listener.accept().await.expect("accept");
        let mut got = Vec::new();
        let mut buf = vec![0u8; 8192];
        while !got.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut buf).await.expect("read");
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        let line = String::from_utf8_lossy(&got)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned();
        let out = answers
            .iter()
            .find(|(p, _)| line.starts_with(p))
            .map_or_else(
                || reply("404 Not Found", r#"{"message":"no"}"#),
                |a| a.1.clone(),
            );
        s.write_all(out.as_bytes()).await.expect("write");
        s.shutdown().await.ok();
        seen.push(line);
    }
    seen
}

fn inspect(port: u16) -> String {
    json!({
        "Id": "c0ffee",
        "State": { "Status": "running" },
        "Config": { "Labels": postgres::labels("shop", 17) },
        "HostConfig": { "PortBindings": {
            "5432/tcp": [{ "HostIp": "127.0.0.1", "HostPort": port.to_string() }]
        }}
    })
    .to_string()
}

#[tokio::test]
async fn a_project_on_this_machine_never_touches_the_engine() {
    let dir = tempfile::tempdir().expect("tmp");
    let sock = dir.path().join("e.sock");
    let listener = UnixListener::bind(&sock).expect("bind");
    let mut p = project(None);
    p.odoo_options.0.insert("db_host".into(), "/srv/pg".into());
    let settings = on(&sock);
    assert!(
        connection(&settings, dir.path(), &p)
            .await
            .expect("ok")
            .is_none()
    );
    assert!(
        ensure_ready(&settings, dir.path(), &p, Duration::from_secs(1))
            .await
            .expect("ok")
            .is_none()
    );
    let t = target(&settings, dir.path(), &p).await.expect("target");
    assert_eq!(t.socket_dirs, [std::path::PathBuf::from("/srv/pg")]);
    let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err(), "nothing may connect to the engine");
}

#[tokio::test]
async fn a_container_project_with_the_feature_off_says_so() {
    let dir = tempfile::tempdir().expect("tmp");
    let p = project(Some("shop"));
    let err = connection(&ContainerSettings::default(), dir.path(), &p)
        .await
        .expect_err("off");
    assert!(
        matches!(&err, PgSourceError::Container { name, source: ContainerError::Disabled } if name == "shop"),
        "{err:?}"
    );
    let check = failure_check(&err);
    assert_eq!(check.status, Status::Error);
    assert!(check.summary.contains("shop"), "{}", check.summary);
    assert!(check.fix.expect("fix").text.contains("Settings"));
}

#[tokio::test]
async fn the_target_points_at_the_container_port_on_loopback() {
    let dir = tempfile::tempdir().expect("tmp");
    let sock = dir.path().join("e.sock");
    let listener = UnixListener::bind(&sock).expect("bind");
    let server = tokio::spawn(fake_engine(
        listener,
        vec![
            ("GET /v1.41/_ping", reply("200 OK", "OK")),
            (
                "GET /v1.41/containers/odhive-pg-shop/json",
                reply("200 OK", &inspect(15433)),
            ),
        ],
        2,
    ));
    let pw = postgres::load_or_create_password(dir.path(), "shop").expect("pw");
    let mut p = project(Some("shop"));
    p.env.0.insert("PGHOST".into(), "/run/elsewhere".into());
    let t = target(&on(&sock), dir.path(), &p).await.expect("target");
    assert_eq!(t.host.as_deref(), Some(postgres::HOST));
    assert!(t.socket_dirs.is_empty());
    assert_eq!(t.port, 15433);
    assert_eq!(t.user.as_deref(), Some("odoo"));
    assert_eq!(t.password.as_deref(), Some(pw.expose()));
    server.await.expect("server");
    // Nothing is written into the project itself.
    assert!(p.odoo_options.get("db_password").is_none());
}

#[tokio::test]
async fn start_waits_and_reports_a_server_that_never_comes_up() {
    let dir = tempfile::tempdir().expect("tmp");
    let sock = dir.path().join("e.sock");
    let listener = UnixListener::bind(&sock).expect("bind");
    // A port nothing listens on.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        l.local_addr().expect("addr").port()
    };
    let server = tokio::spawn(fake_engine(
        listener,
        vec![
            ("GET /v1.41/_ping", reply("200 OK", "OK")),
            (
                "GET /v1.41/containers/odhive-pg-shop/json",
                reply("200 OK", &inspect(port)),
            ),
            (
                "POST /v1.41/containers/c0ffee/start",
                reply("204 No Content", ""),
            ),
        ],
        4,
    ));
    postgres::load_or_create_password(dir.path(), "shop").expect("pw");
    let err = ensure_ready(
        &on(&sock),
        dir.path(),
        &project(Some("shop")),
        Duration::from_millis(600),
    )
    .await
    .expect_err("not ready");
    assert!(matches!(err, PgSourceError::NotReady { .. }), "{err:?}");
    assert!(err.to_string().contains("not ready after"), "{err}");
    let seen = server.await.expect("server");
    assert!(
        seen[2].starts_with("POST /v1.41/containers/c0ffee/start"),
        "{seen:?}"
    );
}

#[tokio::test]
async fn waiting_retries_until_ready_and_stops_on_a_hard_failure() {
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let r = wait_until(
        move || {
            let i = c.fetch_add(1, Ordering::SeqCst);
            async move {
                if i < 3 {
                    Probe::Retry("starting up".into())
                } else {
                    Probe::Ready
                }
            }
        },
        Duration::from_secs(5),
        Duration::from_millis(1),
    )
    .await;
    assert_eq!(r, Ok(()));
    assert_eq!(n.load(Ordering::SeqCst), 4);

    let r = wait_until(
        || async { Probe::Fail("the server rejected the stored password".into()) },
        Duration::from_secs(5),
        Duration::from_millis(1),
    )
    .await;
    assert_eq!(r, Err("the server rejected the stored password".into()));

    let r = wait_until(
        || async { Probe::Retry("connection refused".into()) },
        Duration::from_millis(20),
        Duration::from_millis(5),
    )
    .await;
    assert!(r.expect_err("timeout").contains("connection refused"));
}

#[test]
fn login_refusals_split_into_retry_and_fail() {
    let refused = |why| ConnectError::Refused {
        label: "127.0.0.1:15432".into(),
        why,
    };
    assert!(matches!(
        classify(refused(Refusal::Other(
            "the database system is starting up".into()
        ))),
        Probe::Retry(_)
    ));
    assert!(matches!(
        classify(ConnectError::Unreachable(vec![])),
        Probe::Retry(_)
    ));
    for why in [
        Refusal::NeedsPassword,
        Refusal::WrongPassword,
        Refusal::NoRole("x".into()),
    ] {
        assert!(matches!(classify(refused(why)), Probe::Fail(_)));
    }
    assert!(matches!(
        classify(ConnectError::Tls(crate::db::SslMode::Require)),
        Probe::Fail(_)
    ));
}

#[test]
fn local_clients_must_be_at_least_the_server_version() {
    assert!(!local_client_fits(None, Some(17)));
    assert!(local_client_fits(Some((17, 6)), Some(17)));
    assert!(local_client_fits(Some((18, 0)), Some(16)));
    assert!(!local_client_fits(Some((16, 10)), Some(17)));
    assert!(local_client_fits(Some((16, 10)), None));
}
