//! `/projects/{name}/features`: feature branches (M20).
//!
//! A switch is a job ([`JobKind::SwitchFeature`], one at a time per
//! project) running [`odhive_core::feature::switch::switch_feature`]: check,
//! stop the project's instances, snapshot (when asked), switch the
//! branches, start the instances with `-u` of the changed modules. The
//! service is its [`SwitchHost`]. A failed step goes back to the previous
//! branch and database; the job cannot be cancelled half way (a cancel is
//! ignored), so it always ends switched or back where it was.
//!
//! The list (`GET /projects/{name}/features`) and the switch preview
//! (`GET /projects/{name}/features/preview`) only read git and OdHive's
//! runtime state; they never change a repository.
//!
//! Making a feature (`POST /projects/{name}/features`,
//! [`JobKind::CreateFeature`]) creates its branches, copies the instance's
//! database into the feature's (neutralized, at least as safe as the
//! source) when asked, and appends its `[[features]]` entry last; a failed
//! step removes what the earlier ones made. Finishing one
//! (`POST /projects/{name}/features/{feature}/finish`,
//! [`JobKind::FinishFeature`]) deletes its branches only where they are
//! merged into the base, removes the entry, and drops its database only
//! when asked with the database name typed. One switch, creation or finish
//! per project at a time.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use odhive_core::conf::DATA_DIR;
use odhive_core::db::{
    self, DeleteError, DeleteEvent, DeletedDatabase, DuplicateError, DuplicateEvent,
    DuplicateRequest, DuplicatedDatabase, OdooCommand, PgTarget, SnapshotEvent, Snapshots, safety,
};
use odhive_core::feature::manage::{
    FeatureDatabase, FeatureInfo, FeatureStore, ManageError, NewFeature, create_branches,
    feature_copy_request, feature_roots, find_feature, finish_branches, list_features,
    plan_feature, remove_new_branches,
};
use odhive_core::feature::repo::{Git, ReposOverview};
use odhive_core::feature::switch::{
    Stopped, SwitchEvent, SwitchHost, SwitchPreview, SwitchRequest, preview_switch, switch_feature,
};
use odhive_core::feature::{Feature, validate_feature_name};
use odhive_core::ports::PortOwner;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::databases::{
    FILESTORE_DIR, host_python, lists, odoo_command, project_snapshots, restart_users, stop_users,
};
use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Body, Params, QueryArgs, Service};
use crate::jobs::{Job, JobKind, JobResult, JobStep, Reporter};
use crate::service::OnDatabase;

/// The `git` program OdHive runs (found on `PATH`).
pub(super) const GIT: &str = "git";

/// Switches a project to another feature.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SwitchFeature {
    /// The feature to switch to; `null` (default) goes back to the current
    /// feature's base branch.
    #[serde(default)]
    pub to: Option<String>,
    /// Stash uncommitted work (OdHive applies it again when the developer
    /// comes back to that branch). Without it, uncommitted work refuses the
    /// switch with `uncommitted_changes`.
    #[serde(default)]
    pub stash: bool,
    /// Take a snapshot of the database being left first.
    #[serde(default)]
    pub snapshot: bool,
}

/// A project's features and the state of its repositories.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct FeatureList {
    /// The feature checked out now; `null` for a base branch (a current
    /// feature the project no longer lists counts as a base branch).
    pub current: Option<String>,
    /// The repositories behind the project's addons paths: branch checked
    /// out, local branches and uncommitted files.
    pub repos: ReposOverview,
    /// Every `[[features]]` entry with its state.
    pub features: Vec<FeatureInfo>,
}

/// Lists the project's features (branch, base, instance, database, last
/// used, and per repository whether the branch exists, is merged into the
/// base, is checked out, and holds work OdHive stashed) with the branch
/// each of its addons repositories is on. Reads only; a repository that
/// cannot be read is named in `repos.problems` or the feature's `problem`.
#[utoipa::path(operation_id = "list_project_features", get, path = "/projects/{name}/features", tag = "features",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = FeatureList),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "The feature state cannot be read", body = ErrorBody),
    ))]
pub(super) async fn list(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<FeatureList>> {
    let (_, project) = svc.project(&name)?;
    let config = &project.config;
    let dir = project.dir();
    let runtime = FeatureStore::new(dir).load()?;
    let git = Git::new(GIT);
    let repos = git.repos_state(&config.resolved_addons_paths(dir)).await;
    let features = list_features(&git, dir, config, &runtime).await;
    let current = runtime
        .current
        .filter(|c| config.features.iter().any(|f| &f.name == c));
    Ok(Json(FeatureList {
        current,
        repos,
        features,
    }))
}

/// Which switch to preview.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct PreviewQuery {
    /// The feature to switch to; left out = back to the current feature's
    /// base branch.
    pub to: Option<String>,
}

/// What switching to feature `to` (or, without it, back to the current
/// feature's base branch) would do, for the switch dialog: the branch and
/// database left and reached, each repository's uncommitted files (listed,
/// not refused), whether OdHive keeps stashes there, and the modules that
/// would be updated. Reads only. The feature's database is checked when the
/// switch starts.
#[utoipa::path(operation_id = "preview_project_feature_switch", get, path = "/projects/{name}/features/preview", tag = "features",
    params(("name" = String, Path, description = "Project name"), PreviewQuery),
    responses(
        (status = OK, description = "Success", body = SwitchPreview),
        (status = BAD_REQUEST, description = "Invalid feature name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or feature, or a repository lacks the branch", body = ErrorBody),
        (status = CONFLICT, description = "The feature is already checked out, a head is detached, or the feature state cannot be read", body = ErrorBody),
    ))]
pub(super) async fn preview(
    State(svc): State<Service>,
    Params(name): Params<String>,
    QueryArgs(q): QueryArgs<PreviewQuery>,
) -> ApiResult<Json<SwitchPreview>> {
    if let Some(to) = &q.to {
        validate_feature_name(to)
            .map_err(|e| ApiError::bad_request("invalid_name", e.to_string()))?;
    }
    let (_, project) = svc.project(&name)?;
    let dir = project.dir();
    let runtime = FeatureStore::new(dir).load()?;
    let git = Git::new(GIT);
    let preview = preview_switch(&git, dir, &project.config, &runtime, q.to.as_deref()).await?;
    Ok(Json(preview))
}

/// `-u` arguments for `update` (none when empty).
fn update_args(update: &[String]) -> Vec<OsString> {
    if update.is_empty() {
        Vec::new()
    } else {
        vec!["-u".into(), update.join(",").into()]
    }
}

/// The service doing a switch's instance and database work.
struct ServiceHost {
    svc: Service,
    project: String,
    report: Reporter,
    /// Set when a snapshot was asked for.
    snaps: Option<Snapshots>,
}

impl SwitchHost for ServiceHost {
    async fn stop(&self) -> Result<Stopped, String> {
        let (_, project) = self.svc.project(&self.project).map_err(|e| e.message)?;
        let running = self
            .svc
            .instances_running(&project.config)
            .map_err(|e| e.message)?;
        let mut out = Stopped::default();
        for user in running {
            let owner = PortOwner::new(&self.project, &user.instance);
            self.svc.stop(&owner).await.map_err(|e| e.message)?;
            if user.managed {
                out.restart.push(user.instance.clone());
            }
            out.stopped.push(user.instance);
        }
        Ok(out)
    }

    async fn snapshot(&self, database: &str) -> Result<String, String> {
        let Some(snaps) = &self.snaps else {
            return Err("snapshots were not set up for this switch".to_owned());
        };
        let on_event = |e: SnapshotEvent| {
            if let SnapshotEvent::Output { line } = e {
                self.event(SwitchEvent::Output { line });
            }
        };
        snaps
            .take(database, on_event)
            .await
            .map(|s| s.name)
            .map_err(|e| e.to_string())
    }

    async fn start(&self, id: &str, update: &[String]) -> Result<(), String> {
        self.svc
            .start_for(
                &self.project,
                id,
                false,
                update_args(update),
                Some(self.report.id()),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.message)
    }

    fn event(&self, event: SwitchEvent) {
        self.report.step(JobStep::SwitchFeature(event));
    }
}

/// Starts switching the project to feature `to` (or, with `to` null, back
/// to the current feature's base branch): uncommitted work is refused
/// (`uncommitted_changes`, naming the files) unless `stash` is set; every
/// running instance of the project stops; a snapshot of the database left
/// is taken when asked; each repository of the feature switches branch;
/// the instances OdHive ran, and the feature's instance, start again with
/// `-u` of the modules whose files differ between the two branches (the
/// feature's instance on the feature's database). If a step fails the job
/// goes back to the previous branch and database (`switch_rolled_back`
/// names what could not be put back); uncommitted work is stashed by
/// OdHive, never dropped. The feature's database must exist. One switch
/// per project at a time, never while it is set up or runs tests; the job
/// cannot be cancelled. Follow it with `/jobs/{id}` or the WebSocket.
#[utoipa::path(operation_id = "switch_project_feature", post, path = "/projects/{name}/features/switch", tag = "features",
    request_body = SwitchFeature,
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = ACCEPTED, description = "Started", body = Job),
        (status = BAD_REQUEST, description = "Invalid feature name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or feature, or the feature's database is missing", body = ErrorBody),
        (status = CONFLICT, description = "The feature is already checked out, a switch or test run of the project goes, it is being set up, or the feature state cannot be read", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn switch(
    State(svc): State<Service>,
    Params(name): Params<String>,
    Body(req): Body<SwitchFeature>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    if let Some(to) = &req.to {
        validate_feature_name(to)
            .map_err(|e| ApiError::bad_request("invalid_name", e.to_string()))?;
    }
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    let kind = JobKind::SwitchFeature {
        project: name.clone(),
    };
    ensure_no_feature_job(&svc, &name)?;
    if let Some(job) = svc.jobs().running(&JobKind::TestRun {
        project: name.clone(),
    }) {
        return Err(busy(&name, job.id));
    }
    let config = &project.config;
    let dir = project.dir();
    let target = req
        .to
        .as_deref()
        .map(|t| find_feature(config, t))
        .transpose()?;
    let current = FeatureStore::new(dir).load()?.current;
    // A current feature the project no longer lists counts as a base branch.
    let current = current.filter(|c| config.features.iter().any(|f| &f.name == c));
    if current.as_deref() == target.map(|f| f.name.as_str()) {
        return Err(ApiError::conflict(
            "feature_current",
            match &current {
                Some(c) => format!("feature {c} is already checked out"),
                None => "the base branch is already checked out".to_owned(),
            },
        ));
    }
    let timeout = svc.env_options().timeout;
    let snaps = if req.snapshot || target.is_some() {
        Some(project_snapshots(&svc, &cfg, true, config, dir, timeout).await?)
    } else {
        None
    };
    if let (Some(feature), Some(s)) = (target, &snaps)
        && !lists(&svc, config, &s.target, &feature.database).await?
    {
        return Err(ApiError::not_found(
            "database_not_found",
            format!(
                "feature {} has no database {:?}; create it first",
                feature.name, feature.database
            ),
        ));
    }
    let request = SwitchRequest {
        to: req.to,
        stash: req.stash,
        snapshot: req.snapshot,
    };
    let snaps = snaps.filter(|_| req.snapshot);
    let job_svc = svc.clone();
    let job = svc.jobs().spawn_graceful(kind, move |report, _cancel| {
        Box::pin(async move {
            let host = ServiceHost {
                svc: job_svc,
                project: name,
                report,
                snaps,
            };
            let now = now_secs();
            let store = FeatureStore::new(project.dir());
            let git = Git::new(GIT);
            let done = switch_feature(
                &git,
                &store,
                project.dir(),
                &project.config,
                &request,
                &host,
                now,
            )
            .await;
            Some(
                done.map(|outcome| JobResult::SwitchFeature { outcome })
                    .map_err(ApiError::from),
            )
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

fn busy(project: &str, job: u64) -> ApiError {
    ApiError::conflict(
        "job_running",
        format!("project {project} has a job running (job {job})"),
    )
}

/// `409 job_running` while a feature switch, creation or finish of
/// `project` runs.
fn ensure_no_feature_job(svc: &Service, project: &str) -> ApiResult<()> {
    match svc.jobs().list().into_iter().find(|j| {
        j.state == crate::jobs::JobState::Running && j.kind.feature_project() == Some(project)
    }) {
        Some(job) => Err(busy(project, job.id)),
        None => Ok(()),
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `error` with what its job's undo did added to the message.
fn undone(mut error: ApiError, left: &[String]) -> ApiError {
    if left.is_empty() {
        error.message.push_str("; what was made was removed again");
    } else {
        error.message = format!(
            "{}; could not remove again: {}",
            error.message,
            left.join("; ")
        );
    }
    error
}

/// A step of making or finishing a feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeatureStep {
    /// Create (or delete) the feature's branches.
    Branches,
    /// Stop the instances running on the database copied.
    StopInstances,
    /// Copy the database.
    CopyDatabase,
    /// Start the stopped instances again.
    RestartInstances,
    /// Write `odhive.toml` (add or remove the `[[features]]` entry).
    SaveSettings,
    /// Drop the feature's database.
    DropDatabase,
    /// A step failed: remove what the earlier ones made.
    Undo,
}

/// Progress of making or finishing a feature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum FeatureEvent {
    /// A step started.
    Step {
        /// The step.
        step: FeatureStep,
    },
    /// A line of output.
    Output {
        /// The line.
        line: String,
    },
}

/// Makes a feature of the project.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateFeature {
    /// Feature name: lower-case letters, digits, `-` and `_`, starting with
    /// a letter or digit.
    #[schema(example = "invoice-qr")]
    pub name: String,
    /// The branch it starts from and is merged into, e.g. `19.0` or `main`.
    pub base: String,
    /// The instance that runs it; default the project's first.
    #[serde(default)]
    pub instance: Option<String>,
    /// The branch; default `feature/<name>`.
    #[serde(default)]
    pub branch: Option<String>,
    /// Addons path entries (as `odhive.toml` writes them) whose
    /// repositories get the branch; default the first addons path.
    #[serde(default)]
    #[schema(value_type = Vec<String>)]
    pub repos: Vec<PathBuf>,
    /// How its database starts: `{"kind": "copy", "safety": …}` (default)
    /// copies the instance's database, neutralized and made safe at least
    /// as far as that database is; `{"kind": "empty"}` makes none (create
    /// it with the usual database job, under the feature's database name).
    #[serde(default = "copy_by_default")]
    pub database: FeatureDatabase,
    /// Stop the project's instances running on the database copied first
    /// (and start those run by OdHive again afterwards). Without it,
    /// running instances refuse the copy with `database_in_use`.
    #[serde(default)]
    pub stop_instances: bool,
}

fn copy_by_default() -> FeatureDatabase {
    FeatureDatabase::Copy {
        safety: safety::SafetyLevel::default(),
    }
}

/// What making a feature did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreatedFeature {
    /// The `[[features]]` entry added.
    pub feature: Feature,
    /// Repositories where its branch was made.
    pub repos: Vec<String>,
    /// The copy made for it; `null` when its database starts empty.
    pub database: Option<DuplicatedDatabase>,
    /// Instances stopped because they ran on the database copied.
    pub stopped: Vec<String>,
    /// Those started again afterwards.
    pub restarted: Vec<String>,
}

/// The database copy a new feature gets.
struct CopyPlan {
    target: PgTarget,
    odoo: OdooCommand,
    dup: DuplicateRequest,
    users: Vec<OnDatabase>,
    filestore_root: PathBuf,
    timeout: Duration,
}

/// Starts making feature `name` of the project: its branch at `base` in
/// each repository of `repos` (not checked out), its database
/// (`<instance database>_<name>`) as a copy of the instance's database
/// (neutralized; the copy is never less safe than its source) unless
/// `database.kind` is `empty`, and last its `[[features]]` entry in
/// `odhive.toml`. Every repository is checked before a branch is made; if
/// a step fails, the branches made and the copy are removed again. The
/// copy is refused with `database_in_use` while instances run on the
/// source, unless `stop_instances` is set. Switch to the feature
/// afterwards with `/features/switch`. The job cannot be cancelled.
#[utoipa::path(operation_id = "create_project_feature", post, path = "/projects/{name}/features", tag = "features",
    request_body = CreateFeature,
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = ACCEPTED, description = "Started", body = Job),
        (status = BAD_REQUEST, description = "Invalid name, branch or repository", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or instance, or the project does not list the database to copy", body = ErrorBody),
        (status = CONFLICT, description = "The feature, its database or filestore exists, an addons path is not in a repository, instances run on the database to copy, a feature job runs, a job works on either database, or the project has no venv or is being set up", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn create(
    State(svc): State<Service>,
    Params(name): Params<String>,
    Body(req): Body<CreateFeature>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    ensure_no_feature_job(&svc, &name)?;
    let config = &project.config;
    let dir = project.dir();
    let feature = plan_feature(
        config,
        &NewFeature {
            name: req.name,
            base: req.base,
            instance: req.instance,
            branch: req.branch,
            repos: req.repos,
        },
    )?;
    let roots = feature_roots(dir, config, &feature)?;
    svc.ensure_database_idle(&name, &feature.database)?;
    let copy = if let FeatureDatabase::Copy { .. } = req.database {
        let instance = config
            .instances
            .iter()
            .find(|i| i.id == feature.instance)
            .ok_or_else(|| ManageError::NoInstance(feature.instance.clone()))?;
        let source = instance.db_name(&config.name);
        svc.ensure_database_idle(&name, &source)?;
        let (community, _) = config.resolve_sources(&cfg)?;
        let python = host_python(config, dir)?;
        let target = svc.pg_target_ready(&cfg, config).await?;
        let timeout = svc.env_options().timeout;
        if !lists(&svc, config, &target, &source).await? {
            return Err(DuplicateError::NotFound(source).into());
        }
        let users = svc.instances_on(config, &source)?;
        if !users.is_empty() && !req.stop_instances {
            return Err(DuplicateError::InUse {
                name: source,
                instances: users.into_iter().map(|u| u.instance).collect(),
            }
            .into());
        }
        if db::exists(&target, &feature.database, timeout).await? {
            return Err(DuplicateError::Exists(feature.database).into());
        }
        let filestore_root = dir.join(DATA_DIR).join(FILESTORE_DIR);
        if filestore_root
            .join(&feature.database)
            .symlink_metadata()
            .is_ok()
        {
            return Err(
                DuplicateError::FilestoreExists(filestore_root.join(&feature.database)).into(),
            );
        }
        let level = safety::read_stored(&target, &source, timeout)
            .await
            .map_err(DuplicateError::Server)?
            .level;
        let dup = feature_copy_request(&feature, &source, req.database, level, instance.http_port)?;
        let prepared = svc.prepare(&cfg, &project, &[]).await?;
        let odoo = odoo_command(python, &community.path, prepared, dir, config.env.clone())?;
        dup.map(|dup| CopyPlan {
            target,
            odoo,
            dup,
            users,
            filestore_root,
            timeout,
        })
    } else {
        None
    };
    if let Some(c) = &copy {
        c.dup.check()?;
    }
    let kind = JobKind::CreateFeature {
        project: name.clone(),
        feature: feature.name.clone(),
        database: feature.database.clone(),
        source: copy.as_ref().map(|c| c.dup.source.clone()),
    };
    let job_svc = svc.clone();
    let job = svc.jobs().spawn_graceful(kind, move |report, _cancel| {
        Box::pin(async move {
            let made = make_feature(&job_svc, &name, feature, &roots, copy, &report).await;
            Some(made.map(|created| JobResult::CreateFeature { created }))
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// The work of [`create`]'s job.
async fn make_feature(
    svc: &Service,
    project: &str,
    feature: Feature,
    roots: &[PathBuf],
    copy: Option<CopyPlan>,
    report: &Reporter,
) -> ApiResult<CreatedFeature> {
    let step = |step: FeatureStep| report.step(JobStep::CreateFeature(FeatureEvent::Step { step }));
    let line = |line: String| report.step(JobStep::CreateFeature(FeatureEvent::Output { line }));
    let git = Git::new(GIT);
    step(FeatureStep::Branches);
    create_branches(&git, roots, &feature).await?;
    let repos: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    for repo in &repos {
        line(format!("branch {} made in {repo}", feature.branch));
    }
    let mut created = CreatedFeature {
        feature: feature.clone(),
        repos,
        database: None,
        stopped: Vec::new(),
        restarted: Vec::new(),
    };
    if let Some(c) = &copy {
        let copied = copy_database(svc, project, c, report.id(), &mut created, &step, &line).await;
        match copied {
            Ok(d) => created.database = Some(d),
            Err(e) => {
                step(FeatureStep::Undo);
                let left = remove_new_branches(&git, roots, &feature).await;
                return Err(undone(e, &left));
            }
        }
    }
    step(FeatureStep::SaveSettings);
    let saved = svc
        .edit_project(project, |c| {
            if c.features.iter().any(|f| f.name == feature.name) {
                return Err(ManageError::Exists(feature.name.clone()).into());
            }
            c.features.push(feature.clone());
            Ok(())
        })
        .await;
    if let Err(e) = saved {
        step(FeatureStep::Undo);
        let mut left = Vec::new();
        if let Some(c) = &copy {
            let dropped = db::delete(
                &c.target,
                &c.odoo,
                &feature.database,
                &c.filestore_root,
                c.timeout,
                |_| {},
            )
            .await;
            if let Err(e) = dropped {
                left.push(format!("database {}: {e}", feature.database));
            }
        }
        left.extend(remove_new_branches(&git, roots, &feature).await);
        return Err(undone(e, &left));
    }
    line(format!("feature {} added to odhive.toml", feature.name));
    Ok(created)
}

/// Copies the feature's database, stopping and starting again the
/// instances on its source around the copy.
async fn copy_database(
    svc: &Service,
    project: &str,
    c: &CopyPlan,
    job: u64,
    created: &mut CreatedFeature,
    step: &impl Fn(FeatureStep),
    line: &impl Fn(String),
) -> ApiResult<DuplicatedDatabase> {
    if !c.users.is_empty() {
        step(FeatureStep::StopInstances);
    }
    let (stopped, to_restart) = stop_users(svc, project, &c.users, line).await?;
    created.stopped = stopped;
    step(FeatureStep::CopyDatabase);
    let copied = db::duplicate(
        &c.target,
        &c.odoo,
        &c.dup,
        &c.filestore_root,
        c.timeout,
        |e| {
            if let DuplicateEvent::Output { line: l } = e {
                line(l);
            }
        },
    )
    .await;
    if !to_restart.is_empty() {
        step(FeatureStep::RestartInstances);
    }
    created.restarted = restart_users(svc, job, project, to_restart, line).await;
    Ok(copied?)
}

/// Finishes a feature.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FinishFeature {
    /// Drop the feature's database too (with its filestore). Default
    /// `false`: the database is kept.
    #[serde(default)]
    pub drop_database: bool,
    /// With `drop_database`: the feature's database name, typed exactly.
    #[serde(default)]
    pub confirm: Option<String>,
}

/// What finishing a feature did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FinishedFeature {
    /// The feature removed from `odhive.toml`.
    pub feature: String,
    /// Repositories where its branch was deleted (those where it was
    /// already gone are left out).
    pub deleted_in: Vec<String>,
    /// The database dropped; `null` when it was kept.
    pub database: Option<DeletedDatabase>,
}

/// The database drop a finish does.
struct DropPlan {
    target: PgTarget,
    odoo: OdooCommand,
    filestore_root: PathBuf,
    timeout: Duration,
}

/// Starts finishing feature `feature` of the project: in each of its
/// repositories its branch is deleted (`git branch --delete`) only when it
/// is merged into the base (`not_merged` otherwise; nothing is deleted
/// until every repository is checked), then its `[[features]]` entry is
/// removed, and, with `drop_database` and `confirm` = the database name,
/// its database is dropped with its filestore. The current feature, a
/// checked-out branch, and a branch OdHive keeps stashed work of are
/// refused. Refused while an instance runs on a database to drop. The job
/// cannot be cancelled.
#[utoipa::path(operation_id = "finish_project_feature", post, path = "/projects/{name}/features/{feature}/finish", tag = "features",
    request_body = FinishFeature,
    params(
        ("name" = String, Path, description = "Project name"),
        ("feature" = String, Path, description = "Feature name"),
    ),
    responses(
        (status = ACCEPTED, description = "Started", body = Job),
        (status = BAD_REQUEST, description = "Invalid feature name, or the confirmation is not the database name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or feature, or the database to drop is not listed", body = ErrorBody),
        (status = CONFLICT, description = "The feature is checked out, an instance runs on its database, a feature job runs, a job works on the database, the feature state cannot be read, or the project has no venv or is being set up", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "PostgreSQL cannot be used", body = ErrorBody),
    ))]
pub(super) async fn finish(
    State(svc): State<Service>,
    Params((name, feature)): Params<(String, String)>,
    Body(req): Body<FinishFeature>,
) -> ApiResult<(StatusCode, Json<Job>)> {
    validate_feature_name(&feature)
        .map_err(|e| ApiError::bad_request("invalid_name", e.to_string()))?;
    let (cfg, project) = svc.project(&name)?;
    svc.ensure_not_setting_up(&name)?;
    ensure_no_feature_job(&svc, &name)?;
    let config = &project.config;
    let dir = project.dir();
    let feature = find_feature(config, &feature)?.clone();
    let runtime = FeatureStore::new(dir).load()?;
    if runtime.current.as_deref() == Some(feature.name.as_str()) {
        return Err(ManageError::Current(feature.name).into());
    }
    let roots = feature_roots(dir, config, &feature)?;
    let drop = if req.drop_database {
        db::check_confirmation(
            &feature.database,
            req.confirm.as_deref().unwrap_or_default(),
        )?;
        svc.ensure_database_idle(&name, &feature.database)?;
        let running: Vec<String> = svc
            .instances_on(config, &feature.database)?
            .into_iter()
            .map(|i| i.instance)
            .collect();
        if !running.is_empty() {
            return Err(DeleteError::InUse {
                name: feature.database,
                instances: running,
            }
            .into());
        }
        let (community, _) = config.resolve_sources(&cfg)?;
        let python = host_python(config, dir)?;
        let target = svc.pg_target_ready(&cfg, config).await?;
        if !lists(&svc, config, &target, &feature.database).await? {
            return Err(DeleteError::NotFound(feature.database).into());
        }
        let prepared = svc.prepare(&cfg, &project, &[]).await?;
        let odoo = odoo_command(python, &community.path, prepared, dir, config.env.clone())?;
        Some(DropPlan {
            target,
            odoo,
            filestore_root: dir.join(DATA_DIR).join(FILESTORE_DIR),
            timeout: svc.env_options().timeout,
        })
    } else {
        None
    };
    let kind = JobKind::FinishFeature {
        project: name.clone(),
        feature: feature.name.clone(),
        database: drop.as_ref().map(|_| feature.database.clone()),
    };
    let job_svc = svc.clone();
    let project_dir = dir.to_path_buf();
    let job = svc.jobs().spawn_graceful(kind, move |report, _cancel| {
        Box::pin(async move {
            let done = end_feature(
                &job_svc,
                &name,
                &project_dir,
                &feature,
                &roots,
                drop,
                &report,
            )
            .await;
            Some(done.map(|finished| JobResult::FinishFeature { finished }))
        })
    })?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// The work of [`finish`]'s job.
async fn end_feature(
    svc: &Service,
    project: &str,
    dir: &Path,
    feature: &Feature,
    roots: &[PathBuf],
    drop: Option<DropPlan>,
    report: &Reporter,
) -> ApiResult<FinishedFeature> {
    let step = |step: FeatureStep| report.step(JobStep::FinishFeature(FeatureEvent::Step { step }));
    let line = |line: String| report.step(JobStep::FinishFeature(FeatureEvent::Output { line }));
    let git = Git::new(GIT);
    let store = FeatureStore::new(dir);
    step(FeatureStep::Branches);
    let mut runtime = store.load()?;
    let deleted = finish_branches(&git, &mut runtime, roots, feature).await;
    // Stashes git no longer has were forgotten on the way; keep that.
    store.save(&runtime)?;
    let deleted_in = deleted?;
    for repo in &deleted_in {
        line(format!("branch {} deleted in {repo}", feature.branch));
    }
    step(FeatureStep::SaveSettings);
    svc.edit_project(project, |c| {
        c.features.retain(|f| f.name != feature.name);
        Ok(())
    })
    .await?;
    runtime.forget(&feature.name);
    store.save(&runtime)?;
    line(format!("feature {} removed from odhive.toml", feature.name));
    let mut finished = FinishedFeature {
        feature: feature.name.clone(),
        deleted_in,
        database: None,
    };
    if let Some(d) = drop {
        step(FeatureStep::DropDatabase);
        let dropped = db::delete(
            &d.target,
            &d.odoo,
            &feature.database,
            &d.filestore_root,
            d.timeout,
            |e| {
                if let DeleteEvent::Output { line: l } = e {
                    line(l);
                }
            },
        )
        .await
        .map_err(|e| {
            let mut e = ApiError::from(e);
            e.message = format!(
                "feature {} is finished, but its database was kept: {}",
                feature.name, e.message
            );
            e
        })?;
        finished.database = Some(dropped);
    }
    Ok(finished)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_arguments_are_one_comma_separated_list() {
        assert!(update_args(&[]).is_empty());
        assert_eq!(
            update_args(&["sale".to_owned(), "stock_x".to_owned()]),
            ["-u", "sale,stock_x"].map(OsString::from)
        );
        assert_eq!(
            update_args(&["all".to_owned()]),
            ["-u", "all"].map(OsString::from)
        );
    }

    #[test]
    fn create_and_finish_requests_have_safe_defaults() {
        let req: CreateFeature =
            serde_json::from_str(r#"{"name": "qr", "base": "main"}"#).expect("parses");
        assert_eq!(
            req.database,
            FeatureDatabase::Copy {
                safety: safety::SafetyLevel::Neutralize
            }
        );
        assert!(!req.stop_instances);
        assert!(req.repos.is_empty());
        let req: CreateFeature = serde_json::from_str(
            r#"{"name": "qr", "base": "main", "database": {"kind": "empty"}}"#,
        )
        .expect("parses");
        assert_eq!(req.database, FeatureDatabase::Empty);
        assert!(serde_json::from_str::<CreateFeature>(r#"{"name": "qr"}"#).is_err());
        assert!(
            serde_json::from_str::<CreateFeature>(r#"{"name": "qr", "base": "m", "force": 1}"#)
                .is_err()
        );
        let req: FinishFeature = serde_json::from_str("{}").expect("parses");
        assert!(!req.drop_database && req.confirm.is_none());
        assert!(serde_json::from_str::<FinishFeature>(r#"{"force": true}"#).is_err());
    }

    #[test]
    fn an_undo_says_what_is_left() {
        let e = undone(ApiError::conflict("x", "copy failed"), &[]);
        assert_eq!(e.message, "copy failed; what was made was removed again");
        let e = undone(
            ApiError::conflict("x", "copy failed"),
            &["branch feature/qr in /r: no".to_owned()],
        );
        assert_eq!(
            e.message,
            "copy failed; could not remove again: branch feature/qr in /r: no"
        );
    }

    #[test]
    fn a_switch_request_has_safe_defaults_and_refuses_unknown_fields() {
        let req: SwitchFeature = serde_json::from_str("{}").expect("parses");
        assert_eq!((req.to, req.stash, req.snapshot), (None, false, false));
        assert!(serde_json::from_str::<SwitchFeature>(r#"{"force": true}"#).is_err());
    }
}
