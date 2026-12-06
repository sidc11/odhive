//! `/projects/{name}/test-runs`: a project's Odoo tests run on a throwaway
//! copy of a template database (fake `odoo-bin`, real PostgreSQL).

use std::time::Duration;

use axum::http::StatusCode;
use odhive_core::manager::Notice;
use odhive_core::ports::PortOwner;
use odhive_core::project::ProjectConfig;
use odhive_core::reload::Action;
use odhive_core::testrun::{RunRecord, RunStore, Scope, TagSpec, Target, run_database};
use serde_json::{Value, json};

mod common;
use common::Env;
use common::pg::TempPg;

const RUNS: &str = "/api/v1/projects/shop/test-runs";

/// Gives project `shop` a venv, a custom module `shop_custom` (depending on
/// `sale`), and points it and the fake `odoo-bin` at `pg`. `extra` goes to
/// the project's `[env]` (`FAKE_TEST_MODE`, …).
async fn set_up(env: &Env, api: &common::Api, pg: &TempPg, http: u16, extra: &[(&str, &str)]) {
    env.make_runnable("shop", http, http + 3);
    let dir = env.project_dir("shop");
    let mut p = ProjectConfig::load(&dir).expect("load");
    let socket = pg.socket_dir.to_str().expect("utf-8").to_owned();
    for (k, v) in [
        ("PGHOST", socket.as_str()),
        ("PGPORT", "5432"),
        ("FAKE_PG_BIN", pg.bin.to_str().expect("utf-8")),
    ]
    .iter()
    .chain(extra)
    {
        p.env.0.insert((*k).into(), (*v).into());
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
    let manifest = |dir: std::path::PathBuf, text: &str| {
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("__manifest__.py"), text).expect("manifest");
    };
    manifest(env.source_dir().join("odoo/addons/base"), "{}");
    manifest(env.source_dir().join("addons/sale"), "{}");
    manifest(dir.join("addons/shop_custom"), "{'depends': ['sale']}");
}

fn databases(pg: &TempPg) -> Vec<String> {
    pg.psql(
        "postgres",
        "SELECT datname FROM pg_database WHERE datname NOT IN \
         ('postgres', 'template0', 'template1') ORDER BY datname",
    )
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

fn module_scope(module: &str) -> Value {
    json!({ "scope": { "kind": "module", "module": module } })
}

#[tokio::test(flavor = "multi_thread")]
async fn test_runs_are_refused_before_anything_runs() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    set_up(&env, &api, &pg, 18_401, &[]).await;

    let (status, body) = api
        .post(
            "/api/v1/projects/nope/test-runs",
            Some(module_scope("sale")),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    for (req, code) in [
        // Principle 12: a spec can't turn into another option.
        (
            json!({ "scope": { "kind": "tags", "spec": "/sale --load=evil" } }),
            "invalid_tags",
        ),
        (
            json!({ "scope": { "kind": "tags", "spec": "-at_install" } }),
            "no_module",
        ),
        (module_scope("../etc"), "invalid_module"),
        // Not a module of the project's addons path.
        (module_scope("stock"), "unknown_modules"),
        (
            json!({ "scope": { "kind": "module", "module": "sale" }, "timeout_secs": 0 }),
            "invalid_timeout",
        ),
    ] {
        let (status, body) = api.post(RUNS, Some(req.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req}: {body}");
        assert_eq!(body["error"], code, "{req}: {body}");
    }
    let (status, body) = api
        .post(
            RUNS,
            Some(json!({ "scope": { "kind": "module", "module": "sale" }, "shell": "rm" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "bad_body");

    let (status, body) = api.get(&format!("{RUNS}/..%2Fx")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_run_id");
    let (status, body) = api.get(&format!("{RUNS}/1764930000000-3fa2c91b")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "test_run_not_found");
    let (status, body) = api.get(&format!("{RUNS}/1764930000000-3fa2c91b/log")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = api.get(&format!("{RUNS}/..%2Fx/results")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_run_id");

    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
    let (status, list) = api.get(RUNS).await;
    assert_eq!((status, list), (StatusCode::OK, json!([])));
    assert!(databases(&pg).is_empty());
}

/// Task 19.9, principle 12: a tag spec that tries to smuggle arguments into
/// `odoo-bin`, and modules outside the project's addons path (on disk
/// elsewhere, in another project, or named through a path), are refused
/// before any job: `odoo-bin` never starts and no database is made.
#[tokio::test(flavor = "multi_thread")]
async fn hostile_scopes_never_reach_odoo() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    api.create_project("other", &source).await;
    let args = tempfile::tempdir().expect("tempdir");
    let args_file = args.path().join("args");
    let args_file = args_file.to_str().expect("utf-8").to_owned();
    set_up(&env, &api, &pg, 18_416, &[("FAKE_ARGS_FILE", &args_file)]).await;
    // Real modules, but not on `shop`'s addons path: one in `shop`'s folder
    // outside `addons/`, one in another project's addons, one elsewhere.
    let manifest = |dir: std::path::PathBuf| {
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("__manifest__.py"), "{'depends': ['base']}").expect("manifest");
    };
    manifest(env.project_dir("shop").join("stray/shop_stray"));
    manifest(env.project_dir("other").join("addons/other_custom"));
    let elsewhere = tempfile::tempdir().expect("tempdir");
    manifest(elsewhere.path().join("evil_mod"));
    let evil_path = elsewhere.path().join("evil_mod");
    let evil_path = evil_path.to_str().expect("utf-8");

    let tags = |spec: &str| json!({ "scope": { "kind": "tags", "spec": spec } });
    let modules = |m: &[&str]| json!({ "scope": { "kind": "modules", "modules": m } });
    let long = "a".repeat(300);
    let mut cases = vec![
        // Arguments smuggled through the spec.
        (tags("--load=base,web"), "invalid_tags"),
        (tags("/shop_custom,--addons-path=/tmp"), "invalid_tags"),
        (tags("/shop_custom --dev=all"), "invalid_tags"),
        (tags("/shop_custom\n-d\nshop_main"), "invalid_tags"),
        (tags("/shop_custom\0--init=all"), "invalid_tags"),
        (tags("/shop_custom;rm -rf ~"), "invalid_tags"),
        (tags("/shop_custom$(id)"), "invalid_tags"),
        (tags("/shop_custom/tests/test_x.py"), "invalid_tags"),
        (
            tags(&format!("{evil_path}/tests/test_x.py")),
            "invalid_tags",
        ),
        (tags("/web.test_js[--addons-path=/tmp]"), "invalid_tags"),
        (tags("/../../etc"), "invalid_tags"),
        (tags(""), "invalid_tags"),
        // Modules outside the addons path, through a spec.
        (tags("/shop_stray"), "unknown_modules"),
        (tags("/shop_custom,/other_custom"), "unknown_modules"),
        (tags("/evil_mod:TestEvil"), "unknown_modules"),
        // ... and as module names.
        (module_scope("shop_stray"), "unknown_modules"),
        (module_scope("other_custom"), "unknown_modules"),
        (module_scope("evil_mod"), "unknown_modules"),
        (module_scope(evil_path), "invalid_module"),
        (module_scope("stray/shop_stray"), "invalid_module"),
        (module_scope("--init=all"), "invalid_module"),
        (module_scope("-i"), "invalid_module"),
        (module_scope("sale --dev=all"), "invalid_module"),
        (module_scope(""), "invalid_module"),
        (module_scope(&long), "invalid_module"),
        (modules(&["shop_custom", "--init=all"]), "invalid_module"),
        (modules(&["shop_custom", "other_custom"]), "unknown_modules"),
        (modules(&[]), "no_module"),
        // A re-run of a run that isn't a run id.
        (
            json!({ "scope": { "kind": "failed", "run": "../../other/test-runs/x" } }),
            "invalid_run_id",
        ),
    ];
    let too_many: Vec<String> = (0..201).map(|i| format!("m{i}")).collect();
    cases.push((
        json!({ "scope": { "kind": "modules", "modules": too_many } }),
        "too_many_modules",
    ));
    for (req, code) in &cases {
        let (status, body) = api.post(RUNS, Some(req.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req}: {body}");
        assert_eq!(body["error"], *code, "{req}: {body}");
    }

    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
    assert!(
        !std::path::Path::new(&args_file).exists(),
        "odoo-bin never ran"
    );
    let (status, list) = api.get(RUNS).await;
    assert_eq!((status, list), (StatusCode::OK, json!([])));
    assert!(databases(&pg).is_empty());
    // The same project still runs its own module.
    let (status, job) = api.post(RUNS, Some(module_scope("shop_custom"))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let ran = std::fs::read_to_string(&args_file).expect("odoo-bin ran");
    assert!(
        ran.lines().any(|a| a == "--test-tags=/shop_custom"),
        "{ran}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_tests_on_a_copy_and_leaves_the_developers_databases_alone() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    set_up(&env, &api, &pg, 18_404, &[("FAKE_TEST_MODE", "fail")]).await;
    pg.psql("postgres", "CREATE DATABASE shop_main");
    pg.psql(
        "shop_main",
        "CREATE TABLE marker (n int); INSERT INTO marker VALUES (1)",
    );

    // A run OdHive was stopped during: shown as interrupted, its copy
    // dropped before the next run.
    let store = RunStore::new(&env.project_dir("shop"));
    let left_id = "1764930000000-00000001";
    let left = RunRecord::start(
        left_id.into(),
        Scope::Module {
            module: "shop_custom".into(),
        },
        &Target {
            modules: vec!["shop_custom".into()],
            dependencies: vec!["sale".into()],
            spec: TagSpec::parse("/shop_custom").expect("spec"),
        },
        run_database("shop", left_id),
        false,
    );
    store.create(&left).expect("record");
    pg.psql("postgres", &format!("CREATE DATABASE {}", left.database));
    let (_, list) = api.get(RUNS).await;
    assert_eq!(list[0]["status"], "error", "{list}");
    assert!(
        list[0]["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("interrupted")),
        "{list}"
    );

    let (status, job) = api.post(RUNS, Some(module_scope("shop_custom"))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "test_run");
    assert_eq!(job["project"], "shop");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        steps(&done),
        ["build_base", "copy_base", "run_tests", "cleanup"],
        "{done}"
    );
    let run = done["result"]["run"].clone();
    assert_eq!(run["status"], "failed", "{run}");
    assert_eq!(
        run["summary"],
        json!({ "failed": 1, "errors": 0, "total": 2 })
    );
    assert_eq!(run["modules"], json!(["shop_custom"]));
    assert_eq!(run["spec"], "/shop_custom");
    assert_eq!(run["exit_code"], 1);
    let id = run["id"].as_str().expect("id").to_owned();
    assert!(
        done["output"].as_array().expect("output").iter().any(|l| l
            .as_str()
            .is_some_and(|l| l.contains("FAIL: TestBasic.test_fail"))),
        "{done}"
    );

    // Only the template is left: the run copy and the interrupted run's
    // copy are dropped, the developer's database is untouched.
    let dbs = databases(&pg);
    assert_eq!(dbs.len(), 2, "{dbs:?}");
    assert!(dbs[0].starts_with("odhive_tbase_"), "{dbs:?}");
    assert_eq!(dbs[1], "shop_main");
    assert_eq!(pg.psql("shop_main", "SELECT n FROM marker"), ["1"]);
    // The template is never listed as a database of the project.
    let (_, listed) = api.get("/api/v1/projects/shop/databases").await;
    let names: Vec<&str> = listed["databases"]
        .as_array()
        .expect("databases")
        .iter()
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert_eq!(names, ["shop_main"], "{listed}");

    let (status, list) = api.get(RUNS).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().map(Vec::len), Some(2), "{list}");
    assert_eq!(list[0], run, "newest first");
    assert_eq!(list[1]["id"], left_id);
    assert_eq!(
        store.get(left_id).expect("left").status,
        odhive_core::testrun::RunStatus::Error,
        "saved as interrupted"
    );
    let (status, one) = api.get(&format!("{RUNS}/{id}")).await;
    assert_eq!((status, one), (StatusCode::OK, run.clone()));

    let resp = api
        .respond(axum::http::Method::GET, &format!("{RUNS}/{id}/log"), None)
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "text/plain; charset=utf-8");
    let body = http_body_util::BodyExt::collect(resp.into_body())
        .await
        .expect("body")
        .to_bytes();
    let log = String::from_utf8(body.to_vec()).expect("utf-8");
    assert!(log.contains("1 failed, 0 error(s) of 2 tests"), "{log}");

    // One result per test, counted like Odoo's summary.
    assert_eq!(
        run["counts"],
        json!({ "total": 2, "failed": 1, "errors": 0, "skipped": 0, "passed": 1, "unfinished": 0 })
    );
    let (status, results) = api.get(&format!("{RUNS}/{id}/results")).await;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert_eq!(results["counts"], run["counts"]);
    assert_eq!(results["summary"], run["summary"]);
    let tests = results["tests"].as_array().expect("tests");
    assert_eq!(tests.len(), 2, "{results}");
    assert_eq!(tests[0]["status"], "passed");
    assert_eq!(tests[1]["module"], "shop_custom");
    assert_eq!(tests[1]["class"], "TestBasic");
    assert_eq!(tests[1]["method"], "test_fail");
    assert_eq!(tests[1]["status"], "failed");
    let failure = &tests[1]["failures"][0];
    assert_eq!(failure["kind"], "fail");
    assert_eq!(failure["message"], "AssertionError: 1 != 2");
    assert_eq!(failure["locations"][0]["line"], 12);
    // The interrupted run never ran its tests: no results.
    let (status, body) = api.get(&format!("{RUNS}/{left_id}/results")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "test_run_not_found");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_run_per_project_and_a_cancel_drops_the_copy() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    set_up(&env, &api, &pg, 18_407, &[("FAKE_TEST_MODE", "hang")]).await;

    let (status, job) = api.post(RUNS, Some(module_scope("shop_custom"))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let job_id = job["id"].as_u64().expect("id");

    // Wait until the tests run (the copy exists).
    let deadline = std::time::Instant::now() + common::JOB_WAIT;
    loop {
        let (_, now) = api.get(&format!("/api/v1/jobs/{job_id}")).await;
        assert_eq!(now["state"], "running", "{now}");
        if steps(&now).contains(&"run_tests".to_owned()) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{now}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (status, body) = api.post(RUNS, Some(module_scope("shop_custom"))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "job_running");
    // Running, and shown as running while it goes.
    let (_, list) = api.get(RUNS).await;
    assert_eq!(list[0]["status"], "running", "{list}");
    assert_eq!(databases(&pg).len(), 2, "template and run copy");

    let (status, cancelled) = api
        .post(&format!("/api/v1/jobs/{job_id}/cancel"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert!(
        steps(&cancelled).contains(&"cleanup".to_owned()),
        "{cancelled}"
    );
    let dbs = databases(&pg);
    assert_eq!(dbs.len(), 1, "only the template is left: {dbs:?}");
    assert!(dbs[0].starts_with("odhive_tbase_"), "{dbs:?}");
    let (_, list) = api.get(RUNS).await;
    assert_eq!(list[0]["status"], "cancelled", "{list}");
    assert_eq!(list[0]["message"], "cancelled");
}

#[tokio::test(flavor = "multi_thread")]
async fn re_run_failed_runs_only_the_failed_tests() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let args = env.project_dir("shop").join("fake-args.txt");
    let args_file = args.to_str().expect("utf-8").to_owned();
    set_up(
        &env,
        &api,
        &pg,
        18_410,
        &[("FAKE_TEST_MODE", "fail"), ("FAKE_ARGS_FILE", &args_file)],
    )
    .await;
    let failed = json!({ "scope": { "kind": "failed" } });
    let tags = || {
        std::fs::read_to_string(&args)
            .expect("args")
            .lines()
            .filter_map(|l| l.strip_prefix("--test-tags=").map(str::to_owned))
            .collect::<Vec<_>>()
    };

    // Nothing ran yet: nothing to re-run, no job started.
    let (status, body) = api.post(RUNS, Some(failed.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "no_test_run");
    let (status, body) = api
        .post(
            RUNS,
            Some(json!({ "scope": { "kind": "failed", "run": "../x" } })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_run_id");

    let (status, job) = api.post(RUNS, Some(module_scope("shop_custom"))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    let first = done["result"]["run"].clone();
    assert_eq!(first["status"], "failed", "{done}");
    assert_eq!(tags(), ["/shop_custom"]);

    // Only TestBasic.test_fail runs again (test_ok passed).
    let (status, job) = api.post(RUNS, Some(failed.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let rerun = done["result"]["run"].clone();
    assert_eq!(tags(), ["/shop_custom:TestBasic.test_fail"]);
    assert_eq!(rerun["spec"], "/shop_custom:TestBasic.test_fail");
    assert_eq!(rerun["modules"], json!(["shop_custom"]));
    assert_eq!(
        rerun["scope"],
        json!({ "kind": "failed", "run": first["id"] }),
        "the record keeps the run it re-ran"
    );

    // Fixed: the re-run of the re-run passes, then nothing is left.
    let dir = env.project_dir("shop");
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.env.0.insert("FAKE_TEST_MODE".into(), "pass".into());
    p.save(&dir).expect("save");
    let (status, job) = api.post(RUNS, Some(failed.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["result"]["run"]["status"], "passed", "{done}");
    assert_eq!(
        done["result"]["run"]["scope"]["run"], rerun["id"],
        "the newest run with results"
    );
    let (status, body) = api.post(RUNS, Some(failed)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "nothing_failed");

    // An older run can still be named.
    let (status, job) = api
        .post(
            RUNS,
            Some(json!({ "scope": { "kind": "failed", "run": first["id"] } })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(tags(), ["/shop_custom:TestBasic.test_fail"]);

    // The developer's databases were never touched: only the template.
    let dbs = databases(&pg);
    assert_eq!(dbs.len(), 1, "{dbs:?}");
    assert!(dbs[0].starts_with("odhive_tbase_"), "{dbs:?}");
}

/// Waits for a job of `kind` other than those in `seen` and for it to end.
async fn next_job(api: &common::Api, seen: &[u64]) -> Value {
    let deadline = std::time::Instant::now() + common::JOB_WAIT;
    loop {
        let (_, jobs) = api.get("/api/v1/jobs").await;
        if let Some(id) = jobs
            .as_array()
            .expect("jobs")
            .iter()
            .filter(|j| j["kind"] == "test_run")
            .filter_map(|j| j["id"].as_u64())
            .find(|id| !seen.contains(id))
        {
            return api.wait_job(id).await;
        }
        assert!(std::time::Instant::now() < deadline, "no watch run: {jobs}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn reload(modules: &[&str]) -> Notice {
    Notice::Reload {
        action: Action::Update {
            modules: modules.iter().map(|m| (*m).to_owned()).collect(),
        },
        files: Vec::new(),
        file_count: 1,
        modules: modules.iter().map(|m| (*m).to_owned()).collect(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_mode_tests_a_reloaded_module_on_its_own_database() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let args = env.project_dir("shop").join("fake-args.txt");
    let args_file = args.to_str().expect("utf-8").to_owned();
    set_up(
        &env,
        &api,
        &pg,
        18_413,
        &[("FAKE_TEST_MODE", "fail"), ("FAKE_ARGS_FILE", &args_file)],
    )
    .await;
    pg.psql("postgres", "CREATE DATABASE shop_main");
    pg.psql(
        "shop_main",
        "CREATE TABLE marker (n int); INSERT INTO marker VALUES (1)",
    );
    api.service.start_test_watch();
    let owner = PortOwner::new("shop", "main");
    const WATCH: &str = "/api/v1/projects/shop/test-watch";

    // Off by default: a reload runs nothing.
    let (status, info) = api.get(WATCH).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(info, json!({ "enabled": false, "databases": [] }));
    api.service
        .manager()
        .report(&owner, reload(&["shop_custom"]));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "watch mode is off");
    for bad in [
        json!({ "enabled": "yes" }),
        json!({ "enabled": true, "x": 1 }),
    ] {
        let (status, body) = api.put(WATCH, bad.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {body}");
    }

    let (status, info) = api.put(WATCH, json!({ "enabled": true })).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(info["enabled"], true);
    let toml = std::fs::read_to_string(env.project_dir("shop").join("odhive.toml")).expect("toml");
    assert!(toml.contains("[tests]\nwatch = true"), "{toml}");

    // A module outside the addons path is never tested; the custom one is,
    // installed with its tests on its own database.
    api.service
        .manager()
        .report(&owner, reload(&["shop_custom", "stock"]));
    let first = next_job(&api, &[]).await;
    assert_eq!(first["state"], "succeeded", "{first}");
    assert_eq!(
        steps(&first),
        ["build_base", "copy_base", "run_tests"],
        "{first}"
    );
    let runs = first["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{first}");
    let run = &runs[0];
    assert_eq!(run["watch"], true);
    assert_eq!(run["status"], "failed");
    assert_eq!(run["modules"], json!(["shop_custom"]));
    let db = run["database"].as_str().expect("database").to_owned();
    assert!(db.starts_with("odhive_test_"), "{db}");
    let argv = std::fs::read_to_string(&args).expect("args");
    assert!(
        argv.contains(&format!("-d\n{db}\n-i\nshop_custom\n")),
        "{argv}"
    );
    let dbs = databases(&pg);
    assert_eq!(
        dbs.len(),
        3,
        "template, watch database, developer's: {dbs:?}"
    );
    assert!(dbs.contains(&db) && dbs.contains(&"shop_main".to_owned()));

    // The next reload only updates it there.
    api.service
        .manager()
        .report(&owner, reload(&["shop_custom"]));
    let second = next_job(&api, &[first["id"].as_u64().expect("id")]).await;
    assert_eq!(second["state"], "succeeded", "{second}");
    assert_eq!(steps(&second), ["run_tests"], "{second}");
    assert_eq!(second["result"]["runs"][0]["database"], db);
    let argv = std::fs::read_to_string(&args).expect("args");
    assert!(
        argv.contains(&format!("-d\n{db}\n-u\nshop_custom\n")),
        "{argv}"
    );
    assert!(!argv.contains("shop_main"), "{argv}");
    let (_, list) = api.get(RUNS).await;
    assert_eq!(list.as_array().map(Vec::len), Some(2), "{list}");
    let (_, info) = api.get(WATCH).await;
    assert_eq!(info["databases"][0]["database"], db, "{info}");
    assert_eq!(info["databases"][0]["ready"], true, "{info}");

    // Never the developer's database.
    assert_eq!(pg.psql("shop_main", "SELECT n FROM marker"), ["1"]);
    let (_, listed) = api.get("/api/v1/projects/shop/databases").await;
    let names: Vec<&str> = listed["databases"]
        .as_array()
        .expect("databases")
        .iter()
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert_eq!(names, ["shop_main"], "{listed}");

    // Off: its database is dropped, the template and shop_main stay.
    let (status, info) = api.put(WATCH, json!({ "enabled": false })).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(info, json!({ "enabled": false, "databases": [] }));
    let dbs = databases(&pg);
    assert_eq!(dbs.len(), 2, "{dbs:?}");
    assert!(dbs[0].starts_with("odhive_tbase_"), "{dbs:?}");
    assert_eq!(dbs[1], "shop_main");
}

/// An Odoo-in-a-container project's test run while container features are
/// off: refused before any job, with no host venv asked for, no database
/// made and the engine socket never touched.
#[tokio::test]
async fn a_container_projects_run_needs_containers_on_and_touches_no_engine_while_off() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    set_up(&env, &api, &pg, 18_441, &[]).await;
    let socket = env.home.join("engine.sock");
    let listener = tokio::net::UnixListener::bind(&socket).expect("bind");
    let file = env.paths.config_file();
    let mut cfg = odhive_core::config::GlobalConfig::load_or_default(&env.paths).expect("load");
    cfg.containers.enabled = false;
    cfg.containers.socket = Some(socket.clone());
    cfg.save(&file).expect("save");
    let dir = env.project_dir("shop");
    let mut config = ProjectConfig::load(&dir).expect("load");
    config.odoo.container = true;
    config.python = None;
    config.save(&dir).expect("save");
    // No host venv either: a container project never needs one.
    let _ = std::fs::remove_dir_all(dir.join(".venv"));

    let (status, body) = api.post(RUNS, Some(module_scope("shop_custom"))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "containers_off", "{body}");

    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "no job was started");
    assert!(databases(&pg).iter().all(|d| !d.starts_with("odhive_t")));
    let touched = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(touched.is_err(), "the engine socket was used");
}

/// Task 20.7: scope `changed` tests the modules changed on the feature
/// checked out, against its merge base, and is refused off the feature.
#[tokio::test(flavor = "multi_thread")]
async fn changed_scope_tests_the_modules_changed_on_the_current_feature() {
    use odhive_core::feature::Feature;
    use odhive_core::feature::manage::{FeatureRuntime, FeatureStore};

    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    set_up(&env, &api, &pg, 18_413, &[]).await;
    let dir = env.project_dir("shop");
    let addons = dir.join("addons");
    common::git(&addons, &["init", "-q", "-b", "main"]);
    common::git(&addons, &["add", "."]);
    common::git(&addons, &["commit", "-q", "-m", "init"]);
    common::git(&addons, &["branch", "feature/qr"]);
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.addons_paths = vec!["addons".into()];
    p.features = vec![Feature {
        name: "qr".into(),
        branch: "feature/qr".into(),
        base: "main".into(),
        instance: "main".into(),
        database: "shop_main_qr".into(),
        repos: vec!["addons".into()],
    }];
    p.save(&dir).expect("save");
    let changed = |feature: Option<&str>| match feature {
        None => json!({ "scope": { "kind": "changed" } }),
        Some(f) => json!({ "scope": { "kind": "changed", "feature": f } }),
    };

    // On the base branch, no feature is checked out; bad names never reach
    // git.
    for (req, status, code) in [
        (changed(None), StatusCode::CONFLICT, "feature_not_current"),
        (
            changed(Some("qr")),
            StatusCode::CONFLICT,
            "feature_not_current",
        ),
        (
            changed(Some("--orphan")),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            changed(Some("../qr")),
            StatusCode::BAD_REQUEST,
            "invalid_name",
        ),
        (
            changed(Some("ghost")),
            StatusCode::NOT_FOUND,
            "feature_not_found",
        ),
    ] {
        let (got, body) = api.post(RUNS, Some(req.clone())).await;
        assert_eq!(got, status, "{req}: {body}");
        assert_eq!(body["error"], code, "{req}: {body}");
    }

    // The feature is checked out but changed nothing yet.
    common::git(&addons, &["switch", "-q", "feature/qr"]);
    let store = FeatureStore::new(&dir);
    store
        .save(&FeatureRuntime {
            current: Some("qr".into()),
            ..FeatureRuntime::default()
        })
        .expect("state");
    let (status, body) = api.post(RUNS, Some(changed(None))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "nothing_changed", "{body}");

    // Uncommitted work in shop_custom is a change of the feature.
    std::fs::write(addons.join("shop_custom/models.py"), "x = 1\n").expect("write");
    let (status, job) = api.post(RUNS, Some(changed(None))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let done = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let run = &done["result"]["run"];
    assert_eq!(
        run["scope"],
        json!({ "kind": "changed", "feature": "qr" }),
        "{run}"
    );
    assert_eq!(run["modules"], json!(["shop_custom"]), "{run}");
    assert_eq!(run["spec"], "/shop_custom", "{run}");

    // Switched away outside OdHive: refused, nothing started.
    common::git(&addons, &["stash", "-q", "--include-untracked"]);
    common::git(&addons, &["switch", "-q", "main"]);
    let (status, body) = api.post(RUNS, Some(changed(None))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "off_branch", "{body}");
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs.as_array().map(Vec::len), Some(1), "{jobs}");
}
