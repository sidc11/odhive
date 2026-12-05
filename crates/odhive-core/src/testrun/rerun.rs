//! Re-run failed (task 19.4): a tag spec selecting only what failed in an
//! earlier run, built from its per-test results ([`TestResults`]).
//!
//! What is selected, for each result that failed, raised an error or was
//! still running when the run ended (`unfinished`: a crash, timeout or
//! cancel):
//!
//! - a test: `/module:Class.method` ([`TagFilter::method`]). Odoo compares
//!   the class part with the test class's own name, so a nested class
//!   (`Outer.Inner`) is selected by its last part;
//! - a class fixture (`setUpClass`, `tearDownClass`): the whole class,
//!   `/module:Class`, since none of its tests ran (or all did);
//! - a module fixture (`setUpModule`, `tearDownModule`): the whole module,
//!   `/module` (Odoo's tags can't select one test file).
//!
//! A filter already covered by a wider one is left out. Results without a
//! module (a log line Odoo did not write on a test module's logger) can't
//! be selected and are skipped. When the spec would be longer than
//! [`super::MAX_SPEC_FILTERS`] filters or [`super::MAX_SPEC_LEN`] bytes, it is
//! widened to classes, then to modules: more tests run, never fewer.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use super::results::{TestResult, TestResults, TestStatus};
use super::{SpecError, TagFilter, TagSpec, is_ident};

/// Why nothing can be re-run.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RerunError {
    /// Every test of the run passed or was skipped.
    #[error("no test failed in this run: nothing to re-run")]
    NothingFailed,
    /// Tests failed, but none names a module the tags can select.
    #[error("the failed tests of this run name no module: they can't be re-run on their own")]
    NoModule,
    /// The spec could not be made (should not happen once widened).
    #[error(transparent)]
    Spec(#[from] SpecError),
}

/// Whether a result is re-run.
fn needs_rerun(t: &TestResult) -> bool {
    matches!(
        t.status,
        TestStatus::Failed | TestStatus::Error | TestStatus::Unfinished
    )
}

/// What one result selects, from the widest to the narrowest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Pick {
    Module,
    Class(String),
    Method(String, String),
}

/// The selection of `t`, or `None` when it names no usable module.
fn pick(t: &TestResult) -> Option<(String, Pick)> {
    let module = t.module.clone().filter(|m| is_ident(m))?;
    // Odoo matches the class's own name (`__name__`), not its qualified
    // name. Every part must be a name, or the class is not used.
    let class = t
        .class
        .split('.')
        .all(is_ident)
        .then(|| t.class.rsplit('.').next())
        .flatten();
    let pick = if t.fixture {
        match (t.method.as_str(), class) {
            ("setUpClass" | "tearDownClass", Some(c)) => Pick::Class(c.to_owned()),
            _ => Pick::Module,
        }
    } else {
        match class {
            Some(c) if is_ident(&t.method) => Pick::Method(c.to_owned(), t.method.clone()),
            Some(c) => Pick::Class(c.to_owned()),
            None => Pick::Module,
        }
    };
    Some((module, pick))
}

/// The tag spec running only the tests that failed, raised an error or did
/// not finish in `results`.
///
/// # Errors
/// [`RerunError::NothingFailed`] when nothing failed,
/// [`RerunError::NoModule`] when what failed can't be selected.
pub fn failed_spec(results: &TestResults) -> Result<TagSpec, RerunError> {
    let failed: Vec<&TestResult> = results.tests.iter().filter(|t| needs_rerun(t)).collect();
    if failed.is_empty() {
        return Err(RerunError::NothingFailed);
    }
    let mut picks: BTreeMap<String, BTreeSet<Pick>> = BTreeMap::new();
    for (module, p) in failed.into_iter().filter_map(pick) {
        picks.entry(module).or_default().insert(p);
    }
    if picks.is_empty() {
        return Err(RerunError::NoModule);
    }
    for widen in [Widen::No, Widen::Classes, Widen::Modules] {
        match TagSpec::from_filters(filters(&picks, widen)) {
            Ok(spec) => return Ok(spec),
            Err(SpecError::TooLong) if widen != Widen::Modules => {}
            Err(e) => return Err(e.into()),
        }
    }
    unreachable!("the last widening returns")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Widen {
    No,
    Classes,
    Modules,
}

/// The filters of `picks`, each module's narrowed to what a wider pick of
/// it does not already cover.
fn filters(picks: &BTreeMap<String, BTreeSet<Pick>>, widen: Widen) -> Vec<TagFilter> {
    let mut out = Vec::new();
    for (module, set) in picks {
        if widen == Widen::Modules || set.contains(&Pick::Module) {
            out.push(TagFilter::module(module));
            continue;
        }
        let classes: BTreeSet<&str> = set
            .iter()
            .filter_map(|p| match (p, widen) {
                (Pick::Class(c), _) | (Pick::Method(c, _), Widen::Classes) => Some(c.as_str()),
                _ => None,
            })
            .collect();
        for c in &classes {
            out.push(class_filter(module, c));
        }
        for p in set {
            if let Pick::Method(c, m) = p
                && !classes.contains(c.as_str())
            {
                out.push(TagFilter::method(module, c, m));
            }
        }
    }
    out
}

fn class_filter(module: &str, class: &str) -> TagFilter {
    TagFilter {
        class: Some(class.to_owned()),
        ..TagFilter::module(module)
    }
}

#[cfg(test)]
mod tests;
