//! Fuzzes the per-test result parser of the test runner: any output must
//! parse without panicking, stay within the documented caps, give the same
//! results fed line by line or as one text, and count tests the way the
//! results say.
#![no_main]

use libfuzzer_sys::fuzz_target;
use odhive_core::testrun::results::{
    MAX_FAILURE_LOCATIONS, MAX_FAILURES, MAX_NAME_BYTES, MAX_RESULTS, MAX_TRACEBACK_BYTES,
    ResultParser, TestStatus, parse_results,
};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let results = parse_results(&text);

    let mut parser = ResultParser::new();
    for line in text.split_inclusive('\n') {
        parser.push(line);
    }
    assert_eq!(
        results,
        parser.finish(),
        "streaming and whole-text parsing differ"
    );

    assert!(results.tests.len() <= MAX_RESULTS);
    let c = results.counts;
    assert!(c.passed + c.skipped + c.unfinished <= c.total);
    let count = |s: TestStatus| {
        results
            .tests
            .iter()
            .filter(|t| !t.fixture && t.status == s)
            .count()
    };
    if !results.truncated {
        assert_eq!(count(TestStatus::Passed), c.passed as usize);
        assert_eq!(count(TestStatus::Unfinished), c.unfinished as usize);
        assert!(count(TestStatus::Skipped) >= c.skipped as usize);
    }
    if results.summary.is_some() {
        assert_eq!(c.unfinished, 0);
    }
    for t in &results.tests {
        assert!(!t.class.is_empty() && !t.method.is_empty());
        assert!(t.class.len() <= MAX_NAME_BYTES && t.method.len() <= MAX_NAME_BYTES);
        assert!(t.reason.as_ref().is_none_or(|r| r.len() <= MAX_NAME_BYTES));
        assert!(t.failures.len() <= MAX_FAILURES);
        assert!(
            t.failures.is_empty() || matches!(t.status, TestStatus::Failed | TestStatus::Error)
        );
        for f in &t.failures {
            assert!(f.traceback.len() <= MAX_TRACEBACK_BYTES);
            assert!(f.locations.len() <= MAX_FAILURE_LOCATIONS);
            assert!(f.subtest.as_ref().is_none_or(|s| s.len() <= MAX_NAME_BYTES));
        }
    }
    assert!(serde_json::to_string(&results).is_ok());
});
