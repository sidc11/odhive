//! Fuzzes the `odoo.conf` reader (the `RawConfigParser` subset): any text
//! must parse or be refused without panicking. What parses must follow the
//! documented rules (no `[DEFAULT]` returned, unique sections and keys, keys
//! trimmed and lowercased, values trimmed), and single-line files written
//! back by `write` must read as the same sections.
#![no_main]

use libfuzzer_sys::fuzz_target;
use odhive_core::conf::ini::{parse, section_map, write};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let Ok(sections) = parse(&text) else {
        return;
    };
    for (i, (name, entries)) in sections.iter().enumerate() {
        assert_ne!(name, "DEFAULT");
        assert!(
            sections[..i].iter().all(|(n, _)| n != name),
            "section twice"
        );
        for (j, (key, value)) in entries.iter().enumerate() {
            assert!(!key.is_empty());
            assert_eq!(key.trim(), key);
            assert_eq!(&key.to_lowercase(), key);
            assert!(!key.contains(['=', ':', '\n']));
            assert!(!key.starts_with(['#', ';']));
            assert!(entries[..j].iter().all(|(k, _)| k != key), "key twice");
            // A value may start with the empty line of `key =` before a
            // continuation (as in configparser), never with other blanks.
            assert_eq!(value.trim_end(), value);
            for line in value.split('\n') {
                assert_eq!(line.trim(), line);
            }
        }
        let map = section_map(&sections, name).expect("listed section");
        assert_eq!(map.len(), entries.len());
    }

    let single_line = sections
        .iter()
        .all(|(_, e)| e.iter().all(|(_, v)| !v.contains('\n')));
    if single_line {
        let written = write(
            sections
                .iter()
                .map(|(n, e)| (n.as_str(), e.iter().map(|(k, v)| (k.as_str(), v.as_str())))),
        );
        assert_eq!(
            parse(&written).as_ref(),
            Ok(&sections),
            "written file differs"
        );
    }
});
