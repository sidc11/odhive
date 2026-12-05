//! Every level on tables shaped like a client's Odoo 19 and Odoo 20
//! database (`fixtures/`, from the 19.0 and 20.0 model definitions), after
//! what `odoo-bin neutralize` does to them. The whole database is read
//! before and after each run, and the report has to match the difference
//! row for row: what changed, what was deleted, and that nothing else
//! moved.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::{Map, Value};

use super::*;
use crate::testpg::TempPg;

const TIMEOUT: Duration = Duration::from_secs(20);

const COMMON: &str = include_str!("fixtures/common.sql");
const ODOO_19: &str = include_str!("fixtures/odoo-19.sql");
const ODOO_20: &str = include_str!("fixtures/odoo-20.sql");
const PARAMS: &str = include_str!("fixtures/params.sql");
const NEUTRALIZE: &str = include_str!("fixtures/neutralize.sql");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Odoo {
    V19,
    V20,
}

impl Odoo {
    const BOTH: [Self; 2] = [Self::V19, Self::V20];

    fn tag(self) -> &'static str {
        match self {
            Self::V19 => "19",
            Self::V20 => "20",
        }
    }

    fn schema(self) -> String {
        let version = match self {
            Self::V19 => ODOO_19,
            Self::V20 => ODOO_20,
        };
        format!("{COMMON}\n{version}\n{PARAMS}")
    }

    /// The version's own lines of `neutralize.sql` on top of the shared ones.
    fn neutralize(self) -> String {
        let own = match self {
            Self::V19 => {
                "UPDATE payment_provider SET state = 'disabled' \
                   WHERE state NOT IN ('test', 'disabled');
                 INSERT INTO ir_config_parameter (key, value) \
                   VALUES ('database.is_neutralized', true) \
                   ON CONFLICT (key) DO UPDATE SET value = true;"
            }
            Self::V20 => {
                "UPDATE payment_provider SET is_live = false;
                 INSERT INTO ir_config_parameter (key, value) \
                   VALUES ('database.is_neutralized', 'True') \
                   ON CONFLICT (key) DO UPDATE SET value = 'True';"
            }
        };
        format!("{NEUTRALIZE}\n{own}")
    }

    /// The bank account number columns (Odoo 20 renamed them).
    fn bank_columns(self) -> [&'static str; 2] {
        match self {
            Self::V19 => ["acc_number", "sanitized_acc_number"],
            Self::V20 => ["account_number", "sanitized_account_number"],
        }
    }
}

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

/// A client's production database of that version.
async fn production(pg: &TempPg, db: &str, odoo: Odoo) -> tokio_postgres::Client {
    let mut quoted = String::from('"');
    quoted.push_str(&db.replace('"', "\"\""));
    quoted.push('"');
    pg.sql(&format!("CREATE DATABASE {quoted}")).await;
    let c = client(pg, db).await;
    c.batch_execute(&odoo.schema()).await.expect("schema");
    c
}

/// Rows of every table: table → row key → column → value. Config
/// parameters are keyed by `key`, everything else by `id`.
type Rows = BTreeMap<String, BTreeMap<String, Map<String, Value>>>;

async fn read_all(c: &tokio_postgres::Client) -> Rows {
    let tables: Vec<String> = c
        .query(
            "SELECT table_name::text FROM information_schema.tables \
             WHERE table_schema = 'public' AND table_type = 'BASE TABLE'",
            &[],
        )
        .await
        .expect("tables")
        .into_iter()
        .map(|r| r.get(0))
        .collect();
    let mut out = Rows::new();
    for table in tables {
        // Table names come from the catalog of a database the test made.
        let rows = c
            .query(
                &format!("SELECT to_jsonb(t)::text FROM public.{table} t"),
                &[],
            )
            .await
            .expect("rows");
        let key = if table == "ir_config_parameter" {
            "key"
        } else {
            "id"
        };
        let mut by_key = BTreeMap::new();
        for row in rows {
            let text: String = row.get(0);
            let Value::Object(map) = serde_json::from_str(&text).expect("json") else {
                panic!("not an object: {text}");
            };
            let k = match &map[key] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            by_key.insert(k, map);
        }
        out.insert(table, by_key);
    }
    out
}

/// What changed between two reads.
#[derive(Debug, Default)]
struct Diff {
    /// `(table, column)` → keys of the rows whose value changed (or that
    /// were added, for config parameters).
    changed: BTreeMap<(String, String), BTreeSet<String>>,
    deleted: BTreeMap<String, usize>,
    inserted: BTreeMap<String, BTreeSet<String>>,
}

fn diff(before: &Rows, after: &Rows) -> Diff {
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "no table was added or dropped"
    );
    let mut out = Diff::default();
    for (table, old_rows) in before {
        let new_rows = &after[table];
        let gone = old_rows
            .keys()
            .filter(|k| !new_rows.contains_key(*k))
            .count();
        if gone > 0 {
            out.deleted.insert(table.clone(), gone);
        }
        for (key, new) in new_rows {
            let Some(old) = old_rows.get(key) else {
                out.inserted
                    .entry(table.clone())
                    .or_default()
                    .insert(key.clone());
                continue;
            };
            for (column, value) in new {
                if old.get(column) != Some(value) {
                    out.changed
                        .entry((table.clone(), column.clone()))
                        .or_default()
                        .insert(key.clone());
                }
            }
        }
    }
    out
}

/// The table and columns a step writes, and for config-parameter steps the
/// keys it writes.
fn writes(
    step: SafetyStep,
    odoo: Odoo,
) -> (&'static str, Vec<&'static str>, &'static [&'static str]) {
    let icp = "ir_config_parameter";
    match step {
        SafetyStep::SubscriptionCode => (icp, vec!["value"], &["database.enterprise_code"]),
        SafetyStep::DatabaseUuid => (icp, vec!["value"], &["database.uuid"]),
        SafetyStep::BaseUrl => (icp, vec!["value"], &["web.base.url", "web.base.url.freeze"]),
        SafetyStep::TwoFactorPolicy => (icp, vec!["value"], &["auth_totp.policy"]),
        SafetyStep::MailServers => ("ir_mail_server", vec!["active"], &[]),
        SafetyStep::Fetchmail => ("fetchmail_server", vec!["active"], &[]),
        SafetyStep::WebhookAutomations => ("base_automation", vec!["active"], &[]),
        SafetyStep::Passwords => ("res_users", vec!["password"], &[]),
        SafetyStep::TwoFactor => ("res_users", vec!["totp_secret"], &[]),
        SafetyStep::TrustedDevices => ("auth_totp_device", vec![], &[]),
        SafetyStep::ApiKeys => ("res_users_apikeys", vec![], &[]),
        SafetyStep::PartnerEmails => ("res_partner", vec!["email"], &[]),
        SafetyStep::PartnerNormalizedEmails => ("res_partner", vec!["email_normalized"], &[]),
        SafetyStep::PartnerPhones => ("res_partner", vec!["phone"], &[]),
        SafetyStep::PartnerSanitizedPhones => ("res_partner", vec!["phone_sanitized"], &[]),
        SafetyStep::PartnerMobiles => ("res_partner", vec!["mobile"], &[]),
        SafetyStep::PartnerStreets => ("res_partner", vec!["street", "street2"], &[]),
        SafetyStep::BankAccounts => ("res_partner_bank", odoo.bank_columns().to_vec(), &[]),
    }
}

/// OdHive's own bookkeeping, written by every run.
const ODHIVE_KEYS: [&str; 2] = [SAFETY_LEVEL_KEY, SAFETY_REPORT_KEY];

/// The report says exactly what changed: each step's row count is the
/// number of rows it changed (or deleted), and nothing it doesn't name
/// changed, was deleted or was added.
fn assert_report_matches(report: &SafetyReport, d: &Diff, odoo: Odoo, what: &str) {
    let mut explained: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut deletes: BTreeMap<String, usize> = BTreeMap::new();
    for line in &report.steps {
        let (table, columns, keys) = writes(line.step, odoo);
        if line.skipped.is_some() {
            assert_eq!(line.rows, 0, "{what}: {:?}", line.step);
            continue;
        }
        let rows = if columns.is_empty() {
            let n = d.deleted.get(table).copied().unwrap_or(0);
            deletes.insert(table.to_owned(), n);
            n
        } else {
            let mut hit: BTreeSet<String> = BTreeSet::new();
            for column in &columns {
                for key in d
                    .changed
                    .get(&(table.to_owned(), (*column).to_owned()))
                    .into_iter()
                    .flatten()
                    .filter(|k| keys.is_empty() || keys.contains(&k.as_str()))
                {
                    hit.insert(key.clone());
                    explained.insert((table.to_owned(), (*column).to_owned(), key.clone()));
                }
            }
            if !keys.is_empty() {
                for key in d.inserted.get(table).into_iter().flatten() {
                    if keys.contains(&key.as_str()) {
                        hit.insert(key.clone());
                    }
                }
            }
            hit.len()
        };
        assert_eq!(
            u64::try_from(rows).expect("rows"),
            line.rows,
            "{what}: {:?} reports {} rows, the database shows {rows}",
            line.step,
            line.rows,
        );
    }
    // Nothing changed that no step names (inserted config rows have no
    // "changed" columns, see below).
    for ((table, column), keys) in &d.changed {
        for key in keys {
            if table == "ir_config_parameter" && ODHIVE_KEYS.contains(&key.as_str()) {
                continue;
            }
            assert!(
                explained.contains(&(table.clone(), column.clone(), key.clone())),
                "{what}: {table}.{column} of row {key} changed but no step says so"
            );
        }
    }
    // Rows are only deleted by the two steps that say they delete.
    assert_eq!(
        d.deleted,
        deletes.into_iter().filter(|(_, n)| *n > 0).collect(),
        "{what}"
    );
    // Rows are only added as config parameters a step names.
    for (table, keys) in &d.inserted {
        assert_eq!(
            table, "ir_config_parameter",
            "{what}: rows added to {table}"
        );
        for key in keys {
            assert!(
                ODHIVE_KEYS.contains(&key.as_str())
                    || ["web.base.url", "web.base.url.freeze"].contains(&key.as_str()),
                "{what}: {key} added"
            );
        }
    }
}

fn count(rows: &Rows, table: &str) -> usize {
    rows[table].len()
}

fn val<'a>(rows: &'a Rows, table: &str, key: &str, column: &str) -> &'a Value {
    &rows[table][key][column]
}

#[tokio::test(flavor = "multi_thread")]
async fn each_level_on_odoo_19_and_20_schemas_reports_exactly_what_changed() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let target = pg.target(None);
    for odoo in Odoo::BOTH {
        for level in [
            SafetyLevel::Neutralize,
            SafetyLevel::DevLogins,
            SafetyLevel::Anonymize,
        ] {
            let what = format!("Odoo {} at {level}", odoo.tag());
            let db = format!("client_{}_{}", odoo.tag(), level.as_str().replace('-', "_"));
            let mut c = production(&pg, &db, odoo).await;

            // The production database warns before anything is done.
            let check = production_check(&target, &db, TIMEOUT)
                .await
                .expect("check");
            assert!(check.warn, "{what}: {check:?}");
            assert_eq!(check.payment_providers, ["stripe"], "{what}");
            assert_eq!(
                check
                    .mail_servers
                    .iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>(),
                ["Client SMTP"],
                "{what}"
            );
            assert_eq!(
                check.base_url.as_deref(),
                Some("https://erp.client.example")
            );
            assert_eq!(check.crons, 2, "{what}");

            c.batch_execute(&odoo.neutralize())
                .await
                .expect("neutralize");
            let check = production_check(&target, &db, TIMEOUT)
                .await
                .expect("check");
            assert!(check.neutralized && !check.warn, "{what}: {check:?}");
            assert!(check.payment_providers.is_empty(), "{what}: {check:?}");
            assert_eq!(check.crons, 1, "{what}: only the auto-vacuum stays on");

            let before = read_all(&c).await;
            let plan = SafetyPlan {
                level,
                new_uuid: true,
                http_port: None,
                dev_login: level
                    .includes(SafetyLevel::DevLogins)
                    .then(|| DevLogin::with_rounds(10)),
            };
            let report = apply(&mut c, &plan, TIMEOUT).await.expect(&what);
            let after = read_all(&c).await;
            let d = diff(&before, &after);
            assert_report_matches(&report, &d, odoo, &what);

            // Every step of the level ran; only the mobile column (gone
            // from Odoo 19 and 20) is skipped, and bank accounts are made
            // anonymous on both versions.
            assert_eq!(
                report.steps.iter().map(|s| s.step).collect::<Vec<_>>(),
                SafetyStep::for_level(level).collect::<Vec<_>>(),
                "{what}"
            );
            for line in &report.steps {
                if line.step == SafetyStep::PartnerMobiles {
                    assert_eq!(
                        line.skipped.as_deref(),
                        Some("no column res_partner.mobile"),
                        "{what}"
                    );
                } else {
                    assert_eq!(line.skipped, None, "{what}: {:?}", line.step);
                }
            }

            // Row counts: only trusted devices and API keys lose rows.
            for (table, rows) in &before {
                let expected = match (table.as_str(), level) {
                    ("auth_totp_device" | "res_users_apikeys", SafetyLevel::Neutralize) => {
                        rows.len()
                    }
                    ("auth_totp_device" | "res_users_apikeys", _) => 0,
                    ("ir_config_parameter", _) => rows.len() + 2,
                    _ => rows.len(),
                };
                assert_eq!(count(&after, table), expected, "{what}: rows in {table}");
            }

            // The values each level promises.
            let icp = |k: &str| val(&after, "ir_config_parameter", k, "value").clone();
            assert_eq!(icp("database.enterprise_code"), "", "{what}");
            assert_ne!(
                icp("database.uuid"),
                "8a6e1e3c-5d1f-4a43-9e38-2b2f4c1d7a11",
                "{what}"
            );
            assert_eq!(icp("web.base.url"), PLACEHOLDER_BASE_URL, "{what}");
            assert_eq!(icp("web.base.url.freeze"), "", "{what}");
            assert_eq!(icp(SAFETY_LEVEL_KEY), level.as_str(), "{what}");
            assert_eq!(
                rows_of(&report, SafetyStep::WebhookAutomations),
                1,
                "{what}"
            );
            assert_eq!(
                val(&after, "base_automation", "2", "active"),
                true,
                "{what}"
            );
            assert_eq!(
                val(&after, "ir_mail_server", "3", "smtp_host"),
                NEUTRALIZE_MAIL_HOST,
                "{what}"
            );
            let stored = stored::interpret(&db, stored::read_params(&c).await.expect("read"));
            assert_eq!(stored.report.as_ref(), Some(&report), "{what}");

            let dev = level.includes(SafetyLevel::DevLogins);
            let hash = plan.dev_login.as_ref().map(|d| d.hash().to_owned());
            for user in ["2", "3", "4"] {
                let password = val(&after, "res_users", user, "password");
                assert_eq!(
                    dev,
                    hash.as_deref().is_some_and(|h| password == h),
                    "{what}: user {user}"
                );
            }
            // Inactive users keep their password, every user their login.
            assert_eq!(
                val(&after, "res_users", "5", "password"),
                val(&before, "res_users", "5", "password"),
                "{what}"
            );
            for user in after["res_users"].keys() {
                assert_eq!(
                    val(&after, "res_users", user, "login"),
                    val(&before, "res_users", user, "login"),
                    "{what}"
                );
            }
            if dev {
                assert_eq!(rows_of(&report, SafetyStep::Passwords), 3, "{what}");
                assert_eq!(rows_of(&report, SafetyStep::TwoFactor), 2, "{what}");
                assert_eq!(icp("auth_totp.policy"), "", "{what}");
            }

            let anon = level == SafetyLevel::Anonymize;
            let [number, sanitized] = odoo.bank_columns();
            for (id, partner) in &after["res_partner"] {
                let email = &partner["email"];
                if anon {
                    assert!(
                        email.is_null()
                            || email == ""
                            || email.as_str()
                                == Some(format!("partner-{id}@example.invalid").as_str()),
                        "{what}: {email}"
                    );
                    assert!(partner["phone"].is_null() && partner["street2"].is_null());
                } else {
                    assert_eq!(partner, &before["res_partner"][id], "{what}");
                }
                // Names, cities and VAT numbers are kept.
                assert_eq!(partner["name"], before["res_partner"][id]["name"]);
                assert_eq!(partner["vat"], before["res_partner"][id]["vat"]);
            }
            for (id, bank) in &after["res_partner_bank"] {
                let anon_number = Value::from(format!("ANON-{id}"));
                assert_eq!(anon, bank[number] == anon_number, "{what}");
                assert_eq!(anon, bank[sanitized] == anon_number, "{what}");
            }
            if anon {
                assert_eq!(rows_of(&report, SafetyStep::BankAccounts), 3, "{what}");
                assert_eq!(rows_of(&report, SafetyStep::PartnerEmails), 6, "{what}");
            }

            // The same plan again changes nothing but the UUID, and still
            // says so exactly.
            let again = apply(&mut c, &plan, TIMEOUT).await.expect(&what);
            let after_again = read_all(&c).await;
            assert_report_matches(&again, &diff(&after, &after_again), odoo, &what);
            for line in &again.steps {
                let expected = u64::from(line.step == SafetyStep::DatabaseUuid);
                assert_eq!(line.rows, expected, "{what} again: {:?}", line.step);
            }

            // Made safe, it starts without a warning.
            let check = production_check(&target, &db, TIMEOUT)
                .await
                .expect("check");
            assert!(!check.warn && check.base_url.is_none(), "{what}: {check:?}");
        }
    }
}

fn rows_of(report: &SafetyReport, step: SafetyStep) -> u64 {
    report.step(step).map_or(u64::MAX, |s| s.rows)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_step_on_odoo_20_leaves_no_half_safe_database() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let mut c = production(&pg, "client_20_breaks", Odoo::V20).await;
    c.batch_execute(&Odoo::V20.neutralize())
        .await
        .expect("neutralize");
    // A custom module's trigger refuses bank account changes: the last step
    // of anonymize fails after every other one ran.
    c.batch_execute(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN RAISE EXCEPTION 'bank accounts are locked'; END $$; \
         CREATE TRIGGER locked BEFORE UPDATE ON res_partner_bank \
           FOR EACH ROW EXECUTE FUNCTION refuse();",
    )
    .await
    .expect("trigger");
    let before = read_all(&c).await;
    let plan = SafetyPlan {
        level: SafetyLevel::Anonymize,
        new_uuid: true,
        http_port: Some(8123),
        dev_login: Some(DevLogin::with_rounds(10)),
    };
    match apply(&mut c, &plan, TIMEOUT).await {
        Err(SafetyError::Step { step, message }) => {
            assert_eq!(step, SafetyStep::BankAccounts);
            assert!(message.contains("bank accounts are locked"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let after = read_all(&c).await;
    assert_eq!(before, after, "every step was rolled back");
    let stored = stored::interpret(
        "client_20_breaks",
        stored::read_params(&c).await.expect("read"),
    );
    assert_eq!((stored.level, stored.report), (None, None));
    assert!(stored.neutralized, "Odoo's own flag is all that is left");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_named_with_sql_is_only_a_name() {
    let Some(pg) = TempPg::start() else {
        eprintln!("skipped: no PostgreSQL server binaries");
        return;
    };
    let target = pg.target(None);
    // Another database the name tries to reach.
    let other = production(&pg, "victim", Odoo::V19).await;
    let name = "x'; DROP DATABASE victim; --";
    let mut c = production(&pg, name, Odoo::V20).await;
    c.batch_execute(&Odoo::V20.neutralize())
        .await
        .expect("neutralize");

    let check = production_check(&target, name, TIMEOUT)
        .await
        .expect("check");
    assert!(
        check.exists && check.neutralized && !check.warn,
        "{check:?}"
    );
    let plan = SafetyPlan {
        level: SafetyLevel::Anonymize,
        new_uuid: true,
        http_port: None,
        dev_login: Some(DevLogin::with_rounds(10)),
    };
    let report = apply(&mut c, &plan, TIMEOUT).await.expect("apply");
    let stored = read_stored(&target, name, TIMEOUT).await.expect("stored");
    assert_eq!(stored.database, name);
    assert_eq!(stored.report.as_ref(), Some(&report));

    // Nothing ran as SQL: the other database is there and untouched, logins
    // are kept here.
    let victim = read_all(&other).await;
    assert_eq!(victim["res_users"]["2"]["login"], "admin");
    assert_eq!(
        victim["ir_config_parameter"]["database.enterprise_code"]["value"],
        "M240301123456"
    );
    let here = read_all(&c).await;
    assert_eq!(here["res_users"]["2"]["login"], "admin");
    // And OdHive's own name check refuses it before any of this.
    assert!(crate::names::validate_db_name(name).is_err());
}
