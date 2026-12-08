//! `odhive modules …`: a project's module index (custom folders, Odoo and
//! Enterprise) with each module's state in the databases its instances
//! use, read through the OdHive service (it shares the index with Smart
//! Reload and reads the states from PostgreSQL, read-only). Manifests are
//! written by module authors, so their text reaches the terminal filtered:
//! control characters and bidirectional overrides show as `�`.

use std::fmt::Write as _;
use std::process::ExitCode;

use anyhow::{Context, bail};
use odhive_core::db::{ModuleState, is_module_name};
use odhive_core::modules::deps::{DependencyNode, DependencyProblem};
use odhive_core::modules::index::{AutoInstall, ModuleSource};
use odhive_core::modules::state::ModuleDbState;
use odhive_core::names::validate_project_name;
use odhive_server::api::modules::{ModuleDatabase, ModuleDetail, ModuleIndexList};

use super::mail::{clean_line, cut, encode};
use super::{print_json, say, table_lines};
use crate::cli::{
    ModuleSourceArg, ModuleStateArg, ModulesCommand, ModulesListArgs, ModulesShowArgs,
};
use crate::client::{API, Client};

/// Longest display name shown in a list row, in characters.
const NAME_WIDTH: usize = 40;
/// Most names listed on one line of `show` (used by, cycles) before `…`.
const MAX_NAMES: usize = 30;

pub async fn run(c: &Client, cmd: ModulesCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        ModulesCommand::List(a) => list(c, &a).await,
        ModulesCommand::Show(a) => show(c, &a).await,
    }
}

/// Checks the project name as the API does; returns the index's API path.
fn index_path(project: &str) -> anyhow::Result<String> {
    validate_project_name(project).with_context(|| format!("invalid project name {project:?}"))?;
    Ok(format!("{API}/projects/{project}/module-index"))
}

/// The source the list asks for; `None` for every source.
fn source_of(a: &ModulesListArgs) -> Option<&'static str> {
    if a.all {
        return None;
    }
    match a.source {
        ModuleSourceArg::Custom => Some("custom"),
        ModuleSourceArg::Odoo => Some("odoo"),
        ModuleSourceArg::Enterprise => Some("enterprise"),
        ModuleSourceArg::All => None,
    }
}

/// The list request: filters percent-encoded, unset ones left out.
fn list_path(a: &ModulesListArgs) -> anyhow::Result<String> {
    let mut query: Vec<String> = Vec::new();
    let mut add = |key: &str, value: &str| {
        if !value.trim().is_empty() {
            query.push(format!("{key}={}", encode(value.trim())));
        }
    };
    add("q", a.search.as_deref().unwrap_or_default());
    add("source", source_of(a).unwrap_or_default());
    add("category", a.category.as_deref().unwrap_or_default());
    add(
        "state",
        match a.state {
            Some(ModuleStateArg::Installed) => "installed",
            Some(ModuleStateArg::NotInstalled) => "not_installed",
            Some(ModuleStateArg::NeedsUpdate) => "needs_update",
            Some(ModuleStateArg::Pending) => "pending",
            Some(ModuleStateArg::Problems) => "problems",
            None => "",
        },
    );
    add("database", a.database.as_deref().unwrap_or_default());
    let mut path = index_path(&a.project)?;
    if !query.is_empty() {
        path.push('?');
        path.push_str(&query.join("&"));
    }
    Ok(path)
}

// ------------------------------------------------------------------ list

async fn list(c: &Client, a: &ModulesListArgs) -> anyhow::Result<ExitCode> {
    let page: ModuleIndexList = c.get(&list_path(a)?).await?.json()?;
    if a.json.json {
        print_json(&page)?;
        return Ok(ExitCode::SUCCESS);
    }
    for line in render_list(&page, a) {
        say(line);
    }
    Ok(ExitCode::SUCCESS)
}

/// The databases whose states could be read, by name.
fn readable(databases: &[ModuleDatabase]) -> Vec<&str> {
    databases
        .iter()
        .filter(|d| d.error.is_none())
        .map(|d| d.name.as_str())
        .collect()
}

/// The lines `list` prints.
fn render_list(page: &ModuleIndexList, a: &ModulesListArgs) -> Vec<String> {
    let mut out = Vec::new();
    let dbs = readable(&page.databases);
    let custom_only = source_of(a) == Some("custom");
    let filtered = a.search.is_some()
        || a.category.is_some()
        || a.state.is_some()
        || (source_of(a).is_some() && !custom_only);
    if page.total == 0 {
        out.push(format!(
            "no modules in the addons path of {}: its module folders, the Odoo source and Enterprise hold none",
            a.project
        ));
    } else if page.modules.is_empty() {
        out.push(format!("no module of {} matches", a.project));
    } else {
        let mut header = vec!["MODULE", "NAME", "VERSION", "SOURCE"];
        if dbs.len() == 1 {
            header.push("STATE");
        } else {
            header.extend(dbs.iter().copied());
        }
        header.push("NOTES");
        let rows: Vec<Vec<String>> = page
            .modules
            .iter()
            .map(|m| {
                let mut row = vec![
                    clean_line(&m.technical_name),
                    cut(&clean_line(&m.name), NAME_WIDTH),
                    clean_line(&m.version),
                    source_name(m.source).to_owned(),
                ];
                row.extend(dbs.iter().map(|db| state_text(m.states.get(*db))));
                let mut notes = Vec::new();
                if m.application {
                    notes.push("app");
                }
                if m.error.is_some() {
                    notes.push("manifest error");
                } else if !m.installable {
                    notes.push("not installable");
                }
                if m.problems {
                    notes.push("dependency problem");
                }
                if m.in_cycle {
                    notes.push("cycle");
                }
                row.push(notes.join(", "));
                row
            })
            .collect();
        out.extend(table_lines(&header, &rows));
    }
    if page.total > 0 {
        let mut summary = format!("{} of {} modules", page.modules.len(), page.total);
        if filtered {
            summary.push_str(" match");
        }
        if custom_only {
            summary.push_str(" (custom only; --all lists Odoo and Enterprise too)");
        }
        out.push(summary);
        out.push(format!(
            "`odhive modules show {} <module>` shows one",
            a.project
        ));
    }
    out.extend(database_notes(&page.databases, &a.project));
    if !page.cycles.is_empty() {
        out.push(format!(
            "dependency cycles: {}",
            page.cycles
                .iter()
                .map(|c| names(c))
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    out
}

/// What to say about the databases: none yet, and the ones not read.
fn database_notes(databases: &[ModuleDatabase], project: &str) -> Vec<String> {
    let mut out = Vec::new();
    if databases.is_empty() {
        out.push(format!(
            "no database yet: give an instance of {project} a database to see module states"
        ));
    }
    for d in databases {
        if let Some(e) = &d.error {
            out.push(format!(
                "states of database {} not read: {}",
                clean_line(&d.name),
                clean_line(e)
            ));
        }
    }
    out
}

fn source_name(s: ModuleSource) -> &'static str {
    match s {
        ModuleSource::Custom => "custom",
        ModuleSource::Odoo => "odoo",
        ModuleSource::Enterprise => "enterprise",
    }
}

/// A module's state in one database, in words.
fn state_text(s: Option<&ModuleDbState>) -> String {
    let Some(s) = s else {
        return "-".to_owned();
    };
    if s.needs_update {
        return "needs update".to_owned();
    }
    match s.state {
        None => "not listed",
        Some(ModuleState::Installed) => "installed",
        Some(ModuleState::Uninstalled) => "not installed",
        Some(ModuleState::ToInstall) => "to install",
        Some(ModuleState::ToUpgrade) => "to update",
        Some(ModuleState::ToRemove) => "to remove",
        Some(ModuleState::Uninstallable) => "not installable",
        Some(ModuleState::Other) => "other",
    }
    .to_owned()
}

/// Names, comma-separated, at most [`MAX_NAMES`] of them.
fn names(list: &[String]) -> String {
    let mut parts: Vec<String> = list.iter().take(MAX_NAMES).map(|n| clean_line(n)).collect();
    if list.len() > MAX_NAMES {
        parts.push(format!("… {} more", list.len() - MAX_NAMES));
    }
    parts.join(", ")
}

// ------------------------------------------------------------------ show

async fn show(c: &Client, a: &ModulesShowArgs) -> anyhow::Result<ExitCode> {
    let path = module_path(&a.project, &a.module)?;
    let detail: ModuleDetail = c.get(&path).await?.json()?;
    if a.json.json {
        print_json(&detail)?;
        return Ok(ExitCode::SUCCESS);
    }
    for line in render_show(&detail, &a.project) {
        say(line);
    }
    Ok(ExitCode::SUCCESS)
}

fn module_path(project: &str, module: &str) -> anyhow::Result<String> {
    let index = index_path(project)?;
    if !is_module_name(module) {
        bail!(
            "invalid module name {:?}: a module name holds only letters, digits and underscores",
            clean_line(module)
        );
    }
    Ok(format!("{index}/{module}"))
}

/// The lines `show` prints.
fn render_show(d: &ModuleDetail, project: &str) -> Vec<String> {
    let m = &d.module;
    let mut out = Vec::new();
    let mut field = |name: &str, value: String| {
        if !value.is_empty() {
            out.push(format!("{name:<13} {value}"));
        }
    };
    field("Module:", clean_line(&m.technical_name));
    if let Some(info) = &m.manifest {
        field("Name:", clean_line(&info.name));
        field("Summary:", clean_line(&info.summary));
        field("Version:", clean_line(&info.version));
        field("Category:", clean_line(&info.category));
        field("License:", clean_line(&info.license));
        field("Application:", yes_no(info.application));
        field(
            "Auto-install:",
            match &info.auto_install {
                AutoInstall::Flag(f) => yes_no(*f),
                AutoInstall::When(deps) => format!("when {} are installed", names(deps)),
            },
        );
        field("Installable:", yes_no(info.installable));
    }
    if let Some(e) = &m.error {
        field("Manifest:", format!("can't be read: {}", clean_line(e)));
    }
    field(
        "Folder:",
        format!(
            "{} ({})",
            clean_line(&m.path.to_string_lossy()),
            source_name(m.source)
        ),
    );
    for s in &m.shadowed {
        field(
            "Not loaded:",
            format!(
                "{} ({}; the folder above wins)",
                clean_line(&s.path.to_string_lossy()),
                source_name(s.source)
            ),
        );
    }

    out.push(String::new());
    out.push("Databases:".to_owned());
    if d.databases.is_empty() {
        out.push(format!(
            "  none yet: give an instance of {project} a database to see the module's state"
        ));
    }
    let mut dbs = Vec::new();
    for db in &d.databases {
        let instances = if db.instances.is_empty() {
            String::new()
        } else {
            format!(" (instances {})", names(&db.instances))
        };
        let state = match &db.error {
            Some(e) => format!("not read: {}", clean_line(e)),
            None => {
                let s = d.states.get(&db.name);
                let mut text = state_text(s);
                if let Some(v) = s.and_then(|s| s.installed_version.as_deref()) {
                    let _ = write!(text, ", installed {}", clean_line(v));
                }
                text
            }
        };
        dbs.push(vec![
            format!("  {}", clean_line(&db.name)),
            format!("{state}{instances}"),
        ]);
    }
    table_rows(&dbs, &mut out);

    let deps = &d.dependencies;
    out.push(String::new());
    out.push(format!(
        "Depends on:  {}",
        if deps.depends.is_empty() {
            "nothing".to_owned()
        } else {
            names(&deps.depends)
        }
    ));
    out.push(format!(
        "Used by:     {}",
        if deps.used_by.is_empty() {
            "nothing".to_owned()
        } else {
            names(&deps.used_by)
        }
    ));
    let indirect = deps.used_by_all.len().saturating_sub(deps.used_by.len());
    if indirect > 0 {
        out.push(format!("             and {indirect} more through those"));
    }
    for (name, problem) in &deps.problems {
        out.push(format!(
            "Problem:     {} {}",
            clean_line(name),
            problem_text(*problem)
        ));
    }
    if deps.in_cycle {
        out.push("Cycle:       it is part of a dependency cycle; Odoo can't load it".to_owned());
    }

    out.push(String::new());
    out.push("Dependency tree:".to_owned());
    tree_lines(&d.tree.root, "", true, true, &mut out);
    if d.tree.truncated {
        out.push("(cut short: the tree is too big or too deep)".to_owned());
    }
    out
}

/// Two-column rows (`name  text`) aligned on the first column.
fn table_rows(rows: &[Vec<String>], out: &mut Vec<String>) {
    let width = rows.iter().map(|r| r[0].chars().count()).max().unwrap_or(0);
    for r in rows {
        out.push(format!("{:<width$}  {}", r[0], r[1]));
    }
}

fn yes_no(b: bool) -> String {
    if b { "yes" } else { "no" }.to_owned()
}

fn problem_text(p: DependencyProblem) -> &'static str {
    match p {
        DependencyProblem::Missing => "is missing: no folder of the project holds it",
        DependencyProblem::Unreadable => "has a manifest that can't be read",
        DependencyProblem::NotInstallable => "is not installable",
    }
}

/// The tree below `node`, drawn with `├─`/`└─`.
fn tree_lines(node: &DependencyNode, prefix: &str, last: bool, root: bool, out: &mut Vec<String>) {
    let mut line = String::new();
    if !root {
        line.push_str(prefix);
        line.push_str(if last { "└─ " } else { "├─ " });
    }
    line.push_str(&clean_line(&node.name));
    let mut marks: Vec<&str> = Vec::new();
    if let Some(p) = node.problem {
        marks.push(match p {
            DependencyProblem::Missing => "missing",
            DependencyProblem::Unreadable => "manifest error",
            DependencyProblem::NotInstallable => "not installable",
        });
    }
    if node.cycle {
        marks.push("cycle");
    }
    if node.repeated {
        marks.push("shown above");
    }
    if !marks.is_empty() {
        let _ = write!(line, " ({})", marks.join(", "));
    }
    out.push(line);
    let child_prefix = if root {
        String::new()
    } else {
        format!("{prefix}{}", if last { "   " } else { "│  " })
    };
    let n = node.depends.len();
    for (i, child) in node.depends.iter().enumerate() {
        tree_lines(child, &child_prefix, i + 1 == n, false, out);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;
    use odhive_core::modules::browse::ModuleSummary;
    use odhive_core::modules::deps::{DependencyTree, ModuleDependencies};
    use odhive_core::modules::index::{IndexedModule, ManifestInfo, ShadowedCopy};

    fn args(extra: &[&str]) -> ModulesCommand {
        use clap::Parser;
        let mut argv = vec!["odhive", "modules"];
        argv.extend_from_slice(extra);
        match crate::cli::Cli::try_parse_from(argv)
            .expect("parse")
            .command
        {
            Some(crate::cli::Command::Modules(cmd)) => cmd,
            other => panic!("{other:?}"),
        }
    }

    fn list_args(extra: &[&str]) -> ModulesListArgs {
        let mut argv = vec!["list", "shop"];
        argv.extend_from_slice(extra);
        match args(&argv) {
            ModulesCommand::List(l) => l,
            ModulesCommand::Show(_) => panic!("show"),
        }
    }

    #[test]
    fn arguments_parse_and_bad_ones_are_refused() {
        let l = list_args(&[]);
        assert_eq!(
            (l.source, l.all, l.state),
            (ModuleSourceArg::Custom, false, None)
        );
        let l = list_args(&[
            "-s",
            "sale",
            "--source",
            "odoo",
            "-c",
            "Sales",
            "--state",
            "needs-update",
            "-d",
            "shop_main",
        ]);
        assert_eq!(l.search.as_deref(), Some("sale"));
        assert_eq!(l.state, Some(ModuleStateArg::NeedsUpdate));
        let ModulesCommand::Show(s) = args(&["show", "shop", "sale"]) else {
            panic!("show");
        };
        assert_eq!(s.module, "sale");
        use clap::Parser;
        for bad in [
            &["odhive", "modules", "list"][..],
            &[
                "odhive", "modules", "list", "shop", "--all", "--source", "odoo",
            ],
            &["odhive", "modules", "list", "shop", "--state", "broken"],
            &["odhive", "modules", "list", "shop", "--source", "elsewhere"],
            &["odhive", "modules", "show", "shop"],
        ] {
            assert!(crate::cli::Cli::try_parse_from(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn requests_check_names_and_encode_the_filters() {
        assert_eq!(
            list_path(&list_args(&[])).expect("path"),
            format!("{API}/projects/shop/module-index?source=custom")
        );
        assert_eq!(
            list_path(&list_args(&["--all", "-s", " "])).expect("path"),
            format!("{API}/projects/shop/module-index")
        );
        assert_eq!(
            list_path(&list_args(&[
                "--source",
                "all",
                "-s",
                "a&state=x",
                "-c",
                "Sales/CRM",
                "--state",
                "not-installed",
                "-d",
                "shop_main",
            ]))
            .expect("path"),
            format!(
                "{API}/projects/shop/module-index?q=a%26state%3Dx&category=Sales%2FCRM&state=not_installed&database=shop_main"
            )
        );
        assert!(index_path("../x").is_err());
        assert!(module_path("shop", "../base").is_err());
        assert!(module_path("shop", "sale-x").is_err());
        assert_eq!(
            module_path("shop", "sale").expect("path"),
            format!("{API}/projects/shop/module-index/sale")
        );
    }

    fn db_state(
        state: Option<ModuleState>,
        version: Option<&str>,
        needs_update: bool,
    ) -> ModuleDbState {
        ModuleDbState {
            state,
            installed_version: version.map(str::to_owned),
            needs_update,
        }
    }

    fn database(name: &str, error: Option<&str>) -> ModuleDatabase {
        ModuleDatabase {
            name: name.into(),
            instances: vec!["main".into()],
            series: Some("19.0".into()),
            error: error.map(str::to_owned),
        }
    }

    fn summary(
        name: &str,
        display: &str,
        states: BTreeMap<String, ModuleDbState>,
    ) -> ModuleSummary {
        ModuleSummary {
            technical_name: name.into(),
            name: display.into(),
            version: "19.0.1.0".into(),
            summary: String::new(),
            category: "Sales".into(),
            source: ModuleSource::Custom,
            application: false,
            installable: true,
            error: None,
            shadowed: 0,
            problems: false,
            in_cycle: false,
            states,
        }
    }

    #[test]
    fn the_list_shows_a_state_column_per_database_and_notes() {
        let mut a = summary(
            "shop_custom",
            "Shop \x1b[2Jcustom",
            BTreeMap::from([
                (
                    "shop_main".into(),
                    db_state(Some(ModuleState::Installed), Some("19.0.1.0"), true),
                ),
                ("shop_test".into(), db_state(None, None, false)),
            ]),
        );
        a.application = true;
        a.problems = true;
        let mut b = summary(
            "loop_a",
            "Loop",
            BTreeMap::from([
                (
                    "shop_main".into(),
                    db_state(Some(ModuleState::ToInstall), None, false),
                ),
                (
                    "shop_test".into(),
                    db_state(Some(ModuleState::Uninstalled), None, false),
                ),
            ]),
        );
        b.in_cycle = true;
        b.error = Some("not a dict".into());
        let page = ModuleIndexList {
            modules: vec![b, a],
            total: 9,
            categories: vec![],
            databases: vec![
                database("shop_main", None),
                database("shop_old", Some("database \"shop_old\" does not exist\x07")),
                database("shop_test", None),
            ],
            cycles: vec![vec!["loop_a".into(), "loop_b".into()]],
        };
        let lines = render_list(&page, &list_args(&[]));
        assert_eq!(
            lines,
            [
                "MODULE       NAME             VERSION   SOURCE  shop_main     shop_test      NOTES",
                "loop_a       Loop             19.0.1.0  custom  to install    not installed  manifest error, cycle",
                "shop_custom  Shop �[2Jcustom  19.0.1.0  custom  needs update  not listed     app, dependency problem",
                "2 of 9 modules (custom only; --all lists Odoo and Enterprise too)",
                "`odhive modules show shop <module>` shows one",
                "states of database shop_old not read: database \"shop_old\" does not exist�",
                "dependency cycles: loop_a, loop_b",
            ]
        );
        assert!(lines.iter().all(|l| !l.contains('\x1b')));

        // One database: one STATE column.
        let one = ModuleIndexList {
            databases: vec![database("shop_main", None)],
            cycles: vec![],
            ..page.clone()
        };
        let lines = render_list(&one, &list_args(&["--all"]));
        assert!(lines[0].contains(" STATE "), "{lines:?}");
        assert_eq!(lines[3], "2 of 9 modules");
        let lines = render_list(&one, &list_args(&["--all", "-s", "x"]));
        assert_eq!(lines[3], "2 of 9 modules match");

        let none = ModuleIndexList {
            modules: vec![],
            databases: vec![],
            ..page.clone()
        };
        let lines = render_list(&none, &list_args(&["-s", "zzz"]));
        assert_eq!(lines[0], "no module of shop matches");
        assert!(
            lines.iter().any(|l| l.starts_with("no database yet")),
            "{lines:?}"
        );
        let empty = ModuleIndexList {
            total: 0,
            cycles: vec![],
            ..none
        };
        let lines = render_list(&empty, &list_args(&[]));
        assert!(
            lines[0].starts_with("no modules in the addons path of shop"),
            "{lines:?}"
        );
    }

    fn node(name: &str, depends: Vec<DependencyNode>) -> DependencyNode {
        DependencyNode {
            name: name.into(),
            problem: None,
            cycle: false,
            repeated: false,
            depends,
        }
    }

    #[test]
    fn a_module_shows_its_manifest_states_and_tree() {
        let mut website = node("website", vec![]);
        website.problem = Some(DependencyProblem::Missing);
        let mut mail = node("mail", vec![]);
        mail.repeated = true;
        let detail = ModuleDetail {
            module: IndexedModule {
                technical_name: "shop_custom".into(),
                path: PathBuf::from("/p/addons/shop_custom"),
                source: ModuleSource::Custom,
                manifest: Some(ManifestInfo {
                    name: "Shop\u{202E} custom".into(),
                    version: "1.1".into(),
                    summary: String::new(),
                    category: "Sales".into(),
                    depends: vec!["sale".into(), "website".into()],
                    license: "LGPL-3".into(),
                    auto_install: AutoInstall::When(vec!["sale".into()]),
                    application: false,
                    installable: true,
                }),
                error: None,
                shadowed: vec![ShadowedCopy {
                    path: PathBuf::from("/p/more/shop_custom"),
                    source: ModuleSource::Custom,
                }],
            },
            dependencies: ModuleDependencies {
                depends: vec!["sale".into(), "website".into()],
                used_by: vec!["shop_extra".into()],
                used_by_all: vec!["shop_extra".into(), "shop_more".into()],
                problems: BTreeMap::from([("website".into(), DependencyProblem::Missing)]),
                in_cycle: false,
            },
            tree: DependencyTree {
                root: node(
                    "shop_custom",
                    vec![
                        node("sale", vec![node("mail", vec![node("base", vec![])]), mail]),
                        website,
                    ],
                ),
                truncated: true,
            },
            databases: vec![
                database("shop_main", None),
                database("shop_old", Some("gone")),
            ],
            states: BTreeMap::from([(
                "shop_main".into(),
                db_state(Some(ModuleState::Installed), Some("19.0.1.0"), true),
            )]),
        };
        assert_eq!(
            render_show(&detail, "shop"),
            [
                "Module:       shop_custom",
                "Name:         Shop� custom",
                "Version:      1.1",
                "Category:     Sales",
                "License:      LGPL-3",
                "Application:  no",
                "Auto-install: when sale are installed",
                "Installable:  yes",
                "Folder:       /p/addons/shop_custom (custom)",
                "Not loaded:   /p/more/shop_custom (custom; the folder above wins)",
                "",
                "Databases:",
                "  shop_main  needs update, installed 19.0.1.0 (instances main)",
                "  shop_old   not read: gone (instances main)",
                "",
                "Depends on:  sale, website",
                "Used by:     shop_extra",
                "             and 1 more through those",
                "Problem:     website is missing: no folder of the project holds it",
                "",
                "Dependency tree:",
                "shop_custom",
                "├─ sale",
                "│  ├─ mail",
                "│  │  └─ base",
                "│  └─ mail (shown above)",
                "└─ website (missing)",
                "(cut short: the tree is too big or too deep)",
            ]
        );
    }

    #[test]
    fn long_name_lists_are_cut() {
        let many: Vec<String> = (0..35).map(|i| format!("m{i}")).collect();
        let text = names(&many);
        assert!(text.starts_with("m0, m1,"), "{text}");
        assert!(text.ends_with("m29, … 5 more"), "{text}");
        assert_eq!(state_text(None), "-");
    }
}
