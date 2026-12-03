//! What the module browser lists: one row per module of the index, with its
//! state in each database read, and the filters it can be searched with
//! (text, source, category, state).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::deps::DependencyGraph;
use super::index::{IndexedModule, ModuleSource};
use super::state::{ModuleDbState, state_in};
use crate::db::{DatabaseModules, ModuleState};

/// Longest search text or category filter, in characters.
pub const MAX_FILTER_CHARS: usize = 200;

/// Which states a module must have (in at least one of the databases read).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StateFilter {
    /// Installed (also when marked to update or remove).
    Installed,
    /// Not installed: unknown to the database, uninstalled or
    /// uninstallable.
    NotInstalled,
    /// Installed, and the manifest's version is newer.
    NeedsUpdate,
    /// Marked to install, update or remove at the next update.
    Pending,
    /// Its manifest can't be read, or it or a dependency can't be loaded,
    /// or it is in a dependency cycle (no database needed).
    Problems,
}

impl StateFilter {
    fn matches_state(self, s: &ModuleDbState) -> bool {
        match self {
            Self::Installed => matches!(
                s.state,
                Some(ModuleState::Installed | ModuleState::ToUpgrade | ModuleState::ToRemove)
            ),
            Self::NotInstalled => matches!(
                s.state,
                None | Some(ModuleState::Uninstalled | ModuleState::Uninstallable)
            ),
            Self::NeedsUpdate => s.needs_update,
            Self::Pending => matches!(
                s.state,
                Some(ModuleState::ToInstall | ModuleState::ToUpgrade | ModuleState::ToRemove)
            ),
            Self::Problems => false,
        }
    }
}

/// The filters of a module list; unset ones match everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleFilter {
    /// Text in the technical name, display name or summary, case ignored.
    pub q: Option<String>,
    /// Where the copy Odoo loads comes from.
    pub source: Option<ModuleSource>,
    /// Category, case ignored; a parent (`Sales`) also matches its
    /// subcategories (`Sales/CRM`).
    pub category: Option<String>,
    /// State in at least one of the databases read.
    pub state: Option<StateFilter>,
}

/// Why a filter was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FilterError {
    /// Text longer than [`MAX_FILTER_CHARS`].
    #[error("{0} is longer than {MAX_FILTER_CHARS} characters")]
    TooLong(&'static str),
}

impl ModuleFilter {
    /// A filter from what a caller sent: blank text counts as unset.
    ///
    /// # Errors
    /// Search text or category longer than [`MAX_FILTER_CHARS`].
    pub fn new(
        q: Option<&str>,
        source: Option<ModuleSource>,
        category: Option<&str>,
        state: Option<StateFilter>,
    ) -> Result<Self, FilterError> {
        let text = |v: Option<&str>, what| -> Result<Option<String>, FilterError> {
            match v.map(str::trim).filter(|v| !v.is_empty()) {
                Some(v) if v.chars().count() > MAX_FILTER_CHARS => Err(FilterError::TooLong(what)),
                v => Ok(v.map(str::to_lowercase)),
            }
        };
        Ok(Self {
            q: text(q, "the search text")?,
            source,
            category: text(category, "the category")?,
            state,
        })
    }

    /// Whether `row` passes every filter.
    #[must_use]
    pub fn matches(&self, row: &ModuleSummary) -> bool {
        if self.source.is_some_and(|s| s != row.source) {
            return false;
        }
        if let Some(q) = &self.q {
            let hit = [&row.technical_name, &row.name, &row.summary]
                .iter()
                .any(|f| f.to_lowercase().contains(q.as_str()));
            if !hit {
                return false;
            }
        }
        if let Some(c) = &self.category {
            let own = row.category.to_lowercase();
            let under = own
                .strip_prefix(c.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
            if !under {
                return false;
            }
        }
        match self.state {
            None => true,
            Some(StateFilter::Problems) => row.error.is_some() || row.problems || row.in_cycle,
            Some(f) => row.states.values().any(|s| f.matches_state(s)),
        }
    }
}

/// One row of the module list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ModuleSummary {
    /// Technical name (the folder name).
    pub technical_name: String,
    /// Display name (the technical name when the manifest can't be read).
    pub name: String,
    /// Manifest version as written (empty when it can't be read).
    pub version: String,
    /// One-line summary.
    pub summary: String,
    /// Category (`Uncategorized` when it can't be read).
    pub category: String,
    /// Where the copy Odoo loads comes from.
    pub source: ModuleSource,
    /// An application (shown in Odoo's Apps by default).
    pub application: bool,
    /// The manifest allows installing it.
    pub installable: bool,
    /// Why the manifest can't be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Later copies of the same name that Odoo does not load.
    pub shadowed: usize,
    /// A dependency, direct or not, can't be loaded.
    pub problems: bool,
    /// Part of a dependency cycle.
    pub in_cycle: bool,
    /// Its state in each database read, by database name.
    pub states: BTreeMap<String, ModuleDbState>,
}

/// The row for `module`, with its state in each of `databases`.
#[must_use]
pub fn summarize(
    module: &IndexedModule,
    graph: &DependencyGraph,
    databases: &[(String, DatabaseModules)],
) -> ModuleSummary {
    let m = module.manifest.as_ref();
    ModuleSummary {
        technical_name: module.technical_name.clone(),
        name: m.map_or_else(|| module.technical_name.clone(), |m| m.name.clone()),
        version: m.map(|m| m.version.clone()).unwrap_or_default(),
        summary: m.map(|m| m.summary.clone()).unwrap_or_default(),
        category: m.map_or_else(|| "Uncategorized".to_owned(), |m| m.category.clone()),
        source: module.source,
        application: m.is_some_and(|m| m.application),
        installable: m.is_some_and(|m| m.installable),
        error: module.error.clone(),
        shadowed: module.shadowed.len(),
        problems: !graph.problems(&module.technical_name).is_empty(),
        in_cycle: graph.in_cycle(&module.technical_name),
        states: states_of(module, databases),
    }
}

/// `module`'s state in each of `databases`, by database name.
#[must_use]
pub fn states_of(
    module: &IndexedModule,
    databases: &[(String, DatabaseModules)],
) -> BTreeMap<String, ModuleDbState> {
    databases
        .iter()
        .map(|(name, db)| (name.clone(), state_in(module, db)))
        .collect()
}

/// The categories of `modules`, sorted, each once.
#[must_use]
pub fn categories(modules: &[ModuleSummary]) -> Vec<String> {
    modules
        .iter()
        .map(|m| m.category.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::db::DatabaseModule;
    use crate::modules::index::{AutoInstall, ManifestInfo, ShadowedCopy};

    fn module(name: &str, source: ModuleSource, category: &str, depends: &[&str]) -> IndexedModule {
        IndexedModule {
            technical_name: name.to_owned(),
            path: PathBuf::from(format!("/addons/{name}")),
            source,
            manifest: Some(ManifestInfo {
                name: format!("{} App", name.to_uppercase()),
                version: "1.1".into(),
                summary: format!("Summary of {name}"),
                category: category.into(),
                depends: depends.iter().map(|d| (*d).to_owned()).collect(),
                license: "LGPL-3".into(),
                auto_install: AutoInstall::Flag(false),
                application: name == "sale",
                installable: true,
            }),
            error: None,
            shadowed: Vec::new(),
        }
    }

    fn index() -> Vec<IndexedModule> {
        let mut broken = module("broken", ModuleSource::Custom, "", &[]);
        broken.manifest = None;
        broken.error = Some("bad manifest".into());
        let mut sale = module("sale", ModuleSource::Odoo, "Sales/Sales", &["base"]);
        sale.shadowed.push(ShadowedCopy {
            path: "/custom/sale".into(),
            source: ModuleSource::Custom,
        });
        let mut all = vec![
            module("base", ModuleSource::Odoo, "Hidden", &[]),
            broken,
            module("needs_web", ModuleSource::Custom, "Website", &["website"]),
            sale,
            module("sale_custom", ModuleSource::Custom, "Sales", &["sale"]),
            module("sale_crm", ModuleSource::Enterprise, "Sales/CRM", &["sale"]),
            module("salesman", ModuleSource::Custom, "Salesman", &["base"]),
        ];
        // As a scan gives them: by name.
        all.sort_by(|a, b| a.technical_name.cmp(&b.technical_name));
        all
    }

    fn db(rows: &[(&str, ModuleState, &str)]) -> DatabaseModules {
        let mut modules: Vec<DatabaseModule> = rows
            .iter()
            .map(|(name, state, v)| DatabaseModule {
                name: (*name).to_owned(),
                state: *state,
                installed_version: Some((*v).to_owned()),
            })
            .collect();
        modules.sort_by(|a, b| a.name.cmp(&b.name));
        DatabaseModules {
            series: Some("19.0".into()),
            modules,
        }
    }

    fn rows(databases: &[(String, DatabaseModules)]) -> Vec<ModuleSummary> {
        let index = index();
        let graph = DependencyGraph::new(&index);
        index
            .iter()
            .map(|m| summarize(m, &graph, databases))
            .collect()
    }

    fn names(rows: &[ModuleSummary], filter: &ModuleFilter) -> Vec<String> {
        rows.iter()
            .filter(|r| filter.matches(r))
            .map(|r| r.technical_name.clone())
            .collect()
    }

    #[test]
    fn rows_carry_manifest_problems_and_states() {
        let dbs = vec![(
            "shop_main".to_owned(),
            db(&[
                ("base", ModuleState::Installed, "19.0.1.3"),
                ("sale", ModuleState::Installed, "19.0.1.0"),
            ]),
        )];
        let rows = rows(&dbs);
        let sale = rows.iter().find(|r| r.technical_name == "sale").unwrap();
        assert_eq!(sale.name, "SALE App");
        assert_eq!(sale.category, "Sales/Sales");
        assert!(sale.application && sale.installable);
        assert_eq!(sale.shadowed, 1);
        assert!(!sale.problems && !sale.in_cycle);
        assert!(sale.states["shop_main"].needs_update, "1.1 > 1.0");

        let broken = rows.iter().find(|r| r.technical_name == "broken").unwrap();
        assert_eq!(broken.name, "broken");
        assert_eq!(broken.category, "Uncategorized");
        assert_eq!(broken.version, "");
        assert!(!broken.installable);
        assert_eq!(broken.states["shop_main"].state, None);

        let web = rows
            .iter()
            .find(|r| r.technical_name == "needs_web")
            .unwrap();
        assert!(web.problems);

        let json = serde_json::to_value(sale).unwrap();
        assert!(json.get("error").is_none());
        assert_eq!(json["states"]["shop_main"]["state"], "installed");
    }

    #[test]
    fn text_source_and_category_filters() {
        let rows = rows(&[]);
        let f = |q: Option<&str>, source, category: Option<&str>| {
            names(
                &rows,
                &ModuleFilter::new(q, source, category, None).unwrap(),
            )
        };
        assert_eq!(f(None, None, None).len(), rows.len());
        assert_eq!(
            f(Some("  "), None, Some("")).len(),
            rows.len(),
            "blank = unset"
        );
        // Technical name, display name and summary, case ignored.
        assert_eq!(f(Some("SALE_C"), None, None), ["sale_crm", "sale_custom"]);
        assert_eq!(f(Some("crm app"), None, None), ["sale_crm"]);
        assert_eq!(f(Some("summary of base"), None, None), ["base"]);
        assert_eq!(
            f(Some("sale"), Some(ModuleSource::Custom), None),
            ["sale_custom", "salesman"]
        );
        assert_eq!(f(None, Some(ModuleSource::Enterprise), None), ["sale_crm"]);
        // A parent category matches its subcategories, not a longer name.
        assert_eq!(
            f(None, None, Some("sales")),
            ["sale", "sale_crm", "sale_custom"]
        );
        assert_eq!(f(None, None, Some("Sales/CRM")), ["sale_crm"]);
        assert_eq!(f(None, None, Some("Sales/C")), Vec::<String>::new());

        let long = "x".repeat(MAX_FILTER_CHARS + 1);
        assert_eq!(
            ModuleFilter::new(Some(&long), None, None, None),
            Err(FilterError::TooLong("the search text"))
        );
        assert!(ModuleFilter::new(None, None, Some(&long), None).is_err());
        assert!(ModuleFilter::new(Some(&"é".repeat(MAX_FILTER_CHARS)), None, None, None).is_ok());
    }

    #[test]
    fn state_filters_look_at_every_database_read() {
        let dbs = vec![
            (
                "a".to_owned(),
                db(&[
                    ("base", ModuleState::Installed, "19.0.1.3"),
                    ("sale", ModuleState::Installed, "19.0.1.1"),
                    ("sale_crm", ModuleState::ToInstall, ""),
                    ("salesman", ModuleState::Uninstalled, ""),
                ]),
            ),
            (
                "b".to_owned(),
                db(&[
                    ("base", ModuleState::Installed, "19.0.1.3"),
                    ("sale", ModuleState::Installed, "19.0.1.0"),
                    ("sale_custom", ModuleState::ToUpgrade, "19.0.1.0"),
                ]),
            ),
        ];
        let rows = rows(&dbs);
        let f = |s| {
            names(
                &rows,
                &ModuleFilter::new(None, None, None, Some(s)).unwrap(),
            )
        };
        assert_eq!(f(StateFilter::Installed), ["base", "sale", "sale_custom"]);
        assert_eq!(
            f(StateFilter::NotInstalled),
            ["broken", "needs_web", "sale_crm", "sale_custom", "salesman"]
        );
        assert_eq!(f(StateFilter::NeedsUpdate), ["sale"], "only in b");
        assert_eq!(f(StateFilter::Pending), ["sale_crm", "sale_custom"]);
        assert_eq!(f(StateFilter::Problems), ["broken", "needs_web"]);

        // No database read: no state matches, problems still do.
        let none = super::tests::rows(&[]);
        let g = |s| {
            names(
                &none,
                &ModuleFilter::new(None, None, None, Some(s)).unwrap(),
            )
        };
        assert!(g(StateFilter::Installed).is_empty());
        assert_eq!(g(StateFilter::Problems), ["broken", "needs_web"]);
    }

    #[test]
    fn categories_are_listed_once_sorted() {
        let rows = rows(&[]);
        assert_eq!(
            categories(&rows),
            [
                "Hidden",
                "Sales",
                "Sales/CRM",
                "Sales/Sales",
                "Salesman",
                "Uncategorized",
                "Website"
            ]
        );
    }
}
