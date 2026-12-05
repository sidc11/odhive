//! `/odoo-containers`: every project's Odoo containers and venv volume,
//! against a fake engine.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use odhive_core::project::ProjectConfig;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

mod common;
use common::{Api, Env};

const URL: &str = "/api/v1/odoo-containers";

#[derive(Debug, Default)]
struct Engine {
    /// `odhive-odoo-shop-main` exists (stopped).
    container: bool,
    /// `odhive-odoo-shop-venv` exists.
    venv: bool,
    /// Request lines seen.
    lines: Vec<String>,
}

type Shared = Arc<Mutex<Engine>>;

fn labels(project: &str, instance: Option<&str>) -> Value {
    let mut l = json!({
        "io.odhive.managed": "true", "io.odhive.role": "odoo",
        "io.odhive.project": project, "io.odhive.odoo-major": "19",
    });
    if let Some(i) = instance {
        l["io.odhive.instance"] = json!(i);
    }
    l
}

fn venv(project: &str) -> Value {
    let mut l = labels(project, None);
    l["io.odhive.python"] = json!("3.12");
    json!({ "Name": format!("odhive-odoo-{project}-venv"), "Labels": l })
}

/// Answers what OdHive asks about project `shop`'s instance container and
/// venv; an unregistered project `old` has a venv, and a foreign container
/// is listed too.
fn answer(st: &mut Engine, line: &str) -> (u16, Vec<u8>) {
    let req = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
    let req = req.as_str();
    let ok = |v: Value| (200, v.to_string().into_bytes());
    let none = (204, Vec::new());
    let missing = (404, br#"{"message":"no such object"}"#.to_vec());
    match req {
        "GET /v1.41/_ping" => (200, b"OK".to_vec()),
        "GET /v1.41/version" => ok(json!({
            "Version": "5.3.1", "ApiVersion": "1.41", "Arch": "amd64",
            "Components": [{ "Name": "Podman Engine" }]
        })),
        "GET /v1.41/system/df?type=volume" => ok(json!({ "Volumes": [
            { "Name": "odhive-odoo-shop-venv", "Labels": venv("shop")["Labels"],
              "UsageData": { "Size": 734_003_200 } },
            { "Name": "someone-elses", "UsageData": { "Size": 1 } }
        ] })),
        "GET /v1.41/containers/odhive-odoo-shop-main/json" if st.container => ok(json!({
            "Id": "c0ffee", "Name": "/odhive-odoo-shop-main",
            "State": { "Status": "exited" },
            "Config": { "Image": "localhost/odhive-odoo:19-abc", "Labels": labels("shop", Some("main")) },
            "HostConfig": {},
        })),
        "DELETE /v1.41/containers/c0ffee" => {
            st.container = false;
            none
        }
        "GET /v1.41/volumes/odhive-odoo-shop-venv" if st.venv => ok(venv("shop")),
        "DELETE /v1.41/volumes/odhive-odoo-shop-venv" => {
            st.venv = false;
            none
        }
        _ if req.starts_with("GET /v1.41/containers/json?") => {
            let mut list = vec![json!({
                "Id": "f0re1gn", "Names": ["/web"], "State": "running",
                "Labels": { "com.example": "x" },
                "Ports": [{ "IP": "0.0.0.0", "PrivatePort": 8069, "PublicPort": 8069 }]
            })];
            if st.container {
                list.push(json!({
                    "Id": "c0ffee", "Names": ["/odhive-odoo-shop-main"], "State": "exited",
                    "Image": "localhost/odhive-odoo:19-abc", "Labels": labels("shop", Some("main")),
                    "Ports": [],
                }));
            }
            ok(Value::Array(list))
        }
        _ if req.starts_with("GET /v1.41/volumes?filters=") => {
            let mut list = vec![venv("old")];
            if st.venv {
                list.push(venv("shop"));
            }
            ok(json!({ "Volumes": list }))
        }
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

/// Projects `shop` and `crm` set to run Odoo in a container, `blog` native.
async fn projects(env: &Env, api: &Api) {
    let source = api.add_source(&env.source_dir()).await;
    for name in ["shop", "crm", "blog"] {
        api.create_project(name, &source).await;
        if name != "blog" {
            let dir = env.project_dir(name);
            let mut config = ProjectConfig::load(&dir).expect("load");
            config.odoo.container = true;
            config.python = None;
            config.save(&dir).expect("save");
        }
    }
}

async fn app_with_engine(env: &Env) -> (Api, Shared, tokio::task::JoinHandle<()>) {
    let api = env.app();
    let socket = env.home.join("engine.sock");
    let state = Arc::new(Mutex::new(Engine {
        container: true,
        venv: true,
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
    configure(&env, &socket, false);
    projects(&env, &api).await;

    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "enabled": false, "problem": null, "projects": [] })
    );
    let (status, body) = api.call(Method::DELETE, &format!("{URL}/shop"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "containers_off", "{body}");
    let (status, body) = api.post(&format!("{URL}/shop/rebuild"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "containers_off", "{body}");

    let touched = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(touched.is_err(), "the engine socket was used");
}

#[tokio::test]
async fn lists_each_projects_containers_and_venv() {
    let env = Env::new();
    let (api, _state, server) = app_with_engine(&env).await;
    projects(&env, &api).await;

    let (status, body) = api.get(URL).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["problem"], Value::Null, "{body}");
    let names: Vec<&str> = body["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .map(|p| p["project"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["crm", "old", "shop"], "blog is native: {body}");
    let crm = &body["projects"][0];
    assert_eq!(crm["in_container"], true);
    assert_eq!(crm["venv"], Value::Null, "not set up yet");
    assert_eq!(crm["containers"], json!([]));
    let old = &body["projects"][1];
    assert_eq!(old["registered"], false, "{old}");
    assert_eq!(old["in_container"], false);
    let shop = &body["projects"][2];
    assert_eq!(shop["registered"], true);
    assert_eq!(shop["in_container"], true);
    assert_eq!(shop["odoo_major"], 19);
    assert_eq!(shop["python"], "3.12");
    assert_eq!(shop["venv"], "odhive-odoo-shop-venv");
    assert_eq!(shop["venv_size"], 734_003_200);
    assert_eq!(
        shop["containers"],
        json!([{
            "name": "odhive-odoo-shop-main", "instance": "main", "state": "exited",
            "running": false, "http_port": null, "loopback_only": true,
        }])
    );
    server.abort();
}

#[tokio::test]
async fn removing_takes_the_projects_containers_and_venv() {
    let env = Env::new();
    let (api, state, server) = app_with_engine(&env).await;
    projects(&env, &api).await;

    let (status, body) = api.call(Method::DELETE, &format!("{URL}/shop"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "project": "shop",
            "containers": ["odhive-odoo-shop-main"],
            "venv_removed": true,
        })
    );
    let seen = lines(&state);
    assert!(
        seen.iter()
            .any(|l| l.starts_with("DELETE /v1.41/volumes/odhive-odoo-shop-venv ")),
        "{seen:?}"
    );
    assert!(
        seen.iter().all(|l| !l.contains("f0re1gn")),
        "a foreign container is never touched: {seen:?}"
    );
    // The setting stays: the next setup makes the venv again.
    assert!(
        ProjectConfig::load(&env.project_dir("shop"))
            .expect("load")
            .odoo
            .container
    );

    // Again: nothing left, not an error.
    let (status, body) = api.call(Method::DELETE, &format!("{URL}/shop"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["containers"], json!([]));
    assert_eq!(body["venv_removed"], false);

    let before = lines(&state).len();
    let (status, body) = api
        .call(Method::DELETE, &format!("{URL}/two%20words"), None)
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(lines(&state).len(), before, "refused before the engine");
    server.abort();
}

#[tokio::test]
async fn rebuilding_removes_then_builds_without_the_cache_in_a_setup_job() {
    let env = Env::new();
    let (api, state, server) = app_with_engine(&env).await;
    projects(&env, &api).await;

    // Refused before the engine: a native project, an unknown one, a bad
    // name.
    let (status, body) = api.post(&format!("{URL}/blog/rebuild"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "not_in_container", "{body}");
    let (status, body) = api.post(&format!("{URL}/nope/rebuild"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = api.post(&format!("{URL}/two%20words/rebuild"), None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(lines(&state).is_empty(), "{:?}", lines(&state));

    let (status, job) = api.post(&format!("{URL}/shop/rebuild"), None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "setup", "{job}");
    assert_eq!(job["project"], "shop", "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    // The fake engine has no `/build`: the job fails there, after the
    // removal.
    assert_eq!(done["state"], "failed", "{done}");
    let steps = done["steps"].as_array().expect("steps");
    assert!(
        steps.iter().any(|s| s["step"] == "container_removed"
            && s["containers"] == json!(["odhive-odoo-shop-main"])
            && s["venv"] == true),
        "{done}"
    );
    let seen = lines(&state);
    let at = |prefix: &str| {
        seen.iter()
            .position(|l| l.starts_with(prefix))
            .unwrap_or_else(|| panic!("no {prefix}: {seen:?}"))
    };
    let container = at("DELETE /v1.41/containers/c0ffee ");
    let volume = at("DELETE /v1.41/volumes/odhive-odoo-shop-venv ");
    let build = at("POST /v1.41/build?");
    assert!(container < volume && volume < build, "{seen:?}");
    assert!(seen[build].contains("&nocache=1 "), "{seen:?}");
    assert!(
        seen.iter().all(|l| !l.contains("f0re1gn")),
        "a foreign container is never touched: {seen:?}"
    );
    server.abort();
}

fn runtime_url(project: &str) -> String {
    format!("/api/v1/projects/{project}/odoo-runtime")
}

#[tokio::test]
async fn while_off_a_project_cannot_go_into_a_container_but_can_come_back() {
    let env = Env::new();
    let api = env.app();
    let socket = env.home.join("engine.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    configure(&env, &socket, false);
    projects(&env, &api).await;
    let source = api.add_source(&env.source_dir()).await;

    let (status, body) = api
        .post(
            "/api/v1/projects",
            Some(json!({ "name": "new", "community": source, "odoo_container": true })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "containers_off", "{body}");
    assert!(!env.project_dir("new").exists());

    let (status, body) = api
        .put(&runtime_url("blog"), json!({ "container": true }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "containers_off", "{body}");
    assert!(
        !ProjectConfig::load(&env.project_dir("blog"))
            .expect("load")
            .odoo
            .container
    );

    let (status, body) = api
        .put(&runtime_url("shop"), json!({ "container": false }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], true);
    assert_eq!(body["engine_skipped"], true);
    assert_eq!(body["project"]["odoo_container"], false);
    assert!(
        !ProjectConfig::load(&env.project_dir("shop"))
            .expect("load")
            .odoo
            .container
    );

    // The Odoo images are listed without the engine.
    let (status, body) = api.get("/api/v1/containers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["odoo_images"],
        json!([{ "odoo_major": 19, "python": "3.12" }, { "odoo_major": 20, "python": "3.13" }])
    );

    let touched = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(touched.is_err(), "the engine socket was used");
}

#[tokio::test]
async fn a_project_is_created_in_a_container_and_switched_both_ways() {
    let env = Env::new();
    let (api, state, server) = app_with_engine(&env).await;
    projects(&env, &api).await;
    let source = api.add_source(&env.source_dir()).await;

    // Created in a container: only the setting, the engine is not asked.
    let before = lines(&state).len();
    let (status, body) = api
        .post(
            "/api/v1/projects",
            Some(json!({ "name": "new", "community": source, "odoo_container": true })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["odoo_container"], true);
    assert_eq!(body["container_python"], "3.12");
    assert_eq!(lines(&state).len(), before);
    let (status, body) = api
        .post(
            "/api/v1/projects",
            Some(json!({
                "name": "py", "community": source, "odoo_container": true,
                "python": "/usr/bin/python3",
            })),
        )
        .await;
    assert!(status.is_client_error(), "{status} {body}");
    assert!(!env.project_dir("py").exists());

    // Container → this machine: shop's container and venv go.
    let (status, body) = api
        .put(&runtime_url("shop"), json!({ "container": false }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], true);
    assert_eq!(body["containers"], json!(["odhive-odoo-shop-main"]));
    assert_eq!(body["venv_removed"], true);
    assert_eq!(body["engine_skipped"], false);
    assert_eq!(body["project"]["odoo_container"], false);
    assert_eq!(body["project"]["container_python"], "3.12");
    let seen = lines(&state);
    assert!(
        seen.iter()
            .any(|l| l.starts_with("DELETE /v1.41/volumes/odhive-odoo-shop-venv ")),
        "{seen:?}"
    );
    assert!(seen.iter().all(|l| !l.contains("f0re1gn")), "{seen:?}");

    // Asking for the current setting changes nothing and skips the engine.
    let before = lines(&state).len();
    let (status, body) = api
        .put(&runtime_url("shop"), json!({ "container": false }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], false);
    assert_eq!(lines(&state).len(), before);

    // This machine → container: blog's Python setting is dropped.
    let dir = env.project_dir("blog");
    let mut config = ProjectConfig::load(&dir).expect("load");
    config.python = Some("/usr/bin/python3".into());
    config.save(&dir).expect("save");
    let (status, body) = api
        .put(&runtime_url("blog"), json!({ "container": true }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["python_cleared"], "/usr/bin/python3");
    let saved = ProjectConfig::load(&dir).expect("load");
    assert!(saved.odoo.container && saved.python.is_none());

    // Refused while an instance runs, before the engine.
    let before = lines(&state).len();
    let run = odhive_core::pidfile::RunDir::new(env.paths.run_dir());
    run.write(&odhive_core::pidfile::PidRecord {
        version: odhive_core::pidfile::RECORD_VERSION,
        project: "crm".into(),
        instance: "main".into(),
        process: odhive_core::pidfile::ProcessId::current().expect("me"),
        http_port: 39_600,
        gevent_port: 39_650,
        db: None,
        odoo_bin: "/src/odoo-bin".into(),
        supervisor: None,
    })
    .expect("record");
    let (status, body) = api
        .put(&runtime_url("crm"), json!({ "container": false }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "odoo_container_in_use", "{body}");
    assert!(
        ProjectConfig::load(&env.project_dir("crm"))
            .expect("load")
            .odoo
            .container
    );

    // Bad requests never reach the engine.
    let (status, _) = api
        .put(&runtime_url("nope"), json!({ "container": true }))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = api
        .put(&runtime_url("blog"), json!({ "container": "yes" }))
        .await;
    assert!(status.is_client_error());
    assert_eq!(lines(&state).len(), before);
    server.abort();
}
