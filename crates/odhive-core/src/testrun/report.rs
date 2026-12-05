//! Reports of a test run for other tools (task 19.7): the JSON report
//! `odhive test --json` prints ([`Report`], described by
//! [`REPORT_SCHEMA`]) and the JUnit XML file of `odhive test --junit`
//! ([`junit_xml`]), which CI systems and editors read.
//!
//! Both are made from the run record and its parsed results only: names,
//! messages and tracebacks come from Odoo's log and are untrusted, so the
//! XML escapes every one of them and drops characters XML 1.0 can't hold.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use super::{RunRecord, RunStatus, TestResult, TestResults, TestStatus};
use crate::db::civil_from_days;

/// Version of the JSON report's shape; raised when a field changes meaning
/// or goes away (new optional fields keep it).
pub const REPORT_FORMAT: u32 = 1;

/// JSON Schema (draft 2020-12) of [`Report`].
pub const REPORT_SCHEMA: &str = include_str!("report/test-report.schema.json");

/// JUnit XML subset [`junit_xml`] writes, as an XML Schema: the elements
/// and attributes of the JUnit format read by Jenkins, GitLab, GitHub
/// actions and editors (`testsuites` › `testsuite` › `testcase` ›
/// `skipped` / `error` / `failure`).
pub const JUNIT_SCHEMA: &str = include_str!("report/junit.xsd");

/// How a run ended, for the caller's exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Every test passed (exit code 0).
    Passed,
    /// Some tests failed or raised an error (exit code 1).
    Failed,
    /// The run could not run or did not finish: error, timeout, cancel
    /// (exit code 2).
    Error,
}

impl Outcome {
    /// The outcome of a run with `status`.
    #[must_use]
    pub fn of(status: RunStatus) -> Self {
        match status {
            RunStatus::Passed => Self::Passed,
            RunStatus::Failed => Self::Failed,
            RunStatus::Running | RunStatus::Error | RunStatus::TimedOut | RunStatus::Cancelled => {
                Self::Error
            }
        }
    }

    /// The process exit code: 0 passed, 1 tests failed, 2 the run couldn't
    /// run.
    #[must_use]
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Passed => 0,
            Self::Failed => 1,
            Self::Error => 2,
        }
    }
}

/// What `odhive test --json` prints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// [`REPORT_FORMAT`].
    pub format: u32,
    /// The project the run belongs to.
    pub project: String,
    /// How the run ended (the exit code's meaning).
    pub outcome: Outcome,
    /// The run record, as kept in the project's `test-runs/`.
    pub run: RunRecord,
    /// The per-test results; `None` when the run ended before `odoo-bin`
    /// ran.
    pub results: Option<TestResults>,
}

impl Report {
    /// The report of `run` of `project`.
    #[must_use]
    pub fn new(project: &str, run: RunRecord, results: Option<TestResults>) -> Self {
        Self {
            format: REPORT_FORMAT,
            project: project.to_owned(),
            outcome: Outcome::of(run.status),
            run,
            results,
        }
    }
}

/// Message of a test that was running when the run ended.
const UNFINISHED: &str = "did not finish: the run ended during this test";

/// The JUnit XML report of `run` of `project`: one `testsuite` per module
/// (in the order their first test started), one `testcase` per test or
/// failing fixture with `classname` = `<module>.<Class>`. A run without
/// results, or one that ended with an error, gets a `testcase` `odhive` ›
/// `run` holding the reason as an `error`, so CI shows why nothing ran.
#[must_use]
pub fn junit_xml(project: &str, run: &RunRecord, results: Option<&TestResults>) -> String {
    let tests: &[TestResult] = results.map_or(&[], |r| r.tests.as_slice());
    let mut suites: Vec<(String, Vec<&TestResult>)> = Vec::new();
    for t in tests {
        let module = t.module.clone().unwrap_or_else(|| "(no module)".into());
        match suites.iter_mut().find(|(m, _)| *m == module) {
            Some((_, list)) => list.push(t),
            None => suites.push((module, vec![t])),
        }
    }
    let run_error = run_error(run, results.is_some());
    let timestamp = iso_time(run.started_at);
    let mut body = String::new();
    let mut all = Tally::default();
    for (module, list) in &suites {
        let mut tally = Tally::default();
        let mut cases = String::new();
        for t in list {
            tally.add(t);
            testcase(&mut cases, module, t);
        }
        all.merge(&tally);
        suite(&mut body, module, &tally, &timestamp, &cases);
    }
    if let Some(message) = run_error {
        let tally = Tally {
            tests: 1,
            errors: 1,
            ..Tally::default()
        };
        all.merge(&tally);
        let mut cases = String::new();
        let _ = write!(
            cases,
            "    <testcase name=\"run\" classname=\"odhive\" time=\"0.000\">\n      \
             <error message=\"{m}\" type=\"{t}\">{text}</error>\n    </testcase>\n",
            m = escape(&message),
            text = escape_text(&message),
            t = status_name(run.status),
        );
        suite(&mut body, "odhive", &tally, &timestamp, &cases);
    }
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = write!(
        out,
        "<testsuites name=\"{}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" \
         time=\"{}\" timestamp=\"{timestamp}\">\n{body}</testsuites>\n",
        escape(&format!("odhive {project} {}", run.id)),
        all.tests,
        all.failures,
        all.errors,
        all.skipped,
        seconds(run_ms(run).unwrap_or(all.time_ms)),
    );
    out
}

/// Why a run has no or incomplete results, for its `odhive` › `run` case.
fn run_error(run: &RunRecord, has_results: bool) -> Option<String> {
    match run.status {
        RunStatus::Passed | RunStatus::Failed if has_results => None,
        RunStatus::Passed | RunStatus::Failed => Some("the run's results could not be read".into()),
        status => Some(run.message.clone().unwrap_or_else(|| {
            format!("the run ended without finishing ({})", status_name(status))
        })),
    }
}

fn status_name(s: RunStatus) -> &'static str {
    match s {
        RunStatus::Running => "running",
        RunStatus::Passed => "passed",
        RunStatus::Failed => "failed",
        RunStatus::Error => "error",
        RunStatus::TimedOut => "timed_out",
        RunStatus::Cancelled => "cancelled",
    }
}

/// Counts of a `testsuite` / `testsuites` element.
#[derive(Debug, Default)]
struct Tally {
    tests: u64,
    failures: u64,
    errors: u64,
    skipped: u64,
    time_ms: u64,
}

impl Tally {
    fn add(&mut self, t: &TestResult) {
        self.tests += 1;
        match t.status {
            TestStatus::Passed => {}
            TestStatus::Skipped => self.skipped += 1,
            TestStatus::Failed => self.failures += 1,
            TestStatus::Error | TestStatus::Unfinished => self.errors += 1,
        }
        self.time_ms = self.time_ms.saturating_add(t.time_ms.unwrap_or(0));
    }

    fn merge(&mut self, o: &Self) {
        self.tests += o.tests;
        self.failures += o.failures;
        self.errors += o.errors;
        self.skipped += o.skipped;
        self.time_ms = self.time_ms.saturating_add(o.time_ms);
    }
}

fn suite(out: &mut String, name: &str, t: &Tally, timestamp: &str, cases: &str) {
    let _ = write!(
        out,
        "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" \
         time=\"{}\" timestamp=\"{timestamp}\">\n{cases}  </testsuite>\n",
        escape(name),
        t.tests,
        t.failures,
        t.errors,
        t.skipped,
        seconds(t.time_ms),
    );
}

fn testcase(out: &mut String, module: &str, t: &TestResult) {
    let _ = write!(
        out,
        "    <testcase name=\"{}\" classname=\"{}\" time=\"{}\"",
        escape(&t.method),
        escape(&format!("{module}.{}", t.class)),
        seconds(t.time_ms.unwrap_or(0)),
    );
    let mut inner = String::new();
    if t.status == TestStatus::Skipped {
        let _ = writeln!(
            inner,
            "      <skipped message=\"{}\"/>",
            escape(t.reason.as_deref().unwrap_or("skipped"))
        );
    }
    // The schema's order: skipped, then errors, then failures.
    if t.status == TestStatus::Unfinished {
        let _ = writeln!(
            inner,
            "      <error message=\"{UNFINISHED}\" type=\"unfinished\">{UNFINISHED}</error>"
        );
    }
    for kind in [super::FailureKind::Error, super::FailureKind::Fail] {
        for f in t.failures.iter().filter(|f| f.kind == kind) {
            let (tag, default) = match kind {
                super::FailureKind::Error => ("error", "error"),
                super::FailureKind::Fail => ("failure", "assertion failed"),
            };
            let mut message = f.message.clone().unwrap_or_else(|| default.into());
            if let Some(sub) = &f.subtest {
                message = format!("{message} (subtest {sub})");
            }
            let kind_name = f.message.as_deref().and_then(exception_type).unwrap_or(tag);
            let _ = writeln!(
                inner,
                "      <{tag} message=\"{}\" type=\"{}\">{}</{tag}>",
                escape(&message),
                escape(kind_name),
                escape_text(&f.traceback),
            );
        }
    }
    if inner.is_empty() {
        out.push_str("/>\n");
    } else {
        let _ = write!(out, ">\n{inner}    </testcase>\n");
    }
}

/// `AssertionError` of `AssertionError: 1 != 2`, when the part before the
/// colon looks like a (dotted) Python name.
fn exception_type(message: &str) -> Option<&str> {
    let name = message.split_once(':').map_or(message, |(n, _)| n).trim();
    let ok = !name.is_empty()
        && name.len() <= 200
        && name
            .split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    ok.then_some(name)
}

/// The run's duration in milliseconds, once it ended.
fn run_ms(run: &RunRecord) -> Option<u64> {
    run.finished_at
        .map(|end| end.saturating_sub(run.started_at))
}

/// `1.234`: milliseconds as seconds with three decimals.
fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

/// `2026-12-06T10:00:00` (UTC, no zone: the JUnit schema's
/// `ISO8601_DATETIME_PATTERN`) of milliseconds since the Unix epoch.
fn iso_time(ms: u64) -> String {
    let secs = i64::try_from(ms / 1000).unwrap_or(i64::MAX / 2);
    let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}",
        s / 3600,
        s % 3600 / 60,
        s % 60
    )
}

/// `text` escaped for an XML attribute value. Characters XML 1.0 can't
/// hold (control characters other than tab, newline and carriage return;
/// U+FFFE, U+FFFF) become U+FFFD; tabs and line ends are written as
/// character references, so the value keeps them.
#[must_use]
pub fn escape(text: &str) -> String {
    escape_as(text, true)
}

/// `text` escaped for XML element content: like [`escape`], but tabs and
/// newlines stay as they are (a traceback stays readable in the file).
#[must_use]
pub fn escape_text(text: &str) -> String {
    escape_as(text, false)
}

fn escape_as(text: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\r' => out.push_str("&#13;"),
            '\n' | '\t' if !attribute => out.push(c),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#9;"),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests;
