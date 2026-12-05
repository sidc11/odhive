//! Switching where a project's Odoo runs: on this machine or in a container
//! OdHive manages (M18, `[odoo] container`).
//!
//! Switching never builds anything: it removes what belonged to the other
//! side on the engine and saves the setting, and the next setup makes the
//! environment for the new side. Native → container removes a venv volume
//! left from an earlier switch, so the container's venv is made fresh;
//! container → native removes the project's Odoo containers and venv
//! volume. The host `.venv` is never touched, so switching back to this
//! machine finds it again.

use std::path::PathBuf;

use serde::Serialize;

use crate::config::GlobalConfig;
use crate::container::odoo::overview::{RemovedOdoo, remove_project};
use crate::container::odoo::{self, OdooImage};
use crate::container::{ContainerError, Engine};
use crate::launch::LoadedProject;

use super::SetupError;

/// What switching did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RuntimeSwitch {
    /// The setting changed (`false`: it was already so; nothing was done).
    pub changed: bool,
    /// Odoo containers removed, by name.
    pub containers: Vec<String>,
    /// The venv volume was removed.
    pub venv_removed: bool,
    /// The project's own interpreter setting (`python`), dropped because a
    /// container brings its own Python.
    pub python_cleared: Option<PathBuf>,
    /// Containers are off, so the engine was not contacted: a venv volume
    /// left from the container may still be there (`odhive odoo-container
    /// remove` cleans it up once containers are on).
    pub engine_skipped: bool,
}

/// The image a project of this Odoo series would run in.
///
/// # Errors
/// [`SetupError::NoOdooImage`] for a series OdHive builds no image for.
pub fn container_image(
    cfg: &GlobalConfig,
    project: &LoadedProject,
) -> Result<&'static OdooImage, SetupError> {
    let (community, _) = project.config.resolve_sources(cfg)?;
    odoo::image(community.odoo_version)
        .ok_or_else(|| SetupError::NoOdooImage(community.odoo_version.to_string()))
}

/// Runs `project`'s Odoo in a container (`container`) or on this machine,
/// saving the setting in its `odhive.toml`. See the module docs for what
/// is removed. Turning the container on needs `[containers] enabled` and an
/// image for the project's Odoo series; turning it off works while
/// containers are off too (the engine is then left alone).
///
/// The caller checks that no instance of the project runs and that no
/// setup or database job works on it.
///
/// # Errors
/// Containers off (when turning on), no image for the series, a running
/// tool container, engine errors, or the settings could not be saved.
pub async fn switch_odoo_runtime(
    cfg: &GlobalConfig,
    project: &mut LoadedProject,
    container: bool,
) -> Result<RuntimeSwitch, SetupError> {
    let mut out = RuntimeSwitch::default();
    if project.config.odoo.container == container {
        return Ok(out);
    }
    if container {
        if !cfg.containers.enabled {
            return Err(ContainerError::Disabled.into());
        }
        container_image(cfg, project)?;
    }
    if cfg.containers.enabled {
        let engine = Engine::connect(&cfg.containers).await?;
        let RemovedOdoo { containers, venv } =
            remove_project(&engine, &project.config.name).await?;
        out.containers = containers;
        out.venv_removed = venv;
    } else {
        out.engine_skipped = true;
    }
    let mut next = project.config.clone();
    next.odoo.container = container;
    if container {
        out.python_cleared = next.python.take();
    }
    next.save(project.dir())?;
    project.config = next;
    out.changed = true;
    Ok(out)
}
