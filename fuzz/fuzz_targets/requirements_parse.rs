//! Fuzzes the requirements-file reader (module `requirements.txt` files and
//! manifest dependencies, both from repositories OdHive did not write): any
//! text must split into logical lines and classify without panicking. A
//! requirement it accepts must be a plain named one (no option, URL or
//! path) and read back as itself, as it does when a saved project is loaded.
#![no_main]

use libfuzzer_sys::fuzz_target;
use odhive_core::requirements::spec::{
    Line, MAX_SPEC_LEN, classify, logical_lines, parse_requirement,
};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let lines = logical_lines(&text);
    let count = text.lines().count();
    let mut last = 0;
    for (no, line) in &lines {
        assert!(*no >= 1 && *no <= count, "line number {no} of {count}");
        assert!(*no > last, "line numbers not increasing");
        last = *no;
        assert!(!line.is_empty());
        assert_eq!(line.trim(), line);
        check(line);
    }
    // Every raw line too, as the manifest's dependencies are checked.
    for line in text.lines() {
        check(line);
    }
});

fn check(line: &str) {
    let Line::Requirement(r) = classify(line) else {
        return;
    };
    let s = r.as_str();
    assert!(s.len() <= MAX_SPEC_LEN, "normalised requirement too long");
    assert!(!s.starts_with(['-', '.', '/', '~']));
    assert!(!s.contains("://") && !s.contains('@'));
    assert!(!s.chars().any(char::is_control));
    assert!(!r.name().is_empty());
    assert!(s.starts_with(r.name()));
    assert_eq!(
        parse_requirement(s).as_ref(),
        Ok(&r),
        "not stable when read back"
    );
}
