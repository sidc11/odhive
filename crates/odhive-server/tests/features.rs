//! `POST /projects/{name}/features/switch`: the feature switch job on a
//! real temporary git repository, PostgreSQL server and fake `odoo-bin`;
//! the feature list and switch preview on a real repository; making
//! (`POST /projects/{name}/features`) and finishing
//! (`POST /projects/{name}/features/{feature}/finish`) features.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use axum::http::StatusCode;
use odhive_core::feature::Feature;
use odhive_core::feature::manage::FeatureStore;
use odhive_core::project::ProjectConfig;
use serde_json::{Value, json};

mod common;
use common::pg::TempPg;
use common::{Env, git};

const SWITCH: &str = "/api/v1/projects/shop/features/switch";

/// Gives project `shop` a venv and points it (and the fake odoo-bin) at
/// `pg`; instance `main` listens on `http` (gevent `http + 3`).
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
         CREATE TABLE ir_config_parameter (key text PRIMARY KEY, value text)",
    );
}

fn module(addons: &Path, name: &str, body: &str) {
    let dir = addons.join(name);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(dir.join("__manifest__.py"), "{'name': 'x'}\n").expect("write");
    fs::write(dir.join("models.py"), body).expect("write");
}

fn feature(name: &str, database: &str) -> Feature {
    Feature {
        name: name.to_owned(),
        branch: format!("feature/{name}"),
        base: "main".to_owned(),
        instance: "main".to_owned(),
        database: database.to_owned(),
        repos: vec![PathBuf::from("addons")],
    }
}

/// An `addons` repository in the project on branch `main` (modules
/// `sale_x`, `stock_y`) and branch `feature/qr` changing `sale_x`; the
/// project lists features `qr` (database `shop_main_qr`) and `nodb`
/// (database missing).
fn addons_repo(env: &Env) -> PathBuf {
    let dir = env.project_dir("shop");
    let addons = dir.join("addons");
    fs::create_dir_all(&addons).expect("mkdir");
    git(&addons, &["init", "-q", "-b", "main"]);
    module(&addons, "sale_x", "a = 1\n");
    module(&addons, "stock_y", "b = 1\n");
    git(&addons, &["add", "."]);
    git(&addons, &["commit", "-q", "-m", "init"]);
    git(&addons, &["branch", "feature/qr"]);
    git(&addons, &["branch", "feature/nodb"]);
    git(&addons, &["switch", "-q", "feature/qr"]);
    fs::write(addons.join("sale_x/models.py"), "a = 2\n").expect("write");
    git(&addons, &["commit", "-q", "-am", "qr"]);
    git(&addons, &["switch", "-q", "main"]);
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.addons_paths = vec![PathBuf::from("addons")];
    p.features = vec![
        feature("qr", "shop_main_qr"),
        feature("nodb", "shop_main_nodb"),
    ];
    p.save(&dir).expect("save");
    addons
}

fn branch(repo: &Path) -> String {
    let out = Command::new("git")
        .args(["branch", "--show-current"])
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git");
    String::from_utf8(out.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

fn steps(job: &Value) -> Vec<String> {
    job["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .filter(|s| s["event"] == "step")
        .filter_map(|s| s["step"].as_str().map(str::to_owned))
        .collect()
}

async fn main_db(api: &common::Api) -> Value {
    let (status, project) = api.get("/api/v1/projects/shop").await;
    assert_eq!(status, StatusCode::OK, "{project}");
    project["instances"][0]["live"]["db"].clone()
}

#[tokio::test]
async fn bad_switches_are_refused_before_a_job_starts() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_609).await;
    let addons = addons_repo(&env);

    for (body, status, code) in [
        (
            json!({ "to": "--force" }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "to": "../x" }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "to": "Qr" }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "to": "nope" }),
            StatusCode::NOT_FOUND,
            "feature_not_found",
        ),
        (
            json!({ "to": "nodb" }),
            StatusCode::NOT_FOUND,
            "database_not_found",
        ),
        (json!({}), StatusCode::CONFLICT, "feature_current"),
        (
            json!({ "to": "qr", "force": true }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
    ] {
        let (got, reply) = api.post(SWITCH, Some(body.clone())).await;
        assert_eq!(got, status, "{body}: {reply}");
        assert_eq!(reply["error"], code, "{body}: {reply}");
    }
    let (status, reply) = api
        .post("/api/v1/projects/nope/features/switch", Some(json!({})))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
    assert_eq!(branch(&addons), "main");
}

#[tokio::test]
async fn a_switch_moves_branch_database_and_instances_and_keeps_work() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_619).await;
    let addons = addons_repo(&env);
    odoo_like_db(&pg, "shop_main");
    odoo_like_db(&pg, "shop_main_qr");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert!(status.is_success(), "{body}");

    // To the feature: `main` stops and starts on the feature's database
    // with `-u` of the one module that differs.
    let (status, job) = api.post(SWITCH, Some(json!({ "to": "qr" }))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "switch_feature", "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let outcome = &done["result"]["outcome"];
    assert_eq!(outcome["from"], Value::Null, "{done}");
    assert_eq!(outcome["to"], "qr", "{done}");
    assert_eq!(outcome["branch"], "feature/qr", "{done}");
    assert_eq!(outcome["updated"], json!(["sale_x"]), "{done}");
    assert_eq!(outcome["stopped"], json!(["main"]), "{done}");
    assert_eq!(outcome["started"], json!(["main"]), "{done}");
    assert_eq!(
        steps(&done),
        [
            "check",
            "stop_instances",
            "switch_branches",
            "start_instances"
        ],
        "{done}"
    );
    assert_eq!(branch(&addons), "feature/qr");
    assert_eq!(main_db(&api).await, "shop_main_qr");

    // Same feature again: refused before a job.
    let (status, reply) = api.post(SWITCH, Some(json!({ "to": "qr" }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(reply["error"], "feature_current", "{reply}");

    // Uncommitted work: the job refuses it and nothing stops.
    fs::write(addons.join("stock_y/models.py"), "b = 2\n").expect("write");
    let (status, job) = api.post(SWITCH, Some(json!({}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["error"], "uncommitted_changes", "{done}");
    assert_eq!(steps(&done), ["check"], "{done}");
    assert_eq!(branch(&addons), "feature/qr");
    assert_eq!(main_db(&api).await, "shop_main_qr");

    // Stashed: back on the base branch and database; both modules update
    // (`sale_x` differs, `stock_y` had the work that was stashed).
    let (status, job) = api.post(SWITCH, Some(json!({ "stash": true }))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let outcome = &done["result"]["outcome"];
    assert_eq!(outcome["from"], "qr", "{done}");
    assert_eq!(outcome["to"], Value::Null, "{done}");
    assert_eq!(outcome["branch"], "main", "{done}");
    assert_eq!(outcome["updated"], json!(["sale_x", "stock_y"]), "{done}");
    assert_eq!(branch(&addons), "main");
    assert_eq!(
        fs::read_to_string(addons.join("stock_y/models.py")).expect("read"),
        "b = 1\n"
    );
    assert_eq!(main_db(&api).await, "shop_main");

    // Back to the feature: the stashed work is there again.
    let (status, job) = api.post(SWITCH, Some(json!({ "to": "qr" }))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        fs::read_to_string(addons.join("stock_y/models.py")).expect("read"),
        "b = 2\n"
    );
    assert_eq!(main_db(&api).await, "shop_main_qr");

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");
}

#[tokio::test]
async fn a_failed_snapshot_switches_nothing_and_starts_the_instance_again() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_629).await;
    let addons = addons_repo(&env);
    // `shop_main` is missing: its snapshot fails after `main` stopped.
    odoo_like_db(&pg, "shop_main_qr");
    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/start", None)
        .await;
    assert!(status.is_success(), "{body}");

    let (status, job) = api
        .post(SWITCH, Some(json!({ "to": "qr", "snapshot": true })))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["error"], "snapshot_failed", "{done}");
    assert_eq!(
        steps(&done),
        ["check", "stop_instances", "snapshot"],
        "{done}"
    );
    assert_eq!(branch(&addons), "main");
    assert_eq!(main_db(&api).await, "shop_main", "started again as it was");

    let (status, body) = api
        .post("/api/v1/projects/shop/instances/main/stop", None)
        .await;
    assert!(status.is_success(), "{body}");
}

#[tokio::test]
async fn the_list_and_the_preview_read_the_repository_and_change_nothing() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let addons = addons_repo(&env);
    fs::write(addons.join("stock_y/models.py"), "b = 2\n").expect("write");

    let (status, list) = api.get("/api/v1/projects/shop/features").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["current"], Value::Null, "{list}");
    let repo = &list["repos"]["repos"][0];
    assert_eq!(repo["branch"], "main", "{list}");
    assert_eq!(repo["dirty_total"], 1, "{list}");
    assert_eq!(repo["dirty"][0]["path"], "stock_y/models.py", "{list}");
    let names: Vec<&str> = list["features"]
        .as_array()
        .expect("features")
        .iter()
        .filter_map(|f| f["name"].as_str())
        .collect();
    assert_eq!(names, ["qr", "nodb"], "{list}");
    let qr = &list["features"][0];
    assert_eq!(qr["database"], "shop_main_qr", "{list}");
    assert_eq!(qr["current"], false, "{list}");
    assert!(
        qr["repos"][0].is_string(),
        "the entry's addons paths: {list}"
    );
    assert_eq!(qr["repo_states"][0]["branch_exists"], true, "{list}");
    assert_eq!(qr["repo_states"][0]["merged"], false, "{list}");
    assert_eq!(
        list["features"][1]["repo_states"][0]["merged"], true,
        "{list}"
    );

    let (status, p) = api
        .get("/api/v1/projects/shop/features/preview?to=qr")
        .await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(p["branch"], "feature/qr", "{p}");
    assert_eq!(p["left_database"], "shop_main", "{p}");
    assert_eq!(p["database"], "shop_main_qr", "{p}");
    assert_eq!(p["modules"], json!(["sale_x", "stock_y"]), "{p}");
    assert_eq!(p["update"], json!(["sale_x", "stock_y"]), "{p}");
    assert_eq!(p["repos"][0]["from"], "main", "{p}");
    assert_eq!(
        p["repos"][0]["dirty"][0]["path"], "stock_y/models.py",
        "{p}"
    );

    for (query, status, code) in [
        ("?to=--force", StatusCode::BAD_REQUEST, "invalid_name"),
        ("?to=..%2Fx", StatusCode::BAD_REQUEST, "invalid_name"),
        ("?to=nope", StatusCode::NOT_FOUND, "feature_not_found"),
        ("", StatusCode::CONFLICT, "feature_current"),
    ] {
        let (got, reply) = api
            .get(&format!("/api/v1/projects/shop/features/preview{query}"))
            .await;
        assert_eq!(got, status, "{query}: {reply}");
        assert_eq!(reply["error"], code, "{query}: {reply}");
    }
    let (status, reply) = api
        .get("/api/v1/projects/shop/features/preview?to=qr&force=1")
        .await;
    assert!(status.is_client_error(), "{reply}");
    let (status, reply) = api.get("/api/v1/projects/nope/features").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");

    // Nothing changed: same branch, the work in place, no stash.
    assert_eq!(branch(&addons), "main");
    assert_eq!(
        fs::read_to_string(addons.join("stock_y/models.py")).expect("read"),
        "b = 2\n"
    );
    let out = Command::new("git")
        .args(["stash", "list"])
        .current_dir(&addons)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git");
    assert!(out.stdout.is_empty(), "no stash");
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
}

const FEATURES: &str = "/api/v1/projects/shop/features";

fn branches(repo: &Path) -> Vec<String> {
    let out = Command::new("git")
        .args(["branch", "--format=%(refname:short)"])
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git");
    let mut list: Vec<String> = String::from_utf8(out.stdout)
        .expect("utf-8")
        .lines()
        .map(str::to_owned)
        .collect();
    list.sort();
    list
}

fn feature_names(env: &Env) -> Vec<String> {
    ProjectConfig::load(&env.project_dir("shop"))
        .expect("load")
        .features
        .into_iter()
        .map(|f| f.name)
        .collect()
}

fn has_db(pg: &TempPg, name: &str) -> bool {
    !pg.psql(
        "postgres",
        &format!("SELECT 1 FROM pg_database WHERE datname = '{name}'"),
    )
    .is_empty()
}

fn set_env(env: &Env, key: &str, value: Option<&str>) {
    let dir = env.project_dir("shop");
    let mut p = ProjectConfig::load(&dir).expect("load");
    match value {
        Some(v) => p.env.0.insert(key.into(), v.into()),
        None => p.env.0.remove(key),
    };
    p.save(&dir).expect("save");
}

async fn run_job(api: &common::Api, path: &str, body: Value) -> Value {
    let (status, job) = api.post(path, Some(body.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}: {job}");
    api.wait_job(job["id"].as_u64().expect("id")).await
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_feature_requests_are_refused_before_a_job_starts() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_621).await;
    let addons = addons_repo(&env);
    odoo_like_db(&pg, "shop_main");
    odoo_like_db(&pg, "shop_main_taken");

    for (body, status, code) in [
        (
            json!({ "name": "--force", "base": "main" }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "name": "../x", "base": "main" }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "name": "inv", "base": "--orphan" }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "name": "inv", "base": "main", "branch": "-D" }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "name": "inv", "base": "main", "repos": ["../../etc"] }),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            json!({ "name": "qr", "base": "main" }),
            StatusCode::CONFLICT,
            "feature_exists",
        ),
        (
            json!({ "name": "inv", "base": "main", "instance": "nope" }),
            StatusCode::NOT_FOUND,
            "unknown_instance",
        ),
        (
            json!({ "name": "taken", "base": "main" }),
            StatusCode::CONFLICT,
            "database_exists",
        ),
        (
            json!({ "name": "inv", "base": "main", "force": true }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
    ] {
        let (got, reply) = api.post(FEATURES, Some(body.clone())).await;
        assert_eq!(got, status, "{body}: {reply}");
        assert_eq!(reply["error"], code, "{body}: {reply}");
    }
    let finish = |f: &str| format!("{FEATURES}/{f}/finish");
    for (path, body, status, code) in [
        (
            finish("--force"),
            json!({}),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            finish("nope"),
            json!({}),
            StatusCode::NOT_FOUND,
            "feature_not_found",
        ),
        (
            finish("qr"),
            json!({ "drop_database": true, "confirm": "shop_main" }),
            StatusCode::BAD_REQUEST,
            "not_confirmed",
        ),
        (
            finish("qr"),
            json!({ "drop_database": true }),
            StatusCode::BAD_REQUEST,
            "not_confirmed",
        ),
        (
            finish("nodb"),
            json!({ "drop_database": true, "confirm": "shop_main_nodb" }),
            StatusCode::NOT_FOUND,
            "database_not_found",
        ),
        (
            finish("qr"),
            json!({ "force": true }),
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_body",
        ),
    ] {
        let (got, reply) = api.post(&path, Some(body.clone())).await;
        assert_eq!(got, status, "{path} {body}: {reply}");
        assert_eq!(reply["error"], code, "{path} {body}: {reply}");
    }

    // The current feature is never finished.
    let store = FeatureStore::new(&env.project_dir("shop"));
    let mut runtime = store.load().expect("load");
    runtime.current = Some("nodb".into());
    store.save(&runtime).expect("save");
    let (got, reply) = api.post(&finish("nodb"), Some(json!({}))).await;
    assert_eq!(got, StatusCode::CONFLICT, "{reply}");
    assert_eq!(reply["error"], "feature_current", "{reply}");

    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
    assert_eq!(feature_names(&env), ["qr", "nodb"]);
    assert_eq!(branches(&addons), ["feature/nodb", "feature/qr", "main"]);
    assert!(!has_db(&pg, "shop_main_inv"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_feature_is_made_with_its_copy_and_finished_only_when_merged() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    point_at(&env, &api, &pg, 18_627).await;
    let addons = addons_repo(&env);
    odoo_like_db(&pg, "shop_main");

    // A copy that fails: the branch made is removed again.
    set_env(&env, "FAKE_DUPLICATE_BROKEN", Some("1"));
    let done = run_job(&api, FEATURES, json!({ "name": "inv", "base": "main" })).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert!(
        done["error"]["message"]
            .as_str()
            .expect("message")
            .ends_with("what was made was removed again"),
        "{done}"
    );
    assert_eq!(
        steps(&done),
        ["branches", "copy_database", "undo"],
        "{done}"
    );
    assert_eq!(branches(&addons), ["feature/nodb", "feature/qr", "main"]);
    assert_eq!(feature_names(&env), ["qr", "nodb"]);
    assert!(!has_db(&pg, "shop_main_inv"));
    set_env(&env, "FAKE_DUPLICATE_BROKEN", None);

    // A base that does not exist: nothing is made.
    let done = run_job(&api, FEATURES, json!({ "name": "inv", "base": "19.0" })).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["error"], "no_branch", "{done}");
    assert_eq!(branches(&addons), ["feature/nodb", "feature/qr", "main"]);

    // The copy.
    let (status, job) = api
        .post(FEATURES, Some(json!({ "name": "inv", "base": "main" })))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "create_feature");
    assert_eq!(job["feature"], "inv");
    assert_eq!(job["database"], "shop_main_inv");
    assert_eq!(job["source"], "shop_main");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        steps(&done),
        ["branches", "copy_database", "save_settings"],
        "{done}"
    );
    let created = &done["result"]["created"];
    assert_eq!(created["feature"]["branch"], "feature/inv", "{done}");
    assert_eq!(created["feature"]["database"], "shop_main_inv", "{done}");
    assert_eq!(created["database"]["name"], "shop_main_inv", "{done}");
    assert_eq!(created["database"]["neutralized"], true, "{done}");
    assert_eq!(
        branches(&addons),
        ["feature/inv", "feature/nodb", "feature/qr", "main"]
    );
    assert_eq!(branch(&addons), "main", "making a feature does not switch");
    assert_eq!(feature_names(&env), ["qr", "nodb", "inv"]);
    assert!(has_db(&pg, "shop_main_inv"));
    assert_eq!(
        pg.psql(
            "shop_main_inv",
            "SELECT value FROM ir_config_parameter WHERE key = 'odhive.safety_level'"
        ),
        ["neutralize"]
    );

    // An empty database: only the branch and the entry.
    let done = run_job(
        &api,
        FEATURES,
        json!({ "name": "blank", "base": "main", "database": { "kind": "empty" } }),
    )
    .await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(steps(&done), ["branches", "save_settings"], "{done}");
    assert_eq!(done["result"]["created"]["database"], Value::Null);
    assert!(!has_db(&pg, "shop_main_blank"));

    // An unmerged branch is not finished: branch and entry stay.
    let done = run_job(&api, &format!("{FEATURES}/qr/finish"), json!({})).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["error"], "not_merged", "{done}");
    assert!(branches(&addons).contains(&"feature/qr".to_owned()));
    assert!(feature_names(&env).contains(&"qr".to_owned()));

    // A merged one, keeping its database.
    let done = run_job(&api, &format!("{FEATURES}/blank/finish"), json!({})).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(steps(&done), ["branches", "save_settings"], "{done}");
    assert_eq!(done["result"]["finished"]["database"], Value::Null);

    // A merged one, dropping its database after the typed name.
    let (status, job) = api
        .post(
            &format!("{FEATURES}/inv/finish"),
            Some(json!({ "drop_database": true, "confirm": "shop_main_inv" })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "finish_feature");
    assert_eq!(job["database"], "shop_main_inv");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        steps(&done),
        ["branches", "save_settings", "drop_database"],
        "{done}"
    );
    let finished = &done["result"]["finished"];
    assert_eq!(finished["feature"], "inv");
    assert_eq!(finished["deleted_in"].as_array().map(Vec::len), Some(1));
    assert_eq!(finished["database"]["name"], "shop_main_inv", "{done}");
    assert!(!has_db(&pg, "shop_main_inv"));
    assert!(has_db(&pg, "shop_main"), "the instance's database stays");
    assert_eq!(branches(&addons), ["feature/nodb", "feature/qr", "main"]);
    assert_eq!(feature_names(&env), ["qr", "nodb"]);
    assert_eq!(branch(&addons), "main");
}
