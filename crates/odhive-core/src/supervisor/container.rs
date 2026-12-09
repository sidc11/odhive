//! An instance whose Odoo runs in its own container (18.5).
//!
//! The supervisor drives it through the engine instead of a child process:
//! [`launch`] creates and starts the container ([`start_instance`]), a task
//! waits for its exit ([`wait_instance`]), a stop asks the engine
//! ([`stop_instance`]: `SIGTERM`, killed after the stop timeout), and
//! the container is removed. Its log is followed while it runs ([`follow`]),
//! so Odoo's lines show as they come, as for a host process; only when the
//! follow brought nothing does [`finish_instance`] read the last lines.
//! There is no host process: statuses carry pid `0` and no PID file is written (a container
//! left behind is found by its name and labels instead).
//!
//! A restart (Smart Reload's restart or `-u <modules>`, an auto-fix, the
//! user) replaces the container on the same ports. The old container's
//! publish can hold the host port a moment after it was removed, so a
//! restart whose start the engine refuses with "port is already allocated"
//! / "address already in use" tries again a few times ([`RESTART_TRIES`]).
//!
//! The engine publishes the ports on `127.0.0.1` and accepts connections
//! there as soon as the container runs, before Odoo listens, so readiness
//! needs an answer from behind the publish ([`answers_http`]).

use std::ffi::OsString;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use super::LaunchSpec;
use crate::container::logs::follow::{LogStream, open};
use crate::container::odoo::instance::{finish_instance, instance_argv, start_instance};
use crate::container::odoo::relay::start_relay;
use crate::container::odoo::{OdooContainer, OdooContainerSpec, remove};
use crate::container::{ContainerError, Engine};

/// How the instance's Odoo runs in a container: the engine (connected, so
/// the feature is on) and the container it is created as. `ports` and
/// `cmd` are filled in by each start from the reservation and the
/// [`LaunchSpec`]; `instance` and the read-only `odoo.conf` mount must be set.
#[derive(Debug, Clone)]
pub struct ContainerLaunch {
    /// The engine.
    pub engine: Engine,
    /// What the instance container is created with.
    pub spec: OdooContainerSpec,
    /// Run the mail relay in each instance container (a rootless engine
    /// with the catcher on; see [`crate::container::odoo::relay`]).
    pub mail_relay: bool,
}

/// Set on every instance container unless the project sets it: Odoo's
/// output reaches the engine's log line by line.
const UNBUFFERED: (&str, &str) = ("PYTHONUNBUFFERED", "1");

/// How many times a restart tries to start the new container while the
/// engine says its host port is still taken.
pub(super) const RESTART_TRIES: u32 = 4;

/// Pause between those tries.
pub(super) const RESTART_RETRY_DELAY: Duration = Duration::from_millis(300);

/// Whether the engine refused a start because a published host port is
/// still taken: Docker says "port is already allocated", Podman (and
/// rootlessport / pasta) "address already in use".
pub(super) fn host_port_taken(e: &ContainerError) -> bool {
    let ContainerError::Api { message, .. } = e else {
        return false;
    };
    let m = message.to_ascii_lowercase();
    m.contains("port is already allocated") || m.contains("address already in use")
}

/// Longest a readiness probe waits for the first byte of an answer.
const ANSWER_TIMEOUT: Duration = Duration::from_millis(500);

/// A running instance container. Dropped while armed (the supervisor was
/// dropped), it removes the container in the background.
#[derive(Debug)]
pub(super) struct Running {
    pub(super) engine: Engine,
    pub(super) container: OdooContainer,
    pub(super) project: String,
    pub(super) instance: String,
    armed: bool,
}

impl Running {
    /// The container is gone: nothing left to remove.
    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let engine = self.engine.clone();
            let project = std::mem::take(&mut self.project);
            let instance = std::mem::take(&mut self.instance);
            rt.spawn(async move {
                // `remove` stops a running container first.
                if let Err(e) = remove(&engine, &project, Some(&instance)).await {
                    tracing::warn!(
                        project,
                        instance,
                        error = %e,
                        "could not remove the instance container"
                    );
                }
            });
        }
    }
}

/// The container spec of one start: `launch`'s with the ports, the
/// command (`spec`'s arguments and `once`) and `spec`'s environment.
///
/// # Errors
/// [`ContainerError::Invalid`] when `spec` does not validate, an argument is
/// not UTF-8, or `launch` names no instance.
pub fn start_spec(
    launch: &ContainerLaunch,
    spec: &LaunchSpec,
    http: u16,
    gevent: u16,
    once: &[OsString],
) -> Result<OdooContainerSpec, ContainerError> {
    if launch.spec.instance.is_none() {
        return Err(ContainerError::Invalid(
            "an instance container needs an instance".into(),
        ));
    }
    let mut s = launch.spec.clone();
    s.ports = Some((http, gevent));
    s.cmd = instance_argv(spec, once)?;
    s.env.extend(spec.env.0.clone());
    s.env
        .entry(UNBUFFERED.0.to_owned())
        .or_insert_with(|| UNBUFFERED.1.to_owned());
    Ok(s)
}

/// Creates and starts the instance container for one start.
pub(super) async fn launch(
    launch: &ContainerLaunch,
    spec: &LaunchSpec,
    http: u16,
    gevent: u16,
    once: &[OsString],
) -> Result<Running, ContainerError> {
    let s = start_spec(launch, spec, http, gevent, once)?;
    let container = start_instance(&launch.engine, &s).await?;
    if launch.mail_relay
        && let Err(e) = start_relay(&launch.engine, &container.id).await
    {
        // Odoo runs without it; only its mail fails.
        tracing::warn!(container = %container.name, error = %e,
            "mail relay not started: Odoo's mail won't reach the catcher");
    }
    Ok(Running {
        engine: launch.engine.clone(),
        container,
        project: s.project,
        instance: s.instance.unwrap_or_default(),
        armed: true,
    })
}

/// Removes the container; with `want_tail` (nothing came through the
/// follow), reads its last lines first. The error, if any, as a line for
/// the exit tail.
pub(super) async fn finish(r: &mut Running, want_tail: bool) -> (Vec<String>, Option<String>) {
    let done = if want_tail {
        finish_instance(&r.engine, &r.project, &r.instance).await
    } else {
        remove(&r.engine, &r.project, Some(&r.instance))
            .await
            .map(|_| Vec::new())
    };
    match done {
        Ok(tail) => {
            r.disarm();
            (tail, None)
        }
        Err(ContainerError::OdooNotFound(_)) => {
            r.disarm();
            (Vec::new(), None)
        }
        Err(e) => (
            Vec::new(),
            Some(format!("removing the container failed: {e}")),
        ),
    }
}

/// Starts following the container's log; lines arrive on the returned
/// channel until the container stops (the channel closes then). The
/// connection is made before this returns, so it reaches the engine before
/// any later call. `None` (logged) when the engine can't be reached: the
/// last lines are read at the exit instead.
pub(super) async fn follow(r: &Running) -> Option<(Follower, LogLines)> {
    match open(&r.engine, &r.container.id).await {
        Ok(f) => {
            let (tx, rx) = mpsc::unbounded_channel();
            let project = r.project.clone();
            let instance = r.instance.clone();
            let task = tokio::spawn(async move {
                if let Err(e) = f.run(tx).await {
                    tracing::warn!(
                        project,
                        instance,
                        error = %e,
                        "following the instance container's log failed"
                    );
                }
            });
            Some((Follower(task), rx))
        }
        Err(e) => {
            tracing::warn!(
                project = r.project,
                instance = r.instance,
                error = %e,
                "could not follow the instance container's log"
            );
            None
        }
    }
}

/// Lines of the container's log, with the output they came from.
pub(super) type LogLines = mpsc::UnboundedReceiver<(LogStream, String)>;

/// The task following a container's log; stopped when dropped.
#[derive(Debug)]
pub(super) struct Follower(tokio::task::JoinHandle<()>);

impl Drop for Follower {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The supervisor's stream for a container log line.
pub(super) fn stream_of(s: LogStream) -> super::Stream {
    match s {
        LogStream::Stdout => super::Stream::Stdout,
        LogStream::Stderr => super::Stream::Stderr,
    }
}

/// Whether something behind `addr` answers: a connection the engine's port
/// publish accepted is closed again right away while nothing listens in the
/// container. Bytes back, or a connection held open while Odoo works on
/// the request, mean Odoo listens.
pub async fn answers_http(addr: SocketAddr) -> bool {
    let Ok(Ok(mut s)) =
        tokio::time::timeout(super::READY_CONNECT_TIMEOUT, TcpStream::connect(addr)).await
    else {
        return false;
    };
    if super::connected_to_itself(&s) {
        return false;
    }
    let request = format!("GET /web/health HTTP/1.0\r\nHost: {addr}\r\n\r\n");
    if s.write_all(request.as_bytes()).await.is_err() {
        return false;
    }
    let mut first = [0u8; 1];
    match tokio::time::timeout(ANSWER_TIMEOUT, s.read(&mut first)).await {
        Ok(Ok(n)) => n > 0,
        Ok(Err(_)) => false,
        Err(_) => true,
    }
}

#[cfg(test)]
pub(crate) mod tests;
