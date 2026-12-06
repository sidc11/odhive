//! `odhive test`: runs a project's Odoo tests as a `test_run` job of the
//! OdHive service, on a throwaway copy of a template database (never one of
//! the developer's). Progress and Odoo's output go to stderr; the outcome,
//! or the JSON report with `--json`, to stdout. A JUnit XML file is written
//! with `--junit`.
//!
//! Exit codes: 0 when every test passed, 1 when tests failed or raised an
//! error, 2 when the run could not run or did not finish (refused, Odoo
//! crashed, timed out, cancelled with Ctrl+C, service unreachable).

use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, bail};
use hyper::{Method, StatusCode};
use odhive_core::config::AppPaths;
use odhive_core::db::is_module_name;
use odhive_core::names::validate_project_name;
use odhive_core::testrun::report::{self, Outcome, Report};
use odhive_core::testrun::{
    RunStatus, Scope, TagSpec, TestResult, TestResults, TestStatus, is_run_id,
};
use odhive_server::jobs::{Job, JobResult};
use serde_json::json;

use super::remote::{follow_job, project};
use super::{note, say};
use crate::cli::{OnOff, TestArgs, TestWatchArgs};
use crate::client::{API, Client, SLOW_TIMEOUT};

/// Exit code of a run that could not run or did not finish.
const COULD_NOT_RUN: u8 = 2;

/// Largest results answer read (the service caps `results.json` at 64 MiB).
const MAX_RESULTS_BYTES: usize = 64 * 1024 * 1024;

/// Failures listed in the text outcome; the rest are counted.
const MAX_LISTED: usize = 50;

/// Runs `odhive test`; every error is exit code 2.
pub async fn run(paths: &AppPaths, port: u16, args: &TestArgs) -> ExitCode {
    match test(paths, port, args).await {
        Ok(code) => code,
        Err(e) => {
            note(format!("Error: {e:#}"));
            ExitCode::from(COULD_NOT_RUN)
        }
    }
}

async fn test(paths: &AppPaths, port: u16, args: &TestArgs) -> anyhow::Result<ExitCode> {
    // Checked here as the service checks them, before it is started.
    let scope = scope(args)?;
    let client = crate::service::ensure(paths, port).await?;
    let p = project(&client, &args.project).await?;
    let mut body = json!({ "scope": scope, "fresh_base": args.fresh_base });
    if let Some(secs) = args.timeout {
        body["timeout_secs"] = json!(secs);
    }
    let job: Job = client
        .call(
            Method::POST,
            &format!("{API}/projects/{}/test-runs", args.project),
            Some(&body),
            SLOW_TIMEOUT,
        )
        .await?
        .json()?;
    let job = follow_job(&client, job).await?;
    let Some(JobResult::TestRun { run }) = job.result else {
        bail!("the test run ended without a result");
    };
    let results = results(&client, &args.project, &run.id).await?;
    let report = Report::new(&args.project, run, results);
    if let Some(file) = &args.junit {
        let xml = report::junit_xml(&report.project, &report.run, report.results.as_ref());
        write_file(file, xml.as_bytes())
            .with_context(|| format!("could not write {}", file.display()))?;
        note(format!("JUnit XML written to {}", file.display()));
    }
    if args.json {
        let text = serde_json::to_string_pretty(&report).context("could not encode the report")?;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{text}");
    } else {
        for line in outcome_lines(&report, Path::new(&p.path)) {
            say(line);
        }
    }
    Ok(ExitCode::from(report.outcome.exit_code()))
}

/// `odhive test-watch <project> [on|off]`: shows or switches watch mode.
pub async fn watch(c: &Client, args: &TestWatchArgs) -> anyhow::Result<ExitCode> {
    validate_project_name(&args.project)
        .with_context(|| format!("invalid project name {:?}", args.project))?;
    let path = format!("{API}/projects/{}/test-watch", args.project);
    let info: serde_json::Value = match args.state {
        None => c.get(&path).await?.json()?,
        Some(state) => c
            .call(
                Method::PUT,
                &path,
                Some(&json!({ "enabled": state == OnOff::On })),
                SLOW_TIMEOUT,
            )
            .await?
            .json()?,
    };
    let on = info["enabled"].as_bool().unwrap_or(false);
    let kept = info["databases"].as_array().map_or(0, Vec::len);
    say(format!(
        "test watch mode of {} is {}; {kept} watch database(s) kept",
        args.project,
        if on { "on" } else { "off" }
    ));
    Ok(ExitCode::SUCCESS)
}

/// The scope `args` asks for, with names checked as the service checks
/// them (principle 12; the service checks them again).
fn scope(args: &TestArgs) -> anyhow::Result<Scope> {
    validate_project_name(&args.project)
        .with_context(|| format!("invalid project name {:?}", args.project))?;
    if let Some(spec) = &args.tags {
        TagSpec::parse(spec).with_context(|| format!("invalid tag spec {spec:?}"))?;
        return Ok(Scope::Tags { spec: spec.clone() });
    }
    if args.changed {
        return Ok(Scope::Changed { feature: None });
    }
    if args.failed {
        if let Some(id) = &args.run
            && !is_run_id(id)
        {
            bail!("invalid run id {id:?}");
        }
        return Ok(Scope::Failed {
            run: args.run.clone(),
        });
    }
    if let Some(bad) = args.module.iter().find(|m| !is_module_name(m)) {
        bail!("invalid module name {bad:?}: lowercase letters, digits and _ only");
    }
    match args.module.as_slice() {
        [] => bail!("name what to test: --module, --tags, --failed or --changed"),
        [one] => Ok(Scope::Module {
            module: one.clone(),
        }),
        many => Ok(Scope::Modules {
            modules: many.to_vec(),
        }),
    }
}

/// The run's per-test results; `None` when the run ended before
/// `odoo-bin` ran.
async fn results(c: &Client, project: &str, run: &str) -> anyhow::Result<Option<TestResults>> {
    let reply = c
        .get_large(
            &format!("{API}/projects/{project}/test-runs/{run}/results"),
            MAX_RESULTS_BYTES,
            Duration::from_secs(60),
        )
        .await?;
    if reply.status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    reply.json().map(Some)
}

/// Writes `bytes` to `file` through a sibling temporary file, so a reader
/// never sees half a report.
fn write_file(file: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let name = file
        .file_name()
        .context("the JUnit path names no file")?
        .to_string_lossy()
        .into_owned();
    let tmp = file.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, file).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

/// The text outcome: the counts, each failing test with its message and
/// deepest frame, and where Odoo's output is.
fn outcome_lines(r: &Report, project_dir: &Path) -> Vec<String> {
    let run = &r.run;
    let mut out = Vec::new();
    let status = match run.status {
        RunStatus::Passed => "passed",
        RunStatus::Failed => "failed",
        RunStatus::Error => "error",
        RunStatus::TimedOut => "timed out",
        RunStatus::Cancelled => "cancelled",
        RunStatus::Running => "interrupted",
    };
    let took = run
        .finished_at
        .map(|end| {
            format!(
                " in {:.1} s",
                ms_to_secs(end.saturating_sub(run.started_at))
            )
        })
        .unwrap_or_default();
    let counts = r.results.as_ref().map(|res| {
        let c = &res.counts;
        let mut s = format!(
            "{} tests: {} passed, {} failed, {} error(s)",
            c.total, c.passed, c.failed, c.errors
        );
        if c.skipped > 0 {
            s.push_str(&format!(", {} skipped", c.skipped));
        }
        if c.unfinished > 0 {
            s.push_str(&format!(", {} unfinished", c.unfinished));
        }
        s
    });
    out.push(match counts {
        Some(c) => format!("test run {} {status}{took}: {c}", run.id),
        None => format!("test run {} {status}{took}", run.id),
    });
    if let Some(m) = &run.message
        && r.outcome == Outcome::Error
    {
        out.push(format!("  {m}"));
    }
    if let Some(res) = &r.results {
        if let (Some(s), Some(false)) = (&res.summary, res.matches_summary()) {
            out.push(format!(
                "  Odoo's summary: {} failed, {} error(s) of {} tests",
                s.failed, s.errors, s.total
            ));
        }
        let problems: Vec<&TestResult> = res
            .tests
            .iter()
            .filter(|t| {
                matches!(
                    t.status,
                    TestStatus::Failed | TestStatus::Error | TestStatus::Unfinished
                )
            })
            .collect();
        for t in problems.iter().take(MAX_LISTED) {
            out.extend(problem_lines(t));
        }
        if problems.len() > MAX_LISTED {
            out.push(format!("… and {} more", problems.len() - MAX_LISTED));
        }
        if !run.chrome && res.counts.skipped > 0 {
            out.push("  Chrome was not found: browser tests were skipped".into());
        }
        if res.truncated {
            out.push("  some results or tracebacks were cut (very long run)".into());
        }
    }
    out.push(format!(
        "Odoo output: {}",
        project_dir
            .join(odhive_core::testrun::RUNS_DIR)
            .join(&run.id)
            .join(odhive_core::testrun::LOG_FILE)
            .display()
    ));
    if r.outcome == Outcome::Failed {
        out.push(format!(
            "re-run only what failed: odhive test {} --failed",
            r.project
        ));
    }
    out
}

/// `FAIL  sale_custom.TestOrder.test_total` with its message and frame.
fn problem_lines(t: &TestResult) -> Vec<String> {
    let label = match t.status {
        TestStatus::Failed => "FAIL ",
        TestStatus::Unfinished => "UNFINISHED",
        _ => "ERROR",
    };
    let module = t.module.as_deref().unwrap_or("?");
    let mut out = vec![format!("{label} {module}.{}.{}", t.class, t.method)];
    for f in &t.failures {
        let mut line = String::from("      ");
        if let Some(sub) = &f.subtest {
            line.push_str(&format!("subtest {sub}: "));
        }
        line.push_str(f.message.as_deref().unwrap_or("(no message)"));
        out.push(line);
        if let Some(loc) = f.locations.last() {
            out.push(format!("      at {}:{}", loc.path, loc.line));
        }
    }
    out
}

#[allow(clippy::cast_precision_loss)]
fn ms_to_secs(ms: u64) -> f64 {
    ms as f64 / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;
    use odhive_core::testrun::RunRecord;

    fn args(argv: &[&str]) -> Result<TestArgs, clap::Error> {
        let mut full = vec!["odhive", "test"];
        full.extend_from_slice(argv);
        match crate::cli::Cli::try_parse_from(full)?.command {
            Some(crate::cli::Command::Test(a)) => Ok(a),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn scopes_come_from_the_flags() {
        let s = |argv: &[&str]| scope(&args(argv).expect("parse")).expect("scope");
        assert_eq!(
            s(&["shop", "--module", "sale_x"]),
            Scope::Module {
                module: "sale_x".into()
            }
        );
        assert_eq!(
            s(&["shop", "-m", "a", "-m", "b"]),
            Scope::Modules {
                modules: vec!["a".into(), "b".into()]
            }
        );
        assert_eq!(
            s(&["shop", "--tags", "/sale_x,-post_install"]),
            Scope::Tags {
                spec: "/sale_x,-post_install".into()
            }
        );
        assert_eq!(
            s(&["shop", "--tags", "-at_install,/sale_x"]),
            Scope::Tags {
                spec: "-at_install,/sale_x".into()
            }
        );
        assert_eq!(s(&["shop", "--failed"]), Scope::Failed { run: None });
        assert_eq!(
            s(&["shop", "--failed", "--run", "1764930000000-3fa2c91b"]),
            Scope::Failed {
                run: Some("1764930000000-3fa2c91b".into())
            }
        );
        assert_eq!(s(&["shop", "--changed"]), Scope::Changed { feature: None });
    }

    #[test]
    fn bad_flags_are_refused_before_anything_runs() {
        // One scope, exactly.
        assert!(args(&["shop"]).is_err());
        assert!(args(&["shop", "-m", "a", "--tags", "/a"]).is_err());
        assert!(args(&["shop", "-m", "a", "--failed"]).is_err());
        assert!(args(&["shop", "-m", "a", "--changed"]).is_err());
        assert!(args(&["shop", "--failed", "--changed"]).is_err());
        assert!(args(&["shop", "--tags", "/a", "--changed"]).is_err());
        assert!(args(&["shop", "--changed", "--run", "1764930000000-3fa2c91b"]).is_err());
        assert!(args(&["shop", "-m", "a", "--run", "1764930000000-3fa2c91b"]).is_err());
        assert!(args(&["shop", "-m", "a", "--json", "--junit", "r.xml"]).is_err());
        assert!(args(&["shop", "-m", "a", "--timeout", "0"]).is_err());
        assert!(args(&["shop", "-m", "a", "--timeout", "86401"]).is_err());
        let refused = |argv: &[&str]| {
            scope(&args(argv).expect("parse"))
                .expect_err("refused")
                .to_string()
        };
        // Argument smuggling through a spec or a module name (principle 12).
        assert!(refused(&["shop", "--tags", "/sale --dev=all"]).contains("tag spec"));
        assert!(refused(&["shop", "--tags", "/sale,--db-filter=.*"]).contains("tag spec"));
        assert!(refused(&["shop", "--tags", "/x/../../etc.py"]).contains("tag spec"));
        assert!(refused(&["shop", "-m=--stop-after-init"]).contains("module name"));
        assert!(refused(&["shop", "-m", "../sale"]).contains("module name"));
        assert!(refused(&["shop", "-m", "Sale"]).contains("module name"));
        assert!(refused(&["../shop", "-m", "sale"]).contains("project name"));
        assert!(refused(&["shop", "--failed", "--run", "../x"]).contains("run id"));
    }

    fn record(status: RunStatus) -> RunRecord {
        RunRecord {
            id: "1764930000000-3fa2c91b".into(),
            scope: Scope::Module {
                module: "shop_custom".into(),
            },
            modules: vec!["shop_custom".into()],
            spec: "/shop_custom".into(),
            database: "odhive_test_0123456789abcdef".into(),
            started_at: 1_764_930_000_000,
            finished_at: Some(1_764_930_002_500),
            status,
            summary: None,
            counts: None,
            exit_code: Some(0),
            message: None,
            chrome: false,
            log_truncated: false,
            watch: false,
        }
    }

    #[test]
    fn the_text_outcome_lists_failures_and_where_the_log_is() {
        let log = "\
2025-12-05 10:20:01,000 1 INFO db odoo.addons.shop_custom.tests.test_basic: Starting TestBasic.test_ok ...
2025-12-05 10:20:01,100 1 INFO db odoo.addons.shop_custom.tests.test_basic: Starting TestBasic.test_fail ...
2025-12-05 10:20:01,200 1 INFO db odoo.addons.shop_custom.tests.test_basic: ======================================================================
2025-12-05 10:20:01,200 1 ERROR db odoo.addons.shop_custom.tests.test_basic: FAIL: TestBasic.test_fail
Traceback (most recent call last):
  File \"/p/addons/shop_custom/tests/test_basic.py\", line 9, in test_fail
    self.assertEqual(1, 2)
AssertionError: 1 != 2
2025-12-05 10:20:01,300 1 INFO db odoo.service.server: 1 failed, 0 error(s) of 2 tests when loading database 'db'
";
        let results = odhive_core::testrun::parse_results(log);
        let report = Report::new("shop", record(RunStatus::Failed), Some(results));
        let lines = outcome_lines(&report, Path::new("/home/me/OdHive/projects/shop"));
        let text = lines.join("\n");
        assert!(
            text.starts_with(
                "test run 1764930000000-3fa2c91b failed in 2.5 s: 2 tests: 1 passed, 1 failed, 0 error(s)"
            ),
            "{text}"
        );
        assert!(
            text.contains("FAIL  shop_custom.TestBasic.test_fail\n      AssertionError: 1 != 2\n      at /p/addons/shop_custom/tests/test_basic.py:9"),
            "{text}"
        );
        assert!(text.contains(
            "Odoo output: /home/me/OdHive/projects/shop/test-runs/1764930000000-3fa2c91b/odoo.log"
        ));
        assert!(text.ends_with("re-run only what failed: odhive test shop --failed"));

        let mut run = record(RunStatus::Error);
        run.message = Some("could not build the template".into());
        let report = Report::new("shop", run, None);
        let text = outcome_lines(&report, Path::new("/p")).join("\n");
        assert!(
            text.starts_with(
                "test run 1764930000000-3fa2c91b error in 2.5 s\n  could not build the template"
            ),
            "{text}"
        );
        assert!(!text.contains("--failed"));
    }

    #[test]
    fn the_junit_file_is_replaced_whole() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("report.xml");
        std::fs::write(&file, "old").expect("write");
        write_file(&file, b"<new/>").expect("write");
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "<new/>");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["report.xml"], "no temporary file left");
        assert!(write_file(&dir.path().join("missing/r.xml"), b"x").is_err());
    }
}
