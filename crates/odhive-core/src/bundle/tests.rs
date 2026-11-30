use std::io::{Cursor, Read};

use super::*;
use crate::project::Instance;

const GOLDEN_IN: &str = include_str!("fixtures/redact.in");
const GOLDEN_OUT: &str = include_str!("fixtures/redact.out");

fn project() -> ProjectConfig {
    let mut p = ProjectConfig::new("shop", "odoo-19");
    for (k, v) in [
        ("admin_passwd", "master pass with spaces"),
        ("db_password", "pg-Secret-42"),
        ("db_user", "odoo"),
    ] {
        p.odoo_options.0.insert(k.into(), v.into());
    }
    p.env
        .0
        .insert("MY_SERVICE_API_KEY".into(), "env-key-value-99".into());
    p.env.0.insert("PYTHONWARNINGS".into(), "ignore".into());
    let mut i = Instance::new("main");
    i.env
        .0
        .insert("STRIPE_SECRET".into(), "sk_live_instance_1".into());
    p.instances = vec![i];
    p
}

#[test]
fn golden_redaction_masks_odoo_secrets_and_tokens() {
    let r = Redactor::for_project(&project());
    let (conf, log) = GOLDEN_IN.split_at(GOLDEN_IN.find("2026-").expect("log part"));
    let mut got = r.redact_conf(conf);
    got.push_str(&r.redact(log));
    assert_eq!(got, GOLDEN_OUT);
    // Fixture secrets are named by position, never printed.
    for (i, secret) in [
        "master pass",
        "pg-Secret-42",
        "s3cret-mail",
        "tok_ABCDEFGH1234",
        "AKIA0123456789",
        "eyJhbGciOiJIUzI1NiJ9",
        "hunter2pass",
        "abcDEF$xyz123",
        "abcd1234efgh",
        "shh-its-secret",
        "env-key-value-99",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            !got.contains(secret),
            "fixture secret #{i} left in the bundle"
        );
    }
}

#[test]
fn known_values_are_masked_anywhere_and_longest_first() {
    let mut r = Redactor::new();
    r.add_secret("abcd");
    r.add_secret("abcdefgh");
    assert_eq!(r.redact("x abcdefgh y abcd"), "x ******** y ********");
}

#[test]
fn short_and_placeholder_values_are_not_searched_for() {
    let mut r = Redactor::new();
    for v in ["ab", " x ", "False", MASK, ""] {
        r.add_secret(v);
    }
    assert!(r.values.is_empty());
    assert_eq!(r.redact("False ab x"), "False ab x");
}

#[test]
fn conf_secrets_are_learned_from_the_file() {
    let mut r = Redactor::new();
    r.add_conf_secrets(
        "[options]\n; admin_passwd = commented\nadmin_passwd = from-the-file\nhttp_port = 8069\n",
    );
    assert_eq!(r.redact("seen from-the-file here"), "seen ******** here");
    assert_eq!(r.redact("commented 8069"), "commented 8069");
}

#[test]
fn redact_conf_keeps_line_endings_comments_and_empty_values() {
    let r = Redactor::new();
    let text = "[options]\r\n  db_password = a b c\r\n; admin_passwd = x\nsmtp_password =\n";
    assert_eq!(
        r.redact_conf(text),
        "[options]\r\n  db_password = ********\r\n; admin_passwd = ********\nsmtp_password =\n"
    );
}

#[test]
fn project_toml_masks_secret_options_and_variables() {
    let p = project();
    let r = Redactor::for_project(&p);
    let toml = r.redact_project(&p).expect("toml");
    for (i, secret) in [
        "master pass",
        "pg-Secret-42",
        "env-key-value-99",
        "sk_live_instance_1",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(!toml.contains(secret), "fixture secret #{i} in odhive.toml");
    }
    assert!(toml.contains("PYTHONWARNINGS = \"ignore\""), "{toml}");
    assert!(toml.contains("db_user = \"odoo\""), "{toml}");
    // The masked text is still a valid project.
    ProjectConfig::from_toml(&toml, Path::new("odhive.toml")).expect("parses");
}

#[test]
fn secret_names() {
    for n in [
        "admin_passwd",
        "DB_PASSWORD",
        "github_token",
        "AWS_SECRET_ACCESS_KEY",
        "x-api-key",
        "MY_APIKEY",
    ] {
        assert!(is_secret_name(n), "{n}");
    }
    for n in ["db_user", "http_port", "author", "PYTHONPATH"] {
        assert!(!is_secret_name(n), "{n}");
    }
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

const SQL_LOG: &str = "\
2026-11-28 10:00:00,000 1 INFO shop odoo.modules.loading: loading
2026-11-28 10:00:01,000 1 DEBUG shop odoo.sql_db: [0.1 ms] query: SELECT * FROM res_users
    WHERE password = 'plain'
2026-11-28 10:00:02,000 1 DEBUG shop odoo.models: not sql
2026-11-28 10:00:03,000 1 INFO shop odoo.sql_db: connection pool info
not a header line
";

#[test]
fn sql_query_records_are_left_out_with_their_continuations() {
    let got = filter_sql(&lines(SQL_LOG), false);
    assert_eq!(got.lines, 6);
    assert_eq!(got.sql_lines_dropped, 2);
    assert!(!got.text.contains("query:"));
    assert!(!got.text.contains("plain"));
    assert!(got.text.contains("odoo.models: not sql\n"));
    assert!(
        got.text
            .contains("connection pool info\nnot a header line\n")
    );
}

#[test]
fn sql_query_records_are_kept_when_asked() {
    let got = filter_sql(&lines(SQL_LOG), true);
    assert_eq!(got.sql_lines_dropped, 0);
    assert_eq!(got.text, SQL_LOG);
}

#[test]
fn instance_log_reads_rotated_files_and_refuses_bad_ids() {
    let dir = tempfile::tempdir().expect("tmp");
    std::fs::write(dir.path().join("main.log.1"), "old line\n").expect("write");
    std::fs::write(dir.path().join("main.log"), "new line\n").expect("write");
    let got = instance_log(dir.path(), "main", false).expect("read");
    assert_eq!(got.text, "old line\nnew line\n");
    assert_eq!(
        instance_log(dir.path(), "none", false)
            .expect("missing")
            .text,
        ""
    );
    let err = instance_log(dir.path(), "../etc", false).expect_err("bad id");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn zip_has_the_files_below_one_folder() {
    let files = vec![
        BundleFile {
            name: "README.txt".into(),
            text: "hello".into(),
        },
        BundleFile {
            name: "logs/main.log".into(),
            text: "log".into(),
        },
    ];
    let out = write_zip(Cursor::new(Vec::new()), "odhive-debug-shop", &files).expect("zip");
    let mut zip = zip::ZipArchive::new(Cursor::new(out.into_inner())).expect("read zip");
    assert_eq!(zip.len(), 2);
    let mut text = String::new();
    zip.by_name("odhive-debug-shop/logs/main.log")
        .expect("entry")
        .read_to_string(&mut text)
        .expect("read");
    assert_eq!(text, "log");
}

#[test]
fn zip_refuses_unsafe_or_repeated_names() {
    let file = |n: &str| BundleFile {
        name: n.into(),
        text: String::new(),
    };
    for bad in ["../x", "/abs", "a//b", "a/./b", "", "sp ace", "a\\b"] {
        let err = write_zip(Cursor::new(Vec::new()), "root", &[file(bad)]).expect_err(bad);
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad}");
    }
    assert!(write_zip(Cursor::new(Vec::new()), "root", &[file("a"), file("a")]).is_err());
    assert!(write_zip(Cursor::new(Vec::new()), "a/b", &[file("a")]).is_err());
    assert!(write_zip(Cursor::new(Vec::new()), "..", &[file("a")]).is_err());
}

#[test]
fn entries_print_as_one_line_per_record() {
    let entries = crate::logs::parse::parse_all(
        "2026-11-28 10:00:00,123 7 ERROR shop odoo.http: boom\n    detail\nplain text\n",
    );
    let text: String = entries.iter().map(entry_text).collect();
    assert_eq!(
        text,
        "2026-11-28T10:00:00.123Z 7 ERROR shop odoo.http: boom\n    detail\nplain text\n"
    );
}
