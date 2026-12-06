//! Import (21.3): the pieces that carry out a reviewed preset.
//!
//! Nothing here decides *whether* to import: the caller has the developer
//! confirm a [`super::review::review`] first and checks its fingerprint.
//! This module only does what that review listed:
//!
//! - [`clone_command`] / [`clone_repo`]: `git clone` of one `[[repos]]`
//!   entry, hardened like every other git call OdHive makes
//!   ([`GIT_HARDENING`]: no hooks, no fsmonitor, no submodules) plus: only
//!   the URL's own transport allowed (`https` or `ssh`, never `file`,
//!   `ext` or `git`), `--no-recurse-submodules`, an empty template folder,
//!   `--single-branch --branch <branch>`, `--` before the URL, no terminal
//!   prompt, no input, and git's environment overrides removed
//!   ([`GIT_ENV_REMOVED`]). The URL and branch are checked again right
//!   before git runs, whatever the caller did.
//! - [`python_for`]: the interpreter on this machine of the preset's
//!   Python `major.minor`.
//! - [`apply`]: `odoo.conf` options, extra sections, Smart Reload mode and
//!   mail catcher onto a new project's configuration.
//!
//! A preset names no command, script, package or image: git is the only
//! program this module starts, with fixed arguments.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{Preset, PresetError, invalid, validate_git_url};
use crate::conf::OdooOptions;
use crate::feature::{GIT_ENV_REMOVED, GIT_HARDENING, validate_branch};
use crate::project::{ProjectConfig, ProjectError};
use crate::python::Interpreter;
use crate::setup::EnvReport;

#[cfg(test)]
mod tests;

/// Lines of git's error output kept for the error message.
const STDERR_LINES: usize = 20;
/// Longest error output line kept.
const STDERR_LINE_LEN: usize = 300;

/// Errors while carrying out an import.
#[derive(Debug, Error)]
pub enum ImportError {
    /// The preset (or the part used here) is refused.
    #[error(transparent)]
    Preset(#[from] PresetError),
    /// git is not installed.
    #[error("git not found ({0}); install git to clone the preset's repositories")]
    GitNotFound(PathBuf),
    /// `git clone` failed.
    #[error("cloning {name} failed: {stderr}")]
    GitFailed {
        /// Repository (folder) name.
        name: String,
        /// The end of git's error output.
        stderr: String,
    },
    /// The preset's Python version is not on this machine.
    #[error(
        "the preset asks for Python {0}, which is not installed here; install it (for example with `uv python install {0}`) and import again"
    )]
    NoPython(String),
    /// A file could not be read or written.
    #[error("{path}: {source}")]
    Io {
        /// File or folder.
        path: PathBuf,
        /// What failed.
        source: io::Error,
    },
    /// The project configuration with the preset applied is invalid.
    #[error(transparent)]
    Project(#[from] ProjectError),
}

/// Progress of an import, before the project's setup (whose steps are
/// reported as setup steps).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case", tag = "step")]
pub enum ImportEvent {
    /// The interpreter of the preset's Python version was found.
    Python {
        /// Python `major.minor` asked for.
        version: String,
        /// Interpreter used.
        path: String,
    },
    /// The OdHive PostgreSQL container the project uses.
    PostgresContainer {
        /// Container name.
        name: String,
        /// PostgreSQL major version.
        major: u16,
        /// `true`: created now; `false`: an existing one of that version.
        created: bool,
    },
    /// A repository is being cloned.
    Cloning {
        /// Folder name under `repos/`.
        name: String,
        /// Clone URL.
        url: String,
        /// Branch.
        branch: String,
    },
    /// A repository was cloned.
    Cloned {
        /// Folder name under `repos/`.
        name: String,
    },
    /// The project was created and registered with the preset's settings.
    ProjectCreated {
        /// Project name.
        name: String,
        /// Project folder.
        folder: String,
    },
}

/// What an import made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Imported {
    /// Project name.
    pub project: String,
    /// Project folder.
    pub folder: String,
    /// Repositories cloned, by folder under `repos/`.
    pub repos: Vec<String>,
    /// OdHive PostgreSQL container the project uses.
    pub postgres_container: Option<String>,
    /// The environment set up; `None` when setup was not asked for (run it
    /// from the project page or `odhive setup`).
    pub setup: Option<EnvReport>,
}

/// The git transport of a checked preset URL: `https` or `ssh`.
fn transport(url: &str) -> &'static str {
    if url.starts_with("https://") {
        "https"
    } else {
        "ssh"
    }
}

/// git's arguments to clone `url` at `branch` into `dest`, checked again.
///
/// # Errors
/// [`PresetError::Invalid`] when the URL or branch is refused.
pub fn clone_args(
    name: &str,
    url: &str,
    branch: &str,
    dest: &Path,
) -> Result<Vec<OsString>, PresetError> {
    validate_git_url(url).map_err(|r| invalid(format!("repos.{name}.url"), r))?;
    validate_branch(branch).map_err(|e| invalid(format!("repos.{name}.branch"), e.to_string()))?;
    let mut args: Vec<OsString> = GIT_HARDENING.iter().map(OsString::from).collect();
    args.push("-c".into());
    args.push(format!("protocol.{}.allow=always", transport(url)).into());
    for a in [
        "clone",
        "--no-recurse-submodules",
        "--template=",
        "--single-branch",
        "--no-tags",
        "--branch",
        branch,
        "--",
        url,
    ] {
        args.push(a.into());
    }
    args.push(dest.as_os_str().to_owned());
    Ok(args)
}

/// The full `git clone` command ([`clone_args`]) with git's environment
/// overrides removed, `LC_ALL=C`, no terminal prompt and no input.
///
/// # Errors
/// [`PresetError::Invalid`] when the URL or branch is refused.
pub fn clone_command(
    git: &Path,
    name: &str,
    url: &str,
    branch: &str,
    dest: &Path,
) -> Result<Command, PresetError> {
    let mut cmd = Command::new(git);
    cmd.args(clone_args(name, url, branch, dest)?);
    for key in GIT_ENV_REMOVED {
        cmd.env_remove(key);
    }
    cmd.env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(cmd)
}

/// Clones repository `name` from `url` at `branch` into `dest` (which must
/// not exist). On failure git's partial folder is removed.
///
/// # Errors
/// [`ImportError`] when the URL or branch is refused, git is missing or
/// the clone fails.
pub async fn clone_repo(
    git: &Path,
    name: &str,
    url: &str,
    branch: &str,
    dest: &Path,
) -> Result<(), ImportError> {
    let mut child = clone_command(git, name, url, branch, dest)?
        .spawn()
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => ImportError::GitNotFound(git.to_path_buf()),
            _ => ImportError::Io {
                path: git.to_path_buf(),
                source: e,
            },
        })?;
    let io_err = |source| ImportError::Io {
        path: git.to_path_buf(),
        source,
    };
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut tail = VecDeque::new();
    loop {
        let n = stderr.read(&mut buf).await.map_err(io_err)?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        while let Some(pos) = raw.iter().position(|b| *b == b'\n' || *b == b'\r') {
            let line: Vec<u8> = raw.drain(..=pos).collect();
            keep_line(&mut tail, &line[..pos]);
        }
    }
    keep_line(&mut tail, &raw);
    let status = child.wait().await.map_err(io_err)?;
    if status.success() {
        return Ok(());
    }
    if std::fs::symlink_metadata(dest).is_ok() {
        let _ = std::fs::remove_dir_all(dest);
    }
    Err(ImportError::GitFailed {
        name: name.to_owned(),
        stderr: Vec::from(tail).join("\n"),
    })
}

/// Keeps the last [`STDERR_LINES`] non-empty lines, each cut to
/// [`STDERR_LINE_LEN`] characters, control characters dropped.
fn keep_line(tail: &mut VecDeque<String>, line: &[u8]) {
    let text: String = String::from_utf8_lossy(line)
        .chars()
        .filter(|c| !c.is_control())
        .take(STDERR_LINE_LEN)
        .collect();
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if tail.len() == STDERR_LINES {
        tail.pop_front();
    }
    tail.push_back(text.to_owned());
}

/// The interpreter of Python `version` (`major.minor`) among
/// `interpreters`: a standard CPython, the newest patch release.
#[must_use]
pub fn python_for<'a>(interpreters: &'a [Interpreter], version: &str) -> Option<&'a Interpreter> {
    let (major, minor) = version.split_once('.')?;
    let (major, minor): (u8, u8) = (major.parse().ok()?, minor.parse().ok()?);
    interpreters
        .iter()
        .filter(|i| i.is_standard_cpython() && i.version.major == major && i.version.minor == minor)
        .max_by_key(|i| i.version)
}

/// Puts `preset`'s `odoo.conf` options, extra sections, Smart Reload mode
/// (every instance) and mail catcher onto `config`, and checks the result.
/// The addons paths, Python, PostgreSQL and where Odoo runs are set when
/// the project is created.
///
/// # Errors
/// [`ImportError::Project`] when the configuration is refused.
pub fn apply(config: &mut ProjectConfig, preset: &Preset) -> Result<(), ImportError> {
    config.odoo_options = OdooOptions(preset.options.clone());
    config.odoo_sections = preset
        .sections
        .iter()
        .map(|(name, entries)| (name.clone(), OdooOptions(entries.clone())))
        .collect();
    for instance in &mut config.instances {
        instance.reload_mode = preset.dev.reload;
    }
    config.mail.catch = preset.dev.mail_catcher;
    config.validate()?;
    Ok(())
}
