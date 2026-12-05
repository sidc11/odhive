//! Short-lived tool containers of a project whose Odoo runs in a container
//! (18.4): create the venv in the project's venv volume and install
//! requirements into it.
//!
//! A tool container is created from the project's image with the same
//! mounts and hardening as an instance container (no ports, no `odoo.conf`),
//! runs one command given as an argument list, is waited for, its output read
//! from the engine's log, and removed. Only one runs per project at a time:
//! a running one makes the next call fail as busy instead of removing it; a
//! stopped one left by a crash is removed first. A call that is dropped
//! (cancelled, timed out) removes its container in the background.
//!
//! Requirements are the ones [`crate::requirements::collect`] validated on
//! the host (one requirement each, no pip options, no URLs), passed to pip as
//! arguments: no file from the project is read inside the container, so the
//! trusted sources of auto-fix (principle 10) are the same as on the host.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::{
    MountPlan, OdooContainerSpec, UserPlan, VENV_TARGET, create, ensure_image, get, rebuild_image,
    remove, remove_venv, start, user_plan, venv_volume_name,
};
use crate::container::http::Method;
use crate::container::logs::{follow, logs_path, parse_body};
use crate::container::{ContainerError, ContainerSettings, Engine};
use crate::requirements::{InstallEvent, InstallPlan, RequirementsError};
use crate::version::OdooVersion;

/// The base interpreter inside OdHive's images (the official Python images
/// install it there).
pub const BASE_PYTHON: &str = "/usr/local/bin/python3";

/// The venv's interpreter inside a project's containers.
pub const VENV_PYTHON: &str = "/odhive/venv/bin/python";

/// Lines of a tool container's log read back (its whole output for any
/// usual install).
pub const MAX_TOOL_LOG_LINES: usize = 5000;

/// Lines of output kept for an error message.
const OUTPUT_TAIL_LINES: usize = 30;

/// How long creating the venv may take (no download: `ensurepip` installs
/// the pip the image carries).
pub const VENV_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Command that creates the venv in the volume (or refreshes an existing
/// one; its packages stay).
#[must_use]
pub fn venv_argv() -> Vec<String> {
    [BASE_PYTHON, "-I", "-m", "venv", VENV_TARGET]
        .map(str::to_owned)
        .to_vec()
}

/// Command that installs `plan`'s requirements into the venv with the
/// venv's pip. Every requirement is one argument.
///
/// # Errors
/// [`ContainerError::Invalid`] for an empty plan or a requirement that would
/// read as a pip option (never one [`crate::requirements::collect`] lets
/// through).
pub fn pip_argv(plan: &InstallPlan) -> Result<Vec<String>, ContainerError> {
    if plan.requirements.is_empty() {
        return Err(ContainerError::Invalid("nothing to install".into()));
    }
    let mut argv: Vec<String> = [
        VENV_PYTHON,
        "-I",
        "-m",
        "pip",
        "install",
        "--require-virtualenv",
        "--no-input",
        "--disable-pip-version-check",
        "--no-cache-dir",
        "--progress-bar",
        "off",
    ]
    .map(str::to_owned)
    .to_vec();
    for e in &plan.requirements {
        let text = e.requirement.to_string();
        if text.is_empty() || text.starts_with('-') || text.contains(['\n', '\r', '\0']) {
            return Err(ContainerError::Invalid(format!(
                "refusing requirement {text:?}"
            )));
        }
        argv.push(text);
    }
    Ok(argv)
}

/// Where a tool container of a project gets what it runs with: the engine
/// settings, the project, its Odoo version and its folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolEnv {
    /// `[containers]` of the global config (the engine is reached only
    /// through these, and only when they are on).
    pub settings: ContainerSettings,
    /// Project name.
    pub project: String,
    /// The project's Odoo version.
    pub version: OdooVersion,
    /// Host folders mounted (no `odoo.conf`).
    pub mounts: MountPlan,
    /// Host user the container runs as.
    pub uid: u32,
    /// Host group the container runs as.
    pub gid: u32,
}

impl ToolEnv {
    /// A tool environment running as the current user. `addons` are the
    /// Enterprise source (if any) and the project's addons folders, in
    /// `addons_path` order.
    #[must_use]
    pub fn new(
        settings: ContainerSettings,
        project: &str,
        version: OdooVersion,
        source: PathBuf,
        addons: Vec<PathBuf>,
        data: PathBuf,
    ) -> Self {
        Self {
            settings,
            project: project.to_owned(),
            version,
            mounts: MountPlan {
                source,
                addons,
                data,
                conf: None,
            },
            uid: rustix::process::getuid().as_raw(),
            gid: rustix::process::getgid().as_raw(),
        }
    }

    /// Connects to the engine (refused while containers are off).
    ///
    /// # Errors
    /// See [`Engine::connect`].
    pub async fn connect(&self) -> Result<Engine, ContainerError> {
        Engine::connect(&self.settings).await
    }

    /// Builds (or reuses) the project's image and works out the user.
    ///
    /// # Errors
    /// Image or engine errors.
    pub async fn prepare(&self, engine: &Engine) -> Result<Prepared, ContainerError> {
        self.prepare_with(engine, false).await
    }

    /// [`Self::prepare`]; with `rebuild` the image is built again without
    /// the engine's cache ([`rebuild_image`]).
    ///
    /// # Errors
    /// Image or engine errors.
    pub async fn prepare_with(
        &self,
        engine: &Engine,
        rebuild: bool,
    ) -> Result<Prepared, ContainerError> {
        let image = if rebuild {
            rebuild_image(engine, self.version).await?
        } else {
            ensure_image(engine, self.version).await?
        };
        let kind = engine.version().await?.kind;
        // A socket the user named says nothing about the engine; its own
        // `/info` does. Without it, rootless Podman would get a plain
        // `uid:gid`, mapped to a sub-uid that cannot read the 0600
        // `odoo.conf` or write the developer's folders.
        let rootless = match engine.rootless() {
            Some(r) => Some(r),
            None => Some(engine.info().await?.rootless),
        };
        Ok(Prepared {
            image: image.tag,
            python: image.python,
            user: user_plan(kind, rootless, self.uid, self.gid),
        })
    }

    fn spec(&self, prepared: &Prepared, cmd: Vec<String>) -> OdooContainerSpec {
        OdooContainerSpec {
            project: self.project.clone(),
            instance: None,
            image: prepared.image.clone(),
            odoo_major: self.version.major,
            user: prepared.user.clone(),
            mounts: self.mounts.clone(),
            ports: None,
            network: None,
            cmd,
            env: std::collections::BTreeMap::new(),
        }
    }

    /// Creates (or refreshes) the venv in the project's venv volume; with
    /// `recreate` the volume is removed first (refused while any Odoo
    /// container of the project exists).
    ///
    /// # Errors
    /// Engine errors, or the venv command failing.
    pub async fn ensure_venv(
        &self,
        engine: &Engine,
        prepared: &Prepared,
        recreate: bool,
        mut on_line: impl FnMut(String),
    ) -> Result<(), RequirementsError> {
        if recreate {
            match remove_venv(engine, &self.project).await {
                Ok(()) | Err(ContainerError::OdooNotFound(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let run = run_tool(
            engine,
            &self.spec(prepared, venv_argv()),
            VENV_TIMEOUT,
            &mut on_line,
        )
        .await?;
        run.check("python -m venv")
    }

    /// Installs `plan` into the venv volume (the venv must exist, see
    /// [`ToolEnv::ensure_venv`]), connecting to the engine first.
    ///
    /// # Errors
    /// See [`RequirementsError`].
    pub async fn install(
        &self,
        plan: &InstallPlan,
        timeout: Duration,
        mut on_event: impl FnMut(InstallEvent),
    ) -> Result<(), RequirementsError> {
        let count = plan.requirements.len();
        if count == 0 {
            on_event(InstallEvent::Finished { count });
            return Ok(());
        }
        let engine = self.connect().await?;
        let prepared = self.prepare(&engine).await?;
        self.install_with(&engine, &prepared, plan, timeout, on_event)
            .await
    }

    /// [`ToolEnv::install`] on a connected engine and a prepared image.
    ///
    /// # Errors
    /// See [`RequirementsError`].
    pub async fn install_with(
        &self,
        engine: &Engine,
        prepared: &Prepared,
        plan: &InstallPlan,
        timeout: Duration,
        mut on_event: impl FnMut(InstallEvent),
    ) -> Result<(), RequirementsError> {
        let count = plan.requirements.len();
        if count == 0 {
            on_event(InstallEvent::Finished { count });
            return Ok(());
        }
        let argv = pip_argv(plan)?;
        on_event(InstallEvent::Started {
            tool: PIP_LABEL.into(),
            python: PathBuf::from(VENV_PYTHON),
            count,
        });
        let spec = self.spec(prepared, argv);
        let run = tokio::time::timeout(
            timeout,
            run_tool(engine, &spec, timeout, &mut |line| {
                on_event(InstallEvent::Output { line });
            }),
        )
        .await
        .map_err(|_| RequirementsError::Timeout(timeout))??;
        run.check(PIP_LABEL)?;
        on_event(InstallEvent::Finished { count });
        Ok(())
    }

    /// Name of the project's venv volume.
    #[must_use]
    pub fn venv_volume(&self) -> String {
        venv_volume_name(&self.project)
    }
}

/// Installer label in events and errors.
pub const PIP_LABEL: &str = "pip install (container)";

/// What [`ToolEnv::prepare`] found out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// Image tag.
    pub image: String,
    /// Python `major.minor` in the image.
    pub python: String,
    /// Who the containers run as.
    pub user: UserPlan,
}

/// The result of one tool container run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRun {
    /// The command's exit code, as the engine reports it.
    pub exit_code: i64,
    /// Its last lines of output.
    pub tail: Vec<String>,
}

impl ToolRun {
    /// `Ok` when the command exited `0`.
    ///
    /// # Errors
    /// [`RequirementsError::ContainerFailed`].
    pub fn check(self, tool: &str) -> Result<(), RequirementsError> {
        if self.exit_code == 0 {
            return Ok(());
        }
        Err(RequirementsError::ContainerFailed {
            tool: tool.to_owned(),
            code: self.exit_code,
            output: self.tail.join("\n"),
        })
    }
}

/// Removes the project's tool container when a run is dropped before it
/// finished (cancelled or timed out).
struct Cleanup {
    engine: Engine,
    project: String,
    armed: bool,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let engine = self.engine.clone();
            let project = std::mem::take(&mut self.project);
            rt.spawn(async move {
                if let Err(e) = remove(&engine, &project, None).await {
                    tracing::warn!(project, error = %e, "could not remove the tool container");
                }
            });
        }
    }
}

/// Runs `spec` (a tool container: no instance, no ports) to the end: makes
/// room (a stopped tool container left behind is removed, a running one
/// means busy), creates and starts it, waits up to `timeout`, hands every
/// output line to `on_line` and removes the container.
///
/// # Errors
/// Busy, refused (names, image, safety), or engine errors.
pub async fn run_tool(
    engine: &Engine,
    spec: &OdooContainerSpec,
    timeout: Duration,
    on_line: &mut impl FnMut(String),
) -> Result<ToolRun, ContainerError> {
    let (id, mut cleanup) = begin(engine, spec).await?;
    let exit_code = wait_for(engine, &id, timeout).await?;
    let mut tail = Vec::new();
    read_log(engine, &id, &mut tail, on_line).await?;
    cleanup.armed = false;
    remove(engine, &spec.project, None).await?;
    Ok(ToolRun { exit_code, tail })
}

/// [`run_tool`] that hands the output on while the command runs: the
/// container's log is followed from its start (`logs?follow=1`), as an
/// instance's is. When the follow can't be opened or brings nothing, the
/// log is read once the command ended instead.
///
/// # Errors
/// As [`run_tool`].
pub async fn run_tool_live(
    engine: &Engine,
    spec: &OdooContainerSpec,
    timeout: Duration,
    on_line: &mut impl FnMut(String),
) -> Result<ToolRun, ContainerError> {
    let (id, mut cleanup) = begin(engine, spec).await?;
    let mut tail = Vec::new();
    let mut followed = 0usize;
    let mut keep = |line: String, tail: &mut Vec<String>| {
        if tail.len() == OUTPUT_TAIL_LINES {
            tail.remove(0);
        }
        tail.push(line.clone());
        on_line(line);
    };
    // Opened before the wait, so the follow reaches the engine first.
    let follow = match follow::open(engine, &id).await {
        Ok(f) => {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let task = tokio::spawn(async move {
                if let Err(e) = f.run(tx).await {
                    tracing::warn!(error = %e, "following the tool container's log failed");
                }
            });
            Some((AbortOnDrop(task), rx))
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not follow the tool container's log");
            None
        }
    };
    let wait = wait_for(engine, &id, timeout);
    tokio::pin!(wait);
    let exit_code = match follow {
        Some((task, mut lines)) => {
            let code = loop {
                tokio::select! {
                    code = &mut wait => break code?,
                    Some((_, line)) = lines.recv() => {
                        followed += 1;
                        keep(line, &mut tail);
                    }
                }
            };
            // The engine ends the follow once the container stopped: take
            // what is left, but never hang on a follow that doesn't end.
            let _ = tokio::time::timeout(FOLLOW_DRAIN, async {
                while let Some((_, line)) = lines.recv().await {
                    followed += 1;
                    keep(line, &mut tail);
                }
            })
            .await;
            drop(task);
            code
        }
        None => wait.await?,
    };
    if followed == 0 {
        read_log(engine, &id, &mut tail, &mut |line| on_line(line)).await?;
    }
    cleanup.armed = false;
    remove(engine, &spec.project, None).await?;
    Ok(ToolRun { exit_code, tail })
}

/// How long the rest of a followed log may take to arrive once the command
/// ended.
const FOLLOW_DRAIN: Duration = Duration::from_secs(10);

/// Aborts a task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Makes room for and starts the tool container of `spec`; returns its id
/// and the guard that removes it if the run is dropped.
async fn begin(
    engine: &Engine,
    spec: &OdooContainerSpec,
) -> Result<(String, Cleanup), ContainerError> {
    if spec.instance.is_some() || spec.ports.is_some() {
        return Err(ContainerError::Invalid(
            "a tool container has no instance and no ports".into(),
        ));
    }
    let project = spec.project.as_str();
    match get(engine, project, None).await {
        Ok(c) if c.is_running() => {
            return Err(ContainerError::Invalid(format!(
                "{} is still running another task for project {project}; try again when it is done",
                c.name
            )));
        }
        Ok(_) => remove(engine, project, None).await?,
        Err(ContainerError::OdooNotFound(_)) => {}
        Err(e) => return Err(e),
    }
    let created = create(engine, spec).await?;
    let cleanup = Cleanup {
        engine: engine.clone(),
        project: project.to_owned(),
        armed: true,
    };
    start(engine, project, None).await?;
    Ok((created.id, cleanup))
}

/// Waits for container `id` to stop; its exit code.
async fn wait_for(engine: &Engine, id: &str, timeout: Duration) -> Result<i64, ContainerError> {
    let r = engine
        .call_with_timeout(
            Method::Post,
            &format!("/containers/{id}/wait"),
            None,
            timeout + Duration::from_secs(30),
        )
        .await?;
    parse_wait(&r.body)
}

/// Reads container `id`'s log (up to [`MAX_TOOL_LOG_LINES`]) into `tail`
/// and `on_line`.
async fn read_log(
    engine: &Engine,
    id: &str,
    tail: &mut Vec<String>,
    on_line: &mut impl FnMut(String),
) -> Result<(), ContainerError> {
    let r = engine
        .call(Method::Get, &logs_path(id, None, MAX_TOOL_LOG_LINES), None)
        .await?;
    for line in parse_body(&r.body) {
        if tail.len() == OUTPUT_TAIL_LINES {
            tail.remove(0);
        }
        tail.push(line.text.clone());
        on_line(line.text);
    }
    Ok(())
}

/// Reads a `POST /containers/{id}/wait` body (`{"StatusCode": n}`).
///
/// # Errors
/// [`ContainerError::BadResponse`] without a status code, or the engine's
/// own wait error.
pub fn parse_wait(body: &[u8]) -> Result<i64, ContainerError> {
    let v: Value =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    if let Some(message) = v["Error"]["Message"].as_str().filter(|m| !m.is_empty()) {
        return Err(ContainerError::BadResponse(format!(
            "waiting for the container: {message}"
        )));
    }
    v["StatusCode"]
        .as_i64()
        .ok_or_else(|| ContainerError::BadResponse("wait answered no StatusCode".into()))
}

#[cfg(test)]
pub(crate) mod tests;
