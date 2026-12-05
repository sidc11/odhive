//! Making a database OdHive already has client-safe (Milestone 17, 17.5).
//!
//! [`make_safe`] runs the same steps a restore or a copy gets, on a
//! database in place:
//!
//! 1. **Snapshot**: a restore point of the database as it is now
//!    ([`Snapshots::take`]). Nothing else happens when it can't be taken.
//! 2. **Neutralize**: `odoo-bin neutralize -c <conf> -d <db>` (never
//!    through a shell), then the `database.is_neutralized` flag must be set.
//!    Odoo runs it in one transaction of its own.
//! 3. **Safety**: OdHive's own steps of the chosen [`SafetyLevel`] in one
//!    transaction ([`safety::apply`]), the level and its report written
//!    last.
//!
//! A failed step leaves the database as the step found it (both steps are
//! one transaction each) and the snapshot stays, so the database can be put
//! back as it was before the job. Which databases may be made safe (the
//! project lists it, no instance runs on it) is the caller's business.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::create::{OdooCommand, TAIL_LINES};
use super::list::pg_message;
use super::restore::NEUTRALIZED_KEY;
use super::safety::{self, SafetyError, SafetyLevel, SafetyPlan, SafetyReport};
use super::snapshot::{Snapshot, SnapshotError, SnapshotEvent, Snapshots};
use crate::envcheck::postgres;
use crate::names::{self, NameError};
use crate::proc::RunError;

/// What to make safe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MakeSafeRequest {
    /// The database.
    pub database: String,
    /// How far.
    pub safety: SafetyLevel,
    /// HTTP port of the instance that runs the database, when fixed (for
    /// `web.base.url`).
    pub http_port: Option<u16>,
}

/// A step of [`make_safe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MakeSafeStep {
    /// Stopping the instances that run on the database (reported by the
    /// caller, which does it).
    StopInstances,
    /// Taking a snapshot first.
    Snapshot,
    /// `odoo-bin neutralize`.
    Neutralize,
    /// OdHive's client-safe steps.
    Safety,
    /// Starting instances again, or the one the production check held
    /// (reported by the caller).
    StartInstances,
}

impl fmt::Display for MakeSafeStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::StopInstances => "stopping the instances on the database",
            Self::Snapshot => "taking a snapshot first",
            Self::Neutralize => "neutralizing the database",
            Self::Safety => "making the database client-safe",
            Self::StartInstances => "starting the instances",
        })
    }
}

/// Progress of [`make_safe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum MakeSafeEvent {
    /// A step started.
    Step {
        /// The step.
        step: MakeSafeStep,
    },
    /// A line of tool output.
    Output {
        /// The line.
        line: String,
    },
}

/// What [`make_safe`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct MadeSafe {
    /// The database.
    pub name: String,
    /// The snapshot taken first: restore it to undo.
    pub snapshot: Snapshot,
    /// Whether Odoo's neutralized flag was already set before the job.
    pub was_neutralized: bool,
    /// What OdHive's steps changed (also stored in the database).
    pub safety: SafetyReport,
    /// The password every active user now has (dev logins and up). Shown
    /// once; OdHive keeps no copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_password: Option<String>,
}

/// Errors from [`make_safe`].
#[derive(Debug, Error)]
pub enum MakeSafeError {
    /// The database name is invalid.
    #[error(transparent)]
    Name(#[from] NameError),
    /// No database has this name (or the project does not list it).
    #[error("no database named {0:?}")]
    NotFound(String),
    /// Instances of the project run on the database.
    #[error("instance(s) {} run on database {name:?}; they must be stopped to make it safe", instances.join(", "))]
    InUse {
        /// Database name.
        name: String,
        /// Ids of the running instances.
        instances: Vec<String>,
    },
    /// The PostgreSQL server cannot be used.
    #[error("PostgreSQL: {0}")]
    Server(String),
    /// The plan could not be made (the system random source failed);
    /// nothing was changed.
    #[error("{0}; nothing was changed")]
    Plan(SafetyError),
    /// The snapshot could not be taken; nothing was changed.
    #[error("the snapshot could not be taken, nothing was changed: {0}")]
    Snapshot(SnapshotError),
    /// `odoo-bin` could not be started.
    #[error("could not run {program}: {source}")]
    Spawn {
        /// Program.
        program: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// `odoo-bin neutralize` failed or did not set the flag.
    #[error(
        "neutralizing failed (exit code {code:?}); snapshot {snapshot} keeps the database as it was. Last output:\n{tail}"
    )]
    Neutralize {
        /// Exit code, if it exited normally.
        code: Option<i32>,
        /// Last output lines, or what the check found.
        tail: String,
        /// The snapshot taken first.
        snapshot: String,
    },
    /// OdHive's client-safe steps failed (none was kept).
    #[error("{source}; snapshot {snapshot} keeps the database as it was before the job")]
    Safety {
        /// What failed.
        source: SafetyError,
        /// The snapshot taken first.
        snapshot: String,
    },
}

impl From<SnapshotError> for MakeSafeError {
    fn from(e: SnapshotError) -> Self {
        match e {
            SnapshotError::Name(e) => Self::Name(e),
            SnapshotError::NotFound(name) => Self::NotFound(name),
            SnapshotError::InUse { name, instances } => Self::InUse { name, instances },
            other => Self::Snapshot(other),
        }
    }
}

/// `odoo-bin` arguments for neutralizing `database` with config `conf`.
fn neutralize_args(conf: &std::path::Path, database: &str) -> Vec<String> {
    // The name passed `validate_db_name`: it never starts with `-`.
    vec![
        "neutralize".into(),
        "-c".into(),
        conf.display().to_string(),
        "-d".into(),
        database.to_owned(),
    ]
}

/// Makes `req.database` client-safe in place (see the module docs), on the
/// server `snaps.target` points at, which must be the one `odoo`'s config
/// connects to. Reports progress to `on_event`.
///
/// # Errors
/// See [`MakeSafeError`]. After the snapshot, a failure names it.
pub async fn make_safe(
    snaps: &Snapshots,
    odoo: &OdooCommand,
    req: &MakeSafeRequest,
    mut on_event: impl FnMut(MakeSafeEvent),
) -> Result<MadeSafe, MakeSafeError> {
    names::validate_db_name(&req.database)?;
    let target = &snaps.target;
    let timeout = snaps.timeout;
    // Made first: hashing a development password takes a moment, and a
    // broken random source should fail before anything is touched.
    let plan = SafetyPlan::new(req.safety, true, req.http_port)
        .await
        .map_err(|e| MakeSafeError::Plan(SafetyError::Plan(e)))?;
    let conn = postgres::connect(target, timeout).await.map_err(|e| {
        MakeSafeError::Server(postgres::failure_check(target, e, None, None).summary)
    })?;
    let place = conn.place.clone();
    drop(conn);

    on_event(MakeSafeEvent::Step {
        step: MakeSafeStep::Snapshot,
    });
    let snapshot = snaps
        .take(&req.database, |e| {
            if let SnapshotEvent::Output { line } = e {
                on_event(MakeSafeEvent::Output { line });
            }
        })
        .await?;
    on_event(MakeSafeEvent::Output {
        line: format!("snapshot {} taken", snapshot.name),
    });

    let client = postgres::connect_db(target, &place, &req.database, timeout)
        .await
        .map_err(MakeSafeError::Server)?;
    let was_neutralized = neutralized_flag(&client)
        .await
        .map_err(|e| MakeSafeError::Server(pg_message(&e)))?;
    drop(client);

    on_event(MakeSafeEvent::Step {
        step: MakeSafeStep::Neutralize,
    });
    let neutralize_failed = |code: Option<i32>, tail: String| MakeSafeError::Neutralize {
        code,
        tail,
        snapshot: snapshot.name.clone(),
    };
    let done = odoo
        .run(
            &neutralize_args(&odoo.conf, &req.database),
            &[],
            None,
            TAIL_LINES,
            |line| on_event(MakeSafeEvent::Output { line }),
        )
        .await
        .map_err(|e| match e {
            RunError::Spawn(source) => MakeSafeError::Spawn {
                program: odoo.python.clone(),
                source,
            },
            RunError::Io(e) => neutralize_failed(None, e.to_string()),
        })?;
    if !done.status.success() {
        return Err(neutralize_failed(done.status.code(), done.tail));
    }
    let mut client = postgres::connect_db(target, &place, &req.database, timeout)
        .await
        .map_err(MakeSafeError::Server)?;
    if !neutralized_flag(&client)
        .await
        .map_err(|e| MakeSafeError::Server(pg_message(&e)))?
    {
        return Err(neutralize_failed(
            Some(0),
            "odoo-bin neutralize ended but the database.is_neutralized flag is not set".into(),
        ));
    }

    on_event(MakeSafeEvent::Step {
        step: MakeSafeStep::Safety,
    });
    let report = safety::apply(&mut client, &plan, timeout)
        .await
        .map_err(|source| MakeSafeError::Safety {
            source,
            snapshot: snapshot.name.clone(),
        })?;
    Ok(MadeSafe {
        name: req.database.clone(),
        snapshot,
        was_neutralized,
        safety: report,
        dev_password: plan.dev_login.map(|d| d.password),
    })
}

/// Whether `database.is_neutralized` is set (any non-empty value, like
/// Odoo).
async fn neutralized_flag(client: &tokio_postgres::Client) -> Result<bool, tokio_postgres::Error> {
    let table: bool = client
        .query_one(
            "SELECT pg_catalog.to_regclass('public.ir_config_parameter') IS NOT NULL",
            &[],
        )
        .await?
        .try_get(0)?;
    if !table {
        return Ok(false);
    }
    let value: Option<Option<String>> = client
        .query_opt(
            "SELECT value FROM public.ir_config_parameter WHERE key = $1",
            &[&NEUTRALIZED_KEY],
        )
        .await?
        .map(|r| r.try_get(0))
        .transpose()?;
    Ok(value.flatten().is_some_and(|v| !v.trim().is_empty()))
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn neutralize_arguments_put_the_name_last() {
        assert_eq!(
            neutralize_args(Path::new("/p/odoo.conf"), "shop_main"),
            ["neutralize", "-c", "/p/odoo.conf", "-d", "shop_main"]
        );
    }

    #[test]
    fn snapshot_errors_keep_their_meaning() {
        assert!(matches!(
            MakeSafeError::from(SnapshotError::NotFound("x".into())),
            MakeSafeError::NotFound(_)
        ));
        assert!(matches!(
            MakeSafeError::from(SnapshotError::InUse {
                name: "x".into(),
                instances: vec!["main".into()]
            }),
            MakeSafeError::InUse { .. }
        ));
        let e = MakeSafeError::from(SnapshotError::TooLong("x".into()));
        assert!(matches!(e, MakeSafeError::Snapshot(_)));
        assert!(e.to_string().contains("nothing was changed"), "{e}");
    }

    #[test]
    fn failures_after_the_snapshot_name_it() {
        let e = MakeSafeError::Neutralize {
            code: Some(1),
            tail: "boom".into(),
            snapshot: "shop__snap_20261205120000".into(),
        };
        assert!(e.to_string().contains("shop__snap_20261205120000"), "{e}");
        let e = MakeSafeError::Safety {
            source: SafetyError::Server("gone".into()),
            snapshot: "shop__snap_20261205120000".into(),
        };
        assert!(e.to_string().contains("shop__snap_20261205120000"), "{e}");
    }

    #[test]
    fn steps_read_as_words() {
        assert_eq!(
            MakeSafeStep::Snapshot.to_string(),
            "taking a snapshot first"
        );
        assert_eq!(
            serde_json::to_string(&MakeSafeStep::StartInstances).unwrap(),
            "\"start_instances\""
        );
    }
}
