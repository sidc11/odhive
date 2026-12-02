//! Outgoing mail servers set up inside an Odoo database (`ir.mail_server`).
//!
//! Odoo sends through an active record of its own before it looks at the
//! `smtp_*` options of `odoo.conf`, so while one is active the project's
//! mail catcher sees nothing from that database. Neutralized databases have
//! them all switched off.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::PgTarget;
use super::list::pg_message;
use crate::envcheck::postgres::{self, ConnectError};

/// Most servers named.
pub const MAX_LISTED_SERVERS: i64 = 20;

/// An active outgoing mail server record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct MailServer {
    /// Its name in Odoo.
    pub name: String,
    /// The host it sends to.
    pub host: Option<String>,
}

/// The active outgoing mail servers of `database` (at most
/// [`MAX_LISTED_SERVERS`], in Odoo's order). A database without the table
/// (not an Odoo database yet) has none.
///
/// # Errors
/// The server could not be reached or read, as text.
pub async fn active_mail_servers(
    target: &PgTarget,
    database: &str,
    timeout: Duration,
) -> Result<Vec<MailServer>, String> {
    let conn = postgres::connect(target, timeout)
        .await
        .map_err(|e| match e {
            ConnectError::Tls(mode) => format!("db_sslmode = {} needs TLS", mode.as_str()),
            ConnectError::Refused { label, .. } => format!("{label}: the login was refused"),
            ConnectError::Unreachable(tried) => tried.join("; "),
        })?;
    let client = postgres::connect_db(target, &conn.place, database, timeout).await?;
    drop(conn);
    let read = async {
        let table: bool = client
            .query_one(
                "SELECT pg_catalog.to_regclass('public.ir_mail_server') IS NOT NULL",
                &[],
            )
            .await?
            .try_get(0)?;
        if !table {
            return Ok(Vec::new());
        }
        client
            .query(
                "SELECT name::text, smtp_host::text FROM public.ir_mail_server \
                 WHERE active ORDER BY sequence, id LIMIT $1",
                &[&MAX_LISTED_SERVERS],
            )
            .await?
            .into_iter()
            .map(|r| {
                Ok(MailServer {
                    name: r.try_get::<_, Option<String>>(0)?.unwrap_or_default(),
                    host: r.try_get(1)?,
                })
            })
            .collect::<Result<Vec<_>, tokio_postgres::Error>>()
    };
    match tokio::time::timeout(timeout, read).await {
        Ok(found) => found.map_err(|e| pg_message(&e)),
        Err(_) => Err(format!("no answer within {timeout:?}")),
    }
}
