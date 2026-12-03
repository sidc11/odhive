//! The Odoo modules a project can load: subfolders with a `__manifest__.py`
//! in its addons paths. Offered when choosing modules to update, and used to
//! check module names before they become a `-u` or `-i` argument. The full
//! [`index`] adds each module's manifest and which copy Odoo loads;
//! [`state`] puts it next to its state in a database.

pub mod actions;
pub mod browse;
pub mod deps;
pub mod index;
pub mod state;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use serde::Serialize;
use thiserror::Error;

use crate::db::{MAX_MODULE_LEN, is_module_name};

/// Most modules one update takes.
pub const MAX_UPDATE_MODULES: usize = 50;

/// One module the project can load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct ModuleEntry {
    /// Technical name (the folder name).
    pub name: String,
    /// In one of the project's own module folders (not Odoo's or Enterprise's).
    pub custom: bool,
}

/// Modules found in `custom` (the project's folders) and `source` (Odoo and
/// Enterprise folders): one entry per name, the project's own first, each
/// group sorted by name. Folders that can't be read are skipped.
#[must_use]
pub fn list_modules(custom: &[PathBuf], source: &[PathBuf]) -> Vec<ModuleEntry> {
    let mut found: BTreeMap<String, bool> = BTreeMap::new();
    for (dirs, is_custom) in [(custom, true), (source, false)] {
        for dir in dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !is_module_name(&name) || !entry.path().join("__manifest__.py").is_file() {
                    continue;
                }
                let flag = found.entry(name).or_insert(is_custom);
                *flag |= is_custom;
            }
        }
    }
    let mut out: Vec<ModuleEntry> = found
        .into_iter()
        .map(|(name, custom)| ModuleEntry { name, custom })
        .collect();
    out.sort_by(|a, b| b.custom.cmp(&a.custom).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Modules to update or install can't be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UpdateError {
    /// No module given.
    #[error("choose at least one module")]
    Empty,
    /// More than [`MAX_UPDATE_MODULES`].
    #[error("at most {MAX_UPDATE_MODULES} modules at once")]
    TooMany,
    /// `all` given to install: only an update takes it.
    #[error("\"all\" only works for an update; name the modules to install")]
    All,
    /// Not a technical module name.
    #[error(
        "{0:?} is not a module name (lowercase letters, digits and '_', up to {MAX_MODULE_LEN})"
    )]
    Invalid(String),
    /// Not in any addons path of the project.
    #[error("no module named {} in the project's module folders", .0.join(", "))]
    Unknown(Vec<String>),
}

/// The `-u` arguments that update `modules` (trimmed, duplicates dropped,
/// order kept), after checking each one is a module of `known`. `all`
/// updates every installed module, as with `odoo-bin -u all`.
///
/// # Errors
/// See [`UpdateError`].
pub fn update_args(
    modules: &[String],
    known: &[ModuleEntry],
) -> Result<Vec<OsString>, UpdateError> {
    Ok(vec!["-u".into(), checked(modules, known, true)?.into()])
}

/// The `-i` arguments that install `modules` (trimmed, duplicates dropped,
/// order kept), after checking each one is a module of `known`. Unlike an
/// update, `all` is refused.
///
/// # Errors
/// See [`UpdateError`].
pub fn install_args(
    modules: &[String],
    known: &[ModuleEntry],
) -> Result<Vec<OsString>, UpdateError> {
    Ok(vec!["-i".into(), checked(modules, known, false)?.into()])
}

/// `modules` checked and joined with commas.
fn checked(modules: &[String], known: &[ModuleEntry], all: bool) -> Result<String, UpdateError> {
    let mut wanted: Vec<&str> = Vec::new();
    for m in modules.iter().map(|m| m.trim()).filter(|m| !m.is_empty()) {
        if !wanted.contains(&m) {
            wanted.push(m);
        }
    }
    if wanted.is_empty() {
        return Err(UpdateError::Empty);
    }
    if wanted.len() > MAX_UPDATE_MODULES {
        return Err(UpdateError::TooMany);
    }
    if let Some(bad) = wanted.iter().find(|m| !is_module_name(m)) {
        return Err(UpdateError::Invalid((*bad).to_owned()));
    }
    if !all && wanted.contains(&"all") {
        return Err(UpdateError::All);
    }
    let unknown: Vec<String> = wanted
        .iter()
        .filter(|m| **m != "all" && !known.iter().any(|k| k.name == **m))
        .map(|m| (*m).to_owned())
        .collect();
    if !unknown.is_empty() {
        return Err(UpdateError::Unknown(unknown));
    }
    Ok(wanted.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(root: &std::path::Path, name: &str) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("__manifest__.py"), "{}").expect("write");
    }

    #[test]
    fn lists_project_modules_first_once_each() {
        let tmp = tempfile::tempdir().expect("tmp");
        let (own, odoo) = (tmp.path().join("own"), tmp.path().join("odoo"));
        module(&own, "shop_custom");
        module(&own, "sale");
        module(&odoo, "sale");
        module(&odoo, "account");
        fs::create_dir_all(odoo.join("not_a_module")).expect("mkdir");
        module(&odoo, "Bad-Name");
        fs::write(odoo.join("README"), "x").expect("write");
        let got = list_modules(&[own, tmp.path().join("missing")], &[odoo]);
        let names: Vec<(&str, bool)> = got.iter().map(|m| (m.name.as_str(), m.custom)).collect();
        assert_eq!(
            names,
            [("sale", true), ("shop_custom", true), ("account", false)]
        );
    }

    fn known(names: &[&str]) -> Vec<ModuleEntry> {
        names
            .iter()
            .map(|n| ModuleEntry {
                name: (*n).to_owned(),
                custom: false,
            })
            .collect()
    }

    #[test]
    fn builds_one_u_argument() {
        let k = known(&["sale", "stock"]);
        let args = update_args(&[" sale ".into(), "stock".into(), "sale".into()], &k).expect("ok");
        assert_eq!(args, [OsString::from("-u"), OsString::from("sale,stock")]);
        assert_eq!(
            update_args(&["all".into()], &k).expect("all"),
            [OsString::from("-u"), OsString::from("all")]
        );
    }

    #[test]
    fn rejects_bad_input() {
        let k = known(&["sale"]);
        assert_eq!(update_args(&[], &k), Err(UpdateError::Empty));
        assert_eq!(update_args(&["  ".into()], &k), Err(UpdateError::Empty));
        // No option smuggling: names can't start a new argument or hold a comma.
        for bad in [
            "--init=base",
            "sale,stock",
            "-d x",
            "../sale",
            "Sale",
            "s;rm",
        ] {
            assert_eq!(
                update_args(&[bad.into()], &k),
                Err(UpdateError::Invalid(bad.into())),
                "{bad}"
            );
        }
        assert_eq!(
            update_args(&["sale".into(), "nope".into()], &k),
            Err(UpdateError::Unknown(vec!["nope".into()]))
        );
        let many: Vec<String> = (0..=MAX_UPDATE_MODULES).map(|i| format!("m{i}")).collect();
        assert_eq!(update_args(&many, &k), Err(UpdateError::TooMany));
    }

    #[test]
    fn install_builds_one_i_argument_and_refuses_all() {
        let k = known(&["sale", "my_mod"]);
        let args =
            install_args(&["my_mod".into(), " sale".into(), "my_mod".into()], &k).expect("ok");
        assert_eq!(args, vec![OsString::from("-i"), "my_mod,sale".into()]);
        assert_eq!(install_args(&["all".into()], &k), Err(UpdateError::All));
        assert_eq!(install_args(&[], &k), Err(UpdateError::Empty));
        assert_eq!(
            install_args(&["--init=base".into()], &k),
            Err(UpdateError::Invalid("--init=base".into()))
        );
        assert_eq!(
            install_args(&["gone".into()], &k),
            Err(UpdateError::Unknown(vec!["gone".into()]))
        );
    }
}
