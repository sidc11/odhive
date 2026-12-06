//! `/projects/{name}/preset`: project presets (M21).
//!
//! Export (`GET /projects/{name}/preset`) builds the project's preset with
//! [`odhive_core::preset::export`] and returns the file's text and what was
//! left out. Review (`POST /presets/review`) reads a preset someone sent
//! (untrusted text) and lists everything importing it would do on this
//! machine, with [`odhive_core::preset::review`]; it runs, clones and
//! writes nothing. Export only reads: `odhive.toml`, the venv's `pyvenv.cfg`, each
//! addons repository's branch and remote URL (git reads its configuration,
//! it never contacts the remote) and, for a project on an OdHive PostgreSQL
//! container, the container's major version from the engine. Secrets,
//! paths and this machine's settings never reach the text; the left-out
//! list names options by key only.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use odhive_core::container::postgres::{self, CreateSpec};
use odhive_core::feature::repo::Git;
use odhive_core::launch::LoadedProject;
use odhive_core::preset::export::{LeftOut, build, gather};
use odhive_core::preset::import::{
    ImportError, ImportEvent, Imported, apply, clone_repo, python_for,
};
use odhive_core::preset::repo::{self, RepoPreset};
use odhive_core::preset::review::{ImportReview, ImportStep, REPOS_DIR, review as review_preset};
use odhive_core::preset::{OdooRun, PRESET_FILE, PostgresRun, Preset, PresetError, parse, to_toml};
use odhive_core::project::{DEFAULT_INSTANCE, Instance};
use odhive_core::python::discover;
use odhive_core::setup::{self, EnvOptions, NewProject};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::error::{ApiError, ApiResult, ErrorBody};
use super::features::GIT;
use super::{Body, Params};
use crate::jobs::{Job, JobKind, JobResult, JobStep};
use crate::service::Service;

/// A project's exported preset.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PresetExport {
    /// Suggested file name (`odhive-preset.toml`).
    pub file_name: String,
    /// The preset file's text (TOML). Holds no secret and no path of this
    /// machine.
    pub content: String,
    /// What the preset does not carry, and why, in the order the project
    /// lists it. Options are named by key, never by value.
    pub left_out: Vec<LeftOut>,
}

impl From<PresetError> for ApiError {
    fn from(e: PresetError) -> Self {
        Self::conflict("preset_refused", e.to_string())
    }
}

/// Exports the project's setup as a preset: Odoo version and edition,
/// where Odoo and PostgreSQL run, Python, addons repositories (git URL and
/// branch), `odoo.conf` options minus secrets, paths and this machine's
/// settings, Smart Reload mode and mail catcher. Reads only.
#[utoipa::path(operation_id = "export_project_preset", get, path = "/projects/{name}/preset", tag = "presets",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = PresetExport),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "The project's sources are missing, or the preset breaks a limit of the format (`preset_refused`)", body = ErrorBody),
    ))]
pub(super) async fn export(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<PresetExport>> {
    let (cfg, project) = svc.project(&name)?;
    let config = &project.config;
    let (community, enterprise) = config.resolve_sources(&cfg)?;
    let postgres_major = if config.postgres.container.is_some() {
        match svc.pg_target_and_connection(&cfg, config, false).await {
            Ok((_, conn)) => conn.and_then(|c| c.major),
            Err(e) => {
                tracing::debug!(project = %name, "preset export: PostgreSQL version unknown: {e}");
                None
            }
        }
    } else {
        None
    };
    let facts = gather(
        &Git::new(GIT),
        project.dir(),
        config,
        community,
        enterprise.is_some(),
        postgres_major,
    )
    .await;
    let exported = build(config, &facts)?;
    Ok(Json(PresetExport {
        file_name: PRESET_FILE.to_owned(),
        content: to_toml(&exported.preset)?,
        left_out: exported.left_out,
    }))
}

/// Presets committed in the project's addons repositories
/// (`.odhive/preset.toml`), offered as a start for a new project. Each
/// repository is listed once, only when it holds a preset; one that cannot
/// be offered (a link, too large, refused by the preset rules) carries
/// `problem` instead of its text. Reads those files only: nothing is run,
/// reviewed or imported. The text is untrusted and goes through the normal
/// review (`POST /presets/review`) before anything happens.
#[utoipa::path(operation_id = "list_repo_presets", get, path = "/projects/{name}/repo-presets", tag = "presets",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = Vec<RepoPreset>),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn repo_presets(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<Vec<RepoPreset>>> {
    let (_, project) = svc.project(&name)?;
    let dirs = project.config.resolved_addons_paths(project.dir());
    let found = tokio::task::spawn_blocking(move || repo::find(&dirs))
        .await
        .map_err(|e| ApiError::internal(format!("repository presets: {e}")))?;
    Ok(Json(found))
}

/// A preset to review before importing it.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetReviewRequest {
    /// The preset file's text (TOML), as received; untrusted.
    pub content: String,
    /// Project name to create; omitted = the preset's `name`.
    #[serde(default)]
    pub name: Option<String>,
}

/// Reads a preset (untrusted) and lists everything importing it would do
/// on this machine: the project created and the sources it uses, each
/// repository cloned, containers created, the Python environment and
/// packages installed, options written. `blockers` names what must be
/// fixed first. Runs, clones and writes nothing; the import itself needs
/// the returned `fingerprint`, so it does exactly what was reviewed.
#[utoipa::path(operation_id = "review_preset", post, path = "/presets/review", tag = "presets",
    request_body = PresetReviewRequest,
    responses(
        (status = OK, description = "What the import would do", body = ImportReview),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The preset or the name is refused (`preset_refused`)", body = ErrorBody),
    ))]
pub(super) async fn review(
    State(svc): State<Service>,
    Body(req): Body<PresetReviewRequest>,
) -> ApiResult<Json<ImportReview>> {
    let refused = |e: PresetError| ApiError::invalid("preset_refused", e.to_string());
    let preset = parse(&req.content).map_err(refused)?;
    let cfg = svc.config()?;
    let projects_dir = svc.workspace().projects_dir();
    let reviewed =
        review_preset(&preset, req.name.as_deref(), &cfg, &projects_dir).map_err(refused)?;
    Ok(Json(reviewed))
}

/// A reviewed preset to import.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetImportRequest {
    /// The preset file's text (TOML), as reviewed; untrusted.
    pub content: String,
    /// Project name, as reviewed; omitted = the preset's `name`.
    #[serde(default)]
    pub name: Option<String>,
    /// `fingerprint` of the review the developer confirmed. The preset is
    /// reviewed again here; a different fingerprint means it changed and
    /// nothing runs.
    pub fingerprint: String,
    /// Set up the Python environment (or Odoo container) and install
    /// Odoo's packages at the end; `false` leaves that for later (project
    /// page or `odhive setup`). Default `true`.
    #[serde(default = "yes")]
    pub setup: bool,
}

const fn yes() -> bool {
    true
}

/// Imports a preset the developer reviewed (`POST /presets/review`) and
/// confirmed. The preset is checked and reviewed again; it runs only when
/// its fingerprint is the confirmed one and nothing blocks it. The job then
/// does what the review listed, in order: finds the preset's Python,
/// creates (or reuses) the OdHive PostgreSQL container of its version,
/// clones each repository (hardened `git clone`: no hooks, no submodules,
/// `https` / `ssh` only) into a hidden folder, creates and registers the
/// project with the repositories as addons paths and the preset's options
/// and development settings, then sets it up. A failure before the project
/// is created leaves nothing behind.
#[utoipa::path(operation_id = "import_preset", post, path = "/presets/import", tag = "presets",
    request_body = PresetImportRequest,
    responses(
        (status = ACCEPTED, description = "Import started; the job's result is what was made", body = Job),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = CONFLICT, description = "The preset changed since the review (`preset_changed`), something blocks it (`preset_blocked`), or the same import runs", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The preset or the name is refused (`preset_refused`)", body = ErrorBody),
    ))]
pub(super) async fn import(
    State(svc): State<Service>,
    Body(req): Body<PresetImportRequest>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let refused = |e: PresetError| ApiError::invalid("preset_refused", e.to_string());
    let preset = parse(&req.content).map_err(refused)?;
    let cfg = svc.config()?;
    let ws = svc.workspace().clone();
    let projects_dir = ws.projects_dir();
    let reviewed =
        review_preset(&preset, req.name.as_deref(), &cfg, &projects_dir).map_err(refused)?;
    if reviewed.fingerprint != req.fingerprint {
        return Err(ApiError::conflict(
            "preset_changed",
            "the preset or the name is not the one reviewed; review it again",
        ));
    }
    if !reviewed.blockers.is_empty() {
        return Err(ApiError::conflict(
            "preset_blocked",
            reviewed.blockers.join("; "),
        ));
    }
    let Some(ImportStep::CreateProject {
        name,
        community,
        enterprise,
        ..
    }) = reviewed.steps.first().cloned()
    else {
        return Err(ApiError::conflict(
            "preset_blocked",
            "choose a project name",
        ));
    };
    let plan = Plan {
        name: name.clone(),
        community,
        enterprise,
        preset,
        setup: req.setup,
    };
    let kind = JobKind::ImportPreset {
        project: name.clone(),
    };
    let job_svc = svc.clone();
    let job = svc.jobs().spawn(kind, move |report| {
        Box::pin(async move {
            let imported = run_import(&job_svc, plan, &|e| report.step(e)).await?;
            Ok(JobResult::ImportPreset { imported })
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// What a confirmed import does.
struct Plan {
    name: String,
    community: String,
    enterprise: Option<String>,
    preset: Preset,
    setup: bool,
}

/// The import job: see [`import`].
async fn run_import(
    svc: &Service,
    plan: Plan,
    step: &(dyn Fn(JobStep) + Send + Sync),
) -> ApiResult<Imported> {
    let Plan {
        name,
        community,
        enterprise,
        preset,
        setup,
    } = plan;
    let ev = |e: ImportEvent| step(JobStep::ImportPreset(e));

    // 1. Python of the preset (native Odoo only).
    let python = match (&preset.python, preset.odoo.run) {
        (Some(version), OdooRun::Native) => {
            let found = discover(svc.discover_options()).await;
            let interp = python_for(&found.interpreters, version)
                .ok_or_else(|| ImportError::NoPython(version.clone()))?;
            ev(ImportEvent::Python {
                version: version.clone(),
                path: interp.path.display().to_string(),
            });
            Some(interp.path.clone())
        }
        _ => None,
    };

    // 2. OdHive PostgreSQL container of the preset's version.
    let postgres_container = match preset.postgres.run {
        PostgresRun::Local => None,
        PostgresRun::Container => {
            let major = preset.postgres.major.unwrap_or(postgres::DEFAULT_MAJOR);
            let cfg = svc.config()?;
            let engine = super::containers::engine(&cfg).await?;
            let existing = postgres::list(&engine).await?;
            let (container, created) = match existing
                .iter()
                .filter(|c| c.major == Some(major))
                .min_by(|a, b| a.name.cmp(&b.name))
            {
                Some(c) => (c.name.clone(), false),
                None => {
                    let taken: Vec<&str> = existing.iter().map(|c| c.name.as_str()).collect();
                    let spec = CreateSpec {
                        name: free_container_name(major, &taken),
                        major,
                        port: None,
                    };
                    let c = postgres::create(&engine, &svc.paths().data_dir, &spec).await?;
                    (c.name, true)
                }
            };
            ev(ImportEvent::PostgresContainer {
                name: container.clone(),
                major,
                created,
            });
            Some(container)
        }
    };

    // 3. Clone into a hidden folder next to the project; it is removed on
    //    any failure (also when the job is cancelled).
    let projects_dir = svc.workspace().projects_dir();
    let staging = tempfile::Builder::new()
        .prefix(&format!(".{name}.import."))
        .tempdir_in(&projects_dir)
        .map_err(|e| ApiError::internal(format!("{}: {e}", projects_dir.display())))?;
    let staged_repos = staging.path().join(REPOS_DIR);
    if !preset.repos.is_empty() {
        std::fs::create_dir(&staged_repos)
            .map_err(|e| ApiError::internal(format!("{}: {e}", staged_repos.display())))?;
    }
    let git = svc.clone_options().git.clone();
    for repo in &preset.repos {
        ev(ImportEvent::Cloning {
            name: repo.name.clone(),
            url: repo.url.clone(),
            branch: repo.branch.clone(),
        });
        clone_repo(
            &git,
            &repo.name,
            &repo.url,
            &repo.branch,
            &staged_repos.join(&repo.name),
        )
        .await?;
        ev(ImportEvent::Cloned {
            name: repo.name.clone(),
        });
    }

    // 4. Create and register the project, move the repositories in and
    //    write the preset's settings; on failure the new folder goes.
    let ws = svc.workspace().clone();
    let new = NewProject {
        name: name.clone(),
        community,
        enterprise,
        addons_paths: Vec::new(),
        python,
        instance: Instance::new(DEFAULT_INSTANCE),
        catch_mail: preset.dev.mail_catcher,
        postgres_container: postgres_container.clone(),
        odoo_container: preset.odoo.run == OdooRun::Container,
    };
    let (cfg, mut project) = svc
        .edit_config(|cfg| {
            let mut project = setup::create_project(cfg, &ws, &new)?;
            let dir = project.dir().to_path_buf();
            let filled = fill_project(&mut project, &preset, &staged_repos);
            if let Err(e) = filled {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
            Ok((cfg.clone(), project))
        })
        .await?;
    drop(staging);
    let folder = project.dir().display().to_string();
    ev(ImportEvent::ProjectCreated {
        name: name.clone(),
        folder: folder.clone(),
    });

    // 5. Python environment or Odoo container, and Odoo's packages.
    let report = if setup {
        let opts = EnvOptions {
            python: None,
            discover: svc.discover_options().clone(),
            recreate: false,
            install: true,
            rebuild_image: false,
        };
        Some(setup::setup_env(&cfg, &mut project, &opts, |e| step(JobStep::Setup(e))).await?)
    } else {
        None
    };
    Ok(Imported {
        project: name,
        folder,
        repos: preset.repos.iter().map(|r| r.name.clone()).collect(),
        postgres_container,
        setup: report,
    })
}

/// Moves the cloned repositories into the new project, makes them its
/// addons paths and writes the preset's settings.
fn fill_project(
    project: &mut LoadedProject,
    preset: &Preset,
    staged_repos: &std::path::Path,
) -> ApiResult<()> {
    let dir = project.dir().to_path_buf();
    if !preset.repos.is_empty() {
        let repos = dir.join(REPOS_DIR);
        std::fs::rename(staged_repos, &repos)
            .map_err(|e| ApiError::internal(format!("{}: {e}", repos.display())))?;
        for repo in &preset.repos {
            let path = repos.join(&repo.name);
            let real = std::fs::canonicalize(&path)
                .map_err(|e| ApiError::internal(format!("{}: {e}", path.display())))?;
            project.config.addons_paths.push(real);
        }
    }
    apply(&mut project.config, preset)?;
    project.config.save(&dir)?;
    Ok(())
}

/// `pg<major>`, or `pg<major>-2`, `-3`, … when that name is taken.
fn free_container_name(major: u16, taken: &[&str]) -> String {
    let base = format!("pg{major}");
    if !taken.contains(&base.as_str()) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|n| !taken.contains(&n.as_str()))
        .expect("a free name")
}

#[cfg(test)]
mod tests {
    use super::free_container_name;

    #[test]
    fn container_names_do_not_clash() {
        assert_eq!(free_container_name(16, &[]), "pg16");
        assert_eq!(free_container_name(16, &["pg17", "x"]), "pg16");
        assert_eq!(free_container_name(16, &["pg16", "pg16-2"]), "pg16-3");
    }
}
