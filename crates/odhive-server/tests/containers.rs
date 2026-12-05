//! `/containers`: OdHive's PostgreSQL containers, against a fake engine.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

mod common;
use common::{Api, Env};

const URL: &str = "/api/v1/containers";

#[derive(Debug, Default)]
struct Engine {
    /// `pg17` runs.
    running: bool,
    /// `pg17` exists.
    exists: bool,
    /// `fresh` was created.
    fresh: bool,
    /// Request lines seen.
    lines: Vec<String>,
}

type Shared = Arc<Mutex<Engine>>;

fn inspect(name: &str, id: &str, status: &str, port: u16) -> Value {
    json!({
        "Id": id,
        "State": { "Status": status },
        "Config": { "Labels": odhive_core::container::postgres::labels(name, 17) },
        "HostConfig": { "PortBindings": {
            "5432/tcp": [{ "HostIp": "127.0.0.1", "HostPort": port.to_string() }]
        } }
    })
}

/// Answers what OdHive asks about container `pg17` (id `c0ffee`, port
/// 15432) and a new container `fresh`; a foreign container is listed too.
fn answer(st: &mut Engine, line: &str) -> (u16, Vec<u8>) {
    let req = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
    let req = req.as_str();
    let status = if st.running { "running" } else { "exited" };
    let ok = |v: Value| (200, v.to_string().into_bytes());
    let none = (204, Vec::new());
    let missing = (404, br#"{"message":"no such object"}"#.to_vec());
    match req {
        "GET /v1.41/_ping" => (200, b"OK".to_vec()),
        "GET /v1.41/version" => ok(json!({
            "Version": "5.3.1", "ApiVersion": "1.41",
            "Components": [{ "Name": "Podman Engine" }]
        })),
        "GET /v1.41/system/df?type=volume" => ok(json!({ "Volumes": [
            { "Name": "odhive-pg-pg17-data",
              "Labels": odhive_core::container::postgres::labels("pg17", 17),
              "UsageData": { "Size": 52_428_800 } }
        ] })),
        "GET /v1.41/containers/odhive-pg-pg17/json" if st.exists => {
            ok(inspect("pg17", "c0ffee", status, 15432))
        }
        "GET /v1.41/containers/odhive-pg-fresh/json" if st.fresh => {
            ok(inspect("fresh", "f00d", "created", 15433))
        }
        "POST /v1.41/containers/c0ffee/start" => {
            st.running = true;
            none
        }
        "POST /v1.41/containers/c0ffee/stop?t=30" => {
            st.running = false;
            none
        }
        "DELETE /v1.41/containers/c0ffee?force=1&v=0" => {
            st.exists = false;
            st.running = false;
            none
        }
        "GET /v1.41/volumes/odhive-pg-pg17-data" => ok(json!({
            "Name": "odhive-pg-pg17-data",
            "Labels": odhive_core::container::postgres::labels("pg17", 17)
        })),
        "DELETE /v1.41/volumes/odhive-pg-pg17-data" | "POST /v1.41/volumes/create" => none,
        "POST /v1.41/containers/create?name=odhive-pg-fresh" => {
            st.fresh = true;
            (201, br#"{"Id":"f00d"}"#.to_vec())
        }
        _ if req.starts_with("GET /v1.41/containers/json?") => {
            let mut list = vec![json!({
                "Id": "f0re1gn", "State": "running", "Labels": { "com.example": "x" },
                "Ports": [{ "IP": "0.0.0.0", "PrivatePort": 5432, "PublicPort": 5432 }]
            })];
            if st.exists {
                list.push(json!({
                    "Id": "c0ffee", "State": status,
                    "Labels": odhive_core::container::postgres::labels("pg17", 17),
                    "Ports": [{ "IP": "127.0.0.1", "PrivatePort": 5432, "PublicPort": 15432 }]
                }));
            }
            ok(Value::Array(list))
        }
        // The pinned image is there already.
        _ if req.starts_with("GET /v1.41/images/docker.io/library/postgres@") => ok(json!({})),
        _ => missing,
    }
}

async fn serve(listener: UnixListener, state: Shared) {
    loop {
        let Ok((mut s, _)) = listener.accept().await else {
            return;
        };
        let state = state.clone();
        tokio::spawn(async move {
            let mut got = Vec::new();
            let mut buf = vec![0u8; 8192];
            let head_end = loop {
                let n = s.read(&mut buf).await.expect("read");
                if n == 0 {
                    return;
                }
                got.extend_from_slice(&buf[..n]);
                if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let head = String::from_utf8_lossy(&got[..head_end]).to_string();
            let len: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .map_or(0, |v| v.trim().parse().expect("length"));
            while got.len() < head_end + len {
                let n = s.read(&mut buf).await.expect("read");
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
            }
            let line = head.lines().next().unwrap_or_default().to_owned();
            let (code, body) = {
                let mut st = state.lock().expect("lock");
                st.lines.push(line.clone());
                answer(&mut st, &line)
            };
            let mut out = format!(
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .into_bytes();
            out.extend(body);
            s.write_all(&out).await.ok();
            s.shutdown().await.ok();
        });
    }
}

/// Points `[containers]` at `socket`, on or off.
fn configure(env: &Env, socket: &Path, enabled: bool) {
    let file = env.paths.config_file();
    let mut cfg = odhive_core::config::GlobalConfig::load_or_default(&env.paths).expect("load");
    cfg.containers.enabled = enabled;
    cfg.containers.socket = Some(socket.to_path_buf());
    cfg.save(&file).expect("save");
}

/// An app with a fake engine holding `pg17` (stopped), the feature on.
async fn app_with_engine(env: &Env) -> (Api, Shared, tokio::task::JoinHandle<()>) {
    let api = env.app();
    let socket = env.home.join("engine.sock");
    let state = Arc::new(Mutex::new(Engine {
        exists: true,
        ..Engine::default()
    }));
    let server = tokio::spawn(serve(
        UnixListener::bind(&socket).expect("bind"),
        state.clone(),
    ));
    configure(env, &socket, true);
    (api, state, server)
}

fn lines(state: &Shared) -> Vec<String> {
    state.lock().expect("lock").lines.clone()
}

#[tokio::test]
async fn off_by_default_and_no_socket_is_touched() {
    let env = Env::new();
    let api = env.app();
    let socket = env.home.join("engine.sock");
    let listener = UnixListener::bind(&socket).expect("bind");

    // Fresh install: off.
    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["containers"], json!([]));
    assert_eq!(body["engine"], Value::Null);
    assert_eq!(body["problem"], Value::Null);
    assert!(
        body["versions"]
            .as_array()
            .expect("versions")
            .iter()
            .any(|v| v["major"] == 17 && v["default"] == true),
        "{body}"
    );

    // Off with a socket set: still never used.
    configure(&env, &socket, false);
    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    for (method, path, req) in [
        (
            Method::POST,
            URL.to_owned(),
            Some(json!({ "name": "pg17" })),
        ),
        (Method::POST, format!("{URL}/pg17/start"), None),
        (Method::POST, format!("{URL}/pg17/stop"), None),
        (
            Method::DELETE,
            format!("{URL}/pg17"),
            Some(json!({ "keep_data": true })),
        ),
    ] {
        let (status, body) = api.call(method, &path, req).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
        assert_eq!(body["error"], "containers_off", "{body}");
    }
    let source = api.add_source(&env.source_dir()).await;
    let (status, body) = api
        .post(
            "/api/v1/projects",
            Some(json!({ "name": "shop", "community": source, "postgres_container": "pg17" })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "containers_off");
    assert!(!env.project_dir("shop").exists());

    let touched = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(touched.is_err(), "the engine socket was used");
}

#[tokio::test]
async fn turning_it_on_lists_our_containers_with_size_and_projects() {
    let env = Env::new();
    let (api, state, server) = app_with_engine(&env).await;
    configure(&env, &env.home.join("engine.sock"), false);

    let (status, body) = api
        .put(&format!("{URL}/settings"), json!({ "enabled": true }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["engine"]["kind"], "podman", "{body}");
    assert_eq!(body["engine"]["version"], "5.3.1");
    let list = body["containers"].as_array().expect("containers");
    assert_eq!(
        list.len(),
        1,
        "the foreign container is never listed: {body}"
    );
    assert_eq!(list[0]["name"], "pg17");
    assert_eq!(list[0]["major"], 17);
    assert_eq!(list[0]["running"], false);
    assert_eq!(list[0]["port"], 15432);
    assert_eq!(list[0]["loopback_only"], true);
    assert_eq!(list[0]["size"], 52_428_800);
    assert_eq!(list[0]["projects"], json!([]));

    // A project made on it is listed as its user.
    let source = api.add_source(&env.source_dir()).await;
    let (status, project) = api
        .post(
            "/api/v1/projects",
            Some(json!({ "name": "shop", "community": source, "postgres_container": "pg17" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    assert_eq!(project["postgres_container"], "pg17");
    let toml = std::fs::read_to_string(env.project_dir("shop").join("odhive.toml")).expect("read");
    assert!(toml.contains("[postgres]\ncontainer = \"pg17\""), "{toml}");
    let (_, body) = api.get(URL).await;
    assert_eq!(body["containers"][0]["projects"], json!(["shop"]), "{body}");

    // An unknown container is refused before anything is made.
    let (status, body) = api
        .post(
            "/api/v1/projects",
            Some(json!({ "name": "other", "community": source, "postgres_container": "nope" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_container");
    assert!(!env.project_dir("other").exists());

    // Off again: nothing more reaches the engine.
    let before = lines(&state).len();
    let (status, body) = api
        .put(&format!("{URL}/settings"), json!({ "enabled": false }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["containers"], json!([]));
    assert_eq!(lines(&state).len(), before);
    server.abort();
}

#[tokio::test]
async fn an_unreachable_engine_is_reported_not_failed() {
    let env = Env::new();
    let api = env.app();
    configure(&env, &env.home.join("missing.sock"), true);
    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["problem"]["error"], "engine_unavailable", "{body}");
    assert_eq!(body["containers"], json!([]));
    let (status, body) = api.post(&format!("{URL}/pg17/start"), None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[tokio::test]
async fn start_and_stop() {
    let env = Env::new();
    let (api, state, server) = app_with_engine(&env).await;
    let (status, body) = api.post(&format!("{URL}/pg17/start"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["running"], true);
    assert_eq!(body["state"], "running");
    let (status, body) = api.post(&format!("{URL}/pg17/stop"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["running"], false);
    let (status, body) = api.post(&format!("{URL}/nope/start"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_container");
    let (status, body) = api.post(&format!("{URL}/Bad%20Name/start"), None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        lines(&state)
            .iter()
            .all(|l| !l.contains("f0re1gn") && !l.contains("Bad")),
        "{:?}",
        lines(&state)
    );
    server.abort();
}

#[tokio::test]
async fn removing_with_data_needs_the_typed_name() {
    let env = Env::new();
    let (api, state, server) = app_with_engine(&env).await;
    let path = format!("{URL}/pg17");
    for req in [
        json!({ "keep_data": false }),
        json!({ "keep_data": false, "confirm": "pg1" }),
    ] {
        let (status, body) = api.call(Method::DELETE, &path, Some(req)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "not_confirmed");
    }
    assert!(lines(&state).is_empty(), "{:?}", lines(&state));

    // Keeping the data needs no typing and leaves the volume.
    let (status, body) = api
        .call(Method::DELETE, &path, Some(json!({ "keep_data": true })))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "name": "pg17", "data_kept": true }));
    assert!(lines(&state).iter().all(|l| !l.contains("/volumes/")));

    // With the data: typed name, volume checked then deleted.
    state.lock().expect("lock").exists = true;
    let (status, body) = api
        .call(
            Method::DELETE,
            &path,
            Some(json!({ "keep_data": false, "confirm": "pg17" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data_kept"], false);
    let seen = lines(&state);
    assert!(
        seen.iter()
            .any(|l| l.starts_with("DELETE /v1.41/volumes/odhive-pg-pg17-data ")),
        "{seen:?}"
    );
    server.abort();
}

#[tokio::test]
async fn a_container_is_created_in_a_job() {
    let env = Env::new();
    let (api, state, server) = app_with_engine(&env).await;
    let (status, body) = api
        .post(URL, Some(json!({ "name": "Bad Name", "major": 17 })))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = api
        .post(URL, Some(json!({ "name": "fresh", "major": 9 })))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["message"].as_str().expect("message").contains("17"));

    let (status, job) = api.post(URL, Some(json!({ "name": "fresh" }))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "create_container");
    assert_eq!(job["name"], "fresh");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["result"]["kind"], "create_container");
    assert_eq!(done["result"]["container"]["name"], "fresh");
    assert_eq!(done["result"]["container"]["major"], 17);
    assert_eq!(done["result"]["container"]["running"], false);
    let seen = lines(&state);
    let create = seen
        .iter()
        .position(|l| l.starts_with("POST /v1.41/containers/create?name=odhive-pg-fresh "))
        .expect("created");
    assert!(
        seen.iter()
            .position(|l| l.starts_with("POST /v1.41/volumes/create "))
            .expect("volume")
            < create
    );
    let pw = env.paths.data_dir.join("containers/fresh/password");
    assert!(pw.is_file(), "password stored");
    server.abort();
}

#[tokio::test]
async fn usage_of_native_instances_never_touches_the_engine() {
    let env = Env::new();
    let api = env.app();
    let socket = env.home.join("engine.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    // On, with an engine to hand: still not asked about native instances.
    configure(&env, &socket, true);
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    env.make_runnable("shop", 19_330, 19_331);

    let (status, info) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let usage = loop {
        let (status, usage) = api.get("/api/v1/instances/usage").await;
        assert_eq!(status, StatusCode::OK, "{usage}");
        if usage.as_array().is_some_and(|u| !u.is_empty()) {
            break usage;
        }
        assert!(tokio::time::Instant::now() < deadline, "never listed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(usage[0]["instance"], "main", "{usage}");
    assert!(usage[0]["pid"].as_u64().is_some_and(|p| p > 0), "{usage}");
    assert_eq!(usage.as_array().map(Vec::len), Some(1), "{usage}");

    let touched = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(touched.is_err(), "the engine socket was used");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
