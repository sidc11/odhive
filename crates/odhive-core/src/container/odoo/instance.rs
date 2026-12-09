//! One instance's Odoo in its own container (18.5).
//!
//! - **`odoo.conf`:** [`container_conf`] turns what a native start writes
//!   into what Odoo in the container reads: `addons_path`, `data_dir` and the
//!   project's file options mapped to container paths (a file outside every
//!   mount is refused, never silently dropped), `http_interface` on every
//!   interface of the container's own network namespace (reachable only
//!   through the `127.0.0.1` publishes), PostgreSQL and the mail catcher
//!   reached from inside ([`PgReach`], [`HOST_ALIAS`], or on a rootless
//!   engine the in-container relay on `127.0.0.1:`[`RELAY_PORT`], see
//!   [`super::relay`]).
//! - **Command:** [`instance_argv`] is the native `odoo-bin` argument list
//!   with the container's Python, source, `odoo.conf` and fixed ports.
//! - **Run:** [`start_instance`] creates and starts the instance container
//!   (a stopped one left behind is removed first; a running one is refused),
//!   [`wait_instance`] waits for its exit, [`stop_instance`] stops it, and
//!   [`finish_instance`] reads its last lines and removes it.

use std::ffi::OsString;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::lifecycle::{OdooContainer, create, get, remove, start, stop_within};
use super::tool::parse_wait;
use super::{
    CONF_TARGET, GEVENT_PORT, HOST_ALIAS, HTTP_PORT, MountPlan, OdooContainerSpec, PathMap,
};
use crate::conf::{ConfContext, OdooOptions};
use crate::container::http::Method;
use crate::container::logs::{logs_path, parse_body};
use crate::container::{ContainerError, Engine};
use crate::mail::gateway::RELAY_PORT;
use crate::supervisor::LaunchSpec;

use super::tool::VENV_PYTHON;

/// `http_interface` inside an instance container: every interface of the
/// container's own network namespace. The engine publishes the ports on the
/// host's `127.0.0.1` only ([`super::check_safe`]).
pub const LISTEN_ALL: &str = "0.0.0.0";

/// `odoo-bin` inside the container.
pub const ODOO_BIN_TARGET: &str = "/odhive/source/odoo-bin";

/// Odoo options holding one file or folder path, mapped to the container.
pub const PATH_OPTIONS: &[&str] = &[
    "pidfile",
    "geoip_city_db",
    "geoip_country_db",
    "screenshots",
    "screencasts",
    "smtp_ssl_certificate_filename",
    "smtp_ssl_private_key_filename",
];

/// Odoo options holding a comma-separated list of paths.
pub const PATH_LIST_OPTIONS: &[&str] = &["upgrade_path", "pre_upgrade_scripts"];

/// How long [`wait_instance`] waits for an instance to exit (it runs until
/// stopped; the engine answers when it does).
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(366 * 24 * 60 * 60);

/// Output lines [`finish_instance`] reads back.
pub const TAIL_LINES: usize = 20;

/// Where Odoo in a container finds the project's PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PgReach {
    /// The project's own `db_host` / `db_port`: a server on this machine
    /// (no `db_host`, a socket folder or a loopback name) is reached
    /// through [`HOST_ALIAS`]; any other host as written.
    Host,
    /// An OdHive PostgreSQL container on a network the instance container
    /// joins: its name there and the port inside it.
    Container {
        /// Host name on the shared network.
        host: String,
        /// PostgreSQL's port inside the container.
        port: u16,
    },
}

/// What Odoo in the container reads: the generated paths and the options.
#[derive(Debug, Clone)]
pub struct ContainerConf {
    /// Generated paths, as container paths.
    pub ctx: ConfContext,
    /// The options, with paths and connections for the container.
    pub options: OdooOptions,
}

fn refused(what: &str, path: &Path) -> ContainerError {
    ContainerError::Invalid(format!(
        "{what} {} is outside every folder mounted into the Odoo container \
         (the Odoo source, the addons folders and the project's data folder); \
         move it into one of them",
        path.display()
    ))
}

fn map_path(
    map: &PathMap,
    project_dir: &Path,
    what: &str,
    value: &str,
) -> Result<String, ContainerError> {
    let p = Path::new(value);
    let host = if p.is_absolute() {
        p.to_path_buf()
    } else {
        // Natively Odoo runs in the project folder.
        project_dir.join(p)
    };
    map.to_container(&host)
        .map(|c| c.to_string_lossy().into_owned())
        .ok_or_else(|| refused(what, &host))
}

/// Unset in Odoo's eyes: no path to map.
fn unset(value: &str) -> bool {
    matches!(value.trim(), "" | "None" | "False")
}

/// Turns the native start's [`ConfContext`] and options (with the mail
/// catcher and an OdHive PostgreSQL already applied the native way) into
/// what Odoo reads in the container. `project_dir` resolves relative paths
/// the way the native run (working directory = project folder) does. With
/// `mail_relayed` (a rootless engine), the catcher is reached through the
/// relay on the container's own `127.0.0.1:`[`RELAY_PORT`]; else over
/// [`HOST_ALIAS`] on the catcher's port.
///
/// # Errors
/// [`ContainerError::Invalid`] for an addons folder or a file option outside
/// every mount of `mounts`.
pub fn container_conf(
    ctx: &ConfContext,
    options: &OdooOptions,
    project_dir: &Path,
    mounts: &MountPlan,
    pg: &PgReach,
    mail_relayed: bool,
) -> Result<ContainerConf, ContainerError> {
    let map = mounts.path_map();
    let addons_paths = ctx
        .addons_paths
        .iter()
        .map(|p| {
            map.to_container(p)
                .ok_or_else(|| refused("addons folder", p))
        })
        .collect::<Result<Vec<PathBuf>, _>>()?;
    let data_dir = map
        .to_container(&ctx.data_dir)
        .ok_or_else(|| refused("data folder", &ctx.data_dir))?;
    // The catcher listens on the host; never fall back to the project's
    // own SMTP server.
    let (mail_host, mail_port) = match ctx.mail_port {
        Some(_) if mail_relayed => (Ipv4Addr::LOCALHOST.to_string(), Some(RELAY_PORT)),
        port => (HOST_ALIAS.to_owned(), port),
    };
    let ctx = ConfContext {
        addons_paths,
        data_dir,
        mail_port,
        mail_host: Some(mail_host),
    };

    let mut o = options.clone();
    for key in PATH_OPTIONS {
        if let Some(v) = o.0.get(*key).filter(|v| !unset(v)).cloned() {
            let mapped = map_path(&map, project_dir, key, &v)?;
            o.0.insert((*key).to_owned(), mapped);
        }
    }
    for key in PATH_LIST_OPTIONS {
        if let Some(v) = o.0.get(*key).filter(|v| !unset(v)).cloned() {
            let mapped = v
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| map_path(&map, project_dir, key, p))
                .collect::<Result<Vec<_>, _>>()?;
            o.0.insert((*key).to_owned(), mapped.join(","));
        }
    }
    o.0.insert("http_interface".into(), LISTEN_ALL.into());
    match pg {
        PgReach::Host => {
            if super::reach::is_local_db_host(o.0.get("db_host").map(String::as_str)) {
                o.0.insert("db_host".into(), HOST_ALIAS.into());
            }
        }
        PgReach::Container { host, port } => {
            o.0.insert("db_host".into(), host.clone());
            o.0.insert("db_port".into(), port.to_string());
        }
    }
    Ok(ContainerConf { ctx, options: o })
}

/// The instance container's command: `spec`'s `odoo-bin` arguments with
/// the venv's Python, the mounted source and `odoo.conf`, and Odoo's own
/// ports inside the container ([`HTTP_PORT`], [`GEVENT_PORT`]); `once` is
/// appended like a native start's (e.g. `-u <module>`).
///
/// # Errors
/// [`ContainerError::Invalid`] when `spec` does not validate or an argument
/// is not UTF-8.
pub fn instance_argv(spec: &LaunchSpec, once: &[OsString]) -> Result<Vec<String>, ContainerError> {
    spec.validate()
        .map_err(|e| ContainerError::Invalid(e.to_string()))?;
    let mut inside = spec.clone();
    inside.conf = Some(PathBuf::from(CONF_TARGET));
    let mut argv = vec![VENV_PYTHON.to_owned(), ODOO_BIN_TARGET.to_owned()];
    for a in inside.odoo_args_with(HTTP_PORT, GEVENT_PORT, once) {
        argv.push(
            a.into_string()
                .map_err(|a| ContainerError::Invalid(format!("argument {a:?} is not UTF-8")))?,
        );
    }
    Ok(argv)
}

fn instance_of(spec: &OdooContainerSpec) -> Result<&str, ContainerError> {
    match (&spec.instance, spec.ports, &spec.mounts.conf) {
        (Some(i), Some(_), Some(_)) => Ok(i),
        _ => Err(ContainerError::Invalid(
            "an instance container needs an instance, ports and an odoo.conf".into(),
        )),
    }
}

/// Creates and starts the instance container `spec` describes. A stopped
/// container of the instance left behind (a crash of OdHive) is removed
/// first; a running one is refused. A container that was created but
/// would not start is removed again.
///
/// # Errors
/// Already running, refused (names, image, safety), or engine errors.
pub async fn start_instance(
    engine: &Engine,
    spec: &OdooContainerSpec,
) -> Result<OdooContainer, ContainerError> {
    let instance = instance_of(spec)?;
    let project = spec.project.as_str();
    match get(engine, project, Some(instance)).await {
        Ok(c) if c.is_running() => {
            return Err(ContainerError::Invalid(format!(
                "{} is already running; stop it first",
                c.name
            )));
        }
        Ok(_) => remove(engine, project, Some(instance)).await?,
        Err(ContainerError::OdooNotFound(_)) => {}
        Err(e) => return Err(e),
    }
    create(engine, spec).await?;
    match start(engine, project, Some(instance)).await {
        Ok(c) => Ok(c),
        Err(e) => {
            // Best effort: the start error is the one worth reporting.
            let _ = remove(engine, project, Some(instance)).await;
            Err(e)
        }
    }
}

/// Waits until the instance container `c` exits and returns its exit code.
///
/// # Errors
/// Engine errors.
pub async fn wait_instance(engine: &Engine, c: &OdooContainer) -> Result<i64, ContainerError> {
    let r = engine
        .call_with_timeout(
            Method::Post,
            &format!("/containers/{}/wait", c.id),
            None,
            WAIT_TIMEOUT,
        )
        .await?;
    parse_wait(&r.body)
}

/// Stops the instance's container: `SIGTERM` (Odoo shuts down gracefully,
/// as on Ctrl-C), killed after `grace`. Already stopped is fine.
///
/// # Errors
/// Bad names, not found, not ours, or engine errors.
pub async fn stop_instance(
    engine: &Engine,
    project: &str,
    instance: &str,
    grace: Duration,
) -> Result<OdooContainer, ContainerError> {
    stop_within(engine, project, Some(instance), grace.as_secs().max(1)).await
}

/// Reads the last [`TAIL_LINES`] output lines of the instance's container
/// and removes it (stopping it first if it still runs).
///
/// # Errors
/// Bad names, not found, not ours, or engine errors.
pub async fn finish_instance(
    engine: &Engine,
    project: &str,
    instance: &str,
) -> Result<Vec<String>, ContainerError> {
    let c = get(engine, project, Some(instance)).await?;
    let r = engine
        .call(Method::Get, &logs_path(&c.id, None, TAIL_LINES), None)
        .await?;
    let tail = parse_body(&r.body).into_iter().map(|l| l.text).collect();
    remove(engine, project, Some(instance)).await?;
    Ok(tail)
}

/// Splits a container's exit code into an exit code or a signal: the
/// container's init exits with `128 + n` when Odoo was killed by signal `n`.
#[must_use]
pub fn split_exit_code(code: i64) -> (Option<i32>, Option<i32>) {
    match i32::try_from(code) {
        Ok(c @ 129..=192) => (None, Some(c - 128)),
        Ok(c) => (Some(c), None),
        Err(_) => (None, None),
    }
}

#[cfg(test)]
pub(crate) mod tests;
