//! Installing and updating modules from the module browser: the `-i` and
//! `-u` arguments for one restart, checked against the module index and
//! its dependency graph first, so a module Odoo would refuse to load is
//! turned down before the instance goes down.
//!
//! There is no uninstall: Odoo has no command-line option for it (only
//! `button_immediate_uninstall` through its own RPC, which would need the
//! user's admin login). The browser links to Odoo's Apps page instead.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;

use thiserror::Error;

use super::deps::{DependencyGraph, DependencyProblem};
use super::index::IndexedModule;
use super::{MAX_UPDATE_MODULES, UpdateError};

/// A module asked for can't be installed or updated.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ActionError {
    /// The names themselves: none, too many, invalid, unknown, `all` to
    /// install.
    #[error(transparent)]
    Names(#[from] UpdateError),
    /// The module, or a module it needs, can't be loaded.
    #[error("{module} can't be loaded: {}", describe(.problems))]
    Unloadable {
        /// The module asked for.
        module: String,
        /// The module itself and/or its dependencies, direct or not, with
        /// why each can't be loaded.
        problems: BTreeMap<String, DependencyProblem>,
    },
    /// The module, or a module it needs, is part of a dependency cycle
    /// (Odoo can't order it).
    #[error("{module} can't be loaded: dependency cycle {}", .cycle.join(" → "))]
    Cycle {
        /// The module asked for.
        module: String,
        /// The modules of the cycle, sorted.
        cycle: Vec<String>,
    },
}

fn describe(problems: &BTreeMap<String, DependencyProblem>) -> String {
    let mut out = String::new();
    for (i, (name, problem)) in problems.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let why = match problem {
            DependencyProblem::Missing => "not found in the project's module folders",
            DependencyProblem::Unreadable => "its manifest can't be read",
            DependencyProblem::NotInstallable => "not installable",
        };
        let _ = write!(out, "{name} ({why})");
    }
    out
}

/// The arguments for one restart that installs `install` (`-i`) and
/// updates `update` (`-u`); either may be empty, not both. Names are
/// trimmed, duplicates dropped, order kept; together at most
/// [`MAX_UPDATE_MODULES`]. `all` only updates, and is not checked further.
/// A module in both lists is passed to both: Odoo installs it when it isn't
/// installed and updates it when it is.
///
/// Every other module must be in `index` (a scan of the project's addons
/// folders), loadable itself and with every dependency, direct or not,
/// loadable, and neither it nor a dependency part of a dependency cycle.
///
/// # Errors
/// See [`ActionError`]; the first module that fails, install list first.
pub fn action_args(
    install: &[String],
    update: &[String],
    index: &[IndexedModule],
) -> Result<Vec<OsString>, ActionError> {
    let install = wanted(install);
    let update = wanted(update);
    if install.is_empty() && update.is_empty() {
        return Err(UpdateError::Empty.into());
    }
    let mut every: Vec<&str> = install.clone();
    for m in &update {
        if !every.contains(m) {
            every.push(m);
        }
    }
    if every.len() > MAX_UPDATE_MODULES {
        return Err(UpdateError::TooMany.into());
    }
    if let Some(bad) = every.iter().find(|m| !super::is_module_name(m)) {
        return Err(UpdateError::Invalid((*bad).to_owned()).into());
    }
    if install.contains(&"all") {
        return Err(UpdateError::All.into());
    }
    let graph = DependencyGraph::new(index);
    let unknown: Vec<String> = every
        .iter()
        .filter(|m| **m != "all" && !graph.contains(m))
        .map(|m| (*m).to_owned())
        .collect();
    if !unknown.is_empty() {
        return Err(UpdateError::Unknown(unknown).into());
    }
    for m in every.iter().filter(|m| **m != "all") {
        check(m, &graph)?;
    }
    let mut args = Vec::new();
    for (flag, list) in [("-i", &install), ("-u", &update)] {
        if !list.is_empty() {
            args.push(OsString::from(flag));
            args.push(list.join(",").into());
        }
    }
    Ok(args)
}

/// `modules` trimmed, blanks and duplicates dropped, order kept.
fn wanted(modules: &[String]) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for m in modules.iter().map(|m| m.trim()).filter(|m| !m.is_empty()) {
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// Whether Odoo can load `module` (in the graph).
fn check(module: &str, graph: &DependencyGraph) -> Result<(), ActionError> {
    let mut problems = graph.problems(module);
    if let Some(own) = graph.problem(module) {
        problems.insert(module.to_owned(), own);
    }
    if !problems.is_empty() {
        return Err(ActionError::Unloadable {
            module: module.to_owned(),
            problems,
        });
    }
    let mut seen: BTreeSet<&str> = BTreeSet::from([module]);
    let mut todo: Vec<&str> = vec![module];
    while let Some(n) = todo.pop() {
        if graph.in_cycle(n) {
            let cycle = graph
                .cycles()
                .iter()
                .find(|c| c.iter().any(|m| m == n))
                .cloned()
                .unwrap_or_else(|| vec![n.to_owned()]);
            return Err(ActionError::Cycle {
                module: module.to_owned(),
                cycle,
            });
        }
        for d in graph.depends(n).into_iter().flatten() {
            if seen.insert(d) {
                todo.push(d);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
