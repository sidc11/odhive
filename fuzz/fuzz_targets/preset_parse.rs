//! Fuzzes the preset parser, which reads untrusted files (a teammate's
//! preset, `.odhive/preset.toml` in a cloned repository): any input must
//! parse or be refused without panicking. A preset that parses must pass
//! its own checks, carry no secret, path or machine setting, write back to
//! TOML that reads as the same preset with the same import fingerprint, and
//! survive the option-schema check of the Odoo version it names.
#![no_main]

use libfuzzer_sys::fuzz_target;
use odhive_core::preset::review::{check_options, fingerprint};
use odhive_core::preset::{
    MAX_OPTIONS, MAX_PRESET_BYTES, MAX_REPOS, MAX_SECTIONS, PresetError, exclusion, parse,
    parse_bytes, to_toml, validate_git_url, validate_repo_name,
};
use odhive_core::schema;

fuzz_target!(|data: &[u8]| {
    let Ok(preset) = parse_bytes(data) else {
        return;
    };
    assert!(data.len() <= MAX_PRESET_BYTES);
    assert_eq!(preset.validate(), Ok(()));
    assert!(preset.repos.len() <= MAX_REPOS);
    assert!(preset.sections.len() <= MAX_SECTIONS);
    assert!(preset.options.len() <= MAX_OPTIONS);
    for repo in &preset.repos {
        assert!(validate_repo_name(&repo.name).is_ok());
        assert!(validate_git_url(&repo.url).is_ok());
        assert!(!repo.branch.starts_with('-'));
    }
    for (key, value) in &preset.options {
        assert_eq!(exclusion(key, value, true), None, "options.{key}");
    }
    for (section, entries) in &preset.sections {
        for (key, value) in entries {
            assert_eq!(
                exclusion(key, value, false),
                None,
                "sections.{section}.{key}"
            );
        }
    }

    match to_toml(&preset) {
        Ok(text) => {
            assert_eq!(parse(&text).as_ref(), Ok(&preset), "written preset differs");
            let name = preset.name.as_deref();
            let first = fingerprint(&preset, name).expect("fingerprint");
            let again = fingerprint(&parse(&text).expect("parse"), name).expect("fingerprint");
            assert_eq!(first, again);
        }
        // The written header can push a file at the limit over it.
        Err(PresetError::TooLarge(n)) => assert!(n > MAX_PRESET_BYTES),
        Err(e) => panic!("a parsed preset could not be written: {e}"),
    }

    let _ = check_options(&preset, &schema::bundled(preset.odoo.version));
});
