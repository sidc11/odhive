//! Per-test results of a run (task 19.3), read from Odoo's log.
//!
//! Odoo 19 and 20 (`odoo/tests/result.py`) log, on the logger of the test's
//! Python module (`odoo.addons.<module>.tests.<file>`):
//!
//! - `Starting <Class>.<method> ...` (INFO) when a test starts; Odoo's
//!   test count `T` is the number of these;
//! - `skipped <description> : <reason>` (INFO) when it is skipped (Odoo
//!   skips browser tests with `Chrome executable not found` when Chrome is
//!   missing);
//! - `FAIL: <description>` or `ERROR: <description>` (ERROR) followed by
//!   the traceback in the same record, after an INFO line of 70 `=`. Each
//!   counts once in Odoo's `N failed` / `M error(s)`. A failing subtest is
//!   described `Subtest <Class>.<method> <params>`; an error outside a test
//!   (`setUpClass`, `tearDownClass`, `setUpModule`, `tearDownModule`) is
//!   described `<fixture> (<python path>)` and logged on `odoo.tests.suite`.
//!
//! Odoo logs no per-test time at `info`: a test's time is taken from the
//! timestamps, from its `Starting` line to the next test's, the module's
//! `odoo.tests.stats` line, a module loading line or the summary. It
//! includes the next class's set-up, so it is an estimate.
//!
//! The counts ([`Counts`]) are made the way Odoo makes its summary, so they
//! can be compared with it ([`Counts::matches`]). Odoo 20 counts a failure
//! once per test and message, and Odoo's "soft fail" (retried tours) logs a
//! `FAIL:` it does not count: there the counts may differ from the summary.
//!
//! The log is not trusted: every name, traceback and list is capped, and
//! paths in [`Failure::locations`] are as logged (whoever opens them must
//! check them first).

use serde::{Deserialize, Serialize};

use super::{Summary, parse_summary};
use crate::db::is_module_name;
use crate::logs::parse::{Entry, Location, Parser};

/// Most results kept per run; tests past it are still counted.
pub const MAX_RESULTS: usize = 20_000;

/// Most failures kept per test (subtests can fail many times).
pub const MAX_FAILURES: usize = 32;

/// Longest traceback kept per failure, in bytes.
pub const MAX_TRACEBACK_BYTES: usize = 64 * 1024;

/// Most traceback bytes kept for a whole run; later failures keep their
/// message only.
pub const MAX_TOTAL_TRACEBACK_BYTES: usize = 16 * 1024 * 1024;

/// Most source locations kept per failure.
pub const MAX_FAILURE_LOCATIONS: usize = 64;

/// Longest class, method, subtest or reason kept, in bytes.
pub const MAX_NAME_BYTES: usize = 512;

/// The INFO line Odoo writes before each `FAIL:` / `ERROR:`.
const SEPARATOR: &str = "======================================================================";

/// Odoo's class and module fixtures, whose errors are not tests.
const FIXTURES: [&str; 4] = [
    "setUpClass",
    "tearDownClass",
    "setUpModule",
    "tearDownModule",
];

/// How one test ended.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TestStatus {
    /// Ran without a failure or an error.
    Passed,
    /// Skipped (`reason` says why).
    Skipped,
    /// An assertion failed.
    Failed,
    /// Raised an error.
    Error,
    /// Started, but the run ended before it did (crash, timeout, cancel).
    Unfinished,
}

/// Whether a failure is an assertion or an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// `FAIL:` (an assertion).
    Fail,
    /// `ERROR:` (any other exception).
    Error,
}

/// One `FAIL:` or `ERROR:` block of a test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Failure {
    /// Assertion or error.
    pub kind: FailureKind,
    /// The subtest's parameters, e.g. `(i=2)`, for a failing subtest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtest: Option<String>,
    /// The exception line, e.g. `AssertionError: 1 != 2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The traceback as logged (may be empty when the run's traceback
    /// budget is spent).
    pub traceback: String,
    /// `File "...", line N` frames of the traceback, in order (paths as
    /// logged, not checked).
    pub locations: Vec<Location>,
    /// Whether the traceback or its locations were cut.
    #[serde(default)]
    pub truncated: bool,
}

/// One test, or one class / module fixture that failed or was skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TestResult {
    /// Odoo module the test belongs to, when the log names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// Test class (qualified name, e.g. `TestSale` or `Outer.Inner`); for a
    /// module fixture, the Python file's name.
    pub class: String,
    /// Test method, or the fixture (`setUpClass`, …).
    pub method: String,
    /// Whether this is a class or module fixture rather than a test: Odoo
    /// counts its errors but not it as a test.
    #[serde(default)]
    pub fixture: bool,
    /// How it ended.
    pub status: TestStatus,
    /// Time from its start to the next test (an estimate), milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<u64>,
    /// Why it was skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Its `FAIL:` / `ERROR:` blocks, in log order (at most
    /// [`MAX_FAILURES`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<Failure>,
}

/// Counts of a run, made like Odoo's summary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Counts {
    /// Tests started (Odoo's `T`).
    pub total: u32,
    /// `FAIL:` blocks (Odoo's `N failed`).
    pub failed: u32,
    /// `ERROR:` blocks, fixtures included (Odoo's `M error(s)`).
    pub errors: u32,
    /// Tests skipped.
    pub skipped: u32,
    /// Tests that passed.
    pub passed: u32,
    /// Tests the run ended during.
    pub unfinished: u32,
}

impl Counts {
    /// Whether these counts are the ones Odoo printed.
    #[must_use]
    pub fn matches(&self, summary: &Summary) -> bool {
        self.total == summary.total
            && self.failed == summary.failed
            && self.errors == summary.errors
    }
}

/// The results of one run (`results.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TestResults {
    /// Tests and failing fixtures, in the order they started.
    pub tests: Vec<TestResult>,
    /// Counts made from the log (past [`MAX_RESULTS`] too).
    pub counts: Counts,
    /// Odoo's summary, when it printed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<Summary>,
    /// Whether results were left out ([`MAX_RESULTS`]) or tracebacks cut.
    #[serde(default)]
    pub truncated: bool,
}

impl TestResults {
    /// Whether the counts match Odoo's summary; `None` without one.
    #[must_use]
    pub fn matches_summary(&self) -> Option<bool> {
        self.summary.as_ref().map(|s| self.counts.matches(s))
    }
}

/// A test as the log describes it.
#[derive(Debug, PartialEq, Eq)]
struct Described {
    module: Option<String>,
    class: String,
    method: String,
    fixture: bool,
    subtest: Option<String>,
}

/// Reads per-test results from a run's output, one line at a time.
#[derive(Debug, Default)]
pub struct ResultParser {
    log: Parser,
    results: TestResults,
    /// The test running: its index (`None` past [`MAX_RESULTS`]) and start.
    open: Option<(Option<usize>, u64)>,
    traceback_bytes: usize,
}

impl ResultParser {
    /// A parser with nothing read.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one output line (with or without its `\n`).
    pub fn push(&mut self, line: &str) {
        if let Some(entry) = self.log.push(line) {
            self.entry(&entry);
        }
    }

    /// The results so far, with the pending record read. A test still
    /// running is [`TestStatus::Unfinished`] when Odoo printed no summary.
    #[must_use]
    pub fn finish(mut self) -> TestResults {
        if let Some(entry) = self.log.flush() {
            self.entry(&entry);
        }
        if let Some((index, _)) = self.open.take()
            && self.results.summary.is_none()
        {
            // Past MAX_RESULTS the test is only counted, as passed.
            let passed = match index.and_then(|i| self.results.tests.get_mut(i)) {
                Some(test) if test.status == TestStatus::Passed => {
                    test.status = TestStatus::Unfinished;
                    true
                }
                Some(_) => false,
                None => true,
            };
            if passed {
                let counts = &mut self.results.counts;
                counts.passed = counts.passed.saturating_sub(1);
                counts.unfinished = counts.unfinished.saturating_add(1);
            }
        }
        self.results
    }

    fn entry(&mut self, entry: &Entry) {
        let Some(header) = &entry.header else {
            return;
        };
        let at = header.timestamp.to_unix_millis();
        let first = entry.summary();
        if let Some(summary) = parse_summary(first) {
            self.close(at);
            self.results.summary = Some(summary);
            return;
        }
        if header.logger == "odoo.tests.stats" || header.logger.starts_with("odoo.modules.") {
            self.close(at);
            return;
        }
        if first == SEPARATOR {
            return;
        }
        if let Some(desc) = first
            .strip_prefix("Starting ")
            .and_then(|d| d.strip_suffix(" ..."))
        {
            self.start(&header.logger, desc, at);
        } else if let Some(rest) = first.strip_prefix("skipped ") {
            let (desc, reason) = rest.split_once(" : ").unwrap_or((rest, ""));
            self.skip(&header.logger, desc, reason, at);
        } else if let Some(desc) = first.strip_prefix("FAIL: ") {
            self.fail(&header.logger, desc, FailureKind::Fail, entry, at);
        } else if let Some(desc) = first.strip_prefix("ERROR: ") {
            self.fail(&header.logger, desc, FailureKind::Error, entry, at);
        }
    }

    /// Ends the running test's time at `at`.
    fn close(&mut self, at: u64) {
        if let Some((index, start)) = self.open.take()
            && let Some(test) = index.and_then(|i| self.results.tests.get_mut(i))
        {
            test.time_ms = at.checked_sub(start);
        }
    }

    fn start(&mut self, logger: &str, desc: &str, at: u64) {
        let Some(d) = describe(logger, desc).filter(|d| !d.fixture && d.subtest.is_none()) else {
            return;
        };
        self.close(at);
        let counts = &mut self.results.counts;
        counts.total = counts.total.saturating_add(1);
        counts.passed = counts.passed.saturating_add(1);
        let index = self.add(d, TestStatus::Passed);
        self.open = Some((index, at));
    }

    fn skip(&mut self, logger: &str, desc: &str, reason: &str, at: u64) {
        let Some(d) = describe(logger, desc) else {
            return;
        };
        let reason = (!reason.is_empty()).then(|| cap(reason, MAX_NAME_BYTES));
        if d.fixture {
            self.close(at);
            if let Some(i) = self.add(d, TestStatus::Skipped) {
                self.results.tests[i].reason = reason;
            }
            return;
        }
        let Some(i) = self.open_test(&d) else {
            // Not started (a cut log): kept, not counted.
            if let Some(i) = self.add(d, TestStatus::Skipped) {
                self.results.tests[i].reason = reason;
            }
            return;
        };
        let test = &mut self.results.tests[i];
        if test.status == TestStatus::Passed {
            test.status = TestStatus::Skipped;
            let counts = &mut self.results.counts;
            counts.passed = counts.passed.saturating_sub(1);
            counts.skipped = counts.skipped.saturating_add(1);
        }
        test.reason = reason;
    }

    fn fail(&mut self, logger: &str, desc: &str, kind: FailureKind, entry: &Entry, at: u64) {
        let counts = &mut self.results.counts;
        match kind {
            FailureKind::Fail => counts.failed = counts.failed.saturating_add(1),
            FailureKind::Error => counts.errors = counts.errors.saturating_add(1),
        }
        let Some(mut d) = describe(logger, desc) else {
            return;
        };
        let subtest = d.subtest.take();
        let status = match kind {
            FailureKind::Fail => TestStatus::Failed,
            FailureKind::Error => TestStatus::Error,
        };
        let index = if d.fixture {
            self.close(at);
            self.add(d, status)
        } else if let Some(i) = self.open_test(&d) {
            let was = self.results.tests[i].status;
            if was == TestStatus::Passed {
                self.results.counts.passed = self.results.counts.passed.saturating_sub(1);
            } else if was == TestStatus::Skipped {
                self.results.counts.skipped = self.results.counts.skipped.saturating_sub(1);
            }
            let test = &mut self.results.tests[i];
            test.status = test.status.max(status);
            Some(i)
        } else {
            // Not started (a cut log): kept, not counted as a test.
            self.add(d, status)
        };
        let Some(i) = index else {
            return;
        };
        let failure = self.failure(kind, subtest, entry);
        let test = &mut self.results.tests[i];
        if test.failures.len() < MAX_FAILURES {
            test.failures.push(failure);
        } else {
            self.results.truncated = true;
        }
    }

    /// The running test, or the last result, described as `d`.
    fn open_test(&self, d: &Described) -> Option<usize> {
        let same = |t: &TestResult| {
            !t.fixture && t.class == d.class && t.method == d.method && t.module == d.module
        };
        let open = self.open.and_then(|(i, _)| i);
        open.filter(|&i| same(&self.results.tests[i]))
            .or_else(|| self.results.tests.iter().rposition(same))
    }

    /// Adds a result; `None` past [`MAX_RESULTS`].
    fn add(&mut self, d: Described, status: TestStatus) -> Option<usize> {
        if self.results.tests.len() >= MAX_RESULTS {
            self.results.truncated = true;
            return None;
        }
        self.results.tests.push(TestResult {
            module: d.module,
            class: d.class,
            method: d.method,
            fixture: d.fixture,
            status,
            time_ms: None,
            reason: None,
            failures: Vec::new(),
        });
        Some(self.results.tests.len() - 1)
    }

    fn failure(&mut self, kind: FailureKind, subtest: Option<String>, entry: &Entry) -> Failure {
        let body = entry.message.split_once('\n').map_or("", |(_, b)| b);
        let budget = MAX_TOTAL_TRACEBACK_BYTES.saturating_sub(self.traceback_bytes);
        let traceback = cap(body, MAX_TRACEBACK_BYTES.min(budget));
        self.traceback_bytes += traceback.len();
        let truncated = traceback.len() < body.len()
            || entry.truncated
            || entry.locations.len() > MAX_FAILURE_LOCATIONS;
        if truncated {
            self.results.truncated = true;
        }
        Failure {
            kind,
            subtest,
            message: entry.exceptions.last().map(|m| cap(m, MAX_NAME_BYTES)),
            traceback,
            locations: entry
                .locations
                .iter()
                .take(MAX_FAILURE_LOCATIONS)
                .cloned()
                .collect(),
            truncated,
        }
    }
}

/// Reads the results of a whole run output.
#[must_use]
pub fn parse_results(text: &str) -> TestResults {
    let mut parser = ResultParser::new();
    for line in text.lines() {
        parser.push(line);
    }
    parser.finish()
}

/// The module of a test's logger, `odoo.addons.<module>.…`.
fn module_of(path: &str) -> Option<String> {
    let rest = path.strip_prefix("odoo.addons.")?;
    let module = rest.split('.').next()?;
    is_module_name(module).then(|| module.to_owned())
}

/// What `desc` names, logged on `logger`:
/// `Class.method`, `Subtest Class.method <params>` or
/// `<fixture> (<python path>)`.
fn describe(logger: &str, desc: &str) -> Option<Described> {
    if let Some((fixture, path)) = desc.split_once(" (")
        && FIXTURES.contains(&fixture)
    {
        let path = path.strip_suffix(')')?;
        let class = path.rsplit('.').next().filter(|c| is_name(c))?;
        return Some(Described {
            module: module_of(path),
            class: cap(class, MAX_NAME_BYTES),
            method: fixture.to_owned(),
            fixture: true,
            subtest: None,
        });
    }
    let (name, subtest) = match desc.strip_prefix("Subtest ") {
        Some(rest) => {
            let (name, params) = rest.split_once(' ').unwrap_or((rest, ""));
            (name, Some(cap(params, MAX_NAME_BYTES)))
        }
        None => (desc, None),
    };
    let (class, method) = name.rsplit_once('.')?;
    if !is_name(method) || class.is_empty() || class.contains(char::is_whitespace) {
        return None;
    }
    Some(Described {
        module: module_of(logger),
        class: cap(class, MAX_NAME_BYTES),
        method: cap(method, MAX_NAME_BYTES),
        fixture: false,
        subtest,
    })
}

/// A Python identifier-like name (letters, digits, `_`).
fn is_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// `s` cut to at most `max` bytes, at a character boundary.
fn cap(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

#[cfg(test)]
mod tests;
