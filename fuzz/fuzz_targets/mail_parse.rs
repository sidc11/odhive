//! Fuzzes the caught-mail reader: any bytes must parse without panicking,
//! the index headline must match the full parse, its caps must hold, and no
//! decoded text may carry control characters outside the bodies.
#![no_main]

use libfuzzer_sys::fuzz_target;
use odhive_core::mail::parse::{
    MAX_INDEX_ADDRESSES, MAX_SUBJECT_CHARS, PREVIEW_CHARS, attachment, headline, parse,
};

fuzz_target!(|data: &[u8]| {
    let full = parse(data);
    let h = headline(data);
    assert!(h.subject.chars().count() <= MAX_SUBJECT_CHARS);
    assert!(h.preview.chars().count() <= PREVIEW_CHARS);
    for list in [&h.from, &h.to, &h.cc] {
        assert!(list.len() <= MAX_INDEX_ADDRESSES);
        for m in list {
            assert!(!m.address.chars().any(char::is_control));
            assert!(
                !m.name
                    .as_deref()
                    .unwrap_or("")
                    .chars()
                    .any(char::is_control)
            );
        }
    }
    assert!(!h.subject.chars().any(char::is_control));
    if !full.headers.is_empty() {
        assert_eq!(full.headline, h);
    }
    for (i, a) in full.attachment_list.iter().enumerate() {
        let got = attachment(data, i).expect("listed attachment");
        assert_eq!(got.info, *a);
        assert_eq!(got.data.len(), a.size);
    }
    assert!(attachment(data, full.attachment_list.len()).is_none());
});
