//! Fuzzes the mail catcher's SMTP conversation: any input, split anywhere,
//! must give the same outputs as when fed at once, without panicking, with
//! memory bounded by the line and message limits.
#![no_main]

use libfuzzer_sys::fuzz_target;
use odhive_core::mail::smtp::{Limits, MAX_LINE, Output, Session};

const LIMITS: Limits = Limits {
    max_message_bytes: 4096,
    max_recipients: 4,
};

fuzz_target!(|data: &[u8]| {
    // The first byte picks a chunk size for the split run.
    let Some((&chunk, input)) = data.split_first() else {
        return;
    };
    let chunk = usize::from(chunk).max(1);

    let mut whole = Session::new(LIMITS);
    let mut expected = Vec::new();
    whole.feed(input, &mut expected);

    let mut split = Session::new(LIMITS);
    let mut got = Vec::new();
    for part in input.chunks(chunk) {
        split.feed(part, &mut got);
        assert!(split.buffered() <= MAX_LINE + LIMITS.max_message_bytes as usize + 2);
    }
    assert_eq!(expected, got, "split input changed the conversation");
    assert_eq!(whole.is_closed(), split.is_closed());

    let mut closes = 0;
    for o in &expected {
        match o {
            Output::Reply(r) => {
                assert!(r.ends_with("\r\n") && r.len() >= 5);
                assert!(r.as_bytes()[..3].iter().all(u8::is_ascii_digit));
            }
            Output::Deliver(m) => {
                assert!(m.data.len() as u64 <= LIMITS.max_message_bytes);
                assert!(!m.to.is_empty() && m.to.len() <= LIMITS.max_recipients);
                assert!(m.data.is_empty() || m.data.ends_with(b"\r\n"));
            }
            Output::Close => closes += 1,
        }
    }
    assert!(closes <= 1);
    assert!(closes == 0 || matches!(expected.last(), Some(Output::Close)));
});
