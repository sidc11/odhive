use super::*;

const ODOO_MAIL: &str = "Return-Path: <odoo@shop.test>\r\n\
Delivered-To: admin@shop.test\r\n\
Delivered-To: hidden@bcc.test\r\n\
From: \"My Company\" <odoo@shop.test>\r\n\
To: =?utf-8?q?J=C3=BCrgen?= <admin@shop.test>, b@x.test\r\n\
Cc: c@x.test\r\n\
Reply-To: reply@shop.test\r\n\
Subject: =?utf-8?b?UGFzc3dvcmQgcmVzZXQg4pyT?=\r\n\
Message-Id: <1@shop.test>\r\n\
Date: Wed, 02 Dec 2026 10:00:00 +0100\r\n\
X-Long: one\r\n two\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"outer\"\r\n\
\r\n\
--outer\r\n\
Content-Type: multipart/alternative; boundary=\"alt\"\r\n\
\r\n\
--alt\r\n\
Content-Type: text/plain; charset=iso-8859-1\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
Hello J=FCrgen,\r\n\
\r\n\
   reset   your password.\r\n\
--alt\r\n\
Content-Type: text/html; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
PHA+SGVsbG8gPGI+SsO8cmdlbjwvYj48L3A+PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==\r\n\
--alt--\r\n\
--outer\r\n\
Content-Type: application/pdf; name=\"invoice.pdf\"\r\n\
Content-Disposition: attachment; filename=\"../../invoice.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0xLjQK\r\n\
--outer\r\n\
Content-Type: image/png\r\n\
Content-ID: <logo@shop>\r\n\
Content-Disposition: inline\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
iVBORw0KGgo=\r\n\
--outer--\r\n";

#[test]
fn an_odoo_style_message_is_decoded() {
    let m = parse(ODOO_MAIL.as_bytes());
    let h = &m.headline;
    assert_eq!(h.subject, "Password reset ✓");
    assert_eq!(
        h.from,
        vec![Mailbox {
            name: Some("My Company".into()),
            address: "odoo@shop.test".into()
        }]
    );
    assert_eq!(h.to.len(), 2);
    assert_eq!(h.to[0].name.as_deref(), Some("Jürgen"));
    assert_eq!(h.to[1].address, "b@x.test");
    assert_eq!(h.cc[0].address, "c@x.test");
    assert_eq!(h.envelope_to, ["admin@shop.test", "hidden@bcc.test"]);
    assert_eq!(h.date, Some(1_796_202_000));
    assert_eq!(h.preview, "Hello Jürgen, reset your password.");
    assert_eq!(h.attachments, 2);
    assert_eq!(m.reply_to[0].address, "reply@shop.test");
    assert_eq!(m.message_id.as_deref(), Some("1@shop.test"));
    assert!(
        m.headers
            .iter()
            .any(|(k, v)| k == "X-Long" && v == "one two")
    );
    assert!(
        m.text
            .as_deref()
            .expect("text")
            .starts_with("Hello Jürgen,")
    );
    assert_eq!(
        m.html.as_deref(),
        Some("<p>Hello <b>Jürgen</b></p><script>alert(1)</script>")
    );
    let pdf = &m.attachment_list[0];
    assert_eq!(pdf.content_type, "application/pdf");
    assert_eq!(
        pdf.name, "../../invoice.pdf",
        "kept as a name, never a path"
    );
    assert_eq!(pdf.size, 9);
    let logo = &m.attachment_list[1];
    assert_eq!(logo.name, "attachment-2");
    assert_eq!(logo.content_id.as_deref(), Some("logo@shop"));
    assert_eq!(headline(ODOO_MAIL.as_bytes()), m.headline);
}

#[test]
fn attachments_come_out_decoded() {
    let a = attachment(ODOO_MAIL.as_bytes(), 0).expect("pdf");
    assert_eq!(a.data, b"%PDF-1.4\n");
    assert_eq!(a.info.index, 0);
    let b = attachment(ODOO_MAIL.as_bytes(), 1).expect("png");
    assert_eq!(&b.data[..4], b"\x89PNG");
    assert!(attachment(ODOO_MAIL.as_bytes(), 2).is_none());
}

#[test]
fn an_html_only_message_gets_a_text_view() {
    let raw = b"Subject: x\r\nContent-Type: text/html\r\n\r\n<p>Hi <b>there</b></p>";
    let m = parse(raw);
    assert!(m.text.as_deref().expect("text").contains("Hi there"));
    assert!(m.html.is_some());
}

#[test]
fn a_text_only_message_has_no_html() {
    let m = parse(b"Subject: x\r\n\r\nplain <b>not html</b>\r\n");
    assert_eq!(m.html, None);
    assert_eq!(m.text.as_deref(), Some("plain <b>not html</b>\r\n"));
    assert_eq!(m.headline.attachments, 0);
}

#[test]
fn control_characters_are_dropped_and_long_subjects_cut() {
    let long = "s".repeat(MAX_SUBJECT_CHARS + 50);
    let raw =
        format!("Subject: =?utf-8?q?a=07b?= {long}\r\nFrom: =?utf-8?q?x=1Bname?= <a@b>\r\n\r\nx");
    let h = headline(raw.as_bytes());
    assert!(h.subject.starts_with("ab "));
    assert_eq!(h.subject.chars().count(), MAX_SUBJECT_CHARS);
    assert_eq!(h.from[0].name.as_deref(), Some("xname"));
}

#[test]
fn garbage_never_panics() {
    for raw in [
        &b""[..],
        b"\r\n\r\n",
        b"\xff\xfe\x00garbage",
        b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n--x\r\n",
        b"Date: yesterday\r\n\r\n",
    ] {
        let m = parse(raw);
        assert_eq!(m.headline.date, None);
        let _ = headline(raw);
        let _ = attachment(raw, 0);
    }
}

proptest::proptest! {
    #[test]
    fn any_bytes_parse_without_panicking(raw in proptest::collection::vec(proptest::num::u8::ANY, 0..2048)) {
        let _ = parse(&raw);
        let _ = headline(&raw);
        let _ = attachment(&raw, 0);
    }
}
