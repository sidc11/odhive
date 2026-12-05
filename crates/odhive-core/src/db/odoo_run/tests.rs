use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::*;
use crate::container::ContainerSettings;
use crate::container::EngineKind;
use crate::container::fake::{engine_with, step};
use crate::container::odoo::tool::tests::{image_json, live_run};
use crate::container::odoo::{
    Arch, IMAGES, MountPlan, check_safe, create_body, image_tag, user_plan,
};
use crate::version::OdooVersion;

pub(crate) const VERSION: &str = r#"{"Version":"5.4.0","ApiVersion":"1.41","Arch":"amd64","Components":[{"Name":"Podman Engine"}]}"#;

fn tool(socket: Option<&Path>) -> ToolEnv {
    let root = Path::new("/home/dev/odhive");
    let mut settings = ContainerSettings::default();
    if let Some(s) = socket {
        settings.enabled = true;
        settings.socket = Some(s.to_path_buf());
    }
    let mut tool = ToolEnv::new(
        settings,
        "shop",
        OdooVersion::new(19, 0, false).unwrap(),
        root.join("sources/19.0"),
        vec![root.join("shop/addons")],
        root.join("shop/data"),
    );
    tool.mounts.conf = Some(root.join("shop/odoo.container.conf"));
    tool.uid = 1000;
    tool.gid = 1000;
    tool
}

/// A container project `shop`'s command (engine at `socket`, containers
/// on when given), with a 60 s tool limit.
pub(crate) fn odoo(socket: Option<&Path>, network: Option<&str>) -> OdooCommand {
    let mut env = EnvVars::default();
    env.0.insert("ODOO_STAGE".into(), "dev".into());
    OdooCommand::in_container(
        OdooInContainer {
            tool: tool(socket),
            network: network.map(str::to_owned),
            timeout: Duration::from_secs(60),
        },
        PathBuf::from("/home/dev/odhive/shop"),
        env,
    )
    .unwrap()
}

pub(crate) fn prepared() -> Prepared {
    Prepared {
        image: image_tag(&IMAGES[0], Arch::Amd64),
        python: "3.12".into(),
        user: user_plan(EngineKind::Podman, Some(true), 1000, 1000),
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn a_container_command_uses_the_containers_paths() {
    let o = odoo(None, None);
    assert!(o.in_a_container());
    assert_eq!(o.python, PathBuf::from("/odhive/venv/bin/python"));
    assert_eq!(o.odoo_bin, PathBuf::from("/odhive/source/odoo-bin"));
    assert_eq!(o.conf, PathBuf::from("/odhive/odoo.conf"));
    assert_eq!(
        o.cwd,
        PathBuf::from("/home/dev/odhive/shop"),
        "host tools start here"
    );

    let mut no_conf = tool(None);
    no_conf.mounts.conf = None;
    let e = OdooCommand::in_container(
        OdooInContainer {
            tool: no_conf,
            network: None,
            timeout: ODOO_TOOL_TIMEOUT,
        },
        PathBuf::from("/home/dev/odhive/shop"),
        EnvVars::default(),
    )
    .unwrap_err();
    assert!(matches!(e, ContainerError::Invalid(_)));
}

#[test]
fn a_tool_step_runs_odoo_bin_as_an_argument_list_with_the_conf_and_network() {
    let o = odoo(None, Some("odhive-pg-main-net"));
    let c = o.container.as_ref().unwrap();
    let a = args(&["db", "-c", "/odhive/odoo.conf", "drop", "shop_old"]);
    let spec = o.container_spec(c, &prepared(), &a, &[("EXTRA", "1".into())], None);
    assert_eq!(
        spec.cmd,
        args(&[
            "/odhive/venv/bin/python",
            "/odhive/source/odoo-bin",
            "db",
            "-c",
            "/odhive/odoo.conf",
            "drop",
            "shop_old",
        ])
    );
    assert_eq!(spec.instance, None);
    assert_eq!(spec.ports, None);
    assert_eq!(spec.network.as_deref(), Some("odhive-pg-main-net"));
    assert_eq!(spec.env["ODOO_STAGE"], "dev");
    assert_eq!(spec.env["EXTRA"], "1");
    assert_eq!(spec.env["PYTHONUNBUFFERED"], "1");
    assert!(!spec.env.contains_key(STDIN_ENV));

    let body = create_body(&spec).unwrap();
    check_safe(&body).unwrap();
    assert_eq!(body["HostConfig"]["NetworkMode"], "odhive-pg-main-net");
    assert!(body["HostConfig"].get("PortBindings").is_none());
    let mounts = body["HostConfig"]["Mounts"].as_array().unwrap();
    let conf = mounts
        .iter()
        .find(|m| m["Target"] == "/odhive/odoo.conf")
        .expect("conf mounted");
    assert_eq!(conf["Source"], "/home/dev/odhive/shop/odoo.container.conf");
    assert_eq!(conf["ReadOnly"], true);
}

#[test]
fn stdin_goes_through_the_fixed_bootstrap_in_an_environment_variable() {
    let o = odoo(None, None);
    let c = o.container.as_ref().unwrap();
    let a = args(&[
        "shell",
        "-c",
        "/odhive/odoo.conf",
        "-d",
        "shop",
        "--no-http",
    ]);
    let spec = o.container_spec(c, &prepared(), &a, &[], Some(b"print('hi')\n"));
    assert_eq!(
        &spec.cmd[..6],
        [
            "/odhive/venv/bin/python",
            "-I",
            "-c",
            STDIN_BOOTSTRAP,
            "/odhive/venv/bin/python",
            "/odhive/source/odoo-bin",
        ]
    );
    assert_eq!(&spec.cmd[6..], a.as_slice());
    assert_eq!(spec.env[STDIN_ENV], "7072696e742827686927290a");
    assert!(
        spec.cmd
            .iter()
            .all(|a| a != "sh" && a != "/bin/sh" && a != "bash")
    );
}

/// The bootstrap really feeds the script to its command, drops the variable
/// and passes the exit code on (run by this machine's python3).
#[tokio::test]
async fn the_bootstrap_feeds_stdin_and_keeps_the_exit_code() {
    let path = std::env::var_os("PATH").expect("PATH");
    let python = crate::python::find_executable(&path, "python3").expect("python3");
    let child = "import os, sys\n\
print(sys.stdin.read().strip().upper())\n\
print('ODHIVE_STDIN_HEX' in os.environ)\n\
sys.exit(3)\n";
    let out = tokio::process::Command::new(&python)
        .args(["-I", "-c", STDIN_BOOTSTRAP])
        .arg(&python)
        .args(["-I", "-c", child])
        .env(STDIN_ENV, hex("from odoo shell\n".as_bytes()))
        .output()
        .await
        .expect("python3 runs");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "FROM ODOO SHELL\nFalse\n"
    );
}

#[test]
fn engine_exit_codes_become_exit_statuses() {
    assert!(exit_status(0).success());
    assert_eq!(exit_status(3).code(), Some(3));
    assert_eq!(exit_status(137).code(), Some(137));
    assert_eq!(exit_status(300).code(), Some(255));
    assert_eq!(exit_status(-1).code(), Some(255));
}

#[tokio::test]
async fn a_large_script_is_refused_before_the_engine_is_asked() {
    let o = odoo(Some(Path::new("/nonexistent/engine.sock")), None);
    let e = o
        .run(
            &args(&["shell"]),
            &[],
            Some(vec![b'x'; MAX_CONTAINER_INPUT + 1]),
            10,
            |_| {},
        )
        .await
        .unwrap_err();
    assert!(matches!(e, RunError::Io(e) if e.to_string().contains("larger")));
}

#[tokio::test]
async fn containers_off_fail_the_step_without_touching_an_engine() {
    let o = odoo(None, None);
    let e = o
        .run(&args(&["db", "drop", "x"]), &[], None, 10, |_| {})
        .await
        .unwrap_err();
    assert!(
        matches!(&e, RunError::Io(e) if e.to_string().contains("container")),
        "{e:?}"
    );
}

#[tokio::test]
async fn a_tool_step_runs_in_the_tool_container_and_streams_its_output() {
    let tag = image_tag(&IMAGES[0], Arch::Amd64);
    let a = args(&["neutralize", "-c", "/odhive/odoo.conf", "-d", "shop"]);
    // The spec the run creates: same as `container_spec` on the engine's image.
    let probe = odoo(None, None);
    let spec = probe.container_spec(
        probe.container.as_ref().unwrap(),
        &prepared(),
        &a,
        &[],
        None,
    );
    let mut script = vec![
        step("GET /v1.41/_ping", "200 OK", "OK"),
        step("GET /v1.41/version", "200 OK", VERSION),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(),
        ),
        step("GET /v1.41/version", "200 OK", VERSION),
        crate::container::odoo::tool::tests::info_step(),
    ];
    script.extend(live_run(
        &spec,
        1,
        &[
            (2, "INFO shop odoo.modules.loading: loading"),
            (2, "ERROR boom"),
        ],
    ));
    let (dir, _engine, server) = engine_with(script);
    let o = odoo(Some(&dir.path().join("engine.sock")), None);
    let mut lines = Vec::new();
    let done = o
        .run(&a, &[], None, 1, |l| lines.push(l))
        .await
        .expect("ran");
    assert_eq!(
        lines,
        ["INFO shop odoo.modules.loading: loading", "ERROR boom"]
    );
    assert_eq!(done.status.code(), Some(1));
    assert_eq!(done.tail, "ERROR boom", "last `tail_lines` kept");
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 18, "container removed at the end");
    let create = seen
        .iter()
        .find(|s| s.line.starts_with("POST /v1.41/containers/create"))
        .expect("created");
    let body: Value = serde_json::from_str(&create.body).unwrap();
    check_safe(&body).unwrap();
    assert_eq!(body["Cmd"], serde_json::json!(spec.cmd));
    assert!(
        body["Env"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e == "PYTHONUNBUFFERED=1")
    );
}

#[test]
fn the_tool_mounts_match_the_instances() {
    let t = tool(None);
    let plan: &MountPlan = &t.mounts;
    assert_eq!(
        plan.path_map()
            .to_container(Path::new("/home/dev/odhive/shop/odoo.container.conf")),
        Some(PathBuf::from(CONF_TARGET))
    );
}

#[test]
fn a_caller_with_a_longer_limit_gets_a_tool_container_that_outlasts_it() {
    let o = odoo(None, None);
    let limit = |o: &OdooCommand| o.container.as_ref().unwrap().timeout;
    assert_eq!(limit(&o), Duration::from_secs(60));
    // A day-long test run: the container's limit is raised past it.
    let day = Duration::from_secs(86_400);
    let longer = o.outlasting(day);
    assert!(matches!(longer, Cow::Owned(_)));
    assert_eq!(limit(&longer), day + OUTLAST_GRACE);
    assert_eq!(
        OdooCommand {
            container: None,
            ..longer.clone().into_owned()
        },
        OdooCommand {
            container: None,
            ..o.clone()
        },
        "nothing else changes"
    );
    // Already long enough (limit plus grace within it): kept as it is,
    // never shortened.
    let short = o.outlasting(Duration::from_secs(60) - OUTLAST_GRACE);
    assert!(matches!(short, Cow::Borrowed(_)));
    assert_eq!(limit(&short), Duration::from_secs(60));
    // A native command has no limit of its own.
    let native = OdooCommand {
        container: None,
        ..o.clone()
    };
    assert!(matches!(native.outlasting(day), Cow::Borrowed(_)));
}
