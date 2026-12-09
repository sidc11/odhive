use super::*;

const ODOO_19: &str = include_str!("../fixtures/odoo-19-tests.log");
const ODOO_20: &str = include_str!("../fixtures/odoo-20-tests.log");

const DB: &str = "odhive_test_0123456789abcdef";

fn line(time: &str, level: &str, logger: &str, msg: &str) -> String {
    format!("2026-12-05 10:00:{time} 7 {level} {DB} {logger}: {msg}")
}

fn find<'a>(r: &'a TestResults, class: &str, method: &str) -> &'a TestResult {
    r.tests
        .iter()
        .find(|t| t.class == class && t.method == method)
        .unwrap_or_else(|| panic!("no {class}.{method} in {:#?}", r.tests))
}

#[test]
fn odoo_19_and_20_logs_give_one_result_per_test_matching_the_summary() {
    for (log, total) in [(ODOO_19, 5), (ODOO_20, 6)] {
        let r = parse_results(log);
        assert_eq!(
            r.summary,
            Some(Summary {
                failed: 3,
                errors: 2,
                total
            })
        );
        assert_eq!(r.matches_summary(), Some(true), "{:#?}", r.counts);
        assert!(!r.truncated);
        let passed = if total == 6 { 2 } else { 1 };
        assert_eq!(
            r.counts,
            Counts {
                total,
                failed: 3,
                errors: 2,
                skipped: 1,
                passed,
                unfinished: 0,
            }
        );

        let ok = find(&r, "TestBasic", "test_ok");
        assert_eq!(ok.module.as_deref(), Some("odhive_tests"));
        assert_eq!(ok.status, TestStatus::Passed);
        assert_eq!(ok.time_ms, Some(150));
        assert!(ok.failures.is_empty());

        let fail = find(&r, "TestBasic", "test_fail");
        assert_eq!(fail.status, TestStatus::Failed);
        assert_eq!(fail.time_ms, Some(150));
        let [f] = fail.failures.as_slice() else {
            panic!("{fail:#?}")
        };
        assert_eq!(f.kind, FailureKind::Fail);
        assert_eq!(f.message.as_deref(), Some("AssertionError: 1 != 2"));
        assert!(
            f.traceback
                .starts_with("Traceback (most recent call last):")
        );
        assert!(f.traceback.ends_with("AssertionError: 1 != 2"));
        assert_eq!(
            f.locations,
            [Location {
                path: "/home/dev/work/addons/odhive_tests/tests/test_basic.py".into(),
                line: 12,
                function: Some("test_fail".into()),
            }]
        );

        let error = find(&r, "TestBasic", "test_error");
        assert_eq!(error.status, TestStatus::Error);
        assert_eq!(
            error.failures[0].message.as_deref(),
            Some("ZeroDivisionError: division by zero")
        );

        let values = find(&r, "TestBasic", "test_values");
        assert_eq!(values.status, TestStatus::Failed);
        let subtests: Vec<_> = values
            .failures
            .iter()
            .map(|f| f.subtest.as_deref())
            .collect();
        assert_eq!(subtests, [Some("(value=2)"), Some("(value=3)")]);

        let broken = find(&r, "TestBroken", "setUpClass");
        assert!(broken.fixture);
        assert_eq!(broken.module.as_deref(), Some("odhive_tests"));
        assert_eq!(broken.status, TestStatus::Error);
        assert_eq!(
            broken.failures[0].locations[0].function.as_deref(),
            Some("setUpClass")
        );
        // The fixture error ends the time of the test before it.
        assert_eq!(values.time_ms, Some(210));

        let tour = find(&r, "TestTour", "test_tour");
        assert_eq!(tour.status, TestStatus::Skipped);
        assert_eq!(tour.reason.as_deref(), Some("Chrome executable not found"));
        assert!(!tour.fixture);

        // Results in the order they started (or failed, for fixtures).
        let order: Vec<_> = r.tests.iter().map(|t| t.method.as_str()).collect();
        assert_eq!(
            &order[..6],
            [
                "test_ok",
                "test_fail",
                "test_error",
                "test_values",
                "setUpClass",
                "test_tour"
            ]
        );
    }
    // A nested class keeps its qualified name.
    let r = parse_results(ODOO_20);
    let inner = find(&r, "TestOuter.TestInner", "test_inner");
    assert_eq!(inner.status, TestStatus::Passed);
    assert_eq!(inner.time_ms, Some(400), "ends at the stats line");
}

#[test]
fn streaming_gives_the_same_results_as_the_whole_text() {
    for log in [ODOO_19, ODOO_20] {
        let mut p = ResultParser::new();
        for l in log.split_inclusive('\n') {
            p.push(l);
        }
        assert_eq!(p.finish(), parse_results(log));
    }
}

#[test]
fn a_run_that_ends_without_a_summary_leaves_its_test_unfinished() {
    let log = [
        line(
            "01,000",
            "INFO",
            "odoo.addons.m.tests.t",
            "Starting T.test_a ...",
        ),
        line(
            "01,500",
            "INFO",
            "odoo.addons.m.tests.t",
            "Starting T.test_b ...",
        ),
        "Traceback (most recent call last):".into(),
        "MemoryError".into(),
    ]
    .join("\n");
    let r = parse_results(&log);
    assert_eq!(r.summary, None);
    assert_eq!(r.matches_summary(), None);
    assert_eq!(find(&r, "T", "test_a").status, TestStatus::Passed);
    let b = find(&r, "T", "test_b");
    assert_eq!(b.status, TestStatus::Unfinished);
    assert_eq!(b.time_ms, None);
    assert_eq!(
        r.counts,
        Counts {
            total: 2,
            passed: 1,
            unfinished: 1,
            ..Counts::default()
        }
    );

    // A test that already failed stays failed.
    let log = [
        line(
            "01,000",
            "INFO",
            "odoo.addons.m.tests.t",
            "Starting T.test_a ...",
        ),
        line("01,100", "ERROR", "odoo.addons.m.tests.t", "FAIL: T.test_a"),
    ]
    .join("\n");
    let r = parse_results(&log);
    assert_eq!(find(&r, "T", "test_a").status, TestStatus::Failed);
    assert_eq!(r.counts.unfinished, 0);
}

#[test]
fn an_error_after_a_failure_makes_the_test_an_error() {
    let log = [
        line(
            "01,000",
            "INFO",
            "odoo.addons.m.tests.t",
            "Starting T.test_a ...",
        ),
        line(
            "01,100",
            "ERROR",
            "odoo.addons.m.tests.t",
            "FAIL: Subtest T.test_a [check] (i=1)",
        ),
        line(
            "01,200",
            "ERROR",
            "odoo.addons.m.tests.t",
            "ERROR: T.test_a",
        ),
        line(
            "01,300",
            "INFO",
            "odoo.service.server",
            &format!("1 failed, 1 error(s) of 1 tests when loading database '{DB}'"),
        ),
    ]
    .join("\n");
    let r = parse_results(&log);
    let a = find(&r, "T", "test_a");
    assert_eq!(a.status, TestStatus::Error);
    assert_eq!(a.failures[0].subtest.as_deref(), Some("[check] (i=1)"));
    assert_eq!(a.failures[1].subtest, None);
    assert_eq!(r.matches_summary(), Some(true));
    assert_eq!(r.counts.passed, 0);
}

#[test]
fn module_fixtures_and_skipped_classes_are_kept_apart_from_tests() {
    let log = [
        line(
            "01,000",
            "ERROR",
            "odoo.tests.suite",
            "ERROR: setUpModule (odoo.addons.m.tests.test_x)",
        ),
        line(
            "01,100",
            "INFO",
            "odoo.tests.suite",
            "skipped setUpClass (odoo.addons.m.tests.test_y.TestY) : not today",
        ),
    ]
    .join("\n");
    let r = parse_results(&log);
    let module = find(&r, "test_x", "setUpModule");
    assert!(module.fixture);
    assert_eq!(module.module.as_deref(), Some("m"));
    let class = find(&r, "TestY", "setUpClass");
    assert_eq!(class.status, TestStatus::Skipped);
    assert_eq!(class.reason.as_deref(), Some("not today"));
    assert_eq!(
        r.counts,
        Counts {
            errors: 1,
            ..Counts::default()
        },
        "fixtures are not tests"
    );
}

#[test]
fn lines_that_only_look_like_tests_are_ignored() {
    let log = [
        // Not a record: printed text.
        "Starting T.test_a ...".to_owned(),
        // No method, spaces in the class, an unknown fixture.
        line("01,000", "INFO", "odoo.addons.m.tests.t", "Starting T ..."),
        line(
            "01,000",
            "INFO",
            "odoo.addons.m.tests.t",
            "Starting a b.c ...",
        ),
        line(
            "01,000",
            "INFO",
            "odoo.addons.m.tests.t",
            "Starting T.test-a ...",
        ),
        line(
            "01,000",
            "ERROR",
            "odoo.tests.suite",
            "ERROR: setUpEverything (odoo.addons.m.tests.t.T)",
        ),
        // A logger that is not an addon's: no module.
        line("01,000", "INFO", "tests.t", "Starting T.test_b ..."),
        // A module name Odoo would never load.
        line(
            "01,000",
            "INFO",
            "odoo.addons.Bad-Name.tests",
            "Starting T.test_c ...",
        ),
    ]
    .join("\n");
    let r = parse_results(&log);
    let methods: Vec<_> = r.tests.iter().map(|t| t.method.as_str()).collect();
    assert_eq!(methods, ["test_b", "test_c"]);
    assert!(r.tests.iter().all(|t| t.module.is_none()));
    // The unknown fixture's error is still counted: Odoo counts it.
    assert_eq!(r.counts.errors, 1);
    assert_eq!(r.counts.total, 2);
}

#[test]
fn a_failure_without_its_start_is_kept_but_not_counted_as_a_test() {
    let log = line("01,000", "ERROR", "odoo.addons.m.tests.t", "FAIL: T.test_a");
    let r = parse_results(&log);
    assert_eq!(find(&r, "T", "test_a").status, TestStatus::Failed);
    assert_eq!(
        r.counts,
        Counts {
            failed: 1,
            ..Counts::default()
        }
    );
}

#[test]
fn names_tracebacks_and_lists_are_capped() {
    let long = "x".repeat(MAX_NAME_BYTES * 2);
    let mut log = vec![line(
        "01,000",
        "INFO",
        "odoo.addons.m.tests.t",
        &format!("Starting {long}.test_a ..."),
    )];
    for i in 0..=MAX_FAILURES {
        log.push(line(
            "01,000",
            "ERROR",
            "odoo.addons.m.tests.t",
            &format!("FAIL: Subtest {long}.test_a (i={i}) {long}"),
        ));
        log.push("Traceback (most recent call last):".into());
        log.push("y".repeat(MAX_TRACEBACK_BYTES));
    }
    let r = parse_results(&log.join("\n"));
    let [t] = r.tests.as_slice() else {
        panic!("{:#?}", r.tests)
    };
    assert_eq!(t.class.len(), MAX_NAME_BYTES);
    assert_eq!(t.failures.len(), MAX_FAILURES);
    assert!(t.failures.iter().all(|f| {
        f.truncated
            && f.traceback.len() <= MAX_TRACEBACK_BYTES
            && f.subtest
                .as_ref()
                .is_some_and(|s| s.len() <= MAX_NAME_BYTES)
    }));
    assert!(r.truncated);
    assert_eq!(r.counts.failed, u32::try_from(MAX_FAILURES).unwrap() + 1);
}

#[test]
fn results_past_the_cap_are_still_counted() {
    let mut p = ResultParser::new();
    for i in 0..=MAX_RESULTS {
        p.push(&line(
            "01,000",
            "INFO",
            "odoo.addons.m.tests.t",
            &format!("Starting T.test_{i} ..."),
        ));
    }
    p.push(&line(
        "02,000",
        "INFO",
        "odoo.service.server",
        &format!(
            "0 failed, 0 error(s) of {} tests when loading database '{DB}'",
            MAX_RESULTS + 1
        ),
    ));
    let r = p.finish();
    assert_eq!(r.tests.len(), MAX_RESULTS);
    assert!(r.truncated);
    assert_eq!(r.matches_summary(), Some(true));
}

#[test]
fn names_are_cut_at_a_character_boundary() {
    assert_eq!(cap("ééé", 3), "é");
    assert_eq!(cap("abc", 10), "abc");
}

#[test]
fn results_round_trip_through_json() {
    let r = parse_results(ODOO_19);
    let json = serde_json::to_string(&r).expect("json");
    let back: TestResults = serde_json::from_str(&json).expect("back");
    assert_eq!(back, r);
}

#[test]
fn a_line_ending_in_several_carriage_returns_reads_the_same_streamed() {
    // Fuzz finding (M23 · 23.2): `str::lines` takes one `\r` with the `\n`,
    // the line-by-line feed kept the other and read the header as a
    // traceback line of the failure before.
    let text = "2027-12-05 10:00:03,003 4 ERROR o c: FAIL: c.t\n\
                2027-12-05 10:00:03,003 2 ERROR f o:\r\r\n";
    let whole = parse_results(text);
    let mut parser = ResultParser::new();
    for l in text.split_inclusive('\n') {
        parser.push(l);
    }
    assert_eq!(parser.finish(), whole);
    assert_eq!(whole.tests[0].failures[0].traceback, "");
}
