//! `odhive db …`: the database actions of the web UI, run as jobs of the
//! OdHive service. Names are checked here as the API checks them, so a bad
//! name fails before anything is sent (or uploaded). Progress goes to
//! stderr, the outcome to stdout; Ctrl+C cancels the job.

use std::io::{BufRead, IsTerminal};
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, bail};
use hyper::Method;
use odhive_core::db::{self, Backup, BackupFormat, Snapshot};
use odhive_core::names::{validate_db_name, validate_project_name};
use odhive_core::setup::BACKUPS_DIR;
use odhive_server::jobs::{Job, JobResult};
use serde_json::{Value, json};

use super::remote::{follow_job, project};
use super::{note, say, table};
use crate::cli::{
    DbArg, DbBackupArgs, DbCommand, DbCreateArgs, DbDeleteArgs, DbDuplicateArgs, DbRestoreArgs,
    SnapshotArg, SnapshotCommand, SnapshotCreateArgs, SnapshotDeleteArgs, SnapshotRestoreArgs,
};
use crate::client::{API, Client, SLOW_TIMEOUT};

pub async fn run(c: &Client, cmd: DbCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        DbCommand::List(a) => list(c, &a.project).await,
        DbCommand::Create(a) => create(c, &a).await,
        DbCommand::Backup(a) => backup(c, &a).await,
        DbCommand::Restore(a) => restore(c, &a).await,
        DbCommand::Duplicate(a) => duplicate(c, &a).await,
        DbCommand::Delete(a) => delete(c, &a).await,
        DbCommand::Snapshot(SnapshotCommand::Create(a)) => snapshot_create(c, &a).await,
        DbCommand::Snapshot(SnapshotCommand::List(a)) => snapshot_list(c, &a.project).await,
        DbCommand::Snapshot(SnapshotCommand::Restore(a)) => snapshot_restore(c, &a).await,
        DbCommand::Snapshot(SnapshotCommand::Delete(a)) => snapshot_delete(c, &a).await,
    }
}

fn check_project(name: &str) -> anyhow::Result<()> {
    validate_project_name(name).with_context(|| format!("invalid project name {name:?}"))
}

/// Checks a project and a database name; returns the API path of the
/// database.
fn db_path(a: &DbArg) -> anyhow::Result<String> {
    check_project(&a.project)?;
    validate_db_name(&a.database)
        .with_context(|| format!("invalid database name {:?}", a.database))?;
    Ok(format!(
        "{API}/projects/{}/databases/{}",
        a.project, a.database
    ))
}

/// Checks a project and a snapshot name; returns the API path of the
/// snapshot.
fn snapshot_path(a: &SnapshotArg) -> anyhow::Result<String> {
    check_project(&a.project)?;
    db::parse_snapshot_name(&a.snapshot)?;
    Ok(format!(
        "{API}/projects/{}/snapshots/{}",
        a.project, a.snapshot
    ))
}

/// Starts a job with a JSON request and follows it to its end.
async fn job(c: &Client, method: Method, path: &str, body: &Value) -> anyhow::Result<Job> {
    let job: Job = c
        .call(method, path, Some(body), SLOW_TIMEOUT)
        .await?
        .json()?;
    follow_job(c, job).await
}

/// `1.5 GB`-style size.
pub(super) fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    #[allow(clippy::cast_precision_loss)]
    let mut n = bytes as f64;
    let mut unit = 0;
    while n >= 1024.0 && unit + 1 < UNITS.len() {
        n /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{n:.1} {}", UNITS[unit])
    }
}

/// Notes which instances a job stopped or started, if any.
fn instances_note(what: &str, list: &[String]) {
    if !list.is_empty() {
        note(format!("{what}: {}", list.join(", ")));
    }
}

// ------------------------------------------------------------------ list

async fn list(c: &Client, project: &str) -> anyhow::Result<ExitCode> {
    check_project(project)?;
    let list: Value = c
        .get(&format!("{API}/projects/{project}/databases"))
        .await?
        .json()?;
    if let Some(summary) = list["error"]["summary"].as_str() {
        bail!("{summary}");
    }
    let rows = database_rows(&list);
    if rows.is_empty() {
        say(format!(
            "no databases; `odhive start {project}` creates the instance's database"
        ));
    } else {
        table(&["DATABASE", "SIZE", "ODOO", "INSTANCES"], &rows);
    }
    if let Some(n) = list["hidden"].as_u64().filter(|n| *n > 0) {
        note(format!("{n} more hidden by the project's dbfilter"));
    }
    Ok(ExitCode::SUCCESS)
}

fn database_rows(list: &Value) -> Vec<Vec<String>> {
    let empty = Vec::new();
    list["databases"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .map(|d| {
            let text = |k: &str| d[k].as_str().unwrap_or("-").to_owned();
            let instances: Vec<&str> = d["instances"]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .filter_map(Value::as_str)
                .collect();
            vec![
                text("name"),
                d["size_bytes"]
                    .as_u64()
                    .map_or_else(|| "-".to_owned(), size),
                text("odoo_version"),
                if instances.is_empty() {
                    "-".to_owned()
                } else {
                    instances.join(", ")
                },
            ]
        })
        .collect()
}

// ---------------------------------------------------------------- backup

async fn backup(c: &Client, a: &DbBackupArgs) -> anyhow::Result<ExitCode> {
    let path = db_path(&a.db)?;
    let format = BackupFormat::from(a.format);
    let job = job(
        c,
        Method::POST,
        &format!("{path}/backup"),
        &json!({ "format": format }),
    )
    .await?;
    if let Some(JobResult::BackupDatabase { backup, .. }) = job.result {
        let p = project(c, &a.db.project).await?;
        say(backup_line(&p.path, &backup));
    }
    Ok(ExitCode::SUCCESS)
}

fn backup_line(project_dir: &str, b: &Backup) -> String {
    let file = Path::new(project_dir).join(BACKUPS_DIR).join(&b.file);
    format!("backup {} ({})", file.display(), size(b.size))
}

// --------------------------------------------------------------- restore

async fn restore(c: &Client, a: &DbRestoreArgs) -> anyhow::Result<ExitCode> {
    check_project(&a.project)?;
    db::validate_new_db_name(&a.name)?;
    let file = tokio::fs::File::open(&a.file)
        .await
        .with_context(|| format!("cannot open {}", a.file.display()))?;
    let meta = file.metadata().await?;
    if !meta.is_file() {
        bail!("{} is not a file", a.file.display());
    }
    // Names are checked: nothing to escape in the query.
    let path = format!(
        "{API}/projects/{}/databases/restore?name={}&neutralize={}&copy={}",
        a.project, a.name, !a.no_neutralize, !a.keep_uuid
    );
    note(format!(
        "uploading {} ({})…",
        a.file.display(),
        size(meta.len())
    ));
    let job: Job = c.upload(&path, file, meta.len()).await?.json()?;
    let job = follow_job(c, job).await?;
    if let Some(JobResult::RestoreDatabase { database }) = job.result {
        let mut how = Vec::new();
        if database.neutralized {
            how.push("neutralized");
        }
        if database.new_uuid {
            how.push("new UUID");
        }
        say(format!(
            "restored {}{}{}",
            database.name,
            database
                .odoo_version
                .map_or_else(String::new, |v| format!(" (Odoo {v})")),
            if how.is_empty() {
                String::new()
            } else {
                format!(", {}", how.join(", "))
            }
        ));
    }
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------- create

/// The request for `a` with `password`, checked and normalized as the API
/// does (country upper-cased, `base` and duplicate modules dropped).
fn new_database(a: &DbCreateArgs, password: String) -> anyhow::Result<db::NewDatabase> {
    let mut new = db::NewDatabase::new(&a.name);
    if let Some(language) = &a.language {
        new.language.clone_from(language);
    }
    new.country.clone_from(&a.country);
    new.demo = a.demo;
    if let Some(login) = &a.login {
        new.login.clone_from(login);
    }
    new.password = password;
    new.modules = a
        .modules
        .iter()
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
        .collect();
    Ok(new.validated()?)
}

async fn create(c: &Client, a: &DbCreateArgs) -> anyhow::Result<ExitCode> {
    check_project(&a.project)?;
    // Everything but the password is checked before it is asked for.
    new_database(a, "checked later".into())?;
    let password = admin_password(a.password_stdin).await?;
    let new = new_database(a, password)?;
    let job = job(
        c,
        Method::POST,
        &format!("{API}/projects/{}/databases", a.project),
        &json!({
            "name": new.name,
            "language": new.language,
            "country": new.country,
            "demo": new.demo,
            "login": new.login,
            "password": new.password,
            "modules": new.modules,
        }),
    )
    .await?;
    if let Some(JobResult::CreateDatabase { database }) = job.result {
        let mut extra = Vec::new();
        if !database.modules.is_empty() {
            extra.push(format!("with {}", database.modules.join(", ")));
        }
        if database.demo {
            extra.push("demo data".into());
        }
        say(format!(
            "created database {} ({}{}{}), admin login {}",
            database.name,
            database.language,
            database
                .country
                .map(|c| format!(", {c}"))
                .unwrap_or_default(),
            if extra.is_empty() {
                String::new()
            } else {
                format!(", {}", extra.join(", "))
            },
            database.login
        ));
    }
    Ok(ExitCode::SUCCESS)
}

/// The admin password: the first line of stdin with `--password-stdin`,
/// else asked twice on the terminal without echo. Never an argument.
async fn admin_password(from_stdin: bool) -> anyhow::Result<String> {
    let password = if from_stdin {
        let line = tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line).map(|_| line)
        })
        .await?
        .context("could not read the password from stdin")?;
        line.trim_end_matches(['\n', '\r']).to_owned()
    } else {
        if !std::io::stdin().is_terminal() {
            bail!("no terminal to ask the admin password on; pipe it with --password-stdin");
        }
        let first = read_hidden("Admin password: ").await?;
        let again = read_hidden("Admin password again: ").await?;
        if first != again {
            bail!("the passwords differ");
        }
        first
    };
    if password.is_empty() {
        bail!("the admin password is empty");
    }
    Ok(password)
}

/// Reads a line from the terminal with echo off; Ctrl+C cancels and puts
/// the terminal back.
async fn read_hidden(prompt: &str) -> anyhow::Result<String> {
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
    let stdin = std::io::stdin();
    let old = tcgetattr(&stdin).context("cannot read the terminal settings")?;
    let mut quiet = old.clone();
    quiet.local_modes.remove(LocalModes::ECHO);
    quiet.local_modes.insert(LocalModes::ECHONL);
    tcsetattr(&stdin, OptionalActions::Now, &quiet).context("cannot turn echo off")?;
    eprint!("{prompt}");
    let read = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).map(|_| line)
    });
    let line = tokio::select! {
        r = read => Some(r),
        _ = tokio::signal::ctrl_c() => None,
    };
    let _ = tcsetattr(&stdin, OptionalActions::Now, &old);
    let Some(line) = line else {
        eprintln!();
        bail!("cancelled");
    };
    let line = line?.context("could not read the password")?;
    Ok(line.trim_end_matches(['\n', '\r']).to_owned())
}

// ------------------------------------------------------------- duplicate

async fn duplicate(c: &Client, a: &DbDuplicateArgs) -> anyhow::Result<ExitCode> {
    let path = db_path(&a.db)?;
    db::validate_new_db_name(&a.name)?;
    let job = job(
        c,
        Method::POST,
        &format!("{path}/duplicate"),
        &json!({
            "name": a.name,
            "neutralize": a.neutralize,
            "stop_instances": a.stop.stop_instances,
        }),
    )
    .await?;
    if let Some(JobResult::DuplicateDatabase {
        database,
        stopped,
        restarted,
    }) = job.result
    {
        instances_note("stopped", &stopped);
        instances_note("started again", &restarted);
        say(format!(
            "copied {} to {}{}",
            database.source,
            database.name,
            if database.neutralized {
                " (neutralized)"
            } else {
                ""
            }
        ));
    }
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------- delete

async fn delete(c: &Client, a: &DbDeleteArgs) -> anyhow::Result<ExitCode> {
    let path = db_path(&a.db)?;
    let name = &a.db.database;
    if !a.yes {
        let answer = ask(&format!(
            "Delete database {name} of {} and its filestore? Type its name to confirm: ",
            a.db.project
        ))
        .await?;
        if answer.trim() != name {
            bail!("not deleted: the name typed is not {name}");
        }
    }
    let job = job(
        c,
        Method::DELETE,
        &path,
        &json!({ "confirm": name, "snapshot": a.snapshot }),
    )
    .await?;
    if let Some(JobResult::DeleteDatabase { database, snapshot }) = job.result {
        if let Some(s) = snapshot {
            note(format!(
                "snapshot {} kept: `odhive db snapshot restore {} {}` brings it back",
                s.name, a.db.project, s.name
            ));
        }
        say(format!("deleted {}", database.name));
    }
    Ok(ExitCode::SUCCESS)
}

// ------------------------------------------------------------- snapshots

async fn snapshot_create(c: &Client, a: &SnapshotCreateArgs) -> anyhow::Result<ExitCode> {
    let path = db_path(&a.db)?;
    let job = job(
        c,
        Method::POST,
        &format!("{path}/snapshot"),
        &json!({ "stop_instances": a.stop.stop_instances }),
    )
    .await?;
    if let Some(JobResult::SnapshotDatabase {
        snapshot,
        stopped,
        restarted,
    }) = job.result
    {
        instances_note("stopped", &stopped);
        instances_note("started again", &restarted);
        say(format!("snapshot {}", snapshot.name));
    }
    Ok(ExitCode::SUCCESS)
}

async fn snapshot_list(c: &Client, project: &str) -> anyhow::Result<ExitCode> {
    check_project(project)?;
    let list: Vec<Snapshot> = c
        .get(&format!("{API}/projects/{project}/snapshots"))
        .await?
        .json()?;
    if list.is_empty() {
        say(format!(
            "no snapshots; `odhive db snapshot create {project} <database>` takes one"
        ));
        return Ok(ExitCode::SUCCESS);
    }
    table(
        &["SNAPSHOT", "DATABASE", "SIZE", "NOTE"],
        &snapshot_rows(&list),
    );
    Ok(ExitCode::SUCCESS)
}

fn snapshot_rows(list: &[Snapshot]) -> Vec<Vec<String>> {
    list.iter()
        .map(|s| {
            let mut notes = Vec::new();
            if s.broken {
                notes.push("broken: its database is gone, delete it");
            }
            if !s.filestore {
                notes.push("no filestore");
            }
            vec![
                s.name.clone(),
                s.database.clone(),
                s.size.map_or_else(|| "-".to_owned(), size),
                notes.join("; "),
            ]
        })
        .collect()
}

async fn snapshot_restore(c: &Client, a: &SnapshotRestoreArgs) -> anyhow::Result<ExitCode> {
    let path = snapshot_path(&a.snapshot)?;
    let (database, _) = db::parse_snapshot_name(&a.snapshot.snapshot)?;
    if !a.yes {
        confirm(&format!(
            "Put {database} back as it was at {}? Its current data is lost. [y/N] ",
            a.snapshot.snapshot
        ))
        .await?;
    }
    let job = job(
        c,
        Method::POST,
        &format!("{path}/restore"),
        &json!({ "stop_instances": a.stop.stop_instances }),
    )
    .await?;
    if let Some(JobResult::RestoreSnapshot {
        database,
        stopped,
        restarted,
    }) = job.result
    {
        instances_note("stopped", &stopped);
        instances_note("started again", &restarted);
        say(format!(
            "restored {} from {}",
            database.database, database.snapshot
        ));
    }
    Ok(ExitCode::SUCCESS)
}

async fn snapshot_delete(c: &Client, a: &SnapshotDeleteArgs) -> anyhow::Result<ExitCode> {
    let path = snapshot_path(&a.snapshot)?;
    if !a.yes {
        confirm(&format!("Delete snapshot {}? [y/N] ", a.snapshot.snapshot)).await?;
    }
    c.call(Method::DELETE, &path, None::<&()>, SLOW_TIMEOUT)
        .await?
        .check()?;
    say(format!("deleted {}", a.snapshot.snapshot));
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------- confirmation

/// Asks `question` on the terminal and returns the answer; fails without a
/// terminal to ask on (pass `--yes` there).
pub(super) async fn ask(question: &str) -> anyhow::Result<String> {
    if !std::io::stdin().is_terminal() {
        bail!("no terminal to confirm on; add --yes");
    }
    eprint!("{question}");
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).map(|_| line)
    })
    .await?
    .context("could not read the answer")
}

/// Asks a yes/no question; anything but yes stops the command.
pub(super) async fn confirm(question: &str) -> anyhow::Result<()> {
    if is_yes(&ask(question).await?) {
        Ok(())
    } else {
        bail!("cancelled")
    }
}

fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(project: &str, database: &str) -> DbArg {
        DbArg {
            project: project.into(),
            database: database.into(),
        }
    }

    #[test]
    fn names_are_checked_before_anything_is_sent() {
        assert_eq!(
            db_path(&db("shop", "shop_main")).expect("ok"),
            "/api/v1/projects/shop/databases/shop_main"
        );
        for (p, d) in [
            ("Shop", "x"),
            ("../etc", "x"),
            ("shop", "-x"),
            ("shop", "a/b"),
            ("shop", "a?b"),
            ("shop", ""),
        ] {
            assert!(db_path(&db(p, d)).is_err(), "{p} {d}");
        }
        let snap = |p: &str, s: &str| SnapshotArg {
            project: p.into(),
            snapshot: s.into(),
        };
        assert_eq!(
            snapshot_path(&snap("shop", "shop_main__snap_20261202101500")).expect("ok"),
            "/api/v1/projects/shop/snapshots/shop_main__snap_20261202101500"
        );
        for s in [
            "shop_main",
            "shop_main__snap_2026",
            "../x__snap_20261202101500",
        ] {
            assert!(snapshot_path(&snap("shop", s)).is_err(), "{s}");
        }
    }

    fn create_args(name: &str) -> DbCreateArgs {
        DbCreateArgs {
            project: "shop".into(),
            name: name.into(),
            modules: Vec::new(),
            demo: false,
            language: None,
            country: None,
            login: None,
            password_stdin: true,
        }
    }

    #[test]
    fn a_new_database_is_checked_and_normalized_like_the_api_does() {
        let mut a = create_args("shop_main");
        a.modules = vec![
            "sale".into(),
            " stock ".into(),
            "sale".into(),
            "base".into(),
            String::new(),
        ];
        a.country = Some("be".into());
        a.language = Some("fr_BE".into());
        let new = new_database(&a, "pw".into()).expect("valid");
        assert_eq!(new.modules, ["sale", "stock"]);
        assert_eq!(new.country.as_deref(), Some("BE"));
        assert_eq!(new.language, "fr_BE");
        assert_eq!(new.login, "admin");
        assert_eq!(new.password, "pw");

        for bad in ["bad name", "", "x", "../etc"] {
            assert!(
                new_database(&create_args(bad), "pw".into()).is_err(),
                "{bad:?}"
            );
        }
        let mut a = create_args("shop_main");
        a.country = Some("Belgium".into());
        assert!(new_database(&a, "pw".into()).is_err());
        let mut a = create_args("shop_main");
        a.language = Some("french".into());
        assert!(new_database(&a, "pw".into()).is_err());
        let mut a = create_args("shop_main");
        a.login = Some(" admin".into());
        assert!(new_database(&a, "pw".into()).is_err());
        let mut a = create_args("shop_main");
        a.modules = vec!["Not-A-Module".into()];
        assert!(new_database(&a, "pw".into()).is_err());
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn only_yes_confirms() {
        for y in ["y", "Y\n", " yes ", "YES"] {
            assert!(is_yes(y), "{y:?}");
        }
        for n in ["", "\n", "n", "no", "yess", "sure"] {
            assert!(!is_yes(n), "{n:?}");
        }
    }

    #[test]
    fn database_rows_show_size_version_and_instances() {
        let list = json!({
            "databases": [
                { "name": "shop_main", "size_bytes": 2_097_152, "odoo_version": "19.0.1.3",
                  "instances": ["main", "test"] },
                { "name": "other", "size_bytes": null, "odoo_version": null, "instances": [] },
            ],
        });
        assert_eq!(
            database_rows(&list),
            vec![
                vec!["shop_main", "2.0 MB", "19.0.1.3", "main, test"],
                vec!["other", "-", "-", "-"],
            ]
        );
    }

    #[test]
    fn backups_are_shown_with_their_full_path() {
        let b = Backup {
            file: "shop_main_20261202-101500.zip".into(),
            database: Some("shop_main".into()),
            format: BackupFormat::Zip,
            size: 2048,
            modified_at: 0,
        };
        assert_eq!(
            backup_line("/home/u/OdHive/projects/shop", &b),
            "backup /home/u/OdHive/projects/shop/backups/shop_main_20261202-101500.zip (2.0 KB)"
        );
    }

    #[test]
    fn snapshot_rows_flag_broken_ones() {
        let s = |broken, filestore| Snapshot {
            name: "shop_main__snap_20261202101500".into(),
            database: "shop_main".into(),
            created_at: 0,
            size: Some(1024),
            filestore,
            broken,
        };
        let rows = snapshot_rows(&[s(false, true), s(true, false)]);
        assert_eq!(rows[0][3], "");
        assert_eq!(
            rows[1][3],
            "broken: its database is gone, delete it; no filestore"
        );
    }
}
