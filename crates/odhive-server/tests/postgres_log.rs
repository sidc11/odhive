//! `/projects/{name}/postgres/log`: finding, choosing and following the
//! PostgreSQL server log.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use axum::http::StatusCode;
use odhive_core::manager::ManagerOptions;
use odhive_core::pglog::SearchDir;
use odhive_server::service::ServiceOptions;
use serde_json::{Value, json};

mod common;
use common::{Api, Env, PORT};

const URL: &str = "/api/v1/projects/shop/postgres/log";

async fn app(env: &Env, logs: &Path) -> Api {
    app_with_journal(env, logs, None).await
}

/// With the fake journalctl in `journal` (and the unit file
/// `postgresql.service` there), when given.
async fn app_with_journal(env: &Env, logs: &Path, journal: Option<&Path>) -> Api {
    let opts = ServiceOptions {
        pg_log_dirs: vec![SearchDir {
            dir: logs.to_path_buf(),
            prefix: "postgresql",
        }],
        pg_journalctl: journal.map(|d| d.join("journalctl")),
        pg_unit_dirs: journal.map(Path::to_path_buf).into_iter().collect(),
        ..ServiceOptions::default()
    };
    let api = env.app_with(ManagerOptions::default(), opts, PORT);
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    api
}

fn messages(body: &Value) -> Vec<String> {
    body["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(|r| r["message"].as_str().unwrap_or("").to_owned())
        .collect()
}

#[tokio::test]
async fn finds_the_log_then_follows_it_from_next() {
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    let api = app(&env, logs.path()).await;

    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "not_found");
    assert_eq!(body["path"], Value::Null);
    assert!(body["hint"].is_string(), "{body}");

    let path = logs.path().join("postgresql-16-main.log");
    let mut f = fs::File::create(&path).expect("create");
    writeln!(
        f,
        "2026-11-27 10:15:01.123 UTC [42] odoo@shop_main ERROR:  relation \"x\" does not exist"
    )
    .expect("write");
    writeln!(
        f,
        "2026-11-27 10:15:01.123 UTC [42] odoo@shop_main STATEMENT:  SELECT 1"
    )
    .expect("write");

    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok", "{body}");
    assert_eq!(body["path"], path.display().to_string());
    assert_eq!(body["configured"], Value::Null);
    assert_eq!(body["found"], json!([path.display().to_string()]));
    let rec = &body["records"][0];
    assert_eq!(rec["level"], "error");
    assert_eq!(rec["db"], "shop_main");
    assert_eq!(rec["logger"], "postgresql");
    assert_eq!(rec["timestamp"], "2026-11-27T10:15:01.123Z");
    assert_eq!(
        rec["message"],
        "relation \"x\" does not exist\nSTATEMENT:  SELECT 1"
    );
    let stream = body["stream"].clone();
    let next = body["next"].as_u64().expect("next");

    writeln!(
        f,
        "2026-11-27 10:15:02.000 UTC [43] LOG:  checkpoint starting"
    )
    .expect("write");
    // The first poll reads the line, the next one completes the entry.
    api.get(&format!("{URL}?from={next}")).await;
    let (_, body) = api.get(&format!("{URL}?from={next}")).await;
    assert_eq!(body["stream"], stream);
    assert_eq!(messages(&body), ["checkpoint starting"]);
}

#[tokio::test]
async fn a_chosen_file_is_saved_and_bad_paths_are_refused() {
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    let api = app(&env, logs.path()).await;
    let base = fs::canonicalize(logs.path()).expect("canonical");
    let mine = base.join("mine.log");
    fs::write(&mine, "2026-01-01 00:00:00.000 UTC [1] LOG:  hello\n").expect("write");
    let secret = base.join("secret.txt");
    fs::write(&secret, "s3cret\n").expect("write");
    symlink(&secret, base.join("sneaky.log")).expect("symlink");
    fs::create_dir(base.join("dir.log")).expect("mkdir");
    let toml = env.project_dir("shop").join("odhive.toml");
    let before = fs::read_to_string(&toml).expect("read");

    for path in [
        "relative.log".to_owned(),
        format!("{}/../{}/mine.log", base.display(), base.display()),
        secret.display().to_string(),
        base.join("sneaky.log").display().to_string(),
        base.join("dir.log").display().to_string(),
        base.join("missing.log").display().to_string(),
    ] {
        let (status, body) = api.put(URL, json!({ "path": path })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
        assert_eq!(body["error"], "bad_log_path", "{path}");
        assert!(!body.to_string().contains("s3cret"));
    }
    assert_eq!(fs::read_to_string(&toml).expect("read"), before);

    let (status, body) = api
        .put(URL, json!({ "path": mine.display().to_string() }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok");
    assert_eq!(body["configured"], mine.display().to_string());
    assert_eq!(body["records"], json!([]));
    assert!(
        fs::read_to_string(&toml)
            .expect("read")
            .contains("postgres_log")
    );

    let (_, body) = api.get(URL).await;
    assert_eq!(messages(&body), ["hello"]);

    // A configured file that went away is reported, not an error.
    fs::remove_file(&mine).expect("rm");
    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "not_found");

    let (status, body) = api.put(URL, json!({ "path": null })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], Value::Null);
    assert!(
        !fs::read_to_string(&toml)
            .expect("read")
            .contains("postgres_log")
    );
}

#[tokio::test]
async fn an_unreadable_log_gets_a_hint() {
    if odhive_core::platform::effective_uid() == 0 {
        return;
    }
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    let api = app(&env, logs.path()).await;
    let path = logs.path().join("postgresql-16-main.log");
    fs::write(&path, "x\n").expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod");

    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "permission_denied", "{body}");
    assert!(
        body["hint"]
            .as_str()
            .is_some_and(|h| h.contains("postgresql-16-main.log")),
        "{body}"
    );
    assert_eq!(body["records"], json!([]));
}

#[tokio::test]
async fn limit_is_checked_and_unknown_projects_are_404() {
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    let api = app(&env, logs.path()).await;
    let (status, body) = api.get(&format!("{URL}?limit=5001")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _) = api.get(&format!("{URL}?bogus=1")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = api.get("/api/v1/projects/nope/postgres/log").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A folder with the fake journalctl, a `postgresql.service` unit file and
/// a journal of `messages` (by the postgres process, pid 42).
fn fake_journal(messages: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fake-journalctl");
    fs::copy(src, dir.path().join("journalctl")).expect("copy fixture");
    fs::write(dir.path().join("postgresql.service"), "[Unit]\n").expect("unit");
    let mut text = String::new();
    for (i, m) in messages.iter().enumerate() {
        let line = json!({
            "__CURSOR": format!("c{i}"),
            "__REALTIME_TIMESTAMP": "1795288154894026",
            "_PID": "42",
            "PRIORITY": "6",
            "SYSLOG_IDENTIFIER": "postgres",
            "_SYSTEMD_UNIT": "postgresql.service",
            "MESSAGE": m,
        });
        text.push_str(&line.to_string());
        text.push('\n');
    }
    fs::write(dir.path().join("journal.jsonl"), text).expect("journal");
    dir
}

#[tokio::test]
async fn without_log_files_the_journal_is_read() {
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    let journal = fake_journal(&[
        "2026-11-27 10:15:01.123 UTC [42] odoo@shop_main ERROR:  boom",
        "2026-11-27 10:15:01.123 UTC [42] odoo@shop_main STATEMENT:  SELECT 1",
    ]);
    let api = app_with_journal(&env, logs.path(), Some(journal.path())).await;

    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok", "{body}");
    assert_eq!(body["source"], "journal");
    assert_eq!(body["unit"], "postgresql.service");
    assert_eq!(body["path"], Value::Null);
    assert_eq!(messages(&body), ["boom\nSTATEMENT:  SELECT 1"]);
    let rec = &body["records"][0];
    assert_eq!(rec["db"], "shop_main");
    assert_eq!(rec["level"], "error");

    // A log file, once there, is shown instead.
    let file = logs.path().join("postgresql-16-main.log");
    fs::write(&file, "2026-01-01 00:00:00.000 UTC [1] LOG:  from file\n").expect("write");
    let (_, body) = api.get(URL).await;
    assert_eq!(body["source"], "file");
    assert_eq!(body["unit"], Value::Null);
    assert_eq!(messages(&body), ["from file"]);
}

#[tokio::test]
async fn a_journal_the_user_may_not_read_gets_a_hint() {
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    let journal = fake_journal(&["2026-11-27 10:15:01.123 UTC [42] LOG:  hidden"]);
    fs::write(journal.path().join("denied"), "").expect("denied");
    let api = app_with_journal(&env, logs.path(), Some(journal.path())).await;

    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "permission_denied", "{body}");
    assert_eq!(body["source"], "journal");
    assert!(
        body["hint"]
            .as_str()
            .is_some_and(|h| h.contains("systemd-journal")),
        "{body}"
    );
    assert_eq!(body["records"], json!([]));
}

#[tokio::test]
async fn no_unit_file_means_no_journal() {
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    let journal = fake_journal(&["2026-11-27 10:15:01.123 UTC [42] LOG:  x"]);
    fs::remove_file(journal.path().join("postgresql.service")).expect("rm");
    let api = app_with_journal(&env, logs.path(), Some(journal.path())).await;
    let (_, body) = api.get(URL).await;
    assert_eq!(body["status"], "not_found", "{body}");
    assert!(!journal.path().join("calls.txt").exists());
}

/// A fake engine answering ping, the inspect of `odhive-pg-shop` (with
/// OdHive's labels) and its logs: `rounds[i]` for the i-th logs request.
/// Returns the logs request lines it saw.
async fn fake_engine(listener: tokio::net::UnixListener, rounds: Vec<&'static str>) -> Vec<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let labels = odhive_core::container::postgres::labels("shop", 17);
    let mut seen = Vec::new();
    let mut logs = rounds.into_iter();
    loop {
        let (mut s, _) = listener.accept().await.expect("accept");
        let mut got = Vec::new();
        let mut buf = vec![0u8; 4096];
        while !got.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut buf).await.expect("read");
            assert!(n != 0);
            got.extend_from_slice(&buf[..n]);
        }
        let line = String::from_utf8_lossy(&got)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned();
        let body: Vec<u8> = if line.starts_with("GET /v1.41/_ping ") {
            b"OK".to_vec()
        } else if line.starts_with("GET /v1.41/containers/odhive-pg-shop/json ") {
            json!({
                "Id": "c0ffee",
                "State": { "Status": "running" },
                "Config": { "Labels": labels },
                "HostConfig": { "PortBindings": {} }
            })
            .to_string()
            .into_bytes()
        } else if line.starts_with("GET /v1.41/containers/c0ffee/logs?") {
            seen.push(line.clone());
            let text = logs.next().unwrap_or("");
            let mut f = vec![2u8, 0, 0, 0];
            f.extend_from_slice(&u32::try_from(text.len()).expect("len").to_be_bytes());
            f.extend_from_slice(text.as_bytes());
            f
        } else {
            panic!("unexpected request {line}");
        };
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend(body);
        s.write_all(&out).await.expect("write");
        s.shutdown().await.ok();
        if logs.len() == 0 && line.contains("/logs?") {
            return seen;
        }
    }
}

/// Turns containers on (engine at `socket`) and puts project `shop` on
/// OdHive PostgreSQL `shop`.
fn use_container(env: &Env, socket: Option<&Path>) {
    let file = env.paths.config_file();
    let mut cfg = odhive_core::config::GlobalConfig::load(&file)
        .expect("load")
        .expect("exists");
    cfg.containers.enabled = socket.is_some();
    cfg.containers.socket = socket.map(Path::to_path_buf);
    cfg.save(&file).expect("save");
    let toml = env.project_dir("shop").join("odhive.toml");
    let mut text = fs::read_to_string(&toml).expect("read");
    text.push_str("\n[postgres]\ncontainer = \"shop\"\n");
    fs::write(&toml, text).expect("write");
}

#[tokio::test]
async fn a_project_on_a_container_shows_the_containers_log() {
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    // A log file on this machine is not the project's server: not shown.
    fs::write(
        logs.path().join("postgresql-16-main.log"),
        "2026-11-27 10:15:01.123 UTC [42] LOG:  this machine\n",
    )
    .expect("write");
    let api = app(&env, logs.path()).await;
    let socket = env.home.join("engine.sock");
    let server = tokio::spawn(fake_engine(
        tokio::net::UnixListener::bind(&socket).expect("bind"),
        vec![
            "2026-12-04T10:00:00.1Z 2026-12-04 10:00:00.100 UTC [1] LOG:  starting PostgreSQL 17.6\n\
             2026-12-04T10:00:00.2Z PostgreSQL init process complete; ready for start up.\n",
            "2026-12-04T10:00:00.2Z PostgreSQL init process complete; ready for start up.\n\
             2026-12-04T10:00:01Z 2026-12-04 10:00:01.000 UTC [1] LOG:  database system is ready to accept connections\n",
            // Nothing new: the last entry is complete.
            "",
        ],
    ));
    use_container(&env, Some(&socket));

    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok", "{body}");
    assert_eq!(body["source"], "container");
    assert_eq!(body["container"], "shop");
    assert_eq!(body["path"], Value::Null);
    let next = body["next"].as_u64().expect("next");

    // Polls closer than the minimum interval do not reach the engine.
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let (status, body) = api.get(&format!("{URL}?from=1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(messages(&body).len(), 2, "{body}");
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let (status, body) = api.get(&format!("{URL}?from=1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let all = messages(&body);
    assert_eq!(all.len(), 3, "{body}");
    assert!(all[0].contains("starting PostgreSQL 17.6"), "{all:?}");
    assert!(all[1].contains("init process complete"), "{all:?}");
    assert!(all[2].contains("ready to accept connections"), "{all:?}");
    assert!(!body.to_string().contains("this machine"));
    assert!(body["next"].as_u64().expect("next") > next);

    let seen = server.await.expect("server");
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert!(seen[0].contains("tail=2000"), "{seen:?}");
    assert!(!seen[0].contains("since="), "{seen:?}");
    assert!(seen[1].contains("since=1796378400"), "{seen:?}");
    assert!(seen[2].contains("since=1796378401"), "{seen:?}");
    assert!(seen.iter().all(|l| !l.contains("follow")));
}

#[tokio::test]
async fn a_container_log_with_the_feature_off_gets_a_hint() {
    let env = Env::new();
    let logs = tempfile::tempdir().expect("tempdir");
    let api = app(&env, logs.path()).await;
    use_container(&env, None);
    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "unreadable", "{body}");
    assert_eq!(body["source"], "container");
    assert_eq!(body["container"], "shop");
    assert!(
        body["hint"]
            .as_str()
            .is_some_and(|h| h.contains("Turn on PostgreSQL in a container")),
        "{body}"
    );
    assert_eq!(body["records"], json!([]));
}
