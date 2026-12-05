//! Running the project's `odoo-bin` for a database tool (create, drop,
//! duplicate, neutralize, restore's finalize) on this machine or, for a
//! project whose Odoo runs in a container (M18), in its tool container.
//!
//! On this machine the venv Python runs `odoo-bin` with the arguments
//! given ([`OdooCommand::command`]). In a container the same arguments go to
//! a short-lived tool container of the project ([`run_tool_live`]): same
//! image, venv volume, mounts and hardening as its instance containers,
//! with the project's `odoo.container.conf` mounted read-only at
//! [`CONF_TARGET`] and the network the instances use to reach PostgreSQL.
//! Its output is followed live, so progress events come as they do
//! natively.
//!
//! Some steps feed a script to `odoo-bin shell` on stdin. The engine API
//! can only send stdin over an attached, upgraded connection; instead the
//! container's command is the venv Python running [`STDIN_BOOTSTRAP`], a
//! fixed text that takes the script from [`STDIN_ENV`] (hex, so any byte
//! fits an environment variable), removes that variable and runs the rest
//! of its argument list (`python odoo-bin …`) with the script on stdin.
//! Still an argument list: no shell anywhere (principle 5).

use std::borrow::Cow;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::Duration;

use crate::container::odoo::instance::ODOO_BIN_TARGET;
use crate::container::odoo::tool::{Prepared, ToolEnv, VENV_PYTHON, run_tool_live};
use crate::container::odoo::{CONF_TARGET, OdooContainerSpec};
use crate::container::{ContainerError, Engine};
use crate::proc::{self, Finished, RunError};
use crate::project::EnvVars;

use super::create::OdooCommand;

/// Environment variable that carries the stdin script, hex encoded.
pub const STDIN_ENV: &str = "ODHIVE_STDIN_HEX";

/// Run by the venv Python in the container when a step has stdin input:
/// decodes [`STDIN_ENV`], drops it from the environment and runs its own
/// arguments with it on stdin; exits with the child's code (128 + signal
/// for a killed one, as a shell would report it).
pub const STDIN_BOOTSTRAP: &str = "import os, subprocess, sys\n\
data = bytes.fromhex(os.environ.pop('ODHIVE_STDIN_HEX', ''))\n\
code = subprocess.run(sys.argv[1:], input=data).returncode\n\
sys.exit(code if code >= 0 else 128 - code)\n";

/// Largest stdin script passed into a container (the scripts OdHive feeds
/// are a few KiB; hex doubles them, and one environment string may not
/// pass 128 KiB on Linux).
pub const MAX_CONTAINER_INPUT: usize = 48 * 1024;

/// How long one database tool may run in a container (an `odoo-bin`
/// installing many modules into a big database takes long; natively there
/// is no limit either).
pub const ODOO_TOOL_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

/// How much longer than its caller's own limit a tool container may run
/// ([`OdooCommand::outlasting`]): the caller stops it first and reports
/// that limit.
pub const OUTLAST_GRACE: Duration = Duration::from_secs(60);

/// Where a container project's database tools run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdooInContainer {
    /// The project's tool environment; its `mounts.conf` is the host path
    /// of `odoo.container.conf`.
    pub tool: ToolEnv,
    /// Network the instances join to reach an M16 PostgreSQL; `None` for a
    /// PostgreSQL on this machine (reached over the host alias).
    pub network: Option<String>,
    /// Longest run of one tool.
    pub timeout: Duration,
}

impl OdooCommand {
    /// `odoo-bin` of a project whose Odoo runs in a container: the
    /// interpreter, `odoo-bin` and `odoo.conf` are the container's paths, so
    /// the arguments the tools build (`-c <conf>`) are right inside it.
    /// `container.tool.mounts.conf` must be the host's `odoo.container.conf`
    /// ([`crate::launch::Prepared::odoo_tools`] sets it). `cwd` stays a host
    /// folder (the project's): the PostgreSQL client tools some steps run
    /// on this machine start there.
    ///
    /// # Errors
    /// [`ContainerError::Invalid`] without a conf to mount.
    pub fn in_container(
        container: OdooInContainer,
        cwd: PathBuf,
        env: EnvVars,
    ) -> Result<Self, ContainerError> {
        if container.tool.mounts.conf.is_none() {
            return Err(ContainerError::Invalid(
                "the container's odoo.conf is not written yet".into(),
            ));
        }
        Ok(Self {
            python: PathBuf::from(VENV_PYTHON),
            odoo_bin: PathBuf::from(ODOO_BIN_TARGET),
            conf: PathBuf::from(CONF_TARGET),
            cwd,
            env,
            container: Some(container),
        })
    }

    /// Whether `odoo-bin` runs in the project's container.
    #[must_use]
    pub fn in_a_container(&self) -> bool {
        self.container.is_some()
    }

    /// This command for a caller that stops `odoo-bin` itself after `limit`
    /// (a test run's timeout, up to a day): in a container, the tool
    /// container's own limit is raised to `limit` plus [`OUTLAST_GRACE`]
    /// when it is shorter, so the caller's limit is the one that ends the
    /// run (and is reported as such). Native commands have no limit of
    /// their own and are returned as they are.
    #[must_use]
    pub fn outlasting(&self, limit: Duration) -> Cow<'_, Self> {
        let wanted = limit.saturating_add(OUTLAST_GRACE);
        match &self.container {
            Some(c) if c.timeout < wanted => {
                let mut longer = self.clone();
                if let Some(c) = longer.container.as_mut() {
                    c.timeout = wanted;
                }
                Cow::Owned(longer)
            }
            _ => Cow::Borrowed(self),
        }
    }

    /// Runs `odoo-bin <args>` with `env` added and `input` on stdin, passing
    /// each output line to `on_line` as it comes; keeps the last
    /// `tail_lines`. Dropping the future stops it (the process group
    /// natively, the tool container in a container).
    pub(crate) async fn run(
        &self,
        args: &[String],
        env: &[(&str, String)],
        input: Option<Vec<u8>>,
        tail_lines: usize,
        mut on_line: impl FnMut(String),
    ) -> Result<Finished, RunError> {
        let Some(c) = &self.container else {
            let mut cmd = self.command(args);
            cmd.envs(env.iter().map(|(k, v)| (*k, v.as_str())));
            return proc::run_streaming_with_input(cmd, input, tail_lines, on_line).await;
        };
        if input
            .as_ref()
            .is_some_and(|i| i.len() > MAX_CONTAINER_INPUT)
        {
            return Err(RunError::Io(std::io::Error::other(format!(
                "the script for odoo-bin is larger than {MAX_CONTAINER_INPUT} bytes"
            ))));
        }
        let engine = Engine::connect(&c.tool.settings)
            .await
            .map_err(container_error)?;
        let prepared = c.tool.prepare(&engine).await.map_err(container_error)?;
        let spec = self.container_spec(c, &prepared, args, env, input.as_deref());
        let run = tokio::time::timeout(
            c.timeout,
            run_tool_live(&engine, &spec, c.timeout, &mut |line: String| {
                if !line.trim().is_empty() {
                    on_line(line);
                }
            }),
        )
        .await
        .map_err(|_| {
            RunError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("odoo-bin ran longer than {} s", c.timeout.as_secs()),
            ))
        })?
        .map_err(container_error)?;
        let skip = run.tail.len().saturating_sub(tail_lines);
        Ok(Finished {
            status: exit_status(run.exit_code),
            tail: run.tail[skip..].join("\n"),
        })
    }

    /// The tool container for `odoo-bin <args>` on `prepared`'s image.
    /// `input` must be at most [`MAX_CONTAINER_INPUT`] bytes.
    pub(crate) fn container_spec(
        &self,
        c: &OdooInContainer,
        prepared: &Prepared,
        args: &[String],
        env: &[(&str, String)],
        input: Option<&[u8]>,
    ) -> OdooContainerSpec {
        let mut vars = self.env.0.clone();
        vars.insert("PYTHONUNBUFFERED".into(), "1".into());
        for (k, v) in env {
            vars.insert((*k).to_owned(), v.clone());
        }
        let mut cmd = Vec::with_capacity(args.len() + 5);
        if let Some(bytes) = input {
            vars.insert(STDIN_ENV.into(), hex(bytes));
            cmd.extend([
                VENV_PYTHON.to_owned(),
                "-I".to_owned(),
                "-c".to_owned(),
                STDIN_BOOTSTRAP.to_owned(),
            ]);
        } else {
            vars.remove(STDIN_ENV);
        }
        cmd.push(self.python.display().to_string());
        cmd.push(self.odoo_bin.display().to_string());
        cmd.extend(args.iter().cloned());
        OdooContainerSpec {
            project: c.tool.project.clone(),
            instance: None,
            image: prepared.image.clone(),
            odoo_major: c.tool.version.major,
            user: prepared.user.clone(),
            mounts: c.tool.mounts.clone(),
            ports: None,
            network: c.network.clone(),
            cmd,
            env: vars,
        }
    }
}

/// An engine error as a run error (the tool's step reports it as failed).
fn container_error(e: ContainerError) -> RunError {
    RunError::Io(std::io::Error::other(format!(
        "running odoo-bin in the project's container: {e}"
    )))
}

/// The engine's exit code as an exit status (`code` exited normally;
/// outside `0..=255` as `255`).
fn exit_status(code: i64) -> ExitStatus {
    let code = i32::try_from(code).ok().filter(|c| (0..=255).contains(c));
    ExitStatus::from_raw(code.unwrap_or(255) << 8)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
pub(crate) mod tests;
