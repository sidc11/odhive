//! Test watch mode (M19, task 19.5): after a Smart Reload of a project's
//! module, its tests run on a test database of its own
//! ([`testrun::run_watch_job`]); never on an instance's database.
//!
//! Opt-in per project (`[tests] watch`, `/projects/{name}/test-watch`).
//! [`spawn`] listens to the instances' Smart Reload notices for the whole
//! service; each reload of a project with watch mode on starts one
//! `test_run` job that runs the changed modules' tests one after another.
//! A reload that comes while a test run of the project goes is skipped (one
//! run per project); the next reload runs them.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use odhive_core::manager::{InstanceEvent, ManagerEvent, Notice};
use odhive_core::modules::deps::DependencyGraph;
use odhive_core::testrun::{
    self, RunStatus, RunStore, Scope, TestDatabases, TestEvent, WatchDatabase, WatchStore,
};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use utoipa::ToSchema;

use super::databases::project_snapshots;
use super::error::{ApiError, ApiResult, ErrorBody};
use super::test_runs::{RunSetup, running};
use super::{Body, Params, Service};
use crate::jobs::{Job, JobKind, JobResult, JobStep};

/// Most modules tested after one reload; the others wait for the next.
pub const MAX_WATCH_MODULES: usize = 8;

/// Longest a watch run (its database preparation and its tests) may take.
pub const WATCH_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Turns watch mode on or off.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TestWatchSettings {
    /// Run a module's tests after each Smart Reload of it.
    pub enabled: bool,
}

/// Watch mode of a project.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TestWatchInfo {
    /// Whether it is on.
    pub enabled: bool,
    /// The test databases it keeps, one per tested module (at most
    /// [`testrun::MAX_WATCH_DATABASES`]).
    pub databases: Vec<WatchDatabase>,
}

async fn kept(dir: &std::path::Path) -> ApiResult<Vec<WatchDatabase>> {
    let store = WatchStore::new(dir);
    let state = tokio::task::spawn_blocking(move || store.load())
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(state.databases)
}

/// Whether watch mode is on, and the test databases it keeps.
#[utoipa::path(operation_id = "get_test_watch", get, path = "/projects/{name}/test-watch", tag = "tests",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = TestWatchInfo),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn get(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<TestWatchInfo>> {
    let (_, project) = svc.project(&name)?;
    Ok(Json(TestWatchInfo {
        enabled: project.config.tests.watch,
        databases: kept(project.dir()).await?,
    }))
}

/// Turns watch mode on or off (`[tests] watch` in the project's
/// `odhive.toml`). On: after each Smart Reload of a module of the project,
/// that module's tests run on a test database of its own, kept between
/// runs and updated (`-u`) each time; never on an instance's database. The
/// runs are `test_run` jobs and show in `/test-runs` (`watch: true`). Off:
/// the databases it kept are dropped (those that can't be dropped now, e.g.
/// PostgreSQL is down, stay listed and are dropped next time). Refused
/// while a test run of the project goes (`409 job_running`).
#[utoipa::path(operation_id = "put_test_watch", put, path = "/projects/{name}/test-watch", tag = "tests",
    request_body = TestWatchSettings,
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Saved", body = TestWatchInfo),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "A setup or a test run of the project goes", body = ErrorBody),
    ))]
pub(super) async fn put(
    State(svc): State<Service>,
    Params(name): Params<String>,
    Body(req): Body<TestWatchSettings>,
) -> ApiResult<Json<TestWatchInfo>> {
    let (_, _) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    if running(&svc, &name) {
        return Err(ApiError::conflict(
            "job_running",
            format!("a test run of project {name} goes; try again when it ended"),
        ));
    }
    let enabled = req.enabled;
    svc.edit_project(&name, move |c| {
        c.tests.watch = enabled;
        Ok(())
    })
    .await?;
    let (cfg, project) = svc.project(&name)?;
    let dir = project.dir();
    if !enabled && !kept(dir).await?.is_empty() {
        let config = &project.config;
        match project_snapshots(&svc, &cfg, true, config, dir, svc.env_options().timeout).await {
            Ok(server) => {
                let databases = TestDatabases { server };
                testrun::drop_watch_databases(&databases, &WatchStore::new(dir), |_| {}).await?;
            }
            Err(e) => {
                tracing::warn!(project = %name, "watch databases not dropped: {}", e.message);
            }
        }
    }
    Ok(Json(TestWatchInfo {
        enabled,
        databases: kept(dir).await?,
    }))
}

/// Starts watch mode for the whole service: each Smart Reload notice of an
/// instance whose project has watch mode on starts a run of the changed
/// modules' tests ([`on_reload`]). Ends with the service.
pub(crate) fn spawn(svc: Service) -> JoinHandle<()> {
    let mut events = svc.manager().subscribe();
    let mut shutdown = svc.shutdown_signal();
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                e = events.next_event() => e,
                _ = shutdown.wait_for(|down| *down) => None,
            };
            let Some(ManagerEvent { owner, event }) = event else {
                return;
            };
            let InstanceEvent::Manager(Notice::Reload {
                action, modules, ..
            }) = event
            else {
                continue;
            };
            if !action.restarts() || modules.is_empty() {
                continue;
            }
            let svc = svc.clone();
            tokio::spawn(async move {
                if let Err(e) = on_reload(&svc, &owner.project, &modules).await {
                    tracing::warn!(project = %owner.project, "watch mode: tests not run: {}", e.message);
                }
            });
        }
    })
}

/// After a Smart Reload of `modules` of project `name`: when its watch
/// mode is on and no test run of it goes, starts a `test_run` job running
/// each module's tests on its watch database. Modules that are not in the
/// project's addons path or can't be installed are left out. The job, if
/// one was started.
///
/// # Errors
/// [`ApiError`] when the project can't be read or the run can't be set up
/// (no venv, PostgreSQL down, …).
pub(crate) async fn on_reload(
    svc: &Service,
    name: &str,
    modules: &[String],
) -> ApiResult<Option<Job>> {
    let (cfg, project) = svc.project(name)?;
    if !project.config.tests.watch || modules.is_empty() {
        return Ok(None);
    }
    let kind = JobKind::TestRun {
        project: name.to_owned(),
    };
    if svc.ensure_not_setting_up(name).is_err() || svc.jobs().running(&kind).is_some() {
        tracing::info!(project = %name, "watch mode: a run or a setup goes; tests not run for this reload");
        return Ok(None);
    }
    let index = svc.module_scan(name).await?;
    let wanted: Vec<String> = modules.iter().take(MAX_WATCH_MODULES).cloned().collect();
    let targets = tokio::task::spawn_blocking(move || {
        let graph = DependencyGraph::new(&index);
        wanted
            .into_iter()
            .filter_map(|module| {
                let scope = Scope::Module { module };
                match scope.resolve(&graph) {
                    Ok(target) => Some((scope, target)),
                    Err(e) => {
                        tracing::debug!("watch mode: not tested: {e}");
                        None
                    }
                }
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| ApiError::internal(format!("test scope: {e}")))?;
    if targets.is_empty() {
        return Ok(None);
    }
    let setup = RunSetup::new(svc, &cfg, &project).await?;
    let dir = project.dir();
    let (store, watch) = (RunStore::new(dir), WatchStore::new(dir));
    let project_name = name.to_owned();
    let job = svc.jobs().spawn_graceful(kind, move |report, cancel| {
        Box::pin(async move {
            let mut on_event = |e: TestEvent| report.step(JobStep::TestRun(e));
            if let Err(e) = setup
                .databases
                .clean_interrupted(&store, &mut on_event)
                .await
            {
                return Some(Err(e.into()));
            }
            let cancel = cancel.cancelled();
            tokio::pin!(cancel);
            let mut runs = Vec::new();
            for (scope, target) in targets {
                let job = setup.job(&store, &project_name, scope, target, false, WATCH_TIMEOUT);
                match testrun::run_watch_job(job, &watch, &mut cancel, &mut on_event).await {
                    Ok(run) if run.status == RunStatus::Cancelled => return None,
                    Ok(run) => runs.push(run),
                    Err(e) => return Some(Err(e.into())),
                }
            }
            Some(Ok(JobResult::TestWatch { runs }))
        })
    })?;
    Ok(Some(job))
}
