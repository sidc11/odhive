//! `/projects/{name}/preset`: project presets (M21).
//!
//! Export (`GET /projects/{name}/preset`) builds the project's preset with
//! [`odhive_core::preset::export`] and returns the file's text and what was
//! left out. It only reads: `odhive.toml`, the venv's `pyvenv.cfg`, each
//! addons repository's branch and remote URL (git reads its configuration,
//! it never contacts the remote) and, for a project on an OdHive PostgreSQL
//! container, the container's major version from the engine. Secrets,
//! paths and this machine's settings never reach the text; the left-out
//! list names options by key only.

use axum::Json;
use axum::extract::State;
use odhive_core::feature::repo::Git;
use odhive_core::preset::export::{LeftOut, build, gather};
use odhive_core::preset::{PRESET_FILE, PresetError, to_toml};
use serde::Serialize;
use utoipa::ToSchema;

use super::Params;
use super::error::{ApiError, ApiResult, ErrorBody};
use super::features::GIT;
use crate::service::Service;

/// A project's exported preset.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PresetExport {
    /// Suggested file name (`odhive-preset.toml`).
    pub file_name: String,
    /// The preset file's text (TOML). Holds no secret and no path of this
    /// machine.
    pub content: String,
    /// What the preset does not carry, and why, in the order the project
    /// lists it. Options are named by key, never by value.
    pub left_out: Vec<LeftOut>,
}

impl From<PresetError> for ApiError {
    fn from(e: PresetError) -> Self {
        Self::conflict("preset_refused", e.to_string())
    }
}

/// Exports the project's setup as a preset: Odoo version and edition,
/// where Odoo and PostgreSQL run, Python, addons repositories (git URL and
/// branch), `odoo.conf` options minus secrets, paths and this machine's
/// settings, Smart Reload mode and mail catcher. Reads only.
#[utoipa::path(operation_id = "export_project_preset", get, path = "/projects/{name}/preset", tag = "presets",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = PresetExport),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "The project's sources are missing, or the preset breaks a limit of the format (`preset_refused`)", body = ErrorBody),
    ))]
pub(super) async fn export(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<PresetExport>> {
    let (cfg, project) = svc.project(&name)?;
    let config = &project.config;
    let (community, enterprise) = config.resolve_sources(&cfg)?;
    let postgres_major = if config.postgres.container.is_some() {
        match svc.pg_target_and_connection(&cfg, config, false).await {
            Ok((_, conn)) => conn.and_then(|c| c.major),
            Err(e) => {
                tracing::debug!(project = %name, "preset export: PostgreSQL version unknown: {e}");
                None
            }
        }
    } else {
        None
    };
    let facts = gather(
        &Git::new(GIT),
        project.dir(),
        config,
        community,
        enterprise.is_some(),
        postgres_major,
    )
    .await;
    let exported = build(config, &facts)?;
    Ok(Json(PresetExport {
        file_name: PRESET_FILE.to_owned(),
        content: to_toml(&exported.preset)?,
        left_out: exported.left_out,
    }))
}
