//! `GET /projects/{name}/postgres` and `/databases`: the project's
//! PostgreSQL server and the databases on it.

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use axum::body::Body;
use axum::http::StatusCode;
use odhive_core::project::ProjectConfig;
use odhive_server::security::{RequestLimits, UploadLimits};
use odhive_server::{AppConfig, app};
use serde_json::{Value, json};

mod common;
use common::Env;
use common::pg::TempPg;

#[tokio::test]
async fn project_db_settings_are_used_and_the_password_never_shown() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;

    // Bound then dropped: nothing listens there.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind")
        .port();
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({
                "options": {
                    "db_host": "127.0.0.1",
                    "db_port": port.to_string(),
                    "db_user": "odoo_dev",
                },
                "secrets": { "db_password": "pg-s3cret-value" },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = api.get("/api/v1/projects/shop/postgres").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.to_string().contains("pg-s3cret-value"), "{body}");
    assert_eq!(
        body["settings"],
        json!({
            "socket_dirs": [],
            "host": "127.0.0.1",
            "port": port,
            "user": "odoo_dev",
            "password_set": true,
            "ssl_mode": "prefer",
        })
    );
    assert_eq!(body["check"]["status"], "error", "{body}");
    assert_eq!(body["check"]["id"], "postgresql");
    assert!(body["server"].is_null());
    let tried = format!("127.0.0.1:{port}");
    assert!(
        body["check"]["details"]
            .as_array()
            .expect("details")
            .iter()
            .any(|d| d.as_str().is_some_and(|d| d.starts_with(&tried))),
        "{body}"
    );

    let (status, body) = api.get("/api/v1/projects/nope/postgres").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn tls_only_sslmode_is_reported() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": { "db_host": "127.0.0.1", "db_sslmode": "verify-full" } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = api.get("/api/v1/projects/shop/postgres").await;
    assert_eq!(body["settings"]["ssl_mode"], "verify-full");
    assert_eq!(body["check"]["status"], "error");
    assert!(
        body["check"]["summary"]
            .as_str()
            .is_some_and(|s| s.contains("needs TLS")),
        "{body}"
    );
}

#[tokio::test]
async fn database_list_reports_an_unusable_server_and_echoes_the_filter() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind")
        .port();
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({
                "options": {
                    "db_host": "127.0.0.1",
                    "db_port": port.to_string(),
                    "dbfilter": "^%d$",
                },
                "secrets": { "db_password": "pg-s3cret-value" },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = api.get("/api/v1/projects/shop/databases").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.to_string().contains("pg-s3cret-value"), "{body}");
    assert_eq!(body["databases"], json!([]));
    assert_eq!(body["error"]["status"], "error", "{body}");
    assert_eq!(body["filter"], "^%d$");
    assert!(body["filter_note"].as_str().is_some(), "{body}");
    assert_eq!(body["hidden"], 0);
    assert_eq!(body["settings"]["port"], port);

    let (status, _) = api.get("/api/v1/projects/nope/databases").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn database_creation_is_refused_before_anything_runs() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let create = |body: serde_json::Value| {
        let api = &api;
        async move {
            api.post("/api/v1/projects/shop/databases", Some(body))
                .await
        }
    };

    // Names that could break out of an argument or a query.
    for name in [
        "x;DROP DATABASE postgres",
        "x'y",
        "x\"y",
        "two words",
        "x;--",
        "--x",
        "-x",
        "_x",
        "a",
        "",
    ] {
        let (status, body) = create(json!({ "name": name, "password": "pw" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert!(
            ["invalid_name", "invalid_request"].contains(&body["error"].as_str().unwrap_or("")),
            "{name:?}: {body}"
        );
    }
    for (field, value) in [
        ("language", json!("en-US")),
        ("country", json!("BEL")),
        ("login", json!(" admin")),
        ("modules", json!(["../../etc"])),
        ("modules", json!(["sale,stock"])),
    ] {
        let mut body = json!({ "name": "shop_main", "password": "pw" });
        body[field] = value;
        let (status, body) = create(body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {body}");
        assert_eq!(body["error"], "invalid_request", "{body}");
    }
    let (status, _) = create(json!({ "name": "shop_main" })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "password is required"
    );
    let (status, _) = create(json!({ "name": "shop_main", "password": "pw", "x": 1 })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown fields are refused"
    );

    // No venv yet.
    let (status, body) = create(json!({ "name": "shop_main", "password": "pw" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_venv");

    // Modules must exist in the project's addons paths.
    env.make_runnable("shop", 18_069, 18_072);
    let (status, body) = create(json!({
        "name": "shop_main",
        "password": "pw",
        "modules": ["sale", "base"],
    }))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "unknown_modules");
    assert!(body["message"].as_str().is_some_and(|m| m.contains("sale")));

    // A server that cannot be used is reported before a job starts.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind")
        .port();
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": { "db_host": "127.0.0.1", "db_port": port.to_string() } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = create(json!({ "name": "shop_main", "password": "Very-s3cret" })).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "postgres_unavailable");
    assert!(!body.to_string().contains("Very-s3cret"));
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");

    let (status, _) = api
        .post(
            "/api/v1/projects/nope/databases",
            Some(json!({ "name": "shop_main", "password": "pw" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

const RESTORE: &str = "/api/v1/projects/shop/databases/restore";

/// Stand-ins for the PostgreSQL client tools: present, but do nothing.
fn dummy_pg_tools(dir: &Path, names: &[&str]) {
    std::fs::create_dir_all(dir).expect("mkdir");
    for name in names {
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").expect("write");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

/// Staging folders left in the project's data folder.
fn leftovers(env: &Env) -> Vec<String> {
    std::fs::read_dir(env.project_dir("shop").join("data"))
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(".odhive-restore-"))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn restore_is_refused_before_anything_runs() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let up = |query: &str| {
        let api = &api;
        let path = format!("{RESTORE}?{query}");
        async move { api.upload(&path, Body::from("SELECT 1;"), None).await }
    };

    for name in [
        "x;DROP DATABASE postgres",
        "x'y",
        "x\"y",
        "two words",
        "x;--",
        "-x",
        "_x",
        "a",
    ] {
        let encoded: String = name
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let (status, body) = up(&format!("name={encoded}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert!(
            ["invalid_name", "invalid_request"].contains(&body["error"].as_str().unwrap_or("")),
            "{name:?}: {body}"
        );
    }
    let (status, _) = up("").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "name is required");
    let (status, _) = up("name=shop_main&x=1").await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "unknown fields are refused"
    );
    let (status, _) = api
        .upload(
            "/api/v1/projects/nope/databases/restore?name=shop_main",
            Body::empty(),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Declared too large: refused before the handler, whatever the rest.
    let (status, body) = api
        .upload(
            &format!("{RESTORE}?name=shop_main"),
            Body::empty(),
            Some(UploadLimits::MAX_BYTES + 1),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(body["error"], "body_too_large");
    // Other routes keep the 1 MiB limit.
    let (status, _) = api
        .upload(
            "/api/v1/projects/shop/databases",
            Body::empty(),
            Some(2 * 1024 * 1024),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let (status, body) = up("name=shop_main").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_venv");

    env.make_runnable("shop", 18_169, 18_172);
    let tools = env.project_dir("shop").join("pgbin");
    dummy_pg_tools(&tools, &["psql", "createdb"]);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind")
        .port();
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": {
                "db_host": "127.0.0.1",
                "db_port": port.to_string(),
                "pg_path": tools.to_str().expect("utf-8"),
            } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = up("name=shop_main").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "pg_tools_missing");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("pg_restore"))
    );

    dummy_pg_tools(&tools, &["pg_restore", "pg_dump"]);
    let (status, body) = up("name=shop_main").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "postgres_unavailable");

    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
    assert!(leftovers(&env).is_empty());
}

/// Gives project `shop` a venv and points it (and the fake odoo-bin) at `pg`.
/// `http` is the pinned HTTP port of instance `main` (gevent = `http + 3`):
/// tests that start it run in parallel, so each needs its own.
async fn point_at(env: &Env, api: &common::Api, pg: &TempPg, http: u16) {
    env.make_runnable("shop", http, http + 3);
    let dir = env.project_dir("shop");
    let mut p = ProjectConfig::load(&dir).expect("load");
    let socket = pg.socket_dir.to_str().expect("utf-8").to_owned();
    for (k, v) in [
        ("PGHOST", socket.as_str()),
        ("PGPORT", "5432"),
        ("FAKE_PG_BIN", pg.bin.to_str().expect("utf-8")),
    ] {
        p.env.0.insert(k.into(), v.into());
    }
    p.save(&dir).expect("save");
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": {
                "db_host": socket,
                "db_port": "5432",
                "pg_path": pg.bin.to_str().expect("utf-8"),
            } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

fn odoo_like_db(pg: &TempPg, name: &str) {
    pg.psql("postgres", &format!("CREATE DATABASE {name}"));
    pg.psql(
        name,
        "CREATE TABLE ir_module_module (name text PRIMARY KEY, state text, \
             latest_version text, write_date timestamp DEFAULT now()); \
         INSERT INTO ir_module_module (name, state, latest_version) \
             VALUES ('base', 'installed', '19.0.1.3'); \
         CREATE TABLE ir_config_parameter (key text PRIMARY KEY, value text); \
         CREATE TABLE res_partner (id serial PRIMARY KEY, name text); \
         INSERT INTO res_partner (name) VALUES ('Azure'), ('Deco')",
    );
}

fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).expect("create"));
    for (name, data) in entries {
        w.start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("start");
        w.write_all(data).expect("write");
    }
    w.finish().expect("finish");
}

async fn upload_file(api: &common::Api, query: &str, file: &Path) -> (StatusCode, Value) {
    let bytes = std::fs::read(file).expect("read");
    let n = bytes.len() as u64;
    api.upload(&format!("{RESTORE}?{query}"), Body::from(bytes), Some(n))
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_uploaded_dump_is_restored_and_listed() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_269).await;
    odoo_like_db(&pg, "prod");
    let work = tempfile::tempdir().expect("tempdir");
    let dump = work.path().join("prod.dump");
    pg.dump("prod", "c", &dump);

    let (status, job) = upload_file(&api, "name=restored", &dump).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "restore_database");
    assert_eq!(job["project"], "shop");
    assert_eq!(job["database"], "restored");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let db = &done["result"]["database"];
    assert_eq!(db["name"], "restored");
    assert_eq!(db["format"], "custom");
    assert_eq!(db["neutralized"], true);
    assert_eq!(db["new_uuid"], true);
    // OdHive's steps at the default level; no password for it.
    assert_eq!(db["safety"]["level"], "neutralize", "{db}");
    assert!(db.get("dev_password").is_none(), "{db}");
    let base_url = db["safety"]["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|s| s["step"] == "base_url")
        .cloned()
        .unwrap_or_default();
    assert_eq!(base_url["rows"], 2, "{db}");
    assert_eq!(
        pg.psql(
            "restored",
            "SELECT value FROM ir_config_parameter WHERE key = 'odhive.safety_level'"
        ),
        ["neutralize"]
    );
    assert!(
        done["steps"]
            .as_array()
            .expect("steps")
            .iter()
            .any(|s| s["job"] == "restore_database" && s["step"] == "neutralize"),
        "{done}"
    );
    assert_eq!(
        pg.psql(
            "restored",
            "SELECT value FROM ir_config_parameter WHERE key = 'database.is_neutralized'"
        ),
        ["true"]
    );
    assert!(leftovers(&env).is_empty(), "{:?}", leftovers(&env));

    let (status, list) = api.get("/api/v1/projects/shop/databases").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let listed = list["databases"]
        .as_array()
        .expect("databases")
        .iter()
        .find(|d| d["name"] == "restored")
        .cloned()
        .unwrap_or_else(|| panic!("not listed: {list}"));
    assert_eq!(listed["odoo_series"], "19.0");

    // Not neutralized, kept UUID, when asked.
    let (status, job) = upload_file(&api, "name=moved&neutralize=false&copy=false", &dump).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["result"]["database"]["neutralized"], false);
    assert!(done["result"]["database"].get("safety").is_none(), "{done}");
    assert!(
        pg.psql(
            "moved",
            "SELECT value FROM ir_config_parameter WHERE key = 'odhive.safety_level'"
        )
        .is_empty()
    );
    assert!(
        pg.psql(
            "moved",
            "SELECT value FROM ir_config_parameter WHERE key = 'database.is_neutralized'"
        )
        .is_empty()
    );

    // A level without neutralizing, or one OdHive doesn't know, is refused
    // before any job starts.
    let (status, body) =
        upload_file(&api, "name=unsafe&neutralize=false&safety=anonymize", &dump).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "safety_needs_neutralize", "{body}");
    for bad in ["off", "Anonymize", "dev_logins", "anonymize%27%3B--"] {
        let (status, body) = upload_file(&api, &format!("name=unsafe&safety={bad}"), &dump).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    assert!(
        pg.psql(
            "postgres",
            "SELECT 1 FROM pg_database WHERE datname = 'unsafe'"
        )
        .is_empty()
    );

    // Taken name.
    let (status, body) = upload_file(&api, "name=restored", &dump).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "database_exists");

    // Unsafe and unusable files are refused before a job starts.
    let evil = work.path().join("evil.zip");
    for (entry, code) in [
        ("../../evil", "unsafe_archive"),
        ("filestore/../../../evil", "unsafe_archive"),
        ("/tmp/evil", "unsafe_archive"),
    ] {
        zip_with(&evil, &[("dump.sql", b"SELECT 1;\n"), (entry, b"pwned")]);
        let (status, body) = upload_file(&api, "name=evil", &evil).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{entry}: {body}");
        assert_eq!(body["error"], code, "{body}");
    }
    let gz = work.path().join("prod.sql.gz");
    std::fs::write(&gz, b"\x1f\x8b\x08\x00rest").expect("write");
    let (status, body) = upload_file(&api, "name=evil", &gz).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_dump");
    assert!(body["message"].as_str().is_some_and(|m| m.contains("gzip")));
    let (status, body) = api
        .upload(&format!("{RESTORE}?name=evil"), Body::empty(), Some(0))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_dump");
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs.as_array().map(Vec::len), Some(2), "{jobs}");
    assert!(
        pg.psql(
            "postgres",
            "SELECT datname FROM pg_database WHERE datname = 'evil'"
        )
        .is_empty()
    );
    assert!(leftovers(&env).is_empty(), "{:?}", leftovers(&env));
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_without_a_length_are_cut_at_the_limit_and_stalls_time_out() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let mut api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_279).await;
    let limits = RequestLimits {
        upload: UploadLimits {
            max_bytes: 1000,
            idle: Duration::from_millis(300),
        },
        ..RequestLimits::default()
    };
    api.router = app(
        AppConfig {
            limits,
            ..AppConfig::new(common::PORT)
        },
        api.service.clone(),
    );

    // Declared over the limit.
    let (status, _) = api
        .upload(
            &format!("{RESTORE}?name=big"),
            Body::from(vec![b'x'; 2000]),
            Some(2000),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // No length (chunked): cut while streaming.
    let (status, body) = api
        .upload(
            &format!("{RESTORE}?name=big"),
            Body::from(vec![b'x'; 2000]),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    // Under the limit is accepted (and fails later only for not being Odoo).
    let (status, body) = api
        .upload(
            &format!("{RESTORE}?name=small"),
            Body::from("SELECT 1;\n"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let done = api.wait_job(body["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert!(
        done["error"].to_string().contains("not an Odoo database"),
        "{done}"
    );

    let (status, body) = api
        .upload(
            &format!("{RESTORE}?name=stalled"),
            Body::from_stream(futures_util::stream::pending::<
                Result<axum::body::Bytes, std::io::Error>,
            >()),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    assert_eq!(body["error"], "upload_timeout");
    assert!(leftovers(&env).is_empty(), "{:?}", leftovers(&env));
}

async fn delete_db(api: &common::Api, db: &str, body: Value) -> (StatusCode, Value) {
    api.call(
        axum::http::Method::DELETE,
        &format!("/api/v1/projects/shop/databases/{db}"),
        Some(body),
    )
    .await
}

#[tokio::test]
async fn database_deletion_is_refused_before_anything_runs() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;

    // Names that could break out of an argument or a query (URL-encoded).
    for name in [
        "x%3BDROP%20DATABASE%20postgres",
        "x'y",
        "two%20words",
        "-x",
        "x%22y",
        // `..` / `.`: the filestore folder would be the data folder or the
        // filestore root.
        "%2E%2E",
        "%2E",
    ] {
        let (status, body) = delete_db(&api, name, json!({ "confirm": name })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert_eq!(body["error"], "invalid_name", "{name:?}: {body}");
    }
    // The name typed again, exactly.
    for typed in ["", "shop", "Shop_main", " shop_main", "shop_main "] {
        let (status, body) = delete_db(&api, "shop_main", json!({ "confirm": typed })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{typed:?}: {body}");
        assert_eq!(body["error"], "not_confirmed", "{body}");
    }
    let (status, _) = delete_db(&api, "shop_main", json!({})).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "confirm is required"
    );
    let (status, _) = delete_db(&api, "shop_main", json!({ "confirm": "shop_main", "x": 1 })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown fields are refused"
    );

    let (status, body) = delete_db(&api, "shop_main", json!({ "confirm": "shop_main" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_venv");

    let (status, body) = api
        .call(
            axum::http::Method::DELETE,
            "/api/v1/projects/nope/databases/shop_main",
            Some(json!({ "confirm": "shop_main" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_project", "{body}");

    // A server that cannot be used is reported before a job starts.
    env.make_runnable("shop", 18_369, 18_372);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind")
        .port();
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": { "db_host": "127.0.0.1", "db_port": port.to_string() } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = delete_db(&api, "shop_main", json!({ "confirm": "shop_main" })).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "postgres_unavailable");
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listed_database_is_deleted_with_its_filestore() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_289).await;
    odoo_like_db(&pg, "old");
    let filestore = env.project_dir("shop").join("data/filestore/old");
    std::fs::create_dir_all(filestore.join("ab")).expect("mkdir");
    std::fs::write(filestore.join("ab/cafe"), "x").expect("write");

    // Only what the project lists: not `postgres`, not a missing database,
    // not one its dbfilter hides.
    for db in ["postgres", "template1", "missing"] {
        let (status, body) = delete_db(&api, db, json!({ "confirm": db })).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{db}: {body}");
        assert_eq!(body["error"], "database_not_found", "{body}");
    }
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": { "dbfilter": "^shop_.*$" } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = delete_db(&api, "old", json!({ "confirm": "old" })).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "hidden by the filter: {body}"
    );
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": { "dbfilter": "" } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, job) = delete_db(&api, "old", json!({ "confirm": "old" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "delete_database");
    assert_eq!(job["project"], "shop");
    assert_eq!(job["database"], "old");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        done["result"]["database"],
        json!({ "name": "old", "filestore_removed": true })
    );
    assert!(
        done["steps"]
            .as_array()
            .expect("steps")
            .iter()
            .any(|s| s["job"] == "delete_database" && s["step"] == "drop"),
        "{done}"
    );
    assert!(
        pg.psql(
            "postgres",
            "SELECT datname FROM pg_database WHERE datname = 'old'"
        )
        .is_empty()
    );
    assert!(filestore.symlink_metadata().is_err());
    let (_, list) = api.get("/api/v1/projects/shop/databases").await;
    assert!(
        !list["databases"]
            .as_array()
            .expect("databases")
            .iter()
            .any(|d| d["name"] == "old"),
        "{list}"
    );
    let (status, body) = delete_db(&api, "old", json!({ "confirm": "old" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "deleted already: {body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_an_instance_runs_on_is_not_deleted() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_299).await;
    // Instance `main` uses database `shop_main`.
    odoo_like_db(&pg, "shop_main");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert!(status.is_success(), "{body}");

    let (status, body) = delete_db(&api, "shop_main", json!({ "confirm": "shop_main" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "database_in_use", "{body}");
    assert!(
        body["message"].as_str().is_some_and(|m| m.contains("main")),
        "{body}"
    );
    assert_eq!(
        pg.psql(
            "postgres",
            "SELECT datname FROM pg_database WHERE datname = 'shop_main'"
        ),
        ["shop_main"]
    );

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");
    let (status, job) = delete_db(&api, "shop_main", json!({ "confirm": "shop_main" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["result"]["database"]["filestore_removed"], false);
}

async fn duplicate_db(api: &common::Api, db: &str, body: Value) -> (StatusCode, Value) {
    api.post(
        &format!("/api/v1/projects/shop/databases/{db}/duplicate"),
        Some(body),
    )
    .await
}

#[tokio::test]
async fn database_copies_are_refused_before_anything_runs() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;

    // Names that could break out of an argument or a query.
    for name in [
        "x;DROP DATABASE postgres",
        "x'y",
        "two words",
        "-x",
        "x\"y",
        "_x",
        "x",
    ] {
        let (status, body) = duplicate_db(&api, "shop_main", json!({ "name": name })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert!(
            ["invalid_name", "invalid_request"].contains(&body["error"].as_str().unwrap_or("")),
            "{name:?}: {body}"
        );
    }
    for source in ["x%3BDROP%20DATABASE%20postgres", "x'y", "-x"] {
        let (status, body) = duplicate_db(&api, source, json!({ "name": "copy" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{source:?}: {body}");
        assert_eq!(body["error"], "invalid_name", "{source:?}: {body}");
    }
    let (status, body) = duplicate_db(&api, "shop_main", json!({ "name": "shop_main" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_request", "{body}");
    let (status, _) = duplicate_db(&api, "shop_main", json!({})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "name is required");
    let (status, _) = duplicate_db(&api, "shop_main", json!({ "name": "copy", "x": 1 })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown fields are refused"
    );

    let (status, body) = duplicate_db(&api, "shop_main", json!({ "name": "copy" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_venv");
    let (status, body) = api
        .post(
            "/api/v1/projects/nope/databases/shop_main/duplicate",
            Some(json!({ "name": "copy" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_project", "{body}");

    // A server that cannot be used is reported before a job starts.
    env.make_runnable("shop", 18_469, 18_472);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind")
        .port();
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": { "db_host": "127.0.0.1", "db_port": port.to_string() } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = duplicate_db(&api, "shop_main", json!({ "name": "copy" })).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "postgres_unavailable");
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
}

fn table_counts(pg: &TempPg, db: &str) -> Vec<String> {
    pg.psql(
        db,
        "SELECT t || '=' || n FROM ( \
             SELECT 'ir_module_module' t, count(*) n FROM ir_module_module UNION ALL \
             SELECT 'res_partner', count(*) FROM res_partner UNION ALL \
             SELECT 'tables', count(*) FROM pg_tables WHERE schemaname = 'public') c \
         ORDER BY t",
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listed_database_is_copied_with_its_filestore() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_309).await;
    odoo_like_db(&pg, "prod");
    pg.psql(
        "prod",
        "INSERT INTO ir_config_parameter VALUES ('database.uuid', 'prod-uuid')",
    );
    let data = env.project_dir("shop").join("data/filestore");
    std::fs::create_dir_all(data.join("prod/ab")).expect("mkdir");
    std::fs::write(data.join("prod/ab/cafe"), "attachment").expect("write");

    for db in ["postgres", "template1", "missing"] {
        let (status, body) = duplicate_db(&api, db, json!({ "name": "copy" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{db}: {body}");
        assert_eq!(body["error"], "database_not_found", "{body}");
    }
    for (body, code) in [
        (
            json!({ "name": "nope", "safety": "dev-logins" }),
            "safety_needs_neutralize",
        ),
        (
            json!({ "name": "nope", "neutralize": true, "safety": "none" }),
            "",
        ),
    ] {
        let (status, got) = duplicate_db(&api, "prod", body).await;
        assert!(status.is_client_error(), "{got}");
        if !code.is_empty() {
            assert_eq!(got["error"], code, "{got}");
        }
    }
    odoo_like_db(&pg, "taken");
    let (status, body) = duplicate_db(&api, "prod", json!({ "name": "taken" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "database_exists", "{body}");
    std::fs::create_dir_all(data.join("leftover")).expect("mkdir");
    let (status, body) = duplicate_db(&api, "prod", json!({ "name": "leftover" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "filestore_exists", "{body}");

    let (status, job) = duplicate_db(
        &api,
        "prod",
        json!({ "name": "prod_test", "neutralize": true, "safety": "anonymize" }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "duplicate_database");
    assert_eq!(job["project"], "shop");
    assert_eq!(job["database"], "prod_test");
    assert_eq!(job["source"], "prod");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let mut result = done["result"].clone();
    let report = result["database"]
        .as_object_mut()
        .and_then(|d| d.remove("safety"))
        .expect("safety report");
    let password = result["database"]
        .as_object_mut()
        .and_then(|d| d.remove("dev_password"))
        .expect("dev password");
    assert_eq!(report["level"], "anonymize", "{report}");
    // Never printed, even by a failing test (CodeQL cleartext logging).
    let password = password.as_str().unwrap_or_default().to_owned();
    assert_eq!(password.len(), 16, "dev password has the wrong length");
    // Only the result carries it: no job step repeats it.
    assert!(
        !done["steps"].to_string().contains(&password),
        "a job step carries the dev password"
    );
    assert_eq!(
        pg.psql(
            "prod_test",
            "SELECT value FROM ir_config_parameter WHERE key = 'odhive.safety_level'"
        ),
        ["anonymize"]
    );
    assert_eq!(
        result,
        json!({
            "kind": "duplicate_database",
            "database": {
                "name": "prod_test",
                "source": "prod",
                "neutralized": true,
                "filestore_copied": true,
            },
            "stopped": [],
            "restarted": [],
        })
    );
    let steps: Vec<&str> = done["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .filter(|s| s["job"] == "duplicate_database" && s["event"] == "step")
        .filter_map(|s| s["step"].as_str())
        .collect();
    assert_eq!(steps, ["copy", "check", "safety"], "{done}");

    // Identical tables and rows; a new UUID; the source untouched.
    assert_eq!(table_counts(&pg, "prod_test"), table_counts(&pg, "prod"));
    assert_eq!(table_counts(&pg, "prod")[1], "res_partner=2");
    let uuid = |db| {
        pg.psql(
            db,
            "SELECT value FROM ir_config_parameter WHERE key = 'database.uuid'",
        )
    };
    assert_eq!(uuid("prod"), ["prod-uuid"]);
    assert_eq!(uuid("prod_test").len(), 1);
    assert_ne!(uuid("prod_test"), ["prod-uuid"]);
    assert!(
        pg.psql(
            "prod",
            "SELECT value FROM ir_config_parameter WHERE key = 'database.is_neutralized'"
        )
        .is_empty()
    );
    assert_eq!(
        std::fs::read_to_string(data.join("prod_test/ab/cafe")).expect("copied"),
        "attachment"
    );
    let (_, list) = api.get("/api/v1/projects/shop/databases").await;
    assert!(
        list["databases"]
            .as_array()
            .expect("databases")
            .iter()
            .any(|d| d["name"] == "prod_test"),
        "{list}"
    );

    // The report is kept with the copy, without the password.
    let (status, safety) = api
        .get("/api/v1/projects/shop/databases/prod_test/safety")
        .await;
    assert_eq!(status, StatusCode::OK, "{safety}");
    assert!(
        !safety.to_string().contains(&password),
        "the stored report carries the dev password"
    );
    assert_eq!(safety["database"], "prod_test");
    assert_eq!(safety["neutralized"], true);
    assert_eq!(safety["level"], "anonymize");
    assert_eq!(safety["report"], report);
    assert!(safety.get("note").is_none(), "{safety}");
    assert!(report["applied_at"].is_string(), "{report}");
    // The source was never made safe.
    let (status, safety) = api.get("/api/v1/projects/shop/databases/prod/safety").await;
    assert_eq!(status, StatusCode::OK, "{safety}");
    assert_eq!(
        safety,
        json!({ "database": "prod", "neutralized": false, "level": null, "report": null })
    );
    for (db, status, code) in [
        ("missing", StatusCode::NOT_FOUND, "database_not_found"),
        ("postgres", StatusCode::NOT_FOUND, "database_not_found"),
        ("prod%27%3B%20DROP", StatusCode::BAD_REQUEST, "invalid_name"),
    ] {
        let (got, body) = api
            .get(&format!("/api/v1/projects/shop/databases/{db}/safety"))
            .await;
        assert_eq!(got, status, "{db}: {body}");
        assert_eq!(body["error"], code, "{body}");
    }
    let (status, _) = api.get("/api/v1/projects/nope/databases/prod/safety").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn instances_on_the_source_are_stopped_only_when_asked() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_319).await;
    // Instance `main` uses database `shop_main`.
    odoo_like_db(&pg, "shop_main");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert!(status.is_success(), "{body}");

    // The warning: which instances run on it.
    let (status, body) = duplicate_db(&api, "shop_main", json!({ "name": "shop_copy" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "database_in_use", "{body}");
    assert!(
        body["message"].as_str().is_some_and(|m| m.contains("main")),
        "{body}"
    );
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");

    let (status, job) = duplicate_db(
        &api,
        "shop_main",
        json!({ "name": "shop_copy", "stop_instances": true }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["result"]["stopped"], json!(["main"]), "{done}");
    assert_eq!(done["result"]["restarted"], json!(["main"]), "{done}");
    assert_eq!(done["result"]["database"]["neutralized"], false);
    let steps: Vec<&str> = done["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .filter(|s| s["event"] == "step")
        .filter_map(|s| s["step"].as_str())
        .collect();
    assert_eq!(
        steps,
        ["stop_instances", "copy", "check", "restart_instances"],
        "{done}"
    );
    assert_eq!(
        table_counts(&pg, "shop_copy"),
        table_counts(&pg, "shop_main")
    );
    // `main` runs again.
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "already_running", "{body}");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");
}

async fn backup_db(api: &common::Api, db: &str, body: Value) -> (StatusCode, Value) {
    api.post(
        &format!("/api/v1/projects/shop/databases/{db}/backup"),
        Some(body),
    )
    .await
}

#[tokio::test]
async fn an_odoo_in_a_container_project_needs_no_host_venv_but_refuses_zip_backups() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let dir = env.project_dir("shop");
    let mut config = ProjectConfig::load(&dir).expect("load");
    config.odoo.container = true;
    config.python = None;
    config.save(&dir).expect("save");

    // Odoo's zip backup runs pg_dump next to Odoo; the image has none.
    let (status, body) = backup_db(&api, "shop_main", json!({ "format": "zip" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "zip_needs_host_odoo");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("dump format")),
        "{body}"
    );
    // The dump format goes on: no host venv is asked for.
    let (_, body) = backup_db(&api, "shop_main", json!({ "format": "dump" })).await;
    assert_ne!(body["error"], "no_venv", "{body}");
    assert_ne!(body["error"], "zip_needs_host_odoo", "{body}");
}

#[tokio::test]
async fn backups_are_refused_before_anything_runs() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;

    for name in ["x%3BDROP%20DATABASE%20postgres", "x'y", "two%20words", "-x"] {
        let (status, body) = backup_db(&api, name, json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert_eq!(body["error"], "invalid_name", "{name:?}: {body}");
    }
    for bad in [json!({ "format": "sql" }), json!({ "x": 1 })] {
        let (status, body) = backup_db(&api, "shop_main", bad.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {body}");
    }
    let (status, body) = backup_db(&api, "shop_main", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_venv");
    let (status, body) = api
        .post(
            "/api/v1/projects/nope/databases/shop_main/backup",
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_project");

    // Backup files: names only, never paths or other project files.
    let (status, list) = api.get("/api/v1/projects/shop/backups").await;
    assert_eq!((status, list), (StatusCode::OK, json!([])));
    for file in [
        "..%2Fodhive.toml",
        "%2E%2E%2Fodhive.toml",
        "odhive.toml",
        ".hidden.zip",
        "a%2Fb.zip",
    ] {
        for method in [axum::http::Method::GET, axum::http::Method::DELETE] {
            let (status, body) = api
                .call(
                    method.clone(),
                    &format!("/api/v1/projects/shop/backups/{file}"),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {file}: {body}");
            assert_eq!(body["error"], "invalid_backup_name", "{body}");
        }
    }
    let (status, body) = api.get("/api/v1/projects/shop/backups/none.zip").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "backup_not_found");
    let (status, body) = api.get("/api/v1/projects/nope/backups").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listed_database_is_backed_up_downloaded_and_restored() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_329).await;
    odoo_like_db(&pg, "shop_main");
    let dir = env.project_dir("shop");
    let filestore = dir.join("data/filestore/shop_main");
    std::fs::create_dir_all(filestore.join("ab")).expect("mkdir");
    std::fs::write(filestore.join("ab/cafe"), "attachment").expect("write");

    for db in ["postgres", "missing"] {
        let (status, body) = backup_db(&api, db, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{db}: {body}");
        assert_eq!(body["error"], "database_not_found", "{body}");
    }

    let mut files = Vec::new();
    for format in ["zip", "dump"] {
        let (status, job) = backup_db(&api, "shop_main", json!({ "format": format })).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{job}");
        assert_eq!(job["kind"], "backup_database");
        assert_eq!(job["database"], "shop_main");
        let done = api.wait_job(job["id"].as_u64().expect("id")).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        let b = &done["result"]["backup"];
        assert_eq!(b["format"], format);
        assert_eq!(b["database"], "shop_main");
        assert!(
            done["steps"]
                .as_array()
                .expect("steps")
                .iter()
                .any(|s| s["job"] == "backup_database" && s["step"] == "check"),
            "{done}"
        );
        files.push(b["file"].as_str().expect("file").to_owned());
        // Same-second names would clash; real backups are seconds apart.
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
    let (status, list) = api.get("/api/v1/projects/shop/backups").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let listed: Vec<&str> = list
        .as_array()
        .expect("list")
        .iter()
        .map(|b| b["file"].as_str().expect("file"))
        .collect();
    assert_eq!(
        listed,
        [files[1].as_str(), files[0].as_str()],
        "newest first"
    );
    // Nothing but the two files in the folder.
    let mut on_disk: Vec<String> = std::fs::read_dir(dir.join("backups"))
        .expect("backups")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let mut want = files.clone();
    want.sort();
    assert_eq!(on_disk, want);

    // Download: the file's bytes, as an attachment.
    let mut downloaded = Vec::new();
    for file in &files {
        let resp = api
            .respond(
                axum::http::Method::GET,
                &format!("/api/v1/projects/shop/backups/{file}"),
                None,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let h = resp.headers().clone();
        assert_eq!(
            h["content-disposition"],
            format!("attachment; filename=\"{file}\"").as_str()
        );
        assert_eq!(h["cache-control"], "no-store");
        let bytes = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(h["content-length"], bytes.len().to_string().as_str());
        assert_eq!(
            bytes.as_ref(),
            std::fs::read(dir.join("backups").join(file))
                .expect("read")
                .as_slice()
        );
        downloaded.push(bytes);
    }
    let zip = zip::ZipArchive::new(std::io::Cursor::new(downloaded[0].clone())).expect("zip");
    let mut names: Vec<String> = zip
        .file_names()
        .map(|n| n.expect("name").into_owned())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["dump.sql", "filestore/ab/cafe", "manifest.json"]);

    // A link in backups/ is neither listed nor served.
    std::os::unix::fs::symlink(dir.join("odhive.toml"), dir.join("backups/link.zip"))
        .expect("symlink");
    let (_, list) = api.get("/api/v1/projects/shop/backups").await;
    assert_eq!(list.as_array().expect("list").len(), 2, "{list}");
    let (status, _) = api.get("/api/v1/projects/shop/backups/link.zip").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Drop the database, then restore the downloaded dump.
    let (status, job) = delete_db(&api, "shop_main", json!({ "confirm": "shop_main" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let work = tempfile::tempdir().expect("tempdir");
    let dump = work.path().join("back.dump");
    std::fs::write(&dump, &downloaded[1]).expect("write");
    let (status, job) = upload_file(&api, "name=shop_main", &dump).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        pg.psql(
            "shop_main",
            "SELECT value FROM ir_config_parameter WHERE key = 'database.is_neutralized'"
        ),
        ["true"]
    );

    // Delete a backup.
    let (status, body) = api
        .delete(&format!("/api/v1/projects/shop/backups/{}", files[0]))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(!dir.join("backups").join(&files[0]).exists());
    let (status, _) = api
        .delete(&format!("/api/v1/projects/shop/backups/{}", files[0]))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = api.delete("/api/v1/projects/shop/backups/link.zip").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "links are not deleted");
    assert!(dir.join("odhive.toml").is_file());
}

async fn snapshot_db(api: &common::Api, db: &str, body: Value) -> (StatusCode, Value) {
    api.post(
        &format!("/api/v1/projects/shop/databases/{db}/snapshot"),
        Some(body),
    )
    .await
}

async fn restore_snapshot(api: &common::Api, snap: &str, body: Value) -> (StatusCode, Value) {
    api.post(
        &format!("/api/v1/projects/shop/snapshots/{snap}/restore"),
        Some(body),
    )
    .await
}

fn step_names(job: &Value) -> Vec<String> {
    job["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .filter(|s| s["event"] == "step")
        .filter_map(|s| s["step"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn snapshots_are_refused_before_anything_runs() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    // Client tools are looked up before the snapshot folder: fake ones, so
    // the answers below do not depend on psql being installed.
    let tools = env.project_dir("shop").join("pgbin");
    dummy_pg_tools(&tools, &["psql", "createdb", "pg_dump", "pg_restore"]);
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": { "pg_path": tools.to_str().expect("utf-8") } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    for name in ["x%3BDROP%20DATABASE%20postgres", "x'y", "two%20words", "-x"] {
        let (status, body) = snapshot_db(&api, name, json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert_eq!(body["error"], "invalid_name", "{name:?}: {body}");
    }
    let long = "d".repeat(43);
    let (status, body) = snapshot_db(&api, &long, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "name_too_long", "{body}");
    let (status, body) = snapshot_db(&api, "shop_main", json!({ "x": 1 })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = api
        .post(
            "/api/v1/projects/nope/databases/shop_main/snapshot",
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "unknown_project");

    // Snapshot names only, never paths or other databases.
    for snap in [
        "shop_main",
        "..%2Fshop_main__snap_20261126090503",
        "shop_main__snap_2026",
        "x%3BDROP__snap_20261126090503",
        "shop_main__snap_20260231000000",
    ] {
        let (status, body) = restore_snapshot(&api, snap, json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{snap}: {body}");
        assert_eq!(body["error"], "invalid_snapshot_name", "{snap}: {body}");
        let (status, body) = api
            .call(
                axum::http::Method::DELETE,
                &format!("/api/v1/projects/shop/snapshots/{snap}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{snap}: {body}");
        assert_eq!(body["error"], "invalid_snapshot_name", "{snap}: {body}");
    }
    // An unknown snapshot: the project has no folder for it.
    let (status, body) = api
        .call(
            axum::http::Method::DELETE,
            "/api/v1/projects/shop/snapshots/shop_main__snap_20261126090503",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "snapshot_not_found", "{body}");
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_is_taken_restored_and_undoes_a_delete() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_339).await;
    odoo_like_db(&pg, "shop_main");
    let dir = env.project_dir("shop");
    let filestore = dir.join("data/filestore/shop_main");
    std::fs::create_dir_all(filestore.join("ab")).expect("mkdir");
    std::fs::write(filestore.join("ab/cafe"), "attachment").expect("write");

    for db in ["postgres", "missing"] {
        let (status, body) = snapshot_db(&api, db, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{db}: {body}");
        assert_eq!(body["error"], "database_not_found", "{body}");
    }
    let (status, list) = api.get("/api/v1/projects/shop/snapshots").await;
    assert_eq!((status, list), (StatusCode::OK, json!([])));

    // Instance `main` runs on `shop_main`: refused unless asked to stop it.
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert!(status.is_success(), "{body}");
    let (status, body) = snapshot_db(&api, "shop_main", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "database_in_use", "{body}");
    let (status, job) = snapshot_db(&api, "shop_main", json!({ "stop_instances": true })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "snapshot_database");
    assert_eq!(job["database"], "shop_main");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        step_names(&done),
        ["stop_instances", "copy", "filestore", "restart_instances"]
    );
    assert_eq!(done["result"]["stopped"], json!(["main"]), "{done}");
    assert_eq!(done["result"]["restarted"], json!(["main"]), "{done}");
    let snap = done["result"]["snapshot"].clone();
    let name = snap["name"].as_str().expect("name").to_owned();
    assert!(name.starts_with("shop_main__snap_"), "{snap}");
    assert_eq!(snap["filestore"], true);
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");

    // Listed as a snapshot, never as a database.
    let (_, list) = api.get("/api/v1/projects/shop/snapshots").await;
    assert_eq!(list, json!([snap]));
    let (_, dbs) = api.get("/api/v1/projects/shop/databases").await;
    let names: Vec<&str> = dbs["databases"]
        .as_array()
        .expect("databases")
        .iter()
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert_eq!(names, ["shop_main"], "{dbs}");

    // Changes since the snapshot are undone.
    pg.psql("shop_main", "DELETE FROM res_partner");
    std::fs::remove_file(filestore.join("ab/cafe")).expect("unlink");
    let (status, job) = restore_snapshot(&api, &name, json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "restore_snapshot");
    assert_eq!(job["snapshot"], name.as_str());
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(step_names(&done), ["copy", "filestore", "swap"]);
    assert_eq!(done["result"]["database"]["database"], "shop_main");
    assert_eq!(
        pg.psql("shop_main", "SELECT count(*) FROM res_partner"),
        ["2"]
    );
    assert!(filestore.join("ab/cafe").is_file());

    // Delete with a snapshot first, then undo it.
    let (status, job) = delete_db(
        &api,
        "shop_main",
        json!({ "confirm": "shop_main", "snapshot": true }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(step_names(&done), ["snapshot", "drop", "check"]);
    let before_delete = done["result"]["snapshot"]["name"]
        .as_str()
        .expect("snapshot")
        .to_owned();
    assert!(
        pg.psql(
            "postgres",
            "SELECT datname FROM pg_database WHERE datname = 'shop_main'"
        )
        .is_empty()
    );
    let (status, job) = restore_snapshot(&api, &before_delete, json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        pg.psql("shop_main", "SELECT count(*) FROM res_partner"),
        ["2"]
    );
    assert!(filestore.join("ab/cafe").is_file());

    // Deleting snapshots leaves the database.
    for snap in [&name, &before_delete] {
        let (status, body) = api
            .call(
                axum::http::Method::DELETE,
                &format!("/api/v1/projects/shop/snapshots/{snap}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    let (_, list) = api.get("/api/v1/projects/shop/snapshots").await;
    assert_eq!(list, json!([]));
    let (status, body) = restore_snapshot(&api, &name, json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "snapshot_not_found");
    assert_eq!(
        pg.psql("shop_main", "SELECT count(*) FROM res_partner"),
        ["2"]
    );
}

#[tokio::test]
async fn activity_reports_an_unusable_server_without_the_password() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind")
        .port();
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({
                "options": { "db_host": "127.0.0.1", "db_port": port.to_string() },
                "secrets": { "db_password": "pg-s3cret-value" },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = api.get("/api/v1/projects/shop/postgres/activity").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.to_string().contains("pg-s3cret-value"), "{body}");
    assert_eq!(body["error"]["status"], "error", "{body}");
    assert_eq!(body["sessions"], json!([]));
    assert_eq!(body["settings"]["port"], port);

    let (status, _) = api.get("/api/v1/projects/nope/postgres/activity").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn activity_lists_queries_on_the_projects_databases_only() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_379).await;
    pg.psql("postgres", "CREATE DATABASE shop_main");
    pg.psql("postgres", "CREATE DATABASE elsewhere");
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "options": { "dbfilter": "^shop_" } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let sleep = |db: &str, app: &str| {
        pg.tool("psql")
            .env("PGAPPNAME", app)
            .args(["-X", "-q", "-d", db, "-c", "SELECT pg_sleep(60)"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("psql")
    };
    let mut ours = sleep("shop_main", "odoo-4242");
    let mut theirs = sleep("elsewhere", "not-the-project");

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let body = loop {
        let (status, body) = api.get("/api/v1/projects/shop/postgres/activity").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["error"].is_null(), "{body}");
        let running = body["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            // `active` comes a moment before the sleep starts waiting: wait
            // for both, so the wait event below is never caught too early.
            .any(|s| {
                s["application"] == "odoo-4242"
                    && s["state"] == "active"
                    && s["wait_event"] == "PgSleep"
            });
        if running {
            break body;
        }
        assert!(std::time::Instant::now() < deadline, "{body}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let _ = ours.kill();
    let _ = theirs.kill();
    let _ = ours.wait();
    let _ = theirs.wait();

    assert_eq!(body["databases"], json!(["shop_main"]), "{body}");
    assert_eq!(body["long_query_ms"], 5000);
    let sessions = body["sessions"].as_array().expect("sessions");
    assert_eq!(sessions.len(), 1, "{body}");
    let s = &sessions[0];
    assert_eq!(s["database"], "shop_main");
    assert_eq!(s["query"], "SELECT pg_sleep(60)");
    assert_eq!(s["instances"], json!(["main"]));
    assert_eq!(s["wait_event"], "PgSleep");
    assert_eq!(s["waiting_on_lock"], false);
    assert!(s["pid"].as_i64().is_some_and(|p| p > 0), "{s}");
    assert!(s["query_ms"].as_i64().is_some(), "{s}");
}

#[tokio::test]
async fn backup_settings_are_checked_and_saved() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;

    let (status, body) = api.get("/api/v1/projects/shop/backup-settings").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({}), "off by default");
    for bad in [json!({ "keep": 0 }), json!({ "keep": 1001 })] {
        let (status, body) = api
            .put("/api/v1/projects/shop/backup-settings", bad.clone())
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {body}");
    }
    for bad in [
        json!({ "keep": -1 }),
        json!({ "keep": "3" }),
        json!({ "max": 3 }),
    ] {
        let (status, body) = api
            .put("/api/v1/projects/shop/backup-settings", bad.clone())
            .await;
        assert!(status.is_client_error(), "{bad}: {body}");
    }
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/backup-settings",
            json!({ "keep": 3 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "keep": 3 }));
    let saved = ProjectConfig::load(&env.project_dir("shop")).expect("load");
    assert_eq!(saved.backups.keep, Some(3));
    let (_, body) = api.get("/api/v1/projects/shop/backup-settings").await;
    assert_eq!(body, json!({ "keep": 3 }));
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/backup-settings",
            json!({ "keep": null }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved = ProjectConfig::load(&env.project_dir("shop")).expect("load");
    assert_eq!(saved.backups.keep, None);
    let (status, _) = api.get("/api/v1/projects/nope/backup-settings").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_backup_deletes_the_oldest_past_keep() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_389).await;
    odoo_like_db(&pg, "shop_main");
    let backups = env.project_dir("shop").join("backups");
    std::fs::create_dir_all(&backups).expect("mkdir");
    // Older OdHive backups, a file of another database and one of the user's.
    for f in [
        "shop_main_20200101-000000.dump",
        "shop_main_20210101-000000.zip",
        "other_20190101-000000.zip",
        "mine.zip",
    ] {
        std::fs::write(backups.join(f), "x").expect("write");
    }
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/backup-settings",
            json!({ "keep": 2 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, job) = backup_db(&api, "shop_main", json!({ "format": "dump" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let new = done["result"]["backup"]["file"]
        .as_str()
        .expect("file")
        .to_owned();
    assert_eq!(
        done["result"]["removed"],
        json!(["shop_main_20200101-000000.dump"]),
        "{done}"
    );
    assert!(
        done["output"].as_array().expect("output").iter().any(|l| l
            .as_str()
            .is_some_and(|l| l.contains("deleted old backup shop_main_20200101"))),
        "{done}"
    );
    let mut left: Vec<String> = std::fs::read_dir(&backups)
        .expect("backups")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    let mut want = vec![
        "mine.zip".to_owned(),
        "other_20190101-000000.zip".to_owned(),
        "shop_main_20210101-000000.zip".to_owned(),
        new,
    ];
    want.sort();
    assert_eq!(left, want);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_instance_does_not_start_while_a_job_works_on_its_database() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_399).await;
    odoo_like_db(&pg, "shop_main");
    let dir = env.project_dir("shop");
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.env.0.insert("FAKE_DUMP_DELAY".into(), "3".into());
    p.save(&dir).expect("save");

    let (status, job) = backup_db(&api, "shop_main", json!({ "format": "zip" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let id = job["id"].as_u64().expect("id");
    for action in ["start", "restart"] {
        let (status, body) = api
            .post(
                &format!("/api/v1/projects/shop/instances/main/{action}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert_eq!(body["error"], "database_job_running", "{body}");
    }
    let done = api.wait_job(id).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert!(status.is_success(), "{body}");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn module_index_shows_the_state_in_each_instance_database() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_290).await;
    let (status, body) = api
        .post(
            "/api/v1/projects/shop/instances",
            Some(json!({ "id": "test" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let manifest = |dir: std::path::PathBuf, text: &str| {
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("__manifest__.py"), text).expect("manifest");
    };
    manifest(env.source_dir().join("odoo/addons/base"), "{}");
    manifest(
        env.source_dir().join("addons/sale"),
        "{'version': '1.1', 'category': 'Sales/Sales'}",
    );
    manifest(
        env.project_dir("shop").join("addons/shop_custom"),
        "{'depends': ['sale']}",
    );
    // `shop_main` has `sale` installed at 1.0 (the manifest says 1.1);
    // `shop_test` doesn't exist.
    odoo_like_db(&pg, "shop_main");
    pg.psql(
        "shop_main",
        "INSERT INTO ir_module_module (name, state, latest_version) VALUES \
             ('sale', 'installed', '19.0.1.0'), ('shop_custom', 'uninstalled', NULL)",
    );

    let (status, list) = api.get("/api/v1/projects/shop/module-index").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let dbs = list["databases"].as_array().expect("databases");
    assert_eq!(dbs.len(), 2, "{list}");
    assert_eq!(dbs[0]["name"], "shop_main");
    assert_eq!(dbs[0]["instances"], json!(["main"]));
    assert_eq!(dbs[0]["series"], "19.0");
    assert_eq!(dbs[0]["error"], Value::Null);
    assert_eq!(dbs[1]["name"], "shop_test");
    assert!(dbs[1]["error"].is_string(), "{list}");
    let row = |list: &Value, name: &str| {
        list["modules"]
            .as_array()
            .expect("modules")
            .iter()
            .find(|m| m["technical_name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("{name} not listed: {list}"))
    };
    let sale = row(&list, "sale");
    assert_eq!(
        sale["states"],
        json!({ "shop_main": { "state": "installed", "installed_version": "19.0.1.0", "needs_update": true } })
    );
    assert_eq!(
        row(&list, "shop_custom")["states"]["shop_main"]["state"],
        "uninstalled"
    );

    let names = |list: &Value| -> Vec<String> {
        list["modules"]
            .as_array()
            .expect("modules")
            .iter()
            .map(|m| m["technical_name"].as_str().expect("name").to_owned())
            .collect()
    };
    for (query, want) in [
        ("state=installed", vec!["base", "sale"]),
        ("state=needs_update", vec!["sale"]),
        ("state=not_installed", vec!["shop_custom"]),
        ("state=installed&database=shop_main", vec!["base", "sale"]),
    ] {
        let (status, list) = api
            .get(&format!("/api/v1/projects/shop/module-index?{query}"))
            .await;
        assert_eq!(status, StatusCode::OK, "{query}: {list}");
        assert_eq!(names(&list), want, "{query}");
    }
    let (_, only) = api
        .get("/api/v1/projects/shop/module-index?database=shop_main")
        .await;
    assert_eq!(only["databases"].as_array().map(Vec::len), Some(1));

    // The detail carries the same states, and works with nothing running.
    let (status, detail) = api.get("/api/v1/projects/shop/module-index/sale").await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["states"]["shop_main"]["needs_update"], true);
    assert_eq!(detail["dependencies"]["used_by"], json!(["shop_custom"]));
    let (_, running) = api.get("/api/v1/instances").await;
    assert_eq!(running, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_live_database_is_not_started_without_asking() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_409).await;
    odoo_like_db(&pg, "shop_main");
    pg.psql(
        "shop_main",
        "INSERT INTO ir_config_parameter VALUES ('web.base.url', 'https://erp.client.example'); \
         CREATE TABLE ir_mail_server (id serial PRIMARY KEY, name text, smtp_host text, \
             active bool, sequence int); \
         INSERT INTO ir_mail_server (name, smtp_host, active, sequence) \
             VALUES ('client', 'smtp.client.example', true, 1)",
    );
    let check_path = "/api/v1/projects/shop/instances/main/production-check";
    let (status, check) = api.get(check_path).await;
    assert_eq!(status, StatusCode::OK, "{check}");
    assert_eq!(
        check,
        json!({
            "database": "shop_main",
            "exists": true,
            "neutralized": false,
            "mail_servers": [{ "name": "client", "host": "smtp.client.example" }],
            "crons": 0,
            "payment_providers": [],
            "base_url": "https://erp.client.example",
            "warn": true,
        })
    );

    // Start and restart ask first; nothing runs.
    for action in ["start", "restart"] {
        let (status, body) = api
            .post(
                &format!("/api/v1/projects/shop/instances/main/{action}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert_eq!(body["error"], "production_database", "{body}");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("smtp.client.example") && message.contains("erp.client.example"),
            "{body}"
        );
    }
    // Installing or updating modules starts a stopped instance too: the
    // same check (the module browser, an AI tool's update_modules).
    let addon = env.project_dir("shop").join("addons/new_mod");
    std::fs::create_dir_all(&addon).expect("mkdir");
    std::fs::write(addon.join("__manifest__.py"), "{}").expect("manifest");
    for (action, body) in [
        ("update", json!({ "modules": ["all"] })),
        ("install", json!({ "modules": ["new_mod"] })),
        ("modules", json!({ "update": ["all"] })),
    ] {
        let (status, err) = api
            .post(
                &format!("/api/v1/projects/shop/instances/main/{action}"),
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {err}");
        assert_eq!(err["error"], "production_database", "{err}");
        let message = err["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("smtp.client.example") && message.contains("Start anyway"),
            "{err}"
        );
    }
    let (_, list) = api.get("/api/v1/instances").await;
    assert_eq!(list, json!([]), "nothing was started");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start?force=1", None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    // The check changed nothing.
    assert!(
        pg.psql(
            "shop_main",
            "SELECT key FROM ir_config_parameter WHERE key LIKE 'database.%' OR key LIKE 'odhive.%'"
        )
        .is_empty()
    );
    assert_eq!(
        pg.psql("shop_main", "SELECT active::text FROM ir_mail_server"),
        ["true"]
    );

    // Start anyway. Once it runs, the developer chose this database: an
    // update restarts it without asking again.
    let (status, body) = api
        .post(
            "/api/v1/projects/shop/instances/main/start?anyway=true",
            None,
        )
        .await;
    assert!(status.is_success(), "{body}");
    let (status, body) = api
        .post(
            "/api/v1/projects/shop/instances/main/update",
            Some(json!({ "modules": ["all"] })),
        )
        .await;
    assert!(status.is_success(), "{body}");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");

    // A neutralized database starts without asking.
    pg.psql(
        "shop_main",
        "INSERT INTO ir_config_parameter VALUES ('database.is_neutralized', 'True')",
    );
    let (_, check) = api.get(check_path).await;
    assert_eq!(check["warn"], false, "{check}");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert!(status.is_success(), "{body}");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");

    let (status, _) = api
        .get("/api/v1/projects/shop/instances/nope/production-check")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn make_safe_db(api: &common::Api, db: &str, body: Value) -> (StatusCode, Value) {
    api.post(
        &format!("/api/v1/projects/shop/databases/{db}/make-safe"),
        Some(body),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn make_safe_now_snapshots_neutralizes_and_starts_the_instance() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_489).await;
    odoo_like_db(&pg, "shop_main");
    pg.psql(
        "shop_main",
        "INSERT INTO ir_config_parameter VALUES ('web.base.url', 'https://erp.client.example'); \
         CREATE TABLE ir_mail_server (id serial PRIMARY KEY, name text, smtp_host text, \
             active bool, sequence int); \
         INSERT INTO ir_mail_server (name, smtp_host, active, sequence) \
             VALUES ('client', 'smtp.client.example', true, 1)",
    );

    // Refused before anything runs.
    for name in ["x%3BDROP%20DATABASE%20postgres", "x'y", "-x"] {
        let (status, body) = make_safe_db(&api, name, json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
        assert_eq!(body["error"], "invalid_name", "{body}");
    }
    let (status, body) = make_safe_db(&api, &"d".repeat(43), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "name_too_long", "{body}");
    for bad in [
        json!({ "safety": "off" }),
        json!({ "safety": "neutralize'; DROP TABLE res_users; --" }),
        json!({ "x": 1 }),
    ] {
        let (status, body) = make_safe_db(&api, "shop_main", bad.clone()).await;
        assert!(status.is_client_error(), "{bad}: {status} {body}");
    }
    let (status, body) = make_safe_db(&api, "shop_main", json!({ "start_instance": "nope" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "instance_not_found", "{body}");
    for db in ["postgres", "missing"] {
        let (status, body) = make_safe_db(&api, db, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{db}: {body}");
        assert_eq!(body["error"], "database_not_found", "{body}");
    }
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
    assert_eq!(
        pg.psql("shop_main", "SELECT active::text FROM ir_mail_server"),
        ["true"]
    );

    // A running instance refuses unless asked to stop it.
    let (status, body) = api
        .post(
            "/api/v1/projects/shop/instances/main/start?anyway=true",
            None,
        )
        .await;
    assert!(status.is_success(), "{body}");
    let (status, body) = make_safe_db(&api, "shop_main", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "database_in_use", "{body}");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");

    // The production check's "Make safe now": the held start goes ahead
    // once the database is safe.
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "production_database", "{body}");
    let (status, job) = make_safe_db(&api, "shop_main", json!({ "start_instance": "main" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "make_database_safe");
    assert_eq!(job["database"], "shop_main");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        step_names(&done),
        ["snapshot", "neutralize", "safety", "start_instances"]
    );
    let result = &done["result"];
    assert_eq!(result["stopped"], json!([]), "{done}");
    assert_eq!(result["started"], json!(["main"]), "{done}");
    assert_eq!(result["database"]["was_neutralized"], false);
    assert_eq!(result["database"]["safety"]["level"], "neutralize");
    assert!(result["database"].get("dev_password").is_none(), "{done}");
    let snap = result["database"]["snapshot"]["name"]
        .as_str()
        .expect("snapshot")
        .to_owned();
    assert!(snap.starts_with("shop_main__snap_"), "{snap}");
    let (_, list) = api.get("/api/v1/projects/shop/snapshots").await;
    assert_eq!(list[0]["name"], snap.as_str(), "{list}");
    let (_, list) = api.get("/api/v1/instances").await;
    assert_eq!(
        list.as_array().map(Vec::len),
        Some(1),
        "main started: {list}"
    );

    // Safe now: no warning, the report is stored, nothing deleted.
    let (_, check) = api
        .get("/api/v1/projects/shop/instances/main/production-check")
        .await;
    assert_eq!(check["warn"], false, "{check}");
    assert_eq!(check["neutralized"], true, "{check}");
    let (_, safety) = api
        .get("/api/v1/projects/shop/databases/shop_main/safety")
        .await;
    assert_eq!(safety["level"], "neutralize", "{safety}");
    assert_eq!(safety["report"], result["database"]["safety"], "{safety}");
    assert_eq!(
        pg.psql("shop_main", "SELECT active::text FROM ir_mail_server"),
        ["false"]
    );
    assert_eq!(
        pg.psql(
            "shop_main",
            "SELECT value FROM ir_config_parameter WHERE key = 'web.base.url'"
        ),
        ["http://localhost:18489"]
    );
    assert_eq!(
        pg.psql("shop_main", "SELECT count(*) FROM res_partner"),
        ["2"]
    );

    // Restoring the snapshot taken first brings the live database back: the
    // instance stopped for it is not started again on it (an AI tool's
    // restore_snapshot can't start Odoo on a live database either).
    let (status, job) = restore_snapshot(&api, &snap, json!({ "stop_instances": true })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["result"]["stopped"], json!(["main"]), "{done}");
    assert_eq!(done["result"]["restarted"], json!([]), "{done}");
    assert!(
        done.to_string()
            .contains("not starting instance shop/main again: shop_main is not neutralized"),
        "{done}"
    );
    assert_eq!(
        pg.psql("shop_main", "SELECT active::text FROM ir_mail_server"),
        ["true"]
    );
    let (_, list) = api.get("/api/v1/instances").await;
    assert!(
        list.as_array()
            .expect("list")
            .iter()
            .all(|i| i["status"]["state"] != "running" && i["status"]["state"] != "starting"),
        "{list}"
    );
}
