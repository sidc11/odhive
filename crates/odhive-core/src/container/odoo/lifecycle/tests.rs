use std::path::Path;

use super::*;
use crate::container::EngineKind;
use crate::container::fake::{engine_with, step};
use crate::container::odoo::{CONF_TARGET, IMAGES, MountPlan, user_plan};

/// A change that makes an inspected container unsafe.
type Break = Box<dyn Fn(&mut Value)>;

fn v(major: u8) -> OdooVersion {
    OdooVersion::new(major, 0, false).unwrap()
}

fn tag19() -> String {
    image_tag(&IMAGES[0], Arch::Amd64)
}

fn spec(instance: Option<&str>) -> OdooContainerSpec {
    let root = Path::new("/home/dev/odhive");
    OdooContainerSpec {
        project: "shop".into(),
        instance: instance.map(str::to_owned),
        image: tag19(),
        odoo_major: 19,
        user: user_plan(EngineKind::Podman, Some(true), 1000, 1000),
        mounts: MountPlan {
            source: root.join("sources/19.0"),
            addons: vec![root.join("shop/addons")],
            data: root.join("shop/data"),
            conf: instance.map(|i| root.join(format!("shop/instances/{i}/odoo.conf"))),
        },
        ports: instance.map(|_| (8100, 8101)),
        network: None,
        cmd: vec![
            "python3".into(),
            "/odhive/source/odoo-bin".into(),
            "-c".into(),
            CONF_TARGET.into(),
        ],
        env: BTreeMap::new(),
    }
}

/// What the engine answers on inspect for a container created from `spec`.
fn inspected(spec: &OdooContainerSpec, state: &str) -> Value {
    let body = create_body(spec).expect("body");
    let name = container_name(&spec.project, spec.instance.as_deref()).expect("name");
    json!({
        "Id": "c0ffee",
        "Name": format!("/{name}"),
        "State": { "Status": state },
        "Config": { "Image": spec.image, "Labels": body["Labels"] },
        "HostConfig": body["HostConfig"],
    })
}

fn image_json(major: u8, python: &str) -> String {
    json!({ "Config": { "Labels": {
        "io.odhive.managed": "true",
        "io.odhive.role": "odoo-image",
        "io.odhive.odoo-major": major.to_string(),
        "io.odhive.python": python,
    } } })
    .to_string()
}

fn volume_json(project: &str, python: &str) -> String {
    json!({ "Name": venv_volume_name(project), "Labels": venv_labels(project, 19, python) })
        .to_string()
}

const VERSION_AMD64: &str = r#"{"Version":"27.0.1","ApiVersion":"1.47","Arch":"amd64"}"#;

/// Reads `tar` back: (name, mode, content) per file; checks each header's
/// checksum and the two zero blocks at the end.
fn untar(tar: &[u8]) -> Vec<(String, String, String)> {
    assert_eq!(tar.len() % 512, 0);
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let h = &tar[at..at + 512];
        if h.iter().all(|b| *b == 0) {
            assert!(tar[at..].iter().all(|b| *b == 0));
            assert_eq!(tar.len() - at, 1024);
            return out;
        }
        let field = |r: std::ops::Range<usize>| {
            String::from_utf8(h[r].iter().copied().take_while(|b| *b != 0).collect()).expect("utf8")
        };
        let mut blank = h.to_vec();
        blank[148..156].fill(b' ');
        let sum: u32 = blank.iter().map(|b| u32::from(*b)).sum();
        assert_eq!(
            u32::from_str_radix(field(148..154).trim(), 8).expect("sum"),
            sum
        );
        assert_eq!(&h[257..263], b"ustar\0");
        assert_eq!(h[156], b'0');
        let size = usize::from_str_radix(&field(124..135), 8).expect("size");
        let content = String::from_utf8(tar[at + 512..at + 512 + size].to_vec()).expect("utf8");
        out.push((field(0..100), field(100..107), content));
        at += 512 + size.div_ceil(512) * 512;
    }
}

#[test]
fn the_build_context_tar_reads_back_and_never_changes() {
    let files = build_context(&IMAGES[1], Arch::Arm64);
    let tar = context_tar(&files);
    let back = untar(&tar);
    assert_eq!(back.len(), 2);
    for ((name, content), (n, mode, c)) in files.iter().zip(&back) {
        assert_eq!(name, n);
        assert_eq!(mode, "0000644");
        assert_eq!(content, c);
    }
    assert_eq!(tar, context_tar(&files), "same bytes every time");
    assert_eq!(untar(&context_tar(&[("empty", String::new())]))[0].2, "");
}

#[test]
fn engine_architecture_from_version() {
    assert_eq!(parse_arch(VERSION_AMD64.as_bytes()).unwrap(), Arch::Amd64);
    assert_eq!(
        parse_arch(br#"{"Version":"5.4","Arch":"arm64"}"#).unwrap(),
        Arch::Arm64
    );
    assert!(matches!(
        parse_arch(br#"{"Version":"5.4","Arch":"s390x"}"#),
        Err(ContainerError::Invalid(m)) if m.contains("s390x")
    ));
    assert!(matches!(
        parse_arch(br#"{"Version":"5.4"}"#),
        Err(ContainerError::Invalid(m)) if m.contains("unknown")
    ));
    assert!(matches!(
        parse_arch(b"nope"),
        Err(ContainerError::BadResponse(_))
    ));
}

#[test]
fn images_without_our_labels_are_refused() {
    let ok = parse_image("t", image_json(19, "3.12").as_bytes()).unwrap();
    assert_eq!((ok.odoo_major, ok.python.as_str()), (19, "3.12"));
    for body in [
        r#"{"Config":{"Labels":null}}"#.to_owned(),
        image_json(19, "3.12").replace("\"true\"", "\"false\""),
        image_json(19, "3.12").replace("odoo-image", "postgres"),
    ] {
        assert!(matches!(
            parse_image("t", body.as_bytes()),
            Err(ContainerError::NotOurs(_))
        ));
    }
}

#[test]
fn container_names_are_checked_and_never_meet() {
    assert_eq!(
        container_name("shop", Some("main")).unwrap(),
        "odhive-odoo-shop-main"
    );
    assert_eq!(
        container_name("shop", None).unwrap(),
        "odhive-odoo-shop_tool"
    );
    for (p, i) in [
        ("Shop", None),
        ("../x", None),
        ("shop", Some("a b")),
        ("shop", Some("")),
    ] {
        assert!(matches!(
            container_name(p, i),
            Err(ContainerError::Invalid(_))
        ));
    }
}

#[test]
fn inspect_and_list_read_ports_and_skip_foreign_containers() {
    let s = spec(Some("main"));
    let c = parse_inspect("x", inspected(&s, "running").to_string().as_bytes()).unwrap();
    assert_eq!(c.name, "odhive-odoo-shop-main");
    assert_eq!(c.project, "shop");
    assert_eq!(c.instance.as_deref(), Some("main"));
    assert_eq!(c.odoo_major, Some(19));
    assert_eq!((c.http_port, c.gevent_port), (Some(8100), Some(8101)));
    assert!(c.loopback_only && c.is_running());
    let tool = parse_inspect("x", inspected(&spec(None), "exited").to_string().as_bytes()).unwrap();
    assert_eq!(tool.instance, None);
    assert_eq!(tool.http_port, None);
    assert!(tool.loopback_only);

    let mut pg = inspected(&s, "running");
    pg["Config"]["Labels"]["io.odhive.role"] = json!("postgres");
    assert!(matches!(
        parse_inspect("x", pg.to_string().as_bytes()),
        Err(ContainerError::NotOurs(_))
    ));

    let list = json!([
        {
            "Id": "b", "Names": ["/odhive-odoo-shop-main"], "State": "running", "Image": tag19(),
            "Labels": inspected(&s, "running")["Config"]["Labels"],
            "Ports": [
                { "IP": "127.0.0.1", "PrivatePort": 8069, "PublicPort": 8100 },
                { "IP": "0.0.0.0", "PrivatePort": 8072, "PublicPort": 8101 },
                { "PrivatePort": 5000 },
            ],
        },
        { "Id": "c", "Names": ["/other"], "State": "running", "Labels": {} },
        { "Id": "d", "Names": ["/pg"], "State": "running",
          "Labels": { "io.odhive.managed": "true", "io.odhive.role": "postgres" } },
    ]);
    let got = parse_list(list.to_string().as_bytes()).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].http_port, Some(8100));
    assert!(!got[0].loopback_only);
    assert!(parse_list(b"{}").is_err());
}

#[tokio::test]
async fn an_existing_image_is_reused_without_a_build() {
    let tag = tag19();
    let (_d, engine, server) = engine_with(vec![
        step("GET /v1.41/version", "200 OK", VERSION_AMD64),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
    ]);
    let got = ensure_image(&engine, v(19)).await.unwrap();
    assert_eq!(got.tag, tag);
    assert_eq!(server.await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_missing_image_is_built_from_the_embedded_context() {
    let tag = tag19();
    let (_d, engine, server) = engine_with(vec![
        step("GET /v1.41/version", "200 OK", VERSION_AMD64),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "404 Not Found",
            r#"{"message":"no such image"}"#,
        ),
        step(
            "POST /v1.41/build?t=localhost%2Fodhive-odoo%3A19-",
            "200 OK",
            r#"{"stream":"sha256:abc\n"}"#,
        ),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
    ]);
    let got = ensure_image(&engine, v(19)).await.unwrap();
    assert_eq!(got.python, "3.12");
    let seen = server.await.unwrap();
    assert!(seen[2].line.contains("&q=1&rm=1&forcerm=1 "));
    let expected = context_tar(&build_context(&IMAGES[0], Arch::Amd64));
    assert_eq!(seen[2].body.as_bytes(), expected.as_slice());
}

#[tokio::test]
async fn a_rebuild_builds_over_our_image_without_the_cache() {
    let tag = tag19();
    let (_d, engine, server) = engine_with(vec![
        step("GET /v1.41/version", "200 OK", VERSION_AMD64),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
        step(
            "POST /v1.41/build?t=localhost%2Fodhive-odoo%3A19-",
            "200 OK",
            r#"{"stream":"sha256:def\n"}"#,
        ),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
    ]);
    let got = rebuild_image(&engine, v(19)).await.unwrap();
    assert_eq!(got.tag, tag);
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 4);
    assert!(
        seen[2].line.contains("&q=1&rm=1&forcerm=1&nocache=1 "),
        "{}",
        seen[2].line
    );

    // A tag that is not OdHive's is never built over, rebuild or not.
    let (_d, engine, server) = engine_with(vec![
        step("GET /v1.41/version", "200 OK", VERSION_AMD64),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            r#"{"Config":{"Labels":{}}}"#,
        ),
    ]);
    assert!(matches!(
        rebuild_image(&engine, v(19)).await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.unwrap().len(), 2, "no build over it");
}

#[test]
fn the_build_path_adds_nocache_only_for_a_rebuild() {
    assert_eq!(
        build_path("localhost/odhive-odoo:19-abc", false),
        "/build?t=localhost%2Fodhive-odoo%3A19-abc&q=1&rm=1&forcerm=1"
    );
    assert!(build_path("localhost/odhive-odoo:19-abc", true).ends_with("&forcerm=1&nocache=1"));
}

#[tokio::test]
async fn a_failed_build_and_a_foreign_image_are_errors() {
    let tag = tag19();
    let (_d, engine, server) = engine_with(vec![
        step("GET /v1.41/version", "200 OK", VERSION_AMD64),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "404 Not Found",
            "{}",
        ),
        step(
            "POST /v1.41/build",
            "200 OK",
            r#"{"stream":"Step 4/5"}
{"errorDetail":{"message":"checksum"},"error":"wkhtmltopdf download does not match its pinned SHA-256"}"#,
        ),
    ]);
    let err = ensure_image(&engine, v(19)).await.unwrap_err();
    assert!(matches!(err, ContainerError::Api { message, .. } if message.contains("SHA-256")));
    assert_eq!(server.await.unwrap().len(), 3);

    let (_d, engine, server) = engine_with(vec![
        step("GET /v1.41/version", "200 OK", VERSION_AMD64),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            r#"{"Config":{"Labels":{}}}"#,
        ),
    ]);
    assert!(matches!(
        ensure_image(&engine, v(19)).await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.unwrap().len(), 2, "no build over it");

    let (_d, engine, server) = engine_with(vec![step(
        "GET /v1.41/version",
        "200 OK",
        r#"{"Version":"1","Arch":"ppc64le"}"#,
    )]);
    assert!(matches!(
        ensure_image(&engine, v(20)).await,
        Err(ContainerError::Invalid(_))
    ));
    assert_eq!(server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn create_makes_the_venv_volume_and_a_hardened_container() {
    let s = spec(Some("main"));
    let tag = tag19();
    let (_d, engine, server) = engine_with(vec![
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
        step(
            "GET /v1.41/containers/odhive-odoo-shop-main/json",
            "404 Not Found",
            "{}",
        ),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "404 Not Found",
            "{}",
        ),
        step("POST /v1.41/volumes/create", "201 Created", "{}"),
        step(
            "POST /v1.41/containers/create?name=odhive-odoo-shop-main",
            "201 Created",
            r#"{"Id":"c0ffee"}"#,
        ),
        step(
            "GET /v1.41/containers/odhive-odoo-shop-main/json",
            "200 OK",
            &inspected(&s, "created").to_string(),
        ),
    ]);
    let c = create(&engine, &s).await.unwrap();
    assert_eq!(c.state, "created");
    let seen = server.await.unwrap();
    let vol: Value = serde_json::from_str(&seen[3].body).unwrap();
    assert_eq!(vol["Labels"]["io.odhive.role"], "odoo");
    assert_eq!(vol["Labels"]["io.odhive.project"], "shop");
    assert_eq!(vol["Labels"]["io.odhive.python"], "3.12");
    let body: Value = serde_json::from_str(&seen[4].body).unwrap();
    check_safe(&body).unwrap();
    assert_eq!(body["HostConfig"]["Privileged"], false);
    assert_eq!(body["Labels"]["io.odhive.instance"], "main");
}

#[tokio::test]
async fn create_refuses_images_names_and_volumes_that_are_not_ours() {
    // Not an OdHive image: refused before the engine is asked anything.
    let mut s = spec(Some("main"));
    s.image = "docker.io/library/python:3.12".into();
    let (_d, engine, server) = engine_with(vec![]);
    assert!(matches!(
        create(&engine, &s).await,
        Err(ContainerError::Invalid(m)) if m.contains("not an image OdHive built")
    ));
    assert!(server.await.unwrap().is_empty());

    // An image of the wrong Odoo version.
    let s = spec(Some("main"));
    let tag = tag19();
    let (_d, engine, server) = engine_with(vec![step(
        &format!("GET /v1.41/images/{tag}/json"),
        "200 OK",
        &image_json(20, "3.13"),
    )]);
    assert!(matches!(
        create(&engine, &s).await,
        Err(ContainerError::Invalid(m)) if m.contains("Odoo 20")
    ));
    assert_eq!(server.await.unwrap().len(), 1);

    // Someone else's container holds the name: no volume, no create.
    let (_d, engine, server) = engine_with(vec![
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
        step(
            "GET /v1.41/containers/odhive-odoo-shop-main/json",
            "200 OK",
            r#"{"Id":"x","Config":{"Labels":{}}}"#,
        ),
    ]);
    assert!(matches!(
        create(&engine, &s).await,
        Err(ContainerError::Invalid(m)) if m.contains("not managed by OdHive")
    ));
    assert_eq!(server.await.unwrap().len(), 2);

    // The venv volume holds another Python: no create.
    let (_d, engine, server) = engine_with(vec![
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
        step(
            "GET /v1.41/containers/odhive-odoo-shop-main/json",
            "404 Not Found",
            "{}",
        ),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            &volume_json("shop", "3.11"),
        ),
    ]);
    assert!(matches!(
        create(&engine, &s).await,
        Err(ContainerError::Invalid(m)) if m.contains("Python 3.11")
    ));
    assert_eq!(server.await.unwrap().len(), 3);

    // A volume of that name that belongs to another project.
    let (_d, engine, server) = engine_with(vec![
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
        step(
            "GET /v1.41/containers/odhive-odoo-shop-main/json",
            "404 Not Found",
            "{}",
        ),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            &volume_json("other", "3.12"),
        ),
    ]);
    assert!(matches!(
        create(&engine, &s).await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.unwrap().len(), 3);

    // Host network: refused before the engine is asked.
    let mut s = spec(Some("main"));
    s.network = Some("host".into());
    let (_d, engine, server) = engine_with(vec![step(
        &format!("GET /v1.41/images/{tag}/json"),
        "200 OK",
        &image_json(19, "3.12"),
    )]);
    assert!(matches!(
        create(&engine, &s).await,
        Err(ContainerError::Invalid(m)) if m.contains("host")
    ));
    assert_eq!(server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_create_removes_the_volume_it_made() {
    let s = spec(None);
    let tag = tag19();
    let (_d, engine, server) = engine_with(vec![
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(19, "3.12"),
        ),
        step(
            "GET /v1.41/containers/odhive-odoo-shop_tool/json",
            "404 Not Found",
            "{}",
        ),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "404 Not Found",
            "{}",
        ),
        step("POST /v1.41/volumes/create", "201 Created", "{}"),
        step(
            "POST /v1.41/containers/create?name=odhive-odoo-shop_tool",
            "500 Internal Server Error",
            r#"{"message":"name is already in use"}"#,
        ),
        step(
            "DELETE /v1.41/volumes/odhive-odoo-shop-venv",
            "204 No Content",
            "",
        ),
    ]);
    assert!(matches!(
        create(&engine, &s).await,
        Err(ContainerError::Invalid(m)) if m.contains("not managed by OdHive")
    ));
    assert_eq!(server.await.unwrap().len(), 6);
}

#[tokio::test]
async fn start_checks_labels_image_and_hardening_first() {
    let s = spec(Some("main"));
    let inspect = "GET /v1.41/containers/odhive-odoo-shop-main/json";
    let (_d, engine, server) = engine_with(vec![
        step(inspect, "200 OK", &inspected(&s, "created").to_string()),
        step(
            "POST /v1.41/containers/c0ffee/start",
            "304 Not Modified",
            "",
        ),
        step(inspect, "200 OK", &inspected(&s, "running").to_string()),
    ]);
    assert!(
        start(&engine, "shop", Some("main"))
            .await
            .unwrap()
            .is_running()
    );
    assert_eq!(server.await.unwrap().len(), 3);

    let breaks: Vec<Break> = vec![
        Box::new(|v| v["HostConfig"]["Privileged"] = json!(true)),
        Box::new(|v| v["HostConfig"]["NetworkMode"] = json!("host")),
        Box::new(|v| v["HostConfig"]["CapAdd"] = json!(["SYS_ADMIN"])),
        Box::new(|v| v["HostConfig"]["ReadonlyRootfs"] = json!(false)),
        Box::new(|v| {
            v["HostConfig"]["PortBindings"]["8069/tcp"][0]["HostIp"] = json!("0.0.0.0");
        }),
        Box::new(|v| {
            v["HostConfig"]["Mounts"][0]["Source"] = json!("/var/run/docker.sock");
        }),
        Box::new(|v| v["Config"]["Image"] = json!("docker.io/library/python:3.12")),
    ];
    for b in breaks {
        let mut body = inspected(&s, "created");
        b(&mut body);
        let (_d, engine, server) = engine_with(vec![step(inspect, "200 OK", &body.to_string())]);
        assert!(matches!(
            start(&engine, "shop", Some("main")).await,
            Err(ContainerError::Invalid(_))
        ));
        assert_eq!(server.await.unwrap().len(), 1, "never started");
    }

    // Labels of another project (or instance) under this name.
    let mut other = spec(Some("main"));
    other.project = "shop2".into();
    let mut body = inspected(&other, "created");
    body["Name"] = json!("/odhive-odoo-shop-main");
    let (_d, engine, server) = engine_with(vec![step(inspect, "200 OK", &body.to_string())]);
    assert!(matches!(
        start(&engine, "shop", Some("main")).await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.unwrap().len(), 1);

    let (_d, engine, server) = engine_with(vec![step(inspect, "404 Not Found", "{}")]);
    assert!(matches!(
        start(&engine, "shop", Some("main")).await,
        Err(ContainerError::OdooNotFound(n)) if n == "odhive-odoo-shop-main"
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn stop_and_remove() {
    let s = spec(Some("main"));
    let inspect = "GET /v1.41/containers/odhive-odoo-shop-main/json";
    let (_d, engine, server) = engine_with(vec![
        step(inspect, "200 OK", &inspected(&s, "running").to_string()),
        step(inspect, "200 OK", &inspected(&s, "running").to_string()),
        step(
            "POST /v1.41/containers/c0ffee/stop?t=30",
            "204 No Content",
            "",
        ),
        step(inspect, "200 OK", &inspected(&s, "exited").to_string()),
        step("DELETE /v1.41/containers/c0ffee", "204 No Content", ""),
    ]);
    remove(&engine, "shop", Some("main")).await.unwrap();
    assert_eq!(server.await.unwrap().len(), 5);

    let (_d, engine, server) = engine_with(vec![
        step(inspect, "200 OK", &inspected(&s, "exited").to_string()),
        step(
            "POST /v1.41/containers/c0ffee/stop?t=30",
            "304 Not Modified",
            "",
        ),
        step(inspect, "200 OK", &inspected(&s, "exited").to_string()),
    ]);
    assert!(
        !stop(&engine, "shop", Some("main"))
            .await
            .unwrap()
            .is_running()
    );
    server.await.unwrap();

    let (_d, engine, server) = engine_with(vec![step(
        inspect,
        "200 OK",
        r#"{"Id":"x","Config":{"Labels":{}}}"#,
    )]);
    assert!(matches!(
        remove(&engine, "shop", Some("main")).await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.unwrap().len(), 1, "never deleted");
}

#[tokio::test]
async fn the_venv_goes_only_when_no_container_is_left() {
    let list_prefix = "GET /v1.41/containers/json?all=1&filters=";
    let s = spec(Some("main"));
    let left = json!([{
        "Id": "b", "Names": ["/odhive-odoo-shop-main"], "State": "exited", "Image": tag19(),
        "Labels": inspected(&s, "exited")["Config"]["Labels"],
    }]);
    let (_d, engine, server) = engine_with(vec![step(list_prefix, "200 OK", &left.to_string())]);
    assert!(matches!(
        remove_venv(&engine, "shop").await,
        Err(ContainerError::Invalid(m)) if m.contains("odhive-odoo-shop-main")
    ));
    assert_eq!(server.await.unwrap().len(), 1);

    let (_d, engine, server) = engine_with(vec![
        step(
            list_prefix,
            "200 OK",
            &left.to_string().replace("shop", "café"),
        ),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            &volume_json("shop", "3.12"),
        ),
        step(
            "DELETE /v1.41/volumes/odhive-odoo-shop-venv",
            "204 No Content",
            "",
        ),
    ]);
    remove_venv(&engine, "shop").await.unwrap();
    assert_eq!(server.await.unwrap().len(), 3);

    let (_d, engine, server) = engine_with(vec![
        step(list_prefix, "200 OK", "[]"),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            &volume_json("other", "3.12"),
        ),
    ]);
    assert!(matches!(
        remove_venv(&engine, "shop").await,
        Err(ContainerError::NotOurs(_))
    ));
    assert_eq!(server.await.unwrap().len(), 2, "never deleted");
}
