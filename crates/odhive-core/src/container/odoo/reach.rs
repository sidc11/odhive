//! How Odoo in an instance container reaches the project's PostgreSQL
//! (18.5).
//!
//! - **OdHive PostgreSQL container (M16):** [`ensure_pg_network`] makes sure
//!   a user-defined bridge network belonging to that PostgreSQL exists
//!   (`odhive-pg-<name>-net`, created with OdHive's labels and refused
//!   without them) and that the PostgreSQL container is connected to it.
//!   The instance container joins the same network
//!   ([`super::OdooContainerSpec::network`]) and reaches PostgreSQL by its
//!   container name on port 5432: no published port is used.
//! - **PostgreSQL on this machine:** reached over [`super::HOST_ALIAS`].
//!   That only works when the server listens on more than loopback, so
//!   [`check_host_postgres`] reads `listen_addresses` and
//!   [`HostListen::require`] refuses a server listening on `localhost` only
//!   with a message saying what to do. OdHive never edits PostgreSQL's
//!   configuration.
//! - **The mail catcher (24.2):** [`mail_reach`] reads the gateway and
//!   subnet of the networks an instance container is on (and of the default
//!   bridge, where Docker's `host-gateway` points) for
//!   [`crate::mail::gateway::choose`]. A rootless engine's networks live in
//!   its own namespace, not on this machine: the catcher listens on a Unix
//!   socket in the project's data folder then, and a relay in each instance
//!   container forwards to it ([`super::relay`]).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::instance::PgReach;
use crate::container::http::Method;
use crate::container::postgres::{self, CONTAINER_PORT, LABEL_NAME};
use crate::container::{ContainerError, Engine, is_ours, our_labels};
use crate::db::PgTarget;
use crate::envcheck::postgres::{ConnectError, connect};
use crate::mail::gateway::{
    ContainerReach, EngineNet, Subnet, choose, outward_address, relay_socket,
};

/// [`crate::container::LABEL_ROLE`] of a network OdHive made for a
/// PostgreSQL container.
pub const ROLE_NETWORK: &str = "network";

/// Suffix of a PostgreSQL's network name.
const NETWORK_SUFFIX: &str = "-net";

/// Name of OdHive PostgreSQL `pg`'s network: `odhive-pg-<pg>-net`.
#[must_use]
pub fn pg_network_name(pg: &str) -> String {
    format!("{}{NETWORK_SUFFIX}", postgres::container_name(pg))
}

/// Labels of OdHive PostgreSQL `pg`'s network.
#[must_use]
pub fn pg_network_labels(pg: &str) -> BTreeMap<String, String> {
    let mut l = our_labels(ROLE_NETWORK);
    l.insert(LABEL_NAME.to_owned(), pg.to_owned());
    l
}

/// Body of `POST /networks/create` for `pg`'s network: a plain bridge
/// (not internal, so Odoo still reaches the internet and the host alias).
#[must_use]
pub fn network_create_body(pg: &str) -> Value {
    json!({
        "Name": pg_network_name(pg),
        "Driver": "bridge",
        "Internal": false,
        "CheckDuplicate": true,
        "Labels": pg_network_labels(pg),
    })
}

#[derive(Deserialize)]
struct RawNetwork {
    #[serde(rename = "Labels", default)]
    labels: Option<BTreeMap<String, String>>,
}

/// Checks an inspected network is OdHive PostgreSQL `pg`'s.
///
/// # Errors
/// [`ContainerError::NotOurs`] for a network without OdHive's labels, of
/// another role or for another PostgreSQL;
/// [`ContainerError::BadResponse`] for an unreadable body.
pub fn parse_network(pg: &str, body: &[u8]) -> Result<(), ContainerError> {
    let raw: RawNetwork =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    let labels = raw.labels.unwrap_or_default();
    if pg_network_labels(pg)
        .iter()
        .all(|(k, v)| labels.get(k) == Some(v))
        && is_ours(&labels)
    {
        Ok(())
    } else {
        Err(ContainerError::NotOurs(pg_network_name(pg)))
    }
}

/// Networks an inspected container is connected to.
///
/// # Errors
/// [`ContainerError::BadResponse`] for an unreadable body.
pub fn connected_networks(body: &[u8]) -> Result<Vec<String>, ContainerError> {
    #[derive(Deserialize)]
    struct Settings {
        #[serde(rename = "Networks", default)]
        networks: Option<BTreeMap<String, Value>>,
    }
    #[derive(Deserialize)]
    struct Raw {
        #[serde(rename = "NetworkSettings", default)]
        settings: Option<Settings>,
    }
    let raw: Raw =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    Ok(raw
        .settings
        .and_then(|s| s.networks)
        .map(|n| n.into_keys().collect())
        .unwrap_or_default())
}

/// The network an instance container joins and how Odoo reaches
/// PostgreSQL from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgPlan {
    /// User-defined network to join; `None` = the engine's default bridge.
    pub network: Option<String>,
    /// What goes into the container's `odoo.conf`.
    pub reach: PgReach,
}

impl PgPlan {
    /// PostgreSQL on this machine (or elsewhere, as the project's options
    /// say): default bridge, [`PgReach::Host`].
    #[must_use]
    pub fn host() -> Self {
        Self {
            network: None,
            reach: PgReach::Host,
        }
    }
}

/// Makes sure OdHive PostgreSQL `pg` has its network and is connected to
/// it, creating the network when missing. Works on a stopped container too.
///
/// # Errors
/// Bad name, PostgreSQL not found or not OdHive's, a network of that name
/// that is not OdHive's (or another PostgreSQL's), or engine errors.
pub async fn ensure_pg_network(engine: &Engine, pg: &str) -> Result<PgPlan, ContainerError> {
    // Name, labels (ours, role postgres, same name) checked by `get`.
    let c = postgres::get(engine, pg).await?;
    let cname = postgres::container_name(pg);
    let net = pg_network_name(pg);
    match engine
        .call(Method::Get, &format!("/networks/{net}"), None)
        .await
    {
        Ok(r) => parse_network(pg, &r.body)?,
        Err(ContainerError::Api { status: 404, .. }) => {
            let made = engine
                .call(
                    Method::Post,
                    "/networks/create",
                    Some(&network_create_body(pg)),
                )
                .await;
            if let Err(e) = made {
                return Err(if is_network_conflict(&e) {
                    ContainerError::Invalid(format!(
                        "a network named {net} already exists and is not managed by OdHive"
                    ))
                } else {
                    e
                });
            }
        }
        Err(e) => return Err(e),
    }
    let r = engine
        .call(Method::Get, &format!("/containers/{}/json", c.id), None)
        .await?;
    if !connected_networks(&r.body)?.contains(&net) {
        engine
            .call(
                Method::Post,
                &format!("/networks/{net}/connect"),
                Some(&json!({ "Container": c.id })),
            )
            .await?;
    }
    Ok(PgPlan {
        network: Some(net),
        reach: PgReach::Container {
            host: cname,
            port: CONTAINER_PORT,
        },
    })
}

/// Docker answers a taken network name with `409`; Podman's compatible API
/// with `409` or `500` and "already exists" / "used".
fn is_network_conflict(e: &ContainerError) -> bool {
    match e {
        ContainerError::Api { status: 409, .. } => true,
        ContainerError::Api {
            status: 500,
            message,
        } => message.contains("already exists") || message.contains("already used"),
        _ => false,
    }
}

/// [`PgPlan::host`] for a project on PostgreSQL on this machine
/// (`pg_container` = `None`, the engine is not called), else
/// [`ensure_pg_network`].
///
/// # Errors
/// See [`ensure_pg_network`].
pub async fn pg_plan(
    engine: &Engine,
    pg_container: Option<&str>,
) -> Result<PgPlan, ContainerError> {
    match pg_container {
        None => Ok(PgPlan::host()),
        Some(pg) => ensure_pg_network(engine, pg).await,
    }
}

/// Removes OdHive PostgreSQL `pg`'s network. Missing is fine.
///
/// # Errors
/// A network of that name that is not OdHive's, or engine errors (one that
/// still has containers connected is refused by the engine).
pub async fn remove_pg_network(engine: &Engine, pg: &str) -> Result<(), ContainerError> {
    let net = pg_network_name(pg);
    match engine
        .call(Method::Get, &format!("/networks/{net}"), None)
        .await
    {
        Ok(r) => parse_network(pg, &r.body)?,
        Err(ContainerError::Api { status: 404, .. }) => return Ok(()),
        Err(e) => return Err(e),
    }
    match engine
        .call(Method::Delete, &format!("/networks/{net}"), None)
        .await
    {
        Ok(_) | Err(ContainerError::Api { status: 404, .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

/// What a PostgreSQL on this machine listens on, as far as a container is
/// concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostListen {
    /// `db_host` names another machine: OdHive does not judge it.
    Remote,
    /// Every address (`*`, `0.0.0.0`, `::`): reachable over the host alias
    /// (`pg_hba.conf` must still let the container network in).
    All,
    /// Some addresses beyond loopback, not all: the host alias may or may
    /// not be one of them.
    Some(String),
    /// Loopback or the Unix socket only: no container can reach it.
    LoopbackOnly(String),
    /// Could not be read (no login); Odoo's own error tells later.
    Unknown(String),
}

/// What `listen_addresses` (PostgreSQL's setting, comma-separated) means for
/// a container.
#[must_use]
pub fn judge_listen_addresses(value: &str) -> HostListen {
    let items: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if items.iter().any(|i| matches!(*i, "*" | "0.0.0.0" | "::")) {
        return HostListen::All;
    }
    let loopback = |i: &str| {
        i.eq_ignore_ascii_case("localhost") || i.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
    };
    if items.iter().all(|i| loopback(i)) {
        HostListen::LoopbackOnly(value.trim().to_owned())
    } else {
        HostListen::Some(value.trim().to_owned())
    }
}

/// True when `db_host` (as the project's options have it) means a
/// PostgreSQL on this machine: unset, a socket folder or a loopback name.
#[must_use]
pub fn is_local_db_host(db_host: Option<&str>) -> bool {
    let h = db_host.map_or("", str::trim);
    matches!(h, "" | "False" | "None" | "localhost")
        || h.starts_with('/')
        || h.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
}

impl HostListen {
    /// Refuses a server no container can reach, saying what to do.
    ///
    /// # Errors
    /// [`ContainerError::Invalid`] for [`HostListen::LoopbackOnly`].
    pub fn require(&self) -> Result<(), ContainerError> {
        match self {
            Self::LoopbackOnly(v) => Err(ContainerError::Invalid(loopback_only_message(v))),
            _ => Ok(()),
        }
    }

    /// A line for the user about anything but a plainly reachable server.
    #[must_use]
    pub fn note(&self) -> Option<String> {
        match self {
            Self::Remote | Self::All => None,
            Self::Some(v) => Some(format!(
                "PostgreSQL on this machine listens on {v} only; Odoo in a container reaches \
                 it through the container engine's gateway, which may not be one of them. \
                 If the instance can't connect, {HOST_PG_ADVICE}"
            )),
            Self::LoopbackOnly(v) => Some(loopback_only_message(v)),
            Self::Unknown(why) => Some(format!(
                "could not check what PostgreSQL on this machine listens on ({why})"
            )),
        }
    }
}

fn loopback_only_message(value: &str) -> String {
    let what = if value.trim().is_empty() {
        "its Unix socket only (listen_addresses is empty)".to_owned()
    } else {
        format!("{value} only (listen_addresses)")
    };
    format!(
        "PostgreSQL on this machine listens on {what}, so Odoo in a container can't reach it. \
         Use an OdHive PostgreSQL container for this project instead (nothing to open), or \
         {HOST_PG_ADVICE}. OdHive never changes PostgreSQL's configuration"
    )
}

/// How to let a container reach PostgreSQL on this machine without opening it
/// to the network: listen on the engine's gateway only and let only the
/// engine's network in. `listen_addresses = '*'` with a wide `pg_hba.conf`
/// rule would also let other machines of the local network log in.
pub const HOST_PG_ADVICE: &str = "add the container engine's gateway address to \
     listen_addresses in postgresql.conf (e.g. listen_addresses = 'localhost,172.17.0.1' \
     for Docker's default bridge; `ip -4 addr show docker0` or `podman network inspect` shows \
     it), allow only that network in pg_hba.conf with a scram-sha-256 host line (e.g. \
     172.17.0.0/16) and restart PostgreSQL. Don't use listen_addresses = '*' with a wide \
     pg_hba.conf rule: other machines on your network could then log in";

/// What the PostgreSQL `target` points at listens on. `db_host` is the
/// project's own option: another machine is [`HostListen::Remote`] and is
/// never connected to here.
pub async fn check_host_postgres(
    target: &PgTarget,
    db_host: Option<&str>,
    timeout: Duration,
) -> HostListen {
    if !is_local_db_host(db_host) {
        return HostListen::Remote;
    }
    let conn = match connect(target, timeout).await {
        Ok(c) => c,
        Err(e) => return HostListen::Unknown(describe(&e)),
    };
    match conn.client.query_one("SHOW listen_addresses", &[]).await {
        Ok(row) => match row.try_get::<_, String>(0) {
            Ok(v) => judge_listen_addresses(&v),
            Err(e) => HostListen::Unknown(e.to_string()),
        },
        Err(e) => HostListen::Unknown(e.to_string()),
    }
}

fn describe(e: &ConnectError) -> String {
    match e {
        ConnectError::Tls(_) => "the project's db_sslmode needs TLS".to_owned(),
        ConnectError::Refused { label, .. } => format!("the login at {label} was refused"),
        ConnectError::Unreachable(tried) => format!("nothing answered: {}", tried.join("; ")),
    }
}

/// The engine's default network, as both engines' compatible API names it.
pub const DEFAULT_NETWORK: &str = "bridge";

/// The IPv4 gateways and subnets of an inspected network
/// (`IPAM.Config[]`); IPv6 and incomplete entries are left out.
///
/// # Errors
/// [`ContainerError::BadResponse`] for an unreadable body.
pub fn parse_ipam(body: &[u8]) -> Result<Vec<EngineNet>, ContainerError> {
    #[derive(Deserialize)]
    struct Entry {
        #[serde(rename = "Subnet", default)]
        subnet: String,
        #[serde(rename = "Gateway", default)]
        gateway: String,
    }
    #[derive(Deserialize)]
    struct Ipam {
        #[serde(rename = "Config", default)]
        config: Option<Vec<Entry>>,
    }
    #[derive(Deserialize)]
    struct Raw {
        #[serde(rename = "IPAM", default)]
        ipam: Option<Ipam>,
    }
    let raw: Raw =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    Ok(raw
        .ipam
        .and_then(|i| i.config)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| {
            Some(EngineNet {
                gateway: e.gateway.trim().parse::<Ipv4Addr>().ok()?,
                subnet: Subnet::parse(&e.subnet)?,
            })
        })
        .collect())
}

/// Where the project's mail catcher also listens for an instance container
/// on `network` (`None` = the default bridge): the gateways of that network
/// and of the default bridge, as [`crate::mail::gateway::choose`] allows.
/// On a rootless engine (also when the engine does not say), a Unix socket
/// in `data_dir`, the project's data folder mounted into its containers
/// ([`relay_socket`]; none when its path is too long). Empty when the
/// engine's networks can't be read (logged).
pub async fn mail_reach(engine: &Engine, network: Option<&str>, data_dir: &Path) -> ContainerReach {
    let rootless = match engine.rootless() {
        Some(r) => r,
        None => engine.info().await.map_or(true, |i| i.rootless),
    };
    if rootless {
        tracing::info!(
            "mail catcher: rootless container engine; reached through a relay in the container"
        );
        return ContainerReach {
            socket: relay_socket(data_dir),
            ..ContainerReach::default()
        };
    }
    let mut names = vec![network.unwrap_or(DEFAULT_NETWORK)];
    if !names.contains(&DEFAULT_NETWORK) {
        names.push(DEFAULT_NETWORK);
    }
    let mut nets = Vec::new();
    for name in names {
        match engine
            .call(Method::Get, &format!("/networks/{name}"), None)
            .await
            .and_then(|r| parse_ipam(&r.body))
        {
            Ok(n) => nets.extend(n),
            Err(e) => tracing::warn!(network = name, error = %e, "mail catcher: network not read"),
        }
    }
    choose(&nets, outward_address())
}

#[cfg(test)]
mod tests;
