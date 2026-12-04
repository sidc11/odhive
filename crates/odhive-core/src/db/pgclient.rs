//! Which PostgreSQL client tools (`createdb`, `psql`, `pg_dump`,
//! `pg_restore`) a database job runs: this machine's, or those inside the
//! project's OdHive PostgreSQL container.
//!
//! A project on PostgreSQL on this machine always uses this machine's
//! tools. A project with a container uses them too when they are at least
//! as new as its server ([`pgsource::local_client_fits`]); otherwise the
//! tools run inside the container ([`postgres::run_tool`]): an argument
//! vector through the engine's exec API, never a shell. Files do not go
//! into the container: a dump or script is streamed to the tool's stdin, a
//! new archive is streamed from its stdout into a private (`0600`) file
//! here.

use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

use super::create::TAIL_LINES;
use super::restore::{PgTools, RestoreError, parse_psql_version, restrict_supported};
use crate::container::postgres::{self, PgConnection, PgTool};
use crate::container::{ContainerError, ContainerSettings, Engine};
use crate::pgsource;

/// Longest a tool may run inside the container (a large restore).
pub const CONTAINER_TOOL_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Time `psql --version` may take inside the container.
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

/// The client tools a job uses.
#[derive(Debug, Clone)]
pub enum PgClient {
    /// This machine's.
    Local(PgTools),
    /// Those inside the project's OdHive PostgreSQL container.
    Container(ContainerTools),
}

/// The tools inside an OdHive PostgreSQL container.
#[derive(Debug, Clone)]
pub struct ContainerTools {
    /// The engine.
    pub engine: Engine,
    /// The container.
    pub conn: PgConnection,
    /// Its `psql`'s version, when it could be read.
    pub psql_version: Option<(u32, u32)>,
}

/// What a tool in the container reads on stdin.
#[derive(Debug, Clone, Copy)]
pub enum ToolInput<'a> {
    /// Nothing.
    None,
    /// These bytes.
    Bytes(&'a [u8]),
    /// This file of this machine.
    File(&'a Path),
}

/// Where a tool in the container's stdout goes.
#[derive(Debug, Clone, Copy)]
pub enum ToolOutput<'a> {
    /// Nowhere.
    Discard,
    /// Output lines (progress).
    Lines,
    /// A new private file of this machine (must not exist).
    File(&'a Path),
}

/// How a tool in the container ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDone {
    /// Exit code; `None` when the engine did not report one.
    pub code: Option<i64>,
    /// Its last output lines.
    pub tail: String,
}

impl ToolDone {
    /// Whether it exited with `0`.
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// The exit code as a process exit code.
    #[must_use]
    pub fn exit_code(&self) -> Option<i32> {
        self.code.and_then(|c| i32::try_from(c).ok())
    }
}

impl PgClient {
    /// The tools for a project: this machine's (`local`, as
    /// [`PgTools::find`] gave them) unless the project uses OdHive
    /// PostgreSQL `conn` and they are missing or older than its server.
    ///
    /// # Errors
    /// `local`'s error for a project without a container;
    /// [`RestoreError::Container`] when the engine cannot be reached.
    pub async fn choose(
        local: Result<PgTools, RestoreError>,
        conn: Option<PgConnection>,
        settings: &ContainerSettings,
    ) -> Result<Self, RestoreError> {
        let Some(conn) = conn else {
            return local.map(Self::Local);
        };
        if let Ok(tools) = &local
            && pgsource::local_client_fits(tools.psql_version, conn.major)
        {
            return local.map(Self::Local);
        }
        let engine = Engine::connect(settings).await?;
        Ok(Self::Container(ContainerTools::new(engine, conn).await))
    }

    /// `psql`'s version, when it could be read.
    #[must_use]
    pub fn psql_version(&self) -> Option<(u32, u32)> {
        match self {
            Self::Local(t) => t.psql_version,
            Self::Container(c) => c.psql_version,
        }
    }

    /// Whether `psql` knows `\restrict` (see [`PgTools::psql_can_restrict`]).
    #[must_use]
    pub fn psql_can_restrict(&self) -> bool {
        self.psql_version().is_some_and(restrict_supported)
    }

    /// Whether the tools run inside a container.
    #[must_use]
    pub fn in_container(&self) -> bool {
        matches!(self, Self::Container(_))
    }
}

impl ContainerTools {
    /// The tools of `conn`, asking its `psql` for its version.
    pub async fn new(engine: Engine, conn: PgConnection) -> Self {
        let mut tools = Self {
            engine,
            conn,
            psql_version: None,
        };
        let mut out = Vec::new();
        let asked = postgres::run_tool(
            &tools.engine,
            &tools.conn,
            PgTool::Psql,
            &["--version".to_owned()],
            None::<&'static [u8]>,
            &mut out,
            VERSION_TIMEOUT,
        )
        .await;
        if asked.is_ok_and(|o| o.success()) {
            tools.psql_version = String::from_utf8_lossy(&out)
                .lines()
                .next()
                .and_then(parse_psql_version);
        }
        tools
    }

    /// Runs `tool args…` inside the container with `input` on its stdin and
    /// its stdout sent to `output`. Every output line (stdout with
    /// [`ToolOutput::Lines`], then stderr) goes to `on_line` once the tool
    /// has ended.
    ///
    /// # Errors
    /// Engine errors, a container that is no longer OdHive's, a file that
    /// cannot be read or created, or the timeout.
    pub async fn run(
        &self,
        tool: PgTool,
        args: &[String],
        input: ToolInput<'_>,
        output: ToolOutput<'_>,
        on_line: &mut impl FnMut(String),
    ) -> Result<ToolDone, ContainerError> {
        let stdin: Option<Box<dyn AsyncRead + Unpin + Send>> = match input {
            ToolInput::None => None,
            ToolInput::Bytes(b) => Some(Box::new(std::io::Cursor::new(b.to_vec()))),
            ToolInput::File(path) => Some(Box::new(
                tokio::fs::File::open(path)
                    .await
                    .map_err(|e| file_error("cannot read", path, e))?,
            )),
        };
        let mut lines_out = Vec::new();
        let mut file_out;
        let mut sink = tokio::io::sink();
        let stdout: &mut (dyn AsyncWrite + Unpin + Send) = match output {
            ToolOutput::Discard => &mut sink,
            ToolOutput::Lines => &mut lines_out,
            ToolOutput::File(path) => {
                file_out = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)
                    .await
                    .map_err(|e| file_error("cannot create", path, e))?;
                &mut file_out
            }
        };
        let done = postgres::run_tool(
            &self.engine,
            &self.conn,
            tool,
            args,
            stdin,
            &mut &mut *stdout,
            CONTAINER_TOOL_TIMEOUT,
        )
        .await?;
        if let ToolOutput::File(path) = output {
            use tokio::io::AsyncWriteExt;
            stdout
                .flush()
                .await
                .map_err(|e| file_error("cannot write", path, e))?;
        }
        let mut all: Vec<String> = Vec::new();
        for text in [String::from_utf8_lossy(&lines_out).as_ref(), &done.stderr] {
            all.extend(text.lines().map(str::to_owned));
        }
        let tail = all[all.len().saturating_sub(TAIL_LINES)..].join("\n");
        for line in all {
            on_line(line);
        }
        Ok(ToolDone {
            code: done.exit_code,
            tail,
        })
    }
}

fn file_error(action: &str, path: &Path, e: std::io::Error) -> ContainerError {
    ContainerError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(e.kind(), format!("{action}: {e}")),
    }
}

#[cfg(test)]
mod tests;
