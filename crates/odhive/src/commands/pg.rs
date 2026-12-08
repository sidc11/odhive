//! `odhive pg …`: OdHive's PostgreSQL containers, managed by the OdHive
//! service as on the This machine page (`/containers`). The service checks
//! that only containers with OdHive's labels are touched, and refuses to
//! stop or remove one a running instance uses. While the feature is off
//! the service never contacts Docker / Podman; this command only reads the
//! switch then.

use std::process::ExitCode;

use anyhow::{Context, bail};
use hyper::Method;
use odhive_core::container::postgres::{self, DEFAULT_MAJOR};
use odhive_core::names::validate_project_name;
use odhive_server::api::containers::{ContainerView, Containers, RemovedContainer};
use odhive_server::jobs::{Job, JobResult};
use serde_json::json;

use super::db::{ask, size};
use super::remote::follow_job;
use super::{note, print_json, say, table};
use crate::cli::{PgCommand, PgCreateArgs, PgRemoveArgs};
use crate::client::{API, Client, SLOW_TIMEOUT};

/// Shown when the feature is off.
const OFF: &str = "PostgreSQL in a container is off: OdHive does not talk to Docker / Podman. \
                   Turn it on under This machine in the web UI (`odhive`).";

pub async fn run(c: &Client, cmd: PgCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        PgCommand::List(a) => list(c, a.json).await,
        PgCommand::Create(a) => create(c, &a).await,
        PgCommand::Start(a) => start_stop(c, &a.name, true).await,
        PgCommand::Stop(a) => start_stop(c, &a.name, false).await,
        PgCommand::Remove(a) => remove(c, &a).await,
    }
}

/// Checks a container name as the API does; it then needs no escaping in
/// a path.
fn check_name(name: &str) -> anyhow::Result<()> {
    validate_project_name(name).with_context(|| format!("invalid container name {name:?}"))
}

/// Checks a PostgreSQL major version against OdHive's image list.
fn check_major(major: u16) -> anyhow::Result<()> {
    if postgres::image(major).is_none() {
        bail!(
            "PostgreSQL {major} is not offered (choose {})",
            majors_text()
        );
    }
    Ok(())
}

/// `14, 15, 16, 17 (default), 18`.
fn majors_text() -> String {
    postgres::IMAGES
        .iter()
        .map(|i| {
            if i.major == DEFAULT_MAJOR {
                format!("{} (default)", i.major)
            } else {
                i.major.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `GET /containers`, failing when the feature is off or the engine cannot
/// be used.
async fn fetch(c: &Client) -> anyhow::Result<Containers> {
    let all: Containers = c.get(&format!("{API}/containers")).await?.json()?;
    if !all.enabled {
        bail!("{OFF}");
    }
    if let Some(p) = &all.problem {
        bail!("{}", p.message);
    }
    Ok(all)
}

// ------------------------------------------------------------------ list

async fn list(c: &Client, json: bool) -> anyhow::Result<ExitCode> {
    let all: Containers = c.get(&format!("{API}/containers")).await?.json()?;
    if json {
        print_json(&all)?;
        return Ok(ExitCode::SUCCESS);
    }
    if !all.enabled {
        say(OFF);
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(p) = &all.problem {
        bail!("{} (`odhive` → Environment shows how to fix it)", p.message);
    }
    if let Some(e) = &all.engine {
        note(engine_line(e));
    }
    if all.containers.is_empty() {
        say("no PostgreSQL containers; create one with `odhive pg create <name>`");
    } else {
        table(
            &["NAME", "STATE", "POSTGRESQL", "PORT", "SIZE", "PROJECTS"],
            &rows(&all.containers),
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `Podman 5.3.1 (rootless) · /run/user/1000/podman/podman.sock`.
fn engine_line(e: &odhive_server::api::containers::EngineView) -> String {
    let kind = match e.kind.as_str() {
        "podman" => "Podman",
        "docker" => "Docker",
        other => other,
    };
    let mode = match e.rootless {
        Some(true) => " (rootless)",
        Some(false) => " (rootful: root-equivalent, rootless Podman preferred)",
        None => "",
    };
    format!("{kind} {}{mode} · {}", e.version, e.socket)
}

/// `127.0.0.1:15432`, flagged when something is published beyond loopback.
fn port_text(c: &ContainerView) -> String {
    let port = c
        .port
        .map_or_else(|| "-".to_owned(), |p| format!("{}:{p}", postgres::HOST));
    if c.loopback_only {
        port
    } else {
        format!("{port} (not loopback only: OdHive will not start it)")
    }
}

fn rows(list: &[ContainerView]) -> Vec<Vec<String>> {
    list.iter()
        .map(|c| {
            vec![
                c.name.clone(),
                c.state.clone(),
                c.major.map_or_else(|| "?".to_owned(), |m| m.to_string()),
                port_text(c),
                c.size.map_or_else(|| "-".to_owned(), size),
                if c.projects.is_empty() {
                    "-".to_owned()
                } else {
                    c.projects.join(", ")
                },
            ]
        })
        .collect()
}

// ---------------------------------------------------------------- create

async fn create(c: &Client, a: &PgCreateArgs) -> anyhow::Result<ExitCode> {
    check_name(&a.name)?;
    let major = a.major.unwrap_or(DEFAULT_MAJOR);
    check_major(major)?;
    note(format!(
        "creating {} (PostgreSQL {major}); the first pull of an image can take minutes…",
        a.name
    ));
    let job: Job = c
        .call(
            Method::POST,
            &format!("{API}/containers"),
            Some(&json!({ "name": a.name, "major": major, "port": a.port })),
            SLOW_TIMEOUT,
        )
        .await?
        .json()?;
    let job = follow_job(c, job).await?;
    if let Some(JobResult::CreateContainer { container }) = job.result {
        say(format!(
            "created {}: PostgreSQL {} on {} (not started; projects using it start it)",
            container.name,
            container
                .major
                .map_or_else(|| "?".to_owned(), |m| m.to_string()),
            port_text(&container),
        ));
    }
    Ok(ExitCode::SUCCESS)
}

// ------------------------------------------------------------ start, stop

async fn start_stop(c: &Client, name: &str, start: bool) -> anyhow::Result<ExitCode> {
    check_name(name)?;
    let action = if start { "start" } else { "stop" };
    let view: ContainerView = c
        .call(
            Method::POST,
            &format!("{API}/containers/{name}/{action}"),
            None::<&()>,
            SLOW_TIMEOUT,
        )
        .await?
        .json()?;
    if view.running {
        say(format!("{} running on {}", view.name, port_text(&view)));
    } else {
        say(format!("{} stopped", view.name));
    }
    Ok(ExitCode::SUCCESS)
}

// ---------------------------------------------------------------- remove

async fn remove(c: &Client, a: &PgRemoveArgs) -> anyhow::Result<ExitCode> {
    let name = &a.name.name;
    check_name(name)?;
    let all = fetch(c).await?;
    let Some(found) = all.containers.iter().find(|x| &x.name == name) else {
        bail!("no OdHive PostgreSQL container named {name:?} (`odhive pg list` shows them)");
    };
    if a.delete_data {
        if let Some(line) = backup_hint(found) {
            note(line);
        }
        if !a.yes {
            let answer = ask(&format!(
                "Remove {name} and delete its data (every database in it)? \
                 Type its name to confirm: "
            ))
            .await?;
            if answer.trim() != name {
                bail!("not removed: the name typed is not {name}");
            }
        }
    }
    let removed: RemovedContainer = c
        .call(
            Method::DELETE,
            &format!("{API}/containers/{name}"),
            Some(&json!({
                "keep_data": !a.delete_data,
                "confirm": a.delete_data.then_some(name),
            })),
            SLOW_TIMEOUT,
        )
        .await?
        .json()?;
    if !found.projects.is_empty() {
        note(format!(
            "still set to it, cannot reach PostgreSQL until it is created again: {}",
            found.projects.join(", ")
        ));
    }
    say(removed_line(&removed, found.major));
    Ok(ExitCode::SUCCESS)
}

/// Before deleting the data: how to back up the databases of the projects
/// using the container.
fn backup_hint(c: &ContainerView) -> Option<String> {
    let first = c.projects.first()?;
    Some(format!(
        "used by {}: back up their databases first, e.g. `odhive db list {first}` then \
         `odhive db backup {first} <database>`",
        c.projects.join(", ")
    ))
}

fn removed_line(r: &RemovedContainer, major: Option<u16>) -> String {
    if r.data_kept {
        let again = major.map_or_else(
            || format!("`odhive pg create {}`", r.name),
            |m| format!("`odhive pg create {} --version {m}`", r.name),
        );
        format!("removed {}; its data is kept ({again} picks it up)", r.name)
    } else {
        format!("removed {} and its data", r.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use odhive_server::api::containers::EngineView;

    fn view(name: &str, projects: &[&str]) -> ContainerView {
        ContainerView {
            name: name.to_owned(),
            major: Some(17),
            state: "running".to_owned(),
            running: true,
            port: Some(15432),
            loopback_only: true,
            volume: format!("odhive-pg-{name}-data"),
            size: Some(52_428_800),
            projects: projects.iter().map(|p| (*p).to_owned()).collect(),
        }
    }

    #[test]
    fn names_and_versions_are_checked_before_anything_is_sent() {
        assert!(check_name("pg17").is_ok());
        let err = check_name("Bad Name").expect_err("bad").to_string();
        assert!(err.contains("invalid container name"), "{err}");
        assert!(check_name("../x").is_err());
        assert!(check_major(DEFAULT_MAJOR).is_ok());
        let err = check_major(9).expect_err("old").to_string();
        assert!(err.contains("PostgreSQL 9 is not offered"), "{err}");
        assert!(err.contains("17 (default)"), "{err}");
    }

    #[test]
    fn rows_show_state_version_port_size_and_projects() {
        let mut idle = view("spare", &[]);
        idle.state = "exited".to_owned();
        idle.running = false;
        idle.size = None;
        idle.major = None;
        let rows = rows(&[view("pg17", &["shop", "crm"]), idle]);
        assert_eq!(
            rows[0],
            [
                "pg17",
                "running",
                "17",
                "127.0.0.1:15432",
                "50.0 MB",
                "shop, crm"
            ]
        );
        assert_eq!(
            rows[1],
            ["spare", "exited", "?", "127.0.0.1:15432", "-", "-"]
        );
    }

    #[test]
    fn a_container_published_beyond_loopback_is_flagged() {
        let mut open = view("open", &[]);
        open.loopback_only = false;
        assert!(port_text(&open).contains("not loopback only"));
        assert_eq!(port_text(&view("pg17", &[])), "127.0.0.1:15432");
    }

    #[test]
    fn engine_line_names_the_mode() {
        let mut e = EngineView {
            kind: "podman".to_owned(),
            version: "5.3.1".to_owned(),
            rootless: Some(true),
            socket: "/run/user/1000/podman/podman.sock".to_owned(),
        };
        assert_eq!(
            engine_line(&e),
            "Podman 5.3.1 (rootless) · /run/user/1000/podman/podman.sock"
        );
        e.kind = "docker".to_owned();
        e.rootless = Some(false);
        assert!(engine_line(&e).starts_with("Docker 5.3.1 (rootful: root-equivalent"));
        e.rootless = None;
        assert!(!engine_line(&e).contains('('));
    }

    #[test]
    fn deleting_data_offers_a_backup_of_the_projects_using_it() {
        assert_eq!(backup_hint(&view("pg17", &[])), None);
        let hint = backup_hint(&view("pg17", &["shop", "crm"])).expect("hint");
        assert!(hint.starts_with("used by shop, crm"), "{hint}");
        assert!(
            hint.contains("`odhive db backup shop <database>`"),
            "{hint}"
        );
    }

    #[test]
    fn removed_line_says_how_to_get_kept_data_back() {
        let kept = RemovedContainer {
            name: "pg17".to_owned(),
            data_kept: true,
        };
        assert_eq!(
            removed_line(&kept, Some(17)),
            "removed pg17; its data is kept (`odhive pg create pg17 --version 17` picks it up)"
        );
        let gone = RemovedContainer {
            name: "pg17".to_owned(),
            data_kept: false,
        };
        assert_eq!(removed_line(&gone, Some(17)), "removed pg17 and its data");
    }
}
