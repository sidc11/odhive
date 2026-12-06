//! Import review (21.3): what importing a preset on this machine would do,
//! listed before anything is done.
//!
//! A preset is untrusted input. [`super::parse`] already refused unknown
//! keys, oversize files, unsafe URLs, option-like branch names and
//! secret-looking or path-like options. This step adds what needs this
//! machine:
//!
//! - [`check_options`]: every `[options]` name is an option of the Odoo
//!   version the preset sets up (its bundled option schema), can be read
//!   from `odoo.conf`, is not a secret or a path for Odoo, and its value
//!   fits the option's type. Options of third-party modules belong in
//!   `[sections.<name>]`, which Odoo does not describe; those keep the
//!   form, secret and path checks of [`super::parse`].
//! - [`review`]: the project that would be created, the registered sources
//!   it would use, and every step the import would take ([`ImportStep`]:
//!   repositories cloned, containers created, Python environment and
//!   packages installed, options written), plus what must be fixed first
//!   ([`ImportReview::blockers`]).
//!
//! Review reads the global configuration and whether the project folder
//! exists; it runs nothing, contacts nothing and writes nothing. Nothing a
//! preset names runs before the developer confirms this review, and the
//! import is bound to the reviewed preset by [`ImportReview::fingerprint`]:
//! a preset that changed after the review is a different fingerprint.
//!
//! Choice made for the format: repositories are cloned into
//! `<project>/repos/<name>` ([`REPOS_DIR`]), so a repository name can never
//! clash with the project's own `addons/`, `data/`, `.venv` or other
//! folders.

use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{OdooRun, PostgresRun, Preset, PresetError, invalid, to_toml};
use crate::config::{Edition, GlobalConfig};
use crate::container::odoo::image as odoo_image;
use crate::container::postgres::DEFAULT_MAJOR as PG_DEFAULT_MAJOR;
use crate::names::validate_project_name;
use crate::project::ReloadMode;
use crate::schema::{self, OptionKind, OptionSchema};
use crate::token::to_hex;

#[cfg(test)]
mod tests;

/// Folder of the project that holds the cloned repositories.
pub const REPOS_DIR: &str = "repos";

/// Checks every `[options]` entry of `preset` against `schema`, the option
/// schema of the Odoo version it sets up.
///
/// # Errors
/// [`PresetError::Invalid`] naming the first refused option.
pub fn check_options(preset: &Preset, schema: &OptionSchema) -> Result<(), PresetError> {
    for (key, value) in &preset.options {
        check_option(schema, key, value)
            .map_err(|reason| invalid(format!("options.{key}"), reason))?;
    }
    Ok(())
}

/// Why `[options]` `key = value` is refused by Odoo's option schema, or
/// `None` when it fits. The value is never part of the reason.
#[must_use]
pub fn schema_refusal(schema: &OptionSchema, key: &str, value: &str) -> Option<String> {
    check_option(schema, key, value).err()
}

fn check_option(schema: &OptionSchema, key: &str, value: &str) -> Result<(), String> {
    let Some(option) = schema.get(key) else {
        return Err(format!(
            "not an option of Odoo {}; options of other modules go in [sections.<name>]",
            schema.series
        ));
    };
    if !option.file_loadable {
        return Err("Odoo does not read it from odoo.conf".to_owned());
    }
    if option.secret {
        return Err("Odoo treats it as a secret; presets never carry secrets".to_owned());
    }
    if option.kind == OptionKind::Path {
        return Err("Odoo reads it as a path; presets never carry paths".to_owned());
    }
    crate::conf::check_value(option, value)
}

/// One thing the import would do, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImportStep {
    /// Create the project folder and register the project.
    CreateProject {
        /// Project name.
        name: String,
        /// Folder that is created.
        folder: String,
        /// Registered Community source used.
        community: String,
        /// Registered Enterprise source used.
        enterprise: Option<String>,
    },
    /// `git clone` one repository (no hooks, no submodules) and check out
    /// its branch; the folder becomes an addons path.
    CloneRepo {
        /// Folder name under `repos/`.
        name: String,
        /// Clone URL, as the preset gives it.
        url: String,
        /// Branch checked out.
        branch: String,
        /// Folder the repository is cloned into.
        folder: String,
    },
    /// Create an OdHive PostgreSQL container (or use the existing one of
    /// that version).
    PostgresContainer {
        /// PostgreSQL major version.
        major: u16,
    },
    /// Build the Odoo container image and its Python environment.
    OdooContainer {
        /// Python of the image.
        python: String,
    },
    /// Create the project's Python environment on this machine.
    PythonEnv {
        /// Python version asked for; `None` = the newest one on this
        /// machine that the Odoo version supports.
        python: Option<String>,
    },
    /// Install Odoo's Python packages (the Community source's
    /// `requirements.txt`) into the project's environment.
    InstallPackages,
    /// Write `odoo.conf` options.
    WriteOptions {
        /// `[options]` entries.
        options: usize,
        /// Entries of extra sections.
        section_entries: usize,
        /// Extra sections, by name.
        sections: Vec<String>,
    },
    /// Development settings of the project.
    DevSettings {
        /// Smart Reload mode of the first instance.
        reload: ReloadMode,
        /// Mail catcher on.
        mail_catcher: bool,
    },
}

/// What importing a preset would do on this machine. Built by [`review`];
/// nothing has run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ImportReview {
    /// Project name used (the one asked for, else the preset's); `None`
    /// when neither gives one.
    pub name: Option<String>,
    /// The preset's description, as plain text.
    pub description: Option<String>,
    /// Odoo series, e.g. `19.0`.
    pub odoo_version: String,
    /// Community or Enterprise.
    pub edition: Edition,
    /// Where Odoo runs.
    pub odoo_run: OdooRun,
    /// Where PostgreSQL runs.
    pub postgres_run: PostgresRun,
    /// Everything the import would do, in order.
    pub steps: Vec<ImportStep>,
    /// What must be fixed before the import can run; empty = it can run
    /// once confirmed.
    pub blockers: Vec<String>,
    /// SHA-256 of the checked preset and the name; the import runs only
    /// with the fingerprint of the review the developer confirmed.
    pub fingerprint: String,
}

impl ImportReview {
    /// Whether the import can run once the developer confirms it.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.blockers.is_empty() && self.name.is_some()
    }
}

/// Reviews importing `preset` as project `name` (`None` = the preset's
/// name) with `cfg`'s registered sources and settings. `projects_dir` is
/// the workspace's projects folder; only whether `<name>` exists in it is
/// read.
///
/// # Errors
/// [`PresetError`] when the preset is refused ([`Preset::validate`],
/// [`check_options`]) or the name is not a project name. Things this
/// machine lacks (a source, containers) are [`ImportReview::blockers`],
/// not errors.
pub fn review(
    preset: &Preset,
    name: Option<&str>,
    cfg: &GlobalConfig,
    projects_dir: &Path,
) -> Result<ImportReview, PresetError> {
    preset.validate()?;
    let version = preset.odoo.version;
    check_options(preset, &schema::bundled(version))?;
    let name = name.map(str::to_owned).or_else(|| preset.name.clone());
    if let Some(n) = &name {
        validate_project_name(n).map_err(|e| invalid("name", e.to_string()))?;
    }
    let mut blockers = Vec::new();
    let mut steps = Vec::new();

    let community = source_for(cfg, version, Edition::Community);
    if community.is_none() {
        blockers.push(format!(
            "register an Odoo {version} Community source first (Sources page)"
        ));
    }
    let enterprise = match preset.odoo.edition {
        Edition::Community => None,
        Edition::Enterprise => {
            let found = source_for(cfg, version, Edition::Enterprise);
            if found.is_none() {
                blockers.push(format!(
                    "the preset uses Enterprise: register your own Odoo {version} Enterprise source first (a preset never carries it)"
                ));
            }
            found
        }
    };
    let folder = match &name {
        None => {
            blockers.push("choose a project name".to_owned());
            None
        }
        Some(n) => {
            if cfg.projects.iter().any(|p| &p.name == n) {
                blockers.push(format!("a project named {n:?} exists; choose another name"));
            }
            let dir = projects_dir.join(n);
            if dir.symlink_metadata().is_ok() {
                blockers.push(format!(
                    "the folder {} exists; choose another name",
                    dir.display()
                ));
            }
            Some(dir)
        }
    };
    if let (Some(n), Some(dir)) = (&name, &folder) {
        steps.push(ImportStep::CreateProject {
            name: n.clone(),
            folder: dir.display().to_string(),
            community: community.clone().unwrap_or_default(),
            enterprise: enterprise.clone(),
        });
    }

    let containers_needed =
        preset.odoo.run == OdooRun::Container || preset.postgres.run == PostgresRun::Container;
    if containers_needed && !cfg.containers.enabled {
        blockers.push(
            "the preset uses containers: turn containers on first (Settings, Containers)"
                .to_owned(),
        );
    }
    let repos_base = folder.as_ref().map(|d| d.join(REPOS_DIR));
    for repo in &preset.repos {
        let target = repos_base.as_ref().map_or_else(
            || format!("{REPOS_DIR}/{}", repo.name),
            |b| b.join(&repo.name).display().to_string(),
        );
        steps.push(ImportStep::CloneRepo {
            name: repo.name.clone(),
            url: repo.url.clone(),
            branch: repo.branch.clone(),
            folder: target,
        });
    }
    if preset.postgres.run == PostgresRun::Container {
        steps.push(ImportStep::PostgresContainer {
            major: preset.postgres.major.unwrap_or(PG_DEFAULT_MAJOR),
        });
    }
    match preset.odoo.run {
        OdooRun::Container => match odoo_image(version) {
            Some(image) => steps.push(ImportStep::OdooContainer {
                python: image.python_label(),
            }),
            None => blockers.push(format!("OdHive has no Odoo container for {version}")),
        },
        OdooRun::Native => {
            steps.push(ImportStep::PythonEnv {
                python: preset.python.clone(),
            });
            steps.push(ImportStep::InstallPackages);
        }
    }
    let section_entries = preset.sections.values().map(|s| s.len()).sum();
    if !preset.options.is_empty() || section_entries > 0 {
        steps.push(ImportStep::WriteOptions {
            options: preset.options.len(),
            section_entries,
            sections: preset.sections.keys().cloned().collect(),
        });
    }
    steps.push(ImportStep::DevSettings {
        reload: preset.dev.reload,
        mail_catcher: preset.dev.mail_catcher,
    });

    Ok(ImportReview {
        fingerprint: fingerprint(preset, name.as_deref())?,
        name,
        description: preset.description.clone(),
        odoo_version: version.to_string(),
        edition: preset.odoo.edition,
        odoo_run: preset.odoo.run,
        postgres_run: preset.postgres.run,
        steps,
        blockers,
    })
}

/// SHA-256 (hex) of `preset` as written by [`to_toml`] and the project
/// name, so the same preset read from differently formatted text gives the
/// same fingerprint, and any change of content or name another.
///
/// # Errors
/// [`PresetError`] when the preset is refused.
pub fn fingerprint(preset: &Preset, name: Option<&str>) -> Result<String, PresetError> {
    let text = to_toml(preset)?;
    let mut h = Sha256::new();
    h.update(b"odhive-preset-import\0");
    h.update(name.unwrap_or_default().as_bytes());
    h.update(b"\0");
    h.update(text.as_bytes());
    Ok(to_hex(&h.finalize()))
}

/// The registered source of `edition` for `version`; the first by id when
/// several are registered.
fn source_for(
    cfg: &GlobalConfig,
    version: crate::version::OdooVersion,
    edition: Edition,
) -> Option<String> {
    cfg.sources
        .iter()
        .filter(|s| s.edition == edition && s.odoo_version == version)
        .map(|s| s.id.clone())
        .min()
}
