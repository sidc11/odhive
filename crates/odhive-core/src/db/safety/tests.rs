//! The safety steps on a real PostgreSQL server, on tables shaped like
//! Odoo 19's (only the columns the steps touch, plus `name`).

use std::time::Duration;

use super::*;
use crate::testpg::TempPg;

const TIMEOUT: Duration = Duration::from_secs(10);

/// Tables of a neutralized Odoo 19 database with `mail`, `fetchmail`,
/// `base_automation`, `auth_totp`, `phone_validation` installed.
const ODOO_LIKE: &str = "
CREATE TABLE ir_config_parameter (id serial PRIMARY KEY, key varchar NOT NULL UNIQUE,
    value text NOT NULL, create_uid int, create_date timestamp, write_uid int, write_date timestamp);
INSERT INTO ir_config_parameter (key, value) VALUES
    ('database.uuid', 'prod-uuid'), ('database.enterprise_code', 'M12345'),
    ('web.base.url', 'https://erp.client.example'), ('database.is_neutralized', 'True'),
    ('auth_totp.policy', 'employee_required');
CREATE TABLE ir_mail_server (id serial PRIMARY KEY, name varchar, smtp_host varchar, active bool);
INSERT INTO ir_mail_server (name, smtp_host, active) VALUES
    ('client smtp', 'smtp.client.example', true), ('old', 'smtp.old.example', false),
    ('neutralization - disable emails', 'invalid', true);
CREATE TABLE fetchmail_server (id serial PRIMARY KEY, name varchar, active bool);
INSERT INTO fetchmail_server (name, active) VALUES ('inbox', true);
CREATE TABLE base_automation (id serial PRIMARY KEY, name varchar, active bool);
INSERT INTO base_automation (name, active) VALUES ('notify crm', true), ('set tag', true);
CREATE TABLE ir_act_server (id serial PRIMARY KEY, state varchar, base_automation_id int);
INSERT INTO ir_act_server (state, base_automation_id) VALUES ('webhook', 1), ('object_write', 2),
    ('webhook', NULL);
CREATE TABLE res_users (id serial PRIMARY KEY, login varchar, password varchar, active bool,
    totp_secret varchar);
INSERT INTO res_users (login, password, active, totp_secret) VALUES
    ('__system__', NULL, false, NULL), ('admin', '$pbkdf2-sha512$x', true, 'SECRET'),
    ('jane@client.example', '$pbkdf2-sha512$y', true, NULL),
    ('gone@client.example', '$pbkdf2-sha512$z', false, NULL);
CREATE TABLE res_users_apikeys (id serial PRIMARY KEY, user_id int, key varchar);
INSERT INTO res_users_apikeys (user_id, key) VALUES (2, 'k1'), (3, 'k2');
CREATE TABLE auth_totp_device (id serial PRIMARY KEY, user_id int, key varchar);
INSERT INTO auth_totp_device (user_id, key) VALUES (2, 'd1');
CREATE TABLE res_partner (id serial PRIMARY KEY, name varchar, email varchar,
    email_normalized varchar, phone varchar, phone_sanitized varchar, street varchar,
    street2 varchar);
INSERT INTO res_partner (name, email, email_normalized, phone, phone_sanitized, street, street2)
    VALUES ('Azure', 'azure@client.example', 'azure@client.example', '+1 555', '+1555',
            '1 Main St', 'Floor 2'),
           ('Deco', NULL, NULL, NULL, NULL, '2 Side St', NULL),
           ('Empty', '', NULL, NULL, NULL, NULL, NULL);
CREATE TABLE res_partner_bank (id serial PRIMARY KEY, partner_id int, acc_number varchar NOT NULL,
    sanitized_acc_number varchar, UNIQUE (sanitized_acc_number, partner_id));
INSERT INTO res_partner_bank (partner_id, acc_number, sanitized_acc_number) VALUES
    (1, 'BE71 0961 2345 6769', 'BE71096123456769');
";

async fn client(pg: &TempPg, db: &str) -> tokio_postgres::Client {
    let (client, conn) = tokio_postgres::Config::new()
        .host_path(&pg.socket_dir)
        .port(5432)
        .dbname(db)
        .connect(tokio_postgres::NoTls)
        .await
        .expect("connect");
    tokio::spawn(conn);
    client
}

async fn fresh(pg: &TempPg, db: &str, schema: &str) -> tokio_postgres::Client {
    pg.sql(&format!("CREATE DATABASE {db}")).await;
    let c = client(pg, db).await;
    c.batch_execute(schema).await.expect("schema");
    c
}

async fn one(c: &tokio_postgres::Client, sql: &str) -> Option<String> {
    c.query_opt(sql, &[])
        .await
        .expect("query")
        .and_then(|r| r.get(0))
}

async fn count(c: &tokio_postgres::Client, sql: &str) -> i64 {
    c.query_one(sql, &[]).await.expect("query").get(0)
}

async fn param(c: &tokio_postgres::Client, key: &str) -> Option<String> {
    c.query_opt(
        "SELECT value FROM ir_config_parameter WHERE key = $1",
        &[&key],
    )
    .await
    .expect("query")
    .map(|r| r.get(0))
}

fn rows(report: &SafetyReport, step: SafetyStep) -> u64 {
    let line = report
        .step(step)
        .unwrap_or_else(|| panic!("{step:?} missing"));
    assert_eq!(line.skipped, None, "{step:?}");
    line.rows
}

fn plan(level: SafetyLevel, port: Option<u16>) -> SafetyPlan {
    SafetyPlan {
        level,
        new_uuid: true,
        http_port: port,
        dev_login: level
            .includes(SafetyLevel::DevLogins)
            .then(|| DevLogin::with_rounds(10)),
    }
}

#[test]
fn steps_by_level() {
    let n: Vec<_> = SafetyStep::for_level(SafetyLevel::Neutralize).collect();
    assert_eq!(n.len(), 6);
    assert!(n.iter().all(|s| s.level() == SafetyLevel::Neutralize));
    let d: Vec<_> = SafetyStep::for_level(SafetyLevel::DevLogins).collect();
    assert_eq!(d.len(), 11);
    assert_eq!(
        SafetyStep::for_level(SafetyLevel::Anonymize).count(),
        SafetyStep::ALL.len()
    );
    for s in SafetyStep::ALL {
        assert!(!s.needs().is_empty(), "{s:?}");
        assert!(
            s.sql().starts_with("UPDATE ")
                || s.sql().starts_with("INSERT ")
                || s.sql().starts_with("DELETE ")
        );
        // Fixed SQL: no text is ever put into it.
        assert!(!s.sql().contains('{'), "{s:?}");
        assert_eq!(
            serde_json::from_value::<SafetyStep>(serde_json::to_value(s).unwrap()).unwrap(),
            s
        );
    }
    // Only these two remove rows, as the levels say.
    let deletes: Vec<_> = SafetyStep::ALL
        .into_iter()
        .filter(|s| s.sql().starts_with("DELETE "))
        .collect();
    assert_eq!(deletes, [SafetyStep::TrustedDevices, SafetyStep::ApiKeys]);
}

#[test]
fn uuids_and_passwords_are_random_and_well_formed() {
    let a = random_uuid().unwrap();
    let b = random_uuid().unwrap();
    assert_ne!(a, b);
    let re =
        regex::Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
            .unwrap();
    assert!(re.is_match(&a), "{a}");
    let d = DevLogin::with_rounds(5);
    assert_eq!(d.password.len(), DEV_PASSWORD_LEN);
    assert!(d.password.bytes().all(|c| c.is_ascii_alphanumeric()));
    assert!(!d.password.contains(['0', 'O', '1', 'l', 'I']));
    assert!(d.hash().starts_with("$pbkdf2-sha512$5$"));
    assert_ne!(DevLogin::with_rounds(5).password, d.password);
    // The password never shows in debug output.
    assert!(!format!("{d:?}").contains(&d.password));
    assert!(!format!("{:?}", plan(SafetyLevel::DevLogins, None)).contains("pbkdf2"));
}

#[test]
fn base_url_is_frozen_only_for_a_known_port() {
    assert_eq!(
        plan(SafetyLevel::Neutralize, Some(8123)).base_url(),
        ("http://localhost:8123".into(), true)
    );
    assert_eq!(
        plan(SafetyLevel::Neutralize, None).base_url(),
        (PLACEHOLDER_BASE_URL.into(), false)
    );
    assert_eq!(
        plan(SafetyLevel::Neutralize, Some(0)).base_url(),
        (PLACEHOLDER_BASE_URL.into(), false)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_level_changes_what_it_says() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };

    // ---- neutralize ----
    let mut c = fresh(&pg, "lvl_neutralize", ODOO_LIKE).await;
    let report = apply(&mut c, &plan(SafetyLevel::Neutralize, Some(8123)), TIMEOUT)
        .await
        .expect("neutralize");
    assert_eq!(report.level, SafetyLevel::Neutralize);
    assert_eq!(
        report.steps.iter().map(|s| s.step).collect::<Vec<_>>(),
        SafetyStep::for_level(SafetyLevel::Neutralize).collect::<Vec<_>>()
    );
    assert_eq!(rows(&report, SafetyStep::SubscriptionCode), 1);
    assert_eq!(rows(&report, SafetyStep::DatabaseUuid), 1);
    assert_eq!(rows(&report, SafetyStep::MailServers), 1);
    assert_eq!(rows(&report, SafetyStep::Fetchmail), 1);
    assert_eq!(rows(&report, SafetyStep::WebhookAutomations), 1);
    assert_eq!(rows(&report, SafetyStep::BaseUrl), 2);
    assert_eq!(
        param(&c, "database.enterprise_code").await.as_deref(),
        Some("")
    );
    let uuid = param(&c, "database.uuid").await.unwrap();
    assert_ne!(uuid, "prod-uuid");
    assert_eq!(uuid.len(), 36);
    assert_eq!(
        param(&c, "web.base.url").await.as_deref(),
        Some("http://localhost:8123")
    );
    assert_eq!(
        param(&c, "web.base.url.freeze").await.as_deref(),
        Some("True")
    );
    assert_eq!(
        param(&c, SAFETY_LEVEL_KEY).await.as_deref(),
        Some("neutralize")
    );
    // Neutralize's dummy server stays; the client's is off; nothing deleted.
    assert_eq!(
        one(
            &c,
            "SELECT string_agg(smtp_host, ',' ORDER BY id) FROM ir_mail_server WHERE active"
        )
        .await
        .as_deref(),
        Some("invalid")
    );
    assert_eq!(count(&c, "SELECT count(*) FROM ir_mail_server").await, 3);
    assert_eq!(
        one(
            &c,
            "SELECT string_agg(name, ',' ORDER BY id) FROM base_automation WHERE active"
        )
        .await
        .as_deref(),
        Some("set tag")
    );
    // Lower levels leave logins and partners alone.
    assert_eq!(
        one(
            &c,
            "SELECT totp_secret FROM res_users WHERE login = 'admin'"
        )
        .await
        .as_deref(),
        Some("SECRET")
    );
    assert_eq!(count(&c, "SELECT count(*) FROM res_users_apikeys").await, 2);
    assert_eq!(
        one(&c, "SELECT email FROM res_partner WHERE id = 1")
            .await
            .as_deref(),
        Some("azure@client.example")
    );
    // Run again: nothing left to change but the UUID and the URL.
    let again = apply(&mut c, &plan(SafetyLevel::Neutralize, Some(8123)), TIMEOUT)
        .await
        .expect("again");
    assert_eq!(rows(&again, SafetyStep::SubscriptionCode), 0);
    assert_eq!(rows(&again, SafetyStep::MailServers), 0);
    assert_eq!(rows(&again, SafetyStep::WebhookAutomations), 0);

    // ---- dev logins ----
    let mut c = fresh(&pg, "lvl_dev", ODOO_LIKE).await;
    let p = plan(SafetyLevel::DevLogins, None);
    let report = apply(&mut c, &p, TIMEOUT).await.expect("dev logins");
    assert_eq!(rows(&report, SafetyStep::Passwords), 2);
    assert_eq!(rows(&report, SafetyStep::TwoFactor), 1);
    assert_eq!(rows(&report, SafetyStep::TwoFactorPolicy), 1);
    assert_eq!(rows(&report, SafetyStep::TrustedDevices), 1);
    assert_eq!(rows(&report, SafetyStep::ApiKeys), 2);
    assert!(report.step(SafetyStep::PartnerEmails).is_none());
    let hash = p.dev_login.as_ref().unwrap().hash().to_owned();
    assert_eq!(
        count(
            &c,
            &format!("SELECT count(*) FROM res_users WHERE password = '{hash}'")
        )
        .await,
        2
    );
    // Inactive users keep their password.
    assert_eq!(
        one(
            &c,
            "SELECT password FROM res_users WHERE login = 'gone@client.example'"
        )
        .await
        .as_deref(),
        Some("$pbkdf2-sha512$z")
    );
    assert_eq!(count(&c, "SELECT count(*) FROM res_users").await, 4);
    assert_eq!(param(&c, "auth_totp.policy").await.as_deref(), Some(""));
    // Port unknown: Odoo's default URL, unfrozen.
    assert_eq!(
        param(&c, "web.base.url").await.as_deref(),
        Some(PLACEHOLDER_BASE_URL)
    );
    assert_eq!(param(&c, "web.base.url.freeze").await.as_deref(), Some(""));
    assert_eq!(
        param(&c, SAFETY_LEVEL_KEY).await.as_deref(),
        Some("dev-logins")
    );

    // ---- anonymize ----
    let mut c = fresh(&pg, "lvl_anon", ODOO_LIKE).await;
    let report = apply(&mut c, &plan(SafetyLevel::Anonymize, Some(8069)), TIMEOUT)
        .await
        .expect("anonymize");
    assert_eq!(report.steps.len(), SafetyStep::ALL.len());
    assert_eq!(rows(&report, SafetyStep::PartnerEmails), 1);
    assert_eq!(rows(&report, SafetyStep::PartnerNormalizedEmails), 1);
    assert_eq!(rows(&report, SafetyStep::PartnerPhones), 1);
    assert_eq!(rows(&report, SafetyStep::PartnerSanitizedPhones), 1);
    assert_eq!(rows(&report, SafetyStep::PartnerStreets), 2);
    assert_eq!(rows(&report, SafetyStep::BankAccounts), 1);
    let mobiles = report.step(SafetyStep::PartnerMobiles).unwrap();
    assert_eq!(mobiles.rows, 0);
    assert_eq!(
        mobiles.skipped.as_deref(),
        Some("no column res_partner.mobile")
    );
    assert_eq!(
        one(
            &c,
            "SELECT email || '|' || email_normalized FROM res_partner WHERE id = 1"
        )
        .await
        .as_deref(),
        Some("partner-1@example.invalid|partner-1@example.invalid")
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM res_partner WHERE phone IS NOT NULL OR street IS NOT NULL OR street2 IS NOT NULL").await,
        0
    );
    // Names and logins are kept; nothing is deleted.
    assert_eq!(
        one(
            &c,
            "SELECT string_agg(name, ',' ORDER BY id) FROM res_partner"
        )
        .await
        .as_deref(),
        Some("Azure,Deco,Empty")
    );
    assert_eq!(
        one(&c, "SELECT login FROM res_users WHERE id = 3")
            .await
            .as_deref(),
        Some("jane@client.example")
    );
    assert_eq!(
        one(
            &c,
            "SELECT acc_number || '|' || sanitized_acc_number FROM res_partner_bank"
        )
        .await
        .as_deref(),
        Some("ANON-1|ANON-1")
    );
    assert_eq!(
        param(&c, SAFETY_LEVEL_KEY).await.as_deref(),
        Some("anonymize")
    );
    let again = apply(&mut c, &plan(SafetyLevel::Anonymize, Some(8069)), TIMEOUT)
        .await
        .expect("again");
    for step in [
        SafetyStep::PartnerEmails,
        SafetyStep::PartnerPhones,
        SafetyStep::PartnerStreets,
        SafetyStep::BankAccounts,
    ] {
        assert_eq!(rows(&again, step), 0, "{step:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_modules_are_skipped_and_a_kept_uuid_is_reported() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    // Only `base`: no fetchmail, automation, two-factor or bank accounts.
    let mut c = fresh(
        &pg,
        "bare",
        "CREATE TABLE ir_config_parameter (key text PRIMARY KEY, value text NOT NULL);
         INSERT INTO ir_config_parameter VALUES ('database.uuid', 'kept');
         CREATE TABLE ir_mail_server (id serial, smtp_host varchar, active bool);
         CREATE TABLE res_users (id serial, password varchar, active bool);
         CREATE TABLE res_partner (id serial, name varchar, email varchar);",
    )
    .await;
    let mut p = plan(SafetyLevel::Anonymize, None);
    p.new_uuid = false;
    let report = apply(&mut c, &p, TIMEOUT).await.expect("apply");
    let skipped = |step| {
        report
            .step(step)
            .and_then(|s| s.skipped.clone())
            .unwrap_or_default()
    };
    assert_eq!(
        skipped(SafetyStep::DatabaseUuid),
        "the database UUID was kept, as asked"
    );
    assert_eq!(
        skipped(SafetyStep::Fetchmail),
        "no table fetchmail_server (module not installed)"
    );
    assert_eq!(
        skipped(SafetyStep::TwoFactor),
        "no column res_users.totp_secret"
    );
    assert_eq!(
        skipped(SafetyStep::BankAccounts),
        "no table res_partner_bank (module not installed)"
    );
    assert_eq!(skipped(SafetyStep::PartnerEmails), "");
    assert_eq!(param(&c, "database.uuid").await.as_deref(), Some("kept"));
    assert_eq!(
        param(&c, SAFETY_LEVEL_KEY).await.as_deref(),
        Some("anonymize")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_step_changes_nothing_and_marks_nothing_safe() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let mut c = fresh(&pg, "breaks", ODOO_LIKE).await;
    // The last step fails: a trigger refuses any change to bank accounts.
    c.batch_execute(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN RAISE EXCEPTION 'bank accounts are locked'; END $$; \
         CREATE TRIGGER locked BEFORE UPDATE ON res_partner_bank \
           FOR EACH ROW EXECUTE FUNCTION refuse();",
    )
    .await
    .expect("trigger");
    let err = apply(&mut c, &plan(SafetyLevel::Anonymize, Some(8123)), TIMEOUT)
        .await
        .expect_err("refused");
    match &err {
        SafetyError::Step { step, message } => {
            assert_eq!(*step, SafetyStep::BankAccounts);
            assert!(message.contains("bank accounts are locked"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(err.to_string().contains("nothing was changed"));
    // Every earlier step was rolled back, and no report was kept.
    assert_eq!(param(&c, SAFETY_LEVEL_KEY).await, None);
    assert_eq!(param(&c, SAFETY_REPORT_KEY).await, None);
    let stored = stored::interpret("breaks", stored::read_params(&c).await.expect("read"));
    assert_eq!((stored.level, stored.report), (None, None));
    assert!(stored.neutralized);
    assert_eq!(
        param(&c, "database.uuid").await.as_deref(),
        Some("prod-uuid")
    );
    assert_eq!(
        param(&c, "web.base.url").await.as_deref(),
        Some("https://erp.client.example")
    );
    assert_eq!(count(&c, "SELECT count(*) FROM res_users_apikeys").await, 2);
    assert_eq!(
        count(&c, "SELECT count(*) FROM ir_mail_server WHERE active").await,
        2
    );
    assert_eq!(
        one(&c, "SELECT email FROM res_partner WHERE id = 1")
            .await
            .as_deref(),
        Some("azure@client.example")
    );

    // A dev-logins plan without a password is refused before anything runs.
    let mut p = plan(SafetyLevel::DevLogins, None);
    p.dev_login = None;
    assert!(matches!(
        apply(&mut c, &p, TIMEOUT).await,
        Err(SafetyError::Plan(_))
    ));
    assert_eq!(param(&c, SAFETY_LEVEL_KEY).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_report_is_stored_in_the_database_with_its_level() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let mut c = fresh(&pg, "kept_report", ODOO_LIKE).await;
    let p = plan(SafetyLevel::Anonymize, None);
    let password = p.dev_login.as_ref().expect("dev login").password.clone();
    let report = apply(&mut c, &p, TIMEOUT).await.expect("apply");
    let at = report.applied_at.clone().expect("applied_at");
    assert_eq!(at.len(), 20, "{at}");
    assert!(at.ends_with('Z') && at.as_bytes()[10] == b'T', "{at}");

    let text = param(&c, SAFETY_REPORT_KEY).await.expect("stored");
    assert!(
        !text.contains(&password),
        "the dev password is never stored"
    );
    assert!(!text.contains(p.dev_login.as_ref().unwrap().hash()));
    let read = stored::interpret("kept_report", stored::read_params(&c).await.expect("read"));
    assert_eq!(read.database, "kept_report");
    assert!(read.neutralized);
    assert_eq!(read.level, Some(SafetyLevel::Anonymize));
    assert_eq!(read.report.as_ref(), Some(&report));
    assert_eq!(read.note, None);

    // A second, lower level replaces both, together.
    let again = apply(&mut c, &plan(SafetyLevel::Neutralize, Some(8123)), TIMEOUT)
        .await
        .expect("again");
    let read = stored::interpret("kept_report", stored::read_params(&c).await.expect("read"));
    assert_eq!(read.level, Some(SafetyLevel::Neutralize));
    assert_eq!(read.report, Some(again));
    // Odoo's `ir.config_parameter` reads both keys like any other.
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM ir_config_parameter WHERE key LIKE 'odhive.%'"
        )
        .await,
        2
    );

    // An oversized value is not read back, only its length.
    c.execute(
        "UPDATE ir_config_parameter SET value = repeat('x', $1) WHERE key = $2",
        &[&(MAX_STORED_REPORT_BYTES + 1), &SAFETY_REPORT_KEY],
    )
    .await
    .expect("update");
    let raw = stored::read_params(&c).await.expect("read");
    assert!(matches!(raw.report, Some(Err(n)) if n == MAX_STORED_REPORT_BYTES + 1));
    let read = stored::interpret("kept_report", raw);
    assert_eq!(read.level, Some(SafetyLevel::Neutralize));
    assert_eq!(read.report, None);
    assert!(read.note.unwrap().contains("more than OdHive writes"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_without_parameters_or_a_flag_is_not_safe() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let c = fresh(&pg, "plain", "CREATE TABLE t (id int);").await;
    let read = stored::interpret("plain", stored::read_params(&c).await.expect("read"));
    assert_eq!(
        read,
        DatabaseSafety {
            database: "plain".into(),
            neutralized: false,
            level: None,
            report: None,
            note: None,
        }
    );
    let c = fresh(
        &pg,
        "live",
        "CREATE TABLE ir_config_parameter (key text PRIMARY KEY, value text NOT NULL);
         INSERT INTO ir_config_parameter VALUES ('database.is_neutralized', ' ');",
    )
    .await;
    let read = stored::interpret("live", stored::read_params(&c).await.expect("read"));
    assert!(!read.neutralized, "a blank flag is not set, as in Odoo");
}

fn raw(level: Option<&str>, report: Option<&str>) -> stored::StoredParams {
    stored::StoredParams {
        neutralized: Some("True".into()),
        level: level.map(str::to_owned),
        report: report.map(|r| Ok(r.to_owned())),
    }
}

#[test]
fn stored_values_odhive_cannot_use_are_left_out_with_a_note() {
    let good = r#"{"level":"dev-logins","steps":[{"step":"passwords","rows":3}]}"#;
    let read = stored::interpret("d", raw(Some("dev-logins"), Some(good)));
    assert_eq!(read.level, Some(SafetyLevel::DevLogins));
    let report = read.report.expect("report");
    assert_eq!(report.applied_at, None, "older reports have no time");
    assert_eq!(rows(&report, SafetyStep::Passwords), 3);
    assert_eq!(read.note, None);

    let cases = [
        (Some("prod"), Some(good), "not one OdHive knows"),
        (Some("neutralize"), Some(good), "for another level"),
        (Some("dev-logins"), Some("{not json"), "could not be read"),
        (
            Some("dev-logins"),
            Some(r#"{"level":"dev-logins","steps":[{"step":"drop_tables","rows":1}]}"#),
            "could not be read",
        ),
        (Some("dev-logins"), None, "before OdHive kept a report"),
    ];
    for (level, report, note) in cases {
        let read = stored::interpret("d", raw(level, report));
        assert_eq!(read.report, None, "{level:?} {report:?}");
        assert!(
            read.note.as_deref().is_some_and(|n| n.contains(note)),
            "{level:?} {report:?}: {:?}",
            read.note
        );
    }
    // No level, no report: nothing to say.
    let read = stored::interpret("d", raw(None, None));
    assert_eq!((read.level, read.report, read.note), (None, None, None));
}

/// A production database as restored without neutralization: a client
/// mail server and a local one, live and test payment providers, crons and
/// the client's URL.
const PRODUCTION_LIKE: &str = "
CREATE TABLE ir_config_parameter (id serial PRIMARY KEY, key varchar NOT NULL UNIQUE,
    value text NOT NULL);
INSERT INTO ir_config_parameter (key, value) VALUES
    ('web.base.url', 'https://erp.client.example'), ('database.uuid', 'prod-uuid');
CREATE TABLE ir_mail_server (id serial PRIMARY KEY, name varchar, smtp_host varchar,
    active bool, sequence int);
INSERT INTO ir_mail_server (name, smtp_host, active, sequence) VALUES
    ('client smtp', 'smtp.client.example', true, 10), ('old', 'smtp.old.example', false, 5),
    ('catcher', '127.0.0.1', true, 1), ('neutralization - disable emails', 'invalid', true, 1);
CREATE TABLE ir_cron (id serial PRIMARY KEY, active bool);
INSERT INTO ir_cron (active) VALUES (true), (true), (false);
CREATE TABLE payment_provider (id serial PRIMARY KEY, code varchar, state varchar);
INSERT INTO payment_provider (code, state) VALUES
    ('stripe', 'enabled'), ('adyen', 'test'), ('paypal', 'disabled'), ('stripe', 'enabled');
";

async fn snapshot(c: &tokio_postgres::Client) -> Vec<String> {
    let mut out = Vec::new();
    for sql in [
        "SELECT string_agg(key || '=' || value, ',' ORDER BY key) FROM ir_config_parameter",
        "SELECT string_agg(name || ':' || active, ',' ORDER BY id) FROM ir_mail_server",
        "SELECT string_agg(active::text, ',' ORDER BY id) FROM ir_cron",
        "SELECT string_agg(code || ':' || state, ',' ORDER BY id) FROM payment_provider",
    ] {
        out.push(one(c, sql).await.unwrap_or_default());
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn the_production_check_lists_what_is_live_and_changes_nothing() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let target = pg.target(None);
    let c = fresh(&pg, "client_prod", PRODUCTION_LIKE).await;
    let before = snapshot(&c).await;
    let check = production_check(&target, "client_prod", TIMEOUT)
        .await
        .expect("check");
    assert_eq!(
        check,
        ProductionCheck {
            database: "client_prod".into(),
            exists: true,
            neutralized: false,
            mail_servers: vec![crate::db::MailServer {
                name: "client smtp".into(),
                host: Some("smtp.client.example".into()),
            }],
            crons: 2,
            payment_providers: vec!["stripe".into()],
            base_url: Some("https://erp.client.example".into()),
            warn: true,
        }
    );
    assert_eq!(snapshot(&c).await, before, "the check only reads");

    // Neutralized: still listed, no warning.
    c.batch_execute(
        "INSERT INTO ir_config_parameter (key, value) VALUES ('database.is_neutralized', 'True')",
    )
    .await
    .expect("flag");
    let check = production_check(&target, "client_prod", TIMEOUT)
        .await
        .expect("check");
    assert!(check.neutralized && !check.warn, "{check:?}");

    // A fresh development database: crons on, local URL, nothing else.
    let d = fresh(
        &pg,
        "dev_fresh",
        "CREATE TABLE ir_config_parameter (key varchar PRIMARY KEY, value text NOT NULL);
         INSERT INTO ir_config_parameter VALUES ('web.base.url', 'http://localhost:8069');
         CREATE TABLE ir_cron (id serial PRIMARY KEY, active bool);
         INSERT INTO ir_cron (active) VALUES (true);",
    )
    .await;
    drop(d);
    let check = production_check(&target, "dev_fresh", TIMEOUT)
        .await
        .expect("check");
    assert_eq!(
        (check.crons, check.base_url.clone(), check.warn),
        (1, None, false)
    );

    // Not an Odoo database, and one that doesn't exist yet.
    drop(fresh(&pg, "plain_db", "CREATE TABLE t (id int);").await);
    let check = production_check(&target, "plain_db", TIMEOUT)
        .await
        .expect("check");
    assert!(check.exists && !check.warn, "{check:?}");
    let check = production_check(&target, "not_made'; DROP DATABASE client_prod; --", TIMEOUT)
        .await
        .expect("check");
    assert!(!check.exists && !check.warn, "{check:?}");
    assert!(
        one(&c, "SELECT current_database()::text").await.is_some(),
        "a name with SQL in it is only a value"
    );
}
