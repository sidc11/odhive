//! `/mcp/confirmations`: MCP confirmations waiting for the developer in
//! OdHive, for AI tools without MCP elicitation.

use axum::http::StatusCode;
use odhive_core::mcp::TOOLS;
use serde_json::{Value, json};

mod common;
use common::Env;

const ASKS: &str = "/api/v1/mcp/confirmations";

fn drop_shop() -> Value {
    json!({"client": "cursor\u{202e}", "tool": "delete_database",
           "arguments": {"project": "shop", "database": "shop_main"}})
}

#[tokio::test]
async fn an_ask_waits_for_the_developer_and_takes_one_answer() {
    let env = Env::new();
    let api = env.app();

    let (status, list) = api.get(ASKS).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list, json!([]));

    let (status, ask) = api.post(ASKS, Some(drop_shop())).await;
    assert_eq!(status, StatusCode::CREATED, "{ask}");
    let id = ask["id"].as_str().expect("id").to_owned();
    assert_eq!(ask["client"], "cursor");
    assert_eq!(ask["tool"], "delete_database");
    assert_eq!(ask["level"], "delete");
    assert_eq!(ask["deletes"], true);
    assert_eq!(ask["state"], "waiting");
    assert_eq!(
        ask["details"],
        json!([{"name": "project", "value": "shop"},
               {"name": "database", "value": "shop_main"}])
    );
    assert!(ask["expires_in_secs"].as_u64().is_some_and(|s| s > 100));

    let (_, list) = api.get(ASKS).await;
    assert_eq!(list.as_array().map(Vec::len), Some(1), "{list}");
    assert_eq!(list[0]["id"], id.as_str());

    let one = format!("{ASKS}/{id}");
    let (status, read) = api.get(&one).await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["state"], "waiting");

    let (status, answered) = api
        .post(&format!("{one}/answer"), Some(json!({"allow": true})))
        .await;
    assert_eq!(status, StatusCode::OK, "{answered}");
    assert_eq!(answered["state"], "allowed");
    let (_, read) = api.get(&one).await;
    assert_eq!(read["state"], "allowed", "odhive mcp reads the yes");
    let (_, list) = api.get(ASKS).await;
    assert_eq!(list, json!([]), "no longer waiting");

    let (status, again) = api
        .post(&format!("{one}/answer"), Some(json!({"allow": false})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    assert_eq!(again["error"], "ask_not_waiting");
    let (status, late) = api.delete(&one).await;
    assert_eq!(status, StatusCode::CONFLICT, "{late}");
    let (_, read) = api.get(&one).await;
    assert_eq!(read["state"], "allowed", "an answer can't be changed");
}

#[tokio::test]
async fn a_withdrawn_or_denied_ask_runs_nothing() {
    let env = Env::new();
    let api = env.app();

    let (_, a) = api.post(ASKS, Some(drop_shop())).await;
    let a = format!("{ASKS}/{}", a["id"].as_str().expect("id"));
    let (status, gone) = api.delete(&a).await;
    assert_eq!(status, StatusCode::OK, "{gone}");
    assert_eq!(gone["state"], "withdrawn");
    let (status, late) = api
        .post(&format!("{a}/answer"), Some(json!({"allow": true})))
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "no yes once withdrawn: {late}"
    );

    let (_, b) = api.post(ASKS, Some(drop_shop())).await;
    let b = format!("{ASKS}/{}", b["id"].as_str().expect("id"));
    let (status, no) = api
        .post(&format!("{b}/answer"), Some(json!({"allow": false})))
        .await;
    assert_eq!(status, StatusCode::OK, "{no}");
    assert_eq!(no["state"], "denied");
}

#[tokio::test]
async fn bad_asks_and_answers_are_refused() {
    let env = Env::new();
    let api = env.app();

    for (body, code) in [
        (json!({"client": "c", "tool": "nope"}), "unknown_tool"),
        (
            json!({"client": "c", "tool": "list_projects", "arguments": {}}),
            "unknown_tool",
        ),
        (
            json!({"client": "c", "tool": "delete_database",
                   "arguments": {"project": "../x", "database": "d"}}),
            "invalid_arguments",
        ),
        (
            json!({"client": "c", "tool": "delete_database",
                   "arguments": {"project": "shop", "database": "d", "confirm": "d"}}),
            "invalid_arguments",
        ),
        (
            json!({"client": "c", "tool": "restore_snapshot",
                   "arguments": {"project": "shop"}}),
            "invalid_arguments",
        ),
    ] {
        let (status, err) = api.post(ASKS, Some(body.clone())).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {err}");
        assert_eq!(err["error"], code, "{body}");
    }
    let (status, err) = api
        .post(
            ASKS,
            Some(json!({"client": "c", "tool": "delete_snapshot", "extra": 1})),
        )
        .await;
    assert!(status.is_client_error(), "unknown fields refused: {err}");
    let (_, list) = api.get(ASKS).await;
    assert_eq!(list, json!([]), "nothing kept from a refusal");

    for id in ["nope", "..", &"0".repeat(32), &"A".repeat(32)] {
        let (status, err) = api.get(&format!("{ASKS}/{id}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{id}: {err}");
        let (status, _) = api
            .post(&format!("{ASKS}/{id}/answer"), Some(json!({"allow": true})))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{id}");
    }

    let (_, a) = api.post(ASKS, Some(drop_shop())).await;
    let a = format!("{ASKS}/{}/answer", a["id"].as_str().expect("id"));
    for body in [
        json!({}),
        json!({"allow": "yes"}),
        json!({"allow": true, "x": 1}),
    ] {
        let (status, err) = api.post(&a, Some(body.clone())).await;
        assert!(status.is_client_error(), "{body}: {err}");
    }

    for _ in 1..odhive_core::mcp::ask::MAX_WAITING {
        let (status, _) = api.post(ASKS, Some(drop_shop())).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let (status, err) = api.post(ASKS, Some(drop_shop())).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{err}");
}

#[test]
fn no_mcp_tool_reaches_the_confirmations() {
    // An AI tool must never answer its own confirmation.
    for tool in TOOLS {
        assert!(!tool.path.starts_with("/mcp"), "{}", tool.name);
    }
}
