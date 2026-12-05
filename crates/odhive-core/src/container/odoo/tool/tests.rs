use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::container::fake::{engine_with, step};
use crate::container::odoo::{Arch, IMAGES, check_safe, container_name, create_body, image_tag};
use crate::container::{ContainerSettings, EngineKind};
use crate::requirements::spec::parse_requirement;
use crate::requirements::{Entry, Origin};

const INSPECT: &str = "GET /v1.41/containers/odhive-odoo-shop_tool/json";

fn v19() -> OdooVersion {
    OdooVersion::new(19, 0, false).unwrap()
}

fn env() -> ToolEnv {
    let root = Path::new("/home/dev/odhive");
    let mut env = ToolEnv::new(
        ContainerSettings::default(),
        "shop",
        v19(),
        root.join("sources/19.0"),
        vec![root.join("shop/addons")],
        root.join("shop/data"),
    );
    env.uid = 1000;
    env.gid = 1000;
    env
}

fn prepared() -> Prepared {
    Prepared {
        image: image_tag(&IMAGES[0], Arch::Amd64),
        python: "3.12".into(),
        user: user_plan(EngineKind::Podman, Some(true), 1000, 1000),
    }
}

fn plan(lines: &[&str]) -> InstallPlan {
    InstallPlan {
        requirements: lines
            .iter()
            .enumerate()
            .map(|(i, l)| Entry {
                requirement: parse_requirement(l).expect("requirement"),
                origin: Origin::File {
                    path: PathBuf::from("/src/requirements.txt"),
                    line: i + 1,
                },
            })
            .collect(),
        ..InstallPlan::default()
    }
}

/// What the engine answers on inspect for the tool container of `cmd`.
fn inspected(cmd: Vec<String>, state: &str) -> String {
    inspected_spec(&env().spec(&prepared(), cmd), state)
}

/// What the engine answers on inspect for the tool container `spec`.
pub(crate) fn inspected_spec(spec: &OdooContainerSpec, state: &str) -> String {
    let body = create_body(spec).expect("body");
    let name = container_name("shop", None).expect("name");
    json!({
        "Id": "c0ffee",
        "Name": format!("/{name}"),
        "State": { "Status": state },
        "Config": { "Image": spec.image, "Labels": body["Labels"] },
        "HostConfig": body["HostConfig"],
    })
    .to_string()
}

pub(crate) fn image_json() -> String {
    json!({ "Config": { "Labels": {
        "io.odhive.managed": "true",
        "io.odhive.role": "odoo-image",
        "io.odhive.odoo-major": "19",
        "io.odhive.python": "3.12",
    } } })
    .to_string()
}

/// `/info` of a rootless engine (a socket the user named says nothing).
pub(crate) fn info_step() -> (String, String) {
    step(
        "GET /v1.41/info",
        "200 OK",
        r#"{"Containers":0,"SecurityOptions":["name=seccomp,profile=default","name=rootless"]}"#,
    )
}

pub(crate) fn volume_json() -> String {
    json!({ "Name": "odhive-odoo-shop-venv", "Labels": {
        "io.odhive.managed": "true",
        "io.odhive.role": "odoo",
        "io.odhive.project": "shop",
        "io.odhive.odoo-major": "19",
        "io.odhive.python": "3.12",
    } })
    .to_string()
}

/// A framed log body (stream 1 = stdout, 2 = stderr) with timestamps.
fn log_body(lines: &[(u8, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (stream, text) in lines {
        let payload = format!("2026-12-05T10:00:00.000000000Z {text}\n");
        out.extend_from_slice(&[*stream, 0, 0, 0]);
        out.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
        out.extend_from_slice(payload.as_bytes());
    }
    out
}

fn raw_reply(body: &[u8]) -> String {
    // The fake writes strings; the frame headers are ASCII-safe bytes here.
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.raw-stream\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        String::from_utf8(body.to_vec()).expect("ascii frames")
    )
}

/// The engine calls of one whole tool run of `cmd` that exits with `code`.
pub(crate) fn whole_run(cmd: &[String], code: i64, logs: &[(u8, &str)]) -> Vec<(String, String)> {
    let tag = image_tag(&IMAGES[0], Arch::Amd64);
    let ins = |state: &str| inspected(cmd.to_vec(), state);
    vec![
        step(INSPECT, "404 Not Found", "{}"),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(),
        ),
        step(INSPECT, "404 Not Found", "{}"),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            &volume_json(),
        ),
        step(
            "POST /v1.41/containers/create?name=odhive-odoo-shop_tool",
            "201 Created",
            r#"{"Id":"c0ffee"}"#,
        ),
        step(INSPECT, "200 OK", &ins("created")),
        step(INSPECT, "200 OK", &ins("created")),
        step("POST /v1.41/containers/c0ffee/start", "204 No Content", ""),
        step(INSPECT, "200 OK", &ins("running")),
        step(
            "POST /v1.41/containers/c0ffee/wait",
            "200 OK",
            &format!(r#"{{"StatusCode":{code}}}"#),
        ),
        (
            "GET /v1.41/containers/c0ffee/logs?stdout=1&stderr=1".to_owned(),
            raw_reply(&log_body(logs)),
        ),
        step(INSPECT, "200 OK", &ins("exited")),
        step("DELETE /v1.41/containers/c0ffee", "204 No Content", ""),
    ]
}

const FOLLOW: &str = "GET /v1.41/containers/c0ffee/logs?follow=1&stdout=1&stderr=1 ";

/// The followed log, answered once `after` later steps were answered,
/// chunked like Docker does.
pub(crate) fn follow_step(after: usize, lines: &[(u8, &str)]) -> (String, String) {
    let mut body = Vec::new();
    for (kind, text) in lines {
        let payload = format!("{text}\n");
        body.extend_from_slice(&[*kind, 0, 0, 0]);
        body.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
        body.extend_from_slice(payload.as_bytes());
    }
    let mut answer = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.multiplexed-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    if !body.is_empty() {
        answer.push_str(&format!("{:x}\r\n", body.len()));
        answer.push_str(&String::from_utf8(body).unwrap());
        answer.push_str("\r\n");
    }
    answer.push_str("0\r\n\r\n");
    crate::container::fake::held_raw(FOLLOW, after, answer)
}

/// The engine calls of one whole [`run_tool_live`] of `spec` whose followed
/// log brings `logs` and that exits with `code`.
pub(crate) fn live_run(
    spec: &OdooContainerSpec,
    code: i64,
    logs: &[(u8, &str)],
) -> Vec<(String, String)> {
    let ins = |state: &str| inspected_spec(spec, state);
    vec![
        step(INSPECT, "404 Not Found", "{}"),
        step(
            &format!("GET /v1.41/images/{}/json", spec.image),
            "200 OK",
            &image_json(),
        ),
        step(INSPECT, "404 Not Found", "{}"),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            &volume_json(),
        ),
        step(
            "POST /v1.41/containers/create?name=odhive-odoo-shop_tool",
            "201 Created",
            r#"{"Id":"c0ffee"}"#,
        ),
        step(INSPECT, "200 OK", &ins("created")),
        step(INSPECT, "200 OK", &ins("created")),
        step("POST /v1.41/containers/c0ffee/start", "204 No Content", ""),
        step(INSPECT, "200 OK", &ins("running")),
        follow_step(1, logs),
        step(
            "POST /v1.41/containers/c0ffee/wait",
            "200 OK",
            &format!(r#"{{"StatusCode":{code}}}"#),
        ),
        step(INSPECT, "200 OK", &ins("exited")),
        step("DELETE /v1.41/containers/c0ffee", "204 No Content", ""),
    ]
}

#[tokio::test]
async fn a_live_run_hands_on_the_followed_log_and_removes_the_container() {
    let spec = env().spec(&prepared(), venv_argv());
    let (_d, engine, server) = engine_with(live_run(&spec, 4, &[(1, "first"), (2, "second")]));
    let mut lines = Vec::new();
    let run = run_tool_live(&engine, &spec, Duration::from_secs(30), &mut |l| {
        lines.push(l);
    })
    .await
    .unwrap();
    assert_eq!(lines, ["first", "second"]);
    assert_eq!(run.exit_code, 4);
    assert_eq!(run.tail, ["first", "second"]);
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 13, "no log read at the end, removed");
    assert!(seen.iter().all(|s| !s.line.contains("logs?stdout")));
}

#[tokio::test]
async fn a_live_run_whose_follow_brings_nothing_reads_the_log_at_the_end() {
    let spec = env().spec(&prepared(), venv_argv());
    let mut script = live_run(&spec, 0, &[]);
    let tail = script.split_off(11);
    script.push((
        "GET /v1.41/containers/c0ffee/logs?stdout=1&stderr=1".to_owned(),
        raw_reply(&log_body(&[(2, "read at the exit")])),
    ));
    script.extend(tail);
    let (_d, engine, server) = engine_with(script);
    let mut lines = Vec::new();
    let run = run_tool_live(&engine, &spec, Duration::from_secs(30), &mut |l| {
        lines.push(l);
    })
    .await
    .unwrap();
    assert_eq!(lines, ["read at the exit"]);
    assert_eq!(run.exit_code, 0);
    assert_eq!(server.await.unwrap().len(), 14);
}

#[test]
fn commands_are_argument_lists_with_one_argument_per_requirement() {
    assert_eq!(
        venv_argv(),
        ["/usr/local/bin/python3", "-I", "-m", "venv", "/odhive/venv"]
    );
    let argv = pip_argv(&plan(&[
        "Babel==2.10.3",
        "lxml>=5; python_version >= '3.12'",
    ]))
    .unwrap();
    assert_eq!(
        &argv[..5],
        ["/odhive/venv/bin/python", "-I", "-m", "pip", "install"]
    );
    assert!(argv.contains(&"--require-virtualenv".to_owned()));
    assert!(argv.contains(&"--no-cache-dir".to_owned()));
    assert_eq!(argv[argv.len() - 2], "Babel==2.10.3");
    assert!(argv[argv.len() - 1].starts_with("lxml>=5"));
    assert!(
        argv.iter()
            .all(|a| a != "sh" && a != "-c" && a != "/bin/sh")
    );
    assert!(matches!(
        pip_argv(&InstallPlan::default()),
        Err(ContainerError::Invalid(_))
    ));
}

#[test]
fn the_wait_answer_gives_the_exit_code_or_an_error() {
    assert_eq!(parse_wait(br#"{"StatusCode":0}"#).unwrap(), 0);
    assert_eq!(
        parse_wait(br#"{"StatusCode":2,"Error":{"Message":""}}"#).unwrap(),
        2
    );
    assert!(matches!(
        parse_wait(br#"{"StatusCode":1,"Error":{"Message":"boom"}}"#),
        Err(ContainerError::BadResponse(m)) if m.contains("boom")
    ));
    assert!(parse_wait(b"{}").is_err());
    assert!(parse_wait(b"nope").is_err());
}

#[test]
fn a_failed_run_keeps_the_last_lines() {
    let run = ToolRun {
        exit_code: 1,
        tail: vec!["ERROR: No matching distribution".into()],
    };
    let e = run.check(PIP_LABEL).unwrap_err();
    assert!(matches!(
        &e,
        RequirementsError::ContainerFailed { code: 1, output, .. } if output.contains("No matching")
    ));
    assert!(e.to_string().contains("exit code 1"));
    ToolRun {
        exit_code: 0,
        tail: vec![],
    }
    .check(PIP_LABEL)
    .unwrap();
}

#[test]
fn the_tool_env_mounts_the_project_and_no_conf() {
    let e = env();
    assert_eq!(e.mounts.conf, None);
    assert_eq!(e.venv_volume(), "odhive-odoo-shop-venv");
    let s = e.spec(&prepared(), venv_argv());
    assert_eq!(s.instance, None);
    assert_eq!(s.ports, None);
    assert_eq!(s.network, None);
    let body = create_body(&s).unwrap();
    check_safe(&body).unwrap();
    assert_eq!(body["Cmd"][0], BASE_PYTHON);
    assert!(body["HostConfig"].get("PortBindings").is_none());
}

#[tokio::test]
async fn install_runs_pip_in_a_hardened_tool_container_and_removes_it() {
    let p = plan(&["Babel==2.10.3", "lxml"]);
    let argv = pip_argv(&p).unwrap();
    let (_d, engine, server) = engine_with(whole_run(
        &argv,
        0,
        &[
            (1, "Collecting Babel==2.10.3"),
            (2, "Successfully installed lxml"),
        ],
    ));
    let mut events = Vec::new();
    env()
        .install_with(&engine, &prepared(), &p, Duration::from_secs(30), |e| {
            events.push(e);
        })
        .await
        .unwrap();
    assert_eq!(
        events,
        vec![
            InstallEvent::Started {
                tool: PIP_LABEL.into(),
                python: PathBuf::from(VENV_PYTHON),
                count: 2
            },
            InstallEvent::Output {
                line: "Collecting Babel==2.10.3".into()
            },
            InstallEvent::Output {
                line: "Successfully installed lxml".into()
            },
            InstallEvent::Finished { count: 2 },
        ]
    );
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 13, "removed at the end");
    let body: Value = serde_json::from_str(&seen[4].body).unwrap();
    check_safe(&body).unwrap();
    assert_eq!(body["Cmd"], json!(argv));
    assert_eq!(body["User"], "1000:1000");
    assert_eq!(body["HostConfig"]["UsernsMode"], "keep-id");
    assert!(body["Labels"].get("io.odhive.instance").is_none());
}

#[tokio::test]
async fn a_failing_pip_is_reported_with_its_output() {
    let p = plan(&["nosuchpkg"]);
    let argv = pip_argv(&p).unwrap();
    let (_d, engine, server) = engine_with(whole_run(
        &argv,
        1,
        &[(2, "ERROR: No matching distribution found for nosuchpkg")],
    ));
    let e = env()
        .install_with(&engine, &prepared(), &p, Duration::from_secs(30), |_| {})
        .await
        .unwrap_err();
    assert!(matches!(
        e,
        RequirementsError::ContainerFailed { code: 1, ref output, .. } if output.contains("nosuchpkg")
    ));
    assert_eq!(
        server.await.unwrap().len(),
        13,
        "removed after a failure too"
    );
}

#[tokio::test]
async fn the_venv_is_created_with_the_images_python() {
    let argv = venv_argv();
    let (_d, engine, server) = engine_with(whole_run(&argv, 0, &[]));
    env()
        .ensure_venv(&engine, &prepared(), false, |_| {})
        .await
        .unwrap();
    let seen = server.await.unwrap();
    let body: Value = serde_json::from_str(&seen[4].body).unwrap();
    assert_eq!(body["Cmd"], json!(argv));
}

#[tokio::test]
async fn a_running_tool_container_means_busy_and_a_stopped_one_is_cleared() {
    let cmd = venv_argv();
    let (_d, engine, server) = engine_with(vec![step(
        INSPECT,
        "200 OK",
        &inspected(cmd.clone(), "running"),
    )]);
    let spec = env().spec(&prepared(), cmd.clone());
    let e = run_tool(&engine, &spec, Duration::from_secs(5), &mut |_| {})
        .await
        .unwrap_err();
    assert!(matches!(e, ContainerError::Invalid(m) if m.contains("still running")));
    assert_eq!(server.await.unwrap().len(), 1, "nothing removed or created");

    // A stopped one left by a crash is removed, then the run goes on.
    let mut script = vec![
        step(INSPECT, "200 OK", &inspected(cmd.clone(), "exited")),
        step(INSPECT, "200 OK", &inspected(cmd.clone(), "exited")),
        step("DELETE /v1.41/containers/c0ffee", "204 No Content", ""),
    ];
    // The first look of a whole run already happened.
    script.extend(whole_run(&cmd, 0, &[]).into_iter().skip(1));
    let (_d, engine, server) = engine_with(script);
    let run = run_tool(&engine, &spec, Duration::from_secs(5), &mut |_| {})
        .await
        .unwrap();
    assert_eq!(run.exit_code, 0);
    assert_eq!(server.await.unwrap().len(), 15);
}

#[tokio::test]
async fn a_foreign_container_of_that_name_is_never_touched() {
    let (_d, engine, server) = engine_with(vec![step(
        INSPECT,
        "200 OK",
        r#"{"Id":"x","Name":"/odhive-odoo-shop_tool","Config":{"Labels":{}}}"#,
    )]);
    let spec = env().spec(&prepared(), venv_argv());
    assert!(matches!(
        run_tool(&engine, &spec, Duration::from_secs(5), &mut |_| {}).await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn instance_specs_are_not_tool_runs() {
    let (_d, engine, server) = engine_with(vec![]);
    let mut spec = env().spec(&prepared(), venv_argv());
    spec.instance = Some("main".into());
    assert!(matches!(
        run_tool(&engine, &spec, Duration::from_secs(5), &mut |_| {}).await,
        Err(ContainerError::Invalid(_))
    ));
    assert!(server.await.unwrap().is_empty());
}

#[tokio::test]
async fn an_empty_plan_needs_no_engine() {
    // Containers are off in these settings: an empty plan never connects.
    let mut events = Vec::new();
    env()
        .install(&InstallPlan::default(), Duration::from_secs(5), |e| {
            events.push(e);
        })
        .await
        .unwrap();
    assert_eq!(events, vec![InstallEvent::Finished { count: 0 }]);
    // A non-empty plan with containers off is refused before any socket.
    assert!(matches!(
        env()
            .install(&plan(&["lxml"]), Duration::from_secs(5), |_| {})
            .await,
        Err(RequirementsError::Container(ContainerError::Disabled))
    ));
}

/// A socket the user named does not say whether the engine is rootless:
/// the engine's `/info` decides, so rootless Podman gets `keep-id` (the
/// container user is the developer, and can read the 0600 `odoo.conf`).
#[tokio::test]
async fn prepare_asks_the_engine_whether_it_is_rootless() {
    let tag = image_tag(&IMAGES[0], Arch::Amd64);
    let version = r#"{"Version":"4.9.3","ApiVersion":"1.41","Arch":"amd64","Components":[{"Name":"Podman Engine"}]}"#;
    let script = vec![
        step("GET /v1.41/version", "200 OK", version),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(),
        ),
        step("GET /v1.41/version", "200 OK", version),
        info_step(),
    ];
    let (_d, engine, server) = engine_with(script);
    assert_eq!(engine.rootless(), None);
    let p = env().prepare_with(&engine, false).await.unwrap();
    assert_eq!(p.user.user, "1000:1000");
    assert_eq!(p.user.userns_mode, Some("keep-id"));
    let seen = server.await.unwrap();
    assert!(seen.iter().any(|s| s.line.starts_with("GET /v1.41/info")));
}
