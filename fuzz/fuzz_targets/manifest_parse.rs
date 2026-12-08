//! Fuzzes the `__manifest__.py` reader, which reads files of any module in
//! an addons folder (a cloned repository, a teammate's preset): any text must
//! parse as a Python literal or be refused without panicking or running out
//! of stack, and a manifest it accepts must give requirement lines the
//! requirements check can classify.
#![no_main]

use libfuzzer_sys::fuzz_target;
use odhive_core::requirements::manifest::{Value, manifest_from_value, parse_literal};
use odhive_core::requirements::spec::classify;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let value = match parse_literal(text) {
        Ok(v) => v,
        Err(e) => {
            assert!(e.line >= 1 && e.col >= 1);
            assert!(e.line <= text.lines().count().max(1) + 1);
            assert!(!e.message.is_empty());
            return;
        }
    };
    let _ = value.truthy();
    let Ok(manifest) = manifest_from_value(&value) else {
        assert!(!matches!(value, Value::Dict(_)) || value.get("external_dependencies").is_some());
        return;
    };
    assert!(matches!(value, Value::Dict(_)));
    assert_eq!(
        manifest.installable,
        value.get("installable").is_none_or(Value::truthy)
    );
    for dep in &manifest.python_dependencies {
        let _ = classify(dep);
    }
});
