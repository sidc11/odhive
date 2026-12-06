//! `/containers`: PostgreSQL servers OdHive runs in Docker / Podman.
//!
//! The feature is off by default (`[containers] enabled` in `config.toml`);
//! while it is off no route here touches the engine socket. Only containers
//! carrying OdHive's labels are listed or changed
//! ([`odhive_core::container::postgres`] checks them before every change).

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use odhive_core::config::GlobalConfig;
use odhive_core::container::postgres::{self, CreateSpec, PgContainer};
use odhive_core::container::{ContainerError, Engine, EngineKind};
use odhive_core::project::ProjectConfig;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Body, Params};
use crate::jobs::{Job, JobKind, JobResult};
use crate::service::Service;

/// One OdHive PostgreSQL container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ContainerView {
    /// OdHive name (the engine's container is `odhive-pg-<name>`).
    #[schema(example = "pg17")]
    pub name: String,
    /// PostgreSQL major version.
    #[schema(example = 17)]
    pub major: Option<u16>,
    /// Engine state: `created`, `running`, `exited`, …
    #[schema(example = "running")]
    pub state: String,
    /// Whether PostgreSQL runs.
    pub running: bool,
    /// Port on `127.0.0.1`.
    #[schema(example = 15432)]
    pub port: Option<u16>,
    /// Every published port is on `127.0.0.1` only (OdHive refuses to start
    /// it otherwise).
    pub loopback_only: bool,
    /// Data volume.
    #[schema(example = "odhive-pg-pg17-data")]
    pub volume: String,
    /// Bytes the data volume uses, when the engine reported it.
    pub size: Option<u64>,
    /// Projects set to use it, by name.
    pub projects: Vec<String>,
}

impl ContainerView {
    fn of(c: PgContainer, size: Option<u64>, projects: Vec<String>) -> Self {
        Self {
            running: c.is_running(),
            name: c.name,
            major: c.major,
            state: c.state,
            port: c.port,
            loopback_only: c.loopback_only,
            volume: c.volume,
            size,
            projects,
        }
    }
}

/// The engine OdHive talks to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EngineView {
    /// `podman` or `docker`.
    #[schema(example = "podman")]
    pub kind: String,
    /// Engine version.
    #[schema(example = "5.3.1")]
    pub version: String,
    /// Whether it runs as this user (`null` when the socket was set by hand).
    pub rootless: Option<bool>,
    /// API socket.
    pub socket: String,
}

/// A PostgreSQL version OdHive can run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PgVersion {
    /// Major version.
    #[schema(example = 17)]
    pub major: u16,
    /// The one offered first.
    pub default: bool,
}

/// An Odoo series OdHive can run in a container, with the image's Python.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OdooImageView {
    /// Odoo major version.
    #[schema(example = 19)]
    pub odoo_major: u8,
    /// Python in the image.
    #[schema(example = "3.12")]
    pub python: String,
}

/// PostgreSQL in a container: whether it is on, the engine and OdHive's
/// containers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Containers {
    /// The feature is on (`[containers] enabled`). While off, nothing else
    /// is filled and the engine is never contacted.
    pub enabled: bool,
    /// The engine, when it answered.
    pub engine: Option<EngineView>,
    /// Why the engine could not be used (`engine_unavailable`,
    /// `engine_error`); the Environment check has the fix.
    pub problem: Option<ErrorBody>,
    /// Versions a new container can have.
    pub versions: Vec<PgVersion>,
    /// Odoo series a project can run in a container (**Run Odoo in a
    /// container**), with their Python. Filled while the feature is off too.
    pub odoo_images: Vec<OdooImageView>,
    /// OdHive's PostgreSQL containers, by name.
    pub containers: Vec<ContainerView>,
}

/// Turns PostgreSQL in a container on or off.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ContainerSwitch {
    /// On: OdHive may talk to Docker / Podman. Off: it never does.
    pub enabled: bool,
}

/// A container to create.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateContainer {
    /// Name (same rule as project names).
    #[schema(example = "pg17")]
    pub name: String,
    /// PostgreSQL major version (see `versions`); omitted = the default.
    #[serde(default)]
    #[schema(example = 17)]
    pub major: Option<u16>,
    /// Port on `127.0.0.1`; omitted = the first free one from 15432.
    #[serde(default)]
    pub port: Option<u16>,
}

/// How to remove a container.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveContainer {
    /// Keep the data volume (and password) so a container of the same name
    /// and version picks it up again.
    pub keep_data: bool,
    /// The container's name, typed by the user; required when the data
    /// goes too.
    #[serde(default)]
    pub confirm: Option<String>,
}

/// A removed container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RemovedContainer {
    /// Name.
    pub name: String,
    /// Whether the data volume was kept.
    pub data_kept: bool,
}

fn versions() -> Vec<PgVersion> {
    postgres::IMAGES
        .iter()
        .map(|i| PgVersion {
            major: i.major,
            default: i.major == postgres::DEFAULT_MAJOR,
        })
        .collect()
}

fn odoo_images() -> Vec<OdooImageView> {
    odhive_core::container::odoo::IMAGES
        .iter()
        .map(|i| OdooImageView {
            odoo_major: i.odoo_major,
            python: i.python_label(),
        })
        .collect()
}

/// Projects set to use each container, by container name. Projects whose
/// files cannot be read are left out.
fn projects_on(cfg: &GlobalConfig) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in &cfg.projects {
        if let Ok(p) = ProjectConfig::load(&entry.path)
            && let Some(c) = p.postgres.container
        {
            out.entry(c).or_default().push(entry.name.clone());
        }
    }
    out
}

pub(super) async fn engine(cfg: &GlobalConfig) -> ApiResult<Engine> {
    Ok(Engine::connect(&cfg.containers).await?)
}

fn kind_name(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Podman => "podman",
        EngineKind::Docker => "docker",
    }
}

async fn view_all(svc: &Service) -> ApiResult<Containers> {
    let cfg = svc.config()?;
    let mut out = Containers {
        enabled: cfg.containers.enabled,
        engine: None,
        problem: None,
        versions: versions(),
        odoo_images: odoo_images(),
        containers: Vec::new(),
    };
    if !cfg.containers.enabled {
        return Ok(out);
    }
    let engine = match Engine::connect(&cfg.containers).await {
        Ok(e) => e,
        Err(e) => {
            out.problem = Some(ApiError::from(e).body());
            return Ok(out);
        }
    };
    let list = match postgres::list(&engine).await {
        Ok(l) => l,
        Err(e) => {
            out.problem = Some(ApiError::from(e).body());
            return Ok(out);
        }
    };
    if let Ok(v) = engine.version().await {
        out.engine = Some(EngineView {
            kind: kind_name(v.kind).to_owned(),
            version: v.version,
            rootless: engine.rootless(),
            socket: engine.socket().display().to_string(),
        });
    }
    // Sizes are a nice-to-have: the engine may be slow to add them up.
    let sizes = postgres::volume_sizes(&engine).await.unwrap_or_default();
    let mut users = projects_on(&cfg);
    out.containers = list
        .into_iter()
        .map(|c| {
            let size = sizes.get(&c.volume).copied();
            let projects = users.remove(&c.name).unwrap_or_default();
            ContainerView::of(c, size, projects)
        })
        .collect();
    Ok(out)
}

async fn view_one(svc: &Service, engine: &Engine, c: PgContainer) -> ApiResult<ContainerView> {
    let cfg = svc.config()?;
    let projects = projects_on(&cfg).remove(&c.name).unwrap_or_default();
    let size = postgres::volume_sizes(engine)
        .await
        .ok()
        .and_then(|s| s.get(&c.volume).copied());
    Ok(ContainerView::of(c, size, projects))
}

/// `404 unknown_container` unless OdHive PostgreSQL `name` exists (the
/// feature must be on and the engine reachable).
pub(super) async fn ensure_exists(svc: &Service, name: &str) -> ApiResult<()> {
    let cfg = svc.config()?;
    let engine = engine(&cfg).await?;
    postgres::get(&engine, name).await?;
    Ok(())
}

/// `409 container_in_use` while an instance of a project on container
/// `name` runs or one of their databases is being worked on.
fn ensure_unused(svc: &Service, cfg: &GlobalConfig, name: &str) -> ApiResult<()> {
    let projects = projects_on(cfg).remove(name).unwrap_or_default();
    let mut running = Vec::new();
    for p in &projects {
        svc.ensure_no_database_job(p)?;
        running.extend(svc.running_instances(p)?);
    }
    if running.is_empty() {
        Ok(())
    } else {
        Err(ApiError::conflict(
            "container_in_use",
            format!(
                "stop the instances using {name} first: {}",
                running.join(", ")
            ),
        ))
    }
}

/// Whether PostgreSQL in a container is on, the engine, and OdHive's
/// PostgreSQL containers with their state, version, port, data size and
/// the projects using them. While the feature is off the engine is not
/// contacted; when it cannot be reached, `problem` says why.
#[utoipa::path(operation_id = "list_containers", get, path = "/containers", tag = "containers",
    responses(
        (status = OK, description = "Success", body = Containers),
        (status = INTERNAL_SERVER_ERROR, description = "Config unreadable", body = ErrorBody),
    ))]
pub(super) async fn list(State(svc): State<Service>) -> ApiResult<Json<Containers>> {
    Ok(Json(view_all(&svc).await?))
}

/// Turns PostgreSQL in a container on or off (`[containers] enabled` in
/// `config.toml`; the engine choice and socket are kept). Answers like
/// `GET /containers`. Projects set to a container cannot reach it while
/// the feature is off.
#[utoipa::path(operation_id = "switch_containers", put, path = "/containers/settings", tag = "containers",
    request_body = ContainerSwitch,
    responses(
        (status = OK, description = "Saved", body = Containers),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
    ))]
pub(super) async fn switch(
    State(svc): State<Service>,
    Body(req): Body<ContainerSwitch>,
) -> ApiResult<Json<Containers>> {
    svc.edit_config(|cfg| {
        cfg.containers.enabled = req.enabled;
        Ok(())
    })
    .await?;
    Ok(Json(view_all(&svc).await?))
}

/// Creates OdHive PostgreSQL `name` in the background: pulls the pinned
/// official image when needed (this can take minutes), creates its data
/// volume (or reuses one kept from the same name and version) and the
/// container, published on `127.0.0.1` only. It is not started; projects
/// using it start it when they need it.
#[utoipa::path(operation_id = "create_container", post, path = "/containers", tag = "containers",
    request_body = CreateContainer,
    responses(
        (status = ACCEPTED, description = "Started; the job's result is the container", body = Job),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = CONFLICT, description = "The feature is off, or the same container is being created", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "Bad name, version or port", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "Docker / Podman cannot be reached", body = ErrorBody),
    ))]
pub(super) async fn create(
    State(svc): State<Service>,
    Body(req): Body<CreateContainer>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let spec = CreateSpec {
        name: req.name,
        major: req.major.unwrap_or(postgres::DEFAULT_MAJOR),
        port: req.port,
    };
    odhive_core::names::validate_project_name(&spec.name)
        .map_err(|e| ApiError::from(ContainerError::Invalid(e.to_string())))?;
    if postgres::image(spec.major).is_none() {
        let known: Vec<String> = postgres::IMAGES
            .iter()
            .map(|i| i.major.to_string())
            .collect();
        return Err(ContainerError::Invalid(format!(
            "PostgreSQL {} is not offered (choose {})",
            spec.major,
            known.join(", ")
        ))
        .into());
    }
    let cfg = svc.config()?;
    let engine = engine(&cfg).await?;
    let data_dir = svc.paths().data_dir.clone();
    let kind = JobKind::CreateContainer {
        name: spec.name.clone(),
    };
    let job_svc = svc.clone();
    let job = svc.jobs().spawn(kind, move |_report| {
        Box::pin(async move {
            let c = postgres::create(&engine, &data_dir, &spec).await?;
            let container = view_one(&job_svc, &engine, c).await?;
            Ok(JobResult::CreateContainer { container })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// Starts OdHive PostgreSQL `name` (already running is fine). A container
/// publishing a port beyond `127.0.0.1` is refused.
#[utoipa::path(operation_id = "start_container", post, path = "/containers/{name}/start", tag = "containers",
    params(("name" = String, Path, description = "Container name")),
    responses(
        (status = OK, description = "Started", body = ContainerView),
        (status = NOT_FOUND, description = "No such container", body = ErrorBody),
        (status = CONFLICT, description = "The feature is off, or the container is not OdHive's", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "Not published on loopback only", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "Docker / Podman cannot be reached", body = ErrorBody),
    ))]
pub(super) async fn start(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<ContainerView>> {
    let cfg = svc.config()?;
    let engine = engine(&cfg).await?;
    let c = postgres::start(&engine, &name).await?;
    Ok(Json(view_one(&svc, &engine, c).await?))
}

/// Stops OdHive PostgreSQL `name` (already stopped is fine). Refused while
/// an instance of a project using it runs.
#[utoipa::path(operation_id = "stop_container", post, path = "/containers/{name}/stop", tag = "containers",
    params(("name" = String, Path, description = "Container name")),
    responses(
        (status = OK, description = "Stopped", body = ContainerView),
        (status = NOT_FOUND, description = "No such container", body = ErrorBody),
        (status = CONFLICT, description = "The feature is off, the container is in use or not OdHive's", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "Docker / Podman cannot be reached", body = ErrorBody),
    ))]
pub(super) async fn stop(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<ContainerView>> {
    let cfg = svc.config()?;
    let engine = engine(&cfg).await?;
    ensure_unused(&svc, &cfg, &name)?;
    let c = postgres::stop(&engine, &name).await?;
    Ok(Json(view_one(&svc, &engine, c).await?))
}

/// Removes OdHive PostgreSQL `name`. With `keep_data` its volume and
/// password stay (creating it again with the same version picks them up);
/// without, they go too and `confirm` must be the name. Refused while an
/// instance of a project using it runs. Projects set to it keep the
/// setting and cannot reach PostgreSQL until it is created again.
#[utoipa::path(operation_id = "remove_container", delete, path = "/containers/{name}", tag = "containers",
    params(("name" = String, Path, description = "Container name")),
    request_body = RemoveContainer,
    responses(
        (status = OK, description = "Removed", body = RemovedContainer),
        (status = BAD_REQUEST, description = "Not confirmed", body = ErrorBody),
        (status = NOT_FOUND, description = "No such container", body = ErrorBody),
        (status = CONFLICT, description = "The feature is off, the container is in use or not OdHive's", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "Docker / Podman cannot be reached", body = ErrorBody),
    ))]
pub(super) async fn remove(
    State(svc): State<Service>,
    Params(name): Params<String>,
    Body(req): Body<RemoveContainer>,
) -> ApiResult<Json<RemovedContainer>> {
    if !req.keep_data && req.confirm.as_deref() != Some(name.as_str()) {
        return Err(ApiError::bad_request(
            "not_confirmed",
            format!("type {name} to remove it with its data"),
        ));
    }
    let cfg = svc.config()?;
    let engine = engine(&cfg).await?;
    ensure_unused(&svc, &cfg, &name)?;
    if svc
        .jobs()
        .running(&JobKind::CreateContainer { name: name.clone() })
        .is_some()
    {
        return Err(ApiError::conflict(
            "job_running",
            format!("{name} is being created"),
        ));
    }
    postgres::remove(&engine, &svc.paths().data_dir, &name, req.keep_data).await?;
    Ok(Json(RemovedContainer {
        name,
        data_kept: req.keep_data,
    }))
}
