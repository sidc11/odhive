use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::container::fake::{engine_with, step};
use crate::container::postgres::labels as pg_labels;
use crate::testpg::TempPg;

const PG_INSPECT: &str = "GET /v1.41/containers/odhive-pg-shop/json";
const NET_INSPECT: &str = "GET /v1.41/networks/odhive-pg-shop-net";
const NET_CREATE: &str = "POST /v1.41/networks/create";
const BY_ID: &str = "GET /v1.41/containers/c0ffee/json";
const CONNECT: &str = "POST /v1.41/networks/odhive-pg-shop-net/connect";

fn pg_inspect(networks: &[&str]) -> String {
    let nets: serde_json::Map<String, Value> = networks
        .iter()
        .map(|n| ((*n).to_owned(), json!({})))
        .collect();
    json!({
        "Id": "c0ffee",
        "State": { "Status": "running" },
        "Config": { "Labels": pg_labels("shop", 17) },
        "HostConfig": { "PortBindings": {
            "5432/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "15432" }]
        } },
        "NetworkSettings": { "Networks": nets }
    })
    .to_string()
}

fn net_inspect(labels: &Value) -> String {
    json!({ "Name": "odhive-pg-shop-net", "Id": "n1", "Labels": labels }).to_string()
}

fn ours() -> Value {
    json!(pg_network_labels("shop"))
}

fn container_plan() -> PgPlan {
    PgPlan {
        network: Some("odhive-pg-shop-net".into()),
        reach: PgReach::Container {
            host: "odhive-pg-shop".into(),
            port: 5432,
        },
    }
}

#[test]
fn network_names_and_labels() {
    assert_eq!(pg_network_name("shop"), "odhive-pg-shop-net");
    let body = network_create_body("shop");
    assert_eq!(body["Name"], "odhive-pg-shop-net");
    assert_eq!(body["Driver"], "bridge");
    assert_eq!(body["Internal"], false);
    assert_eq!(body["Labels"]["io.odhive.managed"], "true");
    assert_eq!(body["Labels"]["io.odhive.role"], "network");
    assert_eq!(body["Labels"]["io.odhive.name"], "shop");
}

#[test]
fn only_this_postgres_network_is_accepted() {
    parse_network("shop", net_inspect(&ours()).as_bytes()).expect("ours");
    for labels in [
        json!(null),
        json!({}),
        json!({ "io.odhive.managed": "true", "io.odhive.role": "network" }),
        json!(pg_network_labels("other")),
        json!({ "io.odhive.managed": "true", "io.odhive.role": "postgres", "io.odhive.name": "shop" }),
        json!({ "io.odhive.managed": "false", "io.odhive.role": "network", "io.odhive.name": "shop" }),
    ] {
        assert!(
            matches!(
                parse_network("shop", net_inspect(&labels).as_bytes()),
                Err(ContainerError::NotOurs(n)) if n == "odhive-pg-shop-net"
            ),
            "{labels}"
        );
    }
    assert!(matches!(
        parse_network("shop", b"not json"),
        Err(ContainerError::BadResponse(_))
    ));
}

#[test]
fn connected_networks_are_read_from_inspect() {
    let nets =
        connected_networks(pg_inspect(&["bridge", "odhive-pg-shop-net"]).as_bytes()).expect("nets");
    assert_eq!(nets, ["bridge", "odhive-pg-shop-net"]);
    assert!(connected_networks(b"{}").expect("none").is_empty());
    assert!(
        connected_networks(br#"{"NetworkSettings":{"Networks":null}}"#)
            .expect("null")
            .is_empty()
    );
}

#[tokio::test]
async fn missing_network_is_created_and_postgres_connected() {
    let (_d, engine, server) = engine_with(vec![
        step(PG_INSPECT, "200 OK", &pg_inspect(&["bridge"])),
        step(
            NET_INSPECT,
            "404 Not Found",
            r#"{"message":"network not found"}"#,
        ),
        step(NET_CREATE, "201 Created", r#"{"Id":"n1"}"#),
        step(BY_ID, "200 OK", &pg_inspect(&["bridge"])),
        step(CONNECT, "200 OK", ""),
    ]);
    let plan = ensure_pg_network(&engine, "shop").await.expect("plan");
    assert_eq!(plan, container_plan());
    let seen = server.await.expect("server");
    let create: Value = serde_json::from_str(&seen[2].body).expect("create body");
    assert_eq!(create, network_create_body("shop"));
    let connect: Value = serde_json::from_str(&seen[4].body).expect("connect body");
    assert_eq!(connect, json!({ "Container": "c0ffee" }));
}

#[tokio::test]
async fn existing_network_and_connection_are_reused() {
    let (_d, engine, server) = engine_with(vec![
        step(PG_INSPECT, "200 OK", &pg_inspect(&["odhive-pg-shop-net"])),
        step(NET_INSPECT, "200 OK", &net_inspect(&ours())),
        step(BY_ID, "200 OK", &pg_inspect(&["odhive-pg-shop-net"])),
    ]);
    let plan = ensure_pg_network(&engine, "shop").await.expect("plan");
    assert_eq!(plan, container_plan());
    // Nothing created, nothing connected.
    assert_eq!(server.await.expect("server").len(), 3);
}

#[tokio::test]
async fn existing_network_gets_a_stopped_postgres_connected() {
    let (_d, engine, server) = engine_with(vec![
        step(PG_INSPECT, "200 OK", &pg_inspect(&[])),
        step(NET_INSPECT, "200 OK", &net_inspect(&ours())),
        step(BY_ID, "200 OK", &pg_inspect(&[])),
        step(CONNECT, "200 OK", ""),
    ]);
    ensure_pg_network(&engine, "shop").await.expect("plan");
    assert_eq!(server.await.expect("server").len(), 4);
}

#[tokio::test]
async fn a_foreign_network_of_that_name_is_never_used() {
    let (_d, engine, server) = engine_with(vec![
        step(PG_INSPECT, "200 OK", &pg_inspect(&[])),
        step(
            NET_INSPECT,
            "200 OK",
            &net_inspect(&json!({ "com.example": "x" })),
        ),
    ]);
    let err = ensure_pg_network(&engine, "shop")
        .await
        .expect_err("foreign");
    assert!(matches!(err, ContainerError::NotOurs(n) if n == "odhive-pg-shop-net"));
    // No connect, no create.
    assert_eq!(server.await.expect("server").len(), 2);
}

#[tokio::test]
async fn a_name_taken_while_creating_is_refused() {
    let (_d, engine, _server) = engine_with(vec![
        step(PG_INSPECT, "200 OK", &pg_inspect(&[])),
        step(NET_INSPECT, "404 Not Found", r#"{"message":"no"}"#),
        step(
            NET_CREATE,
            "409 Conflict",
            r#"{"message":"network with name odhive-pg-shop-net already exists"}"#,
        ),
    ]);
    let err = ensure_pg_network(&engine, "shop").await.expect_err("taken");
    assert!(err.to_string().contains("not managed by OdHive"), "{err}");
}

#[tokio::test]
async fn a_postgres_that_is_not_ours_gets_no_network() {
    let foreign = json!({
        "Id": "c0ffee",
        "State": { "Status": "running" },
        "Config": { "Labels": { "com.example": "x" } },
    })
    .to_string();
    let (_d, engine, server) = engine_with(vec![step(PG_INSPECT, "200 OK", &foreign)]);
    let err = ensure_pg_network(&engine, "shop")
        .await
        .expect_err("foreign");
    assert!(matches!(err, ContainerError::NotOurs(_)), "{err}");
    assert_eq!(server.await.expect("server").len(), 1);
}

#[tokio::test]
async fn bad_postgres_names_are_refused_before_any_call() {
    let (_d, engine, server) = engine_with(vec![]);
    for bad in ["", "../x", "a b", "x/y"] {
        assert!(ensure_pg_network(&engine, bad).await.is_err(), "{bad}");
    }
    assert!(server.await.expect("server").is_empty());
}

#[tokio::test]
async fn host_postgres_plan_never_calls_the_engine() {
    let (_d, engine, server) = engine_with(vec![]);
    assert_eq!(pg_plan(&engine, None).await.expect("host"), PgPlan::host());
    assert!(server.await.expect("server").is_empty());
}

#[tokio::test]
async fn container_plan_goes_through_the_network() {
    let (_d, engine, _server) = engine_with(vec![
        step(PG_INSPECT, "200 OK", &pg_inspect(&["odhive-pg-shop-net"])),
        step(NET_INSPECT, "200 OK", &net_inspect(&ours())),
        step(BY_ID, "200 OK", &pg_inspect(&["odhive-pg-shop-net"])),
    ]);
    assert_eq!(
        pg_plan(&engine, Some("shop")).await.expect("plan"),
        container_plan()
    );
}

#[tokio::test]
async fn network_removal_checks_labels_and_accepts_missing() {
    let (_d, engine, server) = engine_with(vec![
        step(NET_INSPECT, "200 OK", &net_inspect(&ours())),
        step(
            "DELETE /v1.41/networks/odhive-pg-shop-net",
            "204 No Content",
            "",
        ),
        step(NET_INSPECT, "404 Not Found", r#"{"message":"no"}"#),
        step(NET_INSPECT, "200 OK", &net_inspect(&json!({}))),
    ]);
    remove_pg_network(&engine, "shop").await.expect("removed");
    remove_pg_network(&engine, "shop").await.expect("missing");
    assert!(matches!(
        remove_pg_network(&engine, "shop").await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.expect("server").len(), 4);
}

#[test]
fn listen_addresses_are_judged() {
    for all in ["*", "0.0.0.0", "::", "localhost, *", " 0.0.0.0 , ::1"] {
        assert_eq!(judge_listen_addresses(all), HostListen::All, "{all}");
    }
    for lo in [
        "",
        "localhost",
        "LOCALHOST",
        "127.0.0.1",
        "::1",
        "localhost,::1, 127.0.0.2",
    ] {
        assert!(
            matches!(judge_listen_addresses(lo), HostListen::LoopbackOnly(_)),
            "{lo:?}"
        );
    }
    assert_eq!(
        judge_listen_addresses("localhost,192.168.1.5"),
        HostListen::Some("localhost,192.168.1.5".into())
    );
    assert!(matches!(
        judge_listen_addresses("db.lan"),
        HostListen::Some(_)
    ));
}

#[test]
fn loopback_only_is_refused_with_what_to_do() {
    let err = HostListen::LoopbackOnly("localhost".into())
        .require()
        .expect_err("refused");
    let msg = err.to_string();
    assert!(msg.contains("listens on localhost only"), "{msg}");
    assert!(msg.contains("can't reach it"), "{msg}");
    assert!(msg.contains("OdHive PostgreSQL container"), "{msg}");
    assert!(msg.contains("pg_hba.conf"), "{msg}");
    assert_no_open_advice(&msg);
    let socket = HostListen::LoopbackOnly(String::new())
        .require()
        .expect_err("socket");
    assert!(socket.to_string().contains("Unix socket only"), "{socket}");
    for fine in [
        HostListen::Remote,
        HostListen::All,
        HostListen::Some("10.0.0.2".into()),
        HostListen::Unknown("x".into()),
    ] {
        fine.require().expect("not refused");
    }
    assert!(HostListen::All.note().is_none());
    assert!(HostListen::Remote.note().is_none());
    let some = HostListen::Some("10.0.0.2".into()).note().expect("note");
    assert_no_open_advice(&some);
    assert!(HostListen::Unknown("x".into()).note().is_some());
}

#[test]
fn local_db_hosts() {
    for local in [
        None,
        Some(""),
        Some(" "),
        Some("False"),
        Some("None"),
        Some("localhost"),
        Some("127.0.0.1"),
        Some("127.0.1.1"),
        Some("::1"),
        Some("/run/postgresql"),
    ] {
        assert!(is_local_db_host(local), "{local:?}");
    }
    for remote in [
        Some("db.lan"),
        Some("10.0.0.5"),
        Some("host.containers.internal"),
    ] {
        assert!(!is_local_db_host(remote), "{remote:?}");
    }
}

#[tokio::test]
async fn a_remote_server_is_never_connected_to() {
    // Nothing listens behind this target; a connection attempt would say
    // Unknown, not Remote.
    let target = PgTarget {
        host: Some("db.lan".into()),
        ..PgTarget::nowhere()
    };
    assert_eq!(
        check_host_postgres(&target, Some("db.lan"), Duration::from_millis(50)).await,
        HostListen::Remote
    );
}

#[tokio::test]
async fn an_unreachable_local_server_is_unknown() {
    let dir = tempfile::tempdir().expect("tmp");
    let target = PgTarget {
        socket_dirs: vec![dir.path().to_path_buf()],
        port: 5432,
        passfile: Some(dir.path().join("no-pgpass")),
        ..PgTarget::nowhere()
    };
    assert!(matches!(
        check_host_postgres(&target, None, Duration::from_millis(200)).await,
        HostListen::Unknown(_)
    ));
}

#[tokio::test]
async fn a_socket_only_server_is_loopback_only() {
    // The throwaway server listens on its Unix socket only
    // (`listen_addresses` empty).
    let Some(pg) = TempPg::start() else { return };
    let listen = check_host_postgres(&pg.target(None), None, Duration::from_secs(5)).await;
    assert_eq!(listen, HostListen::LoopbackOnly(String::new()));
    assert!(listen.require().is_err());
}

/// The advice listens on the engine's gateway only, lets only its network in
/// and never tells to listen everywhere or to let a private range in whole.
fn assert_no_open_advice(msg: &str) {
    assert!(msg.contains("gateway address"), "{msg}");
    assert!(
        msg.contains("listen_addresses = 'localhost,172.17.0.1'"),
        "{msg}"
    );
    assert!(msg.contains("scram-sha-256"), "{msg}");
    assert!(msg.contains("Don't use listen_addresses = '*'"), "{msg}");
    assert!(!msg.contains("set listen_addresses = '*'"), "{msg}");
    for wide in ["10.0.0.0/8", "172.16.0.0/12", "0.0.0.0/0"] {
        assert!(!msg.contains(wide), "{msg}");
    }
}

#[test]
fn ipam_of_docker_and_podman_networks_is_read() {
    // Docker's default bridge.
    let docker = br#"{"Name":"bridge","IPAM":{"Driver":"default","Config":[{"Subnet":"172.17.0.0/16","Gateway":"172.17.0.1"}]}}"#;
    let nets = parse_ipam(docker).unwrap();
    assert_eq!(
        nets,
        vec![EngineNet {
            gateway: "172.17.0.1".parse().unwrap(),
            subnet: Subnet::parse("172.17.0.0/16").unwrap(),
        }]
    );
    // Podman's compatible API: dual stack; IPv6 and incomplete entries
    // are left out.
    let podman = br#"{"Name":"podman","IPAM":{"Config":[
        {"Subnet":"10.88.0.0/16","Gateway":"10.88.0.1"},
        {"Subnet":"fd00::/64","Gateway":"fd00::1"},
        {"Subnet":"10.90.0.0/16"},
        {"Gateway":"10.91.0.1"}]}}"#;
    let nets = parse_ipam(podman).unwrap();
    assert_eq!(nets.len(), 1);
    assert_eq!(
        nets[0].gateway,
        "10.88.0.1".parse::<std::net::Ipv4Addr>().unwrap()
    );
    // No IPAM at all.
    assert!(parse_ipam(br#"{"Name":"x"}"#).unwrap().is_empty());
    assert!(
        parse_ipam(br#"{"IPAM":{"Config":null}}"#)
            .unwrap()
            .is_empty()
    );
    assert!(parse_ipam(b"not json").is_err());
}

const INFO: &str = "GET /v1.41/info";
const DATA: &str = "/home/dev/OdHive/projects/shop/data";
const BRIDGE: &str = "GET /v1.41/networks/bridge";

fn ipam(subnet: &str, gateway: &str) -> String {
    json!({ "IPAM": { "Config": [{ "Subnet": subnet, "Gateway": gateway }] } }).to_string()
}

#[tokio::test]
async fn a_rootful_engine_gives_the_default_bridge_and_the_postgres_network() {
    let (_d, engine, server) = engine_with(vec![
        step(INFO, "200 OK", r#"{"SecurityOptions":["name=seccomp"]}"#),
        step(NET_INSPECT, "200 OK", &ipam("172.18.0.0/16", "172.18.0.1")),
        step(BRIDGE, "200 OK", &ipam("172.17.0.0/16", "172.17.0.1")),
    ]);
    let reach = mail_reach(&engine, Some("odhive-pg-shop-net"), Path::new(DATA)).await;
    assert_eq!(
        reach.binds,
        vec![
            "172.18.0.1".parse::<Ipv4Addr>().unwrap(),
            "172.17.0.1".parse().unwrap()
        ]
    );
    assert!(reach.admits("172.18.0.9".parse().unwrap()));
    assert_eq!(server.await.expect("server").len(), 3);
}

#[tokio::test]
async fn the_default_bridge_is_read_once() {
    let (_d, engine, server) = engine_with(vec![
        step(INFO, "200 OK", r#"{"SecurityOptions":[]}"#),
        step(BRIDGE, "200 OK", &ipam("10.88.0.0/16", "10.88.0.1")),
    ]);
    let reach = mail_reach(&engine, None, Path::new(DATA)).await;
    assert_eq!(reach.binds, vec!["10.88.0.1".parse::<Ipv4Addr>().unwrap()]);
    assert_eq!(reach.socket, None, "rootful: no relay");
    assert!(!reach.relayed());
    assert_eq!(server.await.expect("server").len(), 2);
}

#[tokio::test]
async fn a_rootless_engine_gets_the_data_folder_socket_and_no_gateway() {
    let (_d, engine, server) = engine_with(vec![step(
        INFO,
        "200 OK",
        r#"{"SecurityOptions":["name=seccomp","name=rootless"]}"#,
    )]);
    let reach = mail_reach(&engine, None, Path::new(DATA)).await;
    assert!(reach.binds.is_empty());
    assert!(reach.peers.is_empty());
    assert_eq!(
        reach.socket.as_deref(),
        Some(Path::new(
            "/home/dev/OdHive/projects/shop/data/odhive-mail.sock"
        ))
    );
    assert!(reach.relayed());
    // No network was asked for.
    assert_eq!(server.await.expect("server").len(), 1);
}

#[tokio::test]
async fn a_rootless_engine_with_a_data_path_too_long_for_a_socket_gets_nothing() {
    let (_d, engine, server) = engine_with(vec![step(
        INFO,
        "200 OK",
        r#"{"SecurityOptions":["name=rootless"]}"#,
    )]);
    let long = format!("/{}", "d".repeat(120));
    assert!(mail_reach(&engine, None, Path::new(&long)).await.is_empty());
    server.await.expect("server");
}

#[tokio::test]
async fn a_network_the_engine_cannot_show_is_left_out() {
    let (_d, engine, server) = engine_with(vec![
        step(INFO, "200 OK", r#"{"SecurityOptions":[]}"#),
        step(BRIDGE, "404 Not Found", r#"{"message":"no such network"}"#),
    ]);
    assert!(mail_reach(&engine, None, Path::new(DATA)).await.is_empty());
    server.await.expect("server");
}
