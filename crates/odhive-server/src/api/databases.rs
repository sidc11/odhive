//! `/projects/{name}/postgres` and `/projects/{name}/databases`: the
//! PostgreSQL server a project's Odoo connects to (with the project's
//! `db_*` options), and the databases on it.

use std::ffi::OsString;
use std::fmt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use odhive_core::conf::{DATA_DIR, MASK};
use odhive_core::config::GlobalConfig;
use odhive_core::container::postgres::PgConnection;
use odhive_core::db::archive::{self, ExtractLimits};
use odhive_core::db::safety::{self, DatabaseSafety, SafetyLevel};
use odhive_core::db::{
    self, Activity, Backup, BackupError, BackupFormat, BackupRequest, DEFAULT_LANGUAGE,
    DEFAULT_LOGIN, DatabaseList, DbHealth, DeleteError, DeleteEvent, DeleteStep, DuplicateError,
    DuplicateEvent, DuplicateRequest, DuplicateStep, MakeSafeError, MakeSafeEvent, MakeSafeRequest,
    MakeSafeStep, NewDatabase, OdooCommand, PgClient, PgTarget, PgTools, RestoreError,
    RestoreOptions, RestoreRequest, SnapshotError, SnapshotEvent, SnapshotStep, Snapshots,
};
use odhive_core::envcheck::Requirement;
use odhive_core::launch;
use odhive_core::pgsource;
use odhive_core::ports::PortOwner;
use odhive_core::project::{BackupSettings, EnvVars, ProjectConfig};
use odhive_core::setup::BACKUPS_DIR;
use odhive_core::venv::{VENV_DIR, venv_python};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Body, Params, QueryArgs};
use crate::jobs::{Job, JobKind, JobResult, JobStep};
use crate::security::UploadLimits;
use crate::service::{OnDatabase, Service};

/// Folder of the Odoo filestores inside the data folder.
pub(super) const FILESTORE_DIR: &str = "filestore";

/// Connects with the project's `db_host`, `db_port`, `db_user`,
/// `db_password` and `db_sslmode` (unset ones come from the project's
/// `[env]` `PG*` variables, then the service's, then libpq's defaults) and
/// reports whether the server is reachable, its version against the
/// project's Odoo series, and whether the role may create databases. The
/// password is used to log in and is never part of the answer.
#[utoipa::path(operation_id = "check_project_postgres", get, path = "/projects/{name}/postgres", tag = "databases",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success (problems are findings in `check`)", body = DbHealth),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn health(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<DbHealth>> {
    let (cfg, project) = svc.project(&name)?;
    let config = &project.config;
    let target = match svc.pg_target(&cfg, config).await {
        Ok(t) => t,
        Err(e) => {
            return Ok(Json(DbHealth {
                check: pgsource::failure_check(&e),
                server: None,
                settings: PgTarget::nowhere().settings(),
            }));
        }
    };
    let requirement = config
        .resolve_sources(&cfg)
        .ok()
        .map(|(c, _)| Requirement::for_source(&c.id, &c.path, c.odoo_version));
    let opts = svc.env_options();
    Ok(Json(
        db::health(
            &target,
            requirement.as_ref(),
            opts.package_manager,
            opts.timeout,
        )
        .await,
    ))
}

/// Lists the databases the project's Odoo would offer: owned by its role,
/// not templates, and passing its `dbfilter` (matched like Odoo's
/// `re.match`; a filter using `%h`/`%d` or one OdHive cannot read is not
/// applied and `filter_note` says why). Each comes with its size, `base`
/// module version, latest change and the project's instances using it. A
/// server that cannot be used is reported in `error`.
#[utoipa::path(operation_id = "list_project_databases", get, path = "/projects/{name}/databases", tag = "databases",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success (a server that cannot be used is reported in `error`)", body = DatabaseList),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn list(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<DatabaseList>> {
    let (cfg, project) = svc.project(&name)?;
    let config = &project.config;
    // A container that cannot be used is reported like an unreachable server.
    let resolved = svc.pg_target(&cfg, config).await;
    let target = resolved
        .as_ref()
        .map_or_else(|_| PgTarget::nowhere(), Clone::clone);
    let uses: Vec<(String, String)> = config
        .instances
        .iter()
        .map(|i| (i.id.clone(), i.db_name(&config.name)))
        .collect();
    let opts = svc.env_options();
    let mut out = db::list(
        &target,
        config.odoo_options.get("dbfilter"),
        &uses,
        opts.package_manager,
        opts.timeout,
    )
    .await;
    if let Err(e) = &resolved {
        out.error = Some(pgsource::failure_check(e));
    }
    Ok(Json(out))
}

/// What the server is doing right now on the project's databases (the ones
/// `GET /projects/{name}/databases` lists): one row per connection from
/// `pg_stat_activity`, with its state, query, durations, the lock it waits
/// for and who holds it. Running queries come first, the longest first; a
/// query running (or a transaction open) for `long_query_ms` or more is
/// `long`. OdHive's own connections are left out; another role's query is
/// `hidden`. Meant to be polled (every 2 s by the UI). Query text may hold
/// values the query uses.
#[utoipa::path(operation_id = "get_project_postgres_activity", get, path = "/projects/{name}/postgres/activity", tag = "databases",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success (a server that cannot be used is reported in `error`)", body = Activity),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn activity(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<Activity>> {
    let (cfg, project) = svc.project(&name)?;
    let config = &project.config;
    // A container that cannot be used is reported like an unreachable server.
    let resolved = svc.pg_target(&cfg, config).await;
    let target = resolved
        .as_ref()
        .map_or_else(|_| PgTarget::nowhere(), Clone::clone);
    let uses: Vec<(String, String)> = config
        .instances
        .iter()
        .map(|i| (i.id.clone(), i.db_name(&config.name)))
        .collect();
    let opts = svc.env_options();
    let mut out = db::activity(
        &target,
        config.odoo_options.get("dbfilter"),
        &uses,
        opts.package_manager,
        opts.timeout,
    )
    .await;
    if let Err(e) = &resolved {
        out.error = Some(pgsource::failure_check(e));
    }
    Ok(Json(out))
}

/// A database to create.
#[derive(Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateDatabase {
    /// Database name: letters, digits, `_`, `.`, `-`, 2-63 characters,
    /// starting with a letter or digit.
    #[schema(example = "shop_main")]
    pub name: String,
    /// Language, e.g. `fr_BE`; also the admin's. Default `en_US`.
    #[serde(default)]
    pub language: Option<String>,
    /// Two-letter country code of the main company (sets its currency too).
    #[serde(default)]
    pub country: Option<String>,
    /// Install demo data.
    #[serde(default)]
    pub demo: bool,
    /// Admin login. Default `admin`.
    #[serde(default)]
    pub login: Option<String>,
    /// Admin password. Never part of a command line, a log or an answer.
    #[schema(format = Password)]
    pub password: String,
    /// Modules to install besides `base` (technical names).
    #[serde(default)]
    pub modules: Vec<String>,
}

impl fmt::Debug for CreateDatabase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateDatabase")
            .field("name", &self.name)
            .field("language", &self.language)
            .field("country", &self.country)
            .field("demo", &self.demo)
            .field("login", &self.login)
            .field("password", &MASK)
            .field("modules", &self.modules)
            .finish()
    }
}

/// Starts creating a database with the project's `odoo-bin`, as Odoo's
/// database manager does: `db init` (language, country, admin login, demo
/// data), then `-i <modules> --stop-after-init`, then a check that it all
/// took and the admin password. Follow it with `/jobs/{id}` or the
/// WebSocket. A failed or cancelled creation removes the database again.
#[utoipa::path(operation_id = "create_project_database", post, path = "/projects/{name}/databases", tag = "databases",
    request_body = CreateDatabase,
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = ACCEPTED, description = "Creation started", body = Job),
        (status = BAD_REQUEST, description = "Invalid request or unknown module", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "The database exists, the project has no venv, or it is being set up", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn create(
    State(svc): State<Service>,
    Params(name): Params<String>,
    Body(req): Body<CreateDatabase>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let new = NewDatabase {
        name: req.name,
        language: req.language.unwrap_or_else(|| DEFAULT_LANGUAGE.into()),
        country: req.country,
        demo: req.demo,
        login: req.login.unwrap_or_else(|| DEFAULT_LOGIN.into()),
        password: req.password,
        modules: req.modules,
    }
    .validated()?;
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    let (community, enterprise) = project.config.resolve_sources(&cfg)?;
    let dir = project.dir();
    let python = host_python(&project.config, dir)?;
    let mut addons = launch::start_conf(&project.config, dir, community, enterprise, None)
        .ctx
        .addons_paths;
    addons.push(community.path.join("odoo").join("addons"));
    let missing = db::missing_modules(&new.modules, &addons);
    if !missing.is_empty() {
        return Err(ApiError::bad_request(
            "unknown_modules",
            format!(
                "no module named {} in the project's addons paths",
                missing.join(", ")
            ),
        ));
    }
    let target = svc.pg_target_ready(&cfg, &project.config).await?;
    let timeout = svc.env_options().timeout;
    if db::exists(&target, &new.name, timeout).await? {
        return Err(db::CreateError::Exists(new.name).into());
    }
    let prepared = svc.prepare(&cfg, &project, &[]).await?;
    let odoo = odoo_command(
        python,
        &community.path,
        prepared,
        dir,
        project.config.env.clone(),
    )?;
    let kind = JobKind::CreateDatabase {
        project: name,
        database: new.name.clone(),
    };
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let database = db::create(&target, &odoo, &new, timeout, |e| {
                report.step(JobStep::CreateDatabase(e));
            })
            .await?;
            Ok(JobResult::CreateDatabase { database })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// How to restore an uploaded dump.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct RestoreQuery {
    /// Name of the new database: letters, digits, `_`, `.`, `-`, 2-63
    /// characters, starting with a letter or digit.
    pub name: String,
    /// Run Odoo's neutralization (mail servers off, crons off, …). Default
    /// `true`; `false` restores the database as it was.
    pub neutralize: Option<bool>,
    /// Restore as a copy, with a new database UUID (default `true`); `false`
    /// keeps the UUID, for a database that was moved.
    pub copy: Option<bool>,
    /// How far OdHive makes the neutralized database safe after Odoo's
    /// neutralization: `neutralize` (default; subscription link, UUID,
    /// mail and webhook switches, `web.base.url`), `dev-logins` (also one
    /// development password for every active user, two-factor off, API keys
    /// removed) or `anonymize` (also partner emails, phones, streets and
    /// bank account numbers). Refused with `neutralize=false`.
    #[param(value_type = Option<SafetyLevel>)]
    pub safety: Option<SafetyLevel>,
}

/// `400 safety_needs_neutralize` when a level is asked for without
/// neutralizing.
fn check_safety(neutralize: bool, safety: Option<SafetyLevel>) -> ApiResult<SafetyLevel> {
    match safety {
        Some(_) if !neutralize => Err(ApiError::bad_request(
            "safety_needs_neutralize",
            "a safety level needs the database to be neutralized",
        )),
        level => Ok(level.unwrap_or_default()),
    }
}

/// The fixed HTTP port of the project's instance that runs `database`, for
/// its `web.base.url`.
fn instance_port(config: &ProjectConfig, database: &str) -> Option<u16> {
    config
        .instances
        .iter()
        .filter(|i| i.db_name(&config.name) == database)
        .find_map(|i| i.http_port)
}

/// Restores a database dump sent as the request body
/// (`application/octet-stream`): an Odoo backup zip (`dump.sql`,
/// `filestore/`, `manifest.json`), a `pg_dump` custom (`.dump`) or tar
/// archive, or a plain SQL script. The upload is streamed to disk inside the
/// project (at most 32 GiB, cut after 60 s without data) and checked before
/// the job starts. The job unpacks a zip safely (no paths leaving the
/// folder, no links, no zip bombs), creates the database, loads it with
/// `psql` (meta-commands locked) or `pg_restore`, checks that it is Odoo of
/// the project's series, neutralizes it unless `neutralize=false`, moves the
/// filestore to `data/filestore/<name>`, loads it once in Odoo, and then
/// runs OdHive's client-safe steps of the `safety` level in one
/// transaction (the job result reports each step's row count, and the
/// development password once for `dev-logins` and up). A
/// failed or cancelled restore removes the database again. A dump is SQL run
/// as the project's role: restore only dumps you trust.
#[utoipa::path(operation_id = "restore_project_database", post, path = "/projects/{name}/databases/restore", tag = "databases",
    request_body(content = Vec<u8>, content_type = "application/octet-stream", description = "The dump file"),
    params(("name" = String, Path, description = "Project name"), RestoreQuery),
    responses(
        (status = ACCEPTED, description = "Restore started", body = Job),
        (status = BAD_REQUEST, description = "Invalid name, or the file is not a dump OdHive restores", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = REQUEST_TIMEOUT, description = "The upload stalled", body = ErrorBody),
        (status = CONFLICT, description = "The database or its filestore exists, the project has no venv or is being set up, the PostgreSQL client tools are missing or too old", body = ErrorBody),
        (status = PAYLOAD_TOO_LARGE, description = "The file is over the upload limit", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn restore(
    State(svc): State<Service>,
    Params(name): Params<String>,
    QueryArgs(q): QueryArgs<RestoreQuery>,
    limits: Option<Extension<UploadLimits>>,
    body: axum::body::Body,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let limits = limits.map(|Extension(l)| l).unwrap_or_default();
    db::validate_new_db_name(&q.name)?;
    let neutralize = q.neutralize.unwrap_or(true);
    let safety = check_safety(neutralize, q.safety)?;
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    let (community, _) = project.config.resolve_sources(&cfg)?;
    let dir = project.dir();
    let python = host_python(&project.config, dir)?;
    let config = &project.config;
    let options = &config.odoo_options;
    let (target, conn) = svc.pg_target_and_connection(&cfg, config, true).await?;
    let timeout = svc.env_options().timeout;
    let tools = pg_client(&cfg, config, conn, timeout).await?;
    if db::exists(&target, &q.name, timeout).await? {
        return Err(db::CreateError::Exists(q.name).into());
    }
    let data_dir = dir.join(DATA_DIR);
    let filestore_root = data_dir.join(FILESTORE_DIR);
    if filestore_root.join(&q.name).symlink_metadata().is_ok() {
        return Err(RestoreError::FilestoreExists(filestore_root.join(&q.name)).into());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&data_dir)
        .map_err(|e| ApiError::internal(format!("cannot create {}: {e}", data_dir.display())))?;
    // Removed when the job ends, however it ends (or now, on an error).
    let staging = tempfile::Builder::new()
        .prefix(".odhive-restore-")
        .tempdir_in(&data_dir)
        .map_err(|e| ApiError::internal(format!("cannot create a staging folder: {e}")))?;
    let upload = staging.path().join("upload");
    receive(body, &upload, limits).await?;
    let format = archive::detect(&upload)?;
    if format == archive::DumpFormat::Zip {
        // Names, links and sizes from the zip's directory: an unsafe archive
        // is refused before any job starts.
        let zip = upload.clone();
        tokio::task::spawn_blocking(move || {
            archive::check_odoo_zip(&zip, ExtractLimits::default())
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    }
    if format.uses_psql() && !tools.psql_can_restrict() {
        return Err(RestoreError::PsqlTooOld {
            version: tools
                .psql_version()
                .map_or_else(|| "unknown".into(), |(a, b)| format!("{a}.{b}")),
        }
        .into());
    }
    let prepared = svc.prepare(&cfg, &project, &[]).await?;
    let odoo = odoo_command(python, &community.path, prepared, dir, config.env.clone())?;
    let opts = RestoreOptions {
        filestore_root,
        staging: staging.path().to_path_buf(),
        series: Some(community.odoo_version.to_string()),
        template: db::template_option(options),
        limits: ExtractLimits::default(),
        timeout,
    };
    let req = RestoreRequest {
        name: q.name.clone(),
        neutralize,
        copy: q.copy.unwrap_or(true),
        safety,
        http_port: instance_port(config, &q.name),
    };
    let kind = JobKind::RestoreDatabase {
        project: name,
        database: q.name,
    };
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let _staging = staging;
            let database = db::restore(&target, &odoo, &tools, &upload, &req, &opts, |e| {
                report.step(JobStep::RestoreDatabase(e));
            })
            .await?;
            Ok(JobResult::RestoreDatabase { database })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Confirms a database deletion.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteDatabase {
    /// The database name, typed again exactly.
    #[schema(example = "shop_main")]
    pub confirm: String,
    /// Take a snapshot first (a restore point to undo the delete with).
    /// Default `false`.
    #[serde(default)]
    pub snapshot: bool,
}

/// Starts deleting a database the project lists, with its filestore, as
/// Odoo's database manager does (`odoo-bin db drop`: other connections are
/// ended, the database dropped, `data/filestore/<name>` removed). `confirm`
/// must be the database name, typed exactly. Refused while an instance of
/// the project runs on it (stop it first) or another job works on it.
/// With `snapshot` a snapshot is taken first (the delete does not start
/// when it fails), the only way back. Follow the job with `/jobs/{id}` or
/// the WebSocket.
#[utoipa::path(operation_id = "delete_project_database", delete, path = "/projects/{name}/databases/{database}", tag = "databases",
    request_body = DeleteDatabase,
    params(
        ("name" = String, Path, description = "Project name"),
        ("database" = String, Path, description = "Database name"),
    ),
    responses(
        (status = ACCEPTED, description = "Deletion started", body = Job),
        (status = BAD_REQUEST, description = "Invalid name, or the confirmation is not the name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, or the project does not list this database", body = ErrorBody),
        (status = CONFLICT, description = "An instance runs on the database, a job works on it, the project has no venv or is being set up", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn delete(
    State(svc): State<Service>,
    Params((name, database)): Params<(String, String)>,
    Body(req): Body<DeleteDatabase>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    odhive_core::names::validate_db_name(&database).map_err(DeleteError::from)?;
    db::check_confirmation(&database, &req.confirm)?;
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    svc.ensure_database_idle(&name, &database)?;
    let (community, _) = project.config.resolve_sources(&cfg)?;
    let dir = project.dir();
    let python = host_python(&project.config, dir)?;
    let running: Vec<String> = svc
        .instances_on(&project.config, &database)?
        .into_iter()
        .map(|i| i.instance)
        .collect();
    if !running.is_empty() {
        return Err(DeleteError::InUse {
            name: database,
            instances: running,
        }
        .into());
    }
    let config = &project.config;
    let target = svc.pg_target_ready(&cfg, config).await?;
    let opts = svc.env_options();
    if !lists(&svc, config, &target, &database).await? {
        return Err(DeleteError::NotFound(database).into());
    }
    let prepared = svc.prepare(&cfg, &project, &[]).await?;
    let odoo = odoo_command(python, &community.path, prepared, dir, config.env.clone())?;
    let filestore_root = dir.join(DATA_DIR).join(FILESTORE_DIR);
    let timeout = opts.timeout;
    let snaps = if req.snapshot {
        if database.len() > db::MAX_SNAPSHOT_SOURCE_LEN {
            return Err(SnapshotError::TooLong(database).into());
        }
        Some(project_snapshots(&svc, &cfg, true, config, dir, timeout).await?)
    } else {
        None
    };
    let kind = JobKind::DeleteDatabase {
        project: name,
        database: database.clone(),
    };
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let step = |e: DeleteEvent| report.step(JobStep::DeleteDatabase(e));
            let snapshot = match snaps {
                Some(snaps) => {
                    step(DeleteEvent::Step {
                        step: DeleteStep::Snapshot,
                    });
                    let taken = snaps
                        .take(&database, |e| {
                            if let SnapshotEvent::Output { line } = e {
                                step(DeleteEvent::Output { line });
                            }
                        })
                        .await?;
                    step(DeleteEvent::Output {
                        line: format!("snapshot {} taken", taken.name),
                    });
                    Some(taken)
                }
                None => None,
            };
            let database =
                db::delete(&target, &odoo, &database, &filestore_root, timeout, &step).await?;
            Ok(JobResult::DeleteDatabase { database, snapshot })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// How safe a database of the project is: Odoo's neutralized flag, the
/// level OdHive made it safe at (restore, duplicate) and that level's
/// report: each step, the rows it changed, and why a step was skipped
/// (e.g. the module is not installed). The report is kept inside the
/// database (`ir_config_parameter`), written in the same transaction as the
/// steps, so it goes along with copies and backups; it never holds the
/// development password. Reading never changes anything. A stored level or
/// report OdHive can't use is left out and `note` says why.
#[utoipa::path(operation_id = "get_project_database_safety", get, path = "/projects/{name}/databases/{database}/safety", tag = "databases",
    params(
        ("name" = String, Path, description = "Project name"),
        ("database" = String, Path, description = "Database name"),
    ),
    responses(
        (status = OK, description = "Success", body = DatabaseSafety),
        (status = BAD_REQUEST, description = "Invalid database name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, or the project does not list this database", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn safety(
    State(svc): State<Service>,
    Params((name, database)): Params<(String, String)>,
) -> ApiResult<Json<DatabaseSafety>> {
    odhive_core::names::validate_db_name(&database).map_err(DeleteError::from)?;
    let (cfg, project) = svc.project(&name)?;
    let config = &project.config;
    let target = svc.pg_target_ready(&cfg, config).await?;
    if !lists(&svc, config, &target, &database).await? {
        return Err(DeleteError::NotFound(database).into());
    }
    let read = safety::read_stored(&target, &database, svc.env_options().timeout)
        .await
        .map_err(DeleteError::Server)?;
    Ok(Json(read))
}

/// Whether the project lists `database`: owned by its role, not a template
/// nor `postgres`, passing its `dbfilter`.
pub(super) async fn lists(
    svc: &Service,
    config: &ProjectConfig,
    target: &PgTarget,
    database: &str,
) -> ApiResult<bool> {
    let opts = svc.env_options();
    let listed = db::list(
        target,
        config.odoo_options.get("dbfilter"),
        &[],
        opts.package_manager,
        opts.timeout,
    )
    .await;
    if let Some(check) = listed.error {
        return Err(DuplicateError::Server(check.summary).into());
    }
    Ok(listed.databases.iter().any(|d| d.name == database))
}

/// Copies a database.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DuplicateDatabase {
    /// Name of the copy: letters, digits, `_`, `.`, `-`, 2-63 characters,
    /// starting with a letter or digit.
    #[schema(example = "shop_test")]
    pub name: String,
    /// Run Odoo's neutralization on the copy (mail servers off, crons off,
    /// …). Default `false`.
    #[serde(default)]
    pub neutralize: bool,
    /// How far OdHive makes a neutralized copy safe (see the restore
    /// endpoint): `neutralize` (default), `dev-logins` or `anonymize`.
    /// Refused without `neutralize`.
    #[serde(default)]
    pub safety: Option<SafetyLevel>,
    /// Stop the project's instances running on the source first (and start
    /// those run by OdHive again afterwards). Without it, running instances
    /// refuse the copy with `database_in_use`.
    #[serde(default)]
    pub stop_instances: bool,
}

/// Starts copying a database the project lists, with its filestore, as
/// Odoo's database manager does (`odoo-bin db duplicate`: other connections
/// to the source are ended, the copy made from it as a template, given a
/// new database UUID and neutralized when asked, `data/filestore/<source>`
/// copied). PostgreSQL copies only a database nobody is connected to, so
/// instances of the project running on the source are refused with
/// `database_in_use` (it lists them) unless `stop_instances` is set: the job
/// then stops them first and starts the ones OdHive runs again afterwards.
/// Follow the job with `/jobs/{id}` or the WebSocket. A failed or cancelled
/// copy is removed again; the source is never changed.
#[utoipa::path(operation_id = "duplicate_project_database", post, path = "/projects/{name}/databases/{database}/duplicate", tag = "databases",
    request_body = DuplicateDatabase,
    params(
        ("name" = String, Path, description = "Project name"),
        ("database" = String, Path, description = "Database to copy"),
    ),
    responses(
        (status = ACCEPTED, description = "Copy started", body = Job),
        (status = BAD_REQUEST, description = "Invalid name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, or the project does not list this database", body = ErrorBody),
        (status = CONFLICT, description = "Instances run on the source, the copy or its filestore exists, a job works on either database, the project has no venv or is being set up", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn duplicate(
    State(svc): State<Service>,
    Params((name, database)): Params<(String, String)>,
    Body(req): Body<DuplicateDatabase>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let safety = check_safety(req.neutralize, req.safety)?;
    let mut dup = DuplicateRequest {
        source: database,
        name: req.name,
        neutralize: req.neutralize,
        safety,
        http_port: None,
    };
    dup.check()?;
    let (cfg, project) = svc.project(&name)?;
    dup.http_port = instance_port(&project.config, &dup.name);
    svc.ensure_not_setting_up(&name)?;
    svc.ensure_database_idle(&name, &dup.source)?;
    svc.ensure_database_idle(&name, &dup.name)?;
    let (community, _) = project.config.resolve_sources(&cfg)?;
    let dir = project.dir();
    let python = host_python(&project.config, dir)?;
    let config = &project.config;
    let target = svc.pg_target_ready(&cfg, config).await?;
    let timeout = svc.env_options().timeout;
    if !lists(&svc, config, &target, &dup.source).await? {
        return Err(DuplicateError::NotFound(dup.source).into());
    }
    let users = svc.instances_on(config, &dup.source)?;
    if !users.is_empty() && !req.stop_instances {
        return Err(DuplicateError::InUse {
            name: dup.source,
            instances: users.into_iter().map(|u| u.instance).collect(),
        }
        .into());
    }
    if db::exists(&target, &dup.name, timeout).await? {
        return Err(DuplicateError::Exists(dup.name).into());
    }
    let filestore_root = dir.join(DATA_DIR).join(FILESTORE_DIR);
    if filestore_root.join(&dup.name).symlink_metadata().is_ok() {
        return Err(DuplicateError::FilestoreExists(filestore_root.join(&dup.name)).into());
    }
    let prepared = svc.prepare(&cfg, &project, &[]).await?;
    let odoo = odoo_command(python, &community.path, prepared, dir, config.env.clone())?;
    let kind = JobKind::DuplicateDatabase {
        project: name.clone(),
        database: dup.name.clone(),
        source: dup.source.clone(),
    };
    let job_svc = svc.clone();
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let svc = job_svc;
            let step = |e: DuplicateEvent| report.step(JobStep::DuplicateDatabase(e));
            let line = |line: String| step(DuplicateEvent::Output { line });
            if !users.is_empty() {
                step(DuplicateEvent::Step {
                    step: DuplicateStep::StopInstances,
                });
            }
            let (stopped, to_restart) = stop_users(&svc, &name, &users, &line).await?;
            let copied = db::duplicate(&target, &odoo, &dup, &filestore_root, timeout, &step).await;
            if !to_restart.is_empty() {
                step(DuplicateEvent::Step {
                    step: DuplicateStep::RestartInstances,
                });
            }
            let restarted = restart_users(&svc, report.id(), &name, to_restart, &line).await;
            Ok(JobResult::DuplicateDatabase {
                database: copied?,
                stopped,
                restarted,
            })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Stops `users` (instances of `project`), reporting each on `line`.
/// Returns the ids stopped and those OdHive runs, to start again.
pub(super) async fn stop_users(
    svc: &Service,
    project: &str,
    users: &[OnDatabase],
    line: &impl Fn(String),
) -> ApiResult<(Vec<String>, Vec<String>)> {
    let mut stopped = Vec::new();
    let mut to_restart = Vec::new();
    for user in users {
        let owner = PortOwner::new(project, &user.instance);
        svc.stop(&owner).await?;
        line(format!("stopped instance {owner}"));
        stopped.push(user.instance.clone());
        if user.managed {
            to_restart.push(user.instance.clone());
        }
    }
    Ok((stopped, to_restart))
}

/// `ids` of `project` whose database does not look like production now. A
/// restore can bring back what a later **Make safe** turned off (live mail
/// servers, crons, payment providers, a production address); an instance
/// on such a database is not started again but left for the developer
/// (Start anyway), as a start would be refused. A failing check does not
/// hold an instance back, as in a start.
pub(super) async fn still_safe(
    svc: &Service,
    project: &str,
    ids: Vec<String>,
    line: &impl Fn(String),
) -> Vec<String> {
    let mut out = Vec::new();
    for id in ids {
        match super::instances::check_instance_database(svc, project, &id).await {
            Ok(check) if check.warn => line(format!(
                "not starting instance {project}/{id} again: {} is not neutralized and still \
                 live ({}); start it in OdHive with Start anyway if it is meant to run",
                check.database,
                check.lines().join("; ")
            )),
            _ => out.push(id),
        }
    }
    out
}

/// Starts `ids` of `project` again from inside job `job`; a failure is a
/// `line`, not an error.
pub(super) async fn restart_users(
    svc: &Service,
    job: u64,
    project: &str,
    ids: Vec<String>,
    line: &impl Fn(String),
) -> Vec<String> {
    let mut restarted = Vec::new();
    for id in ids {
        match svc
            .start_for(project, &id, false, Vec::new(), Some(job))
            .await
        {
            Ok(_) => {
                line(format!("started instance {project}/{id} again"));
                restarted.push(id);
            }
            Err(e) => line(format!(
                "could not start instance {project}/{id} again: {}",
                e.message
            )),
        }
    }
    restarted
}

/// Makes a database the project already has client-safe.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MakeDatabaseSafe {
    /// How far: `neutralize` (default), `dev-logins` or `anonymize` (see
    /// the restore endpoint).
    #[serde(default)]
    pub safety: Option<SafetyLevel>,
    /// Stop the project's instances running on the database first (and
    /// start those run by OdHive again afterwards). Without it, running
    /// instances refuse with `database_in_use`.
    #[serde(default)]
    pub stop_instances: bool,
    /// An instance of the project that runs this database, to start once
    /// the database is safe (the production check's **Make safe now**).
    #[serde(default)]
    pub start_instance: Option<String>,
}

/// Starts making a database the project lists client-safe in place, with
/// the same steps a restore or a copy gets: a snapshot is taken first (the
/// job stops when it can't be; restore the snapshot to undo), then
/// `odoo-bin neutralize`, then OdHive's steps of the `safety` level in one
/// transaction, the level and its report stored last. A failed step leaves
/// the database as that step found it and the job's error names the
/// snapshot. The job result has the snapshot, the report, and the
/// development password once for `dev-logins` and up. Instances of the
/// project running on the database are refused with `database_in_use`
/// unless `stop_instances` is set; `start_instance` (an instance on this
/// database) is started once it is safe. Database names longer than 42
/// characters cannot be snapshotted, so not made safe here. Follow the job
/// with `/jobs/{id}` or the WebSocket.
#[utoipa::path(operation_id = "make_project_database_safe", post, path = "/projects/{name}/databases/{database}/make-safe", tag = "databases",
    request_body = MakeDatabaseSafe,
    params(
        ("name" = String, Path, description = "Project name"),
        ("database" = String, Path, description = "Database to make safe"),
    ),
    responses(
        (status = ACCEPTED, description = "Started", body = Job),
        (status = BAD_REQUEST, description = "Invalid or too long name, unknown level, or an instance that does not run this database", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, instance, or the project does not list this database", body = ErrorBody),
        (status = CONFLICT, description = "Instances run on the database, a job works on it, the project has no venv or is being set up, or the PostgreSQL client tools are missing", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn make_safe(
    State(svc): State<Service>,
    Params((name, database)): Params<(String, String)>,
    Body(req): Body<MakeDatabaseSafe>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    odhive_core::names::validate_db_name(&database).map_err(MakeSafeError::from)?;
    if database.len() > db::MAX_SNAPSHOT_SOURCE_LEN {
        return Err(MakeSafeError::Snapshot(SnapshotError::TooLong(database)).into());
    }
    let (cfg, project) = svc.project(&name)?;
    let config = &project.config;
    if let Some(id) = &req.start_instance {
        let Some(inst) = config.instances.iter().find(|i| &i.id == id) else {
            return Err(ApiError::not_found(
                "instance_not_found",
                format!("project {name} has no instance {id:?}"),
            ));
        };
        if inst.db_name(&config.name) != database {
            return Err(ApiError::bad_request(
                "invalid_request",
                format!("instance {id} does not run database {database:?}"),
            ));
        }
    }
    svc.ensure_not_setting_up(&name)?;
    svc.ensure_database_idle(&name, &database)?;
    let (community, _) = config.resolve_sources(&cfg)?;
    let dir = project.dir();
    let python = host_python(&project.config, dir)?;
    let timeout = svc.env_options().timeout;
    let snaps = project_snapshots(&svc, &cfg, true, config, dir, timeout).await?;
    if !lists(&svc, config, &snaps.target, &database).await? {
        return Err(MakeSafeError::NotFound(database).into());
    }
    let users = svc.instances_on(config, &database)?;
    if !users.is_empty() && !req.stop_instances {
        return Err(MakeSafeError::InUse {
            name: database,
            instances: users.into_iter().map(|u| u.instance).collect(),
        }
        .into());
    }
    let prepared = svc.prepare(&cfg, &project, &[]).await?;
    let odoo = odoo_command(python, &community.path, prepared, dir, config.env.clone())?;
    let safe = MakeSafeRequest {
        http_port: instance_port(config, &database),
        database: database.clone(),
        safety: req.safety.unwrap_or_default(),
    };
    let kind = JobKind::MakeDatabaseSafe {
        project: name.clone(),
        database,
    };
    let start_instance = req.start_instance;
    let job_svc = svc.clone();
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let svc = job_svc;
            let step = |e: MakeSafeEvent| report.step(JobStep::MakeDatabaseSafe(e));
            let line = |line: String| step(MakeSafeEvent::Output { line });
            if !users.is_empty() {
                step(MakeSafeEvent::Step {
                    step: MakeSafeStep::StopInstances,
                });
            }
            let (stopped, mut to_start) = stop_users(&svc, &name, &users, &line).await?;
            let made = db::make_safe(&snaps, &odoo, &safe, &step).await;
            // The held instance starts only on a database made safe; the
            // stopped ones start again either way.
            if made.is_ok()
                && let Some(id) = start_instance
                && !to_start.contains(&id)
            {
                to_start.push(id);
            }
            if !to_start.is_empty() {
                step(MakeSafeEvent::Step {
                    step: MakeSafeStep::StartInstances,
                });
            }
            let started = restart_users(&svc, report.id(), &name, to_start, &line).await;
            Ok(JobResult::MakeDatabaseSafe {
                database: made?,
                stopped,
                started,
            })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// The project's snapshot settings: its server, client tools, folders.
pub(super) async fn project_snapshots(
    svc: &Service,
    cfg: &GlobalConfig,
    ready: bool,
    config: &ProjectConfig,
    dir: &Path,
    timeout: std::time::Duration,
) -> ApiResult<Snapshots> {
    // Listing does not start a stopped container; changes do.
    let (target, conn) = svc.pg_target_and_connection(cfg, config, ready).await?;
    Ok(Snapshots {
        target,
        tools: pg_client(cfg, config, conn, timeout).await?,
        cwd: dir.to_path_buf(),
        env: config.env.clone(),
        backups_dir: dir.join(BACKUPS_DIR),
        filestore_root: dir.join(DATA_DIR).join(FILESTORE_DIR),
        timeout,
    })
}

/// Instances to stop before a snapshot job on `database`; refused with
/// `database_in_use` unless `stop` is set.
fn users_to_stop(
    svc: &Service,
    config: &ProjectConfig,
    database: &str,
    stop: bool,
) -> ApiResult<Vec<OnDatabase>> {
    let users = svc.instances_on(config, database)?;
    if !users.is_empty() && !stop {
        return Err(SnapshotError::InUse {
            name: database.to_owned(),
            instances: users.into_iter().map(|u| u.instance).collect(),
        }
        .into());
    }
    Ok(users)
}

/// Takes or restores a snapshot.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRequest {
    /// Stop the project's instances running on the database first (and
    /// start those run by OdHive again afterwards). Without it, running
    /// instances refuse with `database_in_use`.
    #[serde(default)]
    pub stop_instances: bool,
}

/// Starts taking a snapshot of a database the project lists: an instant
/// restore point `<database>__snap_<YYYYMMDDHHMMSS>` (UTC). PostgreSQL
/// copies the database with it as a template (other sessions on it are
/// ended), the copy is hidden from Odoo and locked, and the filestore is
/// hard-linked into `backups/snapshots/<snapshot>/`. Instances of the
/// project running on it are refused with `database_in_use` unless
/// `stop_instances` is set. Database names longer than 42 characters
/// cannot be snapshotted. Follow the job with `/jobs/{id}` or the
/// WebSocket; a failed or cancelled snapshot leaves nothing.
#[utoipa::path(operation_id = "snapshot_project_database", post, path = "/projects/{name}/databases/{database}/snapshot", tag = "databases",
    request_body = SnapshotRequest,
    params(
        ("name" = String, Path, description = "Project name"),
        ("database" = String, Path, description = "Database to snapshot"),
    ),
    responses(
        (status = ACCEPTED, description = "Snapshot started", body = Job),
        (status = BAD_REQUEST, description = "Invalid or too long name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, or the project does not list this database", body = ErrorBody),
        (status = CONFLICT, description = "Instances run on the database, a job works on it, the project is being set up, or the PostgreSQL client tools are missing", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn snapshot(
    State(svc): State<Service>,
    Params((name, database)): Params<(String, String)>,
    Body(req): Body<SnapshotRequest>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    odhive_core::names::validate_db_name(&database).map_err(SnapshotError::from)?;
    if database.len() > db::MAX_SNAPSHOT_SOURCE_LEN {
        return Err(SnapshotError::TooLong(database).into());
    }
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    svc.ensure_database_idle(&name, &database)?;
    let config = &project.config;
    let snaps = project_snapshots(
        &svc,
        &cfg,
        true,
        config,
        project.dir(),
        svc.env_options().timeout,
    )
    .await?;
    if !lists(&svc, config, &snaps.target, &database).await? {
        return Err(SnapshotError::NotFound(database).into());
    }
    let users = users_to_stop(&svc, config, &database, req.stop_instances)?;
    let kind = JobKind::SnapshotDatabase {
        project: name.clone(),
        database: database.clone(),
    };
    let job_svc = svc.clone();
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let svc = job_svc;
            let step = |e: SnapshotEvent| report.step(JobStep::SnapshotDatabase(e));
            let line = |line: String| step(SnapshotEvent::Output { line });
            if !users.is_empty() {
                step(SnapshotEvent::Step {
                    step: SnapshotStep::StopInstances,
                });
            }
            let (stopped, to_restart) = stop_users(&svc, &name, &users, &line).await?;
            let taken = snaps.take(&database, &step).await;
            if !to_restart.is_empty() {
                step(SnapshotEvent::Step {
                    step: SnapshotStep::RestartInstances,
                });
            }
            let restarted = restart_users(&svc, report.id(), &name, to_restart, &line).await;
            Ok(JobResult::SnapshotDatabase {
                snapshot: taken?,
                stopped,
                restarted,
            })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Lists the project's snapshots, newest first. `broken` ones lost their
/// PostgreSQL copy (dropped outside OdHive) and can only be deleted.
#[utoipa::path(operation_id = "list_project_snapshots", get, path = "/projects/{name}/snapshots", tag = "databases",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = Vec<db::Snapshot>),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "The PostgreSQL client tools are missing", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn list_snapshots(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<Vec<db::Snapshot>>> {
    let (cfg, project) = svc.project(&name)?;
    let snaps = project_snapshots(
        &svc,
        &cfg,
        false,
        &project.config,
        project.dir(),
        svc.env_options().timeout,
    )
    .await?;
    Ok(Json(snaps.list().await?))
}

/// Starts putting a database back as the snapshot has it, with its
/// filestore. The snapshot is copied first; only then is the database
/// dropped (other sessions ended) and the copy put in its place, so a
/// failure before that changes nothing. Everything done in the database
/// since the snapshot is lost; the snapshot itself is kept. Works for a
/// database deleted since. Instances of the project running on it are
/// refused with `database_in_use` unless `stop_instances` is set; those are
/// started again afterwards unless the restored database looks like
/// production (the production check of a start), which the job's output
/// says.
#[utoipa::path(operation_id = "restore_project_snapshot", post, path = "/projects/{name}/snapshots/{snapshot}/restore", tag = "databases",
    request_body = SnapshotRequest,
    params(
        ("name" = String, Path, description = "Project name"),
        ("snapshot" = String, Path, description = "Snapshot name"),
    ),
    responses(
        (status = ACCEPTED, description = "Restore started", body = Job),
        (status = BAD_REQUEST, description = "Not a snapshot name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or snapshot", body = ErrorBody),
        (status = CONFLICT, description = "Instances run on the database, a job works on it, the project is being set up, or the PostgreSQL client tools are missing", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn restore_snapshot(
    State(svc): State<Service>,
    Params((name, snapshot)): Params<(String, String)>,
    Body(req): Body<SnapshotRequest>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let (database, _) = db::parse_snapshot_name(&snapshot)?;
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    svc.ensure_database_idle(&name, &database)?;
    let config = &project.config;
    let snaps = project_snapshots(
        &svc,
        &cfg,
        true,
        config,
        project.dir(),
        svc.env_options().timeout,
    )
    .await?;
    if !snaps
        .list()
        .await?
        .iter()
        .any(|s| s.name == snapshot && !s.broken)
    {
        return Err(SnapshotError::SnapshotNotFound(snapshot).into());
    }
    let users = users_to_stop(&svc, config, &database, req.stop_instances)?;
    let kind = JobKind::RestoreSnapshot {
        project: name.clone(),
        database,
        snapshot: snapshot.clone(),
    };
    let job_svc = svc.clone();
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let svc = job_svc;
            let step = |e: SnapshotEvent| report.step(JobStep::RestoreSnapshot(e));
            let line = |line: String| step(SnapshotEvent::Output { line });
            if !users.is_empty() {
                step(SnapshotEvent::Step {
                    step: SnapshotStep::StopInstances,
                });
            }
            let (stopped, to_restart) = stop_users(&svc, &name, &users, &line).await?;
            let restored = snaps.restore(&snapshot, &step).await;
            if !to_restart.is_empty() {
                step(SnapshotEvent::Step {
                    step: SnapshotStep::RestartInstances,
                });
            }
            let to_restart = still_safe(&svc, &name, to_restart, &line).await;
            let restarted = restart_users(&svc, report.id(), &name, to_restart, &line).await;
            Ok(JobResult::RestoreSnapshot {
                database: restored?,
                stopped,
                restarted,
            })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Deletes a snapshot of the project: its PostgreSQL copy and its folder in
/// `backups/snapshots/`. Refused while a job works on its database. The
/// database itself is not touched.
#[utoipa::path(operation_id = "delete_project_snapshot", delete, path = "/projects/{name}/snapshots/{snapshot}", tag = "databases",
    params(
        ("name" = String, Path, description = "Project name"),
        ("snapshot" = String, Path, description = "Snapshot name"),
    ),
    responses(
        (status = NO_CONTENT, description = "Deleted"),
        (status = BAD_REQUEST, description = "Not a snapshot name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or snapshot", body = ErrorBody),
        (status = CONFLICT, description = "A job works on the database, or the PostgreSQL client tools are missing", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn delete_snapshot(
    State(svc): State<Service>,
    Params((name, snapshot)): Params<(String, String)>,
) -> ApiResult<StatusCode> {
    let (database, _) = db::parse_snapshot_name(&snapshot)?;
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_database_idle(&name, &database)?;
    let snaps = project_snapshots(
        &svc,
        &cfg,
        true,
        &project.config,
        project.dir(),
        svc.env_options().timeout,
    )
    .await?;
    snaps.delete(&snapshot).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The client tools a project's database job runs: this machine's (from
/// `pg_path`, else the project's `PATH`, else the service's), or those in
/// its OdHive PostgreSQL container `conn` when these are missing or older
/// than its server ([`PgClient::choose`]).
async fn pg_client(
    cfg: &GlobalConfig,
    config: &ProjectConfig,
    conn: Option<PgConnection>,
    timeout: std::time::Duration,
) -> ApiResult<PgClient> {
    let path_var = config
        .env
        .0
        .get("PATH")
        .map(OsString::from)
        .or_else(|| std::env::var_os("PATH"));
    let local = PgTools::find(
        db::pg_path_option(&config.odoo_options).as_deref(),
        path_var.as_deref(),
        timeout,
    )
    .await;
    Ok(PgClient::choose(local, conn, &cfg.containers).await?)
}

/// A backup to make.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BackupDatabase {
    /// `zip` (default): Odoo's backup with `dump.sql`, the filestore and
    /// `manifest.json`. `dump`: a `pg_dump` custom-format archive only.
    #[serde(default)]
    pub format: BackupFormat,
}

/// Deletes the older OdHive backups of `database` past the newest `keep`,
/// telling `step` about each; a failure is an output line, not an error
/// (the new backup is made).
async fn prune(
    dir: &Path,
    database: &str,
    keep: u32,
    step: &impl Fn(db::BackupEvent),
) -> Vec<String> {
    let line = |line: String| step(db::BackupEvent::Output { line });
    let (dir, db_name) = (dir.to_path_buf(), database.to_owned());
    match tokio::task::spawn_blocking(move || db::prune_backups(&dir, &db_name, keep)).await {
        Ok(Ok(removed)) => {
            for file in &removed {
                line(format!(
                    "deleted old backup {file} (keeping the newest {keep})"
                ));
            }
            removed
        }
        Ok(Err(e)) => {
            line(format!("could not delete old backups: {e}"));
            Vec::new()
        }
        Err(e) => {
            line(format!("could not delete old backups: {e}"));
            Vec::new()
        }
    }
}

/// How many backups of each database the project keeps.
#[utoipa::path(operation_id = "get_backup_settings", get, path = "/projects/{name}/backup-settings", tag = "databases",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = BackupSettings),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn get_backup_settings(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<BackupSettings>> {
    let (_, project) = svc.project(&name)?;
    Ok(Json(project.config.backups))
}

/// Sets how many backups of each database the project keeps, saved as
/// `[backups] keep` in its `odhive.toml`. With `keep` set, each new backup
/// deletes the older ones OdHive made of the same database past the newest
/// `keep` (files OdHive did not name are never deleted); `null` keeps all.
/// Nothing is deleted until the next backup.
#[utoipa::path(operation_id = "put_backup_settings", put, path = "/projects/{name}/backup-settings", tag = "databases",
    request_body = BackupSettings,
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Saved", body = BackupSettings),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "A setup of the project runs", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "`keep` out of range", body = ErrorBody),
    ))]
pub(super) async fn put_backup_settings(
    State(svc): State<Service>,
    Params(name): Params<String>,
    Body(req): Body<BackupSettings>,
) -> ApiResult<Json<BackupSettings>> {
    req.validate()?;
    svc.edit_project(&name, move |c| {
        c.backups = req;
        Ok(())
    })
    .await?;
    Ok(Json(req))
}

/// Starts backing up a database the project lists into the project's
/// `backups/` folder, as `<database>_<YYYYMMDD>-<HHMMSS>.zip` or `.dump`
/// (UTC). A `zip` is Odoo's own backup (`odoo-bin db dump`: `dump.sql`,
/// `filestore/`, `manifest.json`), the file Odoo's database manager and
/// OdHive restore; a `dump` is `pg_dump --format=custom` without the
/// filestore. Instances may keep running: PostgreSQL dumps a consistent
/// snapshot. The file is checked, made private (`0600`) and only then put
/// in place; a failed or cancelled backup leaves nothing. Follow the job
/// with `/jobs/{id}` or the WebSocket.
#[utoipa::path(operation_id = "backup_project_database", post, path = "/projects/{name}/databases/{database}/backup", tag = "databases",
    request_body = BackupDatabase,
    params(
        ("name" = String, Path, description = "Project name"),
        ("database" = String, Path, description = "Database to back up"),
    ),
    responses(
        (status = ACCEPTED, description = "Backup started", body = Job),
        (status = BAD_REQUEST, description = "Invalid name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, or the project does not list this database", body = ErrorBody),
        (status = CONFLICT, description = "A job works on the database, the project has no venv or is being set up, or the PostgreSQL client tools are missing", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn backup(
    State(svc): State<Service>,
    Params((name, database)): Params<(String, String)>,
    Body(req): Body<BackupDatabase>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    odhive_core::names::validate_db_name(&database).map_err(BackupError::from)?;
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    svc.ensure_database_idle(&name, &database)?;
    let (community, _) = project.config.resolve_sources(&cfg)?;
    let dir = project.dir();
    let python = host_python(&project.config, dir)?;
    if req.format == BackupFormat::Zip && project.config.odoo.container {
        return Err(BackupError::ZipNeedsHostOdoo.into());
    }
    let config = &project.config;
    let (target, conn) = svc.pg_target_and_connection(&cfg, config, true).await?;
    let timeout = svc.env_options().timeout;
    let tools = pg_client(&cfg, config, conn, timeout).await?;
    db::check_backup_client(req.format, &tools)?;
    if !lists(&svc, config, &target, &database).await? {
        return Err(BackupError::NotFound(database).into());
    }
    let prepared = svc.prepare(&cfg, &project, &[]).await?;
    let odoo = odoo_command(python, &community.path, prepared, dir, config.env.clone())?;
    let backups_dir = dir.join(BACKUPS_DIR);
    let request = BackupRequest {
        database: database.clone(),
        format: req.format,
    };
    let kind = JobKind::BackupDatabase {
        project: name,
        database,
    };
    let keep = config.backups.keep;
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let step = |e| report.step(JobStep::BackupDatabase(e));
            let backup = db::backup(
                &target,
                &odoo,
                &tools,
                &request,
                &backups_dir,
                timeout,
                step,
            )
            .await?;
            let removed = match keep {
                Some(keep) => prune(&backups_dir, &request.database, keep, &step).await,
                None => Vec::new(),
            };
            Ok(JobResult::BackupDatabase { backup, removed })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Lists the backups in the project's `backups/` folder, newest first:
/// plain `.zip` and `.dump` files (links, folders and other files are left
/// out). `database` is set for files named by OdHive.
#[utoipa::path(operation_id = "list_project_backups", get, path = "/projects/{name}/backups", tag = "databases",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = Vec<Backup>),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn list_backups(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<Vec<Backup>>> {
    let (_, project) = svc.project(&name)?;
    let dir = project.dir().join(BACKUPS_DIR);
    let backups = tokio::task::spawn_blocking(move || db::list_backups(&dir))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(backups))
}

/// Downloads a backup file of the project (`Content-Disposition:
/// attachment`). Only plain files directly in `backups/` are served, never
/// through a link.
#[utoipa::path(operation_id = "download_project_backup", get, path = "/projects/{name}/backups/{file}", tag = "databases",
    params(
        ("name" = String, Path, description = "Project name"),
        ("file" = String, Path, description = "Backup file name"),
    ),
    responses(
        (status = OK, description = "The file", content_type = "application/octet-stream", body = Vec<u8>),
        (status = BAD_REQUEST, description = "Not a backup file name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or backup", body = ErrorBody),
    ))]
pub(super) async fn download_backup(
    State(svc): State<Service>,
    Params((name, file)): Params<(String, String)>,
) -> ApiResult<Response> {
    db::validate_backup_name(&file)?;
    let (_, project) = svc.project(&name)?;
    let dir = project.dir().join(BACKUPS_DIR);
    let (f, backup) = tokio::task::spawn_blocking(move || db::open_backup(&dir, &file))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    let content_type = match backup.format {
        BackupFormat::Zip => "application/zip",
        BackupFormat::Dump => "application/octet-stream",
    };
    let stream = tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(f));
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_LENGTH, backup.size.to_string()),
            // The name passed `validate_backup_name`: nothing to escape.
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", backup.file),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

/// Deletes a backup file of the project (a plain file in `backups/`).
#[utoipa::path(operation_id = "delete_project_backup", delete, path = "/projects/{name}/backups/{file}", tag = "databases",
    params(
        ("name" = String, Path, description = "Project name"),
        ("file" = String, Path, description = "Backup file name"),
    ),
    responses(
        (status = NO_CONTENT, description = "Deleted"),
        (status = BAD_REQUEST, description = "Not a backup file name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or backup", body = ErrorBody),
    ))]
pub(super) async fn delete_backup(
    State(svc): State<Service>,
    Params((name, file)): Params<(String, String)>,
) -> ApiResult<StatusCode> {
    db::validate_backup_name(&file)?;
    let (_, project) = svc.project(&name)?;
    let dir = project.dir().join(BACKUPS_DIR);
    tokio::task::spawn_blocking(move || db::delete_backup(&dir, &file))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(StatusCode::NO_CONTENT)
}

/// Streams the request body to a new private file at `path`, at most
/// `limits.max_bytes`, giving up after `limits.idle` without data.
async fn receive(body: axum::body::Body, path: &Path, limits: UploadLimits) -> ApiResult<u64> {
    use http_body_util::BodyExt;
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .await
        .map_err(|e| ApiError::internal(format!("cannot create {}: {e}", path.display())))?;
    let mut body = body;
    let mut total: u64 = 0;
    loop {
        let frame = match tokio::time::timeout(limits.idle, body.frame()).await {
            Err(_) => {
                return Err(ApiError::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "upload_timeout",
                    format!("no data received for {} s", limits.idle.as_secs()),
                ));
            }
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                return Err(ApiError::bad_request(
                    "upload_failed",
                    format!("the upload broke off: {e}"),
                ));
            }
            Ok(Some(Ok(frame))) => frame,
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        total += data.len() as u64;
        if total > limits.max_bytes {
            return Err(ApiError::body_too_large(limits.max_bytes));
        }
        file.write_all(&data)
            .await
            .map_err(|e| ApiError::internal(format!("cannot write the upload: {e}")))?;
    }
    file.flush()
        .await
        .map_err(|e| ApiError::internal(format!("cannot write the upload: {e}")))?;
    Ok(total)
}

/// The project's venv Python on this machine, refused when missing. A
/// project whose Odoo runs in a container has none here: `launch::prepare`
/// checks its venv volume instead.
pub(super) fn host_python(config: &ProjectConfig, dir: &Path) -> Result<PathBuf, ApiError> {
    let python = venv_python(&dir.join(VENV_DIR));
    if !config.odoo.container && !python.is_file() {
        return Err(launch::LaunchError::NoVenv(dir.join(VENV_DIR), config.name.clone()).into());
    }
    Ok(python)
}

/// How a database tool runs the project's `odoo-bin`: with the venv Python
/// on this machine, or in the project's tool container when its Odoo runs in
/// a container (`prepared` then says where).
pub(super) fn odoo_command(
    python: PathBuf,
    community: &Path,
    prepared: launch::Prepared,
    dir: &Path,
    env: EnvVars,
) -> Result<OdooCommand, ApiError> {
    match prepared.odoo_tools {
        Some(tools) => OdooCommand::in_container(tools, dir.to_path_buf(), env)
            .map_err(|e| ApiError::from(launch::LaunchError::from(e))),
        None => Ok(OdooCommand {
            python,
            odoo_bin: community.join("odoo-bin"),
            conf: prepared.conf,
            cwd: dir.to_path_buf(),
            env,
            container: None,
        }),
    }
}
