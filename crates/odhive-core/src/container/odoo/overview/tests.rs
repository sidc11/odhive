use serde_json::{Value, json};

use super::*;
use crate::container::fake::{engine_with, step};

fn labels(project: &str, instance: Option<&str>) -> Value {
    let mut l = json!({
        "io.odhive.managed": "true",
        "io.odhive.role": "odoo",
        "io.odhive.project": project,
        "io.odhive.odoo-major": "19",
    });
    if let Some(i) = instance {
        l["io.odhive.instance"] = json!(i);
    }
    l
}

fn listed(project: &str, instance: Option<&str>, state: &str) -> Value {
    let name = match instance {
        Some(i) => format!("odhive-odoo-{project}-{i}"),
        None => format!("odhive-odoo-{project}_tool"),
    };
    json!({
        "Id": format!("id-{name}"), "Names": [format!("/{name}")], "State": state,
        "Image": "localhost/odhive-odoo:19-abc", "Labels": labels(project, instance),
        "Ports": [],
    })
}

fn inspected(project: &str, instance: Option<&str>, state: &str) -> String {
    let l = listed(project, instance, state);
    json!({
        "Id": l["Id"], "Name": l["Names"][0], "State": { "Status": state },
        "Config": { "Image": l["Image"], "Labels": l["Labels"] }, "HostConfig": {},
    })
    .to_string()
}

fn venv(project: &str, name: &str) -> Value {
    json!({ "Name": name, "Labels": {
        "io.odhive.managed": "true", "io.odhive.role": "odoo",
        "io.odhive.project": project, "io.odhive.odoo-major": "20", "io.odhive.python": "3.13",
    } })
}

#[test]
fn volumes_are_ours_only_and_named_for_their_project() {
    let body = json!({ "Volumes": [
        venv("shop", "odhive-odoo-shop-venv"),
        venv("shop", "odhive-odoo-other-venv"),
        venv("bad name", "odhive-odoo-bad name-venv"),
        { "Name": "odhive-pg-pg17-data",
          "Labels": { "io.odhive.managed": "true", "io.odhive.role": "postgres" } },
        { "Name": "odhive-odoo-x-venv", "Labels": { "io.odhive.project": "x" } },
        { "Name": "plain", "Labels": null },
    ] });
    let got = parse_volumes(body.to_string().as_bytes()).unwrap();
    assert_eq!(
        got,
        vec![OdooVenv {
            name: "odhive-odoo-shop-venv".into(),
            project: "shop".into(),
            odoo_major: Some(20),
            python: Some("3.13".into()),
        }]
    );
    assert!(
        parse_volumes(br#"{"Volumes":null}"#).unwrap().is_empty(),
        "Docker sends null for none"
    );
    assert!(parse_volumes(b"[]").is_err());
}

#[test]
fn containers_and_volumes_group_by_project_tool_last() {
    let list = json!([
        listed("shop", None, "exited"),
        listed("shop", Some("main"), "running"),
        listed("blog", Some("a"), "exited"),
    ]);
    let containers = crate::container::odoo::parse_list(list.to_string().as_bytes()).unwrap();
    let venvs = parse_volumes(
        json!({ "Volumes": [venv("shop", "odhive-odoo-shop-venv"), venv("crm", "odhive-odoo-crm-venv")] })
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let got = group(containers, venvs);
    let names: Vec<&str> = got.iter().map(|p| p.project.as_str()).collect();
    assert_eq!(names, ["blog", "crm", "shop"]);
    assert_eq!(got[0].odoo_major, Some(19), "from the container");
    assert!(got[0].venv.is_none() && got[0].python.is_none());
    assert!(got[1].containers.is_empty());
    assert_eq!(got[1].python.as_deref(), Some("3.13"));
    let shop = &got[2];
    assert_eq!(shop.odoo_major, Some(20), "the venv volume wins");
    let cnames: Vec<&str> = shop.containers.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(cnames, ["odhive-odoo-shop-main", "odhive-odoo-shop_tool"]);
    assert_eq!(shop.running().len(), 1);
}

const LIST: &str = "GET /v1.41/containers/json?all=1&filters=";

#[tokio::test]
async fn overview_asks_for_our_containers_and_volumes() {
    let (_d, engine, server) = engine_with(vec![
        step(
            LIST,
            "200 OK",
            &json!([listed("shop", Some("main"), "exited")]).to_string(),
        ),
        step(
            "GET /v1.41/volumes?filters=",
            "200 OK",
            &json!({ "Volumes": [venv("shop", "odhive-odoo-shop-venv")] }).to_string(),
        ),
    ]);
    let got = overview(&engine).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].containers.len(), 1);
    assert!(got[0].venv.is_some());
    let seen = server.await.unwrap();
    assert!(seen[1].line.contains("io.odhive.managed%3Dtrue"));
}

#[tokio::test]
async fn removing_a_project_takes_its_containers_then_its_venv() {
    let all = json!([
        listed("shop", Some("main"), "exited"),
        listed("shop", None, "exited"),
        listed("blog", Some("a"), "running"),
    ]);
    let (_d, engine, server) = engine_with(vec![
        step(LIST, "200 OK", &all.to_string()),
        step(
            "GET /v1.41/containers/odhive-odoo-shop-main/json",
            "200 OK",
            &inspected("shop", Some("main"), "exited"),
        ),
        step(
            "DELETE /v1.41/containers/id-odhive-odoo-shop-main",
            "204 No Content",
            "",
        ),
        step(
            "GET /v1.41/containers/odhive-odoo-shop_tool/json",
            "200 OK",
            &inspected("shop", None, "exited"),
        ),
        step(
            "DELETE /v1.41/containers/id-odhive-odoo-shop_tool",
            "204 No Content",
            "",
        ),
        step(
            LIST,
            "200 OK",
            &json!([listed("blog", Some("a"), "running")]).to_string(),
        ),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            &venv("shop", "odhive-odoo-shop-venv").to_string(),
        ),
        step(
            "DELETE /v1.41/volumes/odhive-odoo-shop-venv",
            "204 No Content",
            "",
        ),
    ]);
    let got = remove_project(&engine, "shop").await.unwrap();
    assert_eq!(
        got,
        RemovedOdoo {
            containers: vec![
                "odhive-odoo-shop-main".into(),
                "odhive-odoo-shop_tool".into()
            ],
            venv: true,
        }
    );
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 8);
    assert!(
        seen.iter().all(|s| !s.line.contains("blog")),
        "another project's container is never touched"
    );
}

#[tokio::test]
async fn nothing_to_remove_is_fine_and_a_busy_tool_container_refuses() {
    let (_d, engine, server) = engine_with(vec![
        step(LIST, "200 OK", "[]"),
        step(LIST, "200 OK", "[]"),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "404 Not Found",
            r#"{"message":"no such volume"}"#,
        ),
    ]);
    assert_eq!(
        remove_project(&engine, "shop").await.unwrap(),
        RemovedOdoo::default()
    );
    assert_eq!(server.await.unwrap().len(), 3);

    let (_d, engine, server) = engine_with(vec![step(
        LIST,
        "200 OK",
        &json!([
            listed("shop", Some("main"), "exited"),
            listed("shop", None, "running")
        ])
        .to_string(),
    )]);
    assert!(matches!(
        remove_project(&engine, "shop").await,
        Err(ContainerError::Invalid(m)) if m.contains("odhive-odoo-shop_tool")
    ));
    assert_eq!(server.await.unwrap().len(), 1, "nothing removed");

    let (_d, engine, server) = engine_with(vec![]);
    assert!(matches!(
        remove_project(&engine, "../x").await,
        Err(ContainerError::Invalid(_))
    ));
    assert!(server.await.unwrap().is_empty());
}
