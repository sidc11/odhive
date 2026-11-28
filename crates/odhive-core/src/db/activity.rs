//! What the server is doing right now on a project's databases:
//! `pg_stat_activity`, limited to the databases Odoo would offer for the
//! project (the same rules as [`super::list()`]).

use std::time::Duration;

use serde::Serialize;
use tokio_postgres::Client;

use super::list::{DbFilter, owned_databases, pg_message};
use super::{ConnectionSettings, PgTarget};
use crate::envcheck::{Check, CheckId, Status, postgres};
use crate::syslib::PackageManager;

/// A running query (or an open transaction) at least this old is long.
pub const LONG_QUERY_MS: i64 = 5_000;
/// Most sessions sent; the oldest queries first, so the long ones stay.
pub const MAX_SESSIONS: usize = 500;
/// Longest query text sent, in bytes (PostgreSQL keeps 1024 by default,
/// `track_activity_query_size`).
pub const MAX_QUERY_LEN: usize = 8 * 1024;
/// `application_name` of OdHive's own connections, left out.
const OWN_APPLICATION: &str = "odhive";
/// What PostgreSQL shows instead of another role's query.
const HIDDEN_QUERY: &str = "<insufficient privilege>";

/// One connection to one of the project's databases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct Session {
    /// Server process id.
    pub pid: i32,
    /// Database connected to.
    pub database: String,
    /// Role logged in as.
    pub user: Option<String>,
    /// The client's `application_name`, e.g. `odoo-12345` (Odoo's worker
    /// pid).
    pub application: String,
    /// Client address; `null` for a Unix socket.
    pub client: Option<String>,
    /// `active`, `idle`, `idle in transaction`, `idle in transaction
    /// (aborted)`, `fastpath function call` or `disabled`; `null` when the
    /// role may not see it.
    pub state: Option<String>,
    /// The running query, or the last one when idle; `null` when the role
    /// may not see it (`hidden`).
    pub query: Option<String>,
    /// Whether the query was cut at [`MAX_QUERY_LEN`] bytes.
    pub query_truncated: bool,
    /// Whether the session belongs to a role whose queries this role may
    /// not see.
    pub hidden: bool,
    /// Milliseconds since the query started.
    pub query_ms: Option<i64>,
    /// Milliseconds since the transaction started.
    pub transaction_ms: Option<i64>,
    /// Milliseconds since `state` last changed.
    pub state_ms: Option<i64>,
    /// Milliseconds since the connection was made.
    pub connected_ms: Option<i64>,
    /// What the session waits for, e.g. `Lock`, `IO`, `Client`.
    pub wait_event_type: Option<String>,
    /// e.g. `transactionid`, `relation`, `ClientRead`.
    pub wait_event: Option<String>,
    /// Whether it waits for a lock another session holds.
    pub waiting_on_lock: bool,
    /// Sessions holding the lock it waits for (`pg_blocking_pids`).
    pub blocked_by: Vec<i32>,
    /// A query running, or a transaction open, for [`LONG_QUERY_MS`] or
    /// more.
    pub long: bool,
    /// Ids of the project's instances using this database.
    pub instances: Vec<String>,
}

/// [`activity`]'s answer.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Activity {
    /// Sessions, running queries first, the longest first.
    pub sessions: Vec<Session>,
    /// Sessions left out beyond [`MAX_SESSIONS`].
    pub omitted: usize,
    /// The project's databases looked at, by name.
    pub databases: Vec<String>,
    /// Milliseconds after which a query is `long`.
    pub long_query_ms: i64,
    /// Set when the server could not be used; `sessions` is then empty.
    pub error: Option<Check>,
    /// The connection settings used (never the password).
    pub settings: ConnectionSettings,
}

/// Reads `pg_stat_activity` on `target`'s server for the databases Odoo
/// would list for this role, filtered by `dbfilter` (see [`super::list()`]).
/// OdHive's own connections are left out. `uses` pairs an instance id with
/// its database. Never fails: a server that cannot be used is reported in
/// [`Activity::error`].
pub async fn activity(
    target: &PgTarget,
    dbfilter: Option<&str>,
    uses: &[(String, String)],
    pm: Option<PackageManager>,
    timeout: Duration,
) -> Activity {
    let mut out = Activity {
        sessions: Vec::new(),
        omitted: 0,
        databases: Vec::new(),
        long_query_ms: LONG_QUERY_MS,
        error: None,
        settings: target.settings(),
    };
    let conn = match postgres::connect(target, timeout).await {
        Ok(c) => c,
        Err(e) => {
            out.error = Some(postgres::failure_check(target, e, None, pm));
            return out;
        }
    };
    let failed = |what: &str, e: &tokio_postgres::Error| {
        let mut c = Check::new(CheckId::Postgresql, Status::Error, what);
        c.details.push(pg_message(e));
        c.location = Some(conn.label());
        c
    };
    let read = async {
        let filter = DbFilter::parse(dbfilter);
        let databases: Vec<String> = owned_databases(&conn.client)
            .await
            .map_err(|e| failed("Connected, but the databases could not be listed", &e))?
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| filter.allows(name))
            .collect();
        let sessions = if databases.is_empty() {
            Vec::new()
        } else {
            sessions(&conn.client, &databases)
                .await
                .map_err(|e| failed("Connected, but the activity could not be read", &e))?
        };
        Ok::<_, Check>((databases, sessions))
    };
    let (databases, mut sessions) = match tokio::time::timeout(timeout * 2, read).await {
        Ok(Ok(found)) => found,
        Ok(Err(check)) => {
            out.error = Some(check);
            return out;
        }
        Err(_) => {
            let mut c = Check::new(
                CheckId::Postgresql,
                Status::Error,
                "Connected, but the server did not answer in time",
            );
            c.details
                .push(format!("no answer within {:?}", timeout * 2));
            c.location = Some(conn.label());
            out.error = Some(c);
            return out;
        }
    };
    for s in &mut sessions {
        s.instances = uses
            .iter()
            .filter(|(_, db)| *db == s.database)
            .map(|(id, _)| id.clone())
            .collect();
    }
    sort(&mut sessions);
    out.omitted = sessions.len().saturating_sub(MAX_SESSIONS);
    sessions.truncate(MAX_SESSIONS);
    out.sessions = sessions;
    out.databases = databases;
    out
}

/// Client sessions on `databases`, without this one and OdHive's own.
async fn sessions(
    client: &Client,
    databases: &[String],
) -> Result<Vec<Session>, tokio_postgres::Error> {
    // Durations are computed by the server, against its own clock. A
    // session the role may not see has a NULL `backend_type`.
    let rows = client
        .query(
            "SELECT a.pid, a.datname::text, a.usename::text, \
                    coalesce(a.application_name, ''), host(a.client_addr), \
                    a.state, a.query, a.wait_event_type, a.wait_event, \
                    pg_catalog.pg_blocking_pids(a.pid), \
                    (extract(epoch FROM now() - a.query_start) * 1000)::int8, \
                    (extract(epoch FROM now() - a.xact_start) * 1000)::int8, \
                    (extract(epoch FROM now() - a.state_change) * 1000)::int8, \
                    (extract(epoch FROM now() - a.backend_start) * 1000)::int8 \
             FROM pg_catalog.pg_stat_activity a \
             WHERE a.datname::text = ANY($1::text[]) \
               AND (a.backend_type = 'client backend' OR a.backend_type IS NULL) \
               AND a.pid <> pg_catalog.pg_backend_pid() \
               AND coalesce(a.application_name, '') <> $2",
            &[&databases, &OWN_APPLICATION],
        )
        .await?;
    rows.iter()
        .map(|r| {
            let state: Option<String> = r.try_get(5)?;
            let query: Option<String> = r.try_get(6)?;
            let wait_event_type: Option<String> = r.try_get(7)?;
            let blocked_by: Option<Vec<i32>> = r.try_get(9)?;
            let hidden = query.as_deref() == Some(HIDDEN_QUERY);
            let (query, query_truncated) = match query {
                Some(q) if !hidden => {
                    let (q, cut) = clip(q, MAX_QUERY_LEN);
                    (Some(q), cut)
                }
                _ => (None, false),
            };
            let mut s = Session {
                pid: r.try_get(0)?,
                database: r.try_get(1)?,
                user: r.try_get(2)?,
                application: r.try_get(3)?,
                client: r.try_get(4)?,
                waiting_on_lock: wait_event_type.as_deref() == Some("Lock"),
                state,
                query,
                query_truncated,
                hidden,
                wait_event_type,
                wait_event: r.try_get(8)?,
                blocked_by: blocked_by.unwrap_or_default(),
                query_ms: r.try_get(10)?,
                transaction_ms: r.try_get(11)?,
                state_ms: r.try_get(12)?,
                connected_ms: r.try_get(13)?,
                long: false,
                instances: Vec::new(),
            };
            s.long = is_long(&s);
            Ok(s)
        })
        .collect()
}

/// A query running, or a transaction left open while idle, for
/// [`LONG_QUERY_MS`] or more.
fn is_long(s: &Session) -> bool {
    let at_least = |ms: Option<i64>| ms.is_some_and(|ms| ms >= LONG_QUERY_MS);
    match s.state.as_deref() {
        Some("active" | "fastpath function call") => at_least(s.query_ms),
        Some(st) if st.starts_with("idle in transaction") => at_least(s.transaction_ms),
        _ => false,
    }
}

/// Running first, then open transactions, then the rest; within each, the
/// oldest first; then by pid.
fn sort(sessions: &mut [Session]) {
    let rank = |s: &Session| match s.state.as_deref() {
        Some("active" | "fastpath function call") => 0,
        Some(st) if st.starts_with("idle in transaction") => 1,
        _ => 2,
    };
    let age = |s: &Session| match rank(s) {
        0 => s.query_ms,
        1 => s.transaction_ms,
        _ => s.state_ms,
    };
    sessions.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| age(b).cmp(&age(a)))
            .then_with(|| a.pid.cmp(&b.pid))
    });
}

/// `text` cut to at most `max` bytes on a character boundary.
fn clip(mut text: String, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    (text, true)
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    fn session(pid: i32, state: Option<&str>, query_ms: i64, xact_ms: Option<i64>) -> Session {
        Session {
            pid,
            database: "db".into(),
            user: None,
            application: String::new(),
            client: None,
            state: state.map(str::to_owned),
            query: None,
            query_truncated: false,
            hidden: false,
            query_ms: Some(query_ms),
            transaction_ms: xact_ms,
            state_ms: Some(query_ms),
            connected_ms: None,
            wait_event_type: None,
            wait_event: None,
            waiting_on_lock: false,
            blocked_by: Vec::new(),
            long: false,
            instances: Vec::new(),
        }
    }

    #[test]
    fn long_means_running_or_holding_a_transaction() {
        assert!(is_long(&session(1, Some("active"), LONG_QUERY_MS, None)));
        assert!(!is_long(&session(
            1,
            Some("active"),
            LONG_QUERY_MS - 1,
            None
        )));
        // An idle session's last query is old news.
        assert!(!is_long(&session(1, Some("idle"), 60_000, None)));
        // An open transaction counts from its start, not its last query.
        assert!(is_long(&session(
            1,
            Some("idle in transaction"),
            10,
            Some(LONG_QUERY_MS)
        )));
        assert!(is_long(&session(
            1,
            Some("idle in transaction (aborted)"),
            10,
            Some(9_000)
        )));
        assert!(!is_long(&session(
            1,
            Some("idle in transaction"),
            60_000,
            Some(10)
        )));
        assert!(!is_long(&session(1, None, 60_000, Some(60_000))));
    }

    #[test]
    fn running_queries_come_first_longest_first() {
        let mut all = vec![
            session(1, Some("idle"), 90_000, None),
            session(2, Some("active"), 100, None),
            session(3, Some("idle in transaction"), 5, Some(800)),
            session(4, Some("active"), 7_000, None),
            session(5, None, 1, None),
            session(6, Some("idle"), 100, None),
        ];
        sort(&mut all);
        let pids: Vec<i32> = all.iter().map(|s| s.pid).collect();
        assert_eq!(pids, [4, 2, 3, 1, 6, 5]);
    }

    #[test]
    fn long_queries_are_cut_on_a_character_boundary() {
        assert_eq!(clip("abc".into(), 3), ("abc".into(), false));
        assert_eq!(clip("abcd".into(), 3), ("abc".into(), true));
        // "é" is two bytes: never split it.
        assert_eq!(clip("aé".into(), 2), ("a".into(), true));
    }
}
