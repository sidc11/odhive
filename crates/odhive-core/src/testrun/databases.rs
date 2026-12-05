//! The databases of a test run (task 19.2): the template that holds the
//! tested modules' dependencies ([`super::base_database`]), the per-run copy
//! made from it with `createdb --template` ([`super::run_database`]), and
//! the whole job ([`run_test_job`]): template, copy, `odoo-bin`, drop.
//!
//! Every function here refuses a name that is not a test database
//! ([`super::is_test_database`]), so it can never copy into, change or drop
//! one of the developer's databases.

use std::future::Future;
use std::net::{Ipv4Addr, TcpListener};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::job::{RunRecord, RunStatus, RunStore, StoreError, Target, TestEvent, new_run_id};
use super::{
    BASE_PREFIX, Install, Scope, base_database, find_chrome, is_run_database, is_test_database,
    run_database,
};
use crate::db::{
    ConnInfo, CreateError, CreateEvent, MARK_SCRIPT, NewDatabase, OdooCommand, SnapshotError,
    SnapshotEvent, SnapshotStep, Snapshots, copy_tree_blocking, create, db_exists, remove_path,
};

/// Odoo's tests log in as `admin` with password `admin` (`HttpCase`,
/// tours); the run's server listens on `127.0.0.1` only.
const TEST_ADMIN: &str = "admin";

/// A step of [`run_test_job`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestStep {
    /// Building the template database (its dependencies, with demo data).
    BuildBase,
    /// Copying the template to the run database.
    CopyBase,
    /// Running `odoo-bin` with the tests.
    RunTests,
    /// Dropping the run database.
    Cleanup,
}

/// A test database operation failed.
#[derive(Debug, Error)]
pub enum TestDbError {
    /// The name is not a test database of the asked kind.
    #[error("{0:?} is not an OdHive test database")]
    NotTestDatabase(String),
    /// Building the template database failed (it was removed again).
    #[error("building the test base database failed: {0}")]
    Build(#[from] CreateError),
    /// Copying, marking or dropping failed.
    #[error(transparent)]
    Server(#[from] SnapshotError),
}

/// Where a project's test databases live: its PostgreSQL server, the tools
/// that copy and drop databases there (this machine's or the PostgreSQL
/// container's) and its filestore. The same handle snapshots use; its
/// backups folder is not used.
#[derive(Debug, Clone)]
pub struct TestDatabases {
    /// The project's server, tools and `data/filestore`.
    pub server: Snapshots,
}

/// How a template database stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseState {
    /// No such database.
    Missing,
    /// Built and marked a template: ready to copy.
    Ready,
    /// There but not marked (a build that did not finish): rebuilt.
    Unfinished,
}

impl TestDatabases {
    fn filestore(&self, name: &str) -> std::path::PathBuf {
        self.server.filestore_root.join(name)
    }

    /// How template `base` stands.
    ///
    /// # Errors
    /// [`TestDbError`] when `base` is not a template name or the server
    /// can't be used.
    pub async fn base_state(&self, base: &str) -> Result<BaseState, TestDbError> {
        check_base(base)?;
        let conn = self.server.connect().await?;
        let row = conn
            .client
            .query_opt(
                "SELECT datistemplate FROM pg_catalog.pg_database WHERE datname = $1",
                &[&base],
            )
            .await
            .map_err(|e| SnapshotError::Server(crate::db::pg_message(&e)))?;
        Ok(match row.map(|r| r.try_get::<_, bool>(0)) {
            None => BaseState::Missing,
            Some(Ok(true)) => BaseState::Ready,
            Some(_) => BaseState::Unfinished,
        })
    }

    /// Whether test database `name` exists.
    ///
    /// # Errors
    /// [`TestDbError`] when `name` is not a test database or the server
    /// can't be used.
    pub async fn exists(&self, name: &str) -> Result<bool, TestDbError> {
        if !is_test_database(name) {
            return Err(TestDbError::NotTestDatabase(name.to_owned()));
        }
        let conn = self.server.connect().await?;
        Ok(db_exists(&conn.client, name).await?)
    }

    /// Makes sure template `base` holds `dependencies` (with demo data):
    /// kept as it is when ready and `fresh` is false, otherwise (re)built
    /// with `odoo-bin` and marked a template nobody may connect to. Whether
    /// it was built.
    ///
    /// A failed or cancelled build leaves no database behind.
    ///
    /// # Errors
    /// [`TestDbError`].
    pub async fn ensure_base(
        &self,
        odoo: &OdooCommand,
        base: &str,
        dependencies: &[String],
        fresh: bool,
        on_event: &mut impl FnMut(TestEvent),
    ) -> Result<bool, TestDbError> {
        let state = self.base_state(base).await?;
        if state == BaseState::Ready && !fresh {
            return Ok(false);
        }
        on_event(TestEvent::Step {
            step: TestStep::BuildBase,
        });
        if state != BaseState::Missing {
            self.drop_test_database(base, on_event).await?;
        }
        let mut new = NewDatabase::new(base);
        new.demo = true;
        new.login = TEST_ADMIN.into();
        new.password = TEST_ADMIN.into();
        new.modules = dependencies.to_vec();
        create(
            &self.server.target,
            odoo,
            &new,
            self.server.timeout,
            |e| match e {
                CreateEvent::Output { line } => on_event(TestEvent::Output { line }),
                CreateEvent::Step { .. } | CreateEvent::Module { .. } => {}
            },
        )
        .await?;
        // Unmarked, a later run sees it as unfinished and builds it again.
        let conn = self.server.connect().await?;
        let info = ConnInfo::of(&conn);
        let marked = self
            .server
            .psql(
                &info,
                SnapshotStep::Copy,
                MARK_SCRIPT,
                &[("name", base)],
                &mut forward(on_event),
            )
            .await;
        if let Err(e) = marked {
            if let Err(why) = self.drop_test_database(base, on_event).await {
                tracing::warn!(db = %base, "could not remove the unfinished test base: {why}");
            }
            return Err(e.into());
        }
        Ok(true)
    }

    /// Copies template `base` to run database `run` (`createdb --template`)
    /// with the template's filestore. A failed or cancelled copy is
    /// removed again.
    ///
    /// # Errors
    /// [`TestDbError`]; [`SnapshotError::Exists`] when `run` exists.
    pub async fn copy_base(
        &self,
        base: &str,
        run: &str,
        on_event: &mut impl FnMut(TestEvent),
    ) -> Result<(), TestDbError> {
        check_base(base)?;
        if !is_run_database(run) {
            return Err(TestDbError::NotTestDatabase(run.to_owned()));
        }
        let conn = self.server.connect().await?;
        if db_exists(&conn.client, run).await? {
            return Err(SnapshotError::Exists(run.to_owned()).into());
        }
        let info = ConnInfo::of(&conn);
        let mut guard = DropOnCancel(Some((self.clone(), run.to_owned())));
        let outcome = async {
            self.server
                .clone_db(&info, &conn.client, base, run, &mut forward(on_event))
                .await?;
            let source = self.filestore(base);
            if source.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                let stats = copy_tree_blocking(source, self.filestore(run)).await?;
                on_event(TestEvent::Output {
                    line: stats.summary(),
                });
            }
            Ok::<_, SnapshotError>(())
        }
        .await;
        guard.0 = None;
        if let Err(e) = outcome {
            if let Err(why) = self.drop_test_database(run, on_event).await {
                tracing::warn!(db = %run, "could not remove the half-made test database: {why}");
            }
            return Err(e.into());
        }
        Ok(())
    }

    /// Drops test database `name` (a template or not) when it exists, and
    /// its filestore.
    ///
    /// # Errors
    /// [`TestDbError::NotTestDatabase`] for any other name; a server or
    /// file error.
    pub async fn drop_test_database(
        &self,
        name: &str,
        on_event: &mut impl FnMut(TestEvent),
    ) -> Result<(), TestDbError> {
        if !is_test_database(name) {
            return Err(TestDbError::NotTestDatabase(name.to_owned()));
        }
        let conn = self.server.connect().await?;
        let info = ConnInfo::of(&conn);
        self.server
            .drop_db(&info, &conn.client, name, &mut forward(on_event))
            .await?;
        let fs = self.filestore(name);
        remove_path(&fs).map_err(|source| SnapshotError::Io {
            action: "cannot remove",
            path: fs,
            source,
        })?;
        Ok(())
    }

    /// Runs of `store` left [`RunStatus::Running`] by an OdHive that
    /// stopped during them: each run database is dropped, then the run is
    /// recorded as interrupted ([`RunRecord::mark_interrupted`]). A run
    /// whose database can't be dropped stays as it is, to try again next
    /// time. Call it only while none of the project's runs goes (one run
    /// per project at a time). The ids recorded as interrupted.
    ///
    /// # Errors
    /// [`StoreError`] when the store can't be read or a record written.
    pub async fn clean_interrupted(
        &self,
        store: &RunStore,
        on_event: &mut impl FnMut(TestEvent),
    ) -> Result<Vec<String>, StoreError> {
        let mut cleaned = Vec::new();
        for mut record in store.list()? {
            if record.status != RunStatus::Running {
                continue;
            }
            // A record holding another name never gets it dropped.
            let dropped = if is_run_database(&record.database) {
                self.drop_test_database(&record.database, on_event).await
            } else {
                Ok(())
            };
            if let Err(why) = dropped {
                tracing::warn!(db = %record.database, "could not drop the interrupted run's database: {why}");
                on_event(TestEvent::Output {
                    line: format!(
                        "could not drop test database {} of interrupted run {}: {why}",
                        record.database, record.id
                    ),
                });
                continue;
            }
            record.mark_interrupted();
            store.save(&record)?;
            cleaned.push(record.id);
        }
        Ok(cleaned)
    }
}

fn check_base(name: &str) -> Result<(), TestDbError> {
    if is_test_database(name) && name.starts_with(BASE_PREFIX) {
        Ok(())
    } else {
        Err(TestDbError::NotTestDatabase(name.to_owned()))
    }
}

/// Tool output of a copy or drop as test events.
fn forward(on_event: &mut impl FnMut(TestEvent)) -> impl FnMut(SnapshotEvent) + '_ {
    |e| {
        if let SnapshotEvent::Output { line } = e {
            on_event(TestEvent::Output { line });
        }
    }
}

/// Drops a half-made run database in a background task when dropped armed
/// (the job was cancelled during the copy).
struct DropOnCancel(Option<(TestDatabases, String)>);

impl Drop for DropOnCancel {
    fn drop(&mut self) {
        let Some((dbs, name)) = self.0.take() else {
            return;
        };
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(db = %name, "cancelled work left the test database behind");
            return;
        };
        rt.spawn(async move {
            if let Err(why) = dbs.drop_test_database(&name, &mut |_| {}).await {
                tracing::warn!(db = %name, "could not remove the cancelled test database: {why}");
            }
        });
    }
}

/// A free TCP port on `127.0.0.1` for the run's `HttpCase` server.
///
/// # Errors
/// When no port can be bound.
pub fn free_http_port() -> std::io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    Ok(listener.local_addr()?.port())
}

/// Whether browser tests can run for `odoo`: never in a container (no
/// Chrome in the image), otherwise when Chrome or Chromium is on `PATH`
/// (the project's `[env]` `PATH` first, as `odoo-bin` sees it).
#[must_use]
pub fn chrome_available(odoo: &OdooCommand) -> bool {
    if odoo.container.is_some() {
        return false;
    }
    let path = odoo
        .env
        .0
        .get("PATH")
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    find_chrome(&path).is_some()
}

/// One test run of a project, as the server job (and later the CLI) asks
/// for it.
#[derive(Debug, Clone)]
pub struct TestJob<'a> {
    /// The project's `odoo-bin` (native or in its tool container).
    pub odoo: &'a OdooCommand,
    /// The project's server and filestore.
    pub databases: &'a TestDatabases,
    /// The project's runs.
    pub store: &'a RunStore,
    /// Project name (part of the database names).
    pub project: &'a str,
    /// Odoo version (part of the template name).
    pub odoo_version: &'a str,
    /// What was asked.
    pub scope: Scope,
    /// What it resolved to ([`Scope::resolve`]).
    pub target: Target,
    /// Rebuild the template even when it is ready.
    pub fresh_base: bool,
    /// Whether Chrome was found ([`chrome_available`]).
    pub chrome: bool,
    /// Port of the run's server ([`free_http_port`]).
    pub http_port: u16,
    /// Longest the template build and the `odoo-bin` run may each take.
    pub timeout: Duration,
}

/// Runs `job` (see the module docs): records a new run, builds the
/// template when needed, copies it to the run database, runs the tests
/// there ([`super::run_odoo_tests`]) and drops the run database, whatever
/// happened. `cancel` stops it at any step. The final record is returned
/// (its status says how the run went).
///
/// # Errors
/// [`StoreError`] when the run can't be recorded.
pub async fn run_test_job(
    job: TestJob<'_>,
    cancel: impl Future<Output = ()>,
    mut on_event: impl FnMut(TestEvent),
) -> Result<RunRecord, StoreError> {
    // A container's own limit must not end a step before the run's does.
    let odoo = job.odoo.outlasting(job.timeout);
    let job = TestJob {
        odoo: odoo.as_ref(),
        ..job
    };
    let id = new_run_id()?;
    let database = run_database(job.project, &id);
    let base = base_database(job.project, job.odoo_version, &job.target.dependencies);
    let mut record = RunRecord::start(
        id,
        job.scope.clone(),
        &job.target,
        database.clone(),
        job.chrome,
    );
    job.store.create(&record)?;
    tokio::pin!(cancel);

    // Template, then the copy; each bounded by the timeout and the cancel.
    let prepared = async {
        job.databases
            .ensure_base(
                job.odoo,
                &base,
                &job.target.dependencies,
                job.fresh_base,
                &mut on_event,
            )
            .await?;
        on_event(TestEvent::Step {
            step: TestStep::CopyBase,
        });
        job.databases
            .copy_base(&base, &database, &mut on_event)
            .await
    };
    if bounded(&job, &mut record, prepared, &mut cancel)
        .await?
        .is_none()
    {
        return Ok(record);
    }

    on_event(TestEvent::Step {
        step: TestStep::RunTests,
    });
    let ran = super::run_odoo_tests(
        job.odoo,
        job.store,
        record,
        Install::Install,
        job.http_port,
        job.timeout,
        cancel,
        &mut on_event,
    )
    .await;

    on_event(TestEvent::Step {
        step: TestStep::Cleanup,
    });
    if let Err(why) = job
        .databases
        .drop_test_database(&database, &mut on_event)
        .await
    {
        tracing::warn!(db = %database, "could not drop the test database: {why}");
        on_event(TestEvent::Output {
            line: format!("could not drop test database {database}: {why}"),
        });
    }
    ran
}

/// Runs `work` (preparing a test database) bounded by `job`'s timeout and
/// `cancel`. When it times out, is cancelled or fails, `record` is
/// finished with how and saved, and `None` is returned.
pub(super) async fn bounded<T, C: Future<Output = ()>>(
    job: &TestJob<'_>,
    record: &mut RunRecord,
    work: impl Future<Output = Result<T, TestDbError>>,
    cancel: &mut std::pin::Pin<&mut C>,
) -> Result<Option<T>, StoreError> {
    let done = tokio::select! {
        done = tokio::time::timeout(job.timeout, work) => Some(done),
        () = cancel.as_mut() => None,
    };
    let (status, message) = match done {
        Some(Ok(Ok(value))) => return Ok(Some(value)),
        None => (RunStatus::Cancelled, "cancelled".to_owned()),
        Some(Err(_)) => (
            RunStatus::TimedOut,
            format!(
                "preparing the test database took more than {} s",
                job.timeout.as_secs()
            ),
        ),
        Some(Ok(Err(e))) => (RunStatus::Error, e.to_string()),
    };
    record.status = status;
    record.message = Some(message);
    record.finished_at = Some(super::job::now_ms());
    job.store.save(record)?;
    Ok(None)
}

#[cfg(test)]
pub(super) mod tests;
