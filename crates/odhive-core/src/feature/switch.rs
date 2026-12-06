//! The feature switch, step by step (task 20.4): what a switch job runs.
//!
//! [`switch_feature`] moves a project from the feature checked out now (or
//! its base branch) to another feature (or back to the base branch):
//!
//! 1. **Check** — every repository of the switch is on a branch, the
//!    target branch exists, and uncommitted work is refused unless the
//!    developer asked to stash it ([`ManageError::Dirty`] names the files).
//!    The modules to update are found here, before anything changes: the
//!    files that differ between each repository's branch and the target
//!    branch, and the uncommitted files left behind.
//! 2. **Stop** — the project's running instances stop ([`SwitchHost::stop`]).
//! 3. **Snapshot** (when asked) — of the database being left.
//! 4. **Switch** — [`super::manage::switch_branches`] with OdHive's stash;
//!    the runtime state names the new current feature.
//! 5. **Start** — the instances that ran, and the target feature's
//!    instance, start with `-u` of the changed modules
//!    ([`update_modules`]); [`crate::launch::prepare`] runs the feature's
//!    instance on the feature's database.
//!
//! Any failure goes back: before the switch, the stopped instances start
//! again as they were; after it, every repository goes back to the branch
//! it was on (work made since is stashed by OdHive, never dropped), the
//! previous feature is current again, and the instances that ran start
//! again on their previous database. What could not be put back is named
//! in [`SwitchError::RolledBack`]'s `left`.
//!
//! The host (the service) does the instance and database work, so this
//! module stays free of PostgreSQL and of the process manager.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::Feature;
use super::manage::{
    FeatureRuntime, FeatureStore, ManageError, RepoSwitch, feature_roots, find_feature,
    switch_branches,
};
use super::repo::{DirtyFile, Git, MAX_DIRTY_LISTED, changed_modules};
use crate::modules::MAX_UPDATE_MODULES;
use crate::project::ProjectConfig;

/// A step of a feature switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SwitchStep {
    /// Checking the repositories and finding the changed modules.
    Check,
    /// Stopping the project's running instances.
    StopInstances,
    /// Taking a snapshot of the database being left.
    Snapshot,
    /// Switching the branches.
    SwitchBranches,
    /// Starting the instances with `-u` of the changed modules.
    StartInstances,
    /// Going back to the previous branch and database after a failure.
    RollBack,
}

/// Progress of a feature switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SwitchEvent {
    /// A step began.
    Step {
        /// The step.
        step: SwitchStep,
    },
    /// A line about what happened.
    Output {
        /// The line.
        line: String,
    },
}

/// What the developer asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwitchRequest {
    /// The feature to switch to; `None` goes back to the current feature's
    /// base branch.
    pub to: Option<String>,
    /// Stash uncommitted work instead of refusing.
    pub stash: bool,
    /// Take a snapshot of the database being left first.
    pub snapshot: bool,
}

/// The instance and database work of a switch, done by the service.
pub trait SwitchHost: Sync {
    /// Stops the project's running instances.
    fn stop(&self) -> impl Future<Output = Result<Stopped, String>> + Send;

    /// Takes a snapshot of `database`; returns its name.
    fn snapshot(&self, database: &str) -> impl Future<Output = Result<String, String>> + Send;

    /// Starts instance `id` with `-u` of `update` (none when empty).
    fn start(&self, id: &str, update: &[String])
    -> impl Future<Output = Result<(), String>> + Send;

    /// Reports progress.
    fn event(&self, event: SwitchEvent);
}

/// What [`SwitchHost::stop`] stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stopped {
    /// Every instance stopped.
    pub stopped: Vec<String>,
    /// Those to start again afterwards: the ones OdHive ran (instances run
    /// from a terminal are stopped, not started again).
    pub restart: Vec<String>,
}

/// What a switch did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SwitchOutcome {
    /// The feature left; `None` for a base branch.
    pub from: Option<String>,
    /// The feature now checked out; `None` for a base branch.
    pub to: Option<String>,
    /// The branch now checked out.
    pub branch: String,
    /// Per repository: the branch left and the stashes made or applied.
    pub repos: Vec<RepoSwitch>,
    /// Modules updated (`-u`); `["all"]` when more than
    /// [`MAX_UPDATE_MODULES`] changed.
    pub updated: Vec<String>,
    /// The snapshot of the database left, when asked.
    pub snapshot: Option<String>,
    /// Instances stopped (those OdHive ran are in `started` again).
    pub stopped: Vec<String>,
    /// Instances started.
    pub started: Vec<String>,
}

/// Why a switch did not happen.
#[derive(Debug, Error)]
pub enum SwitchError {
    /// Refused or failed before or while switching branches (see
    /// [`ManageError`]); a failed branch switch already went back.
    #[error(transparent)]
    Manage(#[from] ManageError),
    /// The feature asked for is the one checked out.
    #[error("{} is already checked out", name.as_deref().unwrap_or("the base branch"))]
    Same {
        /// The feature, `None` for a base branch.
        name: Option<String>,
    },
    /// Stopping the instances failed; the ones stopped start again.
    #[error("could not stop the instances: {0}")]
    Stop(String),
    /// The snapshot failed; nothing was switched.
    #[error("could not take a snapshot of {database}: {error}")]
    Snapshot {
        /// The database.
        database: String,
        /// Why.
        error: String,
    },
    /// A step after the branch switch failed; the switch was undone.
    #[error("{error}; went back to {branch}{}", left_text(left))]
    RolledBack {
        /// What failed.
        error: String,
        /// The branch checked out again (the first repository's).
        branch: String,
        /// What could not be put back.
        left: Vec<String>,
    },
}

impl From<super::repo::GitError> for SwitchError {
    fn from(e: super::repo::GitError) -> Self {
        Self::Manage(e.into())
    }
}

fn left_text(left: &[String]) -> String {
    if left.is_empty() {
        String::new()
    } else {
        format!("; could not put back: {}", left.join("; "))
    }
}

/// The `-u` list for `modules`: all of them, or `all` when there are more
/// than [`MAX_UPDATE_MODULES`].
#[must_use]
pub fn update_modules(modules: &BTreeSet<String>) -> Vec<String> {
    if modules.len() > MAX_UPDATE_MODULES {
        vec!["all".to_owned()]
    } else {
        modules.iter().cloned().collect()
    }
}

/// The feature a switch goes to, the branch and repositories it moves, and
/// the database it leaves.
struct Plan<'a> {
    from: Option<&'a Feature>,
    to: Option<&'a Feature>,
    branch: String,
    roots: Vec<PathBuf>,
    left_database: String,
}

fn plan<'a>(
    project_dir: &Path,
    config: &'a ProjectConfig,
    runtime: &FeatureRuntime,
    req: &SwitchRequest,
) -> Result<Plan<'a>, SwitchError> {
    let to = req
        .to
        .as_deref()
        .map(|n| find_feature(config, n))
        .transpose()?;
    // A current feature the project no longer lists counts as a base branch.
    let from = runtime
        .current
        .as_deref()
        .and_then(|n| find_feature(config, n).ok());
    if from.map(|f| &f.name) == to.map(|f| &f.name) {
        return Err(SwitchError::Same {
            name: to.map(|f| f.name.clone()),
        });
    }
    // Going back to a base branch moves the current feature's repositories.
    let (branch, roots) = match (to, from) {
        (Some(f), _) => (f.branch.clone(), feature_roots(project_dir, config, f)?),
        (None, Some(f)) => (f.base.clone(), feature_roots(project_dir, config, f)?),
        (None, None) => return Err(SwitchError::Same { name: None }),
    };
    let left_database = match (from, to) {
        (Some(f), _) => f.database.clone(),
        (None, Some(t)) => config
            .instances
            .iter()
            .find(|i| i.id == t.instance)
            .ok_or_else(|| ManageError::NoInstance(t.instance.clone()))?
            .db_name(&config.name),
        (None, None) => unreachable!("refused above"),
    };
    Ok(Plan {
        from,
        to,
        branch,
        roots,
        left_database,
    })
}

/// The project's addons paths, absolute and canonical (missing ones left
/// out).
fn addons_dirs(project_dir: &Path, config: &ProjectConfig) -> Vec<PathBuf> {
    config
        .resolved_addons_paths(project_dir)
        .into_iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect()
}

/// Modules of `root` changed between `from` and `to`, plus those holding
/// `extra` files.
async fn modules_of(
    git: &Git,
    root: &Path,
    addons: &[PathBuf],
    from: &str,
    to: &str,
    extra: Vec<PathBuf>,
) -> Result<BTreeSet<String>, ManageError> {
    let mut files = git.diff_files(root, from, Some(to)).await?;
    files.extend(extra);
    Ok(changed_modules(root, addons, &files).modules)
}

/// The branch `root` is on and its uncommitted files; `None` when it is on
/// `branch` already.
///
/// # Errors
/// [`ManageError::Detached`], [`ManageError::NoBranch`] (no `branch`
/// there), or git failing.
async fn check_repo(
    git: &Git,
    root: &Path,
    branch: &str,
) -> Result<Option<(String, Vec<DirtyFile>)>, ManageError> {
    let Some(from) = git.current_branch(root).await? else {
        return Err(ManageError::Detached {
            repo: root.display().to_string(),
        });
    };
    if !git.branches(root).await?.iter().any(|b| b == branch) {
        return Err(ManageError::NoBranch {
            repo: root.display().to_string(),
            branch: branch.to_owned(),
        });
    }
    if from == branch {
        return Ok(None);
    }
    Ok(Some((from, git.status(root).await?)))
}

/// One repository of a [`SwitchPreview`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct RepoPreview {
    /// Repository root.
    pub repo: String,
    /// The branch checked out now.
    pub from: String,
    /// Uncommitted and untracked files, at most [`MAX_DIRTY_LISTED`].
    pub dirty: Vec<DirtyFile>,
    /// Number of uncommitted and untracked files.
    pub dirty_total: usize,
    /// OdHive still keeps a stash of the branch left that did not apply:
    /// with uncommitted work the switch is refused (`stash_pending`).
    pub stash_pending: bool,
    /// OdHive keeps a stash for the target branch; the switch applies it.
    pub stash_waiting: bool,
}

/// What a switch would do, read without changing anything: shown by the
/// switch dialog before the developer confirms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct SwitchPreview {
    /// The feature checked out now; `None` for a base branch.
    pub from: Option<String>,
    /// The feature switched to; `None` for the current feature's base
    /// branch.
    pub to: Option<String>,
    /// The branch checked out after the switch.
    pub branch: String,
    /// The database left (a snapshot of it is taken when asked).
    pub left_database: String,
    /// The instance that runs on `database` afterwards.
    pub instance: String,
    /// The database that instance runs on afterwards.
    pub database: String,
    /// The repositories that change branch (those already on `branch` are
    /// left out).
    pub repos: Vec<RepoPreview>,
    /// Modules whose files differ between the branches, or that hold
    /// uncommitted files, sorted. Modules the target branch removes are
    /// listed here but left out of `-u` when the switch runs; work OdHive
    /// stashed on the target branch can add modules.
    pub modules: Vec<String>,
    /// The `-u` list for `modules` (`["all"]` past [`MAX_UPDATE_MODULES`]).
    pub update: Vec<String>,
}

/// What switching to `to` (or, with `None`, back to the current feature's
/// base branch) would do: nothing is changed. Uncommitted work is listed,
/// not refused.
///
/// # Errors
/// As the check step of [`switch_feature`], except
/// [`ManageError::Dirty`] and [`ManageError::Stashed`] (shown in the
/// preview instead).
pub async fn preview_switch(
    git: &Git,
    project_dir: &Path,
    config: &ProjectConfig,
    runtime: &FeatureRuntime,
    to: Option<&str>,
) -> Result<SwitchPreview, SwitchError> {
    let req = SwitchRequest {
        to: to.map(str::to_owned),
        ..SwitchRequest::default()
    };
    let plan = plan(project_dir, config, runtime, &req)?;
    let addons = addons_dirs(project_dir, config);
    let mut modules = BTreeSet::new();
    let mut repos = Vec::new();
    for root in &plan.roots {
        let Some((from, dirty)) = check_repo(git, root, &plan.branch).await? else {
            continue;
        };
        let repo = root.display().to_string();
        let files: Vec<PathBuf> = dirty.iter().map(|f| f.path.clone()).collect();
        modules.extend(modules_of(git, root, &addons, &from, &plan.branch, files).await?);
        let dirty_total = dirty.len();
        let mut dirty = dirty;
        dirty.truncate(MAX_DIRTY_LISTED);
        repos.push(RepoPreview {
            stash_pending: runtime.stash_for(&repo, &from).is_some(),
            stash_waiting: runtime.stash_for(&repo, &plan.branch).is_some(),
            repo,
            from,
            dirty,
            dirty_total,
        });
    }
    let (instance, database) = match (plan.to, plan.from) {
        (Some(t), _) => (t.instance.clone(), t.database.clone()),
        (None, Some(f)) => {
            let i = config
                .instances
                .iter()
                .find(|i| i.id == f.instance)
                .ok_or_else(|| ManageError::NoInstance(f.instance.clone()))?;
            (i.id.clone(), i.db_name(&config.name))
        }
        (None, None) => unreachable!("plan refuses it"),
    };
    Ok(SwitchPreview {
        from: plan.from.map(|f| f.name.clone()),
        to: plan.to.map(|f| f.name.clone()),
        branch: plan.branch,
        left_database: plan.left_database,
        instance,
        database,
        repos,
        update: update_modules(&modules),
        modules: modules.into_iter().collect(),
    })
}

/// Runs a feature switch (see the module docs). `store` keeps the runtime
/// state; `now` is recorded with the switch and its stashes.
///
/// # Errors
/// [`SwitchError`]; in every case the repositories are on the branches they
/// were on, or on the target branch with everything done, and no work is
/// lost.
pub async fn switch_feature(
    git: &Git,
    store: &FeatureStore,
    project_dir: &Path,
    config: &ProjectConfig,
    req: &SwitchRequest,
    host: &impl SwitchHost,
    now: u64,
) -> Result<SwitchOutcome, SwitchError> {
    let say = |line: String| host.event(SwitchEvent::Output { line });
    let step = |step: SwitchStep| host.event(SwitchEvent::Step { step });

    step(SwitchStep::Check);
    let mut runtime = store.load()?;
    let plan = plan(project_dir, config, &runtime, req)?;
    let addons = addons_dirs(project_dir, config);
    let mut modules = BTreeSet::new();
    for root in &plan.roots {
        let Some((from, dirty)) = check_repo(git, root, &plan.branch).await? else {
            continue;
        };
        let dirty: Vec<PathBuf> = dirty.into_iter().map(|f| f.path).collect();
        if !dirty.is_empty()
            && runtime
                .stash_for(&root.display().to_string(), &from)
                .is_some()
        {
            // OdHive keeps a stash for this branch it could not apply.
            return Err(ManageError::Stashed {
                repo: root.display().to_string(),
                branch: from,
            }
            .into());
        }
        if !dirty.is_empty() && !req.stash {
            // switch_branches names the files; it changes nothing here.
            switch_branches(git, &mut runtime, &plan.roots, &plan.branch, false, now).await?;
        }
        modules.extend(modules_of(git, root, &addons, &from, &plan.branch, dirty).await?);
    }

    step(SwitchStep::StopInstances);
    let Stopped {
        stopped,
        restart: to_start,
    } = host.stop().await.map_err(SwitchError::Stop)?;
    for id in &stopped {
        say(format!("stopped instance {id}"));
    }
    // Starts `ids` again, with `-u` of `update` for those in `updated_in`.
    let restart = |ids: Vec<String>, update: Vec<String>, updated_in: Vec<String>| async move {
        let mut left = Vec::new();
        for id in ids {
            let args: &[String] = if updated_in.contains(&id) {
                &update
            } else {
                &[]
            };
            if let Err(e) = host.start(&id, args).await {
                left.push(format!("instance {id}: {e}"));
            }
        }
        left
    };

    let mut snapshot = None;
    if req.snapshot {
        step(SwitchStep::Snapshot);
        match host.snapshot(&plan.left_database).await {
            Ok(name) => {
                say(format!("snapshot {name} taken"));
                snapshot = Some(name);
            }
            Err(error) => {
                for l in restart(to_start, Vec::new(), Vec::new()).await {
                    say(format!("could not start again: {l}"));
                }
                return Err(SwitchError::Snapshot {
                    database: plan.left_database,
                    error,
                });
            }
        }
    }

    step(SwitchStep::SwitchBranches);
    let previous = runtime.current.clone();
    let switched =
        switch_branches(git, &mut runtime, &plan.roots, &plan.branch, req.stash, now).await;
    let repos = match switched {
        Ok(repos) => repos,
        Err(e) => {
            // switch_branches went back itself; keep its stash records.
            let saved = store.save(&runtime);
            for l in restart(to_start, Vec::new(), Vec::new()).await {
                say(format!("could not start again: {l}"));
            }
            saved?;
            return Err(e.into());
        }
    };
    for r in &repos {
        if let Some(problem) = &r.restore_problem {
            say(format!(
                "{}: OdHive's stash for {} is kept, it did not apply: {problem}",
                r.repo, plan.branch
            ));
        }
    }
    runtime.set_current(plan.to.map(|f| f.name.as_str()), now);
    let mut work = store.save(&runtime).map_err(|e| e.to_string());

    // Work brought back from OdHive's stash changes modules too.
    if work.is_ok() {
        for (r, root) in repos.iter().zip(&plan.roots) {
            if r.restored.is_some() {
                // Tracked changes and untracked files alike.
                match git.status(root).await {
                    Ok(dirty) => {
                        let files: Vec<PathBuf> = dirty.into_iter().map(|f| f.path).collect();
                        modules.extend(changed_modules(root, &addons, &files).modules);
                    }
                    Err(e) => say(format!("{}: changed files not read: {e}", r.repo)),
                }
            }
        }
    }
    // Modules removed by the switch cannot be updated.
    modules.retain(|m| {
        addons
            .iter()
            .any(|a| a.join(m).join("__manifest__.py").is_file())
    });
    let updated = update_modules(&modules);

    let mut started = Vec::new();
    if work.is_ok() {
        step(SwitchStep::StartInstances);
        let mut ids = to_start.clone();
        if let Some(t) = plan.to
            && !ids.contains(&t.instance)
        {
            ids.push(t.instance.clone());
        }
        if !updated.is_empty() {
            say(format!("updating {}", updated.join(", ")));
        }
        for id in ids {
            match host.start(&id, &updated).await {
                Ok(()) => {
                    say(format!("started instance {id}"));
                    started.push(id);
                }
                Err(e) => {
                    work = Err(format!("could not start instance {id}: {e}"));
                    break;
                }
            }
        }
    }
    if let Err(error) = work {
        step(SwitchStep::RollBack);
        say(error.clone());
        let mut left = Vec::new();
        if !started.is_empty()
            && let Err(e) = host.stop().await
        {
            left.push(format!("stopping the started instances: {e}"));
        }
        for (r, root) in repos.iter().zip(&plan.roots).rev() {
            if r.from == plan.branch {
                continue;
            }
            let back = switch_branches(
                git,
                &mut runtime,
                std::slice::from_ref(root),
                &r.from,
                true,
                now,
            )
            .await;
            match back {
                Ok(done) => {
                    if let Some(p) = done.first().and_then(|d| d.restore_problem.as_ref()) {
                        left.push(format!("{}: stash for {} not applied: {p}", r.repo, r.from));
                    }
                }
                Err(e) => left.push(format!("{} back to {}: {e}", r.repo, r.from)),
            }
        }
        runtime.current = previous;
        if let Err(e) = store.save(&runtime) {
            left.push(format!("runtime state: {e}"));
        }
        // Instances that ran with the new code update again on the old.
        left.extend(restart(to_start, updated, started).await);
        return Err(SwitchError::RolledBack {
            error,
            branch: repos.first().map_or_else(String::new, |r| r.from.clone()),
            left,
        });
    }

    Ok(SwitchOutcome {
        from: plan.from.map(|f| f.name.clone()),
        to: plan.to.map(|f| f.name.clone()),
        branch: plan.branch,
        repos,
        updated,
        snapshot,
        stopped,
        started,
    })
}

/// The modules changed on the checked-out feature (task 20.7): the
/// test runner's "changed on this feature" scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct FeatureChanges {
    /// The feature.
    pub feature: String,
    /// Its branch.
    pub branch: String,
    /// The branch it started from.
    pub base: String,
    /// Modules holding a file changed since the feature left its base
    /// (committed, staged, unstaged or untracked), sorted. A module removed
    /// on the feature is listed too; the caller leaves out the ones its
    /// module index no longer has.
    pub modules: BTreeSet<String>,
    /// Changed files that belong to no module.
    pub other_files: usize,
}

/// The modules changed on the feature checked out now: in each of its
/// repositories, the working tree against `merge-base <base> <branch>`
/// plus untracked files ([`Git::changed_since_base`]), mapped to modules
/// of the project's addons paths. Only reads git and `features.json`.
///
/// `feature`, when given, must be the current feature: the diff is of the
/// working tree, so it only describes the feature checked out.
///
/// # Errors
/// [`ManageError::Feature`] for a bad name (checked before anything is
/// read), [`ManageError::State`], [`ManageError::NoCurrent`],
/// [`ManageError::NotCurrent`], [`ManageError::NotARepo`],
/// [`ManageError::Detached`] or [`ManageError::OffBranch`] when a
/// repository is not on the feature's branch, and git failing (a base
/// branch that no longer exists among them).
pub async fn changed_on_feature(
    git: &Git,
    store: &FeatureStore,
    project_dir: &Path,
    config: &ProjectConfig,
    feature: Option<&str>,
) -> Result<FeatureChanges, ManageError> {
    if let Some(name) = feature {
        super::validate_feature_name(name)?;
    }
    let runtime = store.load()?;
    let current = runtime
        .current
        .as_deref()
        .and_then(|name| config.features.iter().find(|f| f.name == name));
    let current = match (current, feature) {
        (Some(f), None) => f,
        (Some(f), Some(name)) if f.name == name => f,
        (_, Some(name)) => {
            find_feature(config, name)?;
            return Err(ManageError::NotCurrent(name.to_owned()));
        }
        (None, None) => return Err(ManageError::NoCurrent),
    };
    let roots = feature_roots(project_dir, config, current)?;
    let addons = addons_dirs(project_dir, config);
    let mut changes = FeatureChanges {
        feature: current.name.clone(),
        branch: current.branch.clone(),
        base: current.base.clone(),
        modules: BTreeSet::new(),
        other_files: 0,
    };
    for root in &roots {
        let repo = root.display().to_string();
        match git.current_branch(root).await? {
            None => return Err(ManageError::Detached { repo }),
            Some(b) if b != current.branch => {
                return Err(ManageError::OffBranch {
                    repo,
                    branch: b,
                    expected: current.branch.clone(),
                });
            }
            Some(_) => {}
        }
        if !git.branches(root).await?.iter().any(|b| b == &current.base) {
            return Err(ManageError::NoBranch {
                repo,
                branch: current.base.clone(),
            });
        }
        let files = git
            .changed_since_base(root, &current.base, &current.branch)
            .await?;
        let found = changed_modules(root, &addons, &files);
        changes.modules.extend(found.modules);
        changes.other_files += found.other_files;
    }
    Ok(changes)
}

#[cfg(test)]
mod tests;
