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

use std::ffi::OsString;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use odhive_core::db::{SnapshotEvent, Snapshots};
use odhive_core::feature::manage::{FeatureInfo, FeatureStore, find_feature, list_features};
use odhive_core::feature::repo::{Git, ReposOverview};
use odhive_core::feature::switch::{
    Stopped, SwitchEvent, SwitchHost, SwitchPreview, SwitchRequest, preview_switch, switch_feature,
};
use odhive_core::feature::validate_feature_name;
use odhive_core::ports::PortOwner;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::databases::{lists, project_snapshots};
use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Body, Params, QueryArgs, Service};
use crate::jobs::{Job, JobKind, JobResult, JobStep, Reporter};

/// The `git` program OdHive runs (found on `PATH`).
const GIT: &str = "git";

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
    for busy in [
        kind.clone(),
        JobKind::TestRun {
            project: name.clone(),
        },
    ] {
        if let Some(job) = svc.jobs().running(&busy) {
            return Err(ApiError::conflict(
                "job_running",
                format!("project {name} has a job running (job {})", job.id),
            ));
        }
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
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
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
    fn a_switch_request_has_safe_defaults_and_refuses_unknown_fields() {
        let req: SwitchFeature = serde_json::from_str("{}").expect("parses");
        assert_eq!((req.to, req.stash, req.snapshot), (None, false, false));
        assert!(serde_json::from_str::<SwitchFeature>(r#"{"force": true}"#).is_err());
    }
}
