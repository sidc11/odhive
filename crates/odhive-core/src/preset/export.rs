//! Export (21.2): a [`Preset`] built from a project, with everything that
//! must not travel left out and listed.
//!
//! Two steps, so the rules are tested without git or a venv:
//!
//! - [`gather`] reads what `odhive.toml` does not hold: for each addons
//!   path its repository's root, checked-out branch and remote URL (git
//!   reads its configuration only, [`Git::remote_url`]), and the venv's
//!   Python `major.minor` from `.venv/pyvenv.cfg` (no program is run).
//! - [`build`] turns the project and those facts into a preset. It only
//!   copies what [`Preset::validate`] accepts and lists the rest in
//!   [`Exported::left_out`] with a plain reason: options [`exclusion`]
//!   names (secrets, paths, machine settings, OdHive's own), addons paths
//!   that are not the root of a git repository with a shareable remote and
//!   a branch, a Python version that is not `3.x`, and `[options]` entries
//!   the import would refuse against Odoo's option schema
//!   ([`super::review::check_options`]: unknown to that Odoo version, a
//!   secret or a path for Odoo, or a value of the wrong type). Credentials in a remote
//!   URL are removed before it is checked; they never reach the preset or
//!   the summary. Left-out options are named by key only, never by value.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{
    OdooRun, PostgresRun, Preset, PresetError, PresetRepo, exclusion, validate_git_url,
    validate_option, validate_python, validate_repo_name,
};
use crate::config::{Edition, SourceEntry};
use crate::container::postgres::IMAGES as PG_IMAGES;
use crate::feature::repo::Git;
use crate::feature::validate_branch;
use crate::project::ProjectConfig;
use crate::venv::VENV_DIR;
use crate::version::OdooVersion;

#[cfg(test)]
mod tests;

/// Longest `pyvenv.cfg` read; real ones are a few hundred bytes.
const MAX_PYVENV: u64 = 8 * 1024;

/// What [`gather`] found about one addons path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoFacts {
    /// The addons path as the project lists it (for the summary).
    pub addons_path: String,
    /// Root of the git repository the path is in; `None` = not in one.
    pub root: Option<PathBuf>,
    /// The path is the repository's root (not a folder inside it).
    pub at_root: bool,
    /// Checked-out branch; `None` when the head is detached.
    pub branch: Option<String>,
    /// Remote URL as git reports it; `None` = no remote.
    pub url: Option<String>,
    /// Why the repository could not be read, if it could not.
    pub problem: Option<String>,
}

/// What a project's `odhive.toml` does not say, found by [`gather`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportFacts {
    /// Odoo series of the Community source.
    pub version: OdooVersion,
    /// Enterprise when the project has an Enterprise source.
    pub edition: Edition,
    /// The venv's Python, as written in `pyvenv.cfg` (`3.12.3`); `None` =
    /// no venv or not readable.
    pub python: Option<String>,
    /// Major version of the project's PostgreSQL container, when it uses
    /// one and the container engine said.
    pub postgres_major: Option<u16>,
    /// One entry per addons path, in order.
    pub repos: Vec<RepoFacts>,
}

/// Something of the project the preset does not carry, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct LeftOut {
    /// What was left out, e.g. `option admin_passwd` or `addons path addons`.
    pub item: String,
    /// Why, in plain language.
    pub reason: String,
}

/// A built preset and what it leaves out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    /// The preset; it passes [`Preset::validate`].
    pub preset: Preset,
    /// What stayed out, in the order the project lists it.
    pub left_out: Vec<LeftOut>,
}

fn left(item: impl Into<String>, reason: impl Into<String>) -> LeftOut {
    LeftOut {
        item: item.into(),
        reason: reason.into(),
    }
}

/// Builds the preset of `config` from `facts`.
///
/// # Errors
/// [`PresetError`] when the result still breaks a limit of the format
/// (more than [`super::MAX_OPTIONS`] options or [`super::MAX_SECTIONS`]
/// sections).
pub fn build(config: &ProjectConfig, facts: &ExportFacts) -> Result<Exported, PresetError> {
    let mut preset = Preset::new(facts.version, facts.edition);
    let mut out = Vec::new();
    preset.name = Some(config.name.clone());
    if config.odoo.container {
        preset.odoo.run = OdooRun::Container;
    } else if let Some(full) = &facts.python {
        match python_major_minor(full) {
            Some(version) if validate_python(&version).is_ok() => preset.python = Some(version),
            _ => out.push(left(
                "Python version",
                format!("{full:?} is not a Python 3.10-3.19 version; the teammate gets the one OdHive picks"),
            )),
        }
    }
    if config.postgres.container.is_some() {
        preset.postgres.run = PostgresRun::Container;
        match facts.postgres_major {
            Some(major) if PG_IMAGES.iter().any(|i| i.major == major) => {
                preset.postgres.major = Some(major);
            }
            Some(major) => out.push(left(
                "PostgreSQL version",
                format!(
                    "PostgreSQL {major} is not one OdHive offers; the teammate gets the default"
                ),
            )),
            None => out.push(left(
                "PostgreSQL version",
                "the container engine did not say; the teammate gets the default",
            )),
        }
    }
    preset.dev.mail_catcher = config.mail.catch;
    if let Some(first) = config.instances.first() {
        preset.dev.reload = first.reload_mode;
        if config
            .instances
            .iter()
            .any(|i| i.reload_mode != first.reload_mode)
        {
            out.push(left(
                "Smart Reload mode",
                format!(
                    "instances use different modes; the preset uses the one of {:?}",
                    first.id
                ),
            ));
        }
    }
    preset.repos = repos(&facts.repos, &mut out);
    let schema = crate::schema::bundled(facts.version);
    for (key, value) in &config.odoo_options.0 {
        let why = option_left_out("options", key, value)
            .or_else(|| super::review::schema_refusal(&schema, key, value));
        if let Some(why) = why {
            out.push(left(format!("option {key}"), why));
        } else {
            preset.options.insert(key.clone(), value.clone());
        }
    }
    for (section, entries) in &config.odoo_sections {
        let mut kept = std::collections::BTreeMap::new();
        for (key, value) in &entries.0 {
            if let Some(why) = option_left_out(&format!("sections.{section}"), key, value) {
                out.push(left(format!("option [{section}] {key}"), why));
            } else {
                kept.insert(key.clone(), value.clone());
            }
        }
        if !kept.is_empty() {
            preset.sections.insert(section.clone(), kept);
        }
    }
    if !config.env.is_empty() {
        out.push(left(
            "environment variables",
            "they often hold secrets or paths of this machine; presets never carry them",
        ));
    }
    preset.validate()?;
    Ok(Exported {
        preset,
        left_out: out,
    })
}

/// Why `key = value` stays out, or `None` when it goes in. The value is
/// never part of the reason.
fn option_left_out(table: &str, key: &str, value: &str) -> Option<String> {
    if let Some(why) = exclusion(key, value, table == "options") {
        return Some(why.reason().to_owned());
    }
    match validate_option(table, key, value) {
        Ok(()) => None,
        Err(PresetError::Invalid { reason, .. }) => Some(reason),
        Err(e) => Some(e.to_string()),
    }
}

fn repos(facts: &[RepoFacts], out: &mut Vec<LeftOut>) -> Vec<PresetRepo> {
    let mut kept: Vec<PresetRepo> = Vec::new();
    let mut roots: Vec<&Path> = Vec::new();
    for fact in facts {
        let item = format!("addons path {}", fact.addons_path);
        let Some(root) = fact.root.as_deref() else {
            let why = fact
                .problem
                .clone()
                .unwrap_or_else(|| "not a git repository; a teammate would get no copy".to_owned());
            out.push(left(item, why));
            continue;
        };
        if roots.contains(&root) {
            continue;
        }
        if let Some(problem) = &fact.problem {
            out.push(left(
                item,
                format!("its repository could not be read: {problem}"),
            ));
            continue;
        }
        if !fact.at_root {
            out.push(left(
                item,
                "is a folder inside its repository; a preset shares repositories whose root is the addons path",
            ));
            continue;
        }
        let Some(branch) = fact.branch.as_deref() else {
            out.push(left(
                item,
                "no branch is checked out; check one out to share it",
            ));
            continue;
        };
        if let Err(e) = validate_branch(branch) {
            out.push(left(item, format!("branch: {e}")));
            continue;
        }
        let Some(raw) = fact.url.as_deref() else {
            out.push(left(
                item,
                "the repository has no remote; push it somewhere your team can clone from",
            ));
            continue;
        };
        let url = strip_credentials(raw);
        if let Err(e) = validate_git_url(&url) {
            out.push(left(item, format!("its remote cannot be shared: {e}")));
            continue;
        }
        roots.push(root);
        let name = unique_name(&folder_name(root), &kept);
        kept.push(PresetRepo {
            name,
            url,
            branch: branch.to_owned(),
        });
    }
    kept
}

/// `url` without a user name or password in an `https://` URL and without
/// a password in an `ssh://` URL; other URLs as they are.
#[must_use]
pub fn strip_credentials(url: &str) -> String {
    for scheme in ["https://", "ssh://"] {
        let Some(rest) = url.strip_prefix(scheme) else {
            continue;
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let Some((user, host)) = authority.rsplit_once('@') else {
            return url.to_owned();
        };
        let slash = if rest.contains('/') { "/" } else { "" };
        return if scheme == "ssh://" {
            let user = user.split_once(':').map_or(user, |(u, _)| u);
            format!("{scheme}{user}@{host}{slash}{path}")
        } else {
            format!("{scheme}{host}{slash}{path}")
        };
    }
    url.to_owned()
}

/// A repository folder name from the repository's own folder: characters
/// outside `[A-Za-z0-9_-]` become `-`, and a name that is still refused
/// becomes `repo`.
fn folder_name(root: &Path) -> String {
    let base = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut name: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    name = name.trim_start_matches(['-', '_']).to_owned();
    name.truncate(super::MAX_REPO_NAME_LEN - 4);
    if validate_repo_name(&name).is_ok() {
        name
    } else {
        "repo".to_owned()
    }
}

fn unique_name(base: &str, kept: &[PresetRepo]) -> String {
    let taken = |n: &str| kept.iter().any(|r| r.name.eq_ignore_ascii_case(n));
    if !taken(base) {
        return base.to_owned();
    }
    (2..)
        .map(|i| format!("{base}-{i}"))
        .find(|n| !taken(n))
        .expect("a free name")
}

/// `3.12` from `3.12.3` (or `3.12`).
fn python_major_minor(full: &str) -> Option<String> {
    let mut parts = full.trim().split('.');
    let (major, minor) = (parts.next()?, parts.next()?);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(major) && digits(minor)).then(|| format!("{major}.{minor}"))
}

/// The Python version a `pyvenv.cfg` names (`version` or `version_info`).
#[must_use]
pub fn pyvenv_version(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        matches!(key.trim(), "version" | "version_info")
            .then(|| value.trim().to_owned())
            .filter(|v| !v.is_empty())
    })
}

fn read_pyvenv(project_dir: &Path) -> Option<String> {
    let file = fs::File::open(project_dir.join(VENV_DIR).join("pyvenv.cfg")).ok()?;
    let mut text = String::new();
    file.take(MAX_PYVENV).read_to_string(&mut text).ok()?;
    pyvenv_version(&text)
}

/// Reads what [`build`] needs beyond `config`: the source's version and
/// edition, each addons path's repository (root, branch, remote URL) and
/// the venv's Python. `postgres_major` comes from the container engine,
/// which the caller asks.
pub async fn gather(
    git: &Git,
    project_dir: &Path,
    config: &ProjectConfig,
    community: &SourceEntry,
    enterprise: bool,
    postgres_major: Option<u16>,
) -> ExportFacts {
    let mut repos = Vec::new();
    for (shown, dir) in config
        .addons_paths
        .iter()
        .zip(config.resolved_addons_paths(project_dir))
    {
        let mut fact = RepoFacts {
            addons_path: shown.display().to_string(),
            ..RepoFacts::default()
        };
        if let Some(head) = crate::git::head(&dir) {
            let root = PathBuf::from(&head.repo);
            fact.at_root = same_dir(&root, &dir);
            fact.branch = head.branch;
            match git.remote_url(&root).await {
                Ok(url) => fact.url = url,
                Err(e) => fact.problem = Some(e.to_string()),
            }
            fact.root = Some(root);
        }
        repos.push(fact);
    }
    ExportFacts {
        version: community.odoo_version,
        edition: if enterprise {
            Edition::Enterprise
        } else {
            Edition::Community
        },
        python: if config.odoo.container {
            None
        } else {
            read_pyvenv(project_dir)
        },
        postgres_major,
        repos,
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}
