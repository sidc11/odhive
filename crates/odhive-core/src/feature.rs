//! Feature branches (M20): a *feature* is a git branch of the project's
//! addons repository together with its own database.
//!
//! This module holds the decisions of task 20.1 as code, so later tasks build
//! on one place:
//!
//! - **Git access:** the `git` program with an argument vector, never a
//!   shell and never a library (principle 5; `git` is already in the Env
//!   check, and git's own checks of the working tree are the ones developers
//!   know). Only the operations of [`GitOp`] exist: `status`, `branch`
//!   (list, current, create, delete when merged), `switch`, `stash`
//!   (push, list, apply, drop), `diff --name-only`, `merge-base`. There is
//!   no `reset`, `clean`, `checkout -f`, `branch -D`, `switch --force` /
//!   `--discard-changes`, `push`, `fetch` or `pull`. Every git call gets
//!   the same hardening ([`GIT_HARDENING`]): repository hooks and the
//!   file-system monitor are off (both run programs from the repository),
//!   no pager, no optional locks, no external diff or text conversion, and
//!   `protocol.allow=never`, so even a partial clone's lazy fetch cannot
//!   reach the network. `GIT_*` variables that would point git at another
//!   repository or index are removed ([`GIT_ENV_REMOVED`]). Every
//!   user-chosen name passes [`validate_branch`] and comes after
//!   `--end-of-options`, so a name can never become an option.
//! - **One checkout, switched in place.** The addons path stays the same
//!   folder, so `odoo.conf`, the module index, Smart Reload's watcher and
//!   the developer's editor keep working. Git worktrees (one folder per
//!   feature, two features running at once) cost a second addons path per
//!   feature, a second module index and more disk; they are not in v0.2.
//! - **Dirty working tree:** a switch never discards work. The switch
//!   dialog lists the dirty files and offers **Stash** (`git stash push
//!   --include-untracked` with OdHive's message, [`stash_message`]; the
//!   stash commit is recorded with the branch left and applied with `--index`
//!   when the developer comes back, then dropped only after it applied) or
//!   **Cancel**. OdHive does not commit for the developer: "Commit first"
//!   closes the dialog and leaves the commit to their own tools (their
//!   hooks, their signing).
//! - **Where the link is stored:** `odhive.toml` `[[features]]`
//!   ([`Feature`]): name, branch, base branch, the instance it belongs to,
//!   its database and the repositories it branches. Runtime state (current
//!   feature, last used, OdHive's stashes) lives next to the project's other
//!   state files, not in `odhive.toml`.
//! - **Database:** one per feature, used by one instance of the project
//!   (the first by default). Its name is that instance's database plus
//!   `_<feature>` ([`feature_database`]), checked like every database name
//!   (principle 7). It never is one of the project's instance databases,
//!   so finishing a feature can never drop an instance's own database.
//!   The base database is copied with M17's client-safe level, or the new
//!   database starts empty.
//! - **Several addons repositories:** a feature names the repositories it
//!   branches (its `repos`, entries of the project's `addons_paths`; the
//!   first one by default). A switch moves all of them together, and rolls
//!   all of them back if one fails; repositories a feature does not name
//!   stay as they are.
//! - **Changed modules:** the files that differ between two refs
//!   (`git diff --name-only -z`), each mapped to the closest folder above it
//!   that holds a `__manifest__.py`, inside an addons path. A switch updates
//!   (`-u`) the modules changed between the two branch tips; the test
//!   runner's "modules changed on this feature" scope (left for M20 by
//!   19.2) diffs the working tree against the merge base of the feature and
//!   its base branch, plus untracked files from `status`.
//! - **Finish:** the branch is deleted with `git branch --delete` (never
//!   `-D`) and only when `merge-base --is-ancestor` says it is merged into
//!   its base; the database is kept or dropped after a typed confirm.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::names::{self, MAX_DB_NAME_LEN};

pub mod manage;
pub mod repo;
pub mod switch;

/// Prefix of the branch OdHive creates for a new feature.
pub const BRANCH_PREFIX: &str = "feature/";

/// Longest feature name.
pub const MAX_FEATURE_NAME_LEN: usize = 40;

/// Longest branch name accepted.
pub const MAX_BRANCH_LEN: usize = 200;

/// Most features per project.
pub const MAX_FEATURES: usize = 64;

/// Arguments placed before every git subcommand.
pub const GIT_HARDENING: [&str; 14] = [
    "--no-pager",
    "--no-optional-locks",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "protocol.allow=never",
    "-c",
    "submodule.recurse=false",
    "-c",
    "advice.detachedHead=false",
    "-c",
    "color.ui=false",
];

/// Environment variables removed from every git call: each would make git
/// read another repository, index or config than the addons repository.
pub const GIT_ENV_REMOVED: [&str; 11] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_EXTERNAL_DIFF",
];

/// A feature, branch or database name was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FeatureError {
    /// Feature name does not match `^[a-z0-9][a-z0-9_-]{0,39}$`.
    #[error(
        "invalid feature name {0:?}: use 1-40 lowercase letters, digits, '_' or '-', starting with a letter or digit"
    )]
    Name(String),
    /// Branch name breaks git's ref rules or OdHive's stricter ones.
    #[error(
        "invalid branch name {0:?}: use letters, digits, '.', '_', '-' and '/' between parts, not starting with '-'"
    )]
    Branch(String),
    /// The feature's database name would be too long or invalid.
    #[error(
        "the database for feature {feature:?} ({database:?}) is too long or invalid; use a shorter feature name"
    )]
    Database {
        /// Feature name.
        feature: String,
        /// Derived or configured database name.
        database: String,
    },
    /// A stash entry or object id is not what OdHive writes.
    #[error("invalid stash reference {0:?}")]
    Stash(String),
    /// More than [`MAX_FEATURES`] features.
    #[error("a project can have at most {MAX_FEATURES} features")]
    TooMany,
    /// Two features share a name, branch or database.
    #[error("feature {0:?}: name, branch or database is used by another feature")]
    Duplicate(String),
    /// A feature's database is one of the project's instance databases.
    #[error("feature {feature:?}: database {database:?} is an instance's own database")]
    InstanceDatabase {
        /// Feature name.
        feature: String,
        /// Database name.
        database: String,
    },
    /// A feature names an instance the project does not have.
    #[error("feature {feature:?}: unknown instance {instance:?}")]
    UnknownInstance {
        /// Feature name.
        feature: String,
        /// Instance id.
        instance: String,
    },
    /// A feature names a repository that is not one of the addons paths.
    #[error("feature {feature:?}: {repo:?} is not one of the project's addons paths")]
    UnknownRepo {
        /// Feature name.
        feature: String,
        /// The `repos` entry.
        repo: PathBuf,
    },
    /// A feature names no repository, or one twice.
    #[error("feature {0:?}: list each repository once, at least one")]
    Repos(String),
}

/// One `[[features]]` entry of `odhive.toml`.
///
/// ```toml
/// [[features]]
/// name = "invoice-qr"
/// branch = "feature/invoice-qr"
/// base = "19.0"
/// instance = "main"
/// database = "shop_invoice-qr"
/// repos = ["addons"]
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Feature {
    /// Feature name ([`validate_feature_name`]).
    pub name: String,
    /// The git branch, in every repository of `repos`.
    pub branch: String,
    /// The branch it started from and is merged into.
    pub base: String,
    /// The instance that runs on the feature's database.
    pub instance: String,
    /// The feature's own database.
    pub database: String,
    /// The repositories the feature branches: entries of the project's
    /// `addons_paths`, as written there.
    #[schema(value_type = Vec<String>)]
    pub repos: Vec<PathBuf>,
}

/// Validates a feature name: `^[a-z0-9][a-z0-9_-]{0,39}$`.
///
/// # Errors
/// [`FeatureError::Name`] when `name` does not match.
pub fn validate_feature_name(name: &str) -> Result<(), FeatureError> {
    let bytes = name.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= MAX_FEATURE_NAME_LEN
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(FeatureError::Name(name.to_owned()))
    }
}

/// Validates a local branch name: git's ref rules (`git check-ref-format
/// --branch`) narrowed to `[A-Za-z0-9._/-]`, at most [`MAX_BRANCH_LEN`]
/// bytes, never starting with `-` (an option) and never `HEAD`.
///
/// # Errors
/// [`FeatureError::Branch`] when `name` is refused.
pub fn validate_branch(name: &str) -> Result<(), FeatureError> {
    let charset = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));
    let parts_ok = name.split('/').all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && !part.ends_with('.')
            && !part.ends_with(".lock")
    });
    let ok = !name.is_empty()
        && name.len() <= MAX_BRANCH_LEN
        && charset
        && parts_ok
        && !name.starts_with('-')
        && !name.contains("..")
        && name != "HEAD";
    if ok {
        Ok(())
    } else {
        Err(FeatureError::Branch(name.to_owned()))
    }
}

/// The branch OdHive creates for feature `name`: `feature/<name>`.
///
/// # Errors
/// [`FeatureError::Name`] when `name` is not a feature name.
pub fn feature_branch(name: &str) -> Result<String, FeatureError> {
    validate_feature_name(name)?;
    Ok(format!("{BRANCH_PREFIX}{name}"))
}

/// The database of feature `name` for an instance whose own database is
/// `instance_db`: `<instance_db>_<name>`.
///
/// # Errors
/// [`FeatureError::Name`] or, when the result is longer than PostgreSQL
/// allows or not a valid database name, [`FeatureError::Database`].
pub fn feature_database(instance_db: &str, name: &str) -> Result<String, FeatureError> {
    validate_feature_name(name)?;
    let database = format!("{instance_db}_{name}");
    if database.len() > MAX_DB_NAME_LEN || names::validate_db_name(&database).is_err() {
        return Err(FeatureError::Database {
            feature: name.to_owned(),
            database,
        });
    }
    Ok(database)
}

/// The message of the stash OdHive makes when leaving `branch` (a
/// feature's branch or its base).
///
/// # Errors
/// [`FeatureError::Branch`] when `branch` is not a branch name.
pub fn stash_message(branch: &str) -> Result<String, FeatureError> {
    validate_branch(branch)?;
    Ok(format!("odhive: leaving {branch}"))
}

/// Whether `text` is a full git object id (SHA-1 or SHA-256, lowercase hex).
#[must_use]
pub fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether `text` is a stash entry `stash@{<n>}`.
#[must_use]
pub fn is_stash_entry(text: &str) -> bool {
    text.strip_prefix("stash@{")
        .and_then(|rest| rest.strip_suffix('}'))
        .is_some_and(|n| !n.is_empty() && n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The git operations OdHive runs; nothing else is ever passed to git.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitOp {
    /// Dirty and untracked files, NUL-separated porcelain v1.
    Status,
    /// The checked-out branch (empty when the head is detached).
    CurrentBranch,
    /// Local branch names, one per line.
    Branches,
    /// The URL of the remote the checked-out branch tracks (else `origin`,
    /// else the only remote), as `git ls-remote --get-url` prints it
    /// without contacting it; exit status 128 when there is no remote.
    RemoteUrl,
    /// Creates `branch` at `base`, without switching to it.
    CreateBranch {
        /// New branch.
        branch: String,
        /// Where it starts.
        base: String,
    },
    /// Switches the working tree to an existing local branch; git refuses
    /// when local changes would be overwritten.
    Switch {
        /// Branch to check out.
        branch: String,
    },
    /// Stashes tracked and untracked changes with OdHive's message.
    StashPush {
        /// Branch being left ([`stash_message`]).
        branch: String,
    },
    /// Stash entries as `<object id> <stash@{n}>`, one per line.
    StashList,
    /// Applies a stash (by object id) with its index.
    StashApply {
        /// Stash commit.
        oid: String,
    },
    /// Drops one stash entry.
    StashDrop {
        /// `stash@{n}`.
        entry: String,
    },
    /// Files that differ between `from` and `to` (or the working tree).
    DiffNames {
        /// Older side.
        from: String,
        /// Newer side; `None` = the working tree.
        to: Option<String>,
    },
    /// The best common ancestor of two branches.
    MergeBase {
        /// One branch.
        a: String,
        /// The other.
        b: String,
    },
    /// Whether `branch` is merged into `into` (exit status 0 = yes, 1 = no).
    IsMerged {
        /// Feature branch.
        branch: String,
        /// Base branch.
        into: String,
    },
    /// Deletes a merged branch (`--delete`, never `-D`).
    DeleteMerged {
        /// Branch to delete.
        branch: String,
    },
}

impl GitOp {
    /// Checks every name the operation carries.
    ///
    /// # Errors
    /// The first refused name.
    pub fn validate(&self) -> Result<(), FeatureError> {
        match self {
            Self::Status
            | Self::CurrentBranch
            | Self::Branches
            | Self::RemoteUrl
            | Self::StashList => Ok(()),
            Self::CreateBranch { branch, base } => {
                validate_branch(branch)?;
                validate_rev(base)
            }
            Self::Switch { branch } | Self::DeleteMerged { branch } => validate_branch(branch),
            Self::StashPush { branch } => validate_branch(branch),
            Self::StashApply { oid } => {
                if is_object_id(oid) {
                    Ok(())
                } else {
                    Err(FeatureError::Stash(oid.clone()))
                }
            }
            Self::StashDrop { entry } => {
                if is_stash_entry(entry) {
                    Ok(())
                } else {
                    Err(FeatureError::Stash(entry.clone()))
                }
            }
            Self::DiffNames { from, to } => {
                validate_rev(from)?;
                to.as_deref().map_or(Ok(()), validate_rev)
            }
            Self::MergeBase { a, b } => {
                validate_rev(a)?;
                validate_rev(b)
            }
            Self::IsMerged { branch, into } => {
                validate_branch(branch)?;
                validate_branch(into)
            }
        }
    }

    /// The subcommand's arguments (without [`GIT_HARDENING`]); names come
    /// after `--end-of-options`.
    ///
    /// # Errors
    /// The first refused name ([`GitOp::validate`]).
    pub fn args(&self) -> Result<Vec<OsString>, FeatureError> {
        self.validate()?;
        let v: Vec<String> = match self {
            Self::Status => strings(&[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
                "--ignore-submodules=all",
            ]),
            Self::CurrentBranch => strings(&["branch", "--show-current"]),
            Self::Branches => strings(&["branch", "--list", "--format=%(refname:short)"]),
            Self::RemoteUrl => strings(&["ls-remote", "--get-url"]),
            Self::CreateBranch { branch, base } => with_names(
                &["branch", "--no-track", "--end-of-options"],
                [branch.as_str(), base.as_str()],
            ),
            Self::Switch { branch } => with_names(
                &["switch", "--no-guess", "--end-of-options"],
                [branch.as_str()],
            ),
            Self::StashPush { branch } => {
                let mut v = strings(&["stash", "push", "--include-untracked"]);
                v.push(format!("--message={}", stash_message(branch)?));
                v
            }
            Self::StashList => strings(&["stash", "list", "--format=%H %gd"]),
            Self::StashApply { oid } => with_names(
                &["stash", "apply", "--index", "--end-of-options"],
                [oid.as_str()],
            ),
            Self::StashDrop { entry } => {
                with_names(&["stash", "drop", "--end-of-options"], [entry.as_str()])
            }
            Self::DiffNames { from, to } => {
                let mut v = with_names(
                    &[
                        "diff",
                        "--name-only",
                        "-z",
                        "--no-renames",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--ignore-submodules=all",
                        "--end-of-options",
                    ],
                    std::iter::once(from.as_str()).chain(to.as_deref()),
                );
                v.push("--".to_owned());
                v
            }
            Self::MergeBase { a, b } => with_names(
                &["merge-base", "--end-of-options"],
                [a.as_str(), b.as_str()],
            ),
            Self::IsMerged { branch, into } => with_names(
                &["merge-base", "--is-ancestor", "--end-of-options"],
                [branch.as_str(), into.as_str()],
            ),
            Self::DeleteMerged { branch } => with_names(
                &["branch", "--delete", "--end-of-options"],
                [branch.as_str()],
            ),
        };
        Ok(v.into_iter().map(OsString::from).collect())
    }

    /// The full command: `git` (`program`) with [`GIT_HARDENING`] and the
    /// operation's arguments, run in `repo`, with [`GIT_ENV_REMOVED`]
    /// cleared, `LC_ALL=C` (stable messages) and no terminal prompt.
    ///
    /// # Errors
    /// The first refused name ([`GitOp::validate`]).
    pub fn command(&self, program: &Path, repo: &Path) -> Result<Command, FeatureError> {
        let mut cmd = Command::new(program);
        cmd.args(GIT_HARDENING).args(self.args()?).current_dir(repo);
        for key in GIT_ENV_REMOVED {
            cmd.env_remove(key);
        }
        cmd.env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
        Ok(cmd)
    }
}

/// A revision OdHive passes to `diff` / `merge-base`: a branch name or a
/// full object id.
fn validate_rev(rev: &str) -> Result<(), FeatureError> {
    if is_object_id(rev) {
        Ok(())
    } else {
        validate_branch(rev)
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

fn with_names<'a>(parts: &[&str], names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut v = strings(parts);
    v.extend(names.into_iter().map(str::to_owned));
    v
}

/// Checks a project's `[[features]]`: each feature on its own, then that
/// names, branches and databases are unique, that every feature names a
/// known instance and known addons paths, and that no feature database is
/// an instance's own database.
///
/// `instances` are the project's `(instance id, database)` pairs and
/// `addons_paths` its addons path entries as written in `odhive.toml`.
///
/// # Errors
/// The first violated rule.
pub fn validate_features(
    features: &[Feature],
    instances: &[(String, String)],
    addons_paths: &[PathBuf],
) -> Result<(), FeatureError> {
    if features.len() > MAX_FEATURES {
        return Err(FeatureError::TooMany);
    }
    let mut seen = HashSet::new();
    for f in features {
        validate_feature_name(&f.name)?;
        validate_branch(&f.branch)?;
        validate_branch(&f.base)?;
        if names::validate_db_name(&f.database).is_err() {
            return Err(FeatureError::Database {
                feature: f.name.clone(),
                database: f.database.clone(),
            });
        }
        if !instances.iter().any(|(id, _)| *id == f.instance) {
            return Err(FeatureError::UnknownInstance {
                feature: f.name.clone(),
                instance: f.instance.clone(),
            });
        }
        if instances.iter().any(|(_, db)| *db == f.database) {
            return Err(FeatureError::InstanceDatabase {
                feature: f.name.clone(),
                database: f.database.clone(),
            });
        }
        if f.branch == f.base {
            return Err(FeatureError::Branch(f.branch.clone()));
        }
        let unique_repos: HashSet<_> = f.repos.iter().collect();
        if f.repos.is_empty() || unique_repos.len() != f.repos.len() {
            return Err(FeatureError::Repos(f.name.clone()));
        }
        if let Some(repo) = f.repos.iter().find(|r| !addons_paths.contains(r)) {
            return Err(FeatureError::UnknownRepo {
                feature: f.name.clone(),
                repo: repo.clone(),
            });
        }
        for key in [
            format!("n:{}", f.name),
            format!("b:{}", f.branch),
            format!("d:{}", f.database),
        ] {
            if !seen.insert(key) {
                return Err(FeatureError::Duplicate(f.name.clone()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
