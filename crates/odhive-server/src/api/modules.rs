//! `/projects/{name}/module-index`: the module browser's list and module
//! detail.
//!
//! Every module the project's addons path holds (custom folders, Odoo and
//! Enterprise), the copy Odoo loads, with its manifest (read by OdHive's
//! literal-only parser: nothing in it runs), its dependencies and its state
//! in each database the project's instances use. States are read straight
//! from PostgreSQL in a read-only transaction, so they show with every
//! instance stopped; a database that can't be read is reported in its
//! `error` and left out of the states.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use odhive_core::config::GlobalConfig;
use odhive_core::db::{self, DatabaseModules, is_module_name};
use odhive_core::launch::LoadedProject;
use odhive_core::modules::browse::{
    self, FilterError, ModuleFilter, ModuleSummary, StateFilter, states_of,
};
use odhive_core::modules::deps::{DependencyGraph, DependencyTree, ModuleDependencies};
use odhive_core::modules::index::{IndexedModule, ModuleSource};
use odhive_core::modules::state::ModuleDbState;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use utoipa::{IntoParams, ToSchema};

use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Params, QueryArgs};
use crate::service::Service;

/// Which modules to list.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ModuleIndexQuery {
    /// Search text: modules whose technical name, display name or summary
    /// contain it, case ignored. At most 200 characters.
    pub q: Option<String>,
    /// Only modules whose loaded copy comes from here.
    #[param(inline)]
    pub source: Option<ModuleSource>,
    /// Only this category, case ignored; a parent (`Sales`) also matches
    /// its subcategories (`Sales/CRM`). At most 200 characters.
    pub category: Option<String>,
    /// Only modules in this state in at least one database read.
    #[param(inline)]
    pub state: Option<StateFilter>,
    /// Read only this database (one the project's instances use) instead
    /// of all of them.
    pub database: Option<String>,
}

/// A database whose module states were read (or not).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModuleDatabase {
    /// Database name.
    pub name: String,
    /// Ids of the project's instances using it.
    pub instances: Vec<String>,
    /// Odoo series of its installed `base`, e.g. `19.0`.
    pub series: Option<String>,
    /// Why its states could not be read; it is then left out of every
    /// module's `states`.
    pub error: Option<String>,
}

/// The module browser's list.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModuleIndexList {
    /// The modules passing the filters, by technical name.
    pub modules: Vec<ModuleSummary>,
    /// Modules in the index, before filtering.
    pub total: usize,
    /// Every category in the index, sorted (for the category filter).
    pub categories: Vec<String>,
    /// The databases read, by name.
    pub databases: Vec<ModuleDatabase>,
    /// Dependency cycles among the project's modules, each sorted.
    pub cycles: Vec<Vec<String>>,
}

/// Everything the module browser shows about one module.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModuleDetail {
    /// The module: folder, source, manifest (or why it can't be read) and
    /// the shadowed copies Odoo doesn't load.
    pub module: IndexedModule,
    /// Direct dependencies, users, dependencies that can't be loaded and
    /// whether it is in a cycle.
    pub dependencies: ModuleDependencies,
    /// Its `depends` tree.
    pub tree: DependencyTree,
    /// The databases read, by name.
    pub databases: Vec<ModuleDatabase>,
    /// Its state in each database read, by database name.
    pub states: BTreeMap<String, ModuleDbState>,
}

/// Lists the modules of the project's addons path (custom folders, Odoo
/// and Enterprise; the copy Odoo loads), with manifest fields, dependency
/// problems and the state in each database the project's instances use,
/// filtered by text, source, category and state. Works with every instance
/// stopped; a database that can't be read is reported in its `error`.
#[utoipa::path(operation_id = "list_module_index", get, path = "/projects/{name}/module-index", tag = "projects",
    params(("name" = String, Path, description = "Project name"), ModuleIndexQuery),
    responses(
        (status = OK, description = "Success", body = ModuleIndexList),
        (status = BAD_REQUEST, description = "Filter too long, or a database the project's instances don't use", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn list(
    State(svc): State<Service>,
    Params(name): Params<String>,
    QueryArgs(q): QueryArgs<ModuleIndexQuery>,
) -> ApiResult<Json<ModuleIndexList>> {
    let filter = ModuleFilter::new(q.q.as_deref(), q.source, q.category.as_deref(), q.state)
        .map_err(|e: FilterError| ApiError::bad_request("invalid_filter", e.to_string()))?;
    let (cfg, project) = svc.project(&name)?;
    let index = svc.module_scan(&name).await?;
    let (databases, read) = read_states(&svc, &cfg, &project, q.database.as_deref()).await?;
    let (rows, cycles) = tokio::task::spawn_blocking(move || {
        let graph = DependencyGraph::new(&index);
        let rows: Vec<ModuleSummary> = index
            .iter()
            .map(|m| browse::summarize(m, &graph, &read))
            .collect();
        (rows, graph.cycles().to_vec())
    })
    .await
    .map_err(|e| ApiError::internal(format!("module list: {e}")))?;
    let total = rows.len();
    let categories = browse::categories(&rows);
    let modules = rows.into_iter().filter(|r| filter.matches(r)).collect();
    Ok(Json(ModuleIndexList {
        modules,
        total,
        categories,
        databases,
        cycles,
    }))
}

/// One module of the project's addons path: its manifest, folder, shadowed
/// copies, dependencies (direct, users, problems, cycle, `depends` tree)
/// and its state in each database the project's instances use.
#[utoipa::path(operation_id = "get_module", get, path = "/projects/{name}/module-index/{module}", tag = "projects",
    params(
        ("name" = String, Path, description = "Project name"),
        ("module" = String, Path, description = "Technical name"),
    ),
    responses(
        (status = OK, description = "Success", body = ModuleDetail),
        (status = BAD_REQUEST, description = "Not a module name", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, or no such module in its addons path", body = ErrorBody),
    ))]
pub(super) async fn get(
    State(svc): State<Service>,
    Params((name, module)): Params<(String, String)>,
) -> ApiResult<Json<ModuleDetail>> {
    if !is_module_name(&module) {
        return Err(ApiError::bad_request(
            "invalid_module",
            "a module name holds only letters, digits and underscores",
        ));
    }
    let (cfg, project) = svc.project(&name)?;
    let index = svc.module_scan(&name).await?;
    let pos = index
        .binary_search_by(|m| m.technical_name.as_str().cmp(&module))
        .map_err(|_| {
            ApiError::not_found(
                "module_not_found",
                format!("{module} is not in the project's module folders"),
            )
        })?;
    let graph = DependencyGraph::new(&index);
    let (dependencies, tree) = match (graph.summary(&module), graph.tree(&module)) {
        (Some(d), Some(t)) => (d, t),
        _ => return Err(ApiError::internal("module missing from its own graph")),
    };
    let (databases, read) = read_states(&svc, &cfg, &project, None).await?;
    let mut index = index;
    let module = index.swap_remove(pos);
    let states = states_of(&module, &read);
    Ok(Json(ModuleDetail {
        module,
        dependencies,
        tree,
        databases,
        states,
    }))
}

/// The databases the project's instances use, by name, with the instances
/// using each.
fn project_databases(project: &LoadedProject) -> BTreeMap<String, Vec<String>> {
    let config = &project.config;
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for i in &config.instances {
        out.entry(i.db_name(&config.name))
            .or_default()
            .push(i.id.clone());
    }
    out
}

/// Reads the module states of the project's databases (only `only`, when
/// given), at the same time. A database that can't be read is reported in
/// its `error` and left out of the states.
async fn read_states(
    svc: &Service,
    cfg: &GlobalConfig,
    project: &LoadedProject,
    only: Option<&str>,
) -> ApiResult<(Vec<ModuleDatabase>, Vec<(String, DatabaseModules)>)> {
    let mut wanted = project_databases(project);
    if let Some(only) = only {
        let Some((name, instances)) = wanted.remove_entry(only) else {
            return Err(ApiError::bad_request(
                "unknown_database",
                format!("no instance of the project uses a database named {only}"),
            ));
        };
        wanted = BTreeMap::from([(name, instances)]);
    }
    let config = &project.config;
    let target = match svc.pg_target(cfg, config).await {
        Ok(t) => t,
        Err(e) => {
            // The container cannot be used: every database says why.
            let msg = e.to_string();
            let databases = wanted
                .into_iter()
                .map(|(name, instances)| ModuleDatabase {
                    name,
                    instances,
                    series: None,
                    error: Some(msg.clone()),
                })
                .collect();
            return Ok((databases, Vec::new()));
        }
    };
    let timeout = svc.env_options().timeout;
    let mut tasks = JoinSet::new();
    for (name, instances) in wanted {
        let target = target.clone();
        tasks.spawn(async move {
            let read =
                tokio::time::timeout(timeout * 2, db::module_states(&target, &name, timeout))
                    .await
                    .unwrap_or_else(|_| Err(format!("no answer within {:?}", timeout * 2)));
            (name, instances, read)
        });
    }
    let mut databases = Vec::new();
    let mut read = Vec::new();
    while let Some(done) = tasks.join_next().await {
        let (name, instances, result) =
            done.map_err(|e| ApiError::internal(format!("module states: {e}")))?;
        let mut db = ModuleDatabase {
            name: name.clone(),
            instances,
            series: None,
            error: None,
        };
        match result {
            Ok(modules) => {
                db.series.clone_from(&modules.series);
                read.push((name, modules));
            }
            Err(e) => db.error = Some(e),
        }
        databases.push(db);
    }
    databases.sort_by(|a, b| a.name.cmp(&b.name));
    read.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((databases, read))
}
