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

/// Each argument of an offered MCP tool is one parameter or body field of
/// its API operation: same name, place and type, the same choices, required
/// when the API requires it. No argument the API doesn't have; every API
/// parameter not offered is withheld on purpose.
#[test]
fn every_mcp_argument_is_an_api_parameter() {
    use odhive_core::mcp::call::{Place, SPECS};
    let doc = serde_json::to_value(odhive_server::api::openapi()).expect("json");
    for spec in SPECS {
        let tool = odhive_core::mcp::find(spec.name).expect("tool");
        let path = format!("/api/v1{}", tool.path);
        let op = &doc["paths"][&path][tool.method.as_str()];
        let api = op["parameters"].as_array().cloned().unwrap_or_default();
        let body = &op["requestBody"]["content"]["application/json"]["schema"];
        assert_eq!(
            spec.body,
            body.is_object(),
            "{}: the API's request body",
            spec.name
        );
        let body = resolve(&doc, body);
        let fields = body["properties"].as_object().cloned().unwrap_or_default();
        if spec.body {
            assert_eq!(body["additionalProperties"], false, "{}", spec.name);
        }
        if let Some(from) = spec.typed_confirm {
            assert!(
                fields.contains_key("confirm")
                    && body["required"]
                        .as_array()
                        .is_some_and(|r| r.iter().any(|n| n == "confirm")),
                "{}: the API has no typed confirmation",
                spec.name
            );
            assert!(
                api.iter().any(|a| a["name"] == from && a["in"] == "path"),
                "{}: typed confirmation from {from}",
                spec.name
            );
        }
        assert_eq!(
            api.len() + fields.len(),
            spec.params.len() + spec.withheld.len() + usize::from(spec.typed_confirm.is_some()),
            "{}: the API has {} parameters and {} body fields",
            spec.name,
            api.len(),
            fields.len()
        );
        for w in spec.withheld {
            assert!(
                api.iter().any(|a| a["name"] == *w) || fields.contains_key(*w),
                "{}: withheld {w} is not an API parameter",
                spec.name
            );
            assert!(
                spec.params.iter().all(|p| p.api != *w),
                "{}: {w} offered and withheld",
                spec.name
            );
        }
        for p in spec.params {
            let at = format!("{}.{}", spec.name, p.arg);
            let (schema, required) = if p.place == Place::Body {
                let schema = fields
                    .get(p.api)
                    .unwrap_or_else(|| panic!("{at}: no body field {}", p.api));
                let required = body["required"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|n| n == p.api));
                (resolve(&doc, schema), required)
            } else {
                let found = api
                    .iter()
                    .find(|a| a["name"] == p.api && a["in"] == p.place.as_str())
                    .unwrap_or_else(|| panic!("{at}: no {} parameter {}", p.place.as_str(), p.api));
                (found["schema"].clone(), found["required"] == true)
            };
            if required {
                assert!(p.required, "{at} is required by the API");
            }
            check_kind(&doc, &at, p.kind, &schema);
        }
    }
}

/// A schema with a `$ref` followed.
/// Each MCP resource is one documented `GET`: its URI variables are the
/// operation's path parameters, it takes no other required parameter, and
/// the part of the answer it returns is in the response schema.
#[test]
fn every_mcp_resource_reads_a_documented_operation() {
    use odhive_core::mcp::resource::RESOURCES;
    let doc = serde_json::to_value(odhive_server::api::openapi()).expect("json");
    for spec in RESOURCES {
        let path = format!("/api/v1{}", spec.path);
        let op = &doc["paths"][&path]["get"];
        assert!(
            op.is_object(),
            "{}: GET {path} not an API operation",
            spec.name
        );
        let params = op["parameters"].as_array().cloned().unwrap_or_default();
        let in_path: Vec<&str> = params
            .iter()
            .filter(|p| p["in"] == "path")
            .filter_map(|p| p["name"].as_str())
            .collect();
        let vars: Vec<&str> = spec.vars.iter().map(|(_, api)| *api).collect();
        assert_eq!(in_path, vars, "{}", spec.name);
        assert!(
            params
                .iter()
                .all(|p| p["in"] == "path" || p["required"] != true),
            "{}: a required query parameter",
            spec.name
        );
        let ok = resolve(
            &doc,
            &op["responses"]["200"]["content"]["application/json"]["schema"],
        );
        assert!(ok.is_object(), "{}: no JSON answer", spec.name);
        if let Some(pick) = spec.pick {
            let field = pick.trim_start_matches('/');
            assert!(
                ok["properties"][field].is_object(),
                "{}: {field} not in the answer",
                spec.name
            );
        }
    }
    // The prompt's read is the tracebacks resource's operation.
    let r = odhive_core::mcp::resource::last_traceback_request("p", "i");
    assert!(r.path.starts_with("/projects/p/instances/i/tracebacks?"));
}

/// Prompt-injection safety: no MCP tool or resource reaches an operation
/// that opens a file, reads or changes options or settings, answers the
/// auto-fix, hands out raw mail, HTML or attachments, or downloads a
/// backup; and no tool's operation takes a path, command, SQL or Python.
#[test]
fn no_mcp_tool_reaches_an_operation_that_runs_or_opens_something() {
    use odhive_core::mcp::resource::RESOURCES;
    use odhive_core::mcp::{Method, TOOLS};
    let doc = serde_json::to_value(odhive_server::api::openapi()).expect("json");
    let forbidden = [
        ("post", "/projects/{name}/open-file"),
        ("post", "/projects/{name}/instances/{id}/fix/confirm"),
        ("post", "/projects/{name}/instances/{id}/fix/decline"),
        ("get", "/projects/{name}/instances/{id}/settings"),
        ("put", "/projects/{name}/instances/{id}/settings"),
        ("get", "/projects/{name}/options"),
        ("put", "/projects/{name}/options"),
        ("post", "/projects/{name}/options/preview"),
        ("post", "/projects/{name}/options/reveal"),
        ("post", "/projects/{name}/options/import"),
        ("put", "/projects/{name}/odoo-runtime"),
        ("put", "/containers/settings"),
        ("put", "/projects/{name}/mail-settings"),
        ("put", "/projects/{name}/backup-settings"),
        ("get", "/projects/{name}/backups/{file}"),
        ("get", "/projects/{name}/mail/{id}/html"),
        ("get", "/projects/{name}/mail/{id}/raw"),
        ("get", "/projects/{name}/mail/{id}/attachments/{index}"),
    ];
    let reached: Vec<(&str, &str)> = TOOLS
        .iter()
        .map(|t| (t.method.as_str(), t.path))
        .chain(RESOURCES.iter().map(|r| (Method::Get.as_str(), r.path)))
        .collect();
    for (method, path) in forbidden {
        assert!(
            doc["paths"][format!("/api/v1{path}")][method].is_object(),
            "{method} {path} is not an operation any more; update this list"
        );
        assert!(
            !reached.contains(&(method, path)),
            "an MCP tool or resource reaches {method} {path}"
        );
    }
    let risky = [
        "path",
        "file",
        "files",
        "command",
        "cmd",
        "shell",
        "args",
        "extra_args",
        "sql",
        "code",
        "python",
        "script",
        "env",
        "environment",
        "addons_path",
        "url",
    ];
    for tool in TOOLS {
        let op = &doc["paths"][format!("/api/v1{}", tool.path)][tool.method.as_str()];
        let params = op["parameters"].as_array().cloned().unwrap_or_default();
        for p in &params {
            let name = p["name"].as_str().unwrap_or_default();
            assert!(!risky.contains(&name), "{}: parameter {name}", tool.name);
        }
        let body = &op["requestBody"]["content"]["application/json"]["schema"];
        if body.is_object() {
            let body = resolve(&doc, body);
            for name in body["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, _)| k)
            {
                assert!(
                    !risky.contains(&name.as_str()),
                    "{}: field {name}",
                    tool.name
                );
            }
        }
    }
}

fn resolve(doc: &serde_json::Value, schema: &serde_json::Value) -> serde_json::Value {
    match schema["$ref"].as_str() {
        Some(r) => {
            let name = r.trim_start_matches("#/components/schemas/");
            doc["components"]["schemas"][name].clone()
        }
        None => schema.clone(),
    }
}

/// The API's schema has the argument's type.
fn check_kind(
    doc: &serde_json::Value,
    at: &str,
    kind: odhive_core::mcp::call::Kind,
    schema: &serde_json::Value,
) {
    use odhive_core::mcp::call::{Kind, SCOPE_KINDS};
    let types = |t: &str| {
        schema["type"] == t
            || schema["type"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == t))
    };
    match kind {
        Kind::Text => assert!(types("string"), "{at}: {schema}"),
        Kind::Count => {
            assert!(types("integer"), "{at}: {schema}");
            assert_eq!(schema["minimum"], 0, "{at}");
        }
        Kind::OneOf(words) => {
            // An optional enum is `oneOf: [{$ref}, {type: null}]`.
            let schema = schema["oneOf"]
                .as_array()
                .and_then(|a| a.iter().find(|v| v["$ref"].is_string()))
                .map_or_else(|| schema.clone(), |r| resolve(doc, r));
            assert_eq!(schema["enum"], serde_json::json!(words), "{at}");
        }
        Kind::Flag => assert!(types("boolean"), "{at}: {schema}"),
        Kind::Names => {
            assert!(types("array"), "{at}: {schema}");
            assert_eq!(schema["items"]["type"], "string", "{at}");
        }
        Kind::TestScope => {
            let api = schema["oneOf"].as_array().expect("Scope is a oneOf");
            assert_eq!(api.len(), SCOPE_KINDS.len(), "{at}: scope kinds");
            for (name, fields) in SCOPE_KINDS {
                let variant = api
                    .iter()
                    .find(|v| v["properties"]["kind"]["enum"] == serde_json::json!([name]))
                    .unwrap_or_else(|| panic!("{at}: no scope kind {name}"));
                let props = variant["properties"].as_object().expect("properties");
                assert_eq!(props.len(), fields.len() + 1, "{at}: {name} fields");
                for (field, kind) in *fields {
                    let f = props
                        .get(*field)
                        .unwrap_or_else(|| panic!("{at}: {name}.{field}"));
                    check_kind(
                        doc,
                        &format!("{at}.{name}.{field}"),
                        *kind,
                        &resolve(doc, f),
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
