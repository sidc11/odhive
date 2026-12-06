//! A test job (task 19.2): what a run tests ([`Scope`] → [`Target`]), where
//! it is recorded ([`RunStore`], one folder per run in
//! `projects/<p>/test-runs/`, the last [`KEEP_RUNS`] kept) and the
//! `odoo-bin` step itself ([`run_odoo_tests`]), bounded by a timeout and
//! stopped by a cancel, which ends its whole process group (or its tool
//! container).
//!
//! The run database is made by the caller from the template
//! ([`super::base_database`] → [`super::run_database`]);
//! [`run_odoo_tests`] only ever passes a run database to `odoo-bin`
//! ([`super::odoo_args`] refuses anything else).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::future::Future;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::rerun::{RerunError, failed_spec};
use super::results::{Counts, ResultParser, TestResults};
use super::{Install, KEEP_RUNS, RUNS_DIR, RunPlan, SpecError, Summary, TagFilter, TagSpec};
use crate::db::{MAX_MODULES, OdooCommand, is_module_name};
use crate::fsutil;
use crate::modules::deps::DependencyGraph;
use crate::proc::RunError;

/// File holding a run's [`RunRecord`], inside its folder.
pub const RECORD_FILE: &str = "run.json";

/// File holding a run's `odoo-bin` output, inside its folder.
pub const LOG_FILE: &str = "odoo.log";

/// File holding a run's per-test [`TestResults`], inside its folder.
pub const RESULTS_FILE: &str = "results.json";

/// Largest `results.json` read back.
const MAX_RESULTS_BYTES: u64 = 64 * 1024 * 1024;

/// Folder of a run's screenshots (failed tours), inside its folder.
pub const SCREENSHOTS_DIR: &str = "screenshots";

/// `--screenshots` of a run whose `odoo-bin` runs in the project's tool
/// container: the run's folder on this machine is not mounted there, so it
/// points into the container's private `/tmp` (removed with it). Container
/// images have no Chrome, so tours are skipped and nothing is written.
pub const CONTAINER_SCREENSHOTS: &str = "/tmp/odhive-screenshots";

/// Largest `odoo.log` written for one run; later lines are dropped (the
/// summary is still read from them).
pub const MAX_LOG_BYTES: u64 = 64 * 1024 * 1024;

/// Largest `run.json` read back.
const MAX_RECORD_BYTES: u64 = 1024 * 1024;

/// Default time one run may take.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Output lines kept for a run that did not finish.
const TAIL_LINES: usize = 40;

/// Digits of the time part of a run id (milliseconds; fixed width, so ids
/// sort by time).
const ID_TIME_DIGITS: usize = 13;

/// Hex characters of the random part of a run id.
const ID_RANDOM_HEX: usize = 8;

/// What a run tests, as asked by the UI, the CLI or a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Scope {
    /// Every standard test of one module.
    Module {
        /// Module name.
        module: String,
    },
    /// Every standard test of several modules.
    Modules {
        /// Module names.
        modules: Vec<String>,
    },
    /// A tag spec (`/module`, `:TestClass`, `.test_method`, `-at_install`,
    /// …); the modules it names are the ones installed.
    Tags {
        /// The spec, checked by [`TagSpec::parse`].
        spec: String,
    },
    /// The tests that failed, raised an error or did not finish in an
    /// earlier run of the project ([`super::rerun::failed_spec`]).
    Failed {
        /// That run's id; `None` for the newest run that has results. The
        /// run record keeps the id it was resolved to.
        #[serde(default)]
        run: Option<String>,
    },
    /// Every standard test of the modules changed on the feature checked
    /// out now, since it left its base branch (committed, uncommitted and
    /// untracked files; [`crate::feature::switch::changed_on_feature`]).
    Changed {
        /// The feature; `None` for the current one. The run record keeps
        /// the feature it was resolved to.
        #[serde(default)]
        feature: Option<String>,
    },
}

/// A scope was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ScopeError {
    /// The tag spec is invalid.
    #[error(transparent)]
    Spec(#[from] SpecError),
    /// No module to test.
    #[error("no module to test: name one (a tag spec needs at least one /module)")]
    NoModule,
    /// More than [`MAX_MODULES`] modules.
    #[error("at most {MAX_MODULES} modules in one test run")]
    TooMany,
    /// Not a module name.
    #[error("{0:?} is not a module name")]
    NotModuleName(String),
    /// Not a module of the project's addons path.
    #[error("{0:?} is not a module of this project's addons path")]
    UnknownModule(String),
    /// A [`Scope::Failed`] needs the earlier run's results
    /// ([`Scope::resolve_with`]).
    #[error("re-running failed tests needs the earlier run's results")]
    NeedsRun,
    /// A [`Scope::Changed`] needs the feature's changes
    /// ([`Scope::resolve_changed`]).
    #[error("testing the changed modules needs the feature's changes")]
    NeedsChanges,
    /// No module of the project's addons path changed on the feature.
    #[error("no module changed on feature {0:?} since it left its base branch")]
    NothingChanged(String),
    /// A tested module or one of its dependencies can't be installed.
    #[error(
        "{module:?} can't be installed: {dependency:?} is missing, unreadable or not installable"
    )]
    Unusable {
        /// The tested module.
        module: String,
        /// The module that can't be loaded (may be `module` itself).
        dependency: String,
    },
}

/// What a run installs and which tests it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// Modules installed with their tests on the run database, sorted.
    pub modules: Vec<String>,
    /// Their dependencies, direct or not, without the tested modules, sorted:
    /// what the template database holds.
    pub dependencies: Vec<String>,
    /// The `--test-tags` value.
    pub spec: TagSpec,
}

impl Scope {
    /// The modules and tests of this scope for a project whose module index
    /// gives `graph`. Every module must be in the index and installable,
    /// with all its dependencies.
    ///
    /// # Errors
    /// [`ScopeError`].
    pub fn resolve(&self, graph: &DependencyGraph) -> Result<Target, ScopeError> {
        let (names, spec): (Vec<String>, Option<TagSpec>) = match self {
            Self::Module { module } => (vec![module.clone()], None),
            Self::Modules { modules } => (modules.clone(), None),
            Self::Failed { .. } => return Err(ScopeError::NeedsRun),
            Self::Changed { .. } => return Err(ScopeError::NeedsChanges),
            Self::Tags { spec } => {
                let spec = TagSpec::parse(spec)?;
                let names = spec
                    .filters()
                    .iter()
                    .filter(|f| !f.exclude)
                    .filter_map(|f| f.module.clone())
                    .collect();
                (names, Some(spec))
            }
        };
        let mut modules = BTreeSet::new();
        for name in names {
            if !is_module_name(&name) {
                return Err(ScopeError::NotModuleName(name));
            }
            modules.insert(name);
        }
        if modules.is_empty() {
            return Err(ScopeError::NoModule);
        }
        if modules.len() > MAX_MODULES {
            return Err(ScopeError::TooMany);
        }
        let mut dependencies = BTreeSet::new();
        for m in &modules {
            if !graph.contains(m) {
                return Err(ScopeError::UnknownModule(m.clone()));
            }
            let unusable = |dependency: &str| ScopeError::Unusable {
                module: m.clone(),
                dependency: dependency.to_owned(),
            };
            if graph.problem(m).is_some() {
                return Err(unusable(m));
            }
            if let Some(dep) = graph.problems(m).into_keys().next() {
                return Err(unusable(&dep));
            }
            collect_dependencies(graph, m, &mut dependencies);
        }
        for m in &modules {
            dependencies.remove(m);
        }
        let spec = match spec {
            Some(spec) => spec,
            None => TagSpec::from_filters(modules.iter().map(|m| TagFilter::module(m)).collect())?,
        };
        Ok(Target {
            modules: modules.into_iter().collect(),
            dependencies: dependencies.into_iter().collect(),
            spec,
        })
    }
}

impl Scope {
    /// A [`Scope::Changed`] for `feature`, whose changed modules are
    /// `modules`: the ones still in the module index (a module removed on
    /// the feature has no tests left) are tested like [`Scope::Modules`].
    /// Gives the scope to record, with the feature filled in.
    ///
    /// # Errors
    /// [`ScopeError::NothingChanged`] when no changed module is in the
    /// index, else as [`Scope::resolve`].
    pub fn resolve_changed(
        graph: &DependencyGraph,
        feature: &str,
        modules: &BTreeSet<String>,
    ) -> Result<(Self, Target), ScopeError> {
        let present: Vec<String> = modules
            .iter()
            .filter(|m| graph.contains(m))
            .cloned()
            .collect();
        if present.is_empty() {
            return Err(ScopeError::NothingChanged(feature.to_owned()));
        }
        let target = Self::Modules { modules: present }.resolve(graph)?;
        Ok((
            Self::Changed {
                feature: Some(feature.to_owned()),
            },
            target,
        ))
    }
}

/// A scope could not be resolved against the project's runs.
#[derive(Debug, Error)]
pub enum ResolveError {
    /// The scope itself was refused.
    #[error(transparent)]
    Scope(#[from] ScopeError),
    /// The earlier run or its results could not be read.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// No earlier run has results to re-run.
    #[error("no earlier test run with results: run the tests once first")]
    NoRun,
    /// The earlier run has nothing that can be re-run.
    #[error("test run {run}: {error}")]
    Rerun {
        /// The run.
        run: String,
        /// Why.
        #[source]
        error: RerunError,
    },
}

impl Scope {
    /// Like [`Scope::resolve`], and a [`Scope::Failed`] becomes the failed
    /// tests of that run in `store` (or of the newest run with results).
    /// Gives the scope to record, with the run id filled in.
    ///
    /// # Errors
    /// [`ResolveError`].
    pub fn resolve_with(
        &self,
        graph: &DependencyGraph,
        store: &RunStore,
    ) -> Result<(Self, Target), ResolveError> {
        let Self::Failed { run } = self else {
            return Ok((self.clone(), self.resolve(graph)?));
        };
        let (run, results) = match run {
            Some(id) => (id.clone(), store.results(id)?),
            None => newest_results(store)?.ok_or(ResolveError::NoRun)?,
        };
        let spec = failed_spec(&results).map_err(|error| ResolveError::Rerun {
            run: run.clone(),
            error,
        })?;
        let target = Self::Tags {
            spec: spec.to_string(),
        }
        .resolve(graph)?;
        Ok((Self::Failed { run: Some(run) }, target))
    }
}

/// The newest finished run of `store` that has results, with them.
fn newest_results(store: &RunStore) -> Result<Option<(String, TestResults)>, StoreError> {
    for id in store.ids()? {
        if store.get(&id).is_ok_and(|r| r.status == RunStatus::Running) {
            continue;
        }
        match store.results(&id) {
            Ok(results) => return Ok(Some((id, results))),
            // Runs that ended before their tests ran have none.
            Err(StoreError::NotFound(_) | StoreError::Record { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Adds every dependency of `name`, direct or not, to `out`.
fn collect_dependencies(graph: &DependencyGraph, name: &str, out: &mut BTreeSet<String>) {
    let mut todo = vec![name.to_owned()];
    while let Some(n) = todo.pop() {
        for d in graph.depends(&n).into_iter().flatten() {
            if out.insert(d.clone()) {
                todo.push(d.clone());
            }
        }
    }
}

/// How a run ended (or that it is still going).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Started and not recorded as ended. A run found in this state after
    /// OdHive restarted was interrupted.
    Running,
    /// Every test passed.
    Passed,
    /// Some tests failed or raised an error.
    Failed,
    /// The run could not run or did not finish (no summary from Odoo).
    Error,
    /// Stopped after its timeout.
    TimedOut,
    /// Stopped on request.
    Cancelled,
}

/// What OdHive keeps about one run (`run.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RunRecord {
    /// Run id ([`new_run_id`]), also its folder name.
    pub id: String,
    /// What was asked.
    pub scope: Scope,
    /// Modules installed with their tests.
    pub modules: Vec<String>,
    /// The `--test-tags` value.
    pub spec: String,
    /// The run database.
    pub database: String,
    /// Start, milliseconds since the Unix epoch.
    pub started_at: u64,
    /// End, milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    /// How it ended.
    pub status: RunStatus,
    /// Odoo's summary line, when it printed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<Summary>,
    /// Counts of the per-test results read from the log
    /// ([`RESULTS_FILE`]), once `odoo-bin` ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<Counts>,
    /// `odoo-bin`'s exit code, when it exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Why the run did not finish, for the statuses that say so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Whether Chrome was found (browser tests skipped otherwise).
    pub chrome: bool,
    /// Whether `odoo.log` was cut at [`MAX_LOG_BYTES`].
    #[serde(default)]
    pub log_truncated: bool,
    /// A watch mode run (after a Smart Reload): it ran on the module's kept
    /// watch database ([`super::watch_database`]), not on a fresh copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watch: bool,
}

impl RunRecord {
    /// A new run of `target` on `database`, started now.
    #[must_use]
    pub fn start(
        id: String,
        scope: Scope,
        target: &Target,
        database: String,
        chrome: bool,
    ) -> Self {
        Self {
            id,
            scope,
            modules: target.modules.clone(),
            spec: target.spec.to_string(),
            database,
            started_at: now_ms(),
            finished_at: None,
            status: RunStatus::Running,
            summary: None,
            counts: None,
            exit_code: None,
            message: None,
            chrome,
            log_truncated: false,
            watch: false,
        }
    }

    /// Marks a run left [`RunStatus::Running`] by an OdHive that stopped
    /// during it as [`RunStatus::Error`], with why. Other runs are kept as
    /// they are. Whether it changed.
    pub fn mark_interrupted(&mut self) -> bool {
        if self.status != RunStatus::Running {
            return false;
        }
        self.status = RunStatus::Error;
        self.message = Some(INTERRUPTED.to_owned());
        true
    }
}

/// Why a run found running after OdHive restarted did not finish.
pub const INTERRUPTED: &str = "interrupted: OdHive stopped during this run (its test database is dropped before the next run)";

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A new run id: the time in milliseconds (13 digits) and 8 random hex
/// characters, e.g. `1764930000000-3fa2c91b`. Ids sort by start time.
///
/// # Errors
/// When the system random source fails.
pub fn new_run_id() -> Result<String, StoreError> {
    let mut rnd = [0u8; ID_RANDOM_HEX / 2];
    getrandom::fill(&mut rnd).map_err(|e| StoreError::Random(e.to_string()))?;
    Ok(format_run_id(now_ms(), rnd))
}

fn format_run_id(ms: u64, rnd: [u8; ID_RANDOM_HEX / 2]) -> String {
    use std::fmt::Write as _;
    let mut id = format!("{ms:0ID_TIME_DIGITS$}-");
    for b in rnd {
        let _ = write!(id, "{b:02x}");
    }
    id
}

/// Whether `id` has the shape of a run id (and is so a safe folder name).
#[must_use]
pub fn is_run_id(id: &str) -> bool {
    id.split_once('-').is_some_and(|(time, rnd)| {
        time.len() == ID_TIME_DIGITS
            && time.bytes().all(|b| b.is_ascii_digit())
            && rnd.len() == ID_RANDOM_HEX
            && rnd.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// A run store failed.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Reading or writing a file failed.
    #[error("{action} {path}: {source}")]
    Io {
        /// What was done.
        action: &'static str,
        /// The path.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// A record could not be written or read back.
    #[error("test run record {path}: {message}")]
    Record {
        /// The file.
        path: PathBuf,
        /// Why.
        message: String,
    },
    /// Not a run id.
    #[error("{0:?} is not a test run id")]
    BadId(String),
    /// No run with this id.
    #[error("no test run {0:?}")]
    NotFound(String),
    /// The system random source failed.
    #[error("system random source: {0}")]
    Random(String),
}

fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> StoreError {
    let path = path.to_path_buf();
    move |source| StoreError::Io {
        action,
        path,
        source,
    }
}

/// A project's test runs: `<project dir>/test-runs/<run id>/` with
/// [`RECORD_FILE`], [`LOG_FILE`] and [`SCREENSHOTS_DIR`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunStore {
    dir: PathBuf,
}

impl RunStore {
    /// The store of the project in `project_dir`.
    #[must_use]
    pub fn new(project_dir: &Path) -> Self {
        Self {
            dir: project_dir.join(RUNS_DIR),
        }
    }

    /// The folder of run `id` (not checked).
    #[must_use]
    pub fn run_dir(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    /// Makes the folder of `record` (private, with its screenshots folder),
    /// writes the record, then removes the oldest runs beyond
    /// [`KEEP_RUNS`] (never a running one).
    ///
    /// # Errors
    /// [`StoreError`].
    pub fn create(&self, record: &RunRecord) -> Result<PathBuf, StoreError> {
        if !is_run_id(&record.id) {
            return Err(StoreError::BadId(record.id.clone()));
        }
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
            .recursive(true)
            .create(&self.dir)
            .map_err(io_err("cannot create", &self.dir))?;
        let dir = self.run_dir(&record.id);
        builder.recursive(false);
        builder
            .create(&dir)
            .map_err(io_err("cannot create", &dir))?;
        let shots = dir.join(SCREENSHOTS_DIR);
        builder
            .create(&shots)
            .map_err(io_err("cannot create", &shots))?;
        self.save(record)?;
        self.prune(KEEP_RUNS)?;
        Ok(dir)
    }

    /// Writes `record` over the one in its folder.
    ///
    /// # Errors
    /// [`StoreError`].
    pub fn save(&self, record: &RunRecord) -> Result<(), StoreError> {
        if !is_run_id(&record.id) {
            return Err(StoreError::BadId(record.id.clone()));
        }
        let path = self.run_dir(&record.id).join(RECORD_FILE);
        let text = serde_json::to_vec_pretty(record).map_err(|e| StoreError::Record {
            path: path.clone(),
            message: e.to_string(),
        })?;
        fsutil::write_private_atomic(&path, &text).map_err(|e| StoreError::Io {
            action: "cannot write",
            path: e.path,
            source: e.source,
        })
    }

    /// The record of run `id`.
    ///
    /// # Errors
    /// [`StoreError::BadId`], [`StoreError::NotFound`] or a read error.
    pub fn get(&self, id: &str) -> Result<RunRecord, StoreError> {
        if !is_run_id(id) {
            return Err(StoreError::BadId(id.to_owned()));
        }
        let path = self.run_dir(id).join(RECORD_FILE);
        let text = fsutil::read_private(&path, MAX_RECORD_BYTES)
            .map_err(|e| StoreError::Io {
                action: "cannot read",
                path: e.path,
                source: e.source,
            })?
            .ok_or_else(|| StoreError::NotFound(id.to_owned()))?;
        let record: RunRecord = serde_json::from_str(&text).map_err(|e| StoreError::Record {
            path: path.clone(),
            message: e.to_string(),
        })?;
        if record.id != id {
            return Err(StoreError::Record {
                path,
                message: format!("holds run {:?}", record.id),
            });
        }
        Ok(record)
    }

    /// Writes the per-test results of run `id`.
    ///
    /// # Errors
    /// [`StoreError`].
    pub fn save_results(&self, id: &str, results: &TestResults) -> Result<(), StoreError> {
        if !is_run_id(id) {
            return Err(StoreError::BadId(id.to_owned()));
        }
        let path = self.run_dir(id).join(RESULTS_FILE);
        let text = serde_json::to_vec(results).map_err(|e| StoreError::Record {
            path: path.clone(),
            message: e.to_string(),
        })?;
        fsutil::write_private_atomic(&path, &text).map_err(|e| StoreError::Io {
            action: "cannot write",
            path: e.path,
            source: e.source,
        })
    }

    /// The per-test results of run `id`.
    ///
    /// # Errors
    /// [`StoreError::BadId`], [`StoreError::NotFound`] (no such run, or
    /// its tests did not run yet) or a read error.
    pub fn results(&self, id: &str) -> Result<TestResults, StoreError> {
        if !is_run_id(id) {
            return Err(StoreError::BadId(id.to_owned()));
        }
        let path = self.run_dir(id).join(RESULTS_FILE);
        let text = fsutil::read_private(&path, MAX_RESULTS_BYTES)
            .map_err(|e| StoreError::Io {
                action: "cannot read",
                path: e.path,
                source: e.source,
            })?
            .ok_or_else(|| StoreError::NotFound(id.to_owned()))?;
        serde_json::from_str(&text).map_err(|e| StoreError::Record {
            path,
            message: e.to_string(),
        })
    }

    /// Opens the `odoo.log` of run `id` (a plain file, never through a
    /// link) and gives its size.
    ///
    /// # Errors
    /// [`StoreError::BadId`], [`StoreError::NotFound`] (no such run or no
    /// log yet) or an I/O error.
    pub fn open_log(&self, id: &str) -> Result<(File, u64), StoreError> {
        if !is_run_id(id) {
            return Err(StoreError::BadId(id.to_owned()));
        }
        let dir = self.run_dir(id);
        let path = dir.join(LOG_FILE);
        for p in [&dir, &path] {
            match fs::symlink_metadata(p) {
                Ok(m) if !m.file_type().is_symlink() => {}
                Ok(_) => return Err(StoreError::NotFound(id.to_owned())),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Err(StoreError::NotFound(id.to_owned()));
                }
                Err(e) => return Err(io_err("cannot read", p)(e)),
            }
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
            .open(&path)
            .map_err(io_err("cannot open", &path))?;
        let meta = file.metadata().map_err(io_err("cannot read", &path))?;
        if !meta.is_file() {
            return Err(StoreError::NotFound(id.to_owned()));
        }
        Ok((file, meta.len()))
    }

    /// Ids of the runs in the store, newest first. Folders that are not
    /// run ids, and links, are left out.
    ///
    /// # Errors
    /// When the store folder cannot be read (a missing one is empty).
    pub fn ids(&self) -> Result<Vec<String>, StoreError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_err("cannot read", &self.dir)(e)),
        };
        let mut ids: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| is_run_id(n))
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        Ok(ids)
    }

    /// The runs in the store, newest first; records that can't be read
    /// are left out.
    ///
    /// # Errors
    /// When the store folder cannot be read.
    pub fn list(&self) -> Result<Vec<RunRecord>, StoreError> {
        Ok(self
            .ids()?
            .into_iter()
            .filter_map(|id| self.get(&id).ok())
            .collect())
    }

    /// Removes the oldest runs beyond the newest `keep`, except running
    /// ones. How many were removed.
    ///
    /// # Errors
    /// When the store folder cannot be read or a folder not removed.
    pub fn prune(&self, keep: usize) -> Result<usize, StoreError> {
        let mut removed = 0;
        for id in self.ids()?.into_iter().skip(keep) {
            if self.get(&id).is_ok_and(|r| r.status == RunStatus::Running) {
                continue;
            }
            let dir = self.run_dir(&id);
            // `ids` lists real folders only; remove_dir_all never follows
            // links inside.
            fs::remove_dir_all(&dir).map_err(io_err("cannot remove", &dir))?;
            removed += 1;
        }
        Ok(removed)
    }
}

/// Progress of [`run_odoo_tests`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TestEvent {
    /// A step of [`super::run_test_job`] started.
    Step {
        /// The step.
        step: super::TestStep,
    },
    /// A line of `odoo-bin` output.
    Output {
        /// The line.
        line: String,
    },
    /// Odoo printed its summary.
    Summary {
        /// The counts.
        summary: Summary,
    },
}

/// The log of one run, cut at [`MAX_LOG_BYTES`].
struct RunLog {
    file: Option<File>,
    written: u64,
    truncated: bool,
}

impl RunLog {
    fn create(path: &Path) -> Result<Self, StoreError> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            // `create_new` (O_EXCL) never follows a link.
            .mode(0o600)
            .open(path)
            .map_err(io_err("cannot create", path))?;
        Ok(Self {
            file: Some(file),
            written: 0,
            truncated: false,
        })
    }

    fn line(&mut self, line: &str) {
        let Some(file) = &mut self.file else {
            return;
        };
        let len = line.len() as u64 + 1;
        if self.written + len > MAX_LOG_BYTES {
            self.truncated = true;
            self.file = None;
            return;
        }
        if writeln!(file, "{line}").is_err() {
            // A full disk stops the log, not the run.
            self.truncated = true;
            self.file = None;
            return;
        }
        self.written += len;
    }
}

/// Runs the tests of `record` (made by [`RunRecord::start`] and
/// [`RunStore::create`]) with `odoo`: `odoo-bin -c <conf>` and
/// [`super::odoo_args`] on the record's run database, which must already
/// exist. The output goes to the run's [`LOG_FILE`] and `on_event`.
///
/// The run stops after `timeout`, or when `cancel` completes; either ends
/// `odoo-bin`'s whole process group (its tool container for a container
/// project). The record is updated and saved with how the run ended, and
/// returned.
///
/// # Errors
/// [`StoreError`] when the log or the record cannot be written; how the
/// run itself went is in the record.
#[allow(clippy::too_many_arguments)]
pub async fn run_odoo_tests(
    odoo: &OdooCommand,
    store: &RunStore,
    mut record: RunRecord,
    install: Install,
    http_port: u16,
    timeout: Duration,
    cancel: impl Future<Output = ()>,
    mut on_event: impl FnMut(TestEvent),
) -> Result<RunRecord, StoreError> {
    let dir = store.run_dir(&record.id);
    let mut log = RunLog::create(&dir.join(LOG_FILE))?;
    let finish = |record: &mut RunRecord, status, message: Option<String>| {
        record.status = status;
        record.message = message;
        record.finished_at = Some(now_ms());
    };

    let spec = match TagSpec::parse(&record.spec) {
        Ok(spec) => spec,
        Err(e) => {
            finish(&mut record, RunStatus::Error, Some(e.to_string()));
            store.save(&record)?;
            return Ok(record);
        }
    };
    // A container's own limit must not end the run before `timeout` does.
    let odoo = odoo.outlasting(timeout);
    let odoo = odoo.as_ref();
    let screenshots = if odoo.in_a_container() {
        PathBuf::from(CONTAINER_SCREENSHOTS)
    } else {
        dir.join(SCREENSHOTS_DIR)
    };
    let plan = RunPlan {
        database: &record.database,
        modules: &record.modules,
        install,
        spec: &spec,
        http_port,
        screenshots: &screenshots,
    };
    let args = super::odoo_args(&plan)
        .map_err(|e| e.to_string())
        .and_then(|args| {
            let mut out = vec!["-c".to_owned(), odoo.conf.display().to_string()];
            for a in args {
                out.push(
                    a.into_string()
                        .map_err(|_| "the run folder's path is not valid UTF-8".to_owned())?,
                );
            }
            Ok(out)
        });
    let args = match args {
        Ok(a) => a,
        Err(message) => {
            finish(&mut record, RunStatus::Error, Some(message));
            store.save(&record)?;
            return Ok(record);
        }
    };

    let mut summary = None;
    let mut results = ResultParser::new();
    let outcome = {
        let run = odoo.run(&args, &[], None, TAIL_LINES, |line| {
            if let Some(s) = super::parse_summary(&line) {
                summary = Some(s);
                on_event(TestEvent::Summary { summary: s });
            }
            results.push(&line);
            log.line(&line);
            on_event(TestEvent::Output { line });
        });
        // Dropping `run` (timeout, cancel) kills the process group.
        tokio::select! {
            done = tokio::time::timeout(timeout, run) => Some(done),
            () = cancel => None,
        }
    };
    record.summary = summary;
    record.log_truncated = log.truncated;
    drop(log);
    // Results of the tests that ran, also when the run was stopped.
    let results = results.finish();
    record.counts = Some(results.counts);
    store.save_results(&record.id, &results)?;
    match outcome {
        None => finish(
            &mut record,
            RunStatus::Cancelled,
            Some("cancelled".to_owned()),
        ),
        Some(Err(_)) => finish(
            &mut record,
            RunStatus::TimedOut,
            Some(format!("stopped after {} s", timeout.as_secs())),
        ),
        Some(Ok(Err(e))) => {
            let message = match e {
                RunError::Spawn(e) => format!("could not run {}: {e}", odoo.python.display()),
                RunError::Io(e) => e.to_string(),
            };
            finish(&mut record, RunStatus::Error, Some(message));
        }
        Some(Ok(Ok(done))) => {
            record.exit_code = done.status.code();
            let (status, message) = ended(summary, done.status.success(), &done.tail);
            finish(&mut record, status, message);
        }
    }
    store.save(&record)?;
    Ok(record)
}

/// The status of a run whose `odoo-bin` exited.
fn ended(summary: Option<Summary>, success: bool, tail: &str) -> (RunStatus, Option<String>) {
    match summary {
        Some(s) if s.failed > 0 || s.errors > 0 => (RunStatus::Failed, None),
        Some(_) if success => (RunStatus::Passed, None),
        Some(_) => (
            RunStatus::Error,
            Some(format!(
                "odoo-bin failed after the tests. Last output:\n{tail}"
            )),
        ),
        None => (
            RunStatus::Error,
            Some(format!(
                "odoo-bin ended without Odoo's test summary (it crashed or a module failed to install). Last output:\n{tail}"
            )),
        ),
    }
}

#[cfg(test)]
mod tests;
