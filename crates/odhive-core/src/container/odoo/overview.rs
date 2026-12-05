//! Every project's Odoo on the engine at a glance (18.8): its instance and
//! tool containers and its venv volume, grouped by project, and removing
//! all of them for one project.
//!
//! Only containers and volumes carrying OdHive's labels for the Odoo role
//! are listed (the engine's label filter is not trusted alone), and only
//! those of the named project are removed.

use std::collections::BTreeMap;

use serde::Serialize;

use super::lifecycle::{OdooContainer, labels_of, list, read_json, remove, remove_venv, role_is};
use super::{LABEL_ODOO_MAJOR, LABEL_PROJECT, LABEL_PYTHON, ROLE_ODOO, venv_volume_name};
use crate::container::http::Method;
use crate::container::postgres::parse_volume_sizes_where;
use crate::container::{ContainerError, Engine, ours_filter};
use crate::names::validate_project_name;

/// A project's venv volume, as the engine lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OdooVenv {
    /// Volume name (`odhive-odoo-<project>-venv`).
    pub name: String,
    /// Project (from the labels).
    pub project: String,
    /// Odoo major version it was made for.
    pub odoo_major: Option<u8>,
    /// Python `major.minor` inside.
    pub python: Option<String>,
}

/// Reads a `GET /volumes` body, keeping OdHive Odoo venv volumes only: the
/// Odoo role, a valid project label and the name that project's volume has.
/// Sorted by name.
///
/// # Errors
/// [`ContainerError::BadResponse`] when the body is not the engine's list.
pub fn parse_volumes(body: &[u8]) -> Result<Vec<OdooVenv>, ContainerError> {
    let v = read_json(body)?;
    if !v.is_object() {
        return Err(ContainerError::BadResponse("no volume list".into()));
    }
    let items = match &v["Volumes"] {
        serde_json::Value::Array(a) => a.as_slice(),
        serde_json::Value::Null => &[],
        _ => return Err(ContainerError::BadResponse("no volume list".into())),
    };
    let mut out: Vec<OdooVenv> = items
        .iter()
        .filter_map(|vol| {
            let labels = labels_of(&vol["Labels"]);
            if !role_is(&labels, ROLE_ODOO) {
                return None;
            }
            let project = labels.get(LABEL_PROJECT)?.clone();
            validate_project_name(&project).ok()?;
            let name = vol["Name"].as_str()?.to_owned();
            if name != venv_volume_name(&project) {
                return None;
            }
            Some(OdooVenv {
                name,
                project,
                odoo_major: labels.get(LABEL_ODOO_MAJOR).and_then(|m| m.parse().ok()),
                python: labels.get(LABEL_PYTHON).cloned(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// OdHive's Odoo venv volumes, all projects.
///
/// # Errors
/// Engine errors.
pub async fn list_venvs(engine: &Engine) -> Result<Vec<OdooVenv>, ContainerError> {
    let path = format!("/volumes?filters={}", ours_filter());
    let r = engine.call(Method::Get, &path, None).await?;
    parse_volumes(&r.body)
}

/// Bytes used by OdHive's Odoo venv volumes, by volume name. The engine may
/// take a while (it walks the volumes), so callers treat a failure as
/// "unknown".
///
/// # Errors
/// Engine errors.
pub async fn venv_sizes(engine: &Engine) -> Result<BTreeMap<String, u64>, ContainerError> {
    let r = engine
        .call(Method::Get, "/system/df?type=volume", None)
        .await?;
    parse_volume_sizes_where(&r.body, |l| role_is(l, ROLE_ODOO))
}

/// One project's Odoo on the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectOdoo {
    /// Project name.
    pub project: String,
    /// Odoo major version (from the venv volume, else a container).
    pub odoo_major: Option<u8>,
    /// Python `major.minor` of the venv volume.
    pub python: Option<String>,
    /// The venv volume, when setup made it.
    pub venv: Option<OdooVenv>,
    /// Instance containers (by name), then the tool container.
    pub containers: Vec<OdooContainer>,
}

impl ProjectOdoo {
    /// Instance or tool containers of this project that run.
    #[must_use]
    pub fn running(&self) -> Vec<&OdooContainer> {
        self.containers.iter().filter(|c| c.is_running()).collect()
    }
}

/// Groups `containers` and `venvs` by project, sorted by project name.
/// Containers without a valid project label are left out.
#[must_use]
pub fn group(containers: Vec<OdooContainer>, venvs: Vec<OdooVenv>) -> Vec<ProjectOdoo> {
    fn slot<'a>(by: &'a mut BTreeMap<String, ProjectOdoo>, project: &str) -> &'a mut ProjectOdoo {
        by.entry(project.to_owned()).or_insert_with(|| ProjectOdoo {
            project: project.to_owned(),
            odoo_major: None,
            python: None,
            venv: None,
            containers: Vec::new(),
        })
    }
    let mut by: BTreeMap<String, ProjectOdoo> = BTreeMap::new();
    for v in venvs {
        let p = slot(&mut by, &v.project);
        p.odoo_major = v.odoo_major;
        p.python.clone_from(&v.python);
        p.venv = Some(v);
    }
    for c in containers {
        if validate_project_name(&c.project).is_err() {
            continue;
        }
        let p = slot(&mut by, &c.project);
        if p.odoo_major.is_none() {
            p.odoo_major = c.odoo_major;
        }
        p.containers.push(c);
    }
    let mut out: Vec<ProjectOdoo> = by.into_values().collect();
    for p in &mut out {
        // Instances by name first, the tool container last.
        p.containers
            .sort_by(|a, b| (a.instance.is_none(), &a.name).cmp(&(b.instance.is_none(), &b.name)));
    }
    out
}

/// Every project's Odoo containers and venv volume.
///
/// # Errors
/// Engine errors.
pub async fn overview(engine: &Engine) -> Result<Vec<ProjectOdoo>, ContainerError> {
    let containers = list(engine).await?;
    let venvs = list_venvs(engine).await?;
    Ok(group(containers, venvs))
}

/// What [`remove_project`] took away.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RemovedOdoo {
    /// Containers removed, by name.
    pub containers: Vec<String>,
    /// Whether the venv volume was removed (it was there).
    pub venv: bool,
}

/// Removes all of `project`'s Odoo containers (an instance container that
/// runs is stopped first) and then its venv volume. The image stays: other
/// projects of the same Odoo version share it. Refused while the project's
/// tool container runs (setup, an install or a database tool is at work).
/// Nothing there is not an error: the result is empty.
///
/// The caller checks that no instance of the project runs; the next setup
/// makes the venv again.
///
/// # Errors
/// A bad name, a running tool container, or engine errors.
pub async fn remove_project(engine: &Engine, project: &str) -> Result<RemovedOdoo, ContainerError> {
    validate_project_name(project).map_err(|e| ContainerError::Invalid(e.to_string()))?;
    let containers: Vec<OdooContainer> = list(engine)
        .await?
        .into_iter()
        .filter(|c| c.project == project)
        .collect();
    if let Some(tool) = containers
        .iter()
        .find(|c| c.instance.is_none() && c.is_running())
    {
        return Err(ContainerError::Invalid(format!(
            "{} is at work (setup, an install or a database tool); try again when it has finished",
            tool.name
        )));
    }
    let mut out = RemovedOdoo::default();
    for c in &containers {
        match remove(engine, project, c.instance.as_deref()).await {
            Ok(()) | Err(ContainerError::OdooNotFound(_)) => out.containers.push(c.name.clone()),
            Err(e) => return Err(e),
        }
    }
    out.venv = match remove_venv(engine, project).await {
        Ok(()) => true,
        Err(ContainerError::OdooNotFound(_)) => false,
        Err(e) => return Err(e),
    };
    Ok(out)
}

#[cfg(test)]
mod tests;
