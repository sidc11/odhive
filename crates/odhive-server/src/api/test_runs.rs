//! `/projects/{name}/test-runs`: running a project's Odoo tests on a
//! throwaway database (M19) and the runs kept in its `test-runs/` folder.
//!
//! A run is a job ([`JobKind::TestRun`], one at a time per project): the
//! template database with the tested modules' dependencies is built when
//! needed, copied to a run database, `odoo-bin` runs the tests there, and
//! the copy is dropped. A cancel lets the job drop its copy before it ends.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use odhive_core::config::GlobalConfig;
use odhive_core::db::OdooCommand;
use odhive_core::feature::manage::FeatureStore;
use odhive_core::feature::repo::Git;
use odhive_core::feature::switch::changed_on_feature;
use odhive_core::launch::LoadedProject;
use odhive_core::modules::deps::DependencyGraph;
use odhive_core::testrun::{
    self, DEFAULT_TIMEOUT, RunRecord, RunStatus, RunStore, Scope, Target, TestDatabases, TestEvent,
    TestJob, TestResults,
};
use serde::Deserialize;
use tokio::io::AsyncReadExt as _;
use utoipa::ToSchema;

use super::Params;
use super::databases::{host_python, odoo_command, project_snapshots};
use super::error::{ApiError, ApiResult, ErrorBody};
use super::features::GIT;
use super::{Body, Service};
use crate::jobs::{Job, JobKind, JobResult, JobStep};

/// Longest timeout a run may ask for (24 h).
pub const MAX_TIMEOUT_SECS: u64 = 24 * 60 * 60;

/// Starts a test run.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StartTestRun {
    /// What to test: one module, several, a tag spec naming its modules,
    /// the tests that failed in an earlier run (`{"kind": "failed"}`, or
    /// with `"run"` set to that run's id), or the modules changed on the
    /// feature checked out (`{"kind": "changed"}`).
    pub scope: Scope,
    /// Build the template database again even when one with the same
    /// dependencies is ready (after a dependency's code changed).
    #[serde(default)]
    pub fresh_base: bool,
    /// Longest the template build and the tests may each take, in seconds
    /// (1 to 86400; default 3600). The run is stopped after it.
    pub timeout_secs: Option<u64>,
}

/// Starts running the project's Odoo tests: `scope` names the modules (all
/// in the project's addons path, installable, with their dependencies) and
/// which of their tests run. Scope `failed` re-runs only the tests that
/// failed, raised an error or did not finish in the newest run with
/// results (or the run named by `run`), as a tag spec of those tests
/// (`/module:Class.method`; a failing class set-up re-runs its class, a
/// module set-up its module); the record keeps the run it re-ran
/// (`409 no_test_run` without an earlier run, `409 nothing_failed` when
/// nothing failed there). Scope `changed` tests the modules changed on the
/// feature checked out since it left its base branch (working tree against
/// `merge-base <base> <branch>`, plus untracked files); the record keeps
/// the feature (`409 feature_not_current` when none, or another, is
/// checked out, `409 off_branch` when a repository is on another branch,
/// `409 nothing_changed` when no module changed). The run never uses one of the project's
/// databases: it builds (or reuses) a template database with the
/// dependencies, copies it to a run database, installs the tested modules
/// there with `--test-enable`, and drops the copy afterwards. Runs left
/// running by an OdHive that stopped are cleaned up first (their database
/// dropped, recorded as `error`). One run per project at a time
/// (`409 job_running`). Follow the job with `/jobs/{id}` or the WebSocket;
/// its result is the run record, also kept in `/test-runs`. Cancelling the
/// job stops `odoo-bin` and drops the copy.
#[utoipa::path(operation_id = "start_test_run", post, path = "/projects/{name}/test-runs", tag = "tests",
    request_body = StartTestRun,
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = ACCEPTED, description = "Run started", body = Job),
        (status = BAD_REQUEST, description = "Invalid scope, tag spec, module or timeout", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "A test run of the project goes, it is being set up or has no venv, or there is nothing to re-run", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn start(
    State(svc): State<Service>,
    Params(name): Params<String>,
    Body(req): Body<StartTestRun>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let timeout = match req.timeout_secs {
        None => DEFAULT_TIMEOUT,
        Some(s) if (1..=MAX_TIMEOUT_SECS).contains(&s) => Duration::from_secs(s),
        Some(_) => {
            return Err(ApiError::bad_request(
                "invalid_timeout",
                format!("timeout_secs must be between 1 and {MAX_TIMEOUT_SECS}"),
            ));
        }
    };
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    let kind = JobKind::TestRun {
        project: name.clone(),
    };
    if let Some(job) = svc.jobs().running(&kind) {
        return Err(ApiError::conflict(
            "job_running",
            format!("a test run of project {name} goes already (job {})", job.id),
        ));
    }
    // Tests run on the checked-out code: not while a switch changes it.
    if let Some(job) = svc.jobs().running(&JobKind::SwitchFeature {
        project: name.clone(),
    }) {
        return Err(ApiError::conflict(
            "job_running",
            format!("project {name} is switching features (job {})", job.id),
        ));
    }
    // "Changed on this feature" reads git first (refused off the feature).
    let changes = match &req.scope {
        Scope::Changed { feature } => Some(
            changed_on_feature(
                &Git::new(GIT),
                &FeatureStore::new(project.dir()),
                project.dir(),
                &project.config,
                feature.as_deref(),
            )
            .await?,
        ),
        _ => None,
    };
    let index = svc.module_scan(&name).await?;
    let store = RunStore::new(project.dir());
    let (scope, target) = {
        let (scope, store) = (req.scope, store.clone());
        tokio::task::spawn_blocking(move || {
            let graph = DependencyGraph::new(&index);
            match changes {
                Some(c) => {
                    Scope::resolve_changed(&graph, &c.feature, &c.modules).map_err(ApiError::from)
                }
                None => scope.resolve_with(&graph, &store).map_err(ApiError::from),
            }
        })
        .await
        .map_err(|e| ApiError::internal(format!("test scope: {e}")))??
    };
    let setup = RunSetup::new(&svc, &cfg, &project).await?;
    let fresh_base = req.fresh_base;
    let project_name = name;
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
            let job = setup.job(&store, &project_name, scope, target, fresh_base, timeout);
            match testrun::run_test_job(job, cancel.cancelled(), &mut on_event).await {
                Ok(run) if run.status == RunStatus::Cancelled => None,
                Ok(run) => Some(Ok(JobResult::TestRun { run })),
                Err(e) => Some(Err(e.into())),
            }
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// What every test run of a project needs, checked before its job starts:
/// the venv (host Python, or the tool container for an Odoo-in-a-container
/// project), the project's prepared `odoo-bin`, its PostgreSQL ready (a
/// stopped OdHive PostgreSQL container is started), the Chrome lookup and a
/// free port.
pub(super) struct RunSetup {
    pub odoo: OdooCommand,
    pub databases: TestDatabases,
    pub odoo_version: String,
    pub chrome: bool,
    pub http_port: u16,
}

impl RunSetup {
    pub async fn new(
        svc: &Service,
        cfg: &GlobalConfig,
        project: &LoadedProject,
    ) -> ApiResult<Self> {
        let config = &project.config;
        let dir = project.dir();
        let (community, _) = config.resolve_sources(cfg)?;
        let odoo_version = community.odoo_version.to_string();
        let python = host_python(config, dir)?;
        let prepared = svc.prepare(cfg, project, &[]).await?;
        let odoo = odoo_command(python, &community.path, prepared, dir, config.env.clone())?;
        let databases = TestDatabases {
            server: project_snapshots(svc, cfg, true, config, dir, svc.env_options().timeout)
                .await?,
        };
        let chrome = testrun::chrome_available(&odoo);
        let http_port = testrun::free_http_port()
            .map_err(|e| ApiError::internal(format!("no free port for the test server: {e}")))?;
        Ok(Self {
            odoo,
            databases,
            odoo_version,
            chrome,
            http_port,
        })
    }

    pub fn job<'a>(
        &'a self,
        store: &'a RunStore,
        project: &'a str,
        scope: Scope,
        target: Target,
        fresh_base: bool,
        timeout: Duration,
    ) -> TestJob<'a> {
        TestJob {
            odoo: &self.odoo,
            databases: &self.databases,
            store,
            project,
            odoo_version: &self.odoo_version,
            scope,
            target,
            fresh_base,
            chrome: self.chrome,
            http_port: self.http_port,
            timeout,
        }
    }
}

/// Whether a test run of project `name` goes now.
pub(super) fn running(svc: &Service, name: &str) -> bool {
    svc.jobs()
        .running(&JobKind::TestRun {
            project: name.to_owned(),
        })
        .is_some()
}

/// A run recorded as running while none goes was interrupted (OdHive
/// stopped during it): shown as such (its database is dropped before the
/// next run).
fn shown(mut run: RunRecord, going: bool) -> RunRecord {
    if !going {
        run.mark_interrupted();
    }
    run
}

/// The project's test runs, newest first (the last 20 are kept). A run
/// OdHive was stopped during is shown as `error` with why.
#[utoipa::path(operation_id = "list_test_runs", get, path = "/projects/{name}/test-runs", tag = "tests",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = Vec<RunRecord>),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn list(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<Vec<RunRecord>>> {
    let (_, project) = svc.project(&name)?;
    let going = running(&svc, &name);
    let store = RunStore::new(project.dir());
    let runs = tokio::task::spawn_blocking(move || store.list())
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(runs.into_iter().map(|r| shown(r, going)).collect()))
}

/// One test run of the project.
#[utoipa::path(operation_id = "get_test_run", get, path = "/projects/{name}/test-runs/{run}", tag = "tests",
    params(
        ("name" = String, Path, description = "Project name"),
        ("run" = String, Path, description = "Run id"),
    ),
    responses(
        (status = OK, description = "Success", body = RunRecord),
        (status = BAD_REQUEST, description = "Not a run id", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or run", body = ErrorBody),
    ))]
pub(super) async fn get(
    State(svc): State<Service>,
    Params((name, run)): Params<(String, String)>,
) -> ApiResult<Json<RunRecord>> {
    let (_, project) = svc.project(&name)?;
    let going = running(&svc, &name);
    let store = RunStore::new(project.dir());
    let record = tokio::task::spawn_blocking(move || store.get(&run))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(shown(record, going)))
}

/// The per-test results of a test run, read from Odoo's log: one per test
/// (and per failing class or module fixture) with its module, class,
/// method, status, time and failures with their tracebacks and source
/// locations. `counts` are made like Odoo's summary; when `summary` is
/// there they should match it. Written once `odoo-bin` ran (also for a run
/// that was stopped); `404 test_run_not_found` before that.
#[utoipa::path(operation_id = "get_test_run_results", get, path = "/projects/{name}/test-runs/{run}/results", tag = "tests",
    params(
        ("name" = String, Path, description = "Project name"),
        ("run" = String, Path, description = "Run id"),
    ),
    responses(
        (status = OK, description = "Success", body = TestResults),
        (status = BAD_REQUEST, description = "Not a run id", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, run or results", body = ErrorBody),
    ))]
pub(super) async fn results(
    State(svc): State<Service>,
    Params((name, run)): Params<(String, String)>,
) -> ApiResult<Json<TestResults>> {
    let (_, project) = svc.project(&name)?;
    let store = RunStore::new(project.dir());
    let results = tokio::task::spawn_blocking(move || store.results(&run))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(results))
}

/// The `odoo-bin` output of a test run (`text/plain`), as far as it went;
/// at most 64 MiB are kept per run (`log_truncated` in the run).
#[utoipa::path(operation_id = "get_test_run_log", get, path = "/projects/{name}/test-runs/{run}/log", tag = "tests",
    params(
        ("name" = String, Path, description = "Project name"),
        ("run" = String, Path, description = "Run id"),
    ),
    responses(
        (status = OK, description = "The log", content_type = "text/plain", body = String),
        (status = BAD_REQUEST, description = "Not a run id", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, run or log", body = ErrorBody),
    ))]
pub(super) async fn log(
    State(svc): State<Service>,
    Params((name, run)): Params<(String, String)>,
) -> ApiResult<Response> {
    let (_, project) = svc.project(&name)?;
    let store = RunStore::new(project.dir());
    let (file, size) = tokio::task::spawn_blocking(move || store.open_log(&run))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    // A running test keeps writing: serve what was there when opened.
    let file = tokio::fs::File::from_std(file).take(size);
    let stream = tokio_util::io::ReaderStream::new(file);
    Ok((
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_owned()),
            (header::CONTENT_LENGTH, size.to_string()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_runs_are_shown_only_when_none_goes() {
        let target = Scope::Module {
            module: "sale".into(),
        };
        let spec = testrun::TagSpec::parse("/sale").expect("spec");
        let run = RunRecord::start(
            "1764930000000-3fa2c91b".into(),
            target.clone(),
            &testrun::Target {
                modules: vec!["sale".into()],
                dependencies: Vec::new(),
                spec,
            },
            testrun::run_database("shop", "1764930000000-3fa2c91b"),
            false,
        );
        assert_eq!(shown(run.clone(), true).status, RunStatus::Running);
        let gone = shown(run, false);
        assert_eq!(gone.status, RunStatus::Error);
        assert_eq!(gone.message.as_deref(), Some(testrun::INTERRUPTED));
    }
}
