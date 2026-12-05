//! `/odoo-containers`: every project's Odoo in Docker / Podman (M18) — its
//! instance and tool containers and its venv volume — and removing or
//! rebuilding them for one project.
//!
//! Off while `[containers] enabled` is off: nothing here touches the engine
//! socket then. Only containers and volumes carrying OdHive's labels for
//! the Odoo role are listed or removed
//! ([`odhive_core::container::odoo::overview`] checks them).

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use odhive_core::config::GlobalConfig;
use odhive_core::container::odoo::{self, OdooContainer, ProjectOdoo};
use odhive_core::container::{ContainerError, Engine};
use odhive_core::names::validate_project_name;
use odhive_core::project::ProjectConfig;
use odhive_core::setup::{self, EnvOptions};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::Params;
use super::error::{ApiError, ApiResult, ErrorBody};
use crate::jobs::{Job, JobKind, JobResult, JobStep};
use crate::service::Service;

/// One Odoo container of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OdooContainerView {
    /// Engine container name.
    #[schema(example = "odhive-odoo-shop-main")]
    pub name: String,
    /// Instance id; `null` for the project's tool container (setup,
    /// installs, database tools).
    #[schema(example = "main")]
    pub instance: Option<String>,
    /// Engine state: `created`, `running`, `exited`, …
    #[schema(example = "running")]
    pub state: String,
    /// Whether it runs.
    pub running: bool,
    /// Odoo's HTTP port on `127.0.0.1`, when published.
    #[schema(example = 8069)]
    pub http_port: Option<u16>,
    /// Every published port is on `127.0.0.1` only.
    pub loopback_only: bool,
}

impl From<OdooContainer> for OdooContainerView {
    fn from(c: OdooContainer) -> Self {
        Self {
            running: c.is_running(),
            name: c.name,
            instance: c.instance,
            state: c.state,
            http_port: c.http_port,
            loopback_only: c.loopback_only,
        }
    }
}

/// One project's Odoo in a container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OdooProjectView {
    /// Project name.
    #[schema(example = "shop")]
    pub project: String,
    /// The project is registered in OdHive.
    pub registered: bool,
    /// The project is set to run its Odoo in a container (`[odoo]
    /// container`).
    pub in_container: bool,
    /// Odoo major version.
    #[schema(example = 19)]
    pub odoo_major: Option<u8>,
    /// Python `major.minor` of the venv volume.
    #[schema(example = "3.12")]
    pub python: Option<String>,
    /// The venv volume, when setup made it.
    #[schema(example = "odhive-odoo-shop-venv")]
    pub venv: Option<String>,
    /// Bytes the venv volume uses, when the engine reported it.
    pub venv_size: Option<u64>,
    /// Instance containers, then the tool container.
    pub containers: Vec<OdooContainerView>,
}

/// Odoo in a container: whether the feature is on, and every project's
/// containers and venv volume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OdooContainers {
    /// Containers are on (`[containers] enabled`). While off, nothing else
    /// is filled and the engine is never contacted.
    pub enabled: bool,
    /// Why the engine could not be used; the Environment check has the
    /// fix.
    pub problem: Option<ErrorBody>,
    /// Projects with something on the engine or set to a container, by
    /// name.
    pub projects: Vec<OdooProjectView>,
}

/// What was removed for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RemovedOdooContainers {
    /// Project name.
    pub project: String,
    /// Containers removed, by name.
    pub containers: Vec<String>,
    /// Whether the venv volume was removed.
    pub venv_removed: bool,
}

/// Registered projects set to run Odoo in a container, and all registered
/// project names. Projects whose files cannot be read count as not set.
fn registered(cfg: &GlobalConfig) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut all = BTreeSet::new();
    let mut set = BTreeSet::new();
    for entry in &cfg.projects {
        all.insert(entry.name.clone());
        if ProjectConfig::load(&entry.path).is_ok_and(|p| p.odoo.container) {
            set.insert(entry.name.clone());
        }
    }
    (all, set)
}

fn views(
    found: Vec<ProjectOdoo>,
    cfg: &GlobalConfig,
    sizes: &BTreeMap<String, u64>,
) -> Vec<OdooProjectView> {
    let (all, set) = registered(cfg);
    let mut out: BTreeMap<String, OdooProjectView> = found
        .into_iter()
        .map(|p| {
            let venv = p.venv.map(|v| v.name);
            let view = OdooProjectView {
                registered: all.contains(&p.project),
                in_container: set.contains(&p.project),
                odoo_major: p.odoo_major,
                python: p.python,
                venv_size: venv.as_ref().and_then(|v| sizes.get(v).copied()),
                venv,
                containers: p.containers.into_iter().map(Into::into).collect(),
                project: p.project,
            };
            (view.project.clone(), view)
        })
        .collect();
    for name in set {
        out.entry(name.clone()).or_insert(OdooProjectView {
            project: name,
            registered: true,
            in_container: true,
            odoo_major: None,
            python: None,
            venv: None,
            venv_size: None,
            containers: Vec::new(),
        });
    }
    out.into_values().collect()
}

async fn view_all(svc: &Service) -> ApiResult<OdooContainers> {
    let cfg = svc.config()?;
    let mut out = OdooContainers {
        enabled: cfg.containers.enabled,
        problem: None,
        projects: Vec::new(),
    };
    if !cfg.containers.enabled {
        return Ok(out);
    }
    let found = match Engine::connect(&cfg.containers).await {
        Ok(engine) => match odoo::overview::overview(&engine).await {
            Ok(found) => {
                // Sizes are a nice-to-have: the engine may be slow to add
                // them up.
                let sizes = odoo::overview::venv_sizes(&engine)
                    .await
                    .unwrap_or_default();
                out.projects = views(found, &cfg, &sizes);
                return Ok(out);
            }
            Err(e) => e,
        },
        Err(e) => e,
    };
    out.problem = Some(ApiError::from(found).body());
    Ok(out)
}

/// Every project's Odoo containers (instances and the tool container) and
/// venv volume, with the projects set to run Odoo in a container that have
/// nothing on the engine yet. While containers are off the engine is not
/// contacted; when it cannot be reached, `problem` says why.
#[utoipa::path(operation_id = "list_odoo_containers", get, path = "/odoo-containers", tag = "containers",
    responses(
        (status = OK, description = "Success", body = OdooContainers),
        (status = INTERNAL_SERVER_ERROR, description = "Config unreadable", body = ErrorBody),
    ))]
pub(super) async fn list(State(svc): State<Service>) -> ApiResult<Json<OdooContainers>> {
    Ok(Json(view_all(&svc).await?))
}

/// Removes project `project`'s Odoo containers and its venv volume; the
/// image stays (projects of the same Odoo version share it). Refused while
/// an instance of the project runs, it is being set up, or one of its
/// databases is being worked on. The project keeps its setting: the next
/// setup makes the venv again. Nothing to remove is not an error.
#[utoipa::path(operation_id = "remove_odoo_containers", delete, path = "/odoo-containers/{project}", tag = "containers",
    params(("project" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Removed", body = RemovedOdooContainers),
        (status = CONFLICT, description = "Containers are off, or the project is in use", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "Bad project name, or its tool container is at work", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "Docker / Podman cannot be reached", body = ErrorBody),
    ))]
pub(super) async fn remove(
    State(svc): State<Service>,
    Params(project): Params<String>,
) -> ApiResult<Json<RemovedOdooContainers>> {
    validate_project_name(&project)
        .map_err(|e| ApiError::from(ContainerError::Invalid(e.to_string())))?;
    let cfg = svc.config()?;
    let engine = Engine::connect(&cfg.containers).await?;
    svc.ensure_not_setting_up(&project)?;
    ensure_idle(&svc, &project)?;
    let removed = odoo::overview::remove_project(&engine, &project).await?;
    Ok(Json(RemovedOdooContainers {
        project,
        containers: removed.containers,
        venv_removed: removed.venv,
    }))
}

/// `409` while a database job works on `project` or one of its instances
/// runs.
fn ensure_idle(svc: &Service, project: &str) -> ApiResult<()> {
    svc.ensure_no_database_job(project)?;
    let running = svc.running_instances(project)?;
    if running.is_empty() {
        return Ok(());
    }
    Err(ApiError::conflict(
        "odoo_container_in_use",
        format!(
            "stop the instances of {project} first: {}",
            running.join(", ")
        ),
    ))
}

/// Starts rebuilding project `project`'s Odoo container as a setup job:
/// its Odoo containers and venv volume are removed, the image is built
/// again without the engine's cache (system packages fetched fresh), and
/// the venv and requirements are installed again. Follow it with
/// `/jobs/{id}` or the WebSocket. Refused unless the project runs Odoo in a
/// container and containers are on, and while one of its instances runs,
/// it is being set up, or one of its databases is being worked on. Other
/// projects of the same Odoo version use the new image from their next
/// start.
#[utoipa::path(operation_id = "rebuild_odoo_container", post, path = "/odoo-containers/{project}/rebuild", tag = "containers",
    params(("project" = String, Path, description = "Project name")),
    responses(
        (status = ACCEPTED, description = "Rebuild started", body = Job),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "Containers are off, the project runs Odoo on this machine, or it is in use", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "Bad project name", body = ErrorBody),
    ))]
pub(super) async fn rebuild(
    State(svc): State<Service>,
    Params(project): Params<String>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    validate_project_name(&project)
        .map_err(|e| ApiError::from(ContainerError::Invalid(e.to_string())))?;
    let (cfg, mut loaded) = svc.project(&project)?;
    if !loaded.config.odoo.container {
        return Err(setup::SetupError::NotInContainer(project).into());
    }
    if !cfg.containers.enabled {
        return Err(ContainerError::Disabled.into());
    }
    loaded.config.resolve_sources(&cfg)?;
    ensure_idle(&svc, &project)?;
    let opts = EnvOptions {
        python: None,
        discover: svc.discover_options().clone(),
        recreate: false,
        install: true,
        rebuild_image: true,
    };
    let kind = JobKind::Setup { project };
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let report = setup::setup_env(&cfg, &mut loaded, &opts, |e| {
                report.step(JobStep::Setup(e));
            })
            .await?;
            Ok(JobResult::Setup { report })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}
