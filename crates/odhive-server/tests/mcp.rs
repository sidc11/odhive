//! `/mcp/confirmations`: MCP confirmations waiting for the developer in
//! OdHive, for AI tools without MCP elicitation; `/mcp/activity`: the audit
//! of AI tool calls; `/mcp/access`: Disconnect all.

use axum::http::StatusCode;
use odhive_core::config::GlobalConfig;
use odhive_core::mcp::TOOLS;
use serde_json::{Value, json};

mod common;
use common::Env;

const ASKS: &str = "/api/v1/mcp/confirmations";
const ACTIVITY: &str = "/api/v1/mcp/activity";
const ACCESS: &str = "/api/v1/mcp/access";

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

#[tokio::test]
async fn every_reported_call_is_kept_with_secrets_masked() {
    let env = Env::new();
    let api = env.app();

    let (status, list) = api.get(ACTIVITY).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list, json!([]));

    let (status, first) = api
        .post(
            ACTIVITY,
            Some(json!({
                "client": "claude-code\u{202e}", "kind": "tool", "name": "snapshot",
                "arguments": {"project": "shop", "database": "shop_main",
                              "db_password": "hunter2", "extra": {"token": "s3cr3t"}},
                "outcome": "failed", "asked": true,
                "detail": "could not log in with hunter2 (db_error)"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["client"], "claude-code");
    assert_eq!(first["outcome"], "failed");
    assert_eq!(first["asked"], true);
    assert!(first["at"].as_u64().is_some_and(|t| t > 1_700_000_000));
    let (status, second) = api
        .post(
            ACTIVITY,
            Some(
                json!({"client": "cursor", "kind": "resource", "name": "odoo_conf",
                        "arguments": {"uri": "odhive://projects/shop/odoo.conf"},
                        "outcome": "done"}),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{second}");

    let (_, list) = api.get(ACTIVITY).await;
    let text = list.to_string();
    // Failure messages name the check only, never the secret value.
    let kept = ["hunter2", "s3cr3t"]
        .iter()
        .filter(|s| text.contains(*s))
        .count();
    assert_eq!(kept, 0, "a secret value was kept");
    assert_eq!(list.as_array().map(Vec::len), Some(2), "{list}");
    assert_eq!(list[0]["name"], "odoo_conf", "newest first");
    assert_eq!(list[1]["name"], "snapshot");
    assert_eq!(
        list[1]["detail"],
        "could not log in with ******** (db_error)"
    );
    let password = list[1]["arguments"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"] == "db_password"))
        .expect("listed");
    assert_eq!(password["value"], "********");

    let seq = list[1]["seq"].as_u64().expect("seq");
    let (_, newer) = api.get(&format!("{ACTIVITY}?after={seq}")).await;
    assert_eq!(newer.as_array().map(Vec::len), Some(1), "{newer}");
    let (_, one) = api.get(&format!("{ACTIVITY}?limit=1")).await;
    assert_eq!(one[0]["name"], "odoo_conf");

    let (status, _) = api.delete(ACTIVITY).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, list) = api.get(ACTIVITY).await;
    assert_eq!(list, json!([]));
}

#[tokio::test]
async fn bad_activity_reports_and_queries_are_refused() {
    let env = Env::new();
    let api = env.app();
    for bad in [
        json!({"client": "c", "kind": "tool", "name": "x", "outcome": "done", "seq": 9}),
        json!({"client": "c", "kind": "shell", "name": "x", "outcome": "done"}),
        json!({"client": "c", "kind": "tool", "name": "x", "outcome": "fine"}),
        json!({"kind": "tool", "name": "x", "outcome": "done"}),
    ] {
        let (status, err) = api.post(ACTIVITY, Some(bad.clone())).await;
        assert!(status.is_client_error(), "{bad} → {status} {err}");
    }
    for q in ["limit=0", "limit=501", "limit=x", "after=-1", "since=1"] {
        let (status, err) = api.get(&format!("{ACTIVITY}?{q}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{q}: {err}");
    }
    let (_, list) = api.get(ACTIVITY).await;
    assert_eq!(list, json!([]), "nothing kept");
}

#[tokio::test]
async fn disconnect_all_turns_ai_access_off_and_denies_waiting_asks() {
    let env = Env::new();
    let api = env.app();

    let (status, access) = api.get(ACCESS).await;
    assert_eq!(status, StatusCode::OK, "{access}");
    assert_eq!(
        access,
        json!({"enabled": true, "level": "read", "confirm_from": "change"})
    );

    let (_, ask) = api.post(ASKS, Some(drop_shop())).await;
    let one = format!("{ASKS}/{}", ask["id"].as_str().expect("id"));

    let (status, off) = api.post(&format!("{ACCESS}/disconnect"), None).await;
    assert_eq!(status, StatusCode::OK, "{off}");
    assert_eq!(off["enabled"], false);
    let cfg = GlobalConfig::load_or_default(&env.paths).expect("config");
    assert!(!cfg.mcp.enabled, "written to config.toml for odhive mcp");
    let (_, read) = api.get(&one).await;
    assert_eq!(read["state"], "denied", "the waiting question is a no");
    let (status, _) = api
        .post(&format!("{one}/answer"), Some(json!({"allow": true})))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "no yes after Disconnect all");

    let (_, access) = api.get(ACCESS).await;
    assert_eq!(access["enabled"], false);
    let (status, on) = api.post(&format!("{ACCESS}/connect"), None).await;
    assert_eq!(status, StatusCode::OK, "{on}");
    assert_eq!(on["enabled"], true);
    assert_eq!(on["level"], "read", "the level is unchanged");
    let cfg = GlobalConfig::load_or_default(&env.paths).expect("config");
    assert!(cfg.mcp.enabled);
}

#[test]
fn no_mcp_tool_reaches_the_activity_or_access() {
    // An AI tool must never turn itself back on or rewrite its own record.
    for tool in TOOLS {
        assert!(!tool.path.starts_with("/mcp"), "{}", tool.name);
    }
    for r in odhive_core::mcp::resource::RESOURCES {
        assert!(!r.path.starts_with("/mcp"), "{}", r.name);
    }
}

#[tokio::test]
async fn setup_steps_are_given_for_every_known_client_and_nothing_is_written() {
    use odhive_core::mcp::setup::McpClient;
    let env = Env::new();
    let api = env.app();
    let before = std::fs::read_dir(&env.paths.config_dir)
        .map(|d| d.count())
        .unwrap_or(0);

    let (status, list) = api.get("/api/v1/mcp/setup").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let list = list.as_array().expect("array");
    let ids: Vec<&str> = list.iter().filter_map(|s| s["client"].as_str()).collect();
    let known: Vec<&str> = McpClient::ALL.iter().map(|c| c.id()).collect();
    assert_eq!(ids, known);
    for s in list {
        let snippet = s["snippet"].as_str().expect("snippet");
        assert!(snippet.contains("\"mcp\""), "{s}");
        assert!(s["file"].as_str().is_some_and(|f| !f.is_empty()));
        assert!(s["steps"].as_array().is_some_and(|t| t.len() >= 3));
        assert!(["json", "toml"].contains(&s["format"].as_str().unwrap_or_default()));
    }
    let claude = &list[0];
    assert_eq!(claude["title"], "Claude Code");
    assert!(
        claude["command"]
            .as_str()
            .is_some_and(|c| c.starts_with("claude mcp add --scope user odhive -- ")),
        "{claude}"
    );
    assert_eq!(list[1]["command"], Value::Null, "Cursor has no command");

    let after = std::fs::read_dir(&env.paths.config_dir)
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(before, after, "reading the steps writes nothing");
}
