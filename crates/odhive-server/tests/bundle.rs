//! `GET /projects/{name}/debug-bundle`: the zip and its redaction.

use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

use axum::http::{Method, StatusCode, header};
use http_body_util::BodyExt;
use odhive_core::envcheck::{CheckOptions, PgTarget};
use odhive_core::pglog::SearchDir;
use odhive_core::project::ProjectConfig;
use odhive_core::python::DiscoverOptions;
use odhive_server::service::ServiceOptions;

mod common;
use common::{Api, Env, PORT, python3};

const URL: &str = "/api/v1/projects/shop/debug-bundle";

/// No PostgreSQL, no tools on `PATH`; PostgreSQL logs looked for in `pg`.
fn options(pg: &Path) -> ServiceOptions {
    let discover = DiscoverOptions {
        path_var: None,
        uv: None,
        explicit: vec![python3()],
        timeout: Duration::from_secs(30),
    };
    ServiceOptions {
        env: CheckOptions {
            path_var: None,
            discover: discover.clone(),
            postgres: PgTarget::nowhere(),
            requirements: Vec::new(),
            package_manager: None,
            containers: Default::default(),
            timeout: Duration::from_secs(5),
        },
        discover,
        pg_log_dirs: vec![SearchDir {
            dir: pg.to_path_buf(),
            prefix: "postgresql",
        }],
        pg_journalctl: None,
        pg_unit_dirs: Vec::new(),
        ..ServiceOptions::default()
    }
}

/// Project `shop` with secrets in `odhive.toml`, `odoo.conf` and the logs.
async fn app(env: &Env, pg: &Path) -> Api {
    let api = env.app_with(Default::default(), options(pg), PORT);
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let dir = env.project_dir("shop");
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.odoo_options
        .0
        .insert("admin_passwd".into(), "toml-master-pw".into());
    p.env
        .0
        .insert("STRIPE_API_KEY".into(), "sk_test_env_123".into());
    p.save(&dir).expect("save");
    fs::write(
        dir.join("odoo.conf"),
        "[options]\nadmin_passwd = conf master pw\ndb_password = conf-db-pw\nhttp_port = 8069\n",
    )
    .expect("conf");
    fs::create_dir_all(dir.join("logs")).expect("logs");
    fs::write(
        dir.join("logs/main.log"),
        "2026-11-28 10:00:00,000 1 INFO shop odoo.modules.loading: loaded, key sk_test_env_123\n\
         2026-11-28 10:00:01,000 1 DEBUG shop odoo.sql_db: [0.1 ms] query: UPDATE res_users SET password='sql-plain-pw'\n\
         2026-11-28 10:00:02,000 1 WARNING shop odoo.http: login with conf-db-pw failed\n",
    )
    .expect("log");
    fs::write(
        pg.join("postgresql-18.log"),
        "2026-11-28 10:00:03.000 UTC [9] odoo@shop ERROR:  bad password conf-db-pw\n\
         2026-11-28 10:00:04.000 UTC [9] LOG:  checkpoint starting\n",
    )
    .expect("pg log");
    api
}

async fn zip(api: &Api, url: &str) -> (zip::ZipArchive<Cursor<Vec<u8>>>, String) {
    let resp = api.respond(Method::GET, url, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "application/zip");
    let disposition = resp.headers()[header::CONTENT_DISPOSITION]
        .to_str()
        .expect("ascii")
        .to_owned();
    let body = resp.into_body().collect().await.expect("body").to_bytes();
    (
        zip::ZipArchive::new(Cursor::new(body.to_vec())).expect("zip"),
        disposition,
    )
}

fn file(z: &mut zip::ZipArchive<Cursor<Vec<u8>>>, name: &str) -> String {
    let mut s = String::new();
    z.by_name(&format!("odhive-debug-shop/{name}"))
        .unwrap_or_else(|e| panic!("{name}: {e}"))
        .read_to_string(&mut s)
        .expect("read");
    s
}

#[tokio::test]
async fn the_bundle_has_every_part_with_secrets_masked() {
    let env = Env::new();
    let pg = tempfile::tempdir().expect("tmp");
    let api = app(&env, pg.path()).await;

    let (mut z, disposition) = zip(&api, URL).await;
    assert!(
        disposition.starts_with("attachment; filename=\"odhive-debug-shop-2"),
        "{disposition}"
    );
    let mut names: Vec<String> = z
        .file_names()
        .map(|n| n.expect("name").into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "odhive-debug-shop/README.txt",
            "odhive-debug-shop/env.json",
            "odhive-debug-shop/logs/main.log",
            "odhive-debug-shop/logs/postgresql.log",
            "odhive-debug-shop/odhive.toml",
            "odhive-debug-shop/odoo.conf",
        ]
    );
    let mut all = String::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).expect("entry");
        f.read_to_string(&mut all).expect("read");
    }
    // Fixture secrets are named by position: printing them in a failure
    // message is what this test guards against.
    for (i, secret) in [
        "toml-master-pw",
        "sk_test_env_123",
        "conf master pw",
        "conf-db-pw",
        "sql-plain-pw",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            !all.contains(secret),
            "fixture secret #{i} left in the bundle"
        );
    }
    assert!(file(&mut z, "odoo.conf").contains("http_port = 8069\n"));
    let log = file(&mut z, "logs/main.log");
    assert!(log.contains("login with ******** failed"), "{log}");
    assert!(!log.contains("odoo.sql_db"), "{log}");
    let pg_log = file(&mut z, "logs/postgresql.log");
    assert!(pg_log.contains("checkpoint starting"), "{pg_log}");
    let readme = file(&mut z, "README.txt");
    assert!(readme.contains("SQL query lines: left out"), "{readme}");
    assert!(
        readme.contains("logs/main.log: 1 SQL query lines left out"),
        "{readme}"
    );
    let env_json: serde_json::Value =
        serde_json::from_str(&file(&mut z, "env.json")).expect("json");
    assert_eq!(env_json["project"], "shop");
    assert_eq!(env_json["sources"][0]["odoo_version"], "19.0");
    assert!(env_json["environment"]["checks"].is_array(), "{env_json}");
}

#[tokio::test]
async fn parts_can_be_chosen() {
    let env = Env::new();
    let pg = tempfile::tempdir().expect("tmp");
    let api = app(&env, pg.path()).await;

    let (z, _) = zip(&api, &format!("{URL}?instances=&postgres=false")).await;
    let names: Vec<String> = z
        .file_names()
        .map(|n| n.expect("name").into_owned())
        .collect();
    assert!(!names.iter().any(|n| n.contains("logs/")), "{names:?}");

    let (mut z, _) = zip(&api, &format!("{URL}?instances=main&sql=true")).await;
    let log = file(&mut z, "logs/main.log");
    assert!(log.contains("odoo.sql_db"), "{log}");
    assert!(!log.contains("sql-plain-pw"), "{log}");
    assert!(file(&mut z, "README.txt").contains("SQL query lines: kept"));
}

#[tokio::test]
async fn unknown_instances_and_projects_are_refused() {
    let env = Env::new();
    let pg = tempfile::tempdir().expect("tmp");
    let api = app(&env, pg.path()).await;
    let (status, body) = api.get(&format!("{URL}?instances=main,../x")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "instance_not_found");
    let (status, _) = api.get("/api/v1/projects/nope/debug-bundle").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = api.get(&format!("{URL}?bogus=1")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
