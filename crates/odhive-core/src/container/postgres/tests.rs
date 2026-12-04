use std::os::unix::fs::PermissionsExt;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use super::*;

/// A request the fake engine saw.
#[derive(Debug)]
struct Seen {
    line: String,
    body: String,
}

fn reply(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Answers requests in order: each request line must start with the next
/// expected prefix, or the fake answers 500 and the test sees it.
async fn fake_engine(listener: UnixListener, script: Vec<(String, String)>) -> Vec<Seen> {
    let mut seen = Vec::new();
    for (want, answer) in script {
        let (mut s, _) = listener.accept().await.expect("accept");
        let mut got = Vec::new();
        let mut buf = vec![0u8; 8192];
        let head_end = loop {
            let n = s.read(&mut buf).await.expect("read");
            got.extend_from_slice(&buf[..n]);
            if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            assert!(n != 0, "closed before the head ended");
        };
        let head = String::from_utf8_lossy(&got[..head_end]).to_string();
        let len: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |v| v.trim().parse().expect("length"));
        while got.len() < head_end + len {
            let n = s.read(&mut buf).await.expect("read");
            assert!(n != 0, "closed before the body ended");
            got.extend_from_slice(&buf[..n]);
        }
        let line = head.lines().next().unwrap_or_default().to_owned();
        let body = String::from_utf8_lossy(&got[head_end..head_end + len]).to_string();
        let out = if line.starts_with(&want) {
            answer
        } else {
            reply(
                "500 Internal Server Error",
                &format!(r#"{{"message":"expected {want}"}}"#),
            )
        };
        s.write_all(out.as_bytes()).await.expect("write");
        s.shutdown().await.ok();
        seen.push(Seen { line, body });
    }
    seen
}

fn engine_with(
    script: Vec<(String, String)>,
) -> (
    tempfile::TempDir,
    Engine,
    tokio::task::JoinHandle<Vec<Seen>>,
) {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("engine.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let server = tokio::spawn(fake_engine(listener, script));
    let engine = Engine::at(&path, Duration::from_secs(5));
    (dir, engine, server)
}

fn step(prefix: &str, status: &str, body: &str) -> (String, String) {
    (prefix.to_owned(), reply(status, body))
}

fn inspect_json(name: &str, state: &str, host_ip: &str, port: u16) -> String {
    json!({
        "Id": "c0ffee",
        "State": { "Status": state },
        "Config": { "Labels": labels(name, 17) },
        "HostConfig": { "PortBindings": {
            "5432/tcp": [{ "HostIp": host_ip, "HostPort": port.to_string() }]
        } }
    })
    .to_string()
}

const LIST_PREFIX: &str = "GET /v1.41/containers/json?all=1&filters=";

#[test]
fn image_list_is_pinned_by_digest() {
    assert!(!IMAGES.is_empty());
    assert!(image(DEFAULT_MAJOR).is_some());
    let mut last = 0;
    for i in IMAGES {
        assert!(i.major > last, "sorted, no duplicates");
        last = i.major;
        let hex = i.digest.strip_prefix("sha256:").expect("sha256");
        assert_eq!(hex.len(), 64);
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(
            i.reference(),
            format!("docker.io/library/postgres@{}", i.digest)
        );
        assert!(i.data_target.starts_with("/var/lib/postgresql"));
    }
    assert_eq!(image(18).expect("18").data_target, "/var/lib/postgresql");
    assert_eq!(
        image(17).expect("17").data_target,
        "/var/lib/postgresql/data"
    );
    assert!(image(9).is_none());
}

#[test]
fn create_body_publishes_on_loopback_only_with_our_labels() {
    let pw = Password("s3cret".into());
    let body = create_body("shop", image(17).expect("17"), &pw, 15433);
    let b = &body["HostConfig"]["PortBindings"]["5432/tcp"];
    assert_eq!(b.as_array().expect("array").len(), 1);
    assert_eq!(b[0]["HostIp"], "127.0.0.1");
    assert_eq!(b[0]["HostPort"], "15433");
    assert_eq!(body["Labels"]["io.odhive.managed"], "true");
    assert_eq!(body["Labels"]["io.odhive.role"], "postgres");
    assert_eq!(body["Labels"]["io.odhive.name"], "shop");
    assert_eq!(body["Labels"]["io.odhive.pg-major"], "17");
    assert_eq!(body["Image"], image(17).expect("17").reference());
    assert_eq!(
        body["HostConfig"]["Mounts"][0]["Source"],
        "odhive-pg-shop-data"
    );
    assert_eq!(body["HostConfig"]["Mounts"][0]["Type"], "volume");
    assert_eq!(body["HostConfig"]["RestartPolicy"]["Name"], "no");
    let env: Vec<&str> = body["Env"]
        .as_array()
        .expect("env")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(env.contains(&"POSTGRES_USER=odoo"));
    assert!(env.contains(&"POSTGRES_PASSWORD=s3cret"));
}

#[test]
fn passwords_are_generated_once_stored_private_and_masked() {
    let dir = tempfile::tempdir().expect("tmp");
    assert!(read_password(dir.path(), "shop").expect("read").is_none());
    let pw = load_or_create_password(dir.path(), "shop").expect("create");
    assert_eq!(pw.expose().len(), 64);
    assert_eq!(format!("{pw:?}"), MASK);
    assert_eq!(format!("{pw}"), MASK);
    let path = password_path(dir.path(), "shop");
    let mode = |p: &Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().expect("parent")), 0o700);
    let again = load_or_create_password(dir.path(), "shop").expect("again");
    assert_eq!(again, pw);
    std::fs::write(&path, "not a password!").expect("write");
    assert!(read_password(dir.path(), "shop").is_err());
    forget_password(dir.path(), "shop").expect("forget");
    assert!(!path.exists());
    forget_password(dir.path(), "shop").expect("twice");
}

#[test]
fn ports_are_picked_past_taken_ones() {
    assert_eq!(
        pick_port(None, &[], |_| true).expect("first"),
        FIRST_HOST_PORT
    );
    assert_eq!(
        pick_port(None, &[FIRST_HOST_PORT], |p| p != FIRST_HOST_PORT + 1).expect("skip"),
        FIRST_HOST_PORT + 2
    );
    assert!(pick_port(None, &[], |_| false).is_err());
    assert_eq!(
        pick_port(Some(25000), &[], |_| true).expect("wanted"),
        25000
    );
    assert!(pick_port(Some(25000), &[25000], |_| true).is_err());
    assert!(pick_port(Some(25000), &[], |_| false).is_err());
    assert!(pick_port(Some(80), &[], |_| true).is_err());
}

#[test]
fn list_keeps_only_our_postgres_containers() {
    let body = json!([
        {
            "Id": "b", "State": "running",
            "Labels": labels("zeta", 16),
            "Ports": [{ "IP": "127.0.0.1", "PrivatePort": 5432, "PublicPort": 15433, "Type": "tcp" }]
        },
        {
            "Id": "a", "State": "exited",
            "Labels": labels("alpha", 17),
            "Ports": []
        },
        { "Id": "x", "State": "running", "Labels": { "io.odhive.managed": "false" } },
        { "Id": "y", "State": "running", "Labels": null },
        {
            "Id": "z", "State": "running",
            "Labels": { "io.odhive.managed": "true", "io.odhive.role": "mail" }
        },
        {
            "Id": "w", "State": "running",
            "Labels": labels("wide", 17),
            "Ports": [{ "IP": "0.0.0.0", "PrivatePort": 5432, "PublicPort": 15499 }]
        }
    ]);
    let list = parse_list(body.to_string().as_bytes()).expect("list");
    let names: Vec<&str> = list.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["alpha", "wide", "zeta"]);
    assert_eq!(list[0].port, None);
    assert!(list[0].loopback_only);
    assert!(!list[0].is_running());
    assert!(!list[1].loopback_only);
    assert_eq!(list[2].port, Some(15433));
    assert_eq!(list[2].major, Some(16));
    assert_eq!(list[2].volume, "odhive-pg-zeta-data");
    assert!(list[2].is_running());
    assert!(parse_list(b"{}").is_err());
}

#[test]
fn volume_sizes_are_read_for_our_volumes_only() {
    let body = json!({
        "Containers": [],
        "Volumes": [
            { "Name": "odhive-pg-shop-data", "Labels": labels("shop", 17), "UsageData": { "Size": 41_943_040, "RefCount": 1 } },
            { "Name": "odhive-pg-new-data", "Labels": labels("new", 16), "UsageData": { "Size": -1, "RefCount": 0 } },
            { "Name": "odhive-pg-bare-data", "Labels": labels("bare", 16) },
            { "Name": "odhive-pg-fake-data", "Labels": { "io.odhive.managed": "false" }, "UsageData": { "Size": 5 } },
            { "Name": "other", "Labels": null, "UsageData": { "Size": 7 } }
        ]
    });
    let sizes = parse_volume_sizes(body.to_string().as_bytes()).expect("sizes");
    assert_eq!(
        sizes,
        BTreeMap::from([("odhive-pg-shop-data".to_owned(), 41_943_040)])
    );
    assert!(
        parse_volume_sizes(br#"{"Volumes":null}"#)
            .expect("empty")
            .is_empty()
    );
    assert!(parse_volume_sizes(b"\"df\"").is_err());
}

#[tokio::test]
async fn volume_sizes_ask_for_volumes_only() {
    let (_dir, engine, server) = engine_with(vec![step(
        "GET /v1.41/system/df?type=volume ",
        "200 OK",
        r#"{"Volumes":[]}"#,
    )]);
    assert!(volume_sizes(&engine).await.expect("sizes").is_empty());
    server.await.expect("server");
}

#[test]
fn inspect_refuses_containers_that_are_not_ours() {
    let ours = inspect_json("shop", "running", "127.0.0.1", 15432);
    let c = parse_inspect("odhive-pg-shop", ours.as_bytes()).expect("ours");
    assert_eq!(c.port, Some(15432));
    assert!(c.loopback_only);
    let wide = inspect_json("shop", "running", "0.0.0.0", 15432);
    assert!(
        !parse_inspect("x", wide.as_bytes())
            .expect("wide")
            .loopback_only
    );
    let foreign = json!({ "Id": "f", "Config": { "Labels": { "app": "db" } } }).to_string();
    assert!(matches!(
        parse_inspect("odhive-pg-shop", foreign.as_bytes()),
        Err(ContainerError::NotOurs(_))
    ));
    let mail = json!({ "Id": "m", "Config": { "Labels": our_labels("mail") } }).to_string();
    assert!(matches!(
        parse_inspect("m", mail.as_bytes()),
        Err(ContainerError::NotOurs(_))
    ));
}

#[test]
fn pull_errors_inside_the_stream_are_found() {
    let ok = br#"{"status":"Pulling from library/postgres"}
{"status":"Digest: sha256:abc"}"#;
    assert_eq!(pull_error(ok), None);
    let bad = br#"{"status":"Pulling"}
{"errorDetail":{"message":"denied"},"error":"denied"}"#;
    assert_eq!(pull_error(bad).as_deref(), Some("denied"));
}

#[tokio::test]
async fn create_pulls_makes_the_volume_and_the_container() {
    let image = image(17).expect("17");
    let script = vec![
        step(LIST_PREFIX, "200 OK", "[]"),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "404 Not Found",
            r#"{"message":"no such container"}"#,
        ),
        step(
            &format!("GET /v1.41/images/{}/json ", image.reference()),
            "404 Not Found",
            r#"{"message":"no such image"}"#,
        ),
        step(
            "POST /v1.41/images/create?fromImage=docker.io%2Flibrary%2Fpostgres&tag=sha256%3A",
            "200 OK",
            r#"{"status":"Downloaded newer image"}"#,
        ),
        step(
            "GET /v1.41/volumes/odhive-pg-shop-data ",
            "404 Not Found",
            r#"{"message":"no such volume"}"#,
        ),
        step(
            "POST /v1.41/volumes/create ",
            "201 Created",
            r#"{"Name":"odhive-pg-shop-data"}"#,
        ),
        step(
            "POST /v1.41/containers/create?name=odhive-pg-shop ",
            "201 Created",
            r#"{"Id":"c0ffee","Warnings":[]}"#,
        ),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &inspect_json("shop", "created", "127.0.0.1", FIRST_HOST_PORT),
        ),
    ];
    let (dir, engine, server) = engine_with(script);
    let spec = CreateSpec {
        name: "shop".into(),
        major: 17,
        port: None,
    };
    let c = create_with(&engine, dir.path(), &spec, |_| true)
        .await
        .expect("create");
    assert_eq!(c.name, "shop");
    assert_eq!(c.state, "created");
    let seen = server.await.expect("server");
    assert_eq!(seen.len(), 8, "{seen:?}");
    let vol: Value = serde_json::from_str(&seen[5].body).expect("volume body");
    assert_eq!(vol["Labels"]["io.odhive.managed"], "true");
    let body: Value = serde_json::from_str(&seen[6].body).expect("create body");
    assert_eq!(
        body["HostConfig"]["PortBindings"]["5432/tcp"][0]["HostIp"],
        "127.0.0.1"
    );
    let pw = read_password(dir.path(), "shop")
        .expect("read")
        .expect("stored");
    assert!(seen[6].body.contains(pw.expose()));
}

#[tokio::test]
async fn create_refuses_bad_names_and_versions_without_calling_the_engine() {
    let (dir, engine, server) = engine_with(vec![]);
    for spec in [
        CreateSpec {
            name: "Bad Name".into(),
            major: 17,
            port: None,
        },
        CreateSpec {
            name: "../x".into(),
            major: 17,
            port: None,
        },
        CreateSpec {
            name: "shop".into(),
            major: 9,
            port: None,
        },
    ] {
        assert!(matches!(
            create_with(&engine, dir.path(), &spec, |_| true).await,
            Err(ContainerError::Invalid(_))
        ));
    }
    assert!(server.await.expect("server").is_empty());
}

#[tokio::test]
async fn create_reuses_kept_data_of_the_same_version_only() {
    let image = image(17).expect("17");
    let present = (
        format!("GET /v1.41/images/{}/json ", image.reference()),
        reply("200 OK", "{}"),
    );
    let kept16 = json!({ "Name": "odhive-pg-shop-data", "Labels": labels("shop", 16) }).to_string();
    let script = vec![
        step(LIST_PREFIX, "200 OK", "[]"),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "404 Not Found",
            r#"{"message":"no such container"}"#,
        ),
        present,
        step("GET /v1.41/volumes/odhive-pg-shop-data ", "200 OK", &kept16),
    ];
    let (dir, engine, server) = engine_with(script);
    let spec = CreateSpec {
        name: "shop".into(),
        major: 17,
        port: None,
    };
    let err = create_with(&engine, dir.path(), &spec, |_| true)
        .await
        .expect_err("version mismatch");
    assert!(err.to_string().contains("PostgreSQL 16"), "{err}");
    server.await.expect("server");

    let foreign = json!({ "Name": "odhive-pg-shop-data", "Labels": {} }).to_string();
    let script = vec![
        step(LIST_PREFIX, "200 OK", "[]"),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "404 Not Found",
            r#"{"message":"no such container"}"#,
        ),
        (
            format!("GET /v1.41/images/{}/json ", image.reference()),
            reply("200 OK", "{}"),
        ),
        step(
            "GET /v1.41/volumes/odhive-pg-shop-data ",
            "200 OK",
            &foreign,
        ),
    ];
    let (dir, engine, server) = engine_with(script);
    assert!(matches!(
        create_with(&engine, dir.path(), &spec, |_| true).await,
        Err(ContainerError::NotOurs(_))
    ));
    server.await.expect("server");
}

#[tokio::test]
async fn create_refuses_a_name_already_taken() {
    let listed =
        json!([{ "Id": "c", "State": "exited", "Labels": labels("shop", 17) }]).to_string();
    let (dir, engine, server) = engine_with(vec![step(LIST_PREFIX, "200 OK", &listed)]);
    let spec = CreateSpec {
        name: "shop".into(),
        major: 17,
        port: None,
    };
    let err = create_with(&engine, dir.path(), &spec, |_| true)
        .await
        .expect_err("taken");
    assert!(err.to_string().contains("already exists"), "{err}");
    server.await.expect("server");
}

#[tokio::test]
async fn create_refuses_a_foreign_container_of_that_name_before_making_anything() {
    let foreign =
        json!({ "Id": "f00", "Name": "/odhive-pg-shop", "Config": { "Labels": {} } }).to_string();
    let script = vec![
        step(LIST_PREFIX, "200 OK", "[]"),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &foreign,
        ),
    ];
    let (dir, engine, server) = engine_with(script);
    let spec = CreateSpec {
        name: "shop".into(),
        major: 17,
        port: None,
    };
    let err = create_with(&engine, dir.path(), &spec, |_| true)
        .await
        .expect_err("foreign");
    assert!(err.to_string().contains("not managed by OdHive"), "{err}");
    assert_eq!(server.await.expect("server").len(), 2);
    assert!(read_password(dir.path(), "shop").expect("read").is_none());
}

#[tokio::test]
async fn create_removes_a_new_volume_when_podman_reports_the_name_in_use() {
    let image = image(17).expect("17");
    let script = vec![
        step(LIST_PREFIX, "200 OK", "[]"),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "404 Not Found",
            r#"{"message":"no such container"}"#,
        ),
        (
            format!("GET /v1.41/images/{}/json ", image.reference()),
            reply("200 OK", "{}"),
        ),
        step(
            "GET /v1.41/volumes/odhive-pg-shop-data ",
            "404 Not Found",
            r#"{"message":"no such volume"}"#,
        ),
        step(
            "POST /v1.41/volumes/create ",
            "201 Created",
            r#"{"Name":"odhive-pg-shop-data"}"#,
        ),
        step(
            "POST /v1.41/containers/create?name=odhive-pg-shop ",
            "500 Internal Server Error",
            r#"{"message":"container create: the container name \"odhive-pg-shop\" is already in use by 94aa"}"#,
        ),
        step(
            "DELETE /v1.41/volumes/odhive-pg-shop-data ",
            "204 No Content",
            "",
        ),
    ];
    let (dir, engine, server) = engine_with(script);
    let spec = CreateSpec {
        name: "shop".into(),
        major: 17,
        port: None,
    };
    let err = create_with(&engine, dir.path(), &spec, |_| true)
        .await
        .expect_err("in use");
    assert!(
        matches!(&err, ContainerError::Invalid(m) if m.contains("not managed by OdHive")),
        "{err}"
    );
    let seen = server.await.expect("server");
    assert_eq!(seen.len(), 7, "{seen:?}");
    assert!(
        seen[6]
            .line
            .starts_with("DELETE /v1.41/volumes/odhive-pg-shop-data ")
    );
}

#[test]
fn name_conflicts_of_docker_and_podman_are_recognised() {
    let api = |status, message: &str| ContainerError::Api {
        status,
        message: message.to_owned(),
    };
    assert!(is_name_conflict(&api(409, "Conflict")));
    assert!(is_name_conflict(&api(500, "name is already in use by abc")));
    assert!(!is_name_conflict(&api(500, "no space left on device")));
    assert!(!is_name_conflict(&ContainerError::Invalid("x".into())));
}

#[tokio::test]
async fn start_and_stop_accept_not_modified() {
    let running = inspect_json("shop", "running", "127.0.0.1", 15432);
    let script = vec![
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &running,
        ),
        step(
            "POST /v1.41/containers/c0ffee/start ",
            "304 Not Modified",
            "",
        ),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &running,
        ),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &running,
        ),
        step(
            "POST /v1.41/containers/c0ffee/stop?t=30 ",
            "204 No Content",
            "",
        ),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &inspect_json("shop", "exited", "127.0.0.1", 15432),
        ),
    ];
    let (_dir, engine, server) = engine_with(script);
    assert!(start(&engine, "shop").await.expect("start").is_running());
    assert_eq!(stop(&engine, "shop").await.expect("stop").state, "exited");
    server.await.expect("server");
}

#[tokio::test]
async fn foreign_and_wide_open_containers_are_never_changed() {
    let foreign = json!({ "Id": "f", "Config": { "Labels": { "app": "db" } } }).to_string();
    let wide = inspect_json("shop", "exited", "0.0.0.0", 15432);
    let other_name = inspect_json("other", "exited", "127.0.0.1", 15432);
    let script = vec![
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &foreign,
        ),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &foreign,
        ),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &foreign,
        ),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &wide,
        ),
        step(
            "GET /v1.41/containers/odhive-pg-shop/json ",
            "200 OK",
            &other_name,
        ),
        step(
            "GET /v1.41/containers/odhive-pg-none/json ",
            "404 Not Found",
            r#"{"message":"no such container"}"#,
        ),
    ];
    let (dir, engine, server) = engine_with(script);
    assert!(matches!(
        start(&engine, "shop").await,
        Err(ContainerError::NotOurs(_))
    ));
    assert!(matches!(
        stop(&engine, "shop").await,
        Err(ContainerError::NotOurs(_))
    ));
    assert!(matches!(
        remove(&engine, dir.path(), "shop", false).await,
        Err(ContainerError::NotOurs(_))
    ));
    let err = start(&engine, "shop").await.expect_err("wide");
    assert!(err.to_string().contains("127.0.0.1"), "{err}");
    assert!(matches!(
        get(&engine, "shop").await,
        Err(ContainerError::NotOurs(_))
    ));
    assert!(matches!(get(&engine, "none").await, Err(ContainerError::NotFound(n)) if n == "none"));
    let seen = server.await.expect("server");
    assert!(seen.iter().all(|s| s.line.starts_with("GET ")), "{seen:?}");
}

#[tokio::test]
async fn remove_keeps_or_drops_the_data() {
    let c = inspect_json("shop", "running", "127.0.0.1", 15432);
    let vol = json!({ "Name": "odhive-pg-shop-data", "Labels": labels("shop", 17) }).to_string();
    let script = vec![
        step("GET /v1.41/containers/odhive-pg-shop/json ", "200 OK", &c),
        step(
            "DELETE /v1.41/containers/c0ffee?force=1&v=0 ",
            "204 No Content",
            "",
        ),
        step("GET /v1.41/containers/odhive-pg-shop/json ", "200 OK", &c),
        step(
            "DELETE /v1.41/containers/c0ffee?force=1&v=0 ",
            "204 No Content",
            "",
        ),
        step("GET /v1.41/volumes/odhive-pg-shop-data ", "200 OK", &vol),
        step(
            "DELETE /v1.41/volumes/odhive-pg-shop-data ",
            "204 No Content",
            "",
        ),
    ];
    let (dir, engine, server) = engine_with(script);
    load_or_create_password(dir.path(), "shop").expect("password");
    remove(&engine, dir.path(), "shop", true)
        .await
        .expect("keep");
    assert!(
        read_password(dir.path(), "shop").expect("read").is_some(),
        "kept with the data"
    );
    remove(&engine, dir.path(), "shop", false)
        .await
        .expect("drop");
    assert!(read_password(dir.path(), "shop").expect("read").is_none());
    assert_eq!(server.await.expect("server").len(), 6);
}

#[tokio::test]
async fn remove_never_deletes_a_foreign_volume() {
    let c = inspect_json("shop", "exited", "127.0.0.1", 15432);
    let foreign = json!({ "Name": "odhive-pg-shop-data", "Labels": { "x": "y" } }).to_string();
    let script = vec![
        step("GET /v1.41/containers/odhive-pg-shop/json ", "200 OK", &c),
        step(
            "DELETE /v1.41/containers/c0ffee?force=1&v=0 ",
            "204 No Content",
            "",
        ),
        step(
            "GET /v1.41/volumes/odhive-pg-shop-data ",
            "200 OK",
            &foreign,
        ),
    ];
    let (dir, engine, server) = engine_with(script);
    assert!(matches!(
        remove(&engine, dir.path(), "shop", false).await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.expect("server").len(), 3);
}

fn container(port: Option<u16>, loopback_only: bool) -> PgContainer {
    PgContainer {
        name: "shop".into(),
        id: "c0ffee".into(),
        major: Some(17),
        state: "running".into(),
        port,
        loopback_only,
        volume: volume_name("shop"),
    }
}

#[test]
fn connection_uses_loopback_the_port_and_the_stored_password() {
    let dir = tempfile::tempdir().expect("tmp");
    let missing = connection_for(&container(Some(15432), true), dir.path()).expect_err("no pw");
    assert!(missing.to_string().contains("password"), "{missing}");

    let pw = load_or_create_password(dir.path(), "shop").expect("pw");
    let conn = connection_for(&container(Some(15432), true), dir.path()).expect("conn");
    assert_eq!(conn.port, 15432);
    assert_eq!(conn.user, PG_USER);
    assert_eq!(conn.password, pw);
    assert!(!format!("{conn:?}").contains(pw.expose()));

    let mut opts = crate::conf::OdooOptions::default();
    opts.0.insert("db_host".into(), "elsewhere".into());
    opts.0.insert("log_level".into(), "info".into());
    conn.apply(&mut opts);
    assert_eq!(opts.get("db_host"), Some(HOST));
    assert_eq!(opts.get("db_port"), Some("15432"));
    assert_eq!(opts.get("db_user"), Some("odoo"));
    assert_eq!(opts.get("db_password"), Some(pw.expose()));
    assert_eq!(opts.get("log_level"), Some("info"));

    for (port, lo) in [(None, true), (Some(15432), false)] {
        let e = connection_for(&container(port, lo), dir.path()).expect_err("refused");
        assert!(matches!(e, ContainerError::Invalid(_)), "{e:?}");
    }
}

#[test]
fn tools_run_as_postgres_over_the_container_socket() {
    let spec = tool_spec(PgTool::PgDump, &["--format=custom".into(), "shop".into()]);
    assert_eq!(spec.argv, ["pg_dump", "--format=custom", "shop"]);
    assert_eq!(spec.user.as_deref(), Some("postgres"));
    assert!(spec.env.contains(&"PGUSER=odoo".to_owned()));
    assert!(!spec.env.iter().any(|e| e.starts_with("PGPASSWORD")));
    assert_eq!(PgTool::Psql.program(), "psql");
    assert_eq!(PgTool::PgRestore.program(), "pg_restore");
    assert_eq!(PgTool::Createdb.program(), "createdb");
}

#[tokio::test]
async fn tools_are_refused_on_a_replaced_container() {
    let (_dir, engine, server) = engine_with(vec![step(
        "GET /v1.41/containers/odhive-pg-shop/json",
        "200 OK",
        &inspect_json("shop", "running", "127.0.0.1", 15432),
    )]);
    let data = tempfile::tempdir().expect("tmp");
    load_or_create_password(data.path(), "shop").expect("pw");
    let mut conn = connection_for(&container(Some(15432), true), data.path()).expect("conn");
    conn.id = "deadbeef".into();
    let mut out = Vec::new();
    let err = run_tool(
        &engine,
        &conn,
        PgTool::Psql,
        &[],
        None::<std::io::Cursor<Vec<u8>>>,
        &mut out,
        Duration::from_secs(5),
    )
    .await
    .expect_err("replaced");
    assert!(err.to_string().contains("replaced"), "{err}");
    assert_eq!(server.await.expect("server").len(), 1);
}
