//! `/projects/{name}/debug-bundle`: a zip to attach to a bug report.
//!
//! Every file goes through a [`Redactor`] that knows the project's secrets
//! (see [`odhive_core::bundle`]); Odoo's SQL query lines are left out
//! unless asked for.

use std::io::Cursor;

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use http::header;
use odhive_core::bundle::{self, BundleFile, Redactor};
use odhive_core::conf::CONF_FILE;
use odhive_core::fsutil;
use odhive_core::logs::parse::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::IntoParams;

use super::error::{ApiError, ApiResult, ErrorBody};
use super::postgres_log::{self, PostgresLogQuery, PostgresLogStatus};
use super::{Params, QueryArgs, environment};
use crate::service::Service;

/// Largest `odoo.conf` read into a bundle.
const MAX_CONF_BYTES: u64 = 1024 * 1024;

/// PostgreSQL server log entries put in a bundle (the newest).
pub const POSTGRES_ENTRIES: usize = 5000;

/// What goes into the bundle.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct BundleQuery {
    /// Instance ids whose logs are added, comma-separated; omitted = every
    /// instance, empty = none.
    pub instances: Option<String>,
    /// Keep Odoo's SQL query lines (they can hold parameter values such as
    /// password hashes; masked where recognised). Default false.
    pub sql: Option<bool>,
    /// Add the PostgreSQL server log (newest 5000 entries). Default true.
    pub postgres: Option<bool>,
}

#[derive(Serialize)]
struct SourceInfo<'a> {
    id: &'a str,
    edition: odhive_core::config::Edition,
    odoo_version: odhive_core::version::OdooVersion,
    path: String,
}

#[derive(Serialize)]
struct EnvInfo<'a> {
    odhive_version: &'static str,
    os: &'static str,
    arch: &'static str,
    created: String,
    project: &'a str,
    sources: Vec<SourceInfo<'a>>,
    instances: Vec<odhive_core::manager::InstanceInfo>,
    environment: odhive_core::envcheck::Report,
}

fn instance_ids(q: &BundleQuery, all: &[String]) -> ApiResult<Vec<String>> {
    let Some(list) = &q.instances else {
        return Ok(all.to_vec());
    };
    let mut ids: Vec<String> = Vec::new();
    for id in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if !all.iter().any(|a| a == id) {
            return Err(ApiError::not_found(
                "instance_not_found",
                format!("the project has no instance {id:?}"),
            ));
        }
        if !ids.iter().any(|x| x == id) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

/// Downloads a debug bundle of the project: `README.txt`, `odhive.toml`,
/// `odoo.conf`, `env.json` (OdHive, OS, sources, instances, environment
/// checks), `logs/<instance>.log` for the chosen instances (newest 20000
/// lines) and `logs/postgresql.log`. Secrets are masked in every file.
#[utoipa::path(operation_id = "project_debug_bundle", get, path = "/projects/{name}/debug-bundle", tag = "projects",
    params(
        ("name" = String, Path, description = "Project name"),
        BundleQuery,
    ),
    responses(
        (status = OK, description = "The zip", content_type = "application/zip", body = Vec<u8>),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or instance", body = ErrorBody),
    ))]
pub(super) async fn download(
    State(svc): State<Service>,
    Params(name): Params<String>,
    QueryArgs(q): QueryArgs<BundleQuery>,
) -> ApiResult<Response> {
    let (cfg, project) = svc.project(&name)?;
    let all: Vec<String> = project
        .config
        .instances
        .iter()
        .map(|i| i.id.clone())
        .collect();
    let ids = instance_ids(&q, &all)?;
    let include_sql = q.sql.unwrap_or(false);
    let include_pg = q.postgres.unwrap_or(true);
    let report = environment::report(&svc).await?;
    let instances: Vec<_> = svc
        .manager()
        .list()
        .into_iter()
        .filter(|i| i.owner.project == name)
        .collect();
    let now = Timestamp::now();

    let worker = svc.clone();
    let zip = tokio::task::spawn_blocking(move || -> ApiResult<Vec<u8>> {
        let mut redactor = Redactor::for_project(&project.config);
        let conf = fsutil::read_private(&project.dir().join(CONF_FILE), MAX_CONF_BYTES)
            .map_err(|e| ApiError::internal(format!("reading {CONF_FILE} failed: {}", e.source)))?;
        if let Some(text) = &conf {
            redactor.add_conf_secrets(text);
        }

        let mut files = Vec::new();
        let mut notes = Vec::new();
        let toml = redactor
            .redact_project(&project.config)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        files.push(BundleFile {
            name: "odhive.toml".into(),
            text: toml,
        });
        match &conf {
            Some(text) => files.push(BundleFile {
                name: CONF_FILE.into(),
                text: redactor.redact_conf(text),
            }),
            None => notes.push(format!("{CONF_FILE}: not written yet")),
        }

        let sources = project
            .config
            .resolve_sources(&cfg)
            .map(|(c, e)| {
                std::iter::once(c)
                    .chain(e)
                    .map(|s| SourceInfo {
                        id: &s.id,
                        edition: s.edition,
                        odoo_version: s.odoo_version,
                        path: s.path.display().to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let env = EnvInfo {
            odhive_version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            created: now.to_rfc3339(),
            project: &project.entry.name,
            sources,
            instances,
            environment: report,
        };
        let env =
            serde_json::to_string_pretty(&env).map_err(|e| ApiError::internal(e.to_string()))?;
        files.push(BundleFile {
            name: "env.json".into(),
            text: redactor.redact(&env).into_owned(),
        });

        let logs_dir = project.logs_dir();
        for id in &ids {
            let log = bundle::instance_log(&logs_dir, id, include_sql)
                .map_err(|e| ApiError::internal(format!("reading the log of {id} failed: {e}")))?;
            if log.sql_lines_dropped > 0 {
                notes.push(format!(
                    "logs/{id}.log: {} SQL query lines left out",
                    log.sql_lines_dropped
                ));
            }
            files.push(BundleFile {
                name: format!("logs/{id}.log"),
                text: redactor.redact(&log.text).into_owned(),
            });
        }

        if include_pg {
            let pg = postgres_log::read(
                &worker,
                project.config.postgres_log.as_deref(),
                &PostgresLogQuery {
                    from: None,
                    limit: Some(POSTGRES_ENTRIES),
                },
            );
            if pg.status == PostgresLogStatus::Ok {
                let text: String = pg
                    .records
                    .iter()
                    .map(|r| bundle::entry_text(&r.entry))
                    .collect();
                files.push(BundleFile {
                    name: "logs/postgresql.log".into(),
                    text: redactor.redact(&text).into_owned(),
                });
            } else {
                notes.push(format!(
                    "logs/postgresql.log: not added ({})",
                    pg.message.as_deref().unwrap_or("not readable")
                ));
            }
        }

        let readme = readme(&project.entry.name, &now, &files, &notes, include_sql);
        files.insert(
            0,
            BundleFile {
                name: "README.txt".into(),
                text: readme,
            },
        );
        let root = format!("odhive-debug-{}", project.entry.name);
        bundle::write_zip(Cursor::new(Vec::new()), &root, &files)
            .map(Cursor::into_inner)
            .map_err(|e| ApiError::internal(format!("writing the bundle failed: {e}")))
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;

    // Project names are validated (letters, digits, `.`, `_`, `-`): nothing
    // to escape.
    let file = format!("odhive-debug-{name}-{}.zip", file_stamp(&now));
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{file}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        zip,
    )
        .into_response())
}

/// `20261128-104500` of a timestamp.
fn file_stamp(t: &Timestamp) -> String {
    let s = t.to_rfc3339();
    // 2026-11-28T10:45:00.000Z
    format!(
        "{}{}{}-{}{}{}",
        &s[0..4],
        &s[5..7],
        &s[8..10],
        &s[11..13],
        &s[14..16],
        &s[17..19]
    )
}

fn readme(
    project: &str,
    now: &Timestamp,
    files: &[BundleFile],
    notes: &[String],
    sql: bool,
) -> String {
    let mut s = format!(
        "OdHive debug bundle of project {project}, made {}.\n\n\
         Secrets (Odoo passwords, tokens, keys, password hashes, passwords in URLs)\n\
         are replaced by {}. Look the files over before sharing them anyway.\n\n\
         SQL query lines: {}.\n\nFiles:\n",
        now.to_rfc3339(),
        odhive_core::conf::MASK,
        if sql {
            "kept (values masked where recognised)"
        } else {
            "left out"
        },
    );
    for f in files {
        s.push_str(&format!("  {} ({} bytes)\n", f.name, f.text.len()));
    }
    if !notes.is_empty() {
        s.push_str("\nNotes:\n");
        for n in notes {
            s.push_str(&format!("  {n}\n"));
        }
    }
    s
}
