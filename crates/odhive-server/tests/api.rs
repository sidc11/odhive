//! REST API tests: routes, errors, the mutation header, and instances run
//! end to end with the fake `odoo-bin`.
//!
//! Instances use pinned ports from 19100–19199 (below the ephemeral range,
//! away from the other test files' ranges); each test has its own block.

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};

mod common;
use common::{Api, Env, HOST, split};

const WAIT: Duration = Duration::from_secs(30);

/// Polls project `name` until its `main` instance satisfies `done`.
async fn wait_main(api: &Api, name: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let (status, body) = api.get(&format!("/api/v1/projects/{name}")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let main = body["instances"][0].clone();
        if done(&main) {
            return main;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {main}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn state(main: &Value) -> &str {
    main["live"]["status"]["state"].as_str().unwrap_or("")
}

#[tokio::test]
async fn health_and_unknown_api_routes() {
    let env = Env::new();
    let api = env.app();
    let (status, body) = api.get("/api/v1/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));

    // Unknown API paths are JSON 404s, never the web UI's index.html.
    for path in ["/api/v1/nope", "/api/v2/health", "/api", "/api/x/y"] {
        let (status, body) = api.get(path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"], "not_found", "{path}: {body}");
    }
}

#[tokio::test]
async fn quit_asks_the_service_to_end() {
    let env = Env::new();
    let api = env.app();
    let waiter = {
        let svc = api.service.clone();
        tokio::spawn(async move { svc.quit_requested().await })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!waiter.is_finished(), "not asked yet");

    // A mutation like any other: signed in and marked.
    let req = Request::post("/api/v1/service/quit")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, common::ORIGIN)
        .header("x-odhive", "1")
        .body(Body::empty())
        .expect("request");
    assert_eq!(api.send(req).await.status(), StatusCode::UNAUTHORIZED);
    let req = Request::post("/api/v1/service/quit")
        .header(header::HOST, HOST)
        .header(header::COOKIE, &api.cookie)
        .header(header::ORIGIN, common::ORIGIN)
        .body(Body::empty())
        .expect("request");
    assert_eq!(api.send(req).await.status(), StatusCode::FORBIDDEN);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!waiter.is_finished(), "refused requests change nothing");

    // The CLI: bearer token, no Origin.
    let req = Request::post("/api/v1/service/quit")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, &api.bearer)
        .header("x-odhive", "1")
        .body(Body::empty())
        .expect("request");
    assert_eq!(api.send(req).await.status(), StatusCode::ACCEPTED);
    tokio::time::timeout(WAIT, waiter)
        .await
        .expect("quit seen")
        .expect("join");
    // Also seen by whoever starts waiting later.
    tokio::time::timeout(WAIT, api.service.quit_requested())
        .await
        .expect("late waiter");
}

#[tokio::test]
async fn api_keeps_the_host_check() {
    let env = Env::new();
    let api = env.app();
    let req = Request::get("/api/v1/sources")
        .header(header::HOST, "evil.com:7069")
        .body(Body::empty())
        .expect("request");
    assert_eq!(api.send(req).await.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn mutations_need_the_odhive_header() {
    let env = Env::new();
    let api = env.app();
    let body = json!({ "path": env.source_dir().to_str().expect("utf8") }).to_string();
    for (method, path, value) in [
        (Method::POST, "/api/v1/sources", None),
        (Method::POST, "/api/v1/sources", Some("0")),
        (Method::POST, "/api/v1/sources", Some("true")),
        (Method::DELETE, "/api/v1/sources/odoo-19.0", None),
        (Method::PUT, "/api/v1/sources", None),
        (
            Method::POST,
            "/api/v1/projects/p/instances/main/start",
            None,
        ),
        (Method::POST, "/api/v1/nope", None),
    ] {
        let mut req = Request::builder()
            .method(method.clone())
            .uri(path)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, common::ORIGIN)
            .header(header::COOKIE, &api.cookie)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(v) = value {
            req = req.header("x-odhive", v);
        }
        let (status, resp) = split(
            api.send(req.body(Body::from(body.clone())).expect("r"))
                .await,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{method} {path} {value:?}: {resp}"
        );
        assert_eq!(resp["error"], "missing_header");
    }
    // Nothing was registered.
    let (_, sources) = api.get("/api/v1/sources").await;
    assert_eq!(sources, json!([]));
}

#[tokio::test]
async fn sources_are_registered_listed_and_removed() {
    let env = Env::new();
    let api = env.app();
    let (status, body) = api
        .post("/api/v1/sources", Some(json!({ "path": "odoo-src" })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "bad_path");

    let not_odoo = env.home.join("empty");
    std::fs::create_dir(&not_odoo).expect("mkdir");
    let (status, body) = api
        .post(
            "/api/v1/sources",
            Some(json!({ "path": not_odoo.to_str() })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "bad_source");

    let (status, body) = api
        .post(
            "/api/v1/sources",
            Some(json!({ "path": env.source_dir().to_str(), "enterprise_version": "18.x" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "bad_version");

    let id = api.add_source(&env.source_dir()).await;
    assert_eq!(id, "odoo-19.0");
    // Registering the same tree again returns the same entry.
    assert_eq!(api.add_source(&env.source_dir()).await, id);
    let (status, list) = api.get("/api/v1/sources").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().map(Vec::len), Some(1), "{list}");
    assert_eq!(list[0]["edition"], "community");
    assert_eq!(list[0]["odoo_version"], "19.0");
    assert_eq!(list[0]["path"], env.source_dir().to_str().expect("utf8"));

    // No cache yet: the bundled option list, nothing run.
    let (status, schema) = api.get("/api/v1/sources/odoo-19.0/schema").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(schema["source"], "bundled");
    assert_eq!(schema["schema"]["series"], "19.0");
    let http_port = schema["schema"]["options"]
        .as_array()
        .expect("options")
        .iter()
        .find(|o| o["key"] == "http_port")
        .expect("http_port")
        .clone();
    assert_eq!(http_port["type"], "int");
    let (status, _) = api.get("/api/v1/sources/nope/schema").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = api.delete("/api/v1/sources/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_source");
    let (status, body) = api.delete("/api/v1/sources/odoo-19.0").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "odoo-19.0");
    let (_, list) = api.get("/api/v1/sources").await;
    assert_eq!(list, json!([]));
    assert!(
        env.source_dir().join("odoo-bin").is_file(),
        "files are kept"
    );
}

#[tokio::test]
async fn bodies_are_validated() {
    let env = Env::new();
    let api = env.app();
    let path = env.source_dir();
    let path = path.to_str().expect("utf8");

    let req = Request::post("/api/v1/sources")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, common::ORIGIN)
        .header(header::COOKIE, &api.cookie)
        .header("x-odhive", "1")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(json!({ "path": path }).to_string()))
        .expect("request");
    let (status, body) = split(api.send(req).await).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{body}");
    assert_eq!(body["error"], "bad_body");

    let (status, body) = api
        .post("/api/v1/sources", Some(json!({ "path": path, "extra": 1 })))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "bad_body");

    let req = Request::post("/api/v1/sources")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, common::ORIGIN)
        .header(header::COOKIE, &api.cookie)
        .header("x-odhive", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{not json"))
        .expect("request");
    let (status, body) = split(api.send(req).await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "bad_body");
}

#[tokio::test]
async fn projects_are_created_listed_and_removed() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;

    for (req, code, error) in [
        (
            json!({ "name": "Shop", "community": source }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "name": "../x", "community": source }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "name": "shop", "community": "odoo-18.0" }),
            StatusCode::NOT_FOUND,
            "unknown_source",
        ),
        (
            json!({ "name": "shop", "community": source, "enterprise": "nope" }),
            StatusCode::NOT_FOUND,
            "unknown_source",
        ),
        (
            json!({ "name": "shop", "community": source, "addons_paths": ["rel/addons"] }),
            StatusCode::BAD_REQUEST,
            "bad_path",
        ),
        (
            json!({ "name": "shop", "community": source, "addons_paths": ["/does/not/exist"] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_addons_path",
        ),
        (
            json!({ "name": "shop", "community": source, "python": "python3" }),
            StatusCode::BAD_REQUEST,
            "bad_path",
        ),
        (
            json!({ "name": "shop", "community": source, "instance": { "id": "Main" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "name": "shop", "community": source, "instance": { "db": "a b" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "name": "shop", "community": source, "instance": { "http_port": 80 } }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "name": "shop", "community": source, "instance": { "gevent_port": 8072 } }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
    ] {
        let (status, body) = api.post("/api/v1/projects", Some(req.clone())).await;
        assert_eq!(status, code, "{req}: {body}");
        assert_eq!(body["error"], error, "{req}: {body}");
    }
    assert!(
        !env.project_dir("shop").exists(),
        "failed creates leave nothing"
    );

    let created = api.create_project("shop", &source).await;
    assert_eq!(created["name"], "shop");
    assert_eq!(created["odoo_version"], "19.0");
    assert_eq!(created["community"], source);
    assert_eq!(created["has_venv"], false);
    assert_eq!(
        created["path"],
        env.project_dir("shop").to_str().expect("utf8")
    );
    assert_eq!(created["instances"][0]["id"], "main");
    assert_eq!(created["instances"][0]["db"], "shop_main");
    assert_eq!(created["instances"][0]["reload_mode"], "auto");
    assert_eq!(created["instances"][0]["live"], Value::Null);
    assert_eq!(created["instances"][0]["external"], Value::Null);
    assert!(created.get("error").is_none());

    // The first instance can be named, given a database and a pinned port.
    let (status, custom) = api
        .post(
            "/api/v1/projects",
            Some(json!({
                "name": "custom",
                "community": source,
                "instance": { "id": "dev", "db": "custom_db", "http_port": 8070 },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{custom}");
    assert_eq!(custom["instances"].as_array().map(Vec::len), Some(1));
    assert_eq!(custom["instances"][0]["id"], "dev");
    assert_eq!(custom["instances"][0]["db"], "custom_db");
    assert_eq!(custom["instances"][0]["http_port"], 8070);
    assert_eq!(custom["instances"][0]["gevent_port"], Value::Null);
    assert_eq!(
        api.delete("/api/v1/projects/custom").await.0,
        StatusCode::NO_CONTENT
    );

    let (status, body) = api
        .post(
            "/api/v1/projects",
            Some(json!({ "name": "shop", "community": source })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "exists");

    let (status, list) = api.get("/api/v1/projects").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().map(Vec::len), Some(1));
    assert_eq!(list[0], created);
    let (status, body) = api.get("/api/v1/projects/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "unknown_project");

    // A project whose file is broken is still listed, with the reason.
    let (status, _) = api
        .post(
            "/api/v1/projects",
            Some(json!({ "name": "broken", "community": source })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    std::fs::write(
        env.project_dir("broken").join("odhive.toml"),
        "nonsense = [",
    )
    .expect("w");
    let (_, list) = api.get("/api/v1/projects").await;
    let broken = list
        .as_array()
        .expect("list")
        .iter()
        .find(|p| p["name"] == "broken")
        .expect("listed");
    assert!(
        broken["error"]
            .as_str()
            .is_some_and(|e| e.contains("invalid project file")),
        "{broken}"
    );
    assert_eq!(
        api.get("/api/v1/projects/broken").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let (status, body) = api.delete(&format!("/api/v1/sources/{source}")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "in_use");

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_venv");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/nope/start", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_instance");
    let (status, body) = api.get("/api/v1/projects/shop/instances/main/logs").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "not_running");
    for q in ["limit=0", "limit=5001", "limit=x", "from=-1", "other=1"] {
        let (status, body) = api
            .get(&format!("/api/v1/projects/shop/instances/main/logs?{q}"))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{q}: {body}");
        assert_eq!(body["error"], "bad_query", "{q}");
    }
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/fix/confirm", None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "not_running");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "was_running": false, "killed": false, "status": null })
    );

    // The schema of a project without a venv is the bundled one.
    let (status, schema) = api.get("/api/v1/projects/shop/schema").await;
    assert_eq!(status, StatusCode::OK, "{schema}");
    assert_eq!(schema["source"], "bundled");

    for name in ["shop", "broken"] {
        let (status, body) = api.delete(&format!("/api/v1/projects/{name}")).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    assert_eq!(
        api.get("/api/v1/projects/shop").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        api.delete("/api/v1/projects/shop").await.0,
        StatusCode::NOT_FOUND
    );
    assert!(
        env.project_dir("shop").join("odhive.toml").is_file(),
        "folder kept"
    );
    let (status, _) = api.delete(&format!("/api/v1/sources/{source}")).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn instance_starts_logs_restarts_and_stops() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    env.make_runnable("shop", 19_100, 19_101);

    let (status, info) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(info["project"], "shop");
    assert_eq!(info["instance"], "main");
    assert_eq!(info["http_port"], 19_100);
    assert_eq!(info["db"], "shop_main");
    assert_eq!(info["supervised"], true);
    assert_eq!(info["port_changes"], json!([]));
    let main = wait_main(&api, "shop", "running", |m| state(m) == "running").await;
    assert_eq!(main["external"], Value::Null);

    // CPU and memory of the running process.
    let (status, usage) = api.get("/api/v1/instances/usage").await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    let usage = usage.as_array().expect("array");
    assert_eq!(usage.len(), 1, "{usage:?}");
    assert_eq!(usage[0]["project"], "shop");
    assert_eq!(usage[0]["instance"], "main");
    assert_eq!(usage[0]["pid"], main["live"]["status"]["pid"]);
    assert!(usage[0]["memory_bytes"].as_u64().is_some_and(|m| m > 0));
    assert!(usage[0]["processes"].as_u64().is_some_and(|n| n >= 1));
    assert!(usage[0]["started_at"].as_u64().is_some_and(|t| t > 0));
    assert!(usage[0]["cpu_percent"].as_f64().is_some());

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "already_running");
    let (_, list) = api.get("/api/v1/instances").await;
    assert_eq!(list.as_array().map(Vec::len), Some(1), "{list}");
    let (status, body) = api.delete("/api/v1/projects/shop").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "running");

    // The newest entries, then paging on from `next`.
    let deadline = Instant::now() + WAIT;
    let page = loop {
        let (status, page) = api.get("/api/v1/projects/shop/instances/main/logs").await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let records = page["records"].as_array().expect("records");
        if records.iter().any(|r| r["logger"] == "odoo.service.server") {
            break page;
        }
        assert!(Instant::now() < deadline, "no Odoo log entries: {page}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let records = page["records"].as_array().expect("records");
    assert_eq!(records[0]["seq"], 1);
    let next = page["next"].as_u64().expect("next");
    assert_eq!(
        next,
        records.last().expect("one")["seq"].as_u64().expect("seq") + 1
    );
    let server = records
        .iter()
        .find(|r| r["logger"] == "odoo.service.server")
        .expect("entry");
    assert_eq!(server["level"], "info");
    assert!(
        server["timestamp"]
            .as_str()
            .is_some_and(|t| t.ends_with('Z')),
        "{server}"
    );
    let (_, first) = api
        .get("/api/v1/projects/shop/instances/main/logs?from=1&limit=1")
        .await;
    assert_eq!(first["records"].as_array().map(Vec::len), Some(1));
    assert_eq!(first["next"], 2);

    let (status, info) = api
        .post("/api/v1/projects/shop/instances/main/restart", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    wait_main(&api, "shop", "running after restart", |m| {
        state(m) == "running"
    })
    .await;

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["was_running"], true);
    assert_eq!(body["killed"], false);
    assert_eq!(body["status"]["state"], "stopped");
    let main = wait_main(&api, "shop", "forgotten", |m| m["live"].is_null()).await;
    assert_eq!(main["external"], Value::Null);
    let (_, list) = api.get("/api/v1/instances").await;
    assert_eq!(list, json!([]));
    let (_, usage) = api.get("/api/v1/instances/usage").await;
    assert_eq!(usage, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn tracebacks_are_read_from_a_running_instance() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    env.make_runnable_with("shop", 19_180, 19_181, &["--simulate", "traceback"]);
    let url = "/api/v1/projects/shop/instances/main/tracebacks";

    let (status, body) = api.get(url).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "not_running");
    for q in ["limit=0", "limit=51", "limit=x", "from=1"] {
        let (status, body) = api.get(&format!("{url}?{q}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{q}: {body}");
        assert_eq!(body["error"], "bad_query", "{q}");
    }
    let (status, body) = api
        .get("/api/v1/projects/shop/instances/nope/tracebacks")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, info) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    let deadline = Instant::now() + WAIT;
    let page = loop {
        let (status, page) = api.get(&format!("{url}?limit=1")).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        if page["records"].as_array().is_some_and(|r| !r.is_empty()) {
            break page;
        }
        assert!(Instant::now() < deadline, "no traceback: {page}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let records = page["records"].as_array().expect("records");
    assert_eq!(records.len(), 1);
    let tb = &records[0];
    assert_eq!(tb["level"], "error");
    assert_eq!(
        tb["exceptions"],
        json!(["ValueError: Expected singleton: res.partner(1, 2)"])
    );
    assert!(tb["seq"].as_u64() < page["next"].as_u64(), "{page}");
    // Only entries with a traceback.
    let (_, all) = api.get(url).await;
    assert!(
        all["records"]
            .as_array()
            .expect("records")
            .iter()
            .all(|r| r["exceptions"].as_array().is_some_and(|e| !e.is_empty())),
        "{all}"
    );

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn instance_settings_are_saved_and_used_at_the_next_start() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    env.make_runnable("shop", 19_120, 19_121);
    let dir = env.project_dir("shop");
    let mut p = odhive_core::project::ProjectConfig::load(&dir).expect("load");
    p.env.0.insert("STAGE".into(), "project".into());
    p.env.0.insert("SHARED".into(), "project".into());
    p.save(&dir).expect("save");
    let url = "/api/v1/projects/shop/instances/main/settings";

    let (status, body) = api.get(url).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["settings"],
        json!({ "reload_mode": "auto", "autofix_mode": "auto", "sql_log": false, "extra_args": [], "env": {}, "http_port": 19_120, "gevent_port": 19_121 })
    );
    assert_eq!(body["project_env"], json!(["SHARED", "STAGE"]));
    assert!(
        body["managed_options"]
            .as_array()
            .is_some_and(|o| o.contains(&json!("--http-port"))),
        "{body}"
    );

    // Invalid settings are refused and nothing is written.
    let before = std::fs::read_to_string(dir.join("odhive.toml")).expect("read");
    let valid = json!({
        "reload_mode": "restart",
        "autofix_mode": "ask",
        "sql_log": true,
        "extra_args": ["--log-env=STAGE", "--log-env=SHARED"],
        "env": { "STAGE": "instance" },
        "http_port": 19_122,
        "gevent_port": 19_121,
    });
    for (patch, code, error) in [
        (
            json!({ "extra_args": ["--http-port=9000"] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "extra_args": [""] }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "env": { "1BAD": "x" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "env": { "OK": "a\u{0}b" } }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "env": { "BIG": "x".repeat(300 * 1024) } }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "reload_mode": "sometimes" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
        (
            json!({ "workers": 4 }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
        (
            json!({ "sql_log": "yes" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
        (
            json!({ "http_port": 80 }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "http_port": 19_121 }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "http_port": 70_000 }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
    ] {
        let mut req = valid.clone();
        for (k, v) in patch.as_object().expect("object") {
            req[k] = v.clone();
        }
        let (status, body) = api.put(url, req).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (code, Some(error)),
            "{patch} → {body}"
        );
    }
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/instances/nope/settings",
            valid.clone(),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_instance");
    let (status, body) = api
        .put(
            "/api/v1/projects/nope/instances/main/settings",
            valid.clone(),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        std::fs::read_to_string(dir.join("odhive.toml")).expect("read"),
        before
    );

    let (status, body) = api.put(url, valid.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["settings"], valid);
    let (_, body) = api.get(url).await;
    assert_eq!(body["settings"], valid);
    let (_, project) = api.get("/api/v1/projects/shop").await;
    let main = &project["instances"][0];
    assert_eq!(main["reload_mode"], "restart");
    assert_eq!(main["autofix_mode"], "ask");
    assert_eq!(main["sql_log"], true);
    // Env values stay out of the project view.
    assert!(!project.to_string().contains("STAGE"), "{project}");
    let saved = odhive_core::project::ProjectConfig::load(&dir).expect("load");
    assert_eq!(saved.instances[0].http_port, Some(19_122), "port saved");
    assert_eq!(saved.instances[0].gevent_port, Some(19_121));
    assert_eq!(main["http_port"], 19_122);

    // The instance runs with them: its own env wins over the project's.
    let (status, info) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    let deadline = Instant::now() + WAIT;
    loop {
        let (_, page) = api.get("/api/v1/projects/shop/instances/main/logs").await;
        let lines: Vec<&str> = page["records"]
            .as_array()
            .expect("records")
            .iter()
            .filter_map(|r| r["message"].as_str())
            .collect();
        let sql = page["records"]
            .as_array()
            .expect("records")
            .iter()
            .any(|r| r["logger"] == "odoo.sql_db" && r["level"] == "debug");
        if lines.contains(&"env STAGE=instance") && lines.contains(&"env SHARED=project") && sql {
            break;
        }
        assert!(Instant::now() < deadline, "env not logged: {lines:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Saving while it runs is allowed; it applies at the next start.
    let (status, body) = api
        .put(
            url,
            json!({ "reload_mode": "off", "autofix_mode": "off", "extra_args": [], "env": {} }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["settings"]["sql_log"], false, "left out = off");
    assert_eq!(
        body["settings"]["http_port"],
        Value::Null,
        "left out = automatic"
    );
    let (status, _) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        odhive_core::project::ProjectConfig::load(&dir)
            .expect("load")
            .instances[0]
            .env
            .is_empty()
    );
}

#[tokio::test]
async fn odoo_servers_are_added_to_a_project_and_ports_stay_unique() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    api.create_project("blog", &source).await;
    let dir = env.project_dir("shop");
    let url = "/api/v1/projects/shop/instances";

    // Pin a port on another project.
    let (status, body) = api
        .put(
            "/api/v1/projects/blog/instances/main/settings",
            json!({ "reload_mode": "auto", "autofix_mode": "auto", "extra_args": [], "env": {}, "http_port": 19_300 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let before = std::fs::read_to_string(dir.join("odhive.toml")).expect("read");
    for (req, code, error) in [
        (
            json!({ "id": "main" }),
            StatusCode::CONFLICT,
            "instance_exists",
        ),
        (
            json!({ "id": "Test" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "id": "test", "db": "shop_main" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "id": "test", "db": "a b" }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "id": "test", "http_port": 80 }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_project",
        ),
        (
            json!({ "id": "test", "http_port": 19_300 }),
            StatusCode::CONFLICT,
            "port_pinned",
        ),
        (
            json!({ "id": "test", "workers": 2 }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
        (json!({}), StatusCode::UNPROCESSABLE_ENTITY, "bad_body"),
    ] {
        let (status, body) = api.post(url, Some(req.clone())).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (code, Some(error)),
            "{req} → {body}"
        );
    }
    let (status, body) = api
        .post(
            "/api/v1/projects/nope/instances",
            Some(json!({ "id": "test" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        std::fs::read_to_string(dir.join("odhive.toml")).expect("read"),
        before,
        "nothing written"
    );

    let (status, project) = api
        .post(url, Some(json!({ "id": "test", "http_port": 19_301 })))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    let ids: Vec<&str> = project["instances"]
        .as_array()
        .expect("instances")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();
    assert_eq!(ids, ["main", "test"]);
    assert_eq!(project["instances"][1]["db"], "shop_test");
    assert_eq!(project["instances"][1]["http_port"], 19_301);
    let (status, project) = api
        .post(url, Some(json!({ "id": "demo", "db": "demo_db" })))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    assert_eq!(project["instances"][2]["db"], "demo_db");
    assert_eq!(project["instances"][2]["http_port"], Value::Null);

    // Settings can't take a port set for another project either.
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/instances/test/settings",
            json!({ "reload_mode": "auto", "autofix_mode": "auto", "extra_args": [], "env": {}, "gevent_port": 19_300 }),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::CONFLICT, Some("port_pinned")),
        "{body}"
    );
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("blog/main")),
        "{body}"
    );

    // Nor a port pinned for another project's mail catcher.
    let blog = env.project_dir("blog");
    let mut cfg = odhive_core::project::ProjectConfig::load(&blog).expect("load blog");
    cfg.mail.port = Some(19_310);
    cfg.save(&blog).expect("save blog");
    let (status, body) = api
        .post(url, Some(json!({ "id": "mailed", "http_port": 19_310 })))
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::CONFLICT, Some("port_pinned")),
        "{body}"
    );
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("mail catcher of blog")),
        "{body}"
    );
}

#[tokio::test]
async fn project_options_are_checked_saved_and_secrets_never_returned() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let dir = env.project_dir("shop");
    let url = "/api/v1/projects/shop/options";

    let (status, body) = api.get(url).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["options"], json!({}));
    assert_eq!(body["secrets_set"], json!([]));
    assert!(
        body["managed_keys"]
            .as_array()
            .is_some_and(|k| k.contains(&json!("addons_path"))),
        "{body}"
    );

    let before = std::fs::read_to_string(dir.join("odhive.toml")).expect("read");
    for (req, error) in [
        (
            json!({ "options": { "http_port": "9000" } }),
            "managed_option",
        ),
        (json!({ "options": { "save": "True" } }), "cli_only_option"),
        (
            json!({ "options": { "limit_time_cpu": "soon" } }),
            "invalid_option",
        ),
        (
            json!({ "options": { "admin_passwd": "x" } }),
            "secret_in_options",
        ),
        (
            json!({ "options": {}, "secrets": { "log_level": "debug" } }),
            "not_secret",
        ),
        (json!({ "options": {}, "extra": 1 }), "bad_body"),
    ] {
        let (status, body) = api.put(url, req.clone()).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(error)),
            "{req} → {body}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("odhive.toml")).expect("read"),
        before
    );

    let (status, body) = api
        .put(
            url,
            json!({
                "options": { "log_level": "debug", "x_module_key": "on" },
                "secrets": { "admin_passwd": "s3cret-value" },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let expected = json!({ "log_level": "debug", "x_module_key": "on" });
    assert_eq!(body["options"], expected);
    assert_eq!(body["secrets_set"], json!(["admin_passwd"]));
    let (_, read) = api.get(url).await;
    assert_eq!(read, body);
    for shown in [&body, &read, &api.get("/api/v1/projects/shop").await.1] {
        assert!(!shown.to_string().contains("s3cret-value"), "{shown}");
    }

    // A reveal answers with one saved secret, never cached.
    let reveal = "/api/v1/projects/shop/options/reveal";
    let resp = api
        .respond(Method::POST, reveal, Some(json!({ "key": "admin_passwd" })))
        .await;
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .map(|v| v.as_bytes()),
        Some(&b"no-store"[..])
    );
    let (status, body) = split(resp).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "key": "admin_passwd", "value": "s3cret-value" })
    );
    for (key, status, error) in [
        ("db_password", StatusCode::NOT_FOUND, "secret_not_set"),
        ("log_level", StatusCode::UNPROCESSABLE_ENTITY, "not_secret"),
    ] {
        let (s, body) = api.post(reveal, Some(json!({ "key": key }))).await;
        assert_eq!((s, body["error"].as_str()), (status, Some(error)), "{body}");
    }
    let (status, _) = api
        .post(
            "/api/v1/projects/nope/options/reveal",
            Some(json!({ "key": "admin_passwd" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A secret not named in the update keeps its value; null removes it.
    let (_, body) = api
        .put(url, json!({ "options": { "list_db": "False" } }))
        .await;
    assert_eq!(body["secrets_set"], json!(["admin_passwd"]));
    let saved = odhive_core::project::ProjectConfig::load(&dir).expect("load");
    assert_eq!(saved.odoo_options.get("admin_passwd"), Some("s3cret-value"));
    assert_eq!(saved.odoo_options.get("log_level"), None, "replaced");
    assert_eq!(saved.odoo_options.get("list_db"), Some("False"));
    let (_, body) = api
        .put(
            url,
            json!({ "options": {}, "secrets": { "admin_passwd": null } }),
        )
        .await;
    assert_eq!(body["secrets_set"], json!([]));

    let (status, body) = api.get("/api/v1/projects/nope/options").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn options_preview_save_writes_odoo_conf_and_import_reads_one() {
    use std::os::unix::fs::PermissionsExt;

    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let dir = env.project_dir("shop");
    let conf = dir.join("odoo.conf");
    let update = json!({
        "options": { "log_level": "debug" },
        "secrets": { "admin_passwd": "s3cret-value" },
    });

    // A preview renders what a start writes, masks secrets, writes nothing.
    let (status, preview) = api
        .post(
            "/api/v1/projects/shop/options/preview",
            Some(update.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let text = preview["text"].as_str().expect("text");
    for line in [
        "log_level = debug",
        "admin_passwd = ********",
        "http_interface = 127.0.0.1",
        "data_dir = ",
    ] {
        assert!(text.contains(line), "{line} missing: {text}");
    }
    assert!(!preview.to_string().contains("s3cret-value"));
    assert!(
        !preview["saved"]
            .as_str()
            .expect("saved")
            .contains("log_level")
    );
    assert!(
        !conf.exists()
            || !std::fs::read_to_string(&conf)
                .expect("read")
                .contains("debug")
    );
    let (status, body) = api
        .post(
            "/api/v1/projects/shop/options/preview",
            Some(json!({ "options": { "list_db": "maybe" } })),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_option"))
    );

    // Saving writes odoo.conf (0600): the preview with the real secret.
    let (status, body) = api.put("/api/v1/projects/shop/options", update).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["conf_path"], conf.display().to_string());
    let written = std::fs::read_to_string(&conf).expect("odoo.conf");
    assert_eq!(written, text.replace("********", "s3cret-value"));
    let mode = std::fs::metadata(&conf).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let (_, preview) = api
        .post(
            "/api/v1/projects/shop/options/preview",
            Some(json!({ "options": { "log_level": "debug" } })),
        )
        .await;
    assert_eq!(preview["text"], preview["saved"], "nothing changed");

    // The saved file as a read: what was written, secrets masked.
    let (status, read) = api.get("/api/v1/projects/shop/options/conf").await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["text"], preview["saved"]);
    assert_eq!(read["path"], conf.display().to_string());
    assert!(!read.to_string().contains("s3cret-value"), "{read}");
    assert_eq!(
        read["text"]
            .as_str()
            .expect("text")
            .replace("********", "s3cret-value"),
        written
    );
    let (status, body) = api.get("/api/v1/projects/nope/options/conf").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // An import reads options and reports what belongs elsewhere.
    let file = "[options]\nlog_level = warn\nlist_db = False\nhttp_port = 8070\n\
                db_password = pw\naddons_path = /opt/extra\nx_custom = 1\n[queue_job]\nchannels = root:2\n";
    let (status, imported) = api
        .post(
            "/api/v1/projects/shop/options/import",
            Some(json!({ "text": file })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(
        imported["options"],
        json!({ "log_level": "warn", "list_db": "False", "x_custom": "1" })
    );
    assert_eq!(imported["secrets"], json!({ "db_password": "pw" }));
    let warnings = imported["warnings"].to_string();
    for part in ["http_port = 8070", "/opt/extra", "[queue_job]", "x_custom"] {
        assert!(warnings.contains(part), "{part} missing: {warnings}");
    }
    // Nothing was saved by the import.
    let saved = odhive_core::project::ProjectConfig::load(&dir).expect("load");
    assert_eq!(saved.odoo_options.get("log_level"), Some("debug"));
    let (status, body) = api
        .post(
            "/api/v1/projects/shop/options/import",
            Some(json!({ "text": "log_level = warn\n" })),
        )
        .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("bad_conf")),
        "{body}"
    );
}

#[tokio::test]
async fn the_mail_catcher_listens_and_goes_into_odoo_conf_while_it_is_on() {
    use tokio::io::AsyncBufReadExt;

    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    env.make_runnable("shop", 19_160, 19_161);
    let dir = env.project_dir("shop");
    let set_catch = |on: bool| {
        let mut p = odhive_core::project::ProjectConfig::load(&dir).expect("load");
        p.mail.catch = on;
        p.odoo_options
            .0
            .insert("smtp_server".into(), "smtp.example.com".into());
        p.save(&dir).expect("save");
    };
    let preview = || async {
        let (status, body) = api
            .post(
                "/api/v1/projects/shop/options/preview",
                Some(json!({ "options": { "smtp_server": "smtp.example.com" } })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["text"].as_str().expect("text").to_owned()
    };

    // Off: the project's own SMTP settings, no keys set by OdHive.
    set_catch(false);
    assert!(preview().await.contains("smtp_server = smtp.example.com\n"));
    let (_, options) = api.get("/api/v1/projects/shop/options").await;
    assert_eq!(options["mail_keys"], json!([]));

    // On: a listener on loopback, and odoo.conf points at it.
    set_catch(true);
    let text = preview().await;
    assert!(text.contains("smtp_server = 127.0.0.1\n"), "{text}");
    assert!(!text.contains("smtp.example.com"), "{text}");
    let port: u16 = text
        .lines()
        .find_map(|l| l.strip_prefix("smtp_port = "))
        .expect("smtp_port")
        .parse()
        .expect("port");
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("catcher");
    let mut greeting = String::new();
    tokio::io::BufReader::new(stream)
        .read_line(&mut greeting)
        .await
        .expect("greeting");
    assert!(greeting.starts_with("220 "), "{greeting}");
    let (_, options) = api.get("/api/v1/projects/shop/options").await;
    assert!(
        options["mail_keys"]
            .as_array()
            .expect("keys")
            .contains(&json!("smtp_server"))
    );

    // A start writes the same conf.
    let (status, info) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    let written = std::fs::read_to_string(dir.join("odoo.conf")).expect("conf");
    assert!(
        written.contains(&format!("smtp_port = {port}\n")),
        "{written}"
    );
    let (status, _) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK);

    // Off again: the listener is gone.
    set_catch(false);
    assert!(preview().await.contains("smtp_server = smtp.example.com\n"));
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn projects_show_the_git_branch_of_their_addons() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    let project = api.create_project("shop", &source).await;
    assert_eq!(project["git"], json!([]));

    // The project's own addons/ folder sits in a checkout of the project.
    let dir = env.project_dir("shop");
    std::fs::create_dir_all(dir.join(".git")).expect("mkdir");
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/feature/pos\n").expect("write");
    let (status, project) = api.get("/api/v1/projects/shop").await;
    assert_eq!(status, StatusCode::OK, "{project}");
    assert_eq!(
        project["git"],
        json!([{ "repo": dir.display().to_string(), "branch": "feature/pos", "commit": null }])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn instance_run_elsewhere_is_shown_and_can_be_stopped() {
    let env = Env::new();
    let ours = env.app();
    // A second service on the same home stands in for a foreground
    // `odhive start` in a terminal.
    let other = env.app();
    let source = ours.add_source(&env.source_dir()).await;
    ours.create_project("shop", &source).await;
    env.make_runnable("shop", 19_110, 19_111);

    let (status, body) = other
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_main(&other, "shop", "running", |m| state(m) == "running").await;

    let main = wait_main(&ours, "shop", "external", |m| !m["external"].is_null()).await;
    assert_eq!(main["live"], Value::Null);
    assert_eq!(main["external"]["http_port"], 19_110);
    let (_, usage) = ours.get("/api/v1/instances/usage").await;
    assert_eq!(usage[0]["instance"], "main", "{usage}");
    assert_eq!(usage[0]["pid"], main["external"]["pid"]);
    assert_eq!(main["external"]["supervisor"], std::process::id());
    for action in ["start", "restart"] {
        let (status, body) = ours
            .post(
                &format!("/api/v1/projects/shop/instances/main/{action}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert_eq!(body["error"], "running_elsewhere");
    }
    let (status, body) = ours.delete("/api/v1/projects/shop").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let (status, body) = ours
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["was_running"], true);
    assert_eq!(body["status"], Value::Null);
    // The supervising service sees an ordinary exit.
    wait_main(&other, "shop", "stopped", |m| state(m) == "stopped").await;
    let main = wait_main(&ours, "shop", "gone", |m| m["external"].is_null()).await;
    assert_eq!(main["live"], Value::Null);
}

/// Waits for the fake editor to record its arguments.
async fn editor_args(out: &std::path::Path) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let text = std::fs::read_to_string(out).unwrap_or_default();
        if text.ends_with("END\n") {
            return text;
        }
        assert!(Instant::now() < deadline, "editor never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn open_file_starts_the_editor_only_inside_allowed_roots() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let url = "/api/v1/projects/shop/open-file";
    let project = env.project_dir("shop");
    let module = project.join("addons/sale_x/models");
    std::fs::create_dir_all(&module).expect("mkdir");
    let file = module.join("order.py");
    std::fs::write(&file, "x = 1\n").expect("write");
    let outside = env.home.join("secret.py");
    std::fs::write(&outside, "token = 1\n").expect("write");
    symlink(&outside, module.join("link.py")).expect("symlink");
    let p = |path: &std::path::Path| path.to_str().expect("utf8").to_owned();

    // Without a usable editor (an empty PATH is not in our hands here,
    // so configure one that does not exist).
    let mut cfg = odhive_core::config::GlobalConfig::load(&env.paths.config_file())
        .expect("load")
        .expect("exists");
    cfg.editor = Some(vec![p(&env.home.join("no-such-editor"))]);
    cfg.save(&env.paths.config_file()).expect("save");
    let (status, body) = api
        .post(url, Some(json!({ "path": p(&file), "line": 3 })))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_editor");

    // A fake editor that records its argv.
    let out = env.home.join("editor-args.txt");
    let editor = env.home.join("fake-editor");
    std::fs::write(
        &editor,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" END > '{}'\n",
            out.display()
        ),
    )
    .expect("write");
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    cfg.editor = Some(vec![p(&editor), "--goto".into(), "{file}:{line}".into()]);
    cfg.save(&env.paths.config_file()).expect("save");

    // Refused: outside the roots, escapes, relative, missing, bad lines.
    for (path, line, code, error) in [
        (p(&outside), 1, StatusCode::FORBIDDEN, "path_not_allowed"),
        (
            p(&module.join("link.py")),
            1,
            StatusCode::FORBIDDEN,
            "path_not_allowed",
        ),
        (
            format!("{}/../../../../secret.py", module.display()),
            1,
            StatusCode::FORBIDDEN,
            "path_not_allowed",
        ),
        (
            "/etc/passwd".into(),
            1,
            StatusCode::FORBIDDEN,
            "path_not_allowed",
        ),
        (
            "addons/sale_x/models/order.py".into(),
            1,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_location",
        ),
        (
            p(&module.join("nope.py")),
            1,
            StatusCode::NOT_FOUND,
            "file_not_found",
        ),
        (p(&module), 1, StatusCode::NOT_FOUND, "file_not_found"),
        (
            p(&file),
            0,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_location",
        ),
    ] {
        let (status, body) = api
            .post(url, Some(json!({ "path": path, "line": line })))
            .await;
        assert_eq!(
            (status, body["error"].as_str()),
            (code, Some(error)),
            "{path}:{line} → {body}"
        );
    }
    let (status, body) = api
        .post(
            "/api/v1/projects/nope/open-file",
            Some(json!({ "path": p(&file), "line": 1 })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _) = api
        .post(
            url,
            Some(json!({ "path": p(&file), "line": 1, "shell": "rm -rf /" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!out.exists(), "nothing refused may start the editor");

    // Allowed: a project file and an Odoo source file.
    let (status, body) = api
        .post(url, Some(json!({ "path": p(&file), "line": 42 })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        editor_args(&out).await,
        format!("--goto\n{}:42\nEND\n", file.display())
    );
    std::fs::remove_file(&out).expect("rm");
    let odoo_file = env.source_dir().join("odoo/release.py");
    let (status, body) = api
        .post(url, Some(json!({ "path": p(&odoo_file), "line": 1 })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        editor_args(&out).await,
        format!("--goto\n{}:1\nEND\n", odoo_file.display())
    );
}

#[tokio::test]
async fn open_file_maps_container_paths_of_an_odoo_in_a_container_project() {
    use std::os::unix::fs::PermissionsExt;

    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let url = "/api/v1/projects/shop/open-file";
    let project = env.project_dir("shop");
    let module = project.join("addons/sale_x");
    std::fs::create_dir_all(module.join("models")).expect("mkdir");
    std::fs::write(module.join("__manifest__.py"), "{'name': 'X'}\n").expect("write");
    let file = module.join("models/order.py");
    std::fs::write(&file, "x = 1\n").expect("write");
    let mut config = odhive_core::project::ProjectConfig::load(&project).expect("load");
    config.odoo.container = true;
    config.python = None;
    config.save(&project).expect("save");

    let out = env.home.join("editor-args.txt");
    let editor = env.home.join("fake-editor");
    std::fs::write(
        &editor,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" END > '{}'\n",
            out.display()
        ),
    )
    .expect("write");
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let mut cfg = odhive_core::config::GlobalConfig::load(&env.paths.config_file())
        .expect("load")
        .expect("exists");
    cfg.editor = Some(vec![
        editor.to_str().expect("utf8").to_owned(),
        "{file}:{line}".into(),
    ]);
    cfg.save(&env.paths.config_file()).expect("save");

    // Refused: the container's venv and image, and escapes out of a mount.
    for path in [
        "/odhive/venv/lib/python3.12/site-packages/werkzeug/serving.py",
        "/usr/local/lib/python3.12/threading.py",
        "/odhive/addons/0/../../../../etc/passwd",
    ] {
        let (status, body) = api
            .post(url, Some(json!({ "path": path, "line": 1 })))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path} → {body}");
        assert_eq!(body["error"], "path_not_allowed");
    }
    assert!(!out.exists(), "nothing refused may start the editor");

    // A frame in an addon and one in the Odoo source open the host files.
    for (logged, host) in [
        ("/odhive/addons/0/sale_x/models/order.py", file.clone()),
        (
            "/odhive/source/odoo/release.py",
            env.source_dir().join("odoo/release.py"),
        ),
    ] {
        let (status, body) = api
            .post(url, Some(json!({ "path": logged, "line": 7 })))
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{logged} → {body}");
        assert_eq!(
            editor_args(&out).await,
            format!("{}:7\nEND\n", host.display())
        );
        std::fs::remove_file(&out).expect("rm");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn install_module_restarts_with_i_once() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    env.make_runnable("shop", 19_150, 19_151);
    let dir = env.project_dir("shop").join("addons/new_mod");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("__manifest__.py"), "{}").expect("manifest");

    // Checked like an update, and `all` is refused.
    let install = "/api/v1/projects/shop/instances/main/install";
    for (body, code) in [
        (json!({ "modules": [] }), "invalid_modules"),
        (json!({ "modules": ["all"] }), "invalid_modules"),
        (json!({ "modules": ["--update=base"] }), "invalid_modules"),
        (json!({ "modules": ["gone"] }), "unknown_modules"),
    ] {
        let (status, err) = api.post(install, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {err}");
        assert_eq!(err["error"], code, "{body}");
    }
    let (_, list) = api.get("/api/v1/instances").await;
    assert_eq!(list, json!([]));
    let (status, _) = api
        .post(
            "/api/v1/projects/shop/instances/nope/install",
            Some(json!({ "modules": ["new_mod"] })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, info) = api
        .post(install, Some(json!({ "modules": ["new_mod"] })))
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    wait_main(&api, "shop", "running", |m| state(m) == "running").await;
    let registry = async || {
        let deadline = Instant::now() + WAIT;
        loop {
            let (_, page) = api.get("/api/v1/projects/shop/instances/main/logs").await;
            let text = page.to_string();
            if text.contains("Registry loaded") {
                return text;
            }
            assert!(Instant::now() < deadline, "no registry: {page}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let text = registry().await;
    assert!(text.contains("Installing module new_mod "), "{text}");

    // Only that run: a plain restart (new log) doesn't install again.
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/restart", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_main(&api, "shop", "running", |m| state(m) == "running").await;
    let text = registry().await;
    assert!(!text.contains("Installing module"), "{text}");

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn module_actions_install_and_update_in_one_restart() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    env.make_runnable("shop", 19_170, 19_171);
    let manifest = |dir: std::path::PathBuf, text: &str| {
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("__manifest__.py"), text).expect("manifest");
    };
    let addons = env.project_dir("shop").join("addons");
    manifest(env.source_dir().join("odoo/addons/base"), "{}");
    manifest(
        env.source_dir().join("addons/sale"),
        "{'depends': ['base']}",
    );
    manifest(addons.join("shop_custom"), "{'depends': ['sale']}");
    manifest(addons.join("needs_web"), "{'depends': ['sale', 'website']}");
    manifest(addons.join("loop_a"), "{'depends': ['loop_b']}");
    manifest(addons.join("loop_b"), "{'depends': ['loop_a']}");
    manifest(addons.join("old_mod"), "{'installable': False}");

    // Refused before anything runs.
    let url = "/api/v1/projects/shop/instances/main/modules";
    for (body, code) in [
        (json!({}), "invalid_modules"),
        (json!({ "install": ["all"] }), "invalid_modules"),
        (json!({ "update": ["--init=base"] }), "invalid_modules"),
        (json!({ "install": ["gone"] }), "unknown_modules"),
        (json!({ "install": ["needs_web"] }), "unloadable_modules"),
        (json!({ "update": ["old_mod"] }), "unloadable_modules"),
        (json!({ "install": ["loop_a"] }), "dependency_cycle"),
    ] {
        let (status, err) = api.post(url, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {err}");
        assert_eq!(err["error"], code, "{body}");
    }
    let (status, err) = api
        .post(url, Some(json!({ "install": ["needs_web"] })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        err["message"],
        "needs_web can't be loaded: website (not found in the project's module folders)"
    );
    let (status, _) = api.post(url, Some(json!({ "uninstall": ["sale"] }))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, list) = api.get("/api/v1/instances").await;
    assert_eq!(list, json!([]));
    let (status, _) = api
        .post(
            "/api/v1/projects/shop/instances/nope/modules",
            Some(json!({ "install": ["sale"] })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Several modules, installed and updated by one start.
    let (status, info) = api
        .post(
            url,
            Some(json!({ "install": ["shop_custom", "sale"], "update": ["base"] })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    wait_main(&api, "shop", "running", |m| state(m) == "running").await;
    let deadline = Instant::now() + WAIT;
    let text = loop {
        let (_, page) = api.get("/api/v1/projects/shop/instances/main/logs").await;
        let text = page.to_string();
        if text.contains("Registry loaded") {
            break text;
        }
        assert!(Instant::now() < deadline, "no registry: {page}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    for line in [
        "Installing module shop_custom ",
        "Installing module sale ",
        "Loading module base (2/42)",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn update_module_restarts_with_u_once_and_lists_modules() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    env.make_runnable("shop", 19_140, 19_141);
    for dir in [
        env.project_dir("shop").join("addons/shop_custom"),
        env.source_dir().join("addons/sale"),
    ] {
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("__manifest__.py"), "{}").expect("manifest");
    }

    let (status, list) = api.get("/api/v1/projects/shop/modules").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let modules = list["modules"].as_array().expect("modules");
    assert_eq!(modules[0], json!({ "name": "shop_custom", "custom": true }));
    assert!(
        modules.contains(&json!({ "name": "sale", "custom": false })),
        "{list}"
    );

    // Names are checked before anything runs: no option or list smuggling.
    let update = "/api/v1/projects/shop/instances/main/update";
    for (body, code) in [
        (json!({ "modules": [] }), "invalid_modules"),
        (json!({ "modules": ["--init=base"] }), "invalid_modules"),
        (json!({ "modules": ["sale,stock"] }), "invalid_modules"),
        (json!({ "modules": ["nope"] }), "unknown_modules"),
    ] {
        let (status, err) = api.post(update, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {err}");
        assert_eq!(err["error"], code, "{body}");
    }
    let (_, list) = api.get("/api/v1/instances").await;
    assert_eq!(list, json!([]));
    let (status, _) = api
        .post(
            "/api/v1/projects/shop/instances/nope/update",
            Some(json!({ "modules": ["sale"] })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A stopped instance starts with `-u`.
    let (status, info) = api
        .post(update, Some(json!({ "modules": ["shop_custom", "sale"] })))
        .await;
    assert_eq!(status, StatusCode::OK, "{info}");
    wait_main(&api, "shop", "running", |m| state(m) == "running").await;
    let loaded = async |module: &str| {
        let deadline = Instant::now() + WAIT;
        loop {
            let (_, page) = api.get("/api/v1/projects/shop/instances/main/logs").await;
            let text = page.to_string();
            if text.contains("Registry loaded") {
                return text.contains(&format!("Loading module {module} "));
            }
            assert!(Instant::now() < deadline, "no registry: {page}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    assert!(loaded("shop_custom").await);
    assert!(loaded("sale").await);

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn module_index_lists_filters_and_details_modules() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let manifest = |dir: std::path::PathBuf, text: &str| {
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("__manifest__.py"), text).expect("manifest");
    };
    let addons = env.project_dir("shop").join("addons");
    manifest(env.source_dir().join("odoo/addons/base"), "{}");
    manifest(
        env.source_dir().join("addons/sale"),
        "{'name': 'Sales', 'category': 'Sales/Sales', 'application': True, 'summary': 'Quotations'}",
    );
    manifest(addons.join("sale"), "{'name': 'My sale fork'}");
    manifest(
        addons.join("shop_custom"),
        "{'depends': ['sale'], 'category': 'Sales'}",
    );
    manifest(addons.join("needs_web"), "{'depends': ['sale', 'website']}");
    manifest(addons.join("loop_a"), "{'depends': ['loop_b']}");
    manifest(addons.join("loop_b"), "{'depends': ['loop_a']}");
    // Code in a manifest is never run.
    manifest(
        addons.join("evil"),
        "{'name': __import__('os').system('touch pwned')}",
    );

    let (status, list) = api.get("/api/v1/projects/shop/module-index").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let names = |list: &Value| -> Vec<String> {
        list["modules"]
            .as_array()
            .expect("modules")
            .iter()
            .map(|m| m["technical_name"].as_str().expect("name").to_owned())
            .collect()
    };
    assert_eq!(
        names(&list),
        [
            "base",
            "evil",
            "loop_a",
            "loop_b",
            "needs_web",
            "sale",
            "shop_custom"
        ]
    );
    assert_eq!(list["total"], 7);
    assert_eq!(list["cycles"], json!([["loop_a", "loop_b"]]));
    assert_eq!(
        list["categories"],
        json!(["Sales", "Sales/Sales", "Uncategorized"])
    );
    // The instance's database can't be read here (no server): reported,
    // left out of the states.
    assert_eq!(list["databases"][0]["name"], "shop_main");
    assert!(list["databases"][0]["error"].is_string(), "{list}");
    let sale = &list["modules"][5];
    assert_eq!(sale["name"], "Sales");
    assert_eq!(sale["source"], "odoo", "Odoo's copy wins");
    assert_eq!(sale["shadowed"], 1);
    assert_eq!(sale["application"], true);
    assert_eq!(sale["states"], json!({}));
    assert!(list["modules"][1]["error"].is_string(), "{list}");
    assert!(!env.project_dir("shop").join("pwned").exists());

    for (query, want) in [
        ("q=QUOTATION", vec!["sale"]),
        ("q=loop", vec!["loop_a", "loop_b"]),
        ("source=custom&q=shop", vec!["shop_custom"]),
        ("category=sales", vec!["sale", "shop_custom"]),
        (
            "state=problems",
            vec!["evil", "loop_a", "loop_b", "needs_web"],
        ),
        ("state=installed", vec![]),
    ] {
        let (status, list) = api
            .get(&format!("/api/v1/projects/shop/module-index?{query}"))
            .await;
        assert_eq!(status, StatusCode::OK, "{query}: {list}");
        assert_eq!(names(&list), want, "{query}");
        assert_eq!(list["total"], 7);
    }
    let long = "x".repeat(201);
    for (query, status, code) in [
        (
            format!("q={long}"),
            StatusCode::BAD_REQUEST,
            "invalid_filter",
        ),
        (
            "database=other".into(),
            StatusCode::BAD_REQUEST,
            "unknown_database",
        ),
        ("source=elsewhere".into(), StatusCode::BAD_REQUEST, ""),
        ("sort=name".into(), StatusCode::BAD_REQUEST, ""),
    ] {
        let (got, err) = api
            .get(&format!("/api/v1/projects/shop/module-index?{query}"))
            .await;
        assert_eq!(got, status, "{query}: {err}");
        if !code.is_empty() {
            assert_eq!(err["error"], code, "{query}");
        }
    }
    let (status, _) = api.get("/api/v1/projects/nope/module-index").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Detail: manifest, shadowed copy, dependencies and tree.
    let (status, detail) = api
        .get("/api/v1/projects/shop/module-index/shop_custom")
        .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["module"]["source"], "custom");
    assert_eq!(detail["module"]["manifest"]["depends"], json!(["sale"]));
    assert_eq!(detail["dependencies"]["depends"], json!(["sale"]));
    assert_eq!(detail["tree"]["root"]["depends"][0]["name"], "sale");
    assert_eq!(detail["tree"]["truncated"], false);
    let (_, sale) = api.get("/api/v1/projects/shop/module-index/sale").await;
    assert_eq!(
        sale["dependencies"]["used_by"],
        json!(["needs_web", "shop_custom"])
    );
    assert_eq!(sale["module"]["shadowed"][0]["source"], "custom");
    let (_, web) = api
        .get("/api/v1/projects/shop/module-index/needs_web")
        .await;
    assert_eq!(
        web["dependencies"]["problems"],
        json!({ "website": "missing" })
    );
    let (_, looped) = api.get("/api/v1/projects/shop/module-index/loop_a").await;
    assert_eq!(looped["dependencies"]["in_cycle"], true);

    for (path, status, code) in [
        ("website", StatusCode::NOT_FOUND, "module_not_found"),
        ("Bad-Name", StatusCode::BAD_REQUEST, "invalid_module"),
        ("..", StatusCode::BAD_REQUEST, "invalid_module"),
    ] {
        let (got, err) = api
            .get(&format!("/api/v1/projects/shop/module-index/{path}"))
            .await;
        assert_eq!(got, status, "{path}: {err}");
        assert_eq!(err["error"], code, "{path}");
    }
}
