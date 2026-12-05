//! OdHive's own client-safe steps and the runner that applies them.
//!
//! Each step is one fixed SQL statement (two for the base URL); the values
//! it writes (a password hash, a database UUID, a level name, a URL built
//! from a port number) are bound parameters, never text put into the SQL
//! (principle 7). [`apply`] runs every step of a level in **one
//! transaction** and writes the level (`odhive.safety_level`) last: a step
//! that fails rolls back every step, so a database is never left half safe
//! and marked safe. A step whose table or column is missing (the module
//! that adds it is not installed) is skipped, and the report says why.
//!
//! Nothing is deleted except what the levels say is removed: API keys and
//! remembered two-factor devices (dev logins).

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_postgres::types::ToSql;

#[cfg(test)]
use super::hash_with_random_salt;
use super::{SafetyLevel, hash_dev_password};
use crate::db::list::pg_message;

/// `ir_config_parameter` key holding the level a database was made safe at.
pub const SAFETY_LEVEL_KEY: &str = "odhive.safety_level";

/// `ir_config_parameter` key holding the last [`SafetyReport`] as JSON,
/// written in the same transaction as [`SAFETY_LEVEL_KEY`]. It never holds
/// the development password.
pub const SAFETY_REPORT_KEY: &str = "odhive.safety_report";

/// `web.base.url` when the instance's port is not known yet: Odoo's own
/// default. Left unfrozen, so Odoo sets the real URL at the first admin
/// login.
pub const PLACEHOLDER_BASE_URL: &str = "http://localhost:8069";

/// Host of the switched-off mail server `odoo-bin neutralize` adds so
/// Odoo's command-line SMTP settings are not used; OdHive leaves it.
pub const NEUTRALIZE_MAIL_HOST: &str = "invalid";

/// Length of a generated development password.
pub const DEV_PASSWORD_LEN: usize = 16;

/// One of OdHive's steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SafetyStep {
    /// `database.enterprise_code` cleared: no link to the client's
    /// subscription.
    SubscriptionCode,
    /// `database.uuid` regenerated: Odoo's servers don't see the production
    /// database.
    DatabaseUuid,
    /// Outgoing mail servers switched off (neutralize's own dummy server
    /// stays).
    MailServers,
    /// Incoming mail servers switched off.
    Fetchmail,
    /// Automation rules that call a webhook switched off.
    WebhookAutomations,
    /// `web.base.url` set to the instance URL, frozen when the port is known.
    BaseUrl,
    /// Every active user's password set to the development password.
    Passwords,
    /// Two-factor secrets removed.
    TwoFactor,
    /// The "two-factor required" policy turned off.
    TwoFactorPolicy,
    /// Remembered two-factor devices removed.
    TrustedDevices,
    /// API keys removed.
    ApiKeys,
    /// Partner emails replaced by `partner-<id>@example.invalid`.
    PartnerEmails,
    /// Partners' normalized emails replaced the same way.
    PartnerNormalizedEmails,
    /// Partner phones cleared.
    PartnerPhones,
    /// Partners' sanitized phones cleared.
    PartnerSanitizedPhones,
    /// Partner mobiles cleared (no such column in Odoo 19 and 20).
    PartnerMobiles,
    /// Partner street lines cleared.
    PartnerStreets,
    /// Bank account numbers replaced by `ANON-<id>`.
    BankAccounts,
}

impl SafetyStep {
    /// Every step, in the order they run.
    pub const ALL: [Self; 18] = [
        Self::SubscriptionCode,
        Self::DatabaseUuid,
        Self::MailServers,
        Self::Fetchmail,
        Self::WebhookAutomations,
        Self::BaseUrl,
        Self::Passwords,
        Self::TwoFactor,
        Self::TwoFactorPolicy,
        Self::TrustedDevices,
        Self::ApiKeys,
        Self::PartnerEmails,
        Self::PartnerNormalizedEmails,
        Self::PartnerPhones,
        Self::PartnerSanitizedPhones,
        Self::PartnerMobiles,
        Self::PartnerStreets,
        Self::BankAccounts,
    ];

    /// The lowest level that runs this step.
    #[must_use]
    pub const fn level(self) -> SafetyLevel {
        match self {
            Self::SubscriptionCode
            | Self::DatabaseUuid
            | Self::MailServers
            | Self::Fetchmail
            | Self::WebhookAutomations
            | Self::BaseUrl => SafetyLevel::Neutralize,
            Self::Passwords
            | Self::TwoFactor
            | Self::TwoFactorPolicy
            | Self::TrustedDevices
            | Self::ApiKeys => SafetyLevel::DevLogins,
            Self::PartnerEmails
            | Self::PartnerNormalizedEmails
            | Self::PartnerPhones
            | Self::PartnerSanitizedPhones
            | Self::PartnerMobiles
            | Self::PartnerStreets
            | Self::BankAccounts => SafetyLevel::Anonymize,
        }
    }

    /// The steps `level` runs, in order.
    pub fn for_level(level: SafetyLevel) -> impl Iterator<Item = Self> {
        Self::ALL
            .into_iter()
            .filter(move |s| level.includes(s.level()))
    }

    /// The `(table, column)` pairs the step needs; it is skipped when one is
    /// missing.
    #[must_use]
    pub const fn needs(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::SubscriptionCode | Self::DatabaseUuid | Self::BaseUrl | Self::TwoFactorPolicy => {
                &[("ir_config_parameter", "value")]
            }
            Self::MailServers => &[
                ("ir_mail_server", "active"),
                ("ir_mail_server", "smtp_host"),
            ],
            Self::Fetchmail => &[("fetchmail_server", "active")],
            Self::WebhookAutomations => &[
                ("base_automation", "active"),
                ("ir_act_server", "base_automation_id"),
                ("ir_act_server", "state"),
            ],
            Self::Passwords => &[("res_users", "password"), ("res_users", "active")],
            Self::TwoFactor => &[("res_users", "totp_secret")],
            Self::TrustedDevices => &[("auth_totp_device", "id")],
            Self::ApiKeys => &[("res_users_apikeys", "id")],
            Self::PartnerEmails => &[("res_partner", "email")],
            Self::PartnerNormalizedEmails => &[("res_partner", "email_normalized")],
            Self::PartnerPhones => &[("res_partner", "phone")],
            Self::PartnerSanitizedPhones => &[("res_partner", "phone_sanitized")],
            Self::PartnerMobiles => &[("res_partner", "mobile")],
            Self::PartnerStreets => &[("res_partner", "street"), ("res_partner", "street2")],
            Self::BankAccounts => &[
                ("res_partner_bank", "acc_number"),
                ("res_partner_bank", "sanitized_acc_number"),
            ],
        }
    }

    /// The same step on a table shape an Odoo version renamed: its
    /// `(table, column)` pairs and statement, used when [`Self::needs`] is
    /// not met but these are. Odoo 20 renamed `res_partner_bank.acc_number`
    /// to `account_number` (and the sanitized column with it).
    #[must_use]
    pub const fn renamed(self) -> Option<(&'static [(&'static str, &'static str)], &'static str)> {
        match self {
            Self::BankAccounts => Some((
                &[
                    ("res_partner_bank", "account_number"),
                    ("res_partner_bank", "sanitized_account_number"),
                ],
                "UPDATE public.res_partner_bank \
                 SET account_number = 'ANON-' || id, sanitized_account_number = 'ANON-' || id \
                 WHERE account_number IS DISTINCT FROM 'ANON-' || id \
                 OR sanitized_account_number IS DISTINCT FROM 'ANON-' || id",
            )),
            _ => None,
        }
    }

    /// The step's statement. Fixed text; values are `$n` parameters.
    pub(super) const fn sql(self) -> &'static str {
        match self {
            Self::SubscriptionCode => {
                "UPDATE public.ir_config_parameter SET value = '' \
                 WHERE key = 'database.enterprise_code' AND value <> ''"
            }
            Self::DatabaseUuid => {
                "UPDATE public.ir_config_parameter SET value = $1 WHERE key = 'database.uuid'"
            }
            Self::MailServers => {
                "UPDATE public.ir_mail_server SET active = false \
                 WHERE active AND smtp_host IS DISTINCT FROM 'invalid'"
            }
            Self::Fetchmail => "UPDATE public.fetchmail_server SET active = false WHERE active",
            Self::WebhookAutomations => {
                "UPDATE public.base_automation SET active = false WHERE active AND id IN \
                 (SELECT a.base_automation_id FROM public.ir_act_server a \
                  WHERE a.state = 'webhook' AND a.base_automation_id IS NOT NULL)"
            }
            Self::BaseUrl => {
                "INSERT INTO public.ir_config_parameter (key, value) VALUES ('web.base.url', $1) \
                 ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value \
                 WHERE public.ir_config_parameter.value IS DISTINCT FROM EXCLUDED.value"
            }
            Self::Passwords => {
                "UPDATE public.res_users SET password = $1 \
                 WHERE active AND password IS DISTINCT FROM $1"
            }
            Self::TwoFactor => {
                "UPDATE public.res_users SET totp_secret = NULL WHERE totp_secret IS NOT NULL"
            }
            Self::TwoFactorPolicy => {
                "UPDATE public.ir_config_parameter SET value = '' \
                 WHERE key = 'auth_totp.policy' AND value <> ''"
            }
            Self::TrustedDevices => "DELETE FROM public.auth_totp_device",
            Self::ApiKeys => "DELETE FROM public.res_users_apikeys",
            Self::PartnerEmails => {
                "UPDATE public.res_partner \
                 SET email = 'partner-' || id || '@example.invalid' \
                 WHERE email IS NOT NULL AND email <> '' \
                 AND email <> 'partner-' || id || '@example.invalid'"
            }
            Self::PartnerNormalizedEmails => {
                "UPDATE public.res_partner \
                 SET email_normalized = 'partner-' || id || '@example.invalid' \
                 WHERE email_normalized IS NOT NULL AND email_normalized <> '' \
                 AND email_normalized <> 'partner-' || id || '@example.invalid'"
            }
            Self::PartnerPhones => {
                "UPDATE public.res_partner SET phone = NULL WHERE phone IS NOT NULL"
            }
            Self::PartnerSanitizedPhones => {
                "UPDATE public.res_partner SET phone_sanitized = NULL \
                 WHERE phone_sanitized IS NOT NULL"
            }
            Self::PartnerMobiles => {
                "UPDATE public.res_partner SET mobile = NULL WHERE mobile IS NOT NULL"
            }
            Self::PartnerStreets => {
                "UPDATE public.res_partner SET street = NULL, street2 = NULL \
                 WHERE street IS NOT NULL OR street2 IS NOT NULL"
            }
            Self::BankAccounts => {
                "UPDATE public.res_partner_bank \
                 SET acc_number = 'ANON-' || id, sanitized_acc_number = 'ANON-' || id \
                 WHERE acc_number IS DISTINCT FROM 'ANON-' || id \
                 OR sanitized_acc_number IS DISTINCT FROM 'ANON-' || id"
            }
        }
    }

    /// What the step does, for people.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SubscriptionCode => "subscription code cleared",
            Self::DatabaseUuid => "new database UUID",
            Self::MailServers => "outgoing mail servers switched off",
            Self::Fetchmail => "incoming mail servers switched off",
            Self::WebhookAutomations => "webhook automation rules switched off",
            Self::BaseUrl => "web.base.url set to the instance URL",
            Self::Passwords => "active users' passwords set to the dev password",
            Self::TwoFactor => "two-factor authentication turned off",
            Self::TwoFactorPolicy => "two-factor policy turned off",
            Self::TrustedDevices => "remembered two-factor devices removed",
            Self::ApiKeys => "API keys removed",
            Self::PartnerEmails => "partner emails replaced",
            Self::PartnerNormalizedEmails => "partner normalized emails replaced",
            Self::PartnerPhones => "partner phones cleared",
            Self::PartnerSanitizedPhones => "partner sanitized phones cleared",
            Self::PartnerMobiles => "partner mobiles cleared",
            Self::PartnerStreets => "partner street lines cleared",
            Self::BankAccounts => "bank account numbers replaced",
        }
    }
}

impl fmt::Display for SafetyStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// The development password every active user gets (dev logins and up),
/// and its Odoo hash.
#[derive(Clone, PartialEq, Eq)]
pub struct DevLogin {
    /// The password, shown once to the person who asked for the level.
    pub password: String,
    hash: String,
}

impl fmt::Debug for DevLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DevLogin(****)")
    }
}

impl DevLogin {
    /// A fresh random password, hashed with Odoo's rounds (off the async
    /// threads: it takes a moment).
    ///
    /// # Errors
    /// The system random source failed, as text.
    pub async fn generate() -> Result<Self, String> {
        let password = random_password()?;
        let p = password.clone();
        let hash = tokio::task::spawn_blocking(move || hash_dev_password(&p))
            .await
            .map_err(|e| e.to_string())??;
        Ok(Self { password, hash })
    }

    /// A fresh random password hashed with `rounds` (tests: fewer rounds).
    #[cfg(test)]
    pub(crate) fn with_rounds(rounds: u32) -> Self {
        let password = random_password().expect("random");
        let hash = hash_with_random_salt(&password, rounds).expect("random");
        Self { password, hash }
    }

    /// The stored form, `$pbkdf2-sha512$…`.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }
}

/// Letters and digits that can't be mistaken for each other.
const PASSWORD_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyzABCDEFGHJKMNPQRSTUVWXYZ23456789";

fn random_password() -> Result<String, String> {
    let mut out = String::with_capacity(DEV_PASSWORD_LEN);
    // Rejection sampling keeps every character equally likely.
    let limit = 256 - (256 % PASSWORD_ALPHABET.len());
    while out.len() < DEV_PASSWORD_LEN {
        let mut buf = [0u8; 32];
        getrandom::fill(&mut buf).map_err(|e| format!("system random source: {e}"))?;
        for b in buf {
            if usize::from(b) < limit && out.len() < DEV_PASSWORD_LEN {
                out.push(char::from(
                    PASSWORD_ALPHABET[usize::from(b) % PASSWORD_ALPHABET.len()],
                ));
            }
        }
    }
    Ok(out)
}

/// A random (version 4) UUID, as Odoo writes `database.uuid`.
///
/// # Errors
/// The system random source failed, as text.
pub fn random_uuid() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("system random source: {e}"))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// What [`apply`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyPlan {
    /// The level.
    pub level: SafetyLevel,
    /// Give the database a new UUID. Off only for a restore that keeps the
    /// UUID on purpose (a moved database); the report says so.
    pub new_uuid: bool,
    /// HTTP port of the instance that will run the database, when fixed:
    /// `web.base.url` becomes `http://localhost:<port>` and is frozen.
    /// `None` sets [`PLACEHOLDER_BASE_URL`], unfrozen.
    pub http_port: Option<u16>,
    /// The development password (needed from dev logins up).
    pub dev_login: Option<DevLogin>,
}

impl SafetyPlan {
    /// The plan for `level`, generating the development password when the
    /// level needs one.
    ///
    /// # Errors
    /// The system random source failed, as text.
    pub async fn new(
        level: SafetyLevel,
        new_uuid: bool,
        http_port: Option<u16>,
    ) -> Result<Self, String> {
        let dev_login = if level.includes(SafetyLevel::DevLogins) {
            Some(DevLogin::generate().await?)
        } else {
            None
        };
        Ok(Self {
            level,
            new_uuid,
            http_port,
            dev_login,
        })
    }

    /// The URL `web.base.url` gets, and whether it is frozen.
    #[must_use]
    pub fn base_url(&self) -> (String, bool) {
        match self.http_port {
            Some(port) if port > 0 => (format!("http://localhost:{port}"), true),
            _ => (PLACEHOLDER_BASE_URL.to_owned(), false),
        }
    }
}

/// One line of the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SafetyStepReport {
    /// The step.
    pub step: SafetyStep,
    /// Rows it changed (0 when skipped).
    pub rows: u64,
    /// Why it did not run, e.g. the module that adds its table is not
    /// installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
}

/// What [`apply`] changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SafetyReport {
    /// The level applied.
    pub level: SafetyLevel,
    /// When it was applied (the server's clock), UTC,
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<String>,
    /// Each step of the level, in order.
    pub steps: Vec<SafetyStepReport>,
}

impl SafetyReport {
    /// The line for `step`.
    #[must_use]
    pub fn step(&self, step: SafetyStep) -> Option<&SafetyStepReport> {
        self.steps.iter().find(|s| s.step == step)
    }
}

/// [`apply`] failed; nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SafetyError {
    /// The plan can't be applied as given.
    #[error("{0}")]
    Plan(String),
    /// A step failed; every step was rolled back.
    #[error("{step} failed, nothing was changed: {message}")]
    Step {
        /// The step.
        step: SafetyStep,
        /// PostgreSQL's message.
        message: String,
    },
    /// The database could not be read or the transaction not finished.
    #[error("PostgreSQL: {0}")]
    Server(String),
}

/// Runs the steps of `plan.level` on the database `client` is connected to,
/// in one transaction that ends by writing [`SAFETY_LEVEL_KEY`]. Odoo's own
/// `odoo-bin neutralize` must have run first.
///
/// # Errors
/// See [`SafetyError`]; on any error nothing was changed.
pub async fn apply(
    client: &mut tokio_postgres::Client,
    plan: &SafetyPlan,
    timeout: Duration,
) -> Result<SafetyReport, SafetyError> {
    let password_hash = match (&plan.dev_login, plan.level.includes(SafetyLevel::DevLogins)) {
        (Some(d), true) => Some(d.hash().to_owned()),
        (None, true) => {
            return Err(SafetyError::Plan(format!(
                "level {} needs a development password",
                plan.level
            )));
        }
        (_, false) => None,
    };
    let uuid = if plan.new_uuid {
        Some(random_uuid().map_err(SafetyError::Plan)?)
    } else {
        None
    };
    let (base_url, freeze) = plan.base_url();
    let work = async {
        let tx = client.transaction().await.map_err(server)?;
        let columns = present_columns(&tx).await.map_err(server)?;
        let mut steps = Vec::new();
        for step in SafetyStep::for_level(plan.level) {
            let missing = |needs: &'static [(&'static str, &'static str)]| {
                needs
                    .iter()
                    .find(|(t, c)| !columns.contains(&((*t).to_owned(), (*c).to_owned())))
                    .copied()
            };
            let mut sql = step.sql();
            if let Some((table, column)) = missing(step.needs()) {
                match step.renamed() {
                    Some((needs, renamed_sql)) if missing(needs).is_none() => sql = renamed_sql,
                    _ => {
                        let why = if columns.iter().any(|(t, _)| t == table) {
                            format!("no column {table}.{column}")
                        } else {
                            format!("no table {table} (module not installed)")
                        };
                        steps.push(skipped(step, why));
                        continue;
                    }
                }
            }
            let failed = |e: tokio_postgres::Error| SafetyError::Step {
                step,
                message: pg_message(&e),
            };
            let rows = match step {
                SafetyStep::DatabaseUuid => {
                    let Some(uuid) = &uuid else {
                        steps.push(skipped(step, "the database UUID was kept, as asked".into()));
                        continue;
                    };
                    run(&tx, sql, &[uuid]).await.map_err(failed)?
                }
                SafetyStep::BaseUrl => {
                    let freeze_value = if freeze { "True" } else { "" };
                    run(&tx, sql, &[&base_url]).await.map_err(failed)?
                        + tx.execute(
                            "INSERT INTO public.ir_config_parameter (key, value) \
                             VALUES ('web.base.url.freeze', $1) \
                             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value \
                             WHERE public.ir_config_parameter.value \
                                   IS DISTINCT FROM EXCLUDED.value",
                            &[&freeze_value],
                        )
                        .await
                        .map_err(failed)?
                }
                SafetyStep::Passwords => {
                    let hash = password_hash.as_deref().unwrap_or_default();
                    run(&tx, sql, &[&hash]).await.map_err(failed)?
                }
                _ => run(&tx, sql, &[]).await.map_err(failed)?,
            };
            steps.push(SafetyStepReport {
                step,
                rows,
                skipped: None,
            });
        }
        let applied_at: String = tx
            .query_one(
                "SELECT to_char(pg_catalog.now() AT TIME ZONE 'UTC', \
                                'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
                &[],
            )
            .await
            .and_then(|r| r.try_get(0))
            .map_err(server)?;
        let report = SafetyReport {
            level: plan.level,
            applied_at: Some(applied_at),
            steps,
        };
        let stored = serde_json::to_string(&report)
            .map_err(|e| SafetyError::Plan(format!("the report could not be written: {e}")))?;
        // The level and its report land together, last: a failed step above
        // leaves neither.
        tx.execute(
            "INSERT INTO public.ir_config_parameter (key, value) VALUES ($1, $2), ($3, $4) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
            &[
                &SAFETY_LEVEL_KEY,
                &plan.level.as_str(),
                &SAFETY_REPORT_KEY,
                &stored,
            ],
        )
        .await
        .map_err(server)?;
        tx.commit().await.map_err(server)?;
        Ok(report)
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(done) => done,
        Err(_) => Err(SafetyError::Server(format!(
            "no answer within {timeout:?}; nothing was changed"
        ))),
    }
}

fn skipped(step: SafetyStep, why: String) -> SafetyStepReport {
    SafetyStepReport {
        step,
        rows: 0,
        skipped: Some(why),
    }
}

fn server(e: tokio_postgres::Error) -> SafetyError {
    SafetyError::Server(pg_message(&e))
}

async fn run(
    tx: &tokio_postgres::Transaction<'_>,
    sql: &str,
    params: &[&(dyn ToSql + Sync)],
) -> Result<u64, tokio_postgres::Error> {
    tx.execute(sql, params).await
}

/// Every `(table, column)` of `public` in the tables some step needs.
async fn present_columns(
    tx: &tokio_postgres::Transaction<'_>,
) -> Result<HashSet<(String, String)>, tokio_postgres::Error> {
    let mut tables: Vec<&str> = SafetyStep::ALL
        .iter()
        .flat_map(|s| {
            s.needs()
                .iter()
                .chain(s.renamed().map_or(&[][..], |(needs, _)| needs))
                .map(|(t, _)| *t)
        })
        .collect();
    tables.sort_unstable();
    tables.dedup();
    tx.query(
        "SELECT table_name::text, column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = ANY($1)",
        &[&tables],
    )
    .await?
    .into_iter()
    .map(|r| Ok((r.try_get(0)?, r.try_get(1)?)))
    .collect()
}
