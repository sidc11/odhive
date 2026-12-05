use super::*;
use crate::testrun::{MAX_SPEC_LEN, parse_results};

const ODOO_19: &str = include_str!("../fixtures/odoo-19-tests.log");
const ODOO_20: &str = include_str!("../fixtures/odoo-20-tests.log");

fn result(module: Option<&str>, class: &str, method: &str, status: TestStatus) -> TestResult {
    TestResult {
        module: module.map(str::to_owned),
        class: class.into(),
        method: method.into(),
        fixture: method.starts_with("setUp") || method.starts_with("tearDown"),
        status,
        time_ms: None,
        reason: None,
        failures: Vec::new(),
    }
}

fn results(tests: Vec<TestResult>) -> TestResults {
    TestResults {
        tests,
        ..TestResults::default()
    }
}

fn spec(r: &TestResults) -> String {
    failed_spec(r).expect("spec").to_string()
}

#[test]
fn real_logs_rerun_only_their_failures_and_a_broken_class() {
    // test_ok passes, the tour is skipped; test_fail, test_error, the
    // failing subtests of test_values and TestBroken's setUpClass re-run.
    for log in [ODOO_19, ODOO_20] {
        let s = spec(&parse_results(log));
        assert_eq!(
            s,
            "/odhive_tests:TestBroken,/odhive_tests:TestBasic.test_error,\
             /odhive_tests:TestBasic.test_fail,/odhive_tests:TestBasic.test_values",
            "{log}"
        );
        // What OdHive builds is a spec it would accept from a user.
        assert_eq!(TagSpec::parse(&s).expect("valid").to_string(), s);
    }
}

#[test]
fn nothing_failed_or_nothing_selectable_is_an_error() {
    assert_eq!(
        failed_spec(&results(Vec::new())),
        Err(RerunError::NothingFailed)
    );
    assert_eq!(
        failed_spec(&results(vec![
            result(Some("sale"), "T", "test_a", TestStatus::Passed),
            result(Some("sale"), "T", "test_b", TestStatus::Skipped),
        ])),
        Err(RerunError::NothingFailed)
    );
    assert_eq!(
        failed_spec(&results(vec![result(
            None,
            "T",
            "test_a",
            TestStatus::Failed
        )])),
        Err(RerunError::NoModule)
    );
}

#[test]
fn unfinished_tests_nested_classes_and_module_fixtures() {
    let r = results(vec![
        // Crash mid-run: the running test is re-run.
        result(
            Some("sale"),
            "TestSale",
            "test_slow",
            TestStatus::Unfinished,
        ),
        // Odoo matches the class's own name.
        result(
            Some("sale"),
            "TestOuter.TestInner",
            "test_x",
            TestStatus::Failed,
        ),
        // A module fixture re-runs the whole module, covering its tests.
        result(Some("stock"), "test_move", "setUpModule", TestStatus::Error),
        result(Some("stock"), "TestMove", "test_a", TestStatus::Failed),
        // Without a module it can't be selected; the rest still re-runs.
        result(None, "TestX", "test_y", TestStatus::Error),
        // The same test twice is one filter.
        result(Some("sale"), "TestSale", "test_slow", TestStatus::Failed),
    ]);
    assert_eq!(
        spec(&r),
        "/sale:TestInner.test_x,/sale:TestSale.test_slow,/stock"
    );
}

#[test]
fn a_failing_class_fixture_covers_its_tests() {
    let r = results(vec![
        result(Some("sale"), "TestA", "test_1", TestStatus::Failed),
        result(Some("sale"), "TestA", "tearDownClass", TestStatus::Error),
        result(Some("sale"), "TestB", "test_2", TestStatus::Error),
    ]);
    assert_eq!(spec(&r), "/sale:TestA,/sale:TestB.test_2");
}

#[test]
fn names_a_spec_cannot_hold_are_widened_never_injected() {
    let r = results(vec![
        // A method name that is not an identifier: its class re-runs.
        result(
            Some("sale"),
            "TestA",
            "test x --load=evil",
            TestStatus::Failed,
        ),
        // A class name that is not one: the module re-runs.
        result(Some("stock"), "Test/../x", "test_a", TestStatus::Failed),
        // Not a module name: left out.
        result(Some("../etc"), "T", "test_a", TestStatus::Failed),
    ]);
    assert_eq!(spec(&r), "/sale:TestA,/stock");
}

#[test]
fn too_many_failures_widen_to_classes_then_modules() {
    // More methods than a spec holds, in few classes: classes.
    let many: Vec<TestResult> = (0..400)
        .map(|i| {
            result(
                Some("sale"),
                &format!("TestC{}", i % 3),
                &format!("test_{i}"),
                TestStatus::Failed,
            )
        })
        .collect();
    assert_eq!(
        spec(&results(many)),
        "/sale:TestC0,/sale:TestC1,/sale:TestC2"
    );

    // As many classes too: modules.
    let classes: Vec<TestResult> = (0..400)
        .map(|i| {
            result(
                Some(if i % 2 == 0 { "sale" } else { "stock" }),
                &format!("TestC{i}"),
                "test_a",
                TestStatus::Failed,
            )
        })
        .collect();
    assert_eq!(spec(&results(classes)), "/sale,/stock");

    // Long names: bytes, not only filters, widen.
    let long: Vec<TestResult> = (0..100)
        .map(|i| {
            result(
                Some("sale"),
                "TestA",
                &format!("test_{i}_{}", "x".repeat(100)),
                TestStatus::Failed,
            )
        })
        .collect();
    let s = spec(&results(long));
    assert!(s.len() <= MAX_SPEC_LEN);
    assert_eq!(s, "/sale:TestA");
}
