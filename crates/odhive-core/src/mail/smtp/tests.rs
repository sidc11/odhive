use proptest::prelude::*;

use super::*;

const LIMITS: Limits = Limits {
    max_message_bytes: 200,
    max_recipients: 3,
};

fn run(session: &mut Session, input: &[u8]) -> Vec<Output> {
    let mut out = Vec::new();
    session.feed(input, &mut out);
    out
}

fn talk(input: &[u8]) -> Vec<Output> {
    run(&mut Session::new(LIMITS), input)
}

/// The reply codes (first three characters of every reply line's last line).
fn codes(out: &[Output]) -> Vec<String> {
    out.iter()
        .map(|o| match o {
            Output::Reply(r) => {
                let last = r.trim_end().lines().last().unwrap_or_default();
                last[..3].to_owned()
            }
            Output::Deliver(_) => "deliver".to_owned(),
            Output::Close => "close".to_owned(),
        })
        .collect()
}

fn delivered(out: &[Output]) -> Vec<&Envelope> {
    out.iter()
        .filter_map(|o| match o {
            Output::Deliver(e) => Some(e),
            _ => None,
        })
        .collect()
}

const ODOO: &[u8] = b"ehlo shop\r\nmail FROM:<admin@example.com> size=40\r\nrcpt TO:<a@example.com>\r\nrcpt TO:<bcc@example.com>\r\ndata\r\nSubject: Hi\r\n\r\nHello\r\n..dot\r\n.\r\nquit\r\n";

#[test]
fn greeting_says_nothing_is_relayed() {
    let g = Session::greeting();
    assert!(g.starts_with("220 ") && g.ends_with("\r\n") && g.contains("nothing is relayed"));
}

#[test]
fn an_odoo_conversation_delivers_one_message() {
    let out = talk(ODOO);
    assert_eq!(
        codes(&out),
        ["250", "250", "250", "250", "354", "deliver", "221", "close"]
    );
    let Output::Reply(ehlo) = &out[0] else {
        panic!("ehlo reply")
    };
    assert_eq!(
        ehlo,
        "250-odhive Hello\r\n250-SIZE 200\r\n250-8BITMIME\r\n250-PIPELINING\r\n250 AUTH PLAIN LOGIN\r\n"
    );
    let mail = delivered(&out);
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].from, "admin@example.com");
    assert_eq!(mail[0].to, ["a@example.com", "bcc@example.com"]);
    assert_eq!(mail[0].data, b"Subject: Hi\r\n\r\nHello\r\n.dot\r\n");
}

#[test]
fn byte_by_byte_input_gives_the_same_outputs() {
    let mut s = Session::new(LIMITS);
    let mut out = Vec::new();
    for b in ODOO {
        s.feed(std::slice::from_ref(b), &mut out);
    }
    assert_eq!(out, talk(ODOO));
    assert!(s.is_closed());
}

#[test]
fn pipelined_messages_are_answered_in_order() {
    let mut input = b"EHLO x\r\n".to_vec();
    for i in 0..3 {
        input.extend_from_slice(
            format!("MAIL FROM:<s{i}@x>\r\nRCPT TO:<r{i}@x>\r\nDATA\r\nbody {i}\r\n.\r\n")
                .as_bytes(),
        );
    }
    input.extend_from_slice(b"QUIT\r\n");
    let out = talk(&input);
    assert_eq!(
        codes(&out),
        [
            "250", "250", "250", "354", "deliver", "250", "250", "354", "deliver", "250", "250",
            "354", "deliver", "221", "close"
        ]
    );
    let mail = delivered(&out);
    for (i, m) in mail.iter().enumerate() {
        assert_eq!(m.from, format!("s{i}@x"));
        assert_eq!(m.data, format!("body {i}\r\n").as_bytes());
    }
}

#[test]
fn bare_newlines_are_read_as_crlf() {
    let out = talk(b"HELO x\nMAIL FROM:<>\nRCPT TO:<a@x>\nDATA\none\ntwo\n.\n");
    let mail = delivered(&out);
    assert_eq!(mail[0].from, "");
    assert_eq!(mail[0].data, b"one\r\ntwo\r\n");
}

#[test]
fn input_after_quit_is_ignored() {
    let out = talk(b"HELO x\r\nQUIT\r\nNOOP\r\nMAIL FROM:<a@x>\r\n");
    assert_eq!(codes(&out), ["250", "221", "close"]);
}

#[test]
fn size_declared_too_big_is_refused_at_mail_from() {
    let out = talk(b"EHLO x\r\nMAIL FROM:<a@x> SIZE=201\r\nMAIL FROM:<a@x> SIZE=200\r\n");
    assert_eq!(codes(&out), ["250", "552", "250"]);
    assert_eq!(
        codes(&talk(b"EHLO x\r\nMAIL FROM:<a@x> SIZE=lots\r\n")),
        ["250", "501"]
    );
}

#[test]
fn oversized_data_is_dropped_and_refused_and_the_session_goes_on() {
    let mut s = Session::new(LIMITS);
    let mut out = run(
        &mut s,
        b"EHLO x\r\nMAIL FROM:<a@x>\r\nRCPT TO:<b@x>\r\nDATA\r\n",
    );
    // Many lines, together past the limit.
    for _ in 0..50 {
        out.extend(run(&mut s, b"0123456789\r\n"));
        assert!(s.buffered() <= 202, "{}", s.buffered());
    }
    out.extend(run(&mut s, b".\r\n"));
    assert_eq!(codes(&out), ["250", "250", "250", "354", "552"]);
    // The transaction is gone; a new one works.
    let next = run(
        &mut s,
        b"RCPT TO:<b@x>\r\nMAIL FROM:<a@x>\r\nRCPT TO:<b@x>\r\nDATA\r\nok\r\n.\r\n",
    );
    assert_eq!(codes(&next), ["503", "250", "250", "354", "deliver"]);
}

#[test]
fn one_huge_data_line_is_never_buffered() {
    let mut s = Session::new(LIMITS);
    let mut out = run(
        &mut s,
        b"EHLO x\r\nMAIL FROM:<a@x>\r\nRCPT TO:<b@x>\r\nDATA\r\n",
    );
    for _ in 0..1000 {
        out.extend(run(&mut s, &[b'x'; 1024]));
        assert!(s.buffered() <= 202);
    }
    // ".\r\n" right after the huge line's end closes the message.
    out.extend(run(&mut s, b"\r\n.\r\nNOOP\r\n"));
    assert_eq!(codes(&out), ["250", "250", "250", "354", "552", "250"]);
}

#[test]
fn a_message_of_exactly_the_limit_is_kept() {
    // 198 bytes + CRLF = 200.
    let line = vec![b'a'; 198];
    let mut input = b"EHLO x\r\nMAIL FROM:<a@x>\r\nRCPT TO:<b@x>\r\nDATA\r\n".to_vec();
    input.extend_from_slice(&line);
    input.extend_from_slice(b"\r\n.\r\n");
    let out = talk(&input);
    assert_eq!(delivered(&out)[0].data.len(), 200);
    input.insert(input.len() - 5, b'a');
    assert_eq!(codes(&talk(&input)).last().map(String::as_str), Some("552"));
}

#[test]
fn overlong_command_lines_are_refused() {
    let mut input = b"EHLO ".to_vec();
    input.extend(vec![b'x'; MAX_LINE]);
    input.extend_from_slice(b"\r\nNOOP\r\n");
    let mut s = Session::new(LIMITS);
    let out = run(&mut s, &input);
    assert_eq!(codes(&out), ["500", "250"]);
    assert_eq!(s.buffered(), 0);
    // Exactly at the limit (with CRLF) is fine.
    let mut ok = b"HELO ".to_vec();
    ok.extend(vec![b'x'; MAX_LINE - 7]);
    ok.extend_from_slice(b"\r\n");
    assert_eq!(ok.len(), MAX_LINE);
    assert_eq!(codes(&talk(&ok)), ["250"]);
}

#[test]
fn malformed_commands_are_refused() {
    let cases: &[(&[u8], &[&str])] = &[
        (b"MAIL FROM:<a@x>\r\n", &["503"]),
        (b"EHLO\r\n", &["501"]),
        (b"EHLO x\r\nRCPT TO:<a@x>\r\n", &["250", "503"]),
        (b"EHLO x\r\nDATA\r\n", &["250", "503"]),
        (
            b"EHLO x\r\nMAIL FROM:<a@x>\r\nDATA\r\n",
            &["250", "250", "503"],
        ),
        (b"EHLO x\r\nMAIL a@x\r\n", &["250", "501"]),
        (b"EHLO x\r\nMAIL FROM:a@x\r\n", &["250", "501"]),
        (b"EHLO x\r\nMAIL FROM:<a@x\r\n", &["250", "501"]),
        (b"EHLO x\r\nMAIL FROM:<a b@x>\r\n", &["250", "501"]),
        (b"EHLO x\r\nMAIL FROM:<a\x01@x>\r\n", &["250", "501"]),
        (b"EHLO x\r\nMAIL FROM:<a@x>junk\r\n", &["250", "501"]),
        (
            b"EHLO x\r\nMAIL FROM:<a@x>\r\nMAIL FROM:<a@x>\r\n",
            &["250", "250", "503"],
        ),
        (
            b"EHLO x\r\nMAIL FROM:<a@x>\r\nRCPT TO:<>\r\n",
            &["250", "250", "501"],
        ),
        (
            b"EHLO x\r\nMAIL FROM:<a@x>\r\nRCPT TO:<b@x>\r\nDATA now\r\n",
            &["250", "250", "250", "501"],
        ),
        (b"\r\n", &["500"]),
        (b"FROB\r\n", &["500"]),
        (b"\xff\xfe\x00garbage\r\n", &["500"]),
        (b"STARTTLS\r\n", &["502"]),
        (b"VRFY root\r\nEXPN all\r\nTURN\r\nBDAT 10\r\n", &["502"; 4]),
        (b"HELP\r\nNOOP\r\nRSET\r\n", &["214", "250", "250"]),
    ];
    for (input, want) in cases {
        assert_eq!(
            codes(&talk(input)),
            *want,
            "{}",
            String::from_utf8_lossy(input)
        );
    }
    // Long addresses are refused.
    let long = format!("EHLO x\r\nMAIL FROM:<{}@x>\r\n", "a".repeat(MAX_PATH));
    assert_eq!(codes(&talk(long.as_bytes())), ["250", "501"]);
}

#[test]
fn rset_and_ehlo_drop_the_transaction() {
    let out = talk(
        b"EHLO x\r\nMAIL FROM:<a@x>\r\nRCPT TO:<b@x>\r\nRSET\r\nDATA\r\nEHLO y\r\nMAIL FROM:<c@x>\r\n",
    );
    assert_eq!(
        codes(&out),
        ["250", "250", "250", "250", "503", "250", "250"]
    );
}

#[test]
fn recipients_past_the_limit_get_a_temporary_refusal() {
    let out = talk(
        b"EHLO x\r\nMAIL FROM:<a@x>\r\nRCPT TO:<1@x>\r\nRCPT TO:<2@x>\r\nRCPT TO:<3@x>\r\nRCPT TO:<4@x>\r\nDATA\r\nhi\r\n.\r\n",
    );
    assert_eq!(
        codes(&out),
        ["250", "250", "250", "250", "250", "452", "354", "deliver"]
    );
    assert_eq!(delivered(&out)[0].to, ["1@x", "2@x", "3@x"]);
}

#[test]
fn any_auth_is_accepted_and_nothing_of_it_is_kept() {
    let cases: &[(&[u8], &[&str])] = &[
        (
            b"EHLO x\r\nAUTH PLAIN AGFkbWluAHNlY3JldA==\r\n",
            &["250", "235"],
        ),
        (
            b"EHLO x\r\nAUTH PLAIN\r\nAGFkbWluAHNlY3JldA==\r\n",
            &["250", "334", "235"],
        ),
        (
            b"EHLO x\r\nAUTH login\r\nYWRtaW4=\r\nc2VjcmV0\r\n",
            &["250", "334", "334", "235"],
        ),
        (
            b"EHLO x\r\nAUTH LOGIN YWRtaW4=\r\nc2VjcmV0\r\n",
            &["250", "334", "235"],
        ),
        (
            b"EHLO x\r\nAUTH LOGIN\r\n*\r\nNOOP\r\n",
            &["250", "334", "501", "250"],
        ),
        (b"EHLO x\r\nAUTH PLAIN *\r\n", &["250", "501"]),
        (b"EHLO x\r\nAUTH CRAM-MD5\r\n", &["250", "504"]),
        (b"AUTH PLAIN AAAA\r\n", &["503"]),
        (
            b"EHLO x\r\nAUTH PLAIN AAAA\r\nAUTH PLAIN AAAA\r\n",
            &["250", "235", "503"],
        ),
        (
            b"EHLO x\r\nMAIL FROM:<a@x>\r\nAUTH PLAIN AAAA\r\n",
            &["250", "250", "503"],
        ),
    ];
    for (input, want) in cases {
        assert_eq!(
            codes(&talk(input)),
            *want,
            "{}",
            String::from_utf8_lossy(input)
        );
    }
    // A credential line that looks like a command is not run as one.
    let out = talk(b"EHLO x\r\nAUTH LOGIN\r\nQUIT\r\nQUIT\r\nNOOP\r\n");
    assert_eq!(codes(&out), ["250", "334", "334", "235", "250"]);
    // Nothing in the session holds the secret afterwards.
    let mut s = Session::new(LIMITS);
    run(&mut s, b"EHLO x\r\nAUTH PLAIN\r\nAGFkbWluAHNlY3JldA==\r\n");
    assert!(!format!("{s:?}").contains("AGFkbWlu"));
    assert_eq!(s.buffered(), 0);
}

#[test]
fn an_overlong_credential_line_ends_the_auth_exchange() {
    let mut input = b"EHLO x\r\nAUTH PLAIN\r\n".to_vec();
    input.extend(vec![b'A'; MAX_LINE * 2]);
    input.extend_from_slice(b"\r\nNOOP\r\n");
    assert_eq!(codes(&talk(&input)), ["250", "334", "500", "250"]);
}

#[test]
fn too_many_errors_close_the_connection() {
    let input = b"FROB\r\n".repeat(MAX_ERRORS as usize + 5);
    let out = talk(&input);
    assert_eq!(out.len(), MAX_ERRORS as usize + 2);
    assert_eq!(out.last(), Some(&Output::Close));
    assert!(matches!(&out[out.len() - 2], Output::Reply(r) if r.starts_with("421")));
}

#[test]
fn limits_follow_the_project_settings() {
    let s = super::super::MailSettings {
        max_message_mb: 3,
        ..super::super::MailSettings::default()
    };
    let l = Limits::from_settings(&s);
    assert_eq!(l.max_message_bytes, 3 * 1024 * 1024);
    assert_eq!(l.max_recipients, super::super::MAX_RECIPIENTS);
}

proptest! {
    #[test]
    fn any_split_gives_the_same_outputs(cuts in prop::collection::vec(0..ODOO.len(), 0..12)) {
        let mut cuts = cuts;
        cuts.sort_unstable();
        let mut s = Session::new(LIMITS);
        let mut out = Vec::new();
        let mut start = 0;
        for c in cuts.into_iter().chain([ODOO.len()]) {
            s.feed(&ODOO[start..c], &mut out);
            start = c;
        }
        prop_assert_eq!(out, talk(ODOO));
    }

    #[test]
    fn any_input_stays_bounded(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let mut s = Session::new(LIMITS);
        let mut out = Vec::new();
        s.feed(&input, &mut out);
        prop_assert!(s.buffered() <= MAX_LINE + 202);
        for o in &out {
            match o {
                Output::Reply(r) => prop_assert!(r.ends_with("\r\n")),
                Output::Deliver(e) => {
                    prop_assert!(e.data.len() as u64 <= LIMITS.max_message_bytes);
                    prop_assert!(!e.to.is_empty() && e.to.len() <= LIMITS.max_recipients);
                }
                Output::Close => {}
            }
        }
    }
}

/// What a browser sends when a web page posts to the catcher's port
/// (`fetch(…, {mode: "no-cors", method: "POST", body})`): the SMTP lines in
/// the body must never be read.
const BROWSER_POST: &[u8] = b"POST / HTTP/1.1\r\nHost: 127.0.0.1:1025\r\nContent-Type: text/plain\r\nContent-Length: 99\r\n\r\nEHLO x\r\nMAIL FROM:<a@evil.test>\r\nRCPT TO:<b@x>\r\nDATA\r\nSubject: injected\r\n\r\nhi\r\n.\r\nQUIT\r\n";

#[test]
fn an_http_request_closes_the_connection_and_nothing_is_kept() {
    let out = talk(BROWSER_POST);
    assert_eq!(codes(&out), ["421", "close"]);
    assert_eq!(out[0], Output::Reply(REPLY_HTTP.to_owned()));
    assert!(delivered(&out).is_empty());
}

#[test]
fn http_lines_close_the_connection_after_a_greeting_too() {
    for line in [
        "get /index.html HTTP/1.0",
        "OPTIONS * HTTP/1.1",
        "CONNECT example.com:443 HTTP/1.1",
        "Host: localhost",
        "content-type: text/plain",
        "FROB / http/2",
    ] {
        let input = format!("EHLO x\r\n{line}\r\nMAIL FROM:<a@x>\r\n");
        assert_eq!(
            codes(&talk(input.as_bytes())),
            ["250", "421", "close"],
            "{line}"
        );
    }
}

#[test]
fn smtp_lines_are_not_mistaken_for_http() {
    let out = talk(b"EHLO http.example\r\nMAIL FROM:<http@x> BODY=8BITMIME\r\nRCPT TO:<get@post.test>\r\nNOOP HTTP\r\nHELP\r\nFROB \xc3\xa9\xc3\xa9\xc3\xa9\r\n");
    assert_eq!(codes(&out), ["250", "250", "250", "250", "214", "500"]);
}
