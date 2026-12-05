use super::*;
use crate::testpg::TempPg;
use crate::testrun::databases::tests::{Setup, databases, no_events, query, target};
use crate::testrun::{RunPlan, TagSpec, Target, odoo_args, run_database};

fn steps_of(steps: &mut Vec<TestStep>) -> impl FnMut(TestEvent) + '_ {
    |e| {
        if let TestEvent::Step { step } = e {
            steps.push(step);
        }
    }
}

async fn watch_run(s: &Setup, store: &WatchStore, t: Target) -> (RunRecord, Vec<TestStep>) {
    let mut steps = Vec::new();
    let record = run_watch_job(
        s.job(t, false),
        store,
        std::future::pending(),
        steps_of(&mut steps),
    )
    .await
    .unwrap();
    (record, steps)
}

#[test]
fn watch_databases_are_run_databases_of_their_own() {
    let base = base_database("shop", "19.0", &["sale".to_owned()]);
    let db = watch_database("shop", &base, "shop_custom");
    assert!(is_run_database(&db), "{db}");
    assert!(super::super::is_test_database(&db));
    assert_eq!(db, watch_database("shop", &base, "shop_custom"));
    for other in [
        watch_database("shop", &base, "shop_extra"),
        watch_database("shop2", &base, "shop_custom"),
        watch_database("shop", &base_database("shop", "19.0", &[]), "shop_custom"),
        run_database("shop", "shop_custom"),
    ] {
        assert_ne!(db, other);
    }
    // odoo-bin gets it with -u; never a developer's database.
    let spec = TagSpec::parse("/shop_custom").unwrap();
    let modules = vec!["shop_custom".to_owned()];
    let plan = |database| RunPlan {
        database,
        modules: &modules,
        install: Install::Update,
        spec: &spec,
        http_port: 8069,
        screenshots: Path::new("/tmp/shots"),
    };
    let args = odoo_args(&plan(&db)).unwrap();
    assert_eq!(args[..4], ["-d", db.as_str(), "-u", "shop_custom"]);
    assert!(odoo_args(&plan("shop")).is_err());
}

#[test]
fn the_state_file_never_names_another_database() {
    let dir = tempfile::tempdir().unwrap();
    let store = WatchStore::new(dir.path());
    assert_eq!(store.load().unwrap(), WatchState::default());
    let good = WatchDatabase {
        module: "sale".into(),
        database: run_database("shop", "x"),
        ready: true,
        used_at: 1,
    };
    let state = WatchState {
        databases: vec![
            good.clone(),
            WatchDatabase {
                database: "shop".into(),
                ..good.clone()
            },
            WatchDatabase {
                database: base_database("shop", "19.0", &[]),
                ..good.clone()
            },
            WatchDatabase {
                module: "../x".into(),
                ..good.clone()
            },
        ],
    };
    store.save(&state).unwrap();
    assert_eq!(store.load().unwrap().databases, [good]);
    std::fs::write(dir.path().join(RUNS_DIR).join(WATCH_FILE), "not json").unwrap();
    assert!(matches!(store.load(), Err(StoreError::Record { .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_run_installs_once_then_updates_on_its_own_database() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let args_dir = tempfile::tempdir().unwrap();
    let args_file = args_dir.path().join("args");
    let s = Setup::new(
        &pg,
        &[
            ("FAKE_TEST_MODE", "fail"),
            ("FAKE_ARGS_FILE", args_file.to_str().unwrap()),
        ],
    )
    .await;
    pg.sql("CREATE DATABASE shop").await;
    let store = WatchStore::new(&s.root);
    let args = || std::fs::read_to_string(&args_file).unwrap();

    let (first, steps) = watch_run(&s, &store, target("sale", &["web"])).await;
    assert_eq!(first.status, RunStatus::Failed, "{first:?}");
    assert!(first.watch);
    assert_eq!(
        steps,
        [TestStep::BuildBase, TestStep::CopyBase, TestStep::RunTests]
    );
    let base = base_database("shop", "19.0", &["web".to_owned()]);
    let db = watch_database("shop", &base, "sale");
    assert_eq!(first.database, db);
    assert!(
        args().contains(&format!("-d\n{db}\n-i\nsale\n")),
        "{}",
        args()
    );
    // Kept, ready for the next run; the developer's database untouched.
    let mut expected = vec![base.clone(), db.clone(), "shop".to_owned()];
    expected.sort();
    assert_eq!(databases(&pg).await, expected);
    let state = store.load().unwrap();
    assert_eq!(state.databases.len(), 1);
    assert!(state.databases[0].ready);
    assert_eq!(s.store.get(&first.id).unwrap(), first);

    // The next run only updates the module there.
    let (second, steps) = watch_run(&s, &store, target("sale", &["web"])).await;
    assert_eq!(second.status, RunStatus::Failed, "{second:?}");
    assert_eq!(steps, [TestStep::RunTests]);
    assert_eq!(second.database, db);
    assert!(
        args().contains(&format!("-d\n{db}\n-u\nsale\n")),
        "{}",
        args()
    );
    assert!(!args().contains("\nshop\n"), "{}", args());
    assert_eq!(databases(&pg).await, expected);
    assert_eq!(s.store.list().unwrap().len(), 2);

    // A watch database dropped behind OdHive's back is made again.
    s.dbs
        .drop_test_database(&db, &mut no_events())
        .await
        .unwrap();
    let (third, steps) = watch_run(&s, &store, target("sale", &["web"])).await;
    assert_eq!(third.status, RunStatus::Failed, "{third:?}");
    assert_eq!(steps, [TestStep::CopyBase, TestStep::RunTests]);
    assert!(args().contains("\n-i\nsale\n"), "{}", args());

    // Turning watch mode off drops it; the template and the developer's
    // database stay.
    let dropped = drop_watch_databases(&s.dbs, &store, no_events())
        .await
        .unwrap();
    assert_eq!(dropped, [db]);
    assert_eq!(databases(&pg).await, [base, "shop".to_owned()]);
    assert_eq!(store.load().unwrap(), WatchState::default());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_run_that_does_not_finish_starts_clean_next_time() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[("FAKE_TEST_MODE", "crash")]).await;
    let store = WatchStore::new(&s.root);
    let (record, steps) = watch_run(&s, &store, target("sale", &[])).await;
    assert_eq!(record.status, RunStatus::Error, "{record:?}");
    assert_eq!(steps.last(), Some(&TestStep::Cleanup));
    let base = base_database("shop", "19.0", &[]);
    assert_eq!(databases(&pg).await, [base]);
    assert_eq!(store.load().unwrap(), WatchState::default());
}

#[tokio::test(flavor = "multi_thread")]
async fn old_and_unused_watch_databases_are_dropped() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[]).await;
    pg.sql("CREATE DATABASE shop").await;
    let store = WatchStore::new(&s.root);

    // A changed dependency set: the module's old watch database goes.
    let (first, _) = watch_run(&s, &store, target("sale", &[])).await;
    assert_eq!(first.status, RunStatus::Passed, "{first:?}");
    let (second, _) = watch_run(&s, &store, target("sale", &["web"])).await;
    assert_eq!(second.status, RunStatus::Passed, "{second:?}");
    assert_ne!(first.database, second.database);
    let dbs = databases(&pg).await;
    assert!(!dbs.contains(&first.database), "{dbs:?}");
    assert!(dbs.contains(&second.database), "{dbs:?}");

    // Past the limit, the least recently used goes. The developer's
    // database is listed too, but never dropped.
    let mut state = store.load().unwrap();
    let mut old = Vec::new();
    for i in 0..MAX_WATCH_DATABASES {
        let name = run_database("shop", &format!("old{i}"));
        pg.sql(&format!("CREATE DATABASE {name}")).await;
        state.databases.push(WatchDatabase {
            module: format!("m{i}"),
            database: name.clone(),
            ready: true,
            used_at: 1 + i as u64,
        });
        old.push(name);
    }
    state.databases.push(WatchDatabase {
        module: "shop".into(),
        database: "shop".into(),
        ready: true,
        used_at: 0,
    });
    store.save(&state).unwrap();
    let (third, _) = watch_run(&s, &store, target("stock", &["web"])).await;
    assert_eq!(third.status, RunStatus::Passed, "{third:?}");
    let state = store.load().unwrap();
    assert_eq!(state.databases.len(), MAX_WATCH_DATABASES);
    let dbs = databases(&pg).await;
    // The two least recently used go; `second`, used last, stays. The
    // entry naming the developer's database was ignored.
    assert!(dbs.contains(&"shop".to_owned()), "{dbs:?}");
    assert!(dbs.contains(&third.database), "{dbs:?}");
    assert!(!dbs.contains(&old[0]), "{dbs:?}");
    assert!(!dbs.contains(&old[1]), "{dbs:?}");
    assert!(dbs.contains(&old[2]), "{dbs:?}");
    assert!(dbs.contains(&second.database), "{dbs:?}");
    assert_eq!(
        query(&pg, "shop", "SELECT current_database()::text").await,
        ["shop"]
    );
}
