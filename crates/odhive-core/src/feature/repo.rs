//! Reading the state of the addons repositories (task 20.2): current branch,
//! local branches, dirty files, files changed between two refs, and the
//! Odoo modules those files belong to.
//!
//! Every git call goes through [`GitOp::command`] (argument vector, hardened,
//! names after `--end-of-options`) and [`Git::run`] adds a time limit, an
//! output cap and no standard input. Nothing here changes a repository.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use serde::Serialize;
use thiserror::Error;

use super::{FeatureError, GitOp, is_object_id, is_stash_entry};
use crate::db::is_module_name;
use crate::proc::read_capped;

/// Longest a single git call may run.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Most bytes of standard output read from one git call; more is an error,
/// never a silently shortened list.
pub const MAX_GIT_OUTPUT: u64 = 8 * 1024 * 1024;

/// Most bytes of standard error kept for an error message.
const MAX_GIT_STDERR: u64 = 4096;

/// Most dirty files listed per repository in [`RepoState`]; the total is
/// always reported.
pub const MAX_DIRTY_LISTED: usize = 500;

/// Most local branches listed per repository in [`RepoState`].
pub const MAX_BRANCHES_LISTED: usize = 1000;

/// A git call failed or was refused.
#[derive(Debug, Error)]
pub enum GitError {
    /// A name was refused before git ran.
    #[error(transparent)]
    Refused(#[from] FeatureError),
    /// The git program was not found.
    #[error("git was not found at {0:?}; install git or fix the path")]
    NotFound(PathBuf),
    /// Starting or talking to git failed.
    #[error("could not run git: {0}")]
    Io(#[source] io::Error),
    /// Git did not finish within the time limit.
    #[error("git did not finish within {}s", .0.as_secs())]
    Timeout(Duration),
    /// Git exited with an error.
    #[error("git failed ({status}): {stderr}")]
    Failed {
        /// Exit status as text.
        status: String,
        /// The end of git's error output.
        stderr: String,
    },
    /// Git wrote more than [`MAX_GIT_OUTPUT`] bytes.
    #[error("git wrote more than {MAX_GIT_OUTPUT} bytes")]
    TooLarge,
    /// Git wrote something OdHive does not understand.
    #[error("unexpected git output: {0}")]
    Unexpected(String),
    /// The folder is not inside a git repository.
    #[error("{0:?} is not inside a git repository")]
    NotARepo(PathBuf),
}

/// What a finished git call returned.
#[derive(Debug)]
pub struct GitOutput {
    /// Exit status.
    pub status: ExitStatus,
    /// Standard output (at most [`MAX_GIT_OUTPUT`] bytes).
    pub stdout: Vec<u8>,
    /// The start of standard error, invalid UTF-8 replaced.
    pub stderr: String,
}

/// Runs [`GitOp`]s with one `git` program.
#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
    timeout: Duration,
    env: Vec<(OsString, OsString)>,
}

impl Git {
    /// Git at `program` (usually `git`, found on `PATH`), with [`GIT_TIMEOUT`].
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            timeout: GIT_TIMEOUT,
            env: Vec::new(),
        }
    }

    /// The same git with another time limit.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets an extra environment variable on every call (tests use it to
    /// keep the developer's own git config out).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Runs `op` in `repo` and returns its output whatever the exit status.
    ///
    /// # Errors
    /// A refused name, git not found, a time-out or too much output.
    pub async fn run_status(&self, repo: &Path, op: &GitOp) -> Result<GitOutput, GitError> {
        let mut std_cmd = op.command(&self.program, repo)?;
        for (k, v) in &self.env {
            std_cmd.env(k, v);
        }
        let mut cmd = tokio::process::Command::from(std_cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => GitError::NotFound(self.program.clone()),
            _ => GitError::Io(e),
        })?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let finished = async {
            let (out, err) = tokio::try_join!(
                read_capped(stdout, MAX_GIT_OUTPUT),
                read_capped(stderr, MAX_GIT_STDERR)
            )?;
            let status = child.wait().await?;
            Ok::<_, io::Error>((status, out, err))
        };
        let (status, stdout, stderr) = tokio::time::timeout(self.timeout, finished)
            .await
            .map_err(|_| GitError::Timeout(self.timeout))?
            .map_err(GitError::Io)?;
        if stdout.len() as u64 > MAX_GIT_OUTPUT {
            return Err(GitError::TooLarge);
        }
        let stderr = String::from_utf8_lossy(&stderr[..stderr.len().min(MAX_GIT_STDERR as usize)])
            .trim()
            .to_owned();
        Ok(GitOutput {
            status,
            stdout,
            stderr,
        })
    }

    /// Runs `op` in `repo`; a non-zero exit status is an error.
    ///
    /// # Errors
    /// As [`Git::run_status`], and [`GitError::Failed`].
    pub async fn run(&self, repo: &Path, op: &GitOp) -> Result<Vec<u8>, GitError> {
        let out = self.run_status(repo, op).await?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(GitError::Failed {
                status: out.status.to_string(),
                stderr: out.stderr,
            })
        }
    }

    /// The checked-out branch; `None` when the head is detached.
    ///
    /// # Errors
    /// As [`Git::run`].
    pub async fn current_branch(&self, repo: &Path) -> Result<Option<String>, GitError> {
        let out = self.run(repo, &GitOp::CurrentBranch).await?;
        let name = utf8(out)?.trim().to_owned();
        Ok((!name.is_empty()).then_some(name))
    }

    /// The URL of the remote the checked-out branch tracks (else `origin`,
    /// else the only remote); `None` when the repository has no remote.
    /// Git reads its configuration only, it never contacts the remote.
    ///
    /// # Errors
    /// As [`Git::run_status`], and [`GitError::Failed`] for another failure.
    pub async fn remote_url(&self, repo: &Path) -> Result<Option<String>, GitError> {
        let out = self.run_status(repo, &GitOp::RemoteUrl).await?;
        if out.status.code() == Some(128) && out.stderr.contains("No remote configured") {
            return Ok(None);
        }
        if !out.status.success() {
            return Err(GitError::Failed {
                status: out.status.to_string(),
                stderr: out.stderr,
            });
        }
        let url = utf8(out.stdout)?.trim().to_owned();
        Ok((!url.is_empty()).then_some(url))
    }

    /// Local branch names, sorted.
    ///
    /// # Errors
    /// As [`Git::run`].
    pub async fn branches(&self, repo: &Path) -> Result<Vec<String>, GitError> {
        let out = utf8(self.run(repo, &GitOp::Branches).await?)?;
        let mut names: Vec<String> = out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// Changed and untracked files of the working tree.
    ///
    /// # Errors
    /// As [`Git::run`], and [`GitError::Unexpected`] for output that is not
    /// porcelain v1.
    pub async fn status(&self, repo: &Path) -> Result<Vec<DirtyFile>, GitError> {
        parse_status(&self.run(repo, &GitOp::Status).await?)
    }

    /// Files that differ between `from` and `to` (`None`: the working
    /// tree), relative to the repository root.
    ///
    /// # Errors
    /// As [`Git::run`].
    pub async fn diff_files(
        &self,
        repo: &Path,
        from: &str,
        to: Option<&str>,
    ) -> Result<Vec<PathBuf>, GitError> {
        let op = GitOp::DiffNames {
            from: from.to_owned(),
            to: to.map(str::to_owned),
        };
        Ok(z_paths(&self.run(repo, &op).await?))
    }

    /// The best common ancestor of `a` and `b`, as a full object id.
    ///
    /// # Errors
    /// As [`Git::run`] (git fails when there is none), and
    /// [`GitError::Unexpected`] for anything but one object id.
    pub async fn merge_base(&self, repo: &Path, a: &str, b: &str) -> Result<String, GitError> {
        let op = GitOp::MergeBase {
            a: a.to_owned(),
            b: b.to_owned(),
        };
        let out = utf8(self.run(repo, &op).await?)?;
        let oid = out.trim();
        if is_object_id(oid) {
            Ok(oid.to_owned())
        } else {
            Err(GitError::Unexpected(truncate(oid)))
        }
    }

    /// Files changed on `feature` since it left `base`: the working tree
    /// against `merge-base base feature`, plus untracked files. This is the
    /// test runner's "modules changed on this feature" input.
    ///
    /// # Errors
    /// As [`Git::run`].
    pub async fn changed_since_base(
        &self,
        repo: &Path,
        base: &str,
        feature: &str,
    ) -> Result<Vec<PathBuf>, GitError> {
        let mb = self.merge_base(repo, base, feature).await?;
        let mut files: BTreeSet<PathBuf> = self
            .diff_files(repo, &mb, None)
            .await?
            .into_iter()
            .collect();
        files.extend(
            self.status(repo)
                .await?
                .into_iter()
                .filter(DirtyFile::is_untracked)
                .map(|f| f.path),
        );
        Ok(files.into_iter().collect())
    }

    /// OdHive-readable stash entries, newest first: `(object id, stash@{n})`.
    ///
    /// # Errors
    /// As [`Git::run`], and [`GitError::Unexpected`] for a line that is not
    /// an object id and a stash entry.
    pub async fn stash_list(&self, repo: &Path) -> Result<Vec<(String, String)>, GitError> {
        let out = utf8(self.run(repo, &GitOp::StashList).await?)?;
        out.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|line| {
                line.trim()
                    .split_once(' ')
                    .filter(|(oid, entry)| is_object_id(oid) && is_stash_entry(entry))
                    .map(|(oid, entry)| (oid.to_owned(), entry.to_owned()))
                    .ok_or_else(|| GitError::Unexpected(truncate(line)))
            })
            .collect()
    }

    /// Whether `branch` is merged into `into` (`merge-base --is-ancestor`).
    ///
    /// # Errors
    /// As [`Git::run_status`], and [`GitError::Failed`] for an exit status
    /// other than 0 (merged) or 1 (not merged), e.g. a missing branch.
    pub async fn is_merged(&self, repo: &Path, branch: &str, into: &str) -> Result<bool, GitError> {
        let op = GitOp::IsMerged {
            branch: branch.to_owned(),
            into: into.to_owned(),
        };
        let out = self.run_status(repo, &op).await?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(GitError::Failed {
                status: out.status.to_string(),
                stderr: out.stderr,
            }),
        }
    }

    /// The state of one repository, found from `dir` (an addons path).
    ///
    /// # Errors
    /// [`GitError::NotARepo`] when `dir` is not inside a repository, or the
    /// first failed git call.
    pub async fn repo_state(&self, dir: &Path) -> Result<RepoState, GitError> {
        let head = crate::git::head(dir).ok_or_else(|| GitError::NotARepo(dir.to_path_buf()))?;
        let root = PathBuf::from(&head.repo);
        let branch = self.current_branch(&root).await?;
        let mut branches = self.branches(&root).await?;
        let branches_total = branches.len();
        branches.truncate(MAX_BRANCHES_LISTED);
        let mut dirty = self.status(&root).await?;
        let dirty_total = dirty.len();
        dirty.truncate(MAX_DIRTY_LISTED);
        Ok(RepoState {
            root: head.repo,
            addons_paths: vec![dir.display().to_string()],
            branch,
            commit: head.commit,
            branches,
            branches_total,
            dirty,
            dirty_total,
        })
    }

    /// The state of every repository behind `addons_paths`, one entry per
    /// repository root (several addons paths in one repository share it),
    /// in the order the paths are given. A path whose repository cannot be
    /// read is reported in [`ReposOverview::problems`] and does not hide
    /// the others.
    pub async fn repos_state(&self, addons_paths: &[PathBuf]) -> ReposOverview {
        let mut overview = ReposOverview::default();
        let mut by_root: BTreeMap<String, usize> = BTreeMap::new();
        for dir in addons_paths {
            let root = crate::git::head(dir).map(|h| h.repo);
            if let Some(i) = root.as_ref().and_then(|r| by_root.get(r)) {
                overview.repos[*i]
                    .addons_paths
                    .push(dir.display().to_string());
                continue;
            }
            match self.repo_state(dir).await {
                Ok(state) => {
                    by_root.insert(state.root.clone(), overview.repos.len());
                    overview.repos.push(state);
                }
                Err(e) => overview.problems.push(RepoProblem {
                    addons_path: dir.display().to_string(),
                    not_a_repo: matches!(e, GitError::NotARepo(_)),
                    message: e.to_string(),
                }),
            }
        }
        overview
    }
}

/// One changed or untracked file of a working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct DirtyFile {
    /// Path relative to the repository root.
    #[schema(value_type = String)]
    pub path: PathBuf,
    /// Git's two-letter code (`XY`): index then working tree, `??` for
    /// untracked.
    pub code: String,
}

impl DirtyFile {
    /// Whether git does not track the file yet.
    #[must_use]
    pub fn is_untracked(&self) -> bool {
        self.code == "??"
    }
}

/// The state of one addons repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct RepoState {
    /// Working tree root.
    pub root: String,
    /// The project's addons paths inside this repository.
    pub addons_paths: Vec<String>,
    /// Checked-out branch; `None` when the head is detached.
    pub branch: Option<String>,
    /// Abbreviated commit when the head is detached.
    pub commit: Option<String>,
    /// Local branches, sorted, at most [`MAX_BRANCHES_LISTED`].
    pub branches: Vec<String>,
    /// Number of local branches.
    pub branches_total: usize,
    /// Changed and untracked files, at most [`MAX_DIRTY_LISTED`].
    pub dirty: Vec<DirtyFile>,
    /// Number of changed and untracked files.
    pub dirty_total: usize,
}

/// An addons path whose repository could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct RepoProblem {
    /// The addons path.
    pub addons_path: String,
    /// The path is not inside a git repository at all.
    pub not_a_repo: bool,
    /// What went wrong.
    pub message: String,
}

/// The repositories behind a project's addons paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct ReposOverview {
    /// One entry per repository.
    pub repos: Vec<RepoState>,
    /// Addons paths that could not be read.
    pub problems: Vec<RepoProblem>,
}

/// The Odoo modules a list of changed files belongs to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct ChangedModules {
    /// Module names, sorted.
    pub modules: BTreeSet<String>,
    /// Changed files that belong to no module of an addons path (outside
    /// every addons path, directly in one, or in a folder without a
    /// manifest).
    pub other_files: usize,
}

/// Maps `files` (relative to the repository root `root`, as git prints
/// them) to the modules that hold them.
///
/// A file belongs to module `m` when it lies under `<addons path>/m/` for
/// one of `addons_paths` (the deepest one that contains it) and `m` is a
/// module name with a `__manifest__.py`, either on disk or among `files`
/// (a module added or removed between the two refs). Odoo loads modules
/// only from the direct subfolders of an addons path, so that folder is the
/// closest one above the file that can hold the manifest Odoo reads.
/// Absolute paths and paths with `..` or `.` parts are never mapped.
#[must_use]
pub fn changed_modules(root: &Path, addons_paths: &[PathBuf], files: &[PathBuf]) -> ChangedModules {
    let listed: BTreeSet<&Path> = files.iter().map(PathBuf::as_path).collect();
    let mut result = ChangedModules::default();
    for file in files {
        match module_of(root, addons_paths, file, &listed) {
            Some(m) => {
                result.modules.insert(m);
            }
            None => result.other_files += 1,
        }
    }
    result
}

fn module_of(
    root: &Path,
    addons_paths: &[PathBuf],
    file: &Path,
    listed: &BTreeSet<&Path>,
) -> Option<String> {
    if !file.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let full = root.join(file);
    let addons = addons_paths
        .iter()
        .filter(|a| a.starts_with(root) && full.starts_with(a))
        .max_by_key(|a| a.components().count())?;
    let rel = full.strip_prefix(addons).ok()?;
    let mut parts = rel.components();
    let name = parts.next()?.as_os_str().to_str()?;
    parts.next()?; // a file directly in the addons path is no module's
    if !is_module_name(name) {
        return None;
    }
    let manifest = addons.join(name).join("__manifest__.py");
    let on_disk = manifest.is_file();
    let in_list = manifest
        .strip_prefix(root)
        .is_ok_and(|m| listed.contains(m));
    (on_disk || in_list).then(|| name.to_owned())
}

/// Parses `git status --porcelain=v1 -z` output.
fn parse_status(out: &[u8]) -> Result<Vec<DirtyFile>, GitError> {
    let mut files = Vec::new();
    let mut entries = out.split(|b| *b == 0).filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            return Err(GitError::Unexpected(truncate(&String::from_utf8_lossy(
                entry,
            ))));
        }
        let code = String::from_utf8_lossy(&entry[..2]).into_owned();
        // Renames and copies carry the original path as the next entry
        // (not expected with --no-renames, skipped all the same).
        if matches!(entry[0], b'R' | b'C') {
            entries.next();
        }
        files.push(DirtyFile {
            path: PathBuf::from(OsStr::from_bytes(&entry[3..])),
            code,
        });
    }
    Ok(files)
}

/// NUL-separated paths.
fn z_paths(out: &[u8]) -> Vec<PathBuf> {
    out.split(|b| *b == 0)
        .filter(|e| !e.is_empty())
        .map(|e| PathBuf::from(OsStr::from_bytes(e)))
        .collect()
}

fn utf8(out: Vec<u8>) -> Result<String, GitError> {
    String::from_utf8(out).map_err(|_| GitError::Unexpected("output is not UTF-8".to_owned()))
}

fn truncate(text: &str) -> String {
    text.chars().take(200).collect()
}

#[cfg(test)]
mod tests;
