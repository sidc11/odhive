//! Watch mode (task 19.5): after a Smart Reload of a module, its tests run
//! on a test database of its own that is kept between runs, so each run
//! only updates the module (`-u`) instead of copying the template and
//! installing it again.
//!
//! - **Opt-in** per project (`[tests] watch = true`); off by default.
//! - **Its own database:** [`watch_database`] has the shape of a run
//!   database ([`super::is_run_database`]), so [`super::odoo_args`] accepts
//!   it and nothing else; the developer's databases are never used. It is
//!   keyed by the project, the template it was copied from and the module,
//!   so a changed dependency set gives a new one (the old one is dropped).
//! - **First run** of a module (or after a run that did not finish): the
//!   template is built when needed, copied to the watch database, and the
//!   module is installed there with its tests (`-i`). **Later runs** update
//!   it (`-u`) with its tests.
//! - **Kept** after a run whose tests finished (passed or failed); dropped
//!   after one that did not (crash, timeout, cancel), so the next run
//!   starts clean. At most [`MAX_WATCH_DATABASES`] are kept per project;
//!   the least recently used goes first.
//! - **Known databases** are listed in `test-runs/watch.json`
//!   ([`WATCH_FILE`]); turning watch mode off drops them all
//!   ([`drop_watch_databases`]). An entry whose name is not a run database
//!   is ignored and never dropped.

use std::future::Future;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::databases::{TestDatabases, TestJob, TestStep, bounded};
use super::job::{RunRecord, RunStatus, StoreError, TestEvent, new_run_id, now_ms};
use super::{Install, RUN_PREFIX, RUNS_DIR, base_database, hash_hex, is_run_database};
use crate::db::is_module_name;
use crate::fsutil;

/// File listing a project's watch databases, inside its `test-runs/`.
pub const WATCH_FILE: &str = "watch.json";

/// Watch databases kept per project; the least recently used beyond this
/// are dropped.
pub const MAX_WATCH_DATABASES: usize = 8;

/// Largest [`WATCH_FILE`] read back.
const MAX_WATCH_FILE_BYTES: u64 = 256 * 1024;

/// The watch database of `module` of `project`, copied from template
/// `base` ([`base_database`]).
#[must_use]
pub fn watch_database(project: &str, base: &str, module: &str) -> String {
    format!(
        "{RUN_PREFIX}{}",
        hash_hex(&["watch", project, base, module])
    )
}

/// One kept watch database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct WatchDatabase {
    /// The module it tests.
    pub module: String,
    /// The database ([`watch_database`]).
    pub database: String,
    /// The module is installed there: the next run updates it (`-u`).
    /// `false` while a run goes or after one that did not finish.
    pub ready: bool,
    /// Last run on it, milliseconds since the Unix epoch.
    pub used_at: u64,
}

/// The project's watch databases ([`WATCH_FILE`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchState {
    /// Kept databases.
    #[serde(default)]
    pub databases: Vec<WatchDatabase>,
}

impl WatchState {
    fn get_mut(&mut self, database: &str) -> Option<&mut WatchDatabase> {
        self.databases.iter_mut().find(|d| d.database == database)
    }

    fn remove(&mut self, database: &str) {
        self.databases.retain(|d| d.database != database);
    }
}

/// Where a project's [`WatchState`] is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchStore {
    path: PathBuf,
}

impl WatchStore {
    /// The store of the project in `project_dir`.
    #[must_use]
    pub fn new(project_dir: &Path) -> Self {
        Self {
            path: project_dir.join(RUNS_DIR).join(WATCH_FILE),
        }
    }

    /// The kept databases; none when the file is missing. Entries that are
    /// not a module and a run database are left out (never dropped).
    ///
    /// # Errors
    /// [`StoreError`] when the file can't be read or parsed.
    pub fn load(&self) -> Result<WatchState, StoreError> {
        let Some(text) =
            fsutil::read_private(&self.path, MAX_WATCH_FILE_BYTES).map_err(|e| StoreError::Io {
                action: "cannot read",
                path: e.path,
                source: e.source,
            })?
        else {
            return Ok(WatchState::default());
        };
        let mut state: WatchState =
            serde_json::from_str(&text).map_err(|e| StoreError::Record {
                path: self.path.clone(),
                message: e.to_string(),
            })?;
        state
            .databases
            .retain(|d| is_module_name(&d.module) && is_run_database(&d.database));
        Ok(state)
    }

    /// Writes `state`.
    ///
    /// # Errors
    /// [`StoreError`].
    pub fn save(&self, state: &WatchState) -> Result<(), StoreError> {
        let text = serde_json::to_vec_pretty(state).map_err(|e| StoreError::Record {
            path: self.path.clone(),
            message: e.to_string(),
        })?;
        fsutil::write_private_atomic(&self.path, &text).map_err(|e| StoreError::Io {
            action: "cannot write",
            path: e.path,
            source: e.source,
        })
    }
}

/// Drops test database `name`, reporting a failure as output. Whether it
/// is gone.
async fn drop_reported(
    databases: &TestDatabases,
    name: &str,
    on_event: &mut impl FnMut(TestEvent),
) -> bool {
    match databases.drop_test_database(name, on_event).await {
        Ok(()) => true,
        Err(why) => {
            tracing::warn!(db = %name, "could not drop the watch database: {why}");
            on_event(TestEvent::Output {
                line: format!("could not drop test database {name}: {why}"),
            });
            false
        }
    }
}

/// Runs the tests of `job`'s one module in watch mode (see the module
/// docs) and records the run (with [`RunRecord::watch`] set). `job`'s
/// target must hold exactly one module. The final record is returned.
///
/// # Errors
/// [`StoreError`] when the run or the watch state can't be recorded.
pub async fn run_watch_job(
    job: TestJob<'_>,
    watch: &WatchStore,
    cancel: impl Future<Output = ()>,
    mut on_event: impl FnMut(TestEvent),
) -> Result<RunRecord, StoreError> {
    let module = match job.target.modules.as_slice() {
        [m] => m.clone(),
        _ => {
            return Err(StoreError::Record {
                path: watch.path.clone(),
                message: "a watch run tests exactly one module".into(),
            });
        }
    };
    // A container's own limit must not end a step before the run's does.
    let odoo = job.odoo.outlasting(job.timeout);
    let job = TestJob {
        odoo: odoo.as_ref(),
        ..job
    };
    let base = base_database(job.project, job.odoo_version, &job.target.dependencies);
    let database = watch_database(job.project, &base, &module);
    let mut record = RunRecord::start(
        new_run_id()?,
        job.scope.clone(),
        &job.target,
        database.clone(),
        job.chrome,
    );
    record.watch = true;
    job.store.create(&record)?;
    tokio::pin!(cancel);

    // Not ready while this run goes: a crash means a clean start next time.
    let mut state = watch.load()?;
    let was_ready = state.get_mut(&database).is_some_and(|d| d.ready);
    state.remove(&database);
    state.databases.push(WatchDatabase {
        module: module.clone(),
        database: database.clone(),
        ready: false,
        used_at: now_ms(),
    });
    // The module's databases of other templates, then the least recently
    // used beyond the limit.
    let mut stale: Vec<String> = state
        .databases
        .iter()
        .filter(|d| d.module == module && d.database != database)
        .map(|d| d.database.clone())
        .collect();
    let mut others: Vec<&WatchDatabase> = state
        .databases
        .iter()
        .filter(|d| d.database != database && !stale.contains(&d.database))
        .collect();
    others.sort_by_key(|d| d.used_at);
    let over = (others.len() + 1).saturating_sub(MAX_WATCH_DATABASES);
    stale.extend(others.iter().take(over).map(|d| d.database.clone()));
    watch.save(&state)?;
    for name in &stale {
        if drop_reported(job.databases, name, &mut on_event).await {
            state.remove(name);
        }
    }
    if !stale.is_empty() {
        watch.save(&state)?;
    }

    let prepared = async {
        if was_ready && job.databases.exists(&database).await? {
            return Ok(Install::Update);
        }
        job.databases
            .ensure_base(
                job.odoo,
                &base,
                &job.target.dependencies,
                job.fresh_base,
                &mut on_event,
            )
            .await?;
        // Left by a run that did not finish.
        if job.databases.exists(&database).await? {
            job.databases
                .drop_test_database(&database, &mut on_event)
                .await?;
        }
        on_event(TestEvent::Step {
            step: TestStep::CopyBase,
        });
        job.databases
            .copy_base(&base, &database, &mut on_event)
            .await?;
        Ok(Install::Install)
    };
    let Some(install) = bounded(&job, &mut record, prepared, &mut cancel).await? else {
        forget(job.databases, watch, &database, &mut on_event).await?;
        return Ok(record);
    };

    on_event(TestEvent::Step {
        step: TestStep::RunTests,
    });
    let ran = super::run_odoo_tests(
        job.odoo,
        job.store,
        record,
        install,
        job.http_port,
        job.timeout,
        cancel,
        &mut on_event,
    )
    .await;
    match &ran {
        Ok(r) if matches!(r.status, RunStatus::Passed | RunStatus::Failed) => {
            let mut state = watch.load()?;
            if let Some(d) = state.get_mut(&database) {
                d.ready = true;
                d.used_at = now_ms();
            }
            watch.save(&state)?;
        }
        _ => {
            on_event(TestEvent::Step {
                step: TestStep::Cleanup,
            });
            forget(job.databases, watch, &database, &mut on_event).await?;
        }
    }
    ran
}

/// Drops watch database `database` and takes it out of the state; when the
/// drop fails it stays listed (not ready), to drop later.
async fn forget(
    databases: &TestDatabases,
    watch: &WatchStore,
    database: &str,
    on_event: &mut impl FnMut(TestEvent),
) -> Result<(), StoreError> {
    if drop_reported(databases, database, on_event).await {
        let mut state = watch.load()?;
        state.remove(database);
        watch.save(&state)?;
    }
    Ok(())
}

/// Drops every watch database of the project (watch mode was turned off).
/// Those that can't be dropped stay listed, to try again next time. The
/// databases dropped.
///
/// # Errors
/// [`StoreError`] when the watch state can't be read or written.
pub async fn drop_watch_databases(
    databases: &TestDatabases,
    watch: &WatchStore,
    mut on_event: impl FnMut(TestEvent),
) -> Result<Vec<String>, StoreError> {
    let mut state = watch.load()?;
    let mut dropped = Vec::new();
    for name in state
        .databases
        .iter()
        .map(|d| d.database.clone())
        .collect::<Vec<_>>()
    {
        if drop_reported(databases, &name, &mut on_event).await {
            state.remove(&name);
            dropped.push(name);
        }
    }
    if !dropped.is_empty() {
        watch.save(&state)?;
    }
    Ok(dropped)
}

#[cfg(test)]
mod tests;
