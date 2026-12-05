//! Test runner (M19): running a project's Odoo tests on a throwaway database.
//!
//! This module holds the decisions of task 19.1 as code, so later tasks build
//! on one place:
//!
//! - **How tests run:** `odoo-bin` with an argument vector ([`odoo_args`]):
//!   `-d <test db>`, `-i <modules>` (or `-u` when the run database already
//!   has them), `--test-enable`, `--test-tags=<spec>` as one argument, so a
//!   spec can never become an option of its own, `--stop-after-init`,
//!   `--with-demo` (Odoo's own test runs load demo data, and many tests
//!   expect it), `--workers=0`, `--max-cron-threads=0`, a free
//!   `--http-port` on `127.0.0.1` only (tests log in as admin / admin) for
//!   `HttpCase`, and `--screenshots` inside the run's
//!   folder (the tool container's `/tmp` for a container project). Log level stays `info`: Odoo logs each test, each `FAIL:` /
//!   `ERROR:` block and the summary there.
//! - **Result source:** Odoo's log. Odoo 19 and 20 write no machine-readable
//!   test report (`--test-file` only runs a file); a result-reporter addon
//!   would put OdHive code inside Odoo, on every Odoo version, and was
//!   rejected. The summary line Odoo prints at the end
//!   (`N failed, M error(s) of T tests when loading database '<db>'`,
//!   [`parse_summary`]) is the count the per-test results must match; a run
//!   without one did not finish (crash or timeout).
//! - **Test database:** never one of the developer's. Each run gets a fresh
//!   copy ([`run_database`]) of a template database ([`base_database`]) that
//!   holds the tested modules' dependencies installed once, with demo data.
//!   The copy is made with `createdb --template` like snapshots, then the
//!   tested modules are installed on it with their tests. The template is
//!   keyed by a hash of the project, the Odoo version and the sorted
//!   dependency set, so a new dependency builds a new one; **Fresh base**
//!   rebuilds it on request. Run copies are dropped when the run ends.
//!   [`is_test_database`] tells the two kinds apart from every other name;
//!   anything that drops a test database checks it first.
//! - **Tour / `HttpCase` tests:** they need Chrome or Chromium. OdHive looks
//!   for it on `PATH` before the run ([`find_chrome`]) and says when it is
//!   missing; Odoo then skips browser tests itself, and they are reported
//!   as skipped with that reason. Container projects have no Chrome in the
//!   image, so their browser tests are always skipped.
//! - **Odoo in a container** (M18): the same run, with `odoo-bin` in the
//!   project's tool container ([`crate::db::OdooCommand::in_container`]): `-c` is the
//!   container's `odoo.conf`, the test databases live on the project's
//!   PostgreSQL as for any project, the filestore in the mounted data
//!   folder. The tool container is removed when the run ends, times out or
//!   is cancelled, and its own limit is raised to the run's timeout
//!   ([`crate::db::OdooCommand::outlasting`]).
//! - **Watch mode** (opt-in): after a Smart Reload, a module's tests run
//!   on a test database of its own that is kept and updated (`-u`) on each
//!   run ([`watch_database`], [`run_watch_job`]).
//! - **Runs:** stored in `projects/<p>/test-runs/` ([`RUNS_DIR`]), the last
//!   [`KEEP_RUNS`] kept.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::names;
use crate::python::find_executable;

mod databases;
mod job;
pub mod report;
pub mod rerun;
pub mod results;
mod watch;

pub use databases::{
    BaseState, TestDatabases, TestDbError, TestJob, TestStep, chrome_available, free_http_port,
    run_test_job,
};

pub use job::{
    DEFAULT_TIMEOUT, INTERRUPTED, LOG_FILE, MAX_LOG_BYTES, RECORD_FILE, RESULTS_FILE, ResolveError,
    RunRecord, RunStatus, RunStore, SCREENSHOTS_DIR, Scope, ScopeError, StoreError, Target,
    TestEvent, is_run_id, new_run_id, run_odoo_tests,
};

pub use rerun::{RerunError, failed_spec};

pub use watch::{
    MAX_WATCH_DATABASES, WATCH_FILE, WatchDatabase, WatchState, WatchStore, drop_watch_databases,
    run_watch_job, watch_database,
};

pub use results::{
    Counts, Failure, FailureKind, ResultParser, TestResult, TestResults, TestStatus, parse_results,
};

/// Folder of a project's test runs, inside the project folder.
pub const RUNS_DIR: &str = "test-runs";

/// Runs kept per project; older ones are removed.
pub const KEEP_RUNS: usize = 20;

/// Longest tag spec accepted.
pub const MAX_SPEC_LEN: usize = 4096;

/// Most comma-separated filters in one tag spec.
pub const MAX_SPEC_FILTERS: usize = 256;

/// Longest tag, module, class or method name inside a filter.
const MAX_PART_LEN: usize = 128;

/// Prefix of a run database.
const RUN_PREFIX: &str = "odhive_test_";

/// Prefix of a template (base) database.
const BASE_PREFIX: &str = "odhive_tbase_";

/// Hex characters of the hash in a test database name.
const HASH_HEX: usize = 16;

/// Chrome and Chromium names Odoo itself looks for, in its order.
pub const CHROME_NAMES: [&str; 4] = [
    "google-chrome",
    "chromium",
    "chromium-browser",
    "google-chrome-stable",
];

/// A tag spec was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SpecError {
    /// Empty spec.
    #[error("the test tags are empty")]
    Empty,
    /// Longer than [`MAX_SPEC_LEN`] or more than [`MAX_SPEC_FILTERS`] filters.
    #[error("the test tags are too long")]
    TooLong,
    /// One filter does not follow `[-][tag][/module][:class][.method]`.
    #[error(
        "invalid test filter {0:?}: use [-][tag][/module][:Class][.method] with letters, digits and '_'"
    )]
    Filter(String),
}

/// One filter of a tag spec: `[+|-][tag][/module][:class][.method]`.
///
/// Odoo also accepts `[params]` and folder paths in the module part; OdHive
/// accepts neither (nothing it builds needs them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagFilter {
    /// Excludes matching tests (`-`).
    pub exclude: bool,
    /// Tag (`*` for any); `None` means Odoo's default.
    pub tag: Option<String>,
    /// Module name.
    pub module: Option<String>,
    /// Test class name.
    pub class: Option<String>,
    /// Test method name.
    pub method: Option<String>,
}

impl TagFilter {
    /// The filter selecting one test method of a module.
    #[must_use]
    pub fn method(module: &str, class: &str, method: &str) -> Self {
        Self {
            exclude: false,
            tag: None,
            module: Some(module.to_owned()),
            class: Some(class.to_owned()),
            method: Some(method.to_owned()),
        }
    }

    /// The filter selecting every standard test of a module.
    #[must_use]
    pub fn module(module: &str) -> Self {
        Self {
            exclude: false,
            tag: None,
            module: Some(module.to_owned()),
            class: None,
            method: None,
        }
    }

    fn parse(text: &str) -> Result<Self, SpecError> {
        let bad = || SpecError::Filter(text.to_owned());
        let (exclude, rest) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        // Split off `.method`, then `:class`, then `/module`; what is left is
        // the tag.
        let (rest, method) = split_part(rest, '.');
        let (rest, class) = split_part(rest, ':');
        let (tag, module) = split_part(rest, '/');
        let tag = (!tag.is_empty()).then_some(tag);
        if tag.is_some_and(|t| t != "*" && !is_ident(t))
            || [module, class, method]
                .into_iter()
                .flatten()
                .any(|p| !is_ident(p))
            || (tag.is_none() && module.is_none() && class.is_none() && method.is_none())
        {
            return Err(bad());
        }
        Ok(Self {
            exclude,
            tag: tag.map(str::to_owned),
            module: module.map(str::to_owned),
            class: class.map(str::to_owned),
            method: method.map(str::to_owned),
        })
    }

    fn write(&self, out: &mut String) {
        if self.exclude {
            out.push('-');
        }
        if let Some(t) = &self.tag {
            out.push_str(t);
        }
        for (sep, part) in [('/', &self.module), (':', &self.class), ('.', &self.method)] {
            if let Some(p) = part {
                out.push(sep);
                out.push_str(p);
            }
        }
    }
}

/// `text` split at the last `sep`: (before, after). `None` when `sep` is
/// absent.
fn split_part(text: &str, sep: char) -> (&str, Option<&str>) {
    match text.rsplit_once(sep) {
        Some((head, tail)) => (head, Some(tail)),
        None => (text, None),
    }
}

/// A non-empty `[A-Za-z0-9_]` name of at most [`MAX_PART_LEN`] bytes.
fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_PART_LEN
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A validated `--test-tags` value: comma-separated [`TagFilter`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagSpec(Vec<TagFilter>);

impl TagSpec {
    /// Parses and validates a spec typed by a user or a tool.
    ///
    /// # Errors
    /// [`SpecError`] for an empty or too long spec, or a filter outside the
    /// accepted grammar (anything that could read as another option, a
    /// path, a parameter list or whitespace).
    pub fn parse(text: &str) -> Result<Self, SpecError> {
        if text.len() > MAX_SPEC_LEN {
            return Err(SpecError::TooLong);
        }
        let filters = text
            .split(',')
            .filter(|f| !f.is_empty())
            .map(TagFilter::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Self::from_filters(filters)
    }

    /// A spec from filters built by OdHive (re-run failed, module scope).
    ///
    /// # Errors
    /// [`SpecError::Empty`] or [`SpecError::TooLong`].
    pub fn from_filters(filters: Vec<TagFilter>) -> Result<Self, SpecError> {
        if filters.is_empty() {
            return Err(SpecError::Empty);
        }
        if filters.len() > MAX_SPEC_FILTERS {
            return Err(SpecError::TooLong);
        }
        let spec = Self(filters);
        if spec.to_string().len() > MAX_SPEC_LEN {
            return Err(SpecError::TooLong);
        }
        Ok(spec)
    }

    /// The filters.
    #[must_use]
    pub fn filters(&self) -> &[TagFilter] {
        &self.0
    }
}

impl std::fmt::Display for TagSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = String::new();
        for (i, filter) in self.0.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            filter.write(&mut out);
        }
        f.write_str(&out)
    }
}

/// Whether the run installs the tested modules or updates them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Install {
    /// `-i`: the modules are not on the run database yet (a fresh copy).
    Install,
    /// `-u`: they are (watch mode re-running on its own database).
    Update,
}

/// What one test run passes to `odoo-bin`.
#[derive(Debug, Clone)]
pub struct RunPlan<'a> {
    /// The run database ([`run_database`]).
    pub database: &'a str,
    /// Modules installed or updated (validated module names).
    pub modules: &'a [String],
    /// Install or update.
    pub install: Install,
    /// Which tests run.
    pub spec: &'a TagSpec,
    /// Free port for `HttpCase`.
    pub http_port: u16,
    /// Folder for Odoo's screenshots and screencasts of failed tours.
    pub screenshots: &'a Path,
}

/// A run plan was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PlanError {
    /// The database is not a run database (never one of the developer's).
    #[error("{0:?} is not an OdHive test database")]
    NotTestDatabase(String),
    /// No module, or a value that is not a module name.
    #[error("invalid module list {0:?}")]
    Modules(String),
    /// Port 0.
    #[error("no HTTP port for the test run")]
    Port,
}

/// The `odoo-bin` arguments of a test run, after the config (`-c`) the
/// caller puts first.
///
/// # Errors
/// [`PlanError`] when the database is not a run database, the module list
/// is empty or holds a non-module value, or the port is 0.
pub fn odoo_args(plan: &RunPlan<'_>) -> Result<Vec<OsString>, PlanError> {
    if !is_run_database(plan.database) {
        return Err(PlanError::NotTestDatabase(plan.database.to_owned()));
    }
    if plan.modules.is_empty() || !plan.modules.iter().all(|m| crate::db::is_module_name(m)) {
        return Err(PlanError::Modules(plan.modules.join(",")));
    }
    if plan.http_port == 0 {
        return Err(PlanError::Port);
    }
    let flag = match plan.install {
        Install::Install => "-i",
        Install::Update => "-u",
    };
    let mut screenshots = OsString::from("--screenshots=");
    screenshots.push(plan.screenshots.as_os_str());
    Ok(vec![
        "-d".into(),
        plan.database.into(),
        flag.into(),
        plan.modules.join(",").into(),
        "--test-enable".into(),
        format!("--test-tags={}", plan.spec).into(),
        "--stop-after-init".into(),
        "--with-demo".into(),
        "--workers=0".into(),
        "--max-cron-threads=0".into(),
        format!("--http-port={}", plan.http_port).into(),
        // Tests log in as admin / admin: never reachable from elsewhere.
        "--http-interface=127.0.0.1".into(),
        screenshots,
        "--log-level=info".into(),
    ])
}

fn hash_hex(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        // Length first, so ("ab", "c") and ("a", "bc") differ.
        h.update((p.len() as u64).to_be_bytes());
        h.update(p.as_bytes());
    }
    let mut out = String::with_capacity(HASH_HEX);
    for b in &h.finalize()[..HASH_HEX / 2] {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// The template database holding `dependencies` installed for `project` on
/// Odoo `odoo_version`. The dependency order does not matter.
#[must_use]
pub fn base_database(project: &str, odoo_version: &str, dependencies: &[String]) -> String {
    let mut deps: Vec<&str> = dependencies.iter().map(String::as_str).collect();
    deps.sort_unstable();
    deps.dedup();
    let mut parts = vec!["base", project, odoo_version];
    parts.extend(deps);
    format!("{BASE_PREFIX}{}", hash_hex(&parts))
}

/// The database of test run `run_id` of `project`.
#[must_use]
pub fn run_database(project: &str, run_id: &str) -> String {
    format!("{RUN_PREFIX}{}", hash_hex(&["run", project, run_id]))
}

fn has_hash_suffix(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|h| {
        h.len() == HASH_HEX && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// Whether `name` is a run database ([`run_database`]).
#[must_use]
pub fn is_run_database(name: &str) -> bool {
    has_hash_suffix(name, RUN_PREFIX) && names::validate_db_name(name).is_ok()
}

/// Whether `name` is a test database of either kind: the only databases
/// the test runner creates, copies into or drops.
#[must_use]
pub fn is_test_database(name: &str) -> bool {
    is_run_database(name) || has_hash_suffix(name, BASE_PREFIX)
}

/// The first Chrome or Chromium on `path_var` ([`CHROME_NAMES`]).
#[must_use]
pub fn find_chrome(path_var: &OsStr) -> Option<PathBuf> {
    CHROME_NAMES
        .iter()
        .find_map(|n| find_executable(path_var, n))
}

/// Counts from the summary line Odoo prints at the end of a test run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Summary {
    /// Failed tests.
    pub failed: u32,
    /// Tests that raised an error.
    pub errors: u32,
    /// Tests run.
    pub total: u32,
}

/// The counts of a log line holding Odoo's summary,
/// `… N failed, M error(s) of T tests when loading database '<db>'`, or
/// `None` for any other line.
#[must_use]
pub fn parse_summary(line: &str) -> Option<Summary> {
    let start = line.find(" failed, ")?;
    let failed = last_number(&line[..start])?;
    let rest = &line[start + " failed, ".len()..];
    let (errors, rest) = rest.split_once(" error(s) of ")?;
    let errors = errors.parse().ok()?;
    let (total, rest) = rest.split_once(" tests")?;
    let total = total.parse().ok()?;
    rest.starts_with(" when loading database")
        .then_some(Summary {
            failed,
            errors,
            total,
        })
}

/// The number that ends `text` (after the last space).
fn last_number(text: &str) -> Option<u32> {
    let n = text.rsplit(' ').next()?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .then(|| n.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests;
