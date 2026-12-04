//! Which PostgreSQL server a project uses: the one on this machine its Odoo
//! options point at (the default), or an OdHive PostgreSQL container named
//! in its `[postgres]` section ([`crate::project::PostgresSettings`]).
//!
//! With a container, the connection options Odoo gets (`db_host`, `db_port`,
//! `db_user`, `db_password`) come from the container: `127.0.0.1`, its
//! published port, [`postgres::PG_USER`] and its stored password. They are
//! never stored in `odhive.toml`; the project may not set them itself.
//! Nothing here touches the engine for a project without a container.

use std::future::Future;
use std::path::Path;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::conf::OdooOptions;
use crate::container::postgres::{self, PgConnection};
use crate::container::{ContainerError, ContainerSettings, Engine};
use crate::db::PgTarget;
use crate::envcheck::postgres::{ConnectError, Refusal, connect};
use crate::envcheck::{Check, CheckId, Fix, Status};
use crate::project::ProjectConfig;

/// How long an instance start waits for a container's PostgreSQL to accept
/// connections (a first start initialises the data folder).
pub const READY_TIMEOUT: Duration = Duration::from_secs(120);

/// Pause between two connection attempts while waiting.
const READY_POLL: Duration = Duration::from_millis(500);

/// Time one connection attempt may take while waiting.
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);

/// Errors reaching a project's OdHive PostgreSQL.
#[derive(Debug, Error)]
pub enum PgSourceError {
    /// The engine or the container failed.
    #[error("the project uses OdHive PostgreSQL {name}: {source}")]
    Container {
        /// OdHive name.
        name: String,
        /// What failed.
        #[source]
        source: ContainerError,
    },
    /// PostgreSQL in the container did not come up.
    #[error("OdHive PostgreSQL {name} did not accept connections: {reason}")]
    NotReady {
        /// OdHive name.
        name: String,
        /// Last thing seen.
        reason: String,
    },
}

impl PgSourceError {
    fn container(name: &str) -> impl FnOnce(ContainerError) -> Self + '_ {
        move |source| Self::Container {
            name: name.to_owned(),
            source,
        }
    }

    /// The container's OdHive name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Container { name, .. } | Self::NotReady { name, .. } => name,
        }
    }
}

/// The OdHive PostgreSQL container `config` uses, if any.
#[must_use]
pub fn container(config: &ProjectConfig) -> Option<&str> {
    config.postgres.container.as_deref()
}

/// The project's Odoo options with the container's connection, if any.
#[must_use]
pub fn options(config: &ProjectConfig, conn: Option<&PgConnection>) -> OdooOptions {
    let mut o = config.odoo_options.clone();
    if let Some(c) = conn {
        c.apply(&mut o);
    }
    o
}

/// How to reach the project's container, without starting it; `None` for a
/// project using PostgreSQL on this machine. `data_dir` is OdHive's data
/// folder (where container passwords are kept).
///
/// # Errors
/// [`PgSourceError::Container`]: feature off, engine unreachable, container
/// missing or not OdHive's.
pub async fn connection(
    settings: &ContainerSettings,
    data_dir: &Path,
    config: &ProjectConfig,
) -> Result<Option<PgConnection>, PgSourceError> {
    let Some(name) = container(config) else {
        return Ok(None);
    };
    let wrap = PgSourceError::container(name);
    let result = async {
        let engine = Engine::connect(settings).await?;
        postgres::connection(&engine, data_dir, name).await
    }
    .await;
    result.map(Some).map_err(wrap)
}

/// What the project's Odoo connects to (see [`PgTarget::for_project`]),
/// with the container's connection when it uses one.
///
/// # Errors
/// See [`connection`].
pub async fn target(
    settings: &ContainerSettings,
    data_dir: &Path,
    config: &ProjectConfig,
) -> Result<PgTarget, PgSourceError> {
    Ok(target_and_connection(settings, data_dir, config).await?.0)
}

/// [`target`] and the container's connection (`None` for a project using
/// PostgreSQL on this machine), without starting it.
///
/// # Errors
/// See [`connection`].
pub async fn target_and_connection(
    settings: &ContainerSettings,
    data_dir: &Path,
    config: &ProjectConfig,
) -> Result<(PgTarget, Option<PgConnection>), PgSourceError> {
    let conn = connection(settings, data_dir, config).await?;
    let target = PgTarget::for_project(&options(config, conn.as_ref()), &config.env);
    Ok((target, conn))
}

/// [`target`], after [`ensure_ready`]: for an action on the project's
/// databases (create, restore, back up…) that needs the server up.
///
/// # Errors
/// See [`ensure_ready`].
pub async fn ready_target(
    settings: &ContainerSettings,
    data_dir: &Path,
    config: &ProjectConfig,
    timeout: Duration,
) -> Result<PgTarget, PgSourceError> {
    Ok(
        ready_target_and_connection(settings, data_dir, config, timeout)
            .await?
            .0,
    )
}

/// [`ready_target`] and the container's connection (`None` for a project
/// using PostgreSQL on this machine): for a job that may run the client
/// tools inside the container ([`crate::db::PgClient`]).
///
/// # Errors
/// See [`ensure_ready`].
pub async fn ready_target_and_connection(
    settings: &ContainerSettings,
    data_dir: &Path,
    config: &ProjectConfig,
    timeout: Duration,
) -> Result<(PgTarget, Option<PgConnection>), PgSourceError> {
    let conn = ensure_ready(settings, data_dir, config, timeout).await?;
    let target = PgTarget::for_project(&options(config, conn.as_ref()), &config.env);
    Ok((target, conn))
}

/// For a project with a container: starts it when stopped and waits up to
/// `timeout` until PostgreSQL in it accepts a login. `None` (and no engine
/// call) for a project using PostgreSQL on this machine.
///
/// # Errors
/// See [`connection`], or [`PgSourceError::NotReady`].
pub async fn ensure_ready(
    settings: &ContainerSettings,
    data_dir: &Path,
    config: &ProjectConfig,
    timeout: Duration,
) -> Result<Option<PgConnection>, PgSourceError> {
    let Some(name) = container(config) else {
        return Ok(None);
    };
    let conn = async {
        let engine = Engine::connect(settings).await?;
        let c = postgres::start(&engine, name).await?;
        postgres::connection_for(&c, data_dir)
    }
    .await
    .map_err(PgSourceError::container(name))?;
    let target = PgTarget::for_project(&options(config, Some(&conn)), &config.env);
    wait_until(
        || async {
            match connect(&target, ATTEMPT_TIMEOUT).await {
                Ok(_) => Probe::Ready,
                Err(e) => classify(e),
            }
        },
        timeout,
        READY_POLL,
    )
    .await
    .map_err(|reason| PgSourceError::NotReady {
        name: name.to_owned(),
        reason,
    })?;
    Ok(Some(conn))
}

/// One look at the server while waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Probe {
    /// It accepted the login.
    Ready,
    /// Not yet (not listening, starting up); worth another try.
    Retry(String),
    /// It will not work by waiting (password refused, TLS demanded).
    Fail(String),
}

fn classify(e: ConnectError) -> Probe {
    match e {
        ConnectError::Tls(mode) => Probe::Fail(format!(
            "db_sslmode = {} needs TLS, which OdHive does not support yet",
            mode.as_str()
        )),
        ConnectError::Refused {
            why: Refusal::NeedsPassword,
            ..
        } => Probe::Fail("the server asks for a password".into()),
        ConnectError::Refused {
            why: Refusal::WrongPassword,
            ..
        } => Probe::Fail("the server rejected the stored password".into()),
        ConnectError::Refused {
            why: Refusal::NoRole(m),
            ..
        } => Probe::Fail(m),
        // "the database system is starting up" and the like.
        ConnectError::Refused {
            why: Refusal::Other(m),
            ..
        } => Probe::Retry(m),
        ConnectError::Unreachable(tried) => Probe::Retry(tried.join("; ")),
    }
}

/// Calls `probe` every `poll` until it is ready, fails, or `timeout` runs
/// out. The error is the last reason seen.
pub(crate) async fn wait_until<F, Fut>(
    mut probe: F,
    timeout: Duration,
    poll: Duration,
) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Probe>,
{
    let start = Instant::now();
    loop {
        match probe().await {
            Probe::Ready => return Ok(()),
            Probe::Fail(why) => return Err(why),
            Probe::Retry(why) => {
                if start.elapsed() + poll > timeout {
                    return Err(format!(
                        "not ready after {} s ({why})",
                        timeout.as_secs().max(1)
                    ));
                }
            }
        }
        tokio::time::sleep(poll).await;
    }
}

/// The finding shown where a server check is expected (database list,
/// activity, health) when the project's container cannot be reached.
#[must_use]
pub fn failure_check(err: &PgSourceError) -> Check {
    let mut c = Check::new(CheckId::Postgresql, Status::Error, err.to_string());
    let text = match err {
        PgSourceError::Container {
            source: ContainerError::Disabled,
            ..
        } => "Turn on PostgreSQL in a container in Settings, or switch the project to PostgreSQL on this machine.".to_owned(),
        PgSourceError::Container {
            source: ContainerError::NotFound(_),
            ..
        } => "Create the container again under This machine, or switch the project to PostgreSQL on this machine.".to_owned(),
        PgSourceError::Container { .. } => {
            "Run the environment check: it tells whether Docker or Podman can be reached.".to_owned()
        }
        PgSourceError::NotReady { .. } => format!(
            "Start the project again, or look at the container's log (odhive-pg-{}).",
            err.name()
        ),
    };
    c.fix = Some(Fix {
        text,
        commands: Vec::new(),
        url: None,
    });
    c
}

/// Whether the client tools on this machine (`psql` major `local`) can be
/// used with a server of major `server`: they must be at least as new
/// (`pg_dump` refuses a newer server). `false` sends them into the
/// container instead ([`postgres::run_tool`]).
#[must_use]
pub fn local_client_fits(local: Option<(u32, u32)>, server: Option<u16>) -> bool {
    match (local, server) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some((major, _)), Some(server)) => major >= u32::from(server),
    }
}

#[cfg(test)]
mod tests;
