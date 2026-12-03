//! The modules an Odoo database knows (`ir_module_module`): each one's state
//! and installed version, read straight from PostgreSQL in a read-only
//! transaction, so it works whether the project's instances run or not.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::PgTarget;
use super::list::{connect_message, pg_message, series};
use crate::envcheck::postgres;

/// Most module rows read from one database.
pub const MAX_DATABASE_MODULES: i64 = 20_000;

/// A module's `state` in `ir_module_module`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModuleState {
    /// Installed.
    Installed,
    /// Known, not installed.
    Uninstalled,
    /// Marked to install at the next update.
    ToInstall,
    /// Marked to update at the next update.
    ToUpgrade,
    /// Marked to remove at the next update.
    ToRemove,
    /// Odoo can't install it (not installable, or its folder is gone).
    Uninstallable,
    /// A state OdHive doesn't know.
    Other,
}

impl ModuleState {
    /// The state for Odoo's text.
    #[must_use]
    pub fn parse(state: &str) -> Self {
        match state {
            "installed" => Self::Installed,
            "uninstalled" => Self::Uninstalled,
            "to install" => Self::ToInstall,
            "to upgrade" => Self::ToUpgrade,
            "to remove" => Self::ToRemove,
            "uninstallable" => Self::Uninstallable,
            _ => Self::Other,
        }
    }
}

/// One row of `ir_module_module`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DatabaseModule {
    /// Technical name.
    pub name: String,
    /// Its state.
    pub state: ModuleState,
    /// The version last installed or updated (`latest_version`), e.g.
    /// `19.0.1.3`; `None` when it never was.
    pub installed_version: Option<String>,
}

/// [`module_states`]'s answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DatabaseModules {
    /// Odoo series of the installed `base`, e.g. `19.0`; `None` when `base`
    /// isn't installed.
    pub series: Option<String>,
    /// The modules, by name. Empty for a database that isn't Odoo's yet.
    pub modules: Vec<DatabaseModule>,
}

impl DatabaseModules {
    /// The row for `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&DatabaseModule> {
        self.modules
            .binary_search_by(|m| m.name.as_str().cmp(name))
            .ok()
            .map(|i| &self.modules[i])
    }
}

/// The modules `database` knows, with their state and installed version
/// (at most [`MAX_DATABASE_MODULES`], by name). Read-only; a database
/// without the table (not an Odoo database yet) has none.
///
/// # Errors
/// The server could not be reached or read, as text.
pub async fn module_states(
    target: &PgTarget,
    database: &str,
    timeout: Duration,
) -> Result<DatabaseModules, String> {
    let conn = postgres::connect(target, timeout)
        .await
        .map_err(connect_message)?;
    let mut client = postgres::connect_db(target, &conn.place, database, timeout).await?;
    drop(conn);
    let read = async {
        let tx = client.build_transaction().read_only(true).start().await?;
        let table: bool = tx
            .query_one(
                "SELECT pg_catalog.to_regclass('public.ir_module_module') IS NOT NULL",
                &[],
            )
            .await?
            .try_get(0)?;
        if !table {
            return Ok(DatabaseModules::default());
        }
        let modules = tx
            .query(
                "SELECT name::text, state::text, latest_version::text \
                 FROM public.ir_module_module WHERE name IS NOT NULL \
                 ORDER BY name COLLATE \"C\" LIMIT $1",
                &[&MAX_DATABASE_MODULES],
            )
            .await?
            .into_iter()
            .map(|r| {
                Ok(DatabaseModule {
                    name: r.try_get(0)?,
                    state: ModuleState::parse(r.try_get::<_, Option<&str>>(1)?.unwrap_or_default()),
                    installed_version: r
                        .try_get::<_, Option<String>>(2)?
                        .filter(|v| !v.trim().is_empty()),
                })
            })
            .collect::<Result<Vec<_>, tokio_postgres::Error>>()?;
        tx.commit().await?;
        let series = modules
            .iter()
            .find(|m| m.name == "base" && m.state == ModuleState::Installed)
            .and_then(|m| m.installed_version.as_deref())
            .map(series);
        Ok(DatabaseModules { series, modules })
    };
    match tokio::time::timeout(timeout, read).await {
        Ok(found) => found.map_err(|e: tokio_postgres::Error| pg_message(&e)),
        Err(_) => Err(format!("no answer within {timeout:?}")),
    }
}
