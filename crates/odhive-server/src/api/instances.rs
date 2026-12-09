//! Instance actions and logs: `/instances` and
//! `/projects/{name}/instances/{id}/…`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use odhive_core::autofix::Candidate;
use odhive_core::db::safety::{self, ProductionCheck};
use odhive_core::launch::Target;
use odhive_core::logs::store::Record;
use odhive_core::manager::{InstanceInfo, StopOutcome};
use odhive_core::modules::actions::{ActionError, action_args};
use odhive_core::modules::{ModuleEntry, UpdateError, install_args, update_args};
use odhive_core::ports::PortOwner;
use odhive_core::supervisor::Status;
use odhive_core::usage::Usage;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Body, Params, QueryArgs};
use crate::service::{Service, Stopped};

/// Signal number of `SIGKILL`.
const SIGKILL: i32 = 9;

/// Default number of log entries per page.
pub const DEFAULT_LOG_LIMIT: usize = 500;
/// Largest number of log entries per page.
pub const MAX_LOG_LIMIT: usize = 5000;

/// Tracebacks returned when no `limit` is given.
pub const DEFAULT_TRACEBACK_LIMIT: usize = 10;
/// Most tracebacks returned at once.
pub const MAX_TRACEBACK_LIMIT: usize = 50;

/// How many tracebacks to read.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct TracebackQuery {
    /// Entries to return, 1–50 (default 10).
    pub limit: Option<usize>,
}

/// The newest log entries of one instance that hold a traceback.
#[derive(Debug, Clone, Serialize, serde::Deserialize, ToSchema)]
pub struct TracebackPage {
    /// Entries in log order (the last one is the newest traceback).
    pub records: Vec<Arc<Record>>,
    /// Sequence number the instance's next log entry gets (`from` for
    /// `/logs`, to read what comes after).
    pub next: u64,
}

/// How a stop request ended.
#[derive(Debug, Clone, Serialize, serde::Deserialize, ToSchema)]
pub struct StopResult {
    /// A process was running.
    pub was_running: bool,
    /// It did not stop in time and was killed.
    pub killed: bool,
    /// Final status, for an instance this service supervised.
    pub status: Option<Status>,
}

/// Which log entries to read.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct LogQuery {
    /// First sequence number wanted (`next` of the previous page); omitted =
    /// the newest `limit` entries.
    pub from: Option<u64>,
    /// Entries per page, 1–5000 (default 500).
    pub limit: Option<usize>,
}

/// Log entries of one instance.
#[derive(Debug, Clone, Serialize, serde::Deserialize, ToSchema)]
pub struct LogPage {
    /// Entries in log order.
    pub records: Vec<Arc<Record>>,
    /// Entries asked for that were already dropped from memory (the log
    /// file still has them).
    pub skipped: u64,
    /// `from` for the next page.
    pub next: u64,
}

/// CPU and memory use of one running instance: its `odoo-bin` process and
/// the processes below it, or, when its Odoo runs in a container (`pid` 0),
/// the container as the engine reports it.
#[derive(Debug, Clone, Serialize, serde::Deserialize, ToSchema)]
pub struct InstanceUsage {
    /// The instance.
    #[serde(flatten)]
    pub owner: PortOwner,
    /// Process id of `odoo-bin`; 0 when Odoo runs in a container.
    pub pid: u32,
    /// Its use.
    #[serde(flatten)]
    pub usage: Usage,
}

/// A project's instance, checked to exist.
pub(super) fn instance(svc: &Service, name: &str, id: &str) -> ApiResult<PortOwner> {
    let (_, project) = svc.project(name)?;
    project.select(&Target {
        project: name.to_owned(),
        instance: Some(id.to_owned()),
    })?;
    Ok(PortOwner::new(name, id))
}

/// Instances this service runs (and ended ones not yet stopped), across
/// projects.
#[utoipa::path(operation_id = "list_instances", get, path = "/instances", tag = "instances",
    responses((status = OK, description = "Success", body = Vec<InstanceInfo>)))]
pub(super) async fn list(State(svc): State<Service>) -> Json<Vec<InstanceInfo>> {
    Json(svc.manager().list())
}

/// CPU and memory use of every running instance, including those run
/// outside this service. CPU use is measured since the previous call (0 on
/// the first); calls less than a second apart get the same sample. An
/// instance whose Odoo runs in a container is listed with `pid` 0 and the
/// engine's figures for its container (left out when the engine cannot be
/// reached).
#[utoipa::path(operation_id = "instance_usage", get, path = "/instances/usage", tag = "instances",
    responses((status = OK, description = "Success", body = Vec<InstanceUsage>)))]
pub(super) async fn usage(State(svc): State<Service>) -> ApiResult<Json<Vec<InstanceUsage>>> {
    let running = svc.running_pids()?;
    let pids: Vec<u32> = running.iter().map(|(_, pid)| *pid).collect();
    let sampler = svc.clone();
    let sampled = tokio::task::spawn_blocking(move || sampler.sample_usage(&pids))
        .await
        .map_err(|e| ApiError::internal(format!("usage sample failed: {e}")))?;
    let mut out: Vec<InstanceUsage> = running
        .into_iter()
        .filter_map(|(owner, pid)| {
            sampled.get(&pid).map(|usage| InstanceUsage {
                owner,
                pid,
                usage: *usage,
            })
        })
        .collect();
    let mut in_containers: Vec<InstanceUsage> = svc
        .container_usage()
        .await?
        .into_iter()
        .map(|(owner, usage)| InstanceUsage {
            owner,
            pid: 0,
            usage,
        })
        .collect();
    in_containers.sort_by(|a, b| {
        (&a.owner.project, &a.owner.instance).cmp(&(&b.owner.project, &b.owner.instance))
    });
    out.extend(in_containers);
    Ok(Json(out))
}

/// Starts an instance with the project's current settings. Returns once the
/// process is spawned (`starting`); status changes follow as events.
#[utoipa::path(operation_id = "start_instance", post, path = "/projects/{name}/instances/{id}/start", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
        StartQuery,
    ),
    responses(
        (status = OK, description = "Success", body = InstanceInfo),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "Already running, running elsewhere, no venv, database or ports taken, or `production_database`: the database is not neutralized and something in it is live (see `production-check`; `anyway=true` starts it all the same)", body = ErrorBody),
    ))]
pub(super) async fn start(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
    QueryArgs(q): QueryArgs<StartQuery>,
) -> ApiResult<Json<InstanceInfo>> {
    production_guard(&svc, &name, &id, q.anyway).await?;
    Ok(Json(svc.start(&name, &id, false, Vec::new()).await?))
}

/// Stops an instance gracefully (SIGINT, then SIGKILL after 15 s). Works for
/// instances run outside this service too.
#[utoipa::path(operation_id = "stop_instance", post, path = "/projects/{name}/instances/{id}/stop", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
    ),
    responses(
        (status = OK, description = "Success", body = StopResult),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "A stop is under way", body = ErrorBody),
    ))]
pub(super) async fn stop(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
) -> ApiResult<Json<StopResult>> {
    let owner = instance(&svc, &name, &id)?;
    let result = match svc.stop(&owner).await? {
        Stopped::Managed {
            was_running,
            outcome: StopOutcome::Supervised { status },
        } => StopResult {
            was_running,
            killed: was_running
                && matches!(&status, Status::Stopped { exit } | Status::Crashed { exit }
                    if exit.signal == Some(SIGKILL)),
            status: Some(status),
        },
        Stopped::Managed {
            outcome: StopOutcome::Attached { stop },
            ..
        }
        | Stopped::External(stop) => StopResult {
            was_running: !stop.already_gone,
            killed: stop.killed,
            status: None,
        },
        Stopped::NotRunning => StopResult {
            was_running: false,
            killed: false,
            status: None,
        },
    };
    Ok(Json(result))
}

/// Restarts an instance with the project's current settings (starts it if
/// it is stopped). Instances run outside this service must be stopped
/// first.
#[utoipa::path(operation_id = "restart_instance", post, path = "/projects/{name}/instances/{id}/restart", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
        StartQuery,
    ),
    responses(
        (status = OK, description = "Success", body = InstanceInfo),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "Conflict with the current state, or `production_database` (see `start_instance`)", body = ErrorBody),
    ))]
pub(super) async fn restart(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
    QueryArgs(q): QueryArgs<StartQuery>,
) -> ApiResult<Json<InstanceInfo>> {
    production_guard(&svc, &name, &id, q.anyway).await?;
    Ok(Json(svc.start(&name, &id, true, Vec::new()).await?))
}

/// How to start.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct StartQuery {
    /// Start even though the production check warns (the user chose
    /// **Start anyway**).
    #[serde(default)]
    pub anyway: bool,
}

/// The production check of the database instance `id` would start on.
pub(super) async fn check_instance_database(
    svc: &Service,
    name: &str,
    id: &str,
) -> ApiResult<ProductionCheck> {
    let (cfg, project) = svc.project(name)?;
    let selected = project.select(&Target {
        project: name.to_owned(),
        instance: Some(id.to_owned()),
    })?;
    let Some(instance) = selected.first() else {
        return Err(ApiError::internal(format!("no instance {name}#{id}")));
    };
    let database = instance.db_name(name);
    let target = svc.pg_target_ready(&cfg, &project.config).await?;
    safety::production_check(&target, &database, svc.env_options().timeout)
        .await
        .map_err(|e| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "postgres_unavailable", e))
}

/// Refuses with `409 production_database` when the instance's database is
/// not neutralized and something in it is live, unless `anyway`. A check
/// that cannot read the database does not stop the start: Odoo then meets
/// the same problem and reports it.
async fn production_guard(svc: &Service, name: &str, id: &str, anyway: bool) -> ApiResult<()> {
    if anyway {
        return Ok(());
    }
    // Unknown projects and instances keep their own errors.
    instance(svc, name, id)?;
    match check_instance_database(svc, name, id).await {
        Ok(check) if check.warn => Err(ApiError::conflict(
            "production_database",
            format!(
                "{} is not neutralized and still live: {}",
                check.database,
                check.lines().join("; ")
            ),
        )),
        Ok(_) => Ok(()),
        Err(e) => {
            tracing::warn!(
                project = name,
                instance = id,
                "production check skipped: {}",
                e.message
            );
            Ok(())
        }
    }
}

/// The production check before `-u` / `-i`, which start a stopped instance:
/// a stopped one starts only as [`start`] would, so an install or update
/// (the module browser, an AI tool's `update_modules`) can't start Odoo on
/// a database that looks like production. One that runs keeps its database:
/// the developer started it, through the check or with **Start anyway**.
async fn guard_if_stopped(svc: &Service, name: &str, id: &str) -> ApiResult<()> {
    let owner = instance(svc, name, id)?;
    if svc
        .manager()
        .get(&owner)
        .is_some_and(|info| !info.status.is_terminal())
    {
        return Ok(());
    }
    production_guard(svc, name, id, false)
        .await
        .map_err(|mut e| {
            if e.code == "production_database" {
                e.message.push_str(
                    "; start the instance first (Start anyway) to install or update modules on it",
                );
            }
            e
        })
}

/// What is still live in the database an instance starts on: active
/// outgoing mail servers, enabled crons and payment providers, a
/// `web.base.url` that is not local. Only reads; `warn` says whether a
/// start asks first.
#[utoipa::path(operation_id = "instance_production_check", get, path = "/projects/{name}/instances/{id}/production-check", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
    ),
    responses(
        (status = OK, description = "Success", body = ProductionCheck),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "The PostgreSQL server cannot be used", body = ErrorBody),
    ))]
pub(super) async fn production_check(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
) -> ApiResult<Json<ProductionCheck>> {
    instance(&svc, &name, &id)?;
    Ok(Json(check_instance_database(&svc, &name, &id).await?))
}

/// Modules to update.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateModules {
    /// Technical names, e.g. `["sale", "my_module"]`; `all` updates every
    /// installed module. At most
    /// [`odhive_core::modules::MAX_UPDATE_MODULES`].
    pub modules: Vec<String>,
}

/// The modules a project can load, for choosing which to update.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ModuleList {
    /// The project's own modules first, then Odoo's and Enterprise's; each
    /// group sorted by name.
    pub modules: Vec<ModuleEntry>,
}

/// The modules in the project's module folders and in Odoo (and Enterprise).
#[utoipa::path(operation_id = "list_project_modules", get, path = "/projects/{name}/modules", tag = "instances",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = ModuleList),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn modules(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<ModuleList>> {
    Ok(Json(ModuleList {
        modules: svc.modules(&name)?,
    }))
}

/// Restarts an instance (or starts it, if stopped) with `-u <modules>` for
/// that run only, so Odoo updates those modules. Later restarts don't repeat
/// it.
#[utoipa::path(operation_id = "update_modules", post, path = "/projects/{name}/instances/{id}/update", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
    ),
    request_body = UpdateModules,
    responses(
        (status = OK, description = "Success", body = InstanceInfo),
        (status = BAD_REQUEST, description = "No, too many, invalid or unknown modules", body = ErrorBody),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "Running elsewhere, no venv, database or ports taken, or `production_database`: the instance is stopped and its database looks like production (see `start_instance`)", body = ErrorBody),
    ))]
pub(super) async fn update(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
    Body(req): Body<UpdateModules>,
) -> ApiResult<Json<InstanceInfo>> {
    instance(&svc, &name, &id)?;
    let known = svc.modules(&name)?;
    let once = update_args(&req.modules, &known).map_err(modules_error)?;
    guard_if_stopped(&svc, &name, &id).await?;
    Ok(Json(svc.start(&name, &id, true, once).await?))
}

/// Modules to install.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallModules {
    /// Technical names, e.g. `["my_module"]` (not `all`). At most
    /// [`odhive_core::modules::MAX_UPDATE_MODULES`].
    pub modules: Vec<String>,
}

/// Restarts an instance (or starts it, if stopped) with `-i <modules>` for
/// that run only, so Odoo installs those modules into its database. Used for
/// a module Smart Reload found new. Later restarts don't repeat it.
#[utoipa::path(operation_id = "install_modules", post, path = "/projects/{name}/instances/{id}/install", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
    ),
    request_body = InstallModules,
    responses(
        (status = OK, description = "Success", body = InstanceInfo),
        (status = BAD_REQUEST, description = "No, too many, invalid or unknown modules, or `all`", body = ErrorBody),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "Running elsewhere, no venv, database or ports taken, or `production_database`: the instance is stopped and its database looks like production (see `start_instance`)", body = ErrorBody),
    ))]
pub(super) async fn install(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
    Body(req): Body<InstallModules>,
) -> ApiResult<Json<InstanceInfo>> {
    instance(&svc, &name, &id)?;
    let known = svc.modules(&name)?;
    let once = install_args(&req.modules, &known).map_err(modules_error)?;
    guard_if_stopped(&svc, &name, &id).await?;
    Ok(Json(svc.start(&name, &id, true, once).await?))
}

/// Modules to install and to update in one restart.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ModuleActions {
    /// Technical names to install (`-i`; not `all`).
    #[serde(default)]
    pub install: Vec<String>,
    /// Technical names to update (`-u`); `all` updates every installed
    /// module.
    #[serde(default)]
    pub update: Vec<String>,
}

/// Restarts an instance (or starts it, if stopped) with `-i <install>` and
/// `-u <update>` for that run only — the module browser's Install and
/// Update, for one or several modules at once. Each module must be in the
/// project's addons path and loadable with all its dependencies (none
/// missing, unreadable, not installable or in a dependency cycle).
/// Uninstalling is left to Odoo's own Apps page.
#[utoipa::path(operation_id = "apply_module_actions", post, path = "/projects/{name}/instances/{id}/modules", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
    ),
    request_body = ModuleActions,
    responses(
        (status = OK, description = "Success", body = InstanceInfo),
        (status = BAD_REQUEST, description = "No, too many, invalid or unknown modules, `all` to install, or a module Odoo can't load", body = ErrorBody),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "Running elsewhere, no venv, database or ports taken, or `production_database`: the instance is stopped and its database looks like production (see `start_instance`)", body = ErrorBody),
    ))]
pub(super) async fn apply_modules(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
    Body(req): Body<ModuleActions>,
) -> ApiResult<Json<InstanceInfo>> {
    instance(&svc, &name, &id)?;
    let index = svc.module_scan(&name).await?;
    let once = action_args(&req.install, &req.update, &index).map_err(action_error)?;
    guard_if_stopped(&svc, &name, &id).await?;
    Ok(Json(svc.start(&name, &id, true, once).await?))
}

/// A refused install/update as a `400`.
fn action_error(e: ActionError) -> ApiError {
    match e {
        ActionError::Names(e) => modules_error(e),
        e @ ActionError::Unloadable { .. } => {
            ApiError::bad_request("unloadable_modules", e.to_string())
        }
        e @ ActionError::Cycle { .. } => ApiError::bad_request("dependency_cycle", e.to_string()),
    }
}

/// A refused module list as a `400`.
fn modules_error(e: UpdateError) -> ApiError {
    let code = match e {
        UpdateError::Unknown(_) => "unknown_modules",
        _ => "invalid_modules",
    };
    ApiError::bad_request(code, e.to_string())
}

/// Installs the missing Python package awaiting confirmation, then restarts
/// the instance. Returns once the install has started; the outcome comes as
/// instance events.
#[utoipa::path(operation_id = "confirm_fix", post, path = "/projects/{name}/instances/{id}/fix/confirm", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
    ),
    responses(
        (status = OK, description = "What was installed", body = Candidate),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "Nothing awaits confirmation, or the attempt limit is reached", body = ErrorBody),
    ))]
pub(super) async fn confirm_fix(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
) -> ApiResult<Json<Candidate>> {
    let owner = instance(&svc, &name, &id)?;
    Ok(Json(svc.manager().confirm_fix(&owner).await?))
}

/// Drops the missing Python package awaiting confirmation.
#[utoipa::path(operation_id = "decline_fix", post, path = "/projects/{name}/instances/{id}/fix/decline", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
    ),
    responses(
        (status = OK, description = "What was declined", body = Candidate),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "Nothing awaits confirmation", body = ErrorBody),
    ))]
pub(super) async fn decline_fix(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
) -> ApiResult<Json<Candidate>> {
    let owner = instance(&svc, &name, &id)?;
    Ok(Json(svc.manager().decline_fix(&owner)?))
}

/// Log entries an instance run by this service holds in memory.
#[utoipa::path(operation_id = "instance_logs", get, path = "/projects/{name}/instances/{id}/logs", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
        LogQuery,
    ),
    responses(
        (status = OK, description = "Success", body = LogPage),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "This service does not run the instance", body = ErrorBody),
    ))]
pub(super) async fn logs(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
    QueryArgs(q): QueryArgs<LogQuery>,
) -> ApiResult<Json<LogPage>> {
    let limit = q.limit.unwrap_or(DEFAULT_LOG_LIMIT);
    if !(1..=MAX_LOG_LIMIT).contains(&limit) {
        return Err(ApiError::bad_request(
            "bad_query",
            format!("limit must be 1–{MAX_LOG_LIMIT}"),
        ));
    }
    let owner = instance(&svc, &name, &id)?;
    let m = svc.manager();
    let not_running = || {
        ApiError::conflict(
            "not_running",
            format!(
                "{owner} is not run by this OdHive; its log file is in the project's logs/ folder"
            ),
        )
    };
    let page = match q.from {
        Some(from) => {
            let page = m.read_log(&owner, from, limit).ok_or_else(not_running)?;
            LogPage {
                records: page.records,
                skipped: page.skipped,
                next: page.next,
            }
        }
        None => {
            let next = m.log_next_seq(&owner).ok_or_else(not_running)?;
            let records = m.tail_log(&owner, limit).ok_or_else(not_running)?;
            LogPage {
                records,
                skipped: 0,
                next,
            }
        }
    };
    Ok(Json(page))
}

/// The newest log entries of an instance run by this service that hold a
/// Python traceback, among the entries it keeps in memory.
#[utoipa::path(operation_id = "instance_tracebacks", get, path = "/projects/{name}/instances/{id}/tracebacks", tag = "instances",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Instance id"),
        TracebackQuery,
    ),
    responses(
        (status = OK, description = "Success", body = TracebackPage),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "This service does not run the instance", body = ErrorBody),
    ))]
pub(super) async fn tracebacks(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
    QueryArgs(q): QueryArgs<TracebackQuery>,
) -> ApiResult<Json<TracebackPage>> {
    let limit = q.limit.unwrap_or(DEFAULT_TRACEBACK_LIMIT);
    if !(1..=MAX_TRACEBACK_LIMIT).contains(&limit) {
        return Err(ApiError::bad_request(
            "bad_query",
            format!("limit must be 1–{MAX_TRACEBACK_LIMIT}"),
        ));
    }
    let owner = instance(&svc, &name, &id)?;
    let m = svc.manager();
    let not_running = || {
        ApiError::conflict(
            "not_running",
            format!(
                "{owner} is not run by this OdHive; its log file is in the project's logs/ folder"
            ),
        )
    };
    let next = m.log_next_seq(&owner).ok_or_else(not_running)?;
    let records = m.log_tracebacks(&owner, limit).ok_or_else(not_running)?;
    Ok(Json(TracebackPage { records, next }))
}
