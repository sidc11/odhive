//! An instance whose Odoo runs in its own container (18.5).
//!
//! The supervisor drives it through the engine instead of a child process:
//! [`launch`] creates and starts the container ([`start_instance`]), a task
//! waits for its exit ([`wait_instance`]), a stop asks the engine
//! ([`stop_instance`]: `SIGTERM`, killed after the stop timeout), and
//! [`finish_instance`] reads its last lines and removes it. There is no host
//! process: statuses carry pid `0` and no PID file is written (a container
//! left behind is found by its name and labels instead).
//!
//! The engine publishes the ports on `127.0.0.1` and accepts connections
//! there as soon as the container runs, before Odoo listens, so readiness
//! needs an answer from behind the publish ([`answers_http`]).

use std::ffi::OsString;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::LaunchSpec;
use crate::container::odoo::instance::{finish_instance, instance_argv, start_instance};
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
}

/// Set on every instance container unless the project sets it: Odoo's
/// output reaches the engine's log line by line.
const UNBUFFERED: (&str, &str) = ("PYTHONUNBUFFERED", "1");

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
    Ok(Running {
        engine: launch.engine.clone(),
        container,
        project: s.project,
        instance: s.instance.unwrap_or_default(),
        armed: true,
    })
}

/// Reads the container's last lines and removes it; the error, if any,
/// as a line for the exit tail.
pub(super) async fn finish(r: &mut Running) -> (Vec<String>, Option<String>) {
    match finish_instance(&r.engine, &r.project, &r.instance).await {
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
mod tests;
