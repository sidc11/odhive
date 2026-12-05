use std::collections::BTreeSet;
use std::process::Command;

use super::*;
use crate::testrun::results::{Failure, FailureKind};
use crate::testrun::{Scope, Summary, parse_results};

const ODOO_19: &str = include_str!("../fixtures/odoo-19-tests.log");
const ODOO_20: &str = include_str!("../fixtures/odoo-20-tests.log");

fn record(status: RunStatus) -> RunRecord {
    RunRecord {
        id: "1764930000000-3fa2c91b".into(),
        scope: Scope::Module {
            module: "odhive_tests".into(),
        },
        modules: vec!["odhive_tests".into()],
        spec: "/odhive_tests".into(),
        database: "odhive_test_0123456789abcdef".into(),
        started_at: 1_764_930_000_000,
        finished_at: Some(1_764_930_012_345),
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

fn schema() -> jsonschema::Validator {
    let schema: serde_json::Value = serde_json::from_str(REPORT_SCHEMA).expect("schema is JSON");
    jsonschema::validator_for(&schema).expect("valid JSON Schema")
}

/// Checks `report` against [`REPORT_SCHEMA`].
fn assert_valid_json(report: &Report) {
    let value = serde_json::to_value(report).expect("JSON");
    let errors: Vec<String> = schema()
        .iter_errors(&value)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}\n{value:#}");
}

/// The attributes a JUnit element may and must carry ([`JUNIT_SCHEMA`]).
fn allowed(element: &str) -> (&'static [&'static str], &'static [&'static str]) {
    const COUNTS: &[&str] = &[
        "name",
        "tests",
        "failures",
        "errors",
        "skipped",
        "time",
        "timestamp",
    ];
    match element {
        "testsuites" | "testsuite" => (COUNTS, COUNTS),
        "testcase" => (
            &["name", "classname", "time"],
            &["name", "classname", "time"],
        ),
        "skipped" => (&["message"], &["message"]),
        "error" | "failure" => (&["message", "type"], &["message", "type"]),
        other => panic!("element {other} is not in the JUnit schema"),
    }
}

fn is_seconds(v: &str) -> bool {
    v.split_once('.').is_some_and(|(s, ms)| {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && ms.len() == 3
    }) && v.bytes().filter(|b| *b != b'.').all(|b| b.is_ascii_digit())
}

fn is_timestamp(v: &str) -> bool {
    v.len() == 19
        && v.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            10 => b == b'T',
            13 | 16 => b == b':',
            _ => b.is_ascii_digit(),
        })
}

fn count(n: roxmltree::Node<'_, '_>, attr: &str) -> u64 {
    n.attribute(attr)
        .expect(attr)
        .parse()
        .unwrap_or_else(|_| panic!("{attr} is a count"))
}

/// Checks `xml` against [`JUNIT_SCHEMA`]: element nesting and order,
/// required attributes and their types; and that each suite's counts are
/// those of its cases. Also with `xmllint --schema` when it is installed.
fn assert_valid_junit(xml: &str) -> roxmltree::Document<'_> {
    let doc = roxmltree::Document::parse(xml).expect("well-formed XML");
    let root = doc.root_element();
    assert_eq!(root.tag_name().name(), "testsuites");
    let mut totals = [0u64; 4];
    for el in root.descendants().filter(roxmltree::Node::is_element) {
        let name = el.tag_name().name();
        let (may, must) = allowed(name);
        for a in el.attributes() {
            assert!(may.contains(&a.name()), "{name} has attribute {}", a.name());
        }
        for a in must {
            assert!(el.attribute(*a).is_some(), "{name} lacks {a}");
        }
        if let Some(t) = el.attribute("time") {
            assert!(is_seconds(t), "time {t:?}");
        }
        if let Some(t) = el.attribute("timestamp") {
            assert!(is_timestamp(t), "timestamp {t:?}");
        }
        let parent = el.parent_element().map(|p| p.tag_name().name());
        let children: Vec<&str> = el
            .children()
            .filter(roxmltree::Node::is_element)
            .map(|c| c.tag_name().name())
            .collect();
        match name {
            "testsuites" => assert!(parent.is_none()),
            "testsuite" => {
                assert_eq!(parent, Some("testsuites"));
                assert!(!children.is_empty(), "a testsuite holds testcases");
                assert!(children.iter().all(|c| *c == "testcase"));
                let cases: Vec<_> = el.children().filter(roxmltree::Node::is_element).collect();
                let with = |tag: &str| {
                    cases
                        .iter()
                        .filter(|c| {
                            c.children()
                                .filter(roxmltree::Node::is_element)
                                .any(|p| p.tag_name().name() == tag)
                        })
                        .count() as u64
                };
                let errors = with("error");
                let failures = cases
                    .iter()
                    .filter(|c| {
                        let tags: Vec<_> = c
                            .children()
                            .filter(roxmltree::Node::is_element)
                            .map(|p| p.tag_name().name())
                            .collect();
                        tags.contains(&"failure") && !tags.contains(&"error")
                    })
                    .count() as u64;
                assert_eq!(count(el, "tests"), cases.len() as u64);
                assert_eq!(count(el, "errors"), errors, "{xml}");
                assert_eq!(count(el, "failures"), failures, "{xml}");
                assert_eq!(count(el, "skipped"), with("skipped"));
                for (i, a) in ["tests", "failures", "errors", "skipped"]
                    .iter()
                    .enumerate()
                {
                    totals[i] += count(el, a);
                }
            }
            "testcase" => {
                assert_eq!(parent, Some("testsuite"));
                // skipped?, error*, failure*
                let rank = |c: &&str| match *c {
                    "skipped" => 0,
                    "error" => 1,
                    "failure" => 2,
                    other => panic!("{other} in a testcase"),
                };
                let ranks: Vec<_> = children.iter().map(rank).collect();
                assert!(ranks.is_sorted(), "{children:?}");
                assert!(children.iter().filter(|c| **c == "skipped").count() <= 1);
            }
            _ => {
                assert_eq!(parent, Some("testcase"));
                assert!(children.is_empty());
            }
        }
    }
    for (i, a) in ["tests", "failures", "errors", "skipped"]
        .iter()
        .enumerate()
    {
        assert_eq!(count(root, a), totals[i], "testsuites {a}");
    }
    xmllint(xml);
    doc
}

/// `xmllint --schema` when it is installed (argument vector, no shell).
fn xmllint(xml: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    let xsd = dir.path().join("junit.xsd");
    let file = dir.path().join("report.xml");
    std::fs::write(&xsd, JUNIT_SCHEMA).expect("write");
    std::fs::write(&file, xml).expect("write");
    match Command::new("xmllint")
        .arg("--noout")
        .arg("--schema")
        .arg(&xsd)
        .arg(&file)
        .output()
    {
        Ok(out) => assert!(
            out.status.success(),
            "xmllint: {}\n{xml}",
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(e) => eprintln!("xmllint not run ({e}); checked by the test's own rules only"),
    }
}

#[test]
fn outcomes_map_to_exit_codes() {
    assert_eq!(Outcome::of(RunStatus::Passed).exit_code(), 0);
    assert_eq!(Outcome::of(RunStatus::Failed).exit_code(), 1);
    for s in [
        RunStatus::Error,
        RunStatus::TimedOut,
        RunStatus::Cancelled,
        RunStatus::Running,
    ] {
        assert_eq!(Outcome::of(s).exit_code(), 2, "{s:?}");
    }
}

#[test]
fn reports_of_real_logs_match_both_schemas() {
    for log in [ODOO_19, ODOO_20] {
        let results = parse_results(log);
        let mut run = record(RunStatus::Failed);
        run.summary = results.summary;
        run.counts = Some(results.counts);
        run.chrome = true;
        let report = Report::new("shop", run.clone(), Some(results.clone()));
        assert_eq!(report.outcome, Outcome::Failed);
        assert_valid_json(&report);
        // The JSON reads back to the same report.
        let text = serde_json::to_string(&report).expect("JSON");
        assert_eq!(
            serde_json::from_str::<Report>(&text).expect("parse"),
            report
        );

        let xml = junit_xml("shop", &run, Some(&results));
        let doc = assert_valid_junit(&xml);
        let cases: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("testcase"))
            .collect();
        assert_eq!(cases.len(), results.tests.len());
        let suites: BTreeSet<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("testsuite"))
            .filter_map(|n| n.attribute("name"))
            .collect();
        assert!(suites.contains("odhive_tests"), "{suites:?}");
        assert!(!suites.contains("odhive"), "a finished run has no run case");
        let fail = cases
            .iter()
            .find(|c| c.attribute("name") == Some("test_fail"))
            .expect("test_fail");
        assert_eq!(fail.attribute("classname"), Some("odhive_tests.TestBasic"));
        let failure = fail
            .children()
            .find(|c| c.has_tag_name("failure"))
            .expect("failure");
        assert_eq!(failure.attribute("type"), Some("AssertionError"));
        assert!(
            failure.text().unwrap_or_default().contains("Traceback"),
            "the traceback is the element's text, newlines kept"
        );
        assert!(failure.text().unwrap_or_default().contains('\n'));
        let skipped = doc
            .descendants()
            .filter(|n| n.has_tag_name("skipped"))
            .count();
        assert_eq!(skipped as u32, results.counts.skipped);
        assert!(xml.contains("timestamp=\"2025-12-05T10:20:00\""), "{xml}");
    }
}

#[test]
fn a_passed_run_is_outcome_passed() {
    let results = parse_results(ODOO_19);
    let passed = TestResults {
        tests: results
            .tests
            .into_iter()
            .filter(|t| t.status == TestStatus::Passed)
            .collect(),
        ..TestResults::default()
    };
    let run = record(RunStatus::Passed);
    let report = Report::new("shop", run.clone(), Some(passed.clone()));
    assert_eq!(report.outcome, Outcome::Passed);
    assert_valid_json(&report);
    let xml = junit_xml("shop", &run, Some(&passed));
    let doc = assert_valid_junit(&xml);
    let root = doc.root_element();
    assert_eq!(root.attribute("failures"), Some("0"));
    assert_eq!(root.attribute("errors"), Some("0"));
    assert_eq!(root.attribute("time"), Some("12.345"));
}

#[test]
fn a_run_that_could_not_run_says_why_in_both() {
    let mut run = record(RunStatus::Error);
    run.finished_at = Some(run.started_at + 5);
    run.exit_code = None;
    run.message = Some("could not build the template: <boom> & \"more\"".into());
    let report = Report::new("shop", run.clone(), None);
    assert_eq!(report.outcome, Outcome::Error);
    assert_valid_json(&report);
    let value = serde_json::to_value(&report).expect("JSON");
    assert!(value["results"].is_null());

    let xml = junit_xml("shop", &run, None);
    let doc = assert_valid_junit(&xml);
    let error = doc
        .descendants()
        .find(|n| n.has_tag_name("error"))
        .expect("error");
    assert_eq!(
        error.attribute("message"),
        Some("could not build the template: <boom> & \"more\"")
    );
    assert_eq!(error.attribute("type"), Some("error"));
    assert_eq!(
        error
            .parent_element()
            .and_then(|c| c.attribute("classname")),
        Some("odhive")
    );

    // A timeout with partial results: the unfinished test and the run case.
    let results = parse_results(
        "2025-12-05 10:20:01,000 1 INFO db odoo.addons.shop.tests.test_a: Starting TestA.test_slow ...\n",
    );
    let mut run = record(RunStatus::TimedOut);
    run.message = None;
    let report = Report::new("shop", run.clone(), Some(results.clone()));
    assert_valid_json(&report);
    let xml = junit_xml("shop", &run, Some(&results));
    let doc = assert_valid_junit(&xml);
    let types: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("error"))
        .filter_map(|n| n.attribute("type"))
        .collect();
    assert_eq!(types, ["unfinished", "timed_out"]);
    assert!(xml.contains("the run ended without finishing (timed_out)"));
}

#[test]
fn untrusted_names_and_tracebacks_cannot_break_the_xml() {
    let nasty = "x\"/><evil a='1'>&amp;]]>\u{0}\u{7}\u{1b}[31m\u{fffe}\r\tend";
    let results = TestResults {
        tests: vec![
            TestResult {
                module: Some("shop".into()),
                class: nasty.into(),
                method: nasty.into(),
                fixture: false,
                status: TestStatus::Error,
                time_ms: Some(1500),
                reason: None,
                failures: vec![
                    Failure {
                        kind: FailureKind::Fail,
                        subtest: Some(nasty.into()),
                        message: Some(format!("AssertionError: {nasty}")),
                        traceback: format!("Traceback\n{nasty}\n"),
                        locations: Vec::new(),
                        truncated: false,
                    },
                    Failure {
                        kind: FailureKind::Error,
                        subtest: None,
                        message: Some(nasty.into()),
                        traceback: nasty.into(),
                        locations: Vec::new(),
                        truncated: true,
                    },
                ],
            },
            TestResult {
                module: None,
                class: "T".into(),
                method: "test_skip".into(),
                fixture: false,
                status: TestStatus::Skipped,
                time_ms: None,
                reason: Some(nasty.into()),
                failures: Vec::new(),
            },
        ],
        counts: crate::testrun::Counts::default(),
        summary: Some(Summary {
            failed: 1,
            errors: 1,
            total: 2,
        }),
        truncated: true,
    };
    let run = record(RunStatus::Failed);
    let report = Report::new(nasty, run.clone(), Some(results.clone()));
    assert_valid_json(&report);
    let xml = junit_xml(nasty, &run, Some(&results));
    let doc = assert_valid_junit(&xml);
    assert!(!xml.contains("<evil"));
    assert!(!xml.contains('\u{0}') && !xml.contains('\u{1b}'));
    let case = doc
        .descendants()
        .find(|n| n.has_tag_name("testcase"))
        .expect("case");
    // Values survive, with what XML can't hold replaced.
    let kept = "x\"/><evil a='1'>&amp;]]>\u{fffd}\u{fffd}\u{fffd}[31m\u{fffd}\r\tend";
    assert_eq!(case.attribute("name"), Some(kept));
    // An error and a failure on one test: error first, the test counts as
    // an error.
    let tags: Vec<_> = case
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|n| n.tag_name().name())
        .collect();
    assert_eq!(tags, ["error", "failure"]);
    // A message that is no Python name gives the element's own type.
    let error = case
        .children()
        .find(|n| n.has_tag_name("error"))
        .expect("e");
    assert_eq!(error.attribute("type"), Some("error"));
    let suites: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("testsuite"))
        .filter_map(|n| n.attribute("name"))
        .collect();
    assert_eq!(suites, ["shop", "(no module)"]);
}

#[test]
fn exception_types_are_python_names_only() {
    assert_eq!(
        exception_type("AssertionError: 1 != 2"),
        Some("AssertionError")
    );
    assert_eq!(
        exception_type("odoo.exceptions.UserError: no"),
        Some("odoo.exceptions.UserError")
    );
    assert_eq!(
        exception_type("KeyboardInterrupt"),
        Some("KeyboardInterrupt")
    );
    assert_eq!(exception_type("not a name: x"), None);
    assert_eq!(exception_type(": x"), None);
    assert_eq!(exception_type("a..b: x"), None);
}

#[test]
fn times_are_utc_seconds() {
    assert_eq!(iso_time(0), "1970-01-01T00:00:00");
    assert_eq!(iso_time(1_764_930_000_000), "2025-12-05T10:20:00");
    assert_eq!(iso_time(951_782_400_000), "2000-02-29T00:00:00");
    assert_eq!(seconds(0), "0.000");
    assert_eq!(seconds(1_234), "1.234");
    assert_eq!(seconds(60_005), "60.005");
}
