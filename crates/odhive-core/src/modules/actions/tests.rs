use std::path::PathBuf;

use super::*;
use crate::modules::index::{AutoInstall, ManifestInfo, ModuleSource};

fn module(name: &str, depends: &[&str]) -> IndexedModule {
    IndexedModule {
        technical_name: name.into(),
        path: PathBuf::from("/addons").join(name),
        source: ModuleSource::Custom,
        manifest: Some(ManifestInfo {
            name: name.into(),
            version: "1.0".into(),
            summary: String::new(),
            category: "Uncategorized".into(),
            depends: depends.iter().map(|d| (*d).to_owned()).collect(),
            license: "LGPL-3".into(),
            auto_install: AutoInstall::Flag(false),
            application: false,
            installable: true,
        }),
        error: None,
        shadowed: vec![],
    }
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

fn index() -> Vec<IndexedModule> {
    let mut not_installable = module("old_mod", &[]);
    if let Some(m) = not_installable.manifest.as_mut() {
        m.installable = false;
    }
    let mut broken = module("broken", &[]);
    broken.manifest = None;
    broken.error = Some("not a dict".into());
    vec![
        module("base", &[]),
        module("mail", &[]),
        module("sale", &["mail"]),
        module("stock", &["mail"]),
        module("shop", &["sale"]),
        module("needs_web", &["sale", "website"]),
        module("needs_old", &["old_mod"]),
        module("needs_broken_too", &["needs_broken"]),
        module("needs_broken", &["broken"]),
        not_installable,
        broken,
        module("loop_a", &["loop_b"]),
        module("loop_b", &["loop_a"]),
        module("uses_loop", &["loop_a"]),
    ]
}

fn args(v: &[&str]) -> Vec<OsString> {
    v.iter().map(OsString::from).collect()
}

#[test]
fn install_and_update_in_one_restart() {
    let idx = index();
    assert_eq!(
        action_args(
            &names(&["shop", " sale ", "shop"]),
            &names(&["stock"]),
            &idx
        ),
        Ok(args(&["-i", "shop,sale", "-u", "stock"]))
    );
    assert_eq!(
        action_args(&names(&["shop"]), &[], &idx),
        Ok(args(&["-i", "shop"]))
    );
    assert_eq!(
        action_args(&[], &names(&["sale", "stock"]), &idx),
        Ok(args(&["-u", "sale,stock"]))
    );
    // In both lists: Odoo installs it if it isn't installed, updates it if it is.
    assert_eq!(
        action_args(&names(&["sale"]), &names(&["sale"]), &idx),
        Ok(args(&["-i", "sale", "-u", "sale"]))
    );
    // `all` updates every installed module, as `odoo-bin -u all`.
    assert_eq!(
        action_args(&[], &names(&["all"]), &idx),
        Ok(args(&["-u", "all"]))
    );
}

#[test]
fn names_are_checked_like_a_plain_update() {
    let idx = index();
    assert_eq!(action_args(&[], &[], &idx), Err(UpdateError::Empty.into()));
    assert_eq!(
        action_args(&names(&[" "]), &names(&[""]), &idx),
        Err(UpdateError::Empty.into())
    );
    assert_eq!(
        action_args(&names(&["all"]), &[], &idx),
        Err(UpdateError::All.into())
    );
    for bad in ["--init=base", "sale,stock", "-d x", "../sale", "Sale"] {
        assert_eq!(
            action_args(&[], &names(&[bad]), &idx),
            Err(UpdateError::Invalid(bad.into()).into()),
            "{bad}"
        );
        assert_eq!(
            action_args(&names(&[bad]), &[], &idx),
            Err(UpdateError::Invalid(bad.into()).into()),
            "{bad}"
        );
    }
    assert_eq!(
        action_args(&names(&["sale", "nope"]), &names(&["gone"]), &idx),
        Err(UpdateError::Unknown(names(&["nope", "gone"])).into())
    );
    // The limit counts both lists, a module in both once.
    let half: Vec<String> = (0..MAX_UPDATE_MODULES / 2)
        .map(|i| format!("m{i}"))
        .collect();
    let other: Vec<String> = (MAX_UPDATE_MODULES / 2..=MAX_UPDATE_MODULES)
        .map(|i| format!("m{i}"))
        .collect();
    assert_eq!(
        action_args(&half, &other, &idx),
        Err(UpdateError::TooMany.into())
    );
    assert_eq!(
        action_args(&half, &half, &idx),
        Err(UpdateError::Unknown(half.clone()).into())
    );
}

#[test]
fn a_module_odoo_cant_load_is_refused() {
    let idx = index();
    let refused = |install: &[&str], update: &[&str]| {
        action_args(&names(install), &names(update), &idx).expect_err("refused")
    };
    assert_eq!(
        refused(&["needs_web"], &[]),
        ActionError::Unloadable {
            module: "needs_web".into(),
            problems: BTreeMap::from([("website".into(), DependencyProblem::Missing)]),
        }
    );
    // An update checks the same: a new dependency must be there too.
    assert_eq!(
        refused(&[], &["needs_old"]),
        ActionError::Unloadable {
            module: "needs_old".into(),
            problems: BTreeMap::from([("old_mod".into(), DependencyProblem::NotInstallable)]),
        }
    );
    // Through the tree, and the module itself.
    assert_eq!(
        refused(&["needs_broken_too"], &[]),
        ActionError::Unloadable {
            module: "needs_broken_too".into(),
            problems: BTreeMap::from([("broken".into(), DependencyProblem::Unreadable)]),
        }
    );
    assert_eq!(
        refused(&["old_mod"], &[]),
        ActionError::Unloadable {
            module: "old_mod".into(),
            problems: BTreeMap::from([("old_mod".into(), DependencyProblem::NotInstallable)]),
        }
    );
    // The install list is checked first.
    assert!(matches!(
        refused(&["sale", "broken"], &["needs_web"]),
        ActionError::Unloadable { module, .. } if module == "broken"
    ));
    assert_eq!(
        refused(&["loop_b"], &[]),
        ActionError::Cycle {
            module: "loop_b".into(),
            cycle: names(&["loop_a", "loop_b"]),
        }
    );
    // Needing a module of a cycle: Odoo can't load it either.
    assert_eq!(
        refused(&[], &["uses_loop"]),
        ActionError::Cycle {
            module: "uses_loop".into(),
            cycle: names(&["loop_a", "loop_b"]),
        }
    );
}

#[test]
fn messages_name_what_is_wrong() {
    let idx = index();
    let msg = |install: &[&str]| {
        action_args(&names(install), &[], &idx)
            .expect_err("refused")
            .to_string()
    };
    assert_eq!(
        msg(&["needs_web"]),
        "needs_web can't be loaded: website (not found in the project's module folders)"
    );
    assert_eq!(
        msg(&["needs_broken"]),
        "needs_broken can't be loaded: broken (its manifest can't be read)"
    );
    assert_eq!(
        msg(&["loop_a"]),
        "loop_a can't be loaded: dependency cycle loop_a → loop_b"
    );
    assert_eq!(
        msg(&["all"]),
        "\"all\" only works for an update; name the modules to install"
    );
}
