//! The production check before an instance starts (17.4): what is still
//! live in a database Odoo has not neutralized, read without changing
//! anything.
//!
//! A database warns when it is not neutralized **and** something in it
//! reaches outside the machine: an active outgoing mail server, an enabled
//! payment provider or a `web.base.url` that is not local. Enabled
//! scheduled actions are listed too, but a fresh development database has
//! them on as well, so they alone don't warn.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::NEUTRALIZE_MAIL_HOST;
use crate::db::list::{connect_message, pg_message};
use crate::db::restore::NEUTRALIZED_KEY;
use crate::db::{MAX_LISTED_SERVERS, MailServer, PgTarget};
use crate::envcheck::postgres;

/// Most payment providers named.
pub const MAX_LISTED_PROVIDERS: i64 = 20;

/// What is still live in a database, as the production check sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ProductionCheck {
    /// The database.
    pub database: String,
    /// It exists (Odoo creates a missing one empty; nothing to warn about).
    pub exists: bool,
    /// Odoo's `database.is_neutralized` flag is set.
    pub neutralized: bool,
    /// Active outgoing mail servers that send somewhere other than this
    /// machine (at most [`MAX_LISTED_SERVERS`]).
    pub mail_servers: Vec<MailServer>,
    /// Enabled scheduled actions.
    pub crons: i64,
    /// Codes of enabled (not test-mode) payment providers, e.g. `stripe`
    /// (at most [`MAX_LISTED_PROVIDERS`]).
    pub payment_providers: Vec<String>,
    /// `web.base.url`, when it points somewhere other than this machine.
    pub base_url: Option<String>,
    /// Whether to warn before starting.
    pub warn: bool,
}

impl ProductionCheck {
    /// What is live, one short line each, for a message.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.mail_servers {
            out.push(match &s.host {
                Some(h) => format!("outgoing mail server {:?} ({h})", s.name),
                None => format!("outgoing mail server {:?}", s.name),
            });
        }
        for p in &self.payment_providers {
            out.push(format!("payment provider {p} enabled"));
        }
        if let Some(url) = &self.base_url {
            out.push(format!("web.base.url is {url}"));
        }
        if self.crons > 0 {
            out.push(format!("{} scheduled actions enabled", self.crons));
        }
        out
    }

    fn decide(mut self) -> Self {
        self.warn = self.exists
            && !self.neutralized
            && (!self.mail_servers.is_empty()
                || !self.payment_providers.is_empty()
                || self.base_url.is_some());
        self
    }
}

/// Whether `host` is this machine: `localhost` (and `*.localhost`), a
/// loopback or unspecified address, or empty.
#[must_use]
pub fn is_local_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let h = h
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(&h);
    if h.is_empty() || h == "localhost" || h.ends_with(".localhost") {
        return true;
    }
    h.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// The host of a URL (`scheme://[user@]host[:port]/…`); the whole text when
/// it has no scheme.
fn url_host(url: &str) -> &str {
    let rest = url.trim().split_once("://").map_or(url.trim(), |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host_port.starts_with('[') {
        // `[::1]:8069`
        return host_port
            .split_once(']')
            .map_or(host_port, |(h, _)| &host_port[..=h.len()]);
    }
    host_port.split(':').next().unwrap_or("")
}

/// Reads [`ProductionCheck`] for `database` on `target`'s server. Only
/// reads: nothing in the database changes.
///
/// # Errors
/// The server could not be reached or read, as text.
pub async fn production_check(
    target: &PgTarget,
    database: &str,
    timeout: Duration,
) -> Result<ProductionCheck, String> {
    let conn = postgres::connect(target, timeout)
        .await
        .map_err(connect_message)?;
    let exists = tokio::time::timeout(
        timeout,
        conn.client.query_opt(
            "SELECT 1 FROM pg_catalog.pg_database WHERE datname = $1",
            &[&database],
        ),
    )
    .await
    .map_err(|_| format!("no answer within {timeout:?}"))?
    .map_err(|e| pg_message(&e))?
    .is_some();
    if !exists {
        return Ok(ProductionCheck {
            database: database.to_owned(),
            ..ProductionCheck::default()
        });
    }
    let client = postgres::connect_db(target, &conn.place, database, timeout).await?;
    drop(conn);
    match tokio::time::timeout(timeout, read(&client, database)).await {
        Ok(Ok(check)) => Ok(check.decide()),
        Ok(Err(e)) => Err(pg_message(&e)),
        Err(_) => Err(format!("no answer within {timeout:?}")),
    }
}

/// Whether `table` has `column` (both in `public`).
async fn has(
    client: &tokio_postgres::Client,
    table: &str,
    column: &str,
) -> Result<bool, tokio_postgres::Error> {
    client
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2)",
            &[&table, &column],
        )
        .await?
        .try_get(0)
}

pub(super) async fn read(
    client: &tokio_postgres::Client,
    database: &str,
) -> Result<ProductionCheck, tokio_postgres::Error> {
    let mut out = ProductionCheck {
        database: database.to_owned(),
        exists: true,
        ..ProductionCheck::default()
    };
    if has(client, "ir_config_parameter", "value").await? {
        let rows = client
            .query(
                "SELECT key::text, value::text FROM public.ir_config_parameter \
                 WHERE key IN ($1, 'web.base.url')",
                &[&NEUTRALIZED_KEY],
            )
            .await?;
        for row in rows {
            let key: String = row.try_get(0)?;
            let value: Option<String> = row.try_get(1)?;
            let value = value.unwrap_or_default();
            if key == NEUTRALIZED_KEY {
                out.neutralized = !value.trim().is_empty();
            } else if !is_local_host(url_host(&value)) {
                out.base_url = Some(value.trim().chars().take(512).collect());
            }
        }
    }
    if has(client, "ir_mail_server", "smtp_host").await? {
        // Local hosts (a catcher) are filtered below, so ask for a few more.
        let rows = client
            .query(
                "SELECT name::text, smtp_host::text FROM public.ir_mail_server \
                 WHERE active AND coalesce(smtp_host, '') <> $1 \
                 ORDER BY sequence, id LIMIT $2",
                &[&NEUTRALIZE_MAIL_HOST, &(MAX_LISTED_SERVERS * 2)],
            )
            .await?;
        for row in rows {
            let host: Option<String> = row.try_get(1)?;
            if host.as_deref().is_some_and(is_local_host) {
                continue;
            }
            out.mail_servers.push(MailServer {
                name: row.try_get::<_, Option<String>>(0)?.unwrap_or_default(),
                host,
            });
        }
        out.mail_servers
            .truncate(usize::try_from(MAX_LISTED_SERVERS).unwrap_or(20));
    }
    if has(client, "ir_cron", "active").await? {
        out.crons = client
            .query_one("SELECT count(*) FROM public.ir_cron WHERE active", &[])
            .await?
            .try_get(0)?;
    }
    // Odoo 19 marks a live provider `state = 'enabled'`; Odoo 20 dropped
    // `state` for `is_live` (and archives with `active`).
    let providers_sql = if !has(client, "payment_provider", "code").await? {
        None
    } else if has(client, "payment_provider", "state").await? {
        Some(
            "SELECT DISTINCT code::text FROM public.payment_provider \
             WHERE state = 'enabled' ORDER BY 1 LIMIT $1",
        )
    } else if has(client, "payment_provider", "is_live").await? {
        Some(if has(client, "payment_provider", "active").await? {
            "SELECT DISTINCT code::text FROM public.payment_provider \
             WHERE is_live AND active IS NOT FALSE ORDER BY 1 LIMIT $1"
        } else {
            "SELECT DISTINCT code::text FROM public.payment_provider \
             WHERE is_live ORDER BY 1 LIMIT $1"
        })
    } else {
        None
    };
    if let Some(sql) = providers_sql {
        out.payment_providers = client
            .query(sql, &[&MAX_LISTED_PROVIDERS])
            .await?
            .into_iter()
            .map(|r| {
                r.try_get::<_, Option<String>>(0)
                    .map(Option::unwrap_or_default)
            })
            .collect::<Result<_, _>>()?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_hosts_are_this_machine_only() {
        for h in [
            "localhost",
            "LOCALHOST.",
            "odoo.localhost",
            "127.0.0.1",
            "127.3.2.1",
            "::1",
            "[::1]",
            "0.0.0.0",
            "",
            " ",
        ] {
            assert!(is_local_host(h), "{h:?}");
        }
        for h in [
            "erp.client.example",
            "192.168.1.10",
            "10.0.0.2",
            "localhost.example",
            "smtp.gmail.com",
            "2001:db8::1",
        ] {
            assert!(!is_local_host(h), "{h:?}");
        }
    }

    #[test]
    fn url_hosts() {
        let cases = [
            ("http://localhost:8069", "localhost"),
            ("https://erp.client.example/web?x=1", "erp.client.example"),
            ("http://user:pw@shop.example:443/", "shop.example"),
            ("http://[::1]:8069/web", "[::1]"),
            ("localhost:8069", "localhost"),
            ("", ""),
        ];
        for (url, host) in cases {
            assert_eq!(url_host(url), host, "{url}");
        }
    }

    #[test]
    fn only_outside_facing_things_warn() {
        let base = ProductionCheck {
            database: "d".into(),
            exists: true,
            crons: 12,
            ..ProductionCheck::default()
        };
        assert!(!base.clone().decide().warn, "crons alone don't warn");
        let live = ProductionCheck {
            base_url: Some("https://erp.client.example".into()),
            ..base.clone()
        };
        assert!(live.clone().decide().warn);
        assert!(
            !ProductionCheck {
                neutralized: true,
                ..live.clone()
            }
            .decide()
            .warn
        );
        assert!(
            !ProductionCheck {
                exists: false,
                ..live
            }
            .decide()
            .warn
        );
        let mail = ProductionCheck {
            mail_servers: vec![MailServer {
                name: "client".into(),
                host: Some("smtp.client.example".into()),
            }],
            payment_providers: vec!["stripe".into()],
            ..base
        }
        .decide();
        assert!(mail.warn);
        assert_eq!(
            mail.lines(),
            [
                "outgoing mail server \"client\" (smtp.client.example)",
                "payment provider stripe enabled",
                "12 scheduled actions enabled",
            ]
        );
    }
}
