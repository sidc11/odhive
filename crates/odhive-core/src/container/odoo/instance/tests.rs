use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::conf::{self, ConfContext, OdooOptions};
use crate::container::EngineKind;
use crate::container::fake::{engine_with, step};
use crate::container::odoo::{
    Arch, IMAGES, MountPlan, OdooContainerSpec, check_safe, container_name, create_body, image_tag,
    user_plan,
};

const ROOT: &str = "/home/dev/odhive";
pub(crate) const INSPECT: &str = "GET /v1.41/containers/odhive-odoo-shop-main/json";

fn root() -> &'static Path {
    Path::new(ROOT)
}

fn mounts() -> MountPlan {
    MountPlan {
        source: root().join("sources/19.0"),
        addons: vec![root().join("ent/19.0"), root().join("shop/addons")],
        data: root().join("shop/data"),
        conf: Some(root().join("shop/odoo.conf")),
    }
}

fn native_ctx() -> ConfContext {
    ConfContext {
        addons_paths: vec![
            root().join("sources/19.0/addons"),
            root().join("ent/19.0"),
            root().join("shop/addons"),
        ],
        data_dir: root().join("shop/data"),
        mail_port: Some(2526),
        mail_host: None,
    }
}

fn opts(pairs: &[(&str, &str)]) -> OdooOptions {
    OdooOptions(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    )
}

fn conf_for(options: &OdooOptions, pg: &PgReach) -> Result<ContainerConf, ContainerError> {
    container_conf(
        &native_ctx(),
        options,
        &root().join("shop"),
        &mounts(),
        pg,
        false,
    )
}

#[test]
fn generated_paths_become_container_paths_and_mail_goes_to_the_host() {
    let c = conf_for(&OdooOptions::default(), &PgReach::Host).unwrap();
    assert_eq!(
        c.ctx.addons_paths,
        [
            PathBuf::from("/odhive/source/addons"),
            PathBuf::from("/odhive/addons/0"),
            PathBuf::from("/odhive/addons/1"),
        ]
    );
    assert_eq!(c.ctx.data_dir, PathBuf::from("/odhive/data"));
    assert_eq!(c.ctx.mail_port, Some(2526));
    let text = conf::render(&c.ctx, &c.options, &BTreeMap::new(), None, false).unwrap();
    assert!(
        text.contains("addons_path = /odhive/source/addons,/odhive/addons/0,/odhive/addons/1"),
        "{text}"
    );
    assert!(text.contains("data_dir = /odhive/data"));
    assert!(text.contains("smtp_server = host.containers.internal"));
    assert!(text.contains("smtp_port = 2526"));
    assert!(!text.contains(ROOT), "no host path left: {text}");
}

#[test]
fn on_a_rootless_engine_mail_goes_to_the_relay_in_the_container() {
    let c = container_conf(
        &native_ctx(),
        &OdooOptions::default(),
        &root().join("shop"),
        &mounts(),
        &PgReach::Host,
        true,
    )
    .unwrap();
    assert_eq!(c.ctx.mail_port, Some(crate::mail::gateway::RELAY_PORT));
    let text = conf::render(&c.ctx, &c.options, &BTreeMap::new(), None, false).unwrap();
    assert!(text.contains("smtp_server = 127.0.0.1"), "{text}");
    assert!(text.contains("smtp_port = 8025"), "{text}");
    assert!(
        !text.contains("smtp_server = host.containers.internal"),
        "{text}"
    );
}

#[test]
fn with_the_catcher_off_the_relay_changes_nothing() {
    let mut ctx = native_ctx();
    ctx.mail_port = None;
    let opts = opts(&[("smtp_server", "smtp.example.com")]);
    let c = container_conf(
        &ctx,
        &opts,
        &root().join("shop"),
        &mounts(),
        &PgReach::Host,
        true,
    )
    .unwrap();
    assert_eq!(c.ctx.mail_port, None);
    let text = conf::render(&c.ctx, &c.options, &BTreeMap::new(), None, false).unwrap();
    assert!(!text.contains("8025"), "{text}");
}

#[test]
fn an_addons_folder_outside_the_mounts_is_refused() {
    let mut ctx = native_ctx();
    ctx.addons_paths.push(PathBuf::from("/srv/other/addons"));
    let e = container_conf(
        &ctx,
        &OdooOptions::default(),
        &root().join("shop"),
        &mounts(),
        &PgReach::Host,
        false,
    )
    .unwrap_err();
    assert!(matches!(e, ContainerError::Invalid(m) if m.contains("/srv/other/addons")));
}

#[test]
fn odoo_listens_inside_the_container_on_every_interface() {
    for options in [
        OdooOptions::default(),
        opts(&[("http_interface", "127.0.0.1")]),
    ] {
        let c = conf_for(&options, &PgReach::Host).unwrap();
        assert_eq!(c.options.0["http_interface"], LISTEN_ALL);
    }
}

#[test]
fn postgresql_on_this_machine_is_reached_through_the_host_alias() {
    for host in [
        None,
        Some(""),
        Some("localhost"),
        Some("127.0.0.1"),
        Some("::1"),
        Some("False"),
        Some("/var/run/postgresql"),
    ] {
        let options = match host {
            Some(h) => opts(&[("db_host", h), ("db_port", "5433")]),
            None => OdooOptions::default(),
        };
        let c = conf_for(&options, &PgReach::Host).unwrap();
        assert_eq!(c.options.0["db_host"], HOST_ALIAS, "{host:?}");
        if host.is_some() {
            assert_eq!(c.options.0["db_port"], "5433");
        }
    }
    let c = conf_for(&opts(&[("db_host", "db.example.com")]), &PgReach::Host).unwrap();
    assert_eq!(c.options.0["db_host"], "db.example.com");
}

#[test]
fn an_odhive_postgresql_is_reached_by_name_on_the_shared_network() {
    let options = opts(&[
        ("db_host", "127.0.0.1"),
        ("db_port", "54321"),
        ("db_user", "odoo"),
    ]);
    let c = conf_for(
        &options,
        &PgReach::Container {
            host: "odhive-pg-main".into(),
            port: 5432,
        },
    )
    .unwrap();
    assert_eq!(c.options.0["db_host"], "odhive-pg-main");
    assert_eq!(c.options.0["db_port"], "5432");
    assert_eq!(c.options.0["db_user"], "odoo");
}

#[test]
fn file_options_are_mapped_or_refused() {
    let options = opts(&[
        (
            "geoip_city_db",
            "/home/dev/odhive/shop/data/GeoLite2-City.mmdb",
        ),
        ("screenshots", "data/shots"),
        ("pidfile", "None"),
        (
            "upgrade_path",
            "/home/dev/odhive/shop/addons/up, /home/dev/odhive/ent/19.0/up",
        ),
    ]);
    let c = conf_for(&options, &PgReach::Host).unwrap();
    assert_eq!(
        c.options.0["geoip_city_db"],
        "/odhive/data/GeoLite2-City.mmdb"
    );
    assert_eq!(c.options.0["screenshots"], "/odhive/data/shots");
    assert_eq!(c.options.0["pidfile"], "None");
    assert_eq!(
        c.options.0["upgrade_path"],
        "/odhive/addons/1/up,/odhive/addons/0/up"
    );
    for (k, v) in [
        ("geoip_country_db", "/usr/share/GeoIP/GeoLite2-Country.mmdb"),
        ("upgrade_path", "/home/dev/odhive/shop/addons/up,/opt/up"),
        ("screencasts", "../elsewhere"),
    ] {
        let e = conf_for(&opts(&[(k, v)]), &PgReach::Host).unwrap_err();
        assert!(
            matches!(&e, ContainerError::Invalid(m) if m.contains(k)),
            "{k}: {e}"
        );
    }
}

pub(crate) fn launch() -> LaunchSpec {
    let mut s = LaunchSpec::new(
        root().join("shop/.venv/bin/python"),
        root().join("sources/19.0/odoo-bin"),
        root().join("shop"),
    );
    s.conf = Some(root().join("shop/odoo.conf"));
    s.db = Some("shop_main".into());
    s.workers = 2;
    s.sql_log = true;
    s.extra_args = vec!["--dev=xml".into()];
    s
}

#[test]
fn the_command_is_the_native_one_with_container_paths_and_ports() {
    let argv = instance_argv(&launch(), &[OsString::from("-u"), OsString::from("sale")]).unwrap();
    assert_eq!(
        argv,
        [
            "/odhive/venv/bin/python",
            "/odhive/source/odoo-bin",
            "-c",
            "/odhive/odoo.conf",
            "--http-port",
            "8069",
            "--gevent-port",
            "8072",
            "-d",
            "shop_main",
            "--workers",
            "2",
            "--log-handler=odoo.sql_db:DEBUG",
            "--dev=xml",
            "-u",
            "sale",
        ]
    );
    assert!(!argv.iter().any(|a| a.contains(ROOT)));
}

#[test]
fn the_command_refuses_managed_options_and_non_utf8() {
    let mut s = launch();
    s.extra_args = vec!["--http-port=9000".into()];
    assert!(matches!(
        instance_argv(&s, &[]),
        Err(ContainerError::Invalid(_))
    ));
    let bad = OsString::from_vec(vec![b'-', b'u', 0xff]);
    assert!(matches!(
        instance_argv(&launch(), &[bad]),
        Err(ContainerError::Invalid(m)) if m.contains("UTF-8")
    ));
}

pub(crate) fn spec() -> OdooContainerSpec {
    OdooContainerSpec {
        project: "shop".into(),
        instance: Some("main".into()),
        image: image_tag(&IMAGES[0], Arch::Amd64),
        odoo_major: 19,
        user: user_plan(EngineKind::Podman, Some(true), 1000, 1000),
        mounts: mounts(),
        ports: Some((8100, 8101)),
        network: None,
        cmd: instance_argv(&launch(), &[]).unwrap(),
        env: BTreeMap::from([("ODOO_STAGE".to_owned(), "dev".to_owned())]),
    }
}

#[test]
fn the_project_env_goes_in_but_odhive_s_own_names_stay() {
    let body = create_body(&spec()).unwrap();
    check_safe(&body).unwrap();
    let env: Vec<&str> = body["Env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(env.contains(&"ODOO_STAGE=dev"));
    assert!(env.contains(&"HOME=/tmp"));
    for key in ["PATH", "HOME", "VIRTUAL_ENV", "PYTHONPATH"] {
        let mut s = spec();
        s.env.insert(key.into(), "/evil".into());
        assert!(
            matches!(create_body(&s), Err(ContainerError::Invalid(m)) if m.contains(key)),
            "{key}"
        );
    }
    let mut s = spec();
    s.env.insert("BAD=KEY".into(), "x".into());
    assert!(create_body(&s).is_err());
}

#[test]
fn exit_codes_of_the_init_split_into_code_or_signal() {
    assert_eq!(split_exit_code(0), (Some(0), None));
    assert_eq!(split_exit_code(1), (Some(1), None));
    assert_eq!(split_exit_code(137), (None, Some(9)));
    assert_eq!(split_exit_code(143), (None, Some(15)));
    assert_eq!(split_exit_code(255), (Some(255), None));
    assert_eq!(split_exit_code(i64::MAX), (None, None));
}

pub(crate) fn inspected(state: &str) -> String {
    let s = spec();
    let body = create_body(&s).unwrap();
    let name = container_name("shop", Some("main")).unwrap();
    json!({
        "Id": "c0ffee",
        "Name": format!("/{name}"),
        "State": { "Status": state },
        "Config": { "Image": s.image, "Labels": body["Labels"] },
        "HostConfig": body["HostConfig"],
        "NetworkSettings": { "Ports": {
            "8069/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "8100" }],
            "8072/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "8101" }],
        } },
    })
    .to_string()
}

pub(crate) fn create_steps() -> Vec<(String, String)> {
    let tag = image_tag(&IMAGES[0], Arch::Amd64);
    let image: Value = json!({ "Config": { "Labels": {
        "io.odhive.managed": "true",
        "io.odhive.role": "odoo-image",
        "io.odhive.odoo-major": "19",
        "io.odhive.python": "3.12",
    } } });
    let volume = json!({ "Name": "odhive-odoo-shop-venv", "Labels": {
        "io.odhive.managed": "true",
        "io.odhive.role": "odoo",
        "io.odhive.project": "shop",
        "io.odhive.odoo-major": "19",
        "io.odhive.python": "3.12",
    } });
    vec![
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image.to_string(),
        ),
        step(INSPECT, "404 Not Found", "{}"),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            &volume.to_string(),
        ),
        step(
            "POST /v1.41/containers/create?name=odhive-odoo-shop-main",
            "201 Created",
            r#"{"Id":"c0ffee"}"#,
        ),
        step(INSPECT, "200 OK", &inspected("created")),
    ]
}

#[tokio::test]
async fn an_instance_starts_in_a_hardened_container_with_loopback_ports() {
    let mut script = vec![step(INSPECT, "404 Not Found", "{}")];
    script.extend(create_steps());
    script.extend([
        step(INSPECT, "200 OK", &inspected("created")),
        step("POST /v1.41/containers/c0ffee/start", "204 No Content", ""),
        step(INSPECT, "200 OK", &inspected("running")),
    ]);
    let (_d, engine, server) = engine_with(script);
    let c = start_instance(&engine, &spec()).await.unwrap();
    assert!(c.is_running());
    assert_eq!((c.http_port, c.gevent_port), (Some(8100), Some(8101)));
    assert!(c.loopback_only);
    let seen = server.await.unwrap();
    let created: Value = serde_json::from_str(&seen[4].body).unwrap();
    check_safe(&created).unwrap();
    assert_eq!(created["Cmd"], json!(spec().cmd));
    assert_eq!(created["Labels"]["io.odhive.instance"], "main");
    assert_eq!(
        created["HostConfig"]["PortBindings"]["8069/tcp"][0]["HostIp"],
        "127.0.0.1"
    );
    let conf_mount = created["HostConfig"]["Mounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["Target"] == "/odhive/odoo.conf")
        .expect("odoo.conf mounted");
    assert_eq!(conf_mount["ReadOnly"], true);
}

#[tokio::test]
async fn a_running_instance_container_is_refused_and_a_stopped_one_replaced() {
    let (_d, engine, server) = engine_with(vec![step(INSPECT, "200 OK", &inspected("running"))]);
    let e = start_instance(&engine, &spec()).await.unwrap_err();
    assert!(matches!(e, ContainerError::Invalid(m) if m.contains("already running")));
    assert_eq!(server.await.unwrap().len(), 1, "nothing created");

    let mut script = vec![
        step(INSPECT, "200 OK", &inspected("exited")),
        // remove: get, then delete (not running, no stop)
        step(INSPECT, "200 OK", &inspected("exited")),
        step("DELETE /v1.41/containers/c0ffee", "204 No Content", ""),
    ];
    script.extend(create_steps());
    script.extend([
        step(INSPECT, "200 OK", &inspected("created")),
        step("POST /v1.41/containers/c0ffee/start", "204 No Content", ""),
        step(INSPECT, "200 OK", &inspected("running")),
    ]);
    let (_d, engine, server) = engine_with(script);
    start_instance(&engine, &spec()).await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn a_spec_without_instance_ports_or_conf_is_no_instance() {
    let (_d, engine, server) = engine_with(vec![]);
    for broken in [
        |s: &mut OdooContainerSpec| s.instance = None,
        |s: &mut OdooContainerSpec| s.ports = None,
        |s: &mut OdooContainerSpec| s.mounts.conf = None,
    ] {
        let mut s = spec();
        broken(&mut s);
        assert!(matches!(
            start_instance(&engine, &s).await,
            Err(ContainerError::Invalid(_))
        ));
    }
    assert!(server.await.unwrap().is_empty());
}

#[tokio::test]
async fn a_container_that_will_not_start_is_removed_again() {
    let mut script = vec![step(INSPECT, "404 Not Found", "{}")];
    script.extend(create_steps());
    script.extend([
        step(INSPECT, "200 OK", &inspected("created")),
        step(
            "POST /v1.41/containers/c0ffee/start",
            "500 Internal Server Error",
            r#"{"message":"port is already allocated"}"#,
        ),
        step(INSPECT, "200 OK", &inspected("created")),
        step("DELETE /v1.41/containers/c0ffee", "204 No Content", ""),
    ]);
    let (_d, engine, server) = engine_with(script);
    let e = start_instance(&engine, &spec()).await.unwrap_err();
    assert!(e.to_string().contains("already allocated"), "{e}");
    let seen = server.await.unwrap();
    assert!(seen.last().unwrap().line.starts_with("DELETE"));
}

pub(crate) fn log_reply(lines: &[&str]) -> String {
    let mut body = Vec::new();
    for text in lines {
        let payload = format!("2026-12-05T10:00:00.000000000Z {text}\n");
        body.extend_from_slice(&[2, 0, 0, 0]);
        body.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
        body.extend_from_slice(payload.as_bytes());
    }
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.raw-stream\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        String::from_utf8(body).unwrap()
    )
}

#[tokio::test]
async fn stop_wait_and_finish_go_through_the_engine() {
    let (_d, engine, server) = engine_with(vec![
        step(INSPECT, "200 OK", &inspected("running")),
        step(
            "POST /v1.41/containers/c0ffee/stop?t=15",
            "204 No Content",
            "",
        ),
        step(INSPECT, "200 OK", &inspected("exited")),
        step(
            "POST /v1.41/containers/c0ffee/wait",
            "200 OK",
            r#"{"StatusCode":0}"#,
        ),
        step(INSPECT, "200 OK", &inspected("exited")),
        (
            "GET /v1.41/containers/c0ffee/logs?stdout=1&stderr=1&timestamps=1&tail=20".into(),
            log_reply(&["odoo: Initiating shutdown", "odoo: Hit CTRL-C again"]),
        ),
        step(INSPECT, "200 OK", &inspected("exited")),
        step("DELETE /v1.41/containers/c0ffee", "204 No Content", ""),
    ]);
    let c = stop_instance(&engine, "shop", "main", Duration::from_secs(15))
        .await
        .unwrap();
    assert!(!c.is_running());
    assert_eq!(wait_instance(&engine, &c).await.unwrap(), 0);
    let tail = finish_instance(&engine, "shop", "main").await.unwrap();
    assert_eq!(
        tail,
        ["odoo: Initiating shutdown", "odoo: Hit CTRL-C again"]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn another_project_s_container_is_never_stopped_or_removed() {
    let other = inspected("running").replace(
        r#""io.odhive.project":"shop""#,
        r#""io.odhive.project":"shop-main""#,
    );
    let (_d, engine, server) = engine_with(vec![
        step(INSPECT, "200 OK", &other),
        step(INSPECT, "200 OK", &other),
    ]);
    assert!(matches!(
        stop_instance(&engine, "shop", "main", Duration::from_secs(5)).await,
        Err(ContainerError::NotOurs(_))
    ));
    assert!(matches!(
        finish_instance(&engine, "shop", "main").await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.unwrap().len(), 2);
}
