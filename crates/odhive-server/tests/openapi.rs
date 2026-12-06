//! The OpenAPI document committed for the web UI (`web/src/lib/api/openapi.json`,
//! source of its TypeScript types) must match the server.
//!
//! After changing the API run `pnpm --dir web api:gen` (or this test with
//! `ODHIVE_UPDATE_OPENAPI=1`, then `pnpm --dir web api:types`).

use std::path::PathBuf;

#[test]
fn committed_document_is_up_to_date() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/src/lib/api/openapi.json");
    let current = odhive_server::api::openapi()
        .to_pretty_json()
        .expect("serializes")
        + "\n";
    if std::env::var_os("ODHIVE_UPDATE_OPENAPI").is_some() {
        std::fs::write(&file, &current).expect("write");
        return;
    }
    let committed = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(
        committed == current,
        "{} is out of date; run `pnpm --dir web api:gen`",
        file.display()
    );
}

/// Each MCP tool is one existing, documented service operation (no new
/// logic in the MCP layer).
#[test]
fn every_mcp_tool_calls_a_documented_operation() {
    let doc = serde_json::to_value(odhive_server::api::openapi()).expect("json");
    for tool in odhive_core::mcp::TOOLS {
        let path = format!("/api/v1{}", tool.path);
        assert!(
            doc["paths"][&path][tool.method.as_str()].is_object(),
            "{}: {} {path} is not an API operation",
            tool.name,
            tool.method.as_str()
        );
    }
}

/// Each argument of an offered MCP tool is one parameter of its API
/// operation: same name, place and type, the same choices, required when
/// the API requires it. No argument the API doesn't have.
#[test]
fn every_mcp_argument_is_an_api_parameter() {
    use odhive_core::mcp::call::{Kind, SPECS};
    let doc = serde_json::to_value(odhive_server::api::openapi()).expect("json");
    for spec in SPECS {
        let tool = odhive_core::mcp::find(spec.name).expect("tool");
        let path = format!("/api/v1{}", tool.path);
        let op = &doc["paths"][&path][tool.method.as_str()];
        let api = op["parameters"].as_array().cloned().unwrap_or_default();
        assert_eq!(
            api.len(),
            spec.params.len(),
            "{}: the API has {} parameters",
            spec.name,
            api.len()
        );
        for p in spec.params {
            let found = api
                .iter()
                .find(|a| a["name"] == p.api && a["in"] == p.place.as_str())
                .unwrap_or_else(|| {
                    panic!(
                        "{}.{}: no {} parameter {}",
                        spec.name,
                        p.arg,
                        p.place.as_str(),
                        p.api
                    )
                });
            if found["required"] == true {
                assert!(p.required, "{}.{} is required by the API", spec.name, p.arg);
            }
            let schema = &found["schema"];
            match p.kind {
                Kind::Text => assert_eq!(schema["type"], "string", "{}.{}", spec.name, p.arg),
                Kind::Count => {
                    assert_eq!(schema["type"], "integer", "{}.{}", spec.name, p.arg);
                    assert_eq!(schema["minimum"], 0, "{}.{}", spec.name, p.arg);
                }
                Kind::OneOf(words) => {
                    assert_eq!(
                        schema["enum"],
                        serde_json::json!(words),
                        "{}.{}",
                        spec.name,
                        p.arg
                    );
                }
            }
        }
    }
}

#[test]
fn every_operation_is_documented() {
    let doc = serde_json::to_value(odhive_server::api::openapi()).expect("json");
    let mut ids = Vec::new();
    for (path, item) in doc["paths"].as_object().expect("paths") {
        assert!(path.starts_with("/api/v1/"), "{path}");
        for (method, op) in item.as_object().expect("item") {
            let id = op["operationId"].as_str().expect("operationId");
            ids.push(id.to_owned());
            assert!(op["summary"].is_string(), "{method} {path}: no summary");
            for (code, resp) in op["responses"].as_object().expect("responses") {
                assert!(
                    resp["description"].is_string(),
                    "{method} {path} {code}: no description"
                );
            }
        }
    }
    let n = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n, "operation ids must be unique");
}
