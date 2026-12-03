use std::path::PathBuf;

use super::*;
use crate::db::DatabaseModule;
use crate::modules::index::{AutoInstall, ManifestInfo, ModuleSource};

fn module(name: &str, version: Option<&str>) -> IndexedModule {
    IndexedModule {
        technical_name: name.into(),
        path: PathBuf::from("/addons").join(name),
        source: ModuleSource::Custom,
        manifest: version.map(|v| ManifestInfo {
            name: name.into(),
            version: v.into(),
            summary: String::new(),
            category: "Uncategorized".into(),
            depends: vec![],
            license: "LGPL-3".into(),
            auto_install: AutoInstall::Flag(false),
            application: false,
            installable: true,
        }),
        error: version.is_none().then(|| "unreadable".into()),
        shadowed: vec![],
    }
}

fn row(name: &str, state: ModuleState, version: Option<&str>) -> DatabaseModule {
    DatabaseModule {
        name: name.into(),
        state,
        installed_version: version.map(Into::into),
    }
}

#[test]
fn versions_get_the_series_like_odoo() {
    assert_eq!(adapt_version("1.2", "19.0").as_deref(), Some("19.0.1.2"));
    assert_eq!(
        adapt_version("1.2.3", "19.0").as_deref(),
        Some("19.0.1.2.3")
    );
    assert_eq!(
        adapt_version("19.0.1.2", "19.0").as_deref(),
        Some("19.0.1.2")
    );
    // Another series' version is prefixed, then has too many parts.
    assert_eq!(adapt_version("18.0.1.2", "19.0").as_deref(), None);
    // The bare series is a module version of its own, as in Odoo.
    assert_eq!(adapt_version("19.0", "19.0").as_deref(), Some("19.0.19.0"));
    assert_eq!(adapt_version("2.0", "19.0").as_deref(), Some("19.0.2.0"));
    assert_eq!(
        adapt_version("saas~18.3.1.0", "saas~18.3").as_deref(),
        Some("saas~18.3.1.0")
    );
    // What Odoo refuses.
    for bad in ["1", "1.2.3.4", "1.x", "", "1..2", "v1.0"] {
        assert_eq!(adapt_version(bad, "19.0"), None, "{bad}");
    }
}

#[test]
fn versions_sort_like_odoo() {
    let older = |a: &str, b: &str| parse_version(a) < parse_version(b);
    assert!(older("19.0.1.2", "19.0.1.10"));
    assert!(older("19.0.1.9", "19.0.2.0"));
    assert!(older("19.0.1.0", "19.0.1.0.1"));
    assert!(older("1.0rc1", "1.0"));
    assert!(older("1.0a1", "1.0b1"));
    assert!(older("1.0.dev1", "1.0a1"));
    assert!(older("1.0", "1.0-1"));
    assert!(older("1.0", "1.0.post1"));
    assert!(older("saas~18.3.1.0", "saas~18.3.1.1"));
    // Trailing zeros don't count; case doesn't either.
    assert_eq!(parse_version("19.0.1.0"), parse_version("19.0.1"));
    assert_eq!(parse_version("1.0RC1"), parse_version("1.0c1"));
    assert_eq!(
        parse_version("2.4.0"),
        ["00000002", "00000004", "*final"].map(String::from)
    );
}

#[test]
fn needs_update_only_for_a_newer_manifest() {
    assert!(needs_update("1.3", "19.0.1.2", "19.0"));
    assert!(needs_update("19.0.1.10", "19.0.1.9", "19.0"));
    assert!(!needs_update("1.2", "19.0.1.2", "19.0"));
    assert!(!needs_update("1.2.0", "19.0.1.2", "19.0"));
    assert!(!needs_update("1.1", "19.0.1.2", "19.0"));
    assert!(!needs_update("1.x", "19.0.1.0", "19.0"));
}

#[test]
fn state_joins_the_index_and_the_database() {
    let db = DatabaseModules {
        series: Some("19.0".into()),
        modules: vec![
            row("base", ModuleState::Installed, Some("19.0.1.3")),
            row("broken", ModuleState::Installed, Some("19.0.1.0")),
            row("sale", ModuleState::Uninstalled, Some("19.0.1.0")),
            row("shop", ModuleState::Installed, Some("19.0.1.0")),
            row("stock", ModuleState::Installed, None),
            row("web", ModuleState::ToUpgrade, Some("19.0.1.0")),
        ],
    };
    let state = |name, version| state_in(&module(name, version), &db);

    let shop = state("shop", Some("1.1"));
    assert_eq!(shop.state, Some(ModuleState::Installed));
    assert_eq!(shop.installed_version.as_deref(), Some("19.0.1.0"));
    assert!(shop.needs_update);
    assert!(!state("shop", Some("1.0")).needs_update);
    assert!(!state("base", Some("1.3")).needs_update);
    // Only installed modules need an update.
    assert!(!state("sale", Some("2.0")).needs_update);
    assert_eq!(
        state("web", Some("2.0")).state,
        Some(ModuleState::ToUpgrade)
    );
    assert!(!state("web", Some("2.0")).needs_update);
    // No manifest, no installed version: nothing to compare.
    assert!(!state("broken", None).needs_update);
    assert!(!state("stock", Some("2.0")).needs_update);
    // Not in the database yet.
    assert_eq!(
        state("new_one", Some("1.0")),
        ModuleDbState {
            state: None,
            installed_version: None,
            needs_update: false
        }
    );
    // No series (base not installed): nothing compared.
    let bare = DatabaseModules {
        series: None,
        ..db.clone()
    };
    assert!(!state_in(&module("shop", Some("1.1")), &bare).needs_update);
}

#[test]
fn json_shape() {
    let db = DatabaseModules {
        series: Some("19.0".into()),
        modules: vec![row("shop", ModuleState::ToInstall, None)],
    };
    assert_eq!(
        serde_json::to_value(state_in(&module("shop", Some("1.0")), &db)).unwrap(),
        serde_json::json!({"state": "to_install", "installed_version": null, "needs_update": false})
    );
}
