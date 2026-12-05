use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::db::{PgClient, PgTools};
use crate::project::EnvVars;
use crate::testpg::TempPg;
use crate::testrun::job::RECORD_FILE;

const TIMEOUT: Duration = Duration::from_secs(30);

pub(in crate::testrun) struct Setup {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub odoo: OdooCommand,
    pub dbs: TestDatabases,
    pub store: RunStore,
}

impl Setup {
    pub async fn new(pg: &TempPg, extra: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let path = std::env::var_os("PATH").unwrap();
        let python = crate::python::find_executable(&path, "python3").unwrap();
        let conf = root.join("odoo.conf");
        std::fs::write(
            &conf,
            format!("[options]\ndata_dir = {}\n", root.join("data").display()),
        )
        .unwrap();
        let bin = TempPg::bin_dir().unwrap();
        let mut env = EnvVars::default();
        for (k, v) in [
            ("PGHOST", pg.socket_dir.to_str().unwrap()),
            ("PGPORT", "5432"),
            ("FAKE_PG_BIN", bin.to_str().unwrap()),
        ]
        .iter()
        .chain(extra)
        {
            env.0.insert((*k).to_owned(), (*v).to_owned());
        }
        let odoo = OdooCommand {
            python,
            odoo_bin: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/fake-odoo-bin"),
            conf,
            cwd: root.clone(),
            env: env.clone(),
            container: None,
        };
        let tools = PgTools::find(None, Some(bin.as_os_str()), TIMEOUT)
            .await
            .unwrap();
        let dbs = TestDatabases {
            server: Snapshots {
                target: pg.target(None),
                tools: PgClient::Local(tools),
                cwd: root.clone(),
                env,
                backups_dir: root.join("backups"),
                filestore_root: root.join("data/filestore"),
                timeout: TIMEOUT,
            },
        };
        let store = RunStore::new(&root);
        Self {
            _dir: dir,
            root,
            odoo,
            dbs,
            store,
        }
    }

    pub fn job(&self, target: Target, fresh_base: bool) -> TestJob<'_> {
        TestJob {
            odoo: &self.odoo,
            databases: &self.dbs,
            store: &self.store,
            project: "shop",
            odoo_version: "19.0",
            scope: Scope::Module {
                module: target.modules[0].clone(),
            },
            target,
            fresh_base,
            chrome: false,
            http_port: free_http_port().unwrap(),
            timeout: TIMEOUT,
        }
    }
}

pub(in crate::testrun) fn target(module: &str, deps: &[&str]) -> Target {
    Target {
        modules: vec![module.to_owned()],
        dependencies: deps.iter().map(|d| (*d).to_owned()).collect(),
        spec: crate::testrun::TagSpec::from_filters(vec![crate::testrun::TagFilter::module(
            module,
        )])
        .unwrap(),
    }
}

pub(in crate::testrun) async fn query(pg: &TempPg, db: &str, sql: &str) -> Vec<String> {
    let (client, conn) = tokio_postgres::Config::new()
        .host_path(&pg.socket_dir)
        .port(5432)
        .dbname(db)
        .connect(tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(conn);
    client
        .query(sql, &[])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<_, String>(0))
        .collect()
}

pub(in crate::testrun) async fn databases(pg: &TempPg) -> Vec<String> {
    query(
        pg,
        "postgres",
        "SELECT datname::text FROM pg_database WHERE datname NOT IN \
         ('postgres', 'template0', 'template1') ORDER BY datname",
    )
    .await
}

async fn flags(pg: &TempPg, db: &str) -> String {
    query(
        pg,
        "postgres",
        &format!(
            "SELECT datistemplate::text || ',' || datallowconn::text FROM pg_database \
             WHERE datname = '{db}'"
        ),
    )
    .await
    .concat()
}

pub(in crate::testrun) fn no_events() -> impl FnMut(TestEvent) {
    |_| {}
}

#[tokio::test(flavor = "multi_thread")]
async fn the_base_is_built_once_marked_and_rebuilt_when_asked() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[]).await;
    let deps = vec!["web".to_owned(), "mail".to_owned()];
    let base = base_database("shop", "19.0", &deps);
    assert_eq!(s.dbs.base_state(&base).await.unwrap(), BaseState::Missing);

    let mut steps = Vec::new();
    let built = s
        .dbs
        .ensure_base(&s.odoo, &base, &deps, false, &mut |e| {
            if let TestEvent::Step { step } = e {
                steps.push(step);
            }
        })
        .await
        .unwrap();
    assert!(built);
    assert_eq!(steps, [TestStep::BuildBase]);
    assert_eq!(s.dbs.base_state(&base).await.unwrap(), BaseState::Ready);
    // A template nobody may connect to: hidden from Odoo and OdHive lists.
    assert_eq!(flags(&pg, &base).await, "true,false");

    // Ready: kept.
    let built = s
        .dbs
        .ensure_base(&s.odoo, &base, &deps, false, &mut no_events())
        .await
        .unwrap();
    assert!(!built);
    // Fresh base: rebuilt.
    let built = s
        .dbs
        .ensure_base(&s.odoo, &base, &deps, true, &mut no_events())
        .await
        .unwrap();
    assert!(built);
    assert_eq!(flags(&pg, &base).await, "true,false");

    // A build that did not finish (not marked) is built again.
    pg.sql(&format!(
        "ALTER DATABASE {base} WITH IS_TEMPLATE false ALLOW_CONNECTIONS true"
    ))
    .await;
    assert_eq!(
        s.dbs.base_state(&base).await.unwrap(),
        BaseState::Unfinished
    );
    let built = s
        .dbs
        .ensure_base(&s.odoo, &base, &deps, false, &mut no_events())
        .await
        .unwrap();
    assert!(built);
    assert_eq!(s.dbs.base_state(&base).await.unwrap(), BaseState::Ready);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_base_build_leaves_nothing() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[("FAKE_INIT_BROKEN", "1")]).await;
    let base = base_database("shop", "19.0", &[]);
    let err = s
        .dbs
        .ensure_base(&s.odoo, &base, &[], false, &mut no_events())
        .await
        .unwrap_err();
    assert!(matches!(err, TestDbError::Build(_)), "{err:?}");
    assert!(databases(&pg).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_copy_holds_the_base_and_its_filestore_and_is_dropped() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[]).await;
    let deps = vec!["web".to_owned()];
    let base = base_database("shop", "19.0", &deps);
    s.dbs
        .ensure_base(&s.odoo, &base, &deps, false, &mut no_events())
        .await
        .unwrap();
    let base_fs = s.root.join("data/filestore").join(&base);
    std::fs::create_dir_all(base_fs.join("ab")).unwrap();
    std::fs::write(base_fs.join("ab/cafe"), "attachment").unwrap();

    let run = run_database("shop", "1764930000000-3fa2c91b");
    s.dbs
        .copy_base(&base, &run, &mut no_events())
        .await
        .unwrap();
    let installed = query(
        &pg,
        &run,
        "SELECT name FROM ir_module_module WHERE state = 'installed' ORDER BY name",
    )
    .await;
    assert_eq!(installed, ["base", "web"]);
    assert_eq!(flags(&pg, &run).await, "false,true");
    let run_fs = s.root.join("data/filestore").join(&run);
    assert_eq!(
        std::fs::read_to_string(run_fs.join("ab/cafe")).unwrap(),
        "attachment"
    );
    // A second copy to the same name is refused, the first is kept.
    let again = s.dbs.copy_base(&base, &run, &mut no_events()).await;
    assert!(
        matches!(again, Err(TestDbError::Server(SnapshotError::Exists(_)))),
        "{again:?}"
    );

    s.dbs
        .drop_test_database(&run, &mut no_events())
        .await
        .unwrap();
    assert!(!run_fs.exists());
    assert_eq!(databases(&pg).await, std::slice::from_ref(&base));
    // The template and its filestore are kept.
    assert!(base_fs.join("ab/cafe").is_file());
    // Dropping a database that is gone is fine.
    s.dbs
        .drop_test_database(&run, &mut no_events())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn other_databases_are_never_copied_into_or_dropped() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[]).await;
    pg.sql("CREATE DATABASE shop").await;
    let base = base_database("shop", "19.0", &[]);
    let run = run_database("shop", "1764930000000-3fa2c91b");
    let refused = |r: Result<_, TestDbError>, name: &str| match r {
        Err(TestDbError::NotTestDatabase(n)) => assert_eq!(n, name),
        other => panic!("{name}: {other:?}"),
    };
    refused(
        s.dbs.drop_test_database("shop", &mut no_events()).await,
        "shop",
    );
    refused(
        s.dbs.copy_base(&base, "shop", &mut no_events()).await,
        "shop",
    );
    // A copy goes from a template to a run database, never the other way.
    refused(
        s.dbs.copy_base("shop", &run, &mut no_events()).await,
        "shop",
    );
    refused(s.dbs.copy_base(&run, &run, &mut no_events()).await, &run);
    refused(
        s.dbs
            .ensure_base(&s.odoo, &run, &[], false, &mut no_events())
            .await
            .map(|_| ()),
        &run,
    );
    refused(
        s.dbs
            .ensure_base(&s.odoo, "shop", &[], true, &mut no_events())
            .await
            .map(|_| ()),
        "shop",
    );
    assert_eq!(databases(&pg).await, ["shop"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_runs_on_a_copy_and_never_touches_the_developers_database() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[("FAKE_TEST_MODE", "fail")]).await;
    pg.sql("CREATE DATABASE shop").await;
    let mut steps = Vec::new();
    let mut summary = None;
    let record = run_test_job(
        s.job(target("sale", &["web"]), false),
        std::future::pending(),
        |e| match e {
            TestEvent::Step { step } => steps.push(step),
            TestEvent::Summary { summary: s } => summary = Some(s),
            TestEvent::Output { .. } => {}
        },
    )
    .await
    .unwrap();
    assert_eq!(record.status, RunStatus::Failed, "{record:?}");
    assert_eq!(summary.map(|s| s.failed), Some(1));
    assert_eq!(
        steps,
        [
            TestStep::BuildBase,
            TestStep::CopyBase,
            TestStep::RunTests,
            TestStep::Cleanup
        ]
    );
    assert!(is_run_database(&record.database));
    let base = base_database("shop", "19.0", &["web".to_owned()]);
    // The run copy is gone; the template stays for the next run.
    assert_eq!(databases(&pg).await, [base.clone(), "shop".to_owned()]);
    assert_eq!(s.store.get(&record.id).unwrap(), record);
    assert!(s.store.run_dir(&record.id).join(RECORD_FILE).is_file());
    // odoo-bin ran on the copy only.
    let log = std::fs::read_to_string(s.store.run_dir(&record.id).join("odoo.log")).unwrap();
    assert!(log.contains(&format!("when loading database '{}'", record.database)));
    assert!(!log.contains(" shop "));

    // The next run reuses the template.
    let mut steps = Vec::new();
    let again = run_test_job(
        s.job(target("sale", &["web"]), false),
        std::future::pending(),
        |e| {
            if let TestEvent::Step { step } = e {
                steps.push(step);
            }
        },
    )
    .await
    .unwrap();
    assert_ne!(again.database, record.database);
    assert_eq!(
        steps,
        [TestStep::CopyBase, TestStep::RunTests, TestStep::Cleanup]
    );
    assert_eq!(databases(&pg).await, [base, "shop".to_owned()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_job_drops_its_copy() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[("FAKE_TEST_MODE", "hang")]).await;
    let started = Arc::new(tokio::sync::Notify::new());
    let notify = started.clone();
    let record = run_test_job(
        s.job(target("sale", &[]), false),
        async move { started.notified().await },
        |e| {
            if matches!(&e, TestEvent::Output { line } if line.contains("test_slow")) {
                notify.notify_one();
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(record.status, RunStatus::Cancelled, "{record:?}");
    let base = base_database("shop", "19.0", &[]);
    assert_eq!(databases(&pg).await, [base]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_whose_base_fails_is_recorded_as_an_error() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[("FAKE_INIT_BROKEN", "1")]).await;
    let record = run_test_job(
        s.job(target("sale", &[]), false),
        std::future::pending(),
        no_events(),
    )
    .await
    .unwrap();
    assert_eq!(record.status, RunStatus::Error);
    assert!(
        record
            .message
            .as_deref()
            .is_some_and(|m| m.contains("building the test base database failed")),
        "{record:?}"
    );
    assert!(record.finished_at.is_some());
    assert_eq!(s.store.get(&record.id).unwrap(), record);
    assert!(databases(&pg).await.is_empty());
}

#[test]
fn chrome_is_looked_up_on_the_projects_path() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("chromium");
    std::fs::write(&bin, "#!/bin/sh\n").unwrap();
    let mut perms = std::fs::metadata(&bin).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&bin, perms).unwrap();
    let mut env = EnvVars::default();
    env.0
        .insert("PATH".into(), dir.path().to_str().unwrap().to_owned());
    let mut odoo = OdooCommand {
        python: "/usr/bin/python3".into(),
        odoo_bin: "/odoo/odoo-bin".into(),
        conf: "/p/odoo.conf".into(),
        cwd: "/p".into(),
        env,
        container: None,
    };
    assert!(chrome_available(&odoo));
    odoo.env.0.insert("PATH".into(), "/nowhere".into());
    assert!(!chrome_available(&odoo));
}

#[test]
fn a_free_port_is_not_zero() {
    assert_ne!(free_http_port().unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_runs_lose_their_database_and_are_recorded() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let s = Setup::new(&pg, &[]).await;
    let deps = vec!["web".to_owned()];
    let base = base_database("shop", "19.0", &deps);
    s.dbs
        .ensure_base(&s.odoo, &base, &deps, false, &mut no_events())
        .await
        .unwrap();
    pg.sql("CREATE DATABASE shop").await;

    // A run left running by an OdHive that stopped, its copy still there.
    let t = target("sale", &["web"]);
    let left_id = "1764930000000-00000001".to_owned();
    let left = RunRecord::start(
        left_id.clone(),
        Scope::Module {
            module: "sale".into(),
        },
        &t,
        run_database("shop", &left_id),
        false,
    );
    s.store.create(&left).unwrap();
    s.dbs
        .copy_base(&base, &left.database, &mut no_events())
        .await
        .unwrap();
    // A record naming a developer database is never dropped (it is
    // marked all the same).
    let odd_id = "1764930000001-00000002".to_owned();
    let mut odd = RunRecord::start(
        odd_id.clone(),
        Scope::Module {
            module: "sale".into(),
        },
        &t,
        "shop".into(),
        false,
    );
    s.store.create(&odd).unwrap();
    // A finished run is left alone.
    let done_id = "1764930000002-00000003".to_owned();
    odd.id = done_id.clone();
    odd.database = run_database("shop", &done_id);
    odd.status = RunStatus::Passed;
    s.store.create(&odd).unwrap();

    let cleaned = s
        .dbs
        .clean_interrupted(&s.store, &mut no_events())
        .await
        .unwrap();
    assert_eq!(cleaned, [odd_id.clone(), left_id.clone()]);
    assert_eq!(databases(&pg).await, [base.clone(), "shop".to_owned()]);
    for id in [&left_id, &odd_id] {
        let r = s.store.get(id).unwrap();
        assert_eq!(r.status, RunStatus::Error);
        assert_eq!(r.message.as_deref(), Some(crate::testrun::INTERRUPTED));
    }
    assert_eq!(s.store.get(&done_id).unwrap().status, RunStatus::Passed);
    // Nothing left to clean.
    assert!(
        s.dbs
            .clean_interrupted(&s.store, &mut no_events())
            .await
            .unwrap()
            .is_empty()
    );
}
