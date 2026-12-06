use std::path::PathBuf;

use super::*;
use crate::modules::index::{AutoInstall, IndexedModule, ManifestInfo, ModuleSource};
use crate::project::EnvVars;
use crate::testrun::{FailureKind, RerunError, TestResult, TestStatus, run_database};

fn module(name: &str, depends: &[&str], installable: bool) -> IndexedModule {
    IndexedModule {
        technical_name: name.into(),
        path: PathBuf::from("/addons").join(name),
        source: ModuleSource::Custom,
        manifest: Some(ManifestInfo {
            name: name.into(),
            version: "1.0".into(),
            summary: String::new(),
            category: "Uncategorized".into(),
            depends: depends.iter().map(|d| (*d).to_owned()).collect(),
            license: "LGPL-3".into(),
            auto_install: AutoInstall::Flag(false),
            application: false,
            installable,
        }),
        error: None,
        shadowed: Vec::new(),
    }
}

fn graph() -> DependencyGraph {
    DependencyGraph::new(&[
        module("base", &[], true),
        module("web", &["base"], true),
        module("sale", &["web"], true),
        module("stock", &["base"], true),
        module("sale_stock", &["sale", "stock"], true),
        module("old", &["base"], false),
        module("needs_old", &["old"], true),
        module("needs_ghost", &["ghost"], true),
    ])
}

fn modules(names: &[&str]) -> Scope {
    Scope::Modules {
        modules: names.iter().map(|m| (*m).to_owned()).collect(),
    }
}

#[test]
fn scopes_resolve_to_modules_dependencies_and_a_spec() {
    let g = graph();
    let t = Scope::Module {
        module: "sale".into(),
    }
    .resolve(&g)
    .unwrap();
    assert_eq!(t.modules, ["sale"]);
    assert_eq!(t.dependencies, ["base", "web"]);
    assert_eq!(t.spec.to_string(), "/sale");

    // Sorted, deduplicated; a tested module is never a dependency.
    let t = modules(&["sale_stock", "sale", "sale"])
        .resolve(&g)
        .unwrap();
    assert_eq!(t.modules, ["sale", "sale_stock"]);
    assert_eq!(t.dependencies, ["base", "stock", "web"]);
    assert_eq!(t.spec.to_string(), "/sale,/sale_stock");

    // A tag spec is kept as given; its included modules are installed.
    let t = Scope::Tags {
        spec: "/sale:TestSale.test_a,-/stock,post_install/sale_stock".into(),
    }
    .resolve(&g)
    .unwrap();
    assert_eq!(t.modules, ["sale", "sale_stock"]);
    assert_eq!(
        t.spec.to_string(),
        "/sale:TestSale.test_a,-/stock,post_install/sale_stock"
    );
}

#[test]
fn bad_scopes_are_refused() {
    let g = graph();
    let tags = |spec: &str| Scope::Tags { spec: spec.into() }.resolve(&g);
    // Principle 12: a spec that tries to pass another option.
    assert!(matches!(
        tags("/sale --addons-path=/tmp"),
        Err(ScopeError::Spec(_))
    ));
    // `-d` here is Odoo's "exclude tag d": it stays inside the single
    // `--test-tags=` argument and can't become an option.
    assert_eq!(tags("/sale,-d,x").unwrap().modules, ["sale"]);
    // A spec naming no module to install.
    assert_eq!(tags(":TestSale"), Err(ScopeError::NoModule));
    assert_eq!(tags("-/sale"), Err(ScopeError::NoModule));
    assert_eq!(tags("/Sale"), Err(ScopeError::NotModuleName("Sale".into())));
    assert_eq!(modules(&[]).resolve(&g), Err(ScopeError::NoModule));
    for bad in ["../sale", "sale,stock", "-i", "sale stock", ""] {
        assert_eq!(
            modules(&[bad]).resolve(&g),
            Err(ScopeError::NotModuleName(bad.into())),
            "{bad:?}"
        );
    }
    // Principle 12: a module outside the project's addons.
    assert_eq!(
        modules(&["sale", "crm"]).resolve(&g),
        Err(ScopeError::UnknownModule("crm".into()))
    );
    assert_eq!(
        modules(&["old"]).resolve(&g),
        Err(ScopeError::Unusable {
            module: "old".into(),
            dependency: "old".into()
        })
    );
    assert_eq!(
        modules(&["needs_old"]).resolve(&g),
        Err(ScopeError::Unusable {
            module: "needs_old".into(),
            dependency: "old".into()
        })
    );
    assert_eq!(
        modules(&["needs_ghost"]).resolve(&g),
        Err(ScopeError::Unusable {
            module: "needs_ghost".into(),
            dependency: "ghost".into()
        })
    );
    let many: Vec<String> = (0..=MAX_MODULES).map(|i| format!("m{i}")).collect();
    assert_eq!(
        Scope::Modules { modules: many }.resolve(&g),
        Err(ScopeError::TooMany)
    );
}

#[test]
fn scopes_round_trip_as_json() {
    let s = Scope::Tags {
        spec: "/sale".into(),
    };
    let json = serde_json::to_string(&s).unwrap();
    assert_eq!(json, r#"{"kind":"tags","spec":"/sale"}"#);
    assert_eq!(serde_json::from_str::<Scope>(&json).unwrap(), s);
}

#[test]
fn run_ids() {
    let id = new_run_id().unwrap();
    assert!(is_run_id(&id), "{id}");
    assert_eq!(
        format_run_id(42, [0xde, 0xad, 0x00, 0x01]),
        "0000000000042-dead0001"
    );
    for bad in [
        "",
        "..",
        "1764930000000",
        "1764930000000-DEAD0001",
        "1764930000000-dead000",
        "176493000000-dead0001",
        "1764930000000-dead0001/..",
        "../1764930000000-dead0001",
    ] {
        assert!(!is_run_id(bad), "{bad:?}");
    }
    // Later ids sort later.
    assert!(format_run_id(999, [0; 4]) < format_run_id(1000, [0; 4]));
}

fn target() -> Target {
    Scope::Module {
        module: "sale".into(),
    }
    .resolve(&graph())
    .unwrap()
}

fn record(id: &str) -> RunRecord {
    RunRecord::start(
        id.into(),
        Scope::Module {
            module: "sale".into(),
        },
        &target(),
        run_database("acme", id),
        false,
    )
}

fn id(n: u64) -> String {
    format_run_id(n, [0, 0, 0, 1])
}

#[test]
fn the_store_keeps_the_last_runs() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::new(dir.path());
    assert!(store.list().unwrap().is_empty());

    for n in 0..(KEEP_RUNS as u64 + 3) {
        let mut r = record(&id(n));
        // The oldest run is still going: never removed.
        if n != 0 {
            r.status = RunStatus::Passed;
        }
        let run_dir = store.create(&r).unwrap();
        assert!(run_dir.join(SCREENSHOTS_DIR).is_dir());
        // Re-saved as finished right away, as a real run would be.
        store.save(&r).unwrap();
    }
    let ids = store.ids().unwrap();
    assert_eq!(ids.len(), KEEP_RUNS + 1);
    assert_eq!(ids[0], id(KEEP_RUNS as u64 + 2));
    assert_eq!(ids.last().unwrap(), &id(0));
    assert!(!store.run_dir(&id(1)).exists());
    let list = store.list().unwrap();
    assert_eq!(list.len(), KEEP_RUNS + 1);
    assert_eq!(list[0].id, ids[0]);

    // Run folders are private.
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(store.run_dir(&ids[0]))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);

    // Bad ids never reach the file system.
    assert!(matches!(store.get("../x"), Err(StoreError::BadId(_))));
    assert!(matches!(
        store.get(&id(123_456)),
        Err(StoreError::NotFound(_))
    ));
    let mut bad = record("x");
    bad.id = "../../etc".into();
    assert!(matches!(store.create(&bad), Err(StoreError::BadId(_))));
    // A run id can't be created twice.
    assert!(store.create(&record(&ids[0])).is_err());
}

fn finished(store: &RunStore, n: u64, status: RunStatus, tests: Option<Vec<TestResult>>) -> String {
    let rid = id(n);
    let mut r = record(&rid);
    store.create(&r).unwrap();
    r.status = status;
    store.save(&r).unwrap();
    if let Some(tests) = tests {
        let results = TestResults {
            tests,
            ..TestResults::default()
        };
        store.save_results(&rid, &results).unwrap();
    }
    rid
}

fn test(module: &str, class: &str, method: &str, status: TestStatus) -> TestResult {
    TestResult {
        module: Some(module.into()),
        class: class.into(),
        method: method.into(),
        fixture: false,
        status,
        time_ms: None,
        reason: None,
        failures: Vec::new(),
    }
}

#[test]
fn a_failed_scope_reruns_an_earlier_runs_failures() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::new(dir.path());
    let g = graph();
    let failed = Scope::Failed { run: None };
    // A failed scope can't be resolved without the runs.
    assert_eq!(failed.resolve(&g), Err(ScopeError::NeedsRun));
    assert!(matches!(
        failed.resolve_with(&g, &store),
        Err(ResolveError::NoRun)
    ));

    let first = finished(
        &store,
        1000,
        RunStatus::Failed,
        Some(vec![
            test("sale", "TestSale", "test_ok", TestStatus::Passed),
            test("sale", "TestSale", "test_bad", TestStatus::Failed),
            test("sale_stock", "TestFlow", "test_err", TestStatus::Error),
        ]),
    );
    // Newer runs without results (the base failed to build) and an
    // interrupted one are passed over.
    finished(&store, 2000, RunStatus::Error, None);
    finished(&store, 3000, RunStatus::Running, None);

    let (scope, t) = failed.resolve_with(&g, &store).unwrap();
    assert_eq!(
        scope,
        Scope::Failed {
            run: Some(first.clone())
        },
        "the record keeps the run it re-ran"
    );
    assert_eq!(
        t.spec.to_string(),
        "/sale:TestSale.test_bad,/sale_stock:TestFlow.test_err"
    );
    assert_eq!(t.modules, ["sale", "sale_stock"]);
    assert_eq!(t.dependencies, ["base", "stock", "web"]);

    // A newer passing run: nothing to re-run there, but the older one can
    // still be named.
    let passed = finished(
        &store,
        4000,
        RunStatus::Passed,
        Some(vec![test(
            "sale",
            "TestSale",
            "test_ok",
            TestStatus::Passed,
        )]),
    );
    match failed.resolve_with(&g, &store) {
        Err(ResolveError::Rerun { run, error }) => {
            assert_eq!(run, passed);
            assert_eq!(error, RerunError::NothingFailed);
        }
        other => panic!("{other:?}"),
    }
    let named = Scope::Failed {
        run: Some(first.clone()),
    };
    assert_eq!(
        named.resolve_with(&g, &store).unwrap().1.modules,
        ["sale", "sale_stock"]
    );

    // A run without results, a bad id, and failures of a module the
    // project no longer has.
    let none = Scope::Failed {
        run: Some(id(2000)),
    };
    assert!(matches!(
        none.resolve_with(&g, &store),
        Err(ResolveError::Store(StoreError::NotFound(_)))
    ));
    let bad = Scope::Failed {
        run: Some("../x".into()),
    };
    assert!(matches!(
        bad.resolve_with(&g, &store),
        Err(ResolveError::Store(StoreError::BadId(_)))
    ));
    let gone = finished(
        &store,
        5000,
        RunStatus::Failed,
        Some(vec![test("ghost", "T", "test_a", TestStatus::Failed)]),
    );
    let gone = Scope::Failed { run: Some(gone) };
    assert!(matches!(
        gone.resolve_with(&g, &store),
        Err(ResolveError::Scope(ScopeError::UnknownModule(m))) if m == "ghost"
    ));

    // Other scopes resolve as before.
    let module = Scope::Module {
        module: "sale".into(),
    };
    assert_eq!(
        module.resolve_with(&g, &store).unwrap(),
        (module.clone(), target())
    );
    assert_eq!(
        serde_json::from_str::<Scope>(r#"{"kind":"failed"}"#).unwrap(),
        Scope::Failed { run: None }
    );
}

#[test]
fn links_and_strangers_in_the_store_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::new(dir.path());
    store.create(&record(&id(5))).unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join(RUNS_DIR).join(id(9))).unwrap();
    fs::create_dir(dir.path().join(RUNS_DIR).join("notes")).unwrap();
    assert_eq!(store.ids().unwrap(), [id(5)]);
    store.prune(0).unwrap();
    assert!(outside.path().is_dir());
    // A running run survives pruning; a finished one doesn't.
    assert_eq!(store.ids().unwrap(), [id(5)]);
    let mut r = store.get(&id(5)).unwrap();
    r.status = RunStatus::Failed;
    store.save(&r).unwrap();
    assert_eq!(store.prune(0).unwrap(), 1);
    assert!(store.ids().unwrap().is_empty());
}

#[test]
fn status_from_how_odoo_ended() {
    let s = |failed, errors| {
        Some(Summary {
            failed,
            errors,
            total: 3,
        })
    };
    assert_eq!(ended(s(0, 0), true, "").0, RunStatus::Passed);
    assert_eq!(ended(s(1, 0), false, "").0, RunStatus::Failed);
    assert_eq!(ended(s(0, 2), false, "").0, RunStatus::Failed);
    assert_eq!(ended(s(0, 0), false, "").0, RunStatus::Error);
    let (status, message) = ended(None, true, "last line");
    assert_eq!(status, RunStatus::Error);
    assert!(message.unwrap().contains("last line"));
}

/// The `fake-odoo-test-bin` fixture, run by python3.
fn fake_odoo(dir: &Path, env: &[(&str, &str)]) -> OdooCommand {
    let path = std::env::var_os("PATH").expect("PATH");
    let python = crate::python::find_executable(&path, "python3").expect("python3");
    let conf = dir.join("odoo.conf");
    fs::write(&conf, "[options]\n").unwrap();
    let mut vars = EnvVars::default();
    for (k, v) in env {
        vars.0.insert((*k).to_owned(), (*v).to_owned());
    }
    OdooCommand {
        python,
        odoo_bin: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/fake-odoo-test-bin"),
        conf,
        cwd: dir.to_path_buf(),
        env: vars,
        container: None,
    }
}

struct Run {
    record: RunRecord,
    events: Vec<TestEvent>,
    log: String,
    results: TestResults,
    _dir: tempfile::TempDir,
}

async fn run_fake(
    mode: &str,
    timeout: Duration,
    cancel: impl Future<Output = ()>,
    extra: &[(&str, &str)],
) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let args_file = dir.path().join("args");
    let mut env = vec![
        ("FAKE_TEST_MODE", mode),
        ("FAKE_ARGS_FILE", args_file.to_str().unwrap()),
    ];
    env.extend_from_slice(extra);
    let odoo = fake_odoo(dir.path(), &env);
    let store = RunStore::new(dir.path());
    let r = record(&new_run_id().unwrap());
    store.create(&r).unwrap();
    let mut events = Vec::new();
    let record = run_odoo_tests(
        &odoo,
        &store,
        r,
        Install::Install,
        18_169,
        timeout,
        cancel,
        |e| events.push(e),
    )
    .await
    .unwrap();
    // What was saved is what was returned, with the per-test results.
    assert_eq!(store.get(&record.id).unwrap(), record);
    let results = store.results(&record.id).unwrap();
    assert_eq!(record.counts, Some(results.counts));
    let log = fs::read_to_string(store.run_dir(&record.id).join(LOG_FILE)).unwrap();
    Run {
        record,
        events,
        log,
        results,
        _dir: dir,
    }
}

const LONG: Duration = Duration::from_secs(60);

#[tokio::test]
async fn a_passing_run() {
    let run = run_fake("pass", LONG, std::future::pending(), &[]).await;
    let r = &run.record;
    assert_eq!(r.status, RunStatus::Passed, "{r:?}");
    assert_eq!(
        r.summary,
        Some(Summary {
            failed: 0,
            errors: 0,
            total: 2
        })
    );
    assert_eq!(r.exit_code, Some(0));
    assert!(r.finished_at.is_some());
    assert!(r.message.is_none());
    assert!(run.log.contains("0 failed, 0 error(s) of 2 tests"));
    assert_eq!(run.results.matches_summary(), Some(true));
    let names: Vec<_> = run
        .results
        .tests
        .iter()
        .map(|t| (t.module.as_deref(), t.method.as_str(), t.status))
        .collect();
    assert_eq!(
        names,
        [
            (Some("sale"), "test_ok", TestStatus::Passed),
            (Some("sale"), "test_other", TestStatus::Passed)
        ]
    );
    assert!(
        run.events
            .iter()
            .any(|e| matches!(e, TestEvent::Summary { .. }))
    );
    // The arguments odoo-bin got: config first, then the run plan.
    let args = fs::read_to_string(run._dir.path().join("args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[0], "-c");
    assert_eq!(&args[2..4], ["-d", r.database.as_str()]);
    assert_eq!(&args[4..6], ["-i", "sale"]);
    assert!(args.contains(&"--test-tags=/sale"));
    assert!(args.contains(&"--http-port=18169"));
}

#[tokio::test]
async fn failing_and_erroring_runs() {
    for mode in ["fail", "error"] {
        let run = run_fake(mode, LONG, std::future::pending(), &[]).await;
        assert_eq!(run.record.status, RunStatus::Failed, "{mode}");
        assert_eq!(run.record.exit_code, Some(1));
        assert!(run.log.contains("Traceback"), "{mode}");
        // One result per test, with the traceback, matching Odoo's counts.
        let r = &run.results;
        assert_eq!(r.matches_summary(), Some(true), "{mode}: {r:#?}");
        let bad = &r.tests[1];
        assert_eq!(bad.method, format!("test_{mode}"));
        let (status, kind) = if mode == "fail" {
            (TestStatus::Failed, FailureKind::Fail)
        } else {
            (TestStatus::Error, FailureKind::Error)
        };
        assert_eq!((bad.status, bad.failures[0].kind), (status, kind));
        assert!(bad.failures[0].traceback.contains("Traceback"), "{bad:?}");
    }
}

#[tokio::test]
async fn a_crash_or_a_bad_exit_is_an_error() {
    let run = run_fake("crash", LONG, std::future::pending(), &[]).await;
    assert_eq!(run.record.status, RunStatus::Error);
    assert!(run.record.summary.is_none());
    // The test the crash happened in is unfinished.
    assert_eq!(run.results.tests[0].status, TestStatus::Unfinished);
    assert_eq!(run.results.counts.unfinished, 1);
    assert!(
        run.record
            .message
            .as_deref()
            .unwrap()
            .contains("MemoryError")
    );

    let run = run_fake("exit-after-pass", LONG, std::future::pending(), &[]).await;
    assert_eq!(run.record.status, RunStatus::Error);
    assert_eq!(run.record.exit_code, Some(3));
}

fn process_gone(pid_file: &Path) -> bool {
    let pid: i32 = fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    // Reaped by the runner, so the pid no longer exists.
    rustix::process::test_kill_process(pid).is_err()
}

#[tokio::test]
async fn a_timeout_stops_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let run = run_fake(
        "hang",
        Duration::from_millis(1500),
        std::future::pending(),
        &[("FAKE_PID_FILE", pid_file.to_str().unwrap())],
    )
    .await;
    assert_eq!(run.record.status, RunStatus::TimedOut);
    assert!(run.record.summary.is_none());
    assert!(run.log.contains("test_slow"));
    // Results of a stopped run are kept too.
    assert_eq!(
        run.results
            .tests
            .last()
            .map(|t| (t.method.as_str(), t.status)),
        Some(("test_slow", TestStatus::Unfinished))
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(process_gone(&pid_file));
}

#[tokio::test]
async fn a_cancel_stops_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let cancel = {
        let pid_file = pid_file.clone();
        async move {
            // Cancel once the run is under way.
            while !pid_file.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let run = run_fake(
        "hang",
        LONG,
        cancel,
        &[("FAKE_PID_FILE", pid_file.to_str().unwrap())],
    )
    .await;
    assert_eq!(run.record.status, RunStatus::Cancelled);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(process_gone(&pid_file));
}

/// What one fake run is expected to end as: status, exit code, Odoo's
/// summary (`failed`, `errors`, `total`) and each result as
/// (method, fixture, status).
struct Expected {
    status: RunStatus,
    exit: Option<i32>,
    summary: Option<(u32, u32, u32)>,
    tests: &'static [(&'static str, bool, TestStatus)],
}

/// Task 19.9: every way a run of Odoo 19 and Odoo 20 can end (pass, fail,
/// error, setup error, crash mid-run, timeout) gives the right status, and
/// per-test results whose counts are the ones Odoo printed.
#[tokio::test]
async fn every_outcome_on_odoo_19_and_20() {
    use TestStatus::{Error, Failed, Passed, Unfinished};
    let cases: [(&str, Expected); 7] = [
        (
            "pass",
            Expected {
                status: RunStatus::Passed,
                exit: Some(0),
                summary: Some((0, 0, 2)),
                tests: &[("test_ok", false, Passed), ("test_other", false, Passed)],
            },
        ),
        (
            "fail",
            Expected {
                status: RunStatus::Failed,
                exit: Some(1),
                summary: Some((1, 0, 2)),
                tests: &[("test_ok", false, Passed), ("test_fail", false, Failed)],
            },
        ),
        (
            "error",
            Expected {
                status: RunStatus::Failed,
                exit: Some(1),
                summary: Some((0, 1, 2)),
                tests: &[("test_ok", false, Passed), ("test_error", false, Error)],
            },
        ),
        (
            "setup-error",
            Expected {
                status: RunStatus::Failed,
                exit: Some(1),
                summary: Some((0, 1, 1)),
                tests: &[("test_ok", false, Passed), ("setUpClass", true, Error)],
            },
        ),
        (
            "crash",
            Expected {
                status: RunStatus::Error,
                exit: Some(1),
                summary: None,
                tests: &[("test_ok", false, Unfinished)],
            },
        ),
        (
            "exit-after-pass",
            Expected {
                status: RunStatus::Error,
                exit: Some(3),
                summary: Some((0, 0, 2)),
                tests: &[("test_ok", false, Passed), ("test_other", false, Passed)],
            },
        ),
        (
            "hang",
            Expected {
                status: RunStatus::TimedOut,
                exit: None,
                summary: None,
                tests: &[("test_ok", false, Passed), ("test_slow", false, Unfinished)],
            },
        ),
    ];
    for series in ["19", "20"] {
        for (mode, want) in &cases {
            let timeout = if *mode == "hang" {
                Duration::from_millis(1500)
            } else {
                LONG
            };
            let run = run_fake(
                mode,
                timeout,
                std::future::pending(),
                &[("FAKE_ODOO_SERIES", series)],
            )
            .await;
            let at = format!("Odoo {series}, {mode}");
            let r = &run.record;
            assert!(
                run.log.contains(&format!("Odoo version {series}.0")),
                "{at}"
            );
            assert_eq!(r.status, want.status, "{at}: {r:?}");
            assert_eq!(r.exit_code, want.exit, "{at}: {r:?}");
            assert!(r.finished_at.is_some(), "{at}");
            let summary = want.summary.map(|(failed, errors, total)| Summary {
                failed,
                errors,
                total,
            });
            assert_eq!(r.summary, summary, "{at}");
            assert_eq!(run.results.summary, summary, "{at}");
            // The per-test counts are Odoo's, whenever it printed them.
            if summary.is_some() {
                assert_eq!(run.results.matches_summary(), Some(true), "{at}");
            }
            let got: Vec<_> = run
                .results
                .tests
                .iter()
                .map(|t| (t.method.as_str(), t.fixture, t.status))
                .collect();
            assert_eq!(got, want.tests, "{at}: {:#?}", run.results);
            for t in &run.results.tests {
                // No trailing space of Odoo 19's records leaks into names.
                assert_eq!(t.module.as_deref(), Some("sale"), "{at}: {t:?}");
                assert_eq!(t.class.trim(), t.class, "{at}: {t:?}");
                if matches!(t.status, Failed | Error) {
                    let f = &t.failures[0];
                    assert!(f.traceback.contains("Traceback"), "{at}: {f:?}");
                }
            }
            // Only a run that ended badly carries a message.
            assert_eq!(
                r.message.is_some(),
                matches!(want.status, RunStatus::Error | RunStatus::TimedOut),
                "{at}: {r:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_developer_database_is_never_passed_to_odoo() {
    let dir = tempfile::tempdir().unwrap();
    let args_file = dir.path().join("args");
    let odoo = fake_odoo(
        dir.path(),
        &[("FAKE_ARGS_FILE", args_file.to_str().unwrap())],
    );
    let store = RunStore::new(dir.path());
    let mut r = record(&new_run_id().unwrap());
    r.database = "acme_main".into();
    store.create(&r).unwrap();
    let done = run_odoo_tests(
        &odoo,
        &store,
        r,
        Install::Install,
        18_169,
        LONG,
        std::future::pending(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(done.status, RunStatus::Error);
    assert!(
        done.message
            .unwrap()
            .contains("not an OdHive test database")
    );
    assert!(!args_file.exists(), "odoo-bin ran");

    // A tampered spec in the record is refused too.
    let mut r = record(&new_run_id().unwrap());
    r.spec = "/sale --db-filter=.*".into();
    store.create(&r).unwrap();
    let done = run_odoo_tests(
        &odoo,
        &store,
        r,
        Install::Install,
        18_169,
        LONG,
        std::future::pending(),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(done.status, RunStatus::Error);
    assert!(!args_file.exists(), "odoo-bin ran");
}

#[test]
fn a_runs_log_is_opened_only_as_a_plain_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::new(dir.path());
    let r = record(&id(7));
    store.create(&r).unwrap();
    // No log yet.
    assert!(matches!(
        store.open_log(&r.id),
        Err(StoreError::NotFound(_))
    ));
    fs::write(store.run_dir(&r.id).join(LOG_FILE), "line 1\n").unwrap();
    let (mut file, size) = store.open_log(&r.id).unwrap();
    assert_eq!(size, 7);
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file, &mut text).unwrap();
    assert_eq!(text, "line 1\n");

    assert!(matches!(store.open_log("../x"), Err(StoreError::BadId(_))));
    assert!(matches!(
        store.open_log(&id(8)),
        Err(StoreError::NotFound(_))
    ));
    // A log that is a link is never followed.
    let outside = dir.path().join("secret");
    fs::write(&outside, "secret").unwrap();
    let log = store.run_dir(&r.id).join(LOG_FILE);
    fs::remove_file(&log).unwrap();
    std::os::unix::fs::symlink(&outside, &log).unwrap();
    assert!(matches!(
        store.open_log(&r.id),
        Err(StoreError::NotFound(_))
    ));
    // Nor a run folder that is a link.
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join(LOG_FILE), "x").unwrap();
    std::os::unix::fs::symlink(other.path(), store.run_dir(&id(9))).unwrap();
    assert!(matches!(
        store.open_log(&id(9)),
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn only_a_running_run_is_marked_interrupted() {
    let mut r = record(&id(1));
    assert!(r.mark_interrupted());
    assert_eq!(r.status, RunStatus::Error);
    assert_eq!(r.message.as_deref(), Some(super::INTERRUPTED));
    let mut done = record(&id(2));
    done.status = RunStatus::Passed;
    assert!(!done.mark_interrupted());
    assert_eq!(done.status, RunStatus::Passed);
    assert_eq!(done.message, None);
}

/// The arguments a container run of [`record`] gives `odoo-bin`: the
/// container's `odoo.conf`, nothing of this machine's paths.
fn container_args(database: &str) -> Vec<String> {
    [
        "-c",
        "/odhive/odoo.conf",
        "-d",
        database,
        "-i",
        "sale",
        "--test-enable",
        "--test-tags=/sale",
        "--stop-after-init",
        "--with-demo",
        "--workers=0",
        "--max-cron-threads=0",
        "--http-port=18169",
        "--http-interface=127.0.0.1",
        "--screenshots=/tmp/odhive-screenshots",
        "--log-level=info",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

/// Engine calls before a tool container is made: ping, version, the image,
/// whether the engine is rootless.
fn container_prepare() -> Vec<(String, String)> {
    use crate::container::fake::step;
    use crate::container::odoo::tool::tests::{image_json, info_step};
    use crate::container::odoo::{Arch, IMAGES, image_tag};
    use crate::db::odoo_run::tests::VERSION;
    let tag = image_tag(&IMAGES[0], Arch::Amd64);
    vec![
        step("GET /v1.41/_ping", "200 OK", "OK"),
        step("GET /v1.41/version", "200 OK", VERSION),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(),
        ),
        step("GET /v1.41/version", "200 OK", VERSION),
        info_step(),
    ]
}

/// The followed log of a tool container that prints `text` on stderr, in
/// frames of at most 100 bytes (lines split across frames, as an engine
/// may send them; the fake engine's answers must stay UTF-8, so a frame's
/// length byte stays below 128).
fn followed_log(text: &str) -> (String, String) {
    assert!(text.is_ascii());
    let mut body = String::new();
    for chunk in text.as_bytes().chunks(100) {
        body.push_str("\u{2}\0\0\0\0\0\0");
        body.push(char::from(u8::try_from(chunk.len()).unwrap()));
        body.push_str(std::str::from_utf8(chunk).unwrap());
    }
    let mut answer = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.multiplexed-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    answer.push_str(&format!("{:x}\r\n{body}\r\n0\r\n\r\n", body.len()));
    crate::container::fake::held_raw(
        "GET /v1.41/containers/c0ffee/logs?follow=1&stdout=1&stderr=1 ",
        1,
        answer,
    )
}

#[tokio::test]
async fn a_container_projects_run_goes_through_its_tool_container() {
    use crate::container::fake::engine_with;
    use crate::container::odoo::tool::tests::live_run;
    use crate::db::odoo_run::tests::{odoo as container_odoo, prepared};

    const LOG: &str = include_str!("../fixtures/odoo-19-tests.log");
    let r = record(&new_run_id().unwrap());
    let args = container_args(&r.database);
    let probe = container_odoo(None, None);
    let spec = probe.container_spec(
        probe.container.as_ref().unwrap(),
        &prepared(),
        &args,
        &[],
        None,
    );
    let mut script = container_prepare();
    let mut run = live_run(&spec, 1, &[]);
    run[9] = followed_log(LOG);
    script.extend(run);
    let (engine_dir, _engine, server) = engine_with(script);
    let odoo = container_odoo(Some(&engine_dir.path().join("engine.sock")), None);

    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::new(dir.path());
    store.create(&r).unwrap();
    let mut events = Vec::new();
    let done = run_odoo_tests(
        &odoo,
        &store,
        r,
        Install::Install,
        18_169,
        LONG,
        std::future::pending(),
        |e| events.push(e),
    )
    .await
    .unwrap();

    // Odoo's log read from the container like a native run's.
    assert_eq!(done.status, RunStatus::Failed, "{done:?}");
    assert_eq!(done.exit_code, Some(1));
    assert_eq!(
        done.summary,
        Some(Summary {
            failed: 3,
            errors: 2,
            total: 5
        })
    );
    let results = store.results(&done.id).unwrap();
    assert_eq!(done.counts, Some(results.counts));
    assert_eq!(results.counts.total, 5);
    let log = fs::read_to_string(store.run_dir(&done.id).join(LOG_FILE)).unwrap();
    assert!(log.contains("3 failed, 2 error(s) of 5 tests"));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TestEvent::Summary { .. }))
    );

    // One argument list into the hardened tool container, removed at the end.
    let seen = server.await.unwrap();
    assert!(
        seen.iter()
            .all(|s| !s.body.contains("expected") && !s.line.is_empty())
    );
    assert!(
        seen.last()
            .unwrap()
            .line
            .starts_with("DELETE /v1.41/containers/c0ffee")
    );
    let create = seen
        .iter()
        .find(|s| s.line.starts_with("POST /v1.41/containers/create"))
        .expect("created");
    let body: serde_json::Value = serde_json::from_str(&create.body).unwrap();
    crate::container::odoo::check_safe(&body).unwrap();
    let cmd: Vec<String> = serde_json::from_value(body["Cmd"].clone()).unwrap();
    assert_eq!(
        cmd[..2],
        ["/odhive/venv/bin/python", "/odhive/source/odoo-bin"]
    );
    assert_eq!(cmd[2..], args[..]);
    let host = dir.path().to_str().unwrap();
    assert!(
        cmd.iter().all(|a| !a.contains(host)),
        "a host path: {cmd:?}"
    );
    // No port published: the test server stays inside the container.
    assert!(body["HostConfig"].get("PortBindings").is_none());
}

#[tokio::test]
async fn a_cancelled_container_run_removes_its_tool_container() {
    use crate::container::fake::{engine_with, held, step};
    use crate::container::odoo::tool::tests::{inspected_spec, live_run};
    use crate::db::odoo_run::tests::{odoo as container_odoo, prepared};

    const INSPECT: &str = "GET /v1.41/containers/odhive-odoo-shop_tool/json";
    let r = record(&new_run_id().unwrap());
    let args = container_args(&r.database);
    let probe = container_odoo(None, None);
    let spec = probe.container_spec(
        probe.container.as_ref().unwrap(),
        &prepared(),
        &args,
        &[],
        None,
    );
    let ins = |state: &str| inspected_spec(&spec, state);
    let mut script = container_prepare();
    // Up to the started container; its log and its end never come.
    let mut run = live_run(&spec, 0, &[]);
    run.truncate(9);
    script.extend(run);
    script.extend([
        held(
            "GET /v1.41/containers/c0ffee/logs?follow=1",
            99,
            "200 OK",
            "",
        ),
        held("POST /v1.41/containers/c0ffee/wait", 99, "200 OK", "{}"),
        // The cancel: the run's guard stops and removes the container.
        step(INSPECT, "200 OK", &ins("running")),
        step(INSPECT, "200 OK", &ins("running")),
        step("POST /v1.41/containers/c0ffee/stop", "204 No Content", ""),
        step(INSPECT, "200 OK", &ins("exited")),
        step("DELETE /v1.41/containers/c0ffee", "204 No Content", ""),
    ]);
    let (engine_dir, _engine, server) = engine_with(script);
    let odoo = container_odoo(Some(&engine_dir.path().join("engine.sock")), None);

    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::new(dir.path());
    store.create(&r).unwrap();
    let done = run_odoo_tests(
        &odoo,
        &store,
        r,
        Install::Install,
        18_169,
        LONG,
        tokio::time::sleep(Duration::from_millis(1500)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(done.status, RunStatus::Cancelled);
    assert_eq!(store.get(&done.id).unwrap(), done);

    let seen = tokio::time::timeout(Duration::from_secs(20), server)
        .await
        .expect("the container is removed")
        .unwrap();
    let lines: Vec<&str> = seen.iter().map(|s| s.line.as_str()).collect();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("POST /v1.41/containers/c0ffee/stop")),
        "{lines:#?}"
    );
    assert!(
        lines
            .last()
            .unwrap()
            .starts_with("DELETE /v1.41/containers/c0ffee"),
        "{lines:#?}"
    );
}

#[test]
fn changed_modules_resolve_like_modules_and_record_the_feature() {
    let g = graph();
    let set = |names: &[&str]| {
        names
            .iter()
            .map(|m| (*m).to_owned())
            .collect::<BTreeSet<_>>()
    };
    let changed = Scope::Changed { feature: None };
    // Without the feature's changes there is nothing to resolve.
    assert_eq!(changed.resolve(&g), Err(ScopeError::NeedsChanges));

    // A module removed on the feature (`gone`) is no longer in the index
    // and is left out; the others are tested with their dependencies.
    let (scope, t) = Scope::resolve_changed(&g, "qr", &set(&["sale", "gone", "stock"])).unwrap();
    assert_eq!(
        scope,
        Scope::Changed {
            feature: Some("qr".into())
        }
    );
    assert_eq!(t.modules, ["sale", "stock"]);
    assert_eq!(t.dependencies, ["base", "web"]);
    assert_eq!(t.spec.to_string(), "/sale,/stock");

    // Nothing left to test.
    assert_eq!(
        Scope::resolve_changed(&g, "qr", &set(&[])),
        Err(ScopeError::NothingChanged("qr".into()))
    );
    assert_eq!(
        Scope::resolve_changed(&g, "qr", &set(&["gone"])),
        Err(ScopeError::NothingChanged("qr".into()))
    );
    // A changed module that can't be installed is refused like a named one.
    assert_eq!(
        Scope::resolve_changed(&g, "qr", &set(&["sale", "needs_old"])),
        Err(ScopeError::Unusable {
            module: "needs_old".into(),
            dependency: "old".into()
        })
    );
    // More than one run can install.
    let many: BTreeSet<String> = (0..=MAX_MODULES).map(|i| format!("m{i}")).collect();
    let big = DependencyGraph::new(
        &many
            .iter()
            .map(|m| module(m, &[], true))
            .chain([module("base", &[], true)])
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        Scope::resolve_changed(&big, "qr", &many),
        Err(ScopeError::TooMany)
    );

    // The JSON shape the UI and the CLI send.
    let parsed: Scope = serde_json::from_str(r#"{"kind": "changed"}"#).unwrap();
    assert_eq!(parsed, changed);
    let named: Scope = serde_json::from_str(r#"{"kind": "changed", "feature": "qr"}"#).unwrap();
    assert_eq!(named, scope);
}
