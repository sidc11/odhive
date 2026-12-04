//! The safety facts a database carries: Odoo's neutralized flag, the level
//! OdHive made it safe at and the report of what that changed (17.3).
//!
//! The report is stored inside the database itself (`ir_config_parameter`
//! [`SAFETY_REPORT_KEY`], next to [`SAFETY_LEVEL_KEY`]), written in the
//! same transaction as the steps: it can't disagree with what was changed,
//! it goes along with a copy or a backup of the database, and it goes away
//! with the database. Reading it never changes anything.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{SAFETY_LEVEL_KEY, SAFETY_REPORT_KEY, SafetyLevel, SafetyReport};
use crate::db::PgTarget;
use crate::db::list::{connect_message, pg_message};
use crate::db::restore::NEUTRALIZED_KEY;
use crate::envcheck::postgres;

/// Largest stored report read, in bytes. OdHive's own reports are a few
/// kilobytes; anything bigger was not written by OdHive.
pub const MAX_STORED_REPORT_BYTES: i32 = 64 * 1024;

/// What a database says about how safe it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DatabaseSafety {
    /// The database.
    pub database: String,
    /// Odoo's `database.is_neutralized` flag is set.
    pub neutralized: bool,
    /// The level OdHive made it safe at, when it did.
    pub level: Option<SafetyLevel>,
    /// What that level changed: each step, its row count, and why a step
    /// was skipped. Never holds the development password.
    pub report: Option<SafetyReport>,
    /// Why a stored level or report could not be used, when it could not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Reads [`DatabaseSafety`] from `database` on `target`'s server. A database
/// without `ir_config_parameter` (not an Odoo database) is neither
/// neutralized nor made safe.
///
/// # Errors
/// The server could not be reached or read, as text.
pub async fn read(
    target: &PgTarget,
    database: &str,
    timeout: Duration,
) -> Result<DatabaseSafety, String> {
    let conn = postgres::connect(target, timeout)
        .await
        .map_err(connect_message)?;
    let client = postgres::connect_db(target, &conn.place, database, timeout).await?;
    drop(conn);
    match tokio::time::timeout(timeout, read_params(&client)).await {
        Ok(Ok(params)) => Ok(interpret(database, params)),
        Ok(Err(e)) => Err(pg_message(&e)),
        Err(_) => Err(format!("no answer within {timeout:?}")),
    }
}

/// The three stored values, raw.
#[derive(Debug, Default)]
pub(super) struct StoredParams {
    pub(super) neutralized: Option<String>,
    pub(super) level: Option<String>,
    /// `Err(len)` when the stored text is longer than
    /// [`MAX_STORED_REPORT_BYTES`].
    pub(super) report: Option<Result<String, i32>>,
}

pub(super) async fn read_params(
    client: &tokio_postgres::Client,
) -> Result<StoredParams, tokio_postgres::Error> {
    let table: bool = client
        .query_one(
            "SELECT pg_catalog.to_regclass('public.ir_config_parameter') IS NOT NULL",
            &[],
        )
        .await?
        .try_get(0)?;
    let mut out = StoredParams::default();
    if !table {
        return Ok(out);
    }
    // Only the length of an oversized value is read back.
    let rows = client
        .query(
            "SELECT key::text, \
                    CASE WHEN octet_length(value) <= $4 THEN value::text END, \
                    octet_length(value) \
             FROM public.ir_config_parameter WHERE key IN ($1, $2, $3)",
            &[
                &NEUTRALIZED_KEY,
                &SAFETY_LEVEL_KEY,
                &SAFETY_REPORT_KEY,
                &MAX_STORED_REPORT_BYTES,
            ],
        )
        .await?;
    for row in rows {
        let key: String = row.try_get(0)?;
        let value: Option<String> = row.try_get(1)?;
        let len: Option<i32> = row.try_get(2)?;
        match key.as_str() {
            NEUTRALIZED_KEY => out.neutralized = value,
            SAFETY_LEVEL_KEY => out.level = value,
            SAFETY_REPORT_KEY => {
                out.report = match value {
                    Some(v) => Some(Ok(v)),
                    None => len.map(Err),
                };
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Turns the raw values into [`DatabaseSafety`]: a level OdHive doesn't
/// know, a report it can't read or one for another level is not shown, and
/// `note` says why.
pub(super) fn interpret(database: &str, params: StoredParams) -> DatabaseSafety {
    let mut notes = Vec::new();
    let neutralized = params.neutralized.is_some_and(|v| !v.trim().is_empty());
    let level = params
        .level
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .and_then(|v| match v.parse::<SafetyLevel>() {
            Ok(l) => Some(l),
            Err(_) => {
                notes.push("the stored safety level is not one OdHive knows".to_owned());
                None
            }
        });
    let report = match params.report {
        None => None,
        Some(Err(len)) => {
            notes.push(format!(
                "the stored safety report is {len} bytes, more than OdHive writes"
            ));
            None
        }
        Some(Ok(text)) => match serde_json::from_str::<SafetyReport>(&text) {
            Ok(r) if Some(r.level) == level => Some(r),
            Ok(_) => {
                notes.push("the stored safety report is for another level".to_owned());
                None
            }
            Err(_) => {
                notes.push("the stored safety report could not be read".to_owned());
                None
            }
        },
    };
    if level.is_some() && report.is_none() && notes.is_empty() {
        notes.push("made safe before OdHive kept a report".to_owned());
    }
    DatabaseSafety {
        database: database.to_owned(),
        neutralized,
        level,
        report,
        note: (!notes.is_empty()).then(|| notes.join("; ")),
    }
}
