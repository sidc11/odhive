//! Features: create, list, switch and finish (task 20.3), the git and
//! configuration side. The database side (copying the base database at
//! M17's safety level, or creating it empty, and dropping it after a typed
//! confirm) is run by the caller with the existing database jobs; this
//! module says which database ([`Feature::database`]) and never touches
//! PostgreSQL.
//!
//! - [`plan_feature`] turns a [`NewFeature`] into a checked [`Feature`]
//!   (branch `feature/<name>`, database `<instance db>_<name>`, the
//!   project's first addons path), refusing a name, branch or database
//!   another feature or an instance already uses.
//! - [`create_branches`] makes the branch in every repository of the
//!   feature, after checking all of them first (the base exists, the branch
//!   does not); a failure part way deletes the branches it made.
//! - [`switch_branches`] moves every repository of a feature to one branch
//!   together. A dirty working tree is refused unless the caller asked to
//!   stash: OdHive's stash ([`super::stash_message`]) is recorded in
//!   [`FeatureRuntime::stashes`] with the branch it was left on and applied
//!   (`--index`) when that branch is checked out again, then dropped only
//!   once it applied. If one repository cannot switch, the ones already
//!   switched go back and their stashes are applied again; whatever cannot
//!   be put back stays as a recorded stash, so work is never lost.
//! - [`finish_branches`] deletes a feature's branches only when every one
//!   is merged into the base (`merge-base --is-ancestor`, then `branch
//!   --delete`), none is checked out, and OdHive keeps no stash for it.
//! - [`list_features`] gives each feature with its runtime state and, per
//!   repository, whether the branch exists, is merged and has a stash.
//! - [`feature_copy_request`] turns the developer's [`FeatureDatabase`]
//!   choice into the [`DuplicateRequest`] run by the database jobs: always
//!   neutralized, at the chosen M17 safety level but never below the level
//!   the base database itself was made safe at.
//!
//! Runtime state (current feature, last used, OdHive's stashes) is kept in
//! the project folder's [`STATE_FILE`] ([`FeatureStore`]), not in
//! `odhive.toml`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::repo::{DirtyFile, Git, GitError};
use super::{
    Feature, FeatureError, GitOp, MAX_FEATURES, feature_branch, feature_database, is_object_id,
    validate_branch, validate_feature_name, validate_features,
};
use crate::db::DuplicateRequest;
use crate::db::safety::SafetyLevel;
use crate::fsutil;
use crate::project::ProjectConfig;

/// File in the project folder holding [`FeatureRuntime`].
pub const STATE_FILE: &str = "features.json";

/// Largest [`STATE_FILE`] read back.
const MAX_STATE_BYTES: u64 = 256 * 1024;

/// Most stashes OdHive keeps track of per project.
pub const MAX_STASHES: usize = 256;

/// Most dirty files named per repository in a [`ManageError::Dirty`].
pub const MAX_DIRTY_NAMED: usize = 50;

/// Something a feature operation refused or could not do.
#[derive(Debug, Error)]
pub enum ManageError {
    /// A name was refused.
    #[error(transparent)]
    Feature(#[from] FeatureError),
    /// A git call failed.
    #[error(transparent)]
    Git(#[from] GitError),
    /// The project has no feature with this name.
    #[error("no feature named {0:?}")]
    Unknown(String),
    /// A feature with this name exists.
    #[error("a feature named {0:?} already exists")]
    Exists(String),
    /// The project has no instance to run the feature.
    #[error("the project has no instance {0:?}")]
    NoInstance(String),
    /// An addons path of the feature is not inside a git repository.
    #[error("{} is not inside a git repository", .0.display())]
    NotARepo(PathBuf),
    /// A repository has no branch checked out.
    #[error("{repo}: no branch is checked out (detached head); check out a branch first")]
    Detached {
        /// Repository root.
        repo: String,
    },
    /// A branch the operation needs does not exist.
    #[error("{repo}: there is no branch {branch:?}")]
    NoBranch {
        /// Repository root.
        repo: String,
        /// Branch.
        branch: String,
    },
    /// The branch to create exists already.
    #[error("{repo}: a branch {branch:?} already exists")]
    BranchExists {
        /// Repository root.
        repo: String,
        /// Branch.
        branch: String,
    },
    /// Working trees have changes and no stash was asked for.
    #[error("uncommitted changes in {}: stash them or commit them first", .0.iter().map(|d| d.repo.as_str()).collect::<Vec<_>>().join(", "))]
    Dirty(Vec<RepoDirty>),
    /// OdHive keeps a stash for this branch that did not apply yet.
    #[error(
        "{repo}: OdHive keeps a stash for {branch:?} that is not applied yet; apply it (`git stash list`) or check that branch out first"
    )]
    Stashed {
        /// Repository root.
        repo: String,
        /// Branch the stash was made on.
        branch: String,
    },
    /// A branch is not merged into the feature's base.
    #[error("{repo}: {branch:?} is not merged into {base:?}; merge it first")]
    NotMerged {
        /// Repository root.
        repo: String,
        /// Feature branch.
        branch: String,
        /// Base branch.
        base: String,
    },
    /// The feature is the current one, or its branch is checked out.
    #[error("feature {0:?} is checked out; switch to another feature or its base first")]
    Current(String),
    /// No feature is checked out (the project is on its base branch).
    #[error("no feature is checked out: switch to a feature first")]
    NoCurrent,
    /// The named feature is not the one checked out.
    #[error("feature {0:?} is not checked out: switch to it first")]
    NotCurrent(String),
    /// A repository of the current feature is on another branch (switched
    /// outside OdHive).
    #[error("{repo}: {branch:?} is checked out, not the feature's {expected:?}; switch back first")]
    OffBranch {
        /// Repository root.
        repo: String,
        /// Branch checked out there.
        branch: String,
        /// The feature's branch.
        expected: String,
    },
    /// A step failed; what was done before it was undone, except what
    /// `left` names (kept as recorded stashes or branches).
    #[error("{repo}: {error}{}", left_text(.left))]
    Failed {
        /// Repository where the step failed.
        repo: String,
        /// The failure.
        error: String,
        /// What could not be put back.
        left: Vec<String>,
    },
    /// The database to copy is the feature's own database.
    #[error("{0:?} is the feature's own database; copy another database")]
    SameDatabase(String),
    /// More than [`MAX_STASHES`] stashes recorded.
    #[error(
        "OdHive already keeps {MAX_STASHES} stashes for this project; apply or drop some first"
    )]
    TooManyStashes,
    /// The state file could not be read or written.
    #[error("feature state {}: {message}", path.display())]
    State {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        message: String,
    },
}

fn left_text(left: &[String]) -> String {
    if left.is_empty() {
        "; everything was put back".to_owned()
    } else {
        format!("; could not put back: {}", left.join("; "))
    }
}

/// The dirty files of one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct RepoDirty {
    /// Repository root.
    pub repo: String,
    /// Up to [`MAX_DIRTY_NAMED`] files, relative to the root.
    pub files: Vec<String>,
    /// All dirty files.
    pub total: usize,
}

/// A stash OdHive made when leaving a branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OdhiveStash {
    /// Repository root.
    pub repo: String,
    /// The branch that was left.
    pub branch: String,
    /// The stash commit.
    pub oid: String,
    /// When it was made, milliseconds since the Unix epoch.
    pub created_at: u64,
}

/// A project's feature runtime state ([`STATE_FILE`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FeatureRuntime {
    /// The feature checked out, `None` for a base branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Last switch to each feature, milliseconds since the Unix epoch.
    #[serde(default)]
    pub last_used: BTreeMap<String, u64>,
    /// OdHive's stashes not applied yet.
    #[serde(default)]
    pub stashes: Vec<OdhiveStash>,
}

impl FeatureRuntime {
    /// Checks every name and id, as read from disk.
    fn check(&self) -> Result<(), String> {
        let names = self.current.iter().chain(self.last_used.keys());
        for name in names {
            validate_feature_name(name).map_err(|e| e.to_string())?;
        }
        if self.last_used.len() > MAX_FEATURES {
            return Err(format!("more than {MAX_FEATURES} features"));
        }
        if self.stashes.len() > MAX_STASHES {
            return Err(format!("more than {MAX_STASHES} stashes"));
        }
        for s in &self.stashes {
            validate_branch(&s.branch).map_err(|e| e.to_string())?;
            if !is_object_id(&s.oid) {
                return Err(format!("invalid stash id {:?}", s.oid));
            }
            if !Path::new(&s.repo).is_absolute() {
                return Err(format!("stash repository {:?} is not absolute", s.repo));
            }
        }
        Ok(())
    }

    /// The stash OdHive keeps for `branch` of `repo`, if any.
    #[must_use]
    pub fn stash_for(&self, repo: &str, branch: &str) -> Option<&OdhiveStash> {
        self.stashes
            .iter()
            .find(|s| s.repo == repo && s.branch == branch)
    }

    fn remove_stash(&mut self, repo: &str, oid: &str) {
        self.stashes.retain(|s| !(s.repo == repo && s.oid == oid));
    }

    /// Marks `feature` (or a base branch, `None`) as checked out at `now`.
    pub fn set_current(&mut self, feature: Option<&str>, now: u64) {
        self.current = feature.map(str::to_owned);
        if let Some(name) = feature {
            self.last_used.insert(name.to_owned(), now);
        }
    }

    /// Forgets a finished feature.
    pub fn forget(&mut self, feature: &str) {
        self.last_used.remove(feature);
        if self.current.as_deref() == Some(feature) {
            self.current = None;
        }
    }
}

/// Where a project's [`FeatureRuntime`] is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureStore {
    path: PathBuf,
}

impl FeatureStore {
    /// The store of the project in `project_dir`.
    #[must_use]
    pub fn new(project_dir: &Path) -> Self {
        Self {
            path: project_dir.join(STATE_FILE),
        }
    }

    /// The state; empty when the file does not exist.
    ///
    /// # Errors
    /// [`ManageError::State`] for an unreadable, too large or invalid file.
    pub fn load(&self) -> Result<FeatureRuntime, ManageError> {
        let err = |message: String| ManageError::State {
            path: self.path.clone(),
            message,
        };
        let Some(text) = fsutil::read_private(&self.path, MAX_STATE_BYTES)
            .map_err(|e| err(e.source.to_string()))?
        else {
            return Ok(FeatureRuntime::default());
        };
        let state: FeatureRuntime = serde_json::from_str(&text).map_err(|e| err(e.to_string()))?;
        state.check().map_err(err)?;
        Ok(state)
    }

    /// Writes the state (`0600`, atomically).
    ///
    /// # Errors
    /// [`ManageError::State`].
    pub fn save(&self, state: &FeatureRuntime) -> Result<(), ManageError> {
        let err = |message: String| ManageError::State {
            path: self.path.clone(),
            message,
        };
        state.check().map_err(err)?;
        let text = serde_json::to_vec_pretty(state).map_err(|e| err(e.to_string()))?;
        fsutil::write_private_atomic(&self.path, &text).map_err(|e| err(e.source.to_string()))
    }
}

/// What the developer asks for when making a feature.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewFeature {
    /// Feature name.
    pub name: String,
    /// The branch it starts from and is merged into.
    pub base: String,
    /// Instance that runs it; `None` = the project's first.
    pub instance: Option<String>,
    /// Branch; `None` = `feature/<name>`.
    pub branch: Option<String>,
    /// Addons path entries it branches; empty = the first addons path.
    pub repos: Vec<PathBuf>,
}

/// The checked [`Feature`] for `new` in project `config` (not added yet).
///
/// # Errors
/// A refused name, [`ManageError::Exists`], [`ManageError::NoInstance`], or
/// a [`FeatureError`] from checking it with the project's other features.
pub fn plan_feature(config: &ProjectConfig, new: &NewFeature) -> Result<Feature, ManageError> {
    validate_feature_name(&new.name)?;
    if config.features.iter().any(|f| f.name == new.name) {
        return Err(ManageError::Exists(new.name.clone()));
    }
    validate_branch(&new.base)?;
    let instance = match &new.instance {
        Some(id) => config.instances.iter().find(|i| i.id == *id),
        None => config.instances.first(),
    }
    .ok_or_else(|| ManageError::NoInstance(new.instance.clone().unwrap_or_default()))?;
    let branch = match &new.branch {
        Some(b) => {
            validate_branch(b)?;
            b.clone()
        }
        None => feature_branch(&new.name)?,
    };
    let repos = if new.repos.is_empty() {
        config.addons_paths.iter().take(1).cloned().collect()
    } else {
        new.repos.clone()
    };
    let feature = Feature {
        name: new.name.clone(),
        branch,
        base: new.base.clone(),
        instance: instance.id.clone(),
        database: feature_database(&instance.db_name(&config.name), &new.name)?,
        repos,
    };
    let mut all = config.features.clone();
    all.push(feature.clone());
    let instances: Vec<(String, String)> = config
        .instances
        .iter()
        .map(|i| (i.id.clone(), i.db_name(&config.name)))
        .collect();
    validate_features(&all, &instances, &config.addons_paths)?;
    Ok(feature)
}

/// The feature named `name` of `config`.
///
/// # Errors
/// [`ManageError::Unknown`].
pub fn find_feature<'a>(config: &'a ProjectConfig, name: &str) -> Result<&'a Feature, ManageError> {
    config
        .features
        .iter()
        .find(|f| f.name == name)
        .ok_or_else(|| ManageError::Unknown(name.to_owned()))
}

/// The current feature's instance and database for the project in
/// `project_dir`, from its runtime state; `None` on a base branch, or when
/// the current feature is no longer listed.
///
/// # Errors
/// [`ManageError::State`] when the state file cannot be read: the database
/// to run on is unknown, so the caller must not fall back to the instance's
/// own database.
pub fn current_database(
    project_dir: &Path,
    config: &ProjectConfig,
) -> Result<Option<(String, String)>, ManageError> {
    if config.features.is_empty() {
        return Ok(None);
    }
    let runtime = FeatureStore::new(project_dir).load()?;
    Ok(runtime
        .current
        .and_then(|name| config.features.iter().find(|f| f.name == name))
        .map(|f| (f.instance.clone(), f.database.clone())))
}

/// The repository roots of `feature`'s `repos` (addons path entries, made
/// absolute against `project_dir`), each once, in order.
///
/// # Errors
/// [`ManageError::NotARepo`] for an entry that is not inside a repository;
/// a `repos` entry the project does not list is
/// [`FeatureError::UnknownRepo`].
pub fn feature_roots(
    project_dir: &Path,
    config: &ProjectConfig,
    feature: &Feature,
) -> Result<Vec<PathBuf>, ManageError> {
    let resolved = config.resolved_addons_paths(project_dir);
    let mut roots: Vec<PathBuf> = Vec::new();
    for entry in &feature.repos {
        let i = config
            .addons_paths
            .iter()
            .position(|p| p == entry)
            .ok_or_else(|| FeatureError::UnknownRepo {
                feature: feature.name.clone(),
                repo: entry.clone(),
            })?;
        let dir = &resolved[i];
        let head = crate::git::head(dir).ok_or_else(|| ManageError::NotARepo(dir.clone()))?;
        let root = PathBuf::from(head.repo);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    Ok(roots)
}

fn shown(root: &Path) -> String {
    root.display().to_string()
}

/// Creates `feature.branch` at `feature.base` in every repository of
/// `roots`, without switching to it. Every repository is checked first;
/// when a creation fails, the branches made before it are deleted again.
///
/// # Errors
/// [`ManageError::NoBranch`] (no base), [`ManageError::BranchExists`], or
/// [`ManageError::Failed`].
pub async fn create_branches(
    git: &Git,
    roots: &[PathBuf],
    feature: &Feature,
) -> Result<(), ManageError> {
    for root in roots {
        let branches = git.branches(root).await?;
        if !branches.contains(&feature.base) {
            return Err(ManageError::NoBranch {
                repo: shown(root),
                branch: feature.base.clone(),
            });
        }
        if branches.contains(&feature.branch) {
            return Err(ManageError::BranchExists {
                repo: shown(root),
                branch: feature.branch.clone(),
            });
        }
    }
    let op = GitOp::CreateBranch {
        branch: feature.branch.clone(),
        base: feature.base.clone(),
    };
    for (i, root) in roots.iter().enumerate() {
        if let Err(e) = git.run(root, &op).await {
            return Err(ManageError::Failed {
                repo: shown(root),
                error: e.to_string(),
                left: remove_new_branches(git, &roots[..i], feature).await,
            });
        }
    }
    Ok(())
}

/// Deletes `feature.branch` again in `roots` (last first), after
/// [`create_branches`] made it there and a later step of making the
/// feature failed. Only `branch --delete` is used, so a branch that got
/// commits not in its base meanwhile stays. Returns what could not be
/// deleted, one line per repository.
pub async fn remove_new_branches(git: &Git, roots: &[PathBuf], feature: &Feature) -> Vec<String> {
    let delete = GitOp::DeleteMerged {
        branch: feature.branch.clone(),
    };
    let mut left = Vec::new();
    for root in roots.iter().rev() {
        if let Err(e) = git.run(root, &delete).await {
            left.push(format!("branch {} in {}: {e}", feature.branch, shown(root)));
        }
    }
    left
}

/// What a switch did in one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RepoSwitch {
    /// Repository root.
    pub repo: String,
    /// Branch before the switch.
    pub from: String,
    /// The stash made of the work left on `from`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stashed: Option<String>,
    /// OdHive's stash for the new branch, applied and dropped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored: Option<String>,
    /// Why OdHive's stash for the new branch could not be applied; it is
    /// kept, nothing is lost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_problem: Option<String>,
}

/// Prunes recorded stashes of `root` that git no longer has (applied or
/// dropped by hand) and returns git's stash list.
async fn sync_stashes(
    git: &Git,
    root: &Path,
    runtime: &mut FeatureRuntime,
) -> Result<Vec<(String, String)>, ManageError> {
    let list = git.stash_list(root).await?;
    let repo = shown(root);
    runtime
        .stashes
        .retain(|s| s.repo != repo || list.iter().any(|(oid, _)| *oid == s.oid));
    Ok(list)
}

/// Applies stash `oid` in `root` with its index, then drops it.
async fn apply_and_drop(git: &Git, root: &Path, oid: &str) -> Result<(), GitError> {
    git.run(
        root,
        &GitOp::StashApply {
            oid: oid.to_owned(),
        },
    )
    .await?;
    if let Some((_, entry)) = git
        .stash_list(root)
        .await?
        .into_iter()
        .find(|(o, _)| o == oid)
    {
        git.run(root, &GitOp::StashDrop { entry }).await?;
    }
    Ok(())
}

/// Switches every repository of `roots` to `to` (see the module docs).
/// `stash`: stash uncommitted work instead of refusing. `now`: the time
/// recorded with new stashes. `runtime` is updated in place, also when an
/// error is returned, and must be saved by the caller either way.
///
/// # Errors
/// [`ManageError::Detached`], [`ManageError::NoBranch`],
/// [`ManageError::Dirty`], [`ManageError::Stashed`] (a stash for the branch
/// being left is still pending), [`ManageError::TooManyStashes`], or
/// [`ManageError::Failed`] after the rollback.
pub async fn switch_branches(
    git: &Git,
    runtime: &mut FeatureRuntime,
    roots: &[PathBuf],
    to: &str,
    stash: bool,
    now: u64,
) -> Result<Vec<RepoSwitch>, ManageError> {
    validate_branch(to)?;
    // Checks first; nothing changes until every repository passes.
    let mut plan: Vec<(PathBuf, String, bool)> = Vec::new();
    let mut dirty_repos = Vec::new();
    for root in roots {
        let repo = shown(root);
        let from = git
            .current_branch(root)
            .await?
            .ok_or_else(|| ManageError::Detached { repo: repo.clone() })?;
        if !git.branches(root).await?.iter().any(|b| b == to) {
            return Err(ManageError::NoBranch {
                repo,
                branch: to.to_owned(),
            });
        }
        sync_stashes(git, root, runtime).await?;
        let dirty: Vec<DirtyFile> = if from == to {
            Vec::new()
        } else {
            git.status(root).await?
        };
        if !dirty.is_empty() {
            if runtime.stash_for(&repo, &from).is_some() {
                return Err(ManageError::Stashed { repo, branch: from });
            }
            dirty_repos.push(RepoDirty {
                repo: repo.clone(),
                total: dirty.len(),
                files: dirty
                    .iter()
                    .take(MAX_DIRTY_NAMED)
                    .map(|f| f.path.to_string_lossy().into_owned())
                    .collect(),
            });
        }
        plan.push((root.clone(), from, !dirty.is_empty()));
    }
    if !dirty_repos.is_empty() && !stash {
        return Err(ManageError::Dirty(dirty_repos));
    }
    if runtime.stashes.len() + dirty_repos.len() > MAX_STASHES {
        return Err(ManageError::TooManyStashes);
    }

    let mut done: Vec<RepoSwitch> = Vec::new();
    for (root, from, dirty) in &plan {
        let repo = shown(root);
        if from == to {
            done.push(RepoSwitch {
                repo,
                from: from.clone(),
                stashed: None,
                restored: None,
                restore_problem: None,
            });
            continue;
        }
        let mut stashed = None;
        let step = async {
            if *dirty {
                let before = git.stash_list(root).await?.first().map(|(o, _)| o.clone());
                git.run(
                    root,
                    &GitOp::StashPush {
                        branch: from.clone(),
                    },
                )
                .await?;
                let after = git.stash_list(root).await?.first().map(|(o, _)| o.clone());
                if after != before {
                    stashed = after;
                }
            }
            if let Some(oid) = &stashed {
                runtime.stashes.push(OdhiveStash {
                    repo: repo.clone(),
                    branch: from.clone(),
                    oid: oid.clone(),
                    created_at: now,
                });
            }
            git.run(root, &GitOp::Switch { branch: to.into() }).await?;
            Ok::<_, GitError>(())
        }
        .await;
        if let Err(e) = step {
            let mut left = Vec::new();
            // This repository: still on `from`; put its work back.
            if let Some(oid) = &stashed {
                restore_stash(git, runtime, root, oid, &mut left).await;
            }
            rollback(git, runtime, &done, &mut left).await;
            return Err(ManageError::Failed {
                repo,
                error: e.to_string(),
                left,
            });
        }
        done.push(RepoSwitch {
            repo,
            from: from.clone(),
            stashed,
            restored: None,
            restore_problem: None,
        });
    }

    // Every repository is on `to`: bring back the work left there.
    for (sw, root) in done.iter_mut().zip(roots) {
        if sw.from == to {
            continue;
        }
        let Some(oid) = runtime.stash_for(&sw.repo, to).map(|s| s.oid.clone()) else {
            continue;
        };
        match apply_and_drop(git, root, &oid).await {
            Ok(()) => {
                runtime.remove_stash(&sw.repo, &oid);
                sw.restored = Some(oid);
            }
            Err(e) => sw.restore_problem = Some(e.to_string()),
        }
    }
    Ok(done)
}

/// Applies OdHive's stash `oid` back in `root` and forgets it; a failure is
/// noted in `left` and the stash stays recorded.
async fn restore_stash(
    git: &Git,
    runtime: &mut FeatureRuntime,
    root: &Path,
    oid: &str,
    left: &mut Vec<String>,
) {
    match apply_and_drop(git, root, oid).await {
        Ok(()) => runtime.remove_stash(&shown(root), oid),
        Err(e) => left.push(format!(
            "stash {oid} in {} is kept (git stash list): {e}",
            shown(root)
        )),
    }
}

/// Moves the switched repositories of `done` back to their branch and
/// applies the stashes made on the way.
async fn rollback(
    git: &Git,
    runtime: &mut FeatureRuntime,
    done: &[RepoSwitch],
    left: &mut Vec<String>,
) {
    for sw in done.iter().rev() {
        let root = PathBuf::from(&sw.repo);
        let back = GitOp::Switch {
            branch: sw.from.clone(),
        };
        if let Err(e) = git.run(&root, &back).await {
            left.push(format!("{} stays on the new branch: {e}", sw.repo));
            if let Some(oid) = &sw.stashed {
                left.push(format!(
                    "stash {oid} in {} is kept (git stash list)",
                    sw.repo
                ));
            }
            continue;
        }
        if let Some(oid) = &sw.stashed {
            restore_stash(git, runtime, &root, oid, left).await;
        }
    }
}

/// Deletes `feature`'s branch in every repository of `roots` (see the
/// module docs). A repository where the branch no longer exists is
/// skipped. Returns the repositories where it was deleted.
///
/// # Errors
/// [`ManageError::Current`], [`ManageError::NotMerged`],
/// [`ManageError::NoBranch`] (no base), [`ManageError::Stashed`], or
/// [`ManageError::Failed`].
pub async fn finish_branches(
    git: &Git,
    runtime: &mut FeatureRuntime,
    roots: &[PathBuf],
    feature: &Feature,
) -> Result<Vec<String>, ManageError> {
    if runtime.current.as_deref() == Some(feature.name.as_str()) {
        return Err(ManageError::Current(feature.name.clone()));
    }
    let mut to_delete = Vec::new();
    for root in roots {
        let repo = shown(root);
        if git.current_branch(root).await?.as_deref() == Some(feature.branch.as_str()) {
            return Err(ManageError::Current(feature.name.clone()));
        }
        let branches = git.branches(root).await?;
        if !branches.contains(&feature.branch) {
            continue;
        }
        if !branches.contains(&feature.base) {
            return Err(ManageError::NoBranch {
                repo,
                branch: feature.base.clone(),
            });
        }
        if !git.is_merged(root, &feature.branch, &feature.base).await? {
            return Err(ManageError::NotMerged {
                repo,
                branch: feature.branch.clone(),
                base: feature.base.clone(),
            });
        }
        sync_stashes(git, root, runtime).await?;
        if runtime.stash_for(&repo, &feature.branch).is_some() {
            return Err(ManageError::Stashed {
                repo,
                branch: feature.branch.clone(),
            });
        }
        to_delete.push(root);
    }
    let op = GitOp::DeleteMerged {
        branch: feature.branch.clone(),
    };
    let mut deleted = Vec::new();
    for root in to_delete {
        if let Err(e) = git.run(root, &op).await {
            return Err(ManageError::Failed {
                repo: shown(root),
                error: e.to_string(),
                left: deleted
                    .iter()
                    .map(|r| format!("branch {} was deleted in {r}", feature.branch))
                    .collect(),
            });
        }
        deleted.push(shown(root));
    }
    Ok(deleted)
}

/// One repository of a listed feature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct FeatureRepo {
    /// Repository root.
    pub repo: String,
    /// The feature's branch exists there.
    pub branch_exists: bool,
    /// It is merged into the base; `None` when unknown (no branch, or git
    /// could not tell).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged: Option<bool>,
    /// The checked-out branch is the feature's.
    pub checked_out: bool,
    /// OdHive keeps a stash of work left on the feature's branch.
    pub stashed: bool,
}

/// A feature with its state, for the feature list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct FeatureInfo {
    /// The `[[features]]` entry.
    #[serde(flatten)]
    pub feature: Feature,
    /// It is the current feature.
    pub current: bool,
    /// Last switch to it, milliseconds since the Unix epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u64>,
    /// The state of each of its repositories. Serialized as `repo_states`:
    /// the flattened entry already has `repos` (its addons path entries),
    /// and one JSON object must not hold the same key twice.
    #[serde(rename = "repo_states")]
    pub repos: Vec<FeatureRepo>,
    /// Why its repositories could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Every feature of `config` with its state. A feature whose repositories
/// cannot be read has a `problem` and does not hide the others.
pub async fn list_features(
    git: &Git,
    project_dir: &Path,
    config: &ProjectConfig,
    runtime: &FeatureRuntime,
) -> Vec<FeatureInfo> {
    let mut out = Vec::with_capacity(config.features.len());
    for f in &config.features {
        let mut info = FeatureInfo {
            feature: f.clone(),
            current: runtime.current.as_deref() == Some(f.name.as_str()),
            last_used: runtime.last_used.get(&f.name).copied(),
            repos: Vec::new(),
            problem: None,
        };
        match feature_repos(git, project_dir, config, f, runtime).await {
            Ok(repos) => info.repos = repos,
            Err(e) => info.problem = Some(e.to_string()),
        }
        out.push(info);
    }
    out
}

async fn feature_repos(
    git: &Git,
    project_dir: &Path,
    config: &ProjectConfig,
    f: &Feature,
    runtime: &FeatureRuntime,
) -> Result<Vec<FeatureRepo>, ManageError> {
    let mut repos = Vec::new();
    for root in feature_roots(project_dir, config, f)? {
        let repo = shown(&root);
        let branches = git.branches(&root).await?;
        let branch_exists = branches.contains(&f.branch);
        let merged = if branch_exists && branches.contains(&f.base) {
            git.is_merged(&root, &f.branch, &f.base).await.ok()
        } else {
            None
        };
        let checked_out = git.current_branch(&root).await?.as_deref() == Some(f.branch.as_str());
        repos.push(FeatureRepo {
            stashed: runtime.stash_for(&repo, &f.branch).is_some(),
            repo,
            branch_exists,
            merged,
            checked_out,
        });
    }
    Ok(repos)
}

/// How a new feature's database starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FeatureDatabase {
    /// A copy of the instance's database, neutralized and made safe.
    Copy {
        /// The M17 safety level asked for.
        #[serde(default)]
        safety: SafetyLevel,
    },
    /// An empty database (created by the usual database job).
    Empty,
}

/// The copy of `source` (the base database) that becomes `feature`'s
/// database, or `None` for [`FeatureDatabase::Empty`]. `source_level` is the
/// level `source` was made safe at ([`crate::db::safety::read_stored`]); the
/// copy never gets a lower one, so a copy of an anonymized database is
/// anonymized again.
///
/// # Errors
/// [`ManageError::SameDatabase`] when `source` is `feature`'s own database
/// (a database is never copied onto itself).
pub fn feature_copy_request(
    feature: &Feature,
    source: &str,
    choice: FeatureDatabase,
    source_level: Option<SafetyLevel>,
    http_port: Option<u16>,
) -> Result<Option<DuplicateRequest>, ManageError> {
    let FeatureDatabase::Copy { safety } = choice else {
        return Ok(None);
    };
    if source == feature.database {
        return Err(ManageError::SameDatabase(source.to_owned()));
    }
    Ok(Some(DuplicateRequest {
        source: source.to_owned(),
        name: feature.database.clone(),
        neutralize: true,
        safety: source_level.map_or(safety, |l| l.max(safety)),
        http_port,
    }))
}

#[cfg(test)]
mod tests;
