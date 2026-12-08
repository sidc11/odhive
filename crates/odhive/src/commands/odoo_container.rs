//! `odhive odoo-container …`: the projects' Odoo containers and venv
//! volumes (Odoo run in Docker / Podman, M18), as the OdHive service sees
//! them (`/odoo-containers`). The service touches only containers and
//! volumes with OdHive's labels, and refuses to remove or rebuild a
//! project's while one of its instances runs. While containers are off it never contacts
//! Docker / Podman.

use std::process::ExitCode;

use anyhow::{Context, bail};
use hyper::Method;
use odhive_core::names::validate_project_name;
use odhive_server::api::odoo_containers::{
    OdooContainerView, OdooContainers, OdooProjectView, RemovedOdooContainers,
};
use odhive_server::api::projects::OdooRuntimeSwitched;
use odhive_server::jobs::Job;
use serde_json::json;

use super::db::{ask, is_yes, size};
use super::remote::follow_job;
use super::{note, print_json, say, table};
use crate::cli::{
    EnvArgs, OdooContainerCommand, OdooContainerRebuildArgs, OdooContainerRemoveArgs, OdooPlace,
    ProjectRunOdooArgs,
};
use crate::client::{API, Client, SLOW_TIMEOUT};

/// Shown when containers are off.
const OFF: &str = "Containers are off: OdHive does not talk to Docker / Podman. \
                   Turn them on under This machine in the web UI (`odhive`).";

pub async fn run(c: &Client, cmd: OdooContainerCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        OdooContainerCommand::List(a) => list(c, a.json).await,
        OdooContainerCommand::Remove(a) => remove(c, &a).await,
        OdooContainerCommand::Rebuild(a) => rebuild(c, &a).await,
    }
}

async fn fetch(c: &Client) -> anyhow::Result<OdooContainers> {
    c.get(&format!("{API}/odoo-containers")).await?.json()
}

// ------------------------------------------------------------------ list

async fn list(c: &Client, json: bool) -> anyhow::Result<ExitCode> {
    let all = fetch(c).await?;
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
    if all.projects.is_empty() {
        say("no project runs Odoo in a container");
    } else {
        table(
            &["PROJECT", "ODOO", "PYTHON", "VENV", "CONTAINERS"],
            &rows(&all.projects),
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `main running 127.0.0.1:8069`, `tool exited`.
fn container_text(c: &OdooContainerView) -> String {
    let who = c.instance.as_deref().unwrap_or("tool");
    let mut out = format!("{who} {}", c.state);
    if let Some(p) = c.http_port {
        out.push_str(&format!(" 127.0.0.1:{p}"));
    }
    if !c.loopback_only {
        out.push_str(" (not loopback only: OdHive will not start it)");
    }
    out
}

fn project_text(p: &OdooProjectView) -> String {
    let mut name = p.project.clone();
    if !p.registered {
        name.push_str(" (not a project)");
    } else if !p.in_container {
        name.push_str(" (runs on this machine)");
    }
    name
}

fn venv_text(p: &OdooProjectView) -> String {
    match (&p.venv, p.venv_size) {
        (Some(_), Some(s)) => size(s),
        (Some(_), None) => "yes".to_owned(),
        (None, _) if p.in_container => "none: run `odhive project setup`".to_owned(),
        (None, _) => "-".to_owned(),
    }
}

fn rows(list: &[OdooProjectView]) -> Vec<Vec<String>> {
    list.iter()
        .map(|p| {
            vec![
                project_text(p),
                p.odoo_major
                    .map_or_else(|| "-".to_owned(), |m| format!("{m}.0")),
                p.python.clone().unwrap_or_else(|| "-".to_owned()),
                venv_text(p),
                if p.containers.is_empty() {
                    "-".to_owned()
                } else {
                    p.containers
                        .iter()
                        .map(container_text)
                        .collect::<Vec<_>>()
                        .join(", ")
                },
            ]
        })
        .collect()
}

// ---------------------------------------------------------------- remove

async fn remove(c: &Client, a: &OdooContainerRemoveArgs) -> anyhow::Result<ExitCode> {
    let project = &a.project;
    validate_project_name(project).with_context(|| format!("invalid project name {project:?}"))?;
    let all = fetch(c).await?;
    if !all.enabled {
        bail!("{OFF}");
    }
    if let Some(p) = &all.problem {
        bail!("{}", p.message);
    }
    let Some(found) = all.projects.iter().find(|p| &p.project == project) else {
        say(format!("{project} has no Odoo containers or venv volume"));
        return Ok(ExitCode::SUCCESS);
    };
    if found.venv.is_none() && found.containers.is_empty() {
        say(format!("{project} has no Odoo containers or venv volume"));
        return Ok(ExitCode::SUCCESS);
    }
    if !a.yes {
        let answer = ask(&format!(
            "Remove the Odoo containers and venv volume of {project}? \
             The next `odhive project setup {project}` installs the venv again. [y/N] "
        ))
        .await?;
        if !is_yes(&answer) {
            bail!("not removed");
        }
    }
    let removed: RemovedOdooContainers = c
        .call(
            Method::DELETE,
            &format!("{API}/odoo-containers/{project}"),
            None::<&()>,
            SLOW_TIMEOUT,
        )
        .await?
        .json()?;
    say(removed_line(&removed));
    if found.in_container {
        note(format!(
            "{project} still runs Odoo in a container: `odhive project setup {project}` before its next start"
        ));
    }
    Ok(ExitCode::SUCCESS)
}

// --------------------------------------------------------------- rebuild

/// Asked before a rebuild.
fn rebuild_question(project: &str) -> String {
    format!(
        "Rebuild the Odoo container of {project}? Its containers and venv volume are removed, \
         the image is built again without the cache and every requirement is installed again \
         (this downloads a lot and can take several minutes). [y/N] "
    )
}

async fn rebuild(c: &Client, a: &OdooContainerRebuildArgs) -> anyhow::Result<ExitCode> {
    let project = &a.project;
    validate_project_name(project).with_context(|| format!("invalid project name {project:?}"))?;
    if !a.yes {
        let answer = ask(&rebuild_question(project)).await?;
        if !is_yes(&answer) {
            bail!("not rebuilt");
        }
    }
    let failed = || {
        format!(
            "rebuilding the Odoo container of {project} failed; fix the problem and run \
             `odhive odoo-container rebuild {project}` again"
        )
    };
    let job: Job = c
        .call(
            Method::POST,
            &format!("{API}/odoo-containers/{project}/rebuild"),
            None::<&()>,
            SLOW_TIMEOUT,
        )
        .await?
        .json()?;
    follow_job(c, job).await.with_context(failed)?;
    say(format!("rebuilt: `odhive start {project}`"));
    Ok(ExitCode::SUCCESS)
}

// ------------------------------------------------------- project run-odoo

const fn place_words(place: OdooPlace) -> &'static str {
    match place {
        OdooPlace::Machine => "on this machine",
        OdooPlace::Container => "in a container",
    }
}

fn run_odoo_question(project: &str, place: OdooPlace) -> String {
    let gone = match place {
        OdooPlace::Machine => "Its Odoo containers and venv volume are removed",
        OdooPlace::Container => {
            "A venv volume left from before is removed, its own Python setting is dropped"
        }
    };
    format!(
        "Run the Odoo of {project} {}? {gone} and it is set up again; its .venv folder is kept. [y/N] ",
        place_words(place)
    )
}

/// What the switch did, one line each.
fn switched_lines(project: &str, place: OdooPlace, s: &OdooRuntimeSwitched) -> Vec<String> {
    if !s.changed {
        return vec![format!(
            "{project} already runs Odoo {}",
            place_words(place)
        )];
    }
    let mut out = vec![format!("{project} now runs Odoo {}", place_words(place))];
    let removed = removed_line(&RemovedOdooContainers {
        project: project.to_owned(),
        containers: s.containers.clone(),
        venv_removed: s.venv_removed,
    });
    if !removed.starts_with("nothing") {
        out.push(removed);
    }
    if let Some(python) = &s.python_cleared {
        out.push(format!(
            "dropped its Python setting ({python}): the container brings its own"
        ));
    }
    if s.engine_skipped {
        out.push(format!(
            "containers are off, so Docker / Podman was left alone: once they are on, \
             `odhive odoo-container remove {project}` cleans up a venv volume left there"
        ));
    }
    out
}

/// `odhive project run-odoo <project> machine|container`.
pub async fn run_odoo(c: &Client, a: &ProjectRunOdooArgs) -> anyhow::Result<ExitCode> {
    let project = &a.name;
    validate_project_name(project).with_context(|| format!("invalid project name {project:?}"))?;
    if !a.yes {
        let answer = ask(&run_odoo_question(project, a.place)).await?;
        if !is_yes(&answer) {
            bail!("not switched");
        }
    }
    let body = json!({ "container": a.place == OdooPlace::Container });
    let switched: OdooRuntimeSwitched = c
        .call(
            Method::PUT,
            &format!("{API}/projects/{project}/odoo-runtime"),
            Some(&body),
            SLOW_TIMEOUT,
        )
        .await?
        .json()?;
    let lines = switched_lines(project, a.place, &switched);
    for line in &lines {
        say(line);
    }
    if !switched.changed {
        return Ok(ExitCode::SUCCESS);
    }
    if a.no_setup {
        say(format!(
            "next: `odhive project setup {project}`, then `odhive start {project}`"
        ));
        return Ok(ExitCode::SUCCESS);
    }
    let env = EnvArgs {
        python: None,
        no_requirements: a.no_requirements,
    };
    super::remote::setup(c, project, &env, false).await?;
    say(format!("ready: `odhive start {project}`"));
    Ok(ExitCode::SUCCESS)
}

fn removed_line(r: &RemovedOdooContainers) -> String {
    let mut parts = Vec::new();
    match r.containers.len() {
        0 => {}
        1 => parts.push("1 container".to_owned()),
        n => parts.push(format!("{n} containers")),
    }
    if r.venv_removed {
        parts.push("the venv volume".to_owned());
    }
    if parts.is_empty() {
        format!("nothing to remove for {}", r.project)
    } else {
        format!("removed {} of {}", parts.join(" and "), r.project)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(instance: Option<&str>, state: &str, port: Option<u16>) -> OdooContainerView {
        OdooContainerView {
            name: format!("odhive-odoo-shop-{}", instance.unwrap_or("tool")),
            instance: instance.map(str::to_owned),
            state: state.to_owned(),
            running: state == "running",
            http_port: port,
            loopback_only: true,
        }
    }

    fn project(name: &str) -> OdooProjectView {
        OdooProjectView {
            project: name.to_owned(),
            registered: true,
            in_container: true,
            odoo_major: Some(19),
            python: Some("3.12".to_owned()),
            venv: Some(format!("odhive-odoo-{name}-venv")),
            venv_size: Some(734_003_200),
            containers: vec![
                container(Some("main"), "running", Some(8069)),
                container(None, "exited", None),
            ],
        }
    }

    #[test]
    fn rows_show_version_python_venv_and_containers() {
        let mut fresh = project("crm");
        fresh.venv = None;
        fresh.venv_size = None;
        fresh.python = None;
        fresh.odoo_major = None;
        fresh.containers.clear();
        let mut stray = project("old");
        stray.registered = false;
        stray.in_container = false;
        stray.venv_size = None;
        stray.containers.clear();
        let mut native = project("blog");
        native.in_container = false;
        native.venv = None;
        native.containers[0].loopback_only = false;
        native.containers.truncate(1);
        let rows = rows(&[project("shop"), fresh, stray, native]);
        assert_eq!(
            rows[0],
            [
                "shop",
                "19.0",
                "3.12",
                "700.0 MB",
                "main running 127.0.0.1:8069, tool exited"
            ]
        );
        assert_eq!(
            rows[1],
            ["crm", "-", "-", "none: run `odhive project setup`", "-"]
        );
        assert_eq!(rows[2], ["old (not a project)", "19.0", "3.12", "yes", "-"]);
        assert_eq!(rows[3][0], "blog (runs on this machine)");
        assert_eq!(rows[3][3], "-");
        assert!(rows[3][4].contains("not loopback only"), "{:?}", rows[3]);
    }

    #[test]
    fn the_rebuild_question_says_what_goes_and_that_it_takes_a_while() {
        let q = rebuild_question("shop");
        assert!(q.starts_with("Rebuild the Odoo container of shop?"), "{q}");
        assert!(q.contains("venv volume are removed"), "{q}");
        assert!(q.contains("several minutes"), "{q}");
        assert!(q.ends_with("[y/N] "), "{q}");
    }

    fn switched(changed: bool) -> OdooRuntimeSwitched {
        OdooRuntimeSwitched {
            project: serde_json::from_value(json!({
                "name": "shop", "path": "/p/shop", "odoo_version": "19.0",
                "community": "odoo-19.0", "enterprise": null, "addons_paths": [], "git": [],
                "has_venv": false, "postgres_container": null, "odoo_container": true,
                "container_python": "3.12", "instances": [],
            }))
            .expect("project"),
            changed,
            containers: Vec::new(),
            venv_removed: false,
            python_cleared: None,
            engine_skipped: false,
        }
    }

    #[test]
    fn the_switch_says_where_odoo_runs_and_what_went() {
        assert_eq!(
            switched_lines("shop", OdooPlace::Container, &switched(false)),
            ["shop already runs Odoo in a container"]
        );
        assert_eq!(
            switched_lines("shop", OdooPlace::Container, &switched(true)),
            ["shop now runs Odoo in a container"]
        );
        let mut s = switched(true);
        s.containers = vec!["odhive-odoo-shop-main".into()];
        s.venv_removed = true;
        s.python_cleared = Some("/usr/bin/python3.11".into());
        let lines = switched_lines("shop", OdooPlace::Container, &s);
        assert_eq!(lines[1], "removed 1 container and the venv volume of shop");
        assert!(lines[2].contains("/usr/bin/python3.11"), "{lines:?}");
        let mut s = switched(true);
        s.engine_skipped = true;
        let lines = switched_lines("shop", OdooPlace::Machine, &s);
        assert_eq!(lines[0], "shop now runs Odoo on this machine");
        assert!(
            lines[1].contains("odhive odoo-container remove shop"),
            "{lines:?}"
        );
    }

    #[test]
    fn the_switch_question_says_what_goes_and_what_stays() {
        let q = run_odoo_question("shop", OdooPlace::Machine);
        assert!(
            q.contains("on this machine") && q.contains("venv volume"),
            "{q}"
        );
        assert!(
            q.contains(".venv folder is kept") && q.ends_with("[y/N] "),
            "{q}"
        );
        let q = run_odoo_question("shop", OdooPlace::Container);
        assert!(
            q.contains("in a container") && q.contains("Python setting"),
            "{q}"
        );
    }

    #[test]
    fn the_removed_line_says_what_went() {
        let r = |containers: &[&str], venv_removed| RemovedOdooContainers {
            project: "shop".to_owned(),
            containers: containers.iter().map(|c| (*c).to_owned()).collect(),
            venv_removed,
        };
        assert_eq!(
            removed_line(&r(&["a", "b"], true)),
            "removed 2 containers and the venv volume of shop"
        );
        assert_eq!(
            removed_line(&r(&["a"], false)),
            "removed 1 container of shop"
        );
        assert_eq!(removed_line(&r(&[], false)), "nothing to remove for shop");
    }
}
