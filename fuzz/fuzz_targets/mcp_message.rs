//! Fuzzes what an MCP client's JSON-RPC message reaches in OdHive: the
//! `initialize` fields, a tool call's name and arguments turned into the one
//! service request it stands for, a resource URI, a prompt's arguments, the
//! confirmation text the developer reads and the AI activity entry. Any
//! message must be handled without panicking; a request it builds may only
//! name plain path segments, shown text holds no control or invisible
//! character, and no value under a secret name is kept unmasked.
#![no_main]

use libfuzzer_sys::fuzz_target;
use odhive_core::mcp::audit::{
    MAX_ARGUMENTS, McpActivityKind, McpActivityLog, McpActivityReport, McpOutcome, is_secret_name,
    masked_arguments,
};
use odhive_core::mcp::call::{MAX_TEXT, confirm_details, confirm_message, offered_spec, request};
use odhive_core::mcp::resource::{fix_traceback_target, resolve};
use odhive_core::mcp::{MAX_CLIENT_NAME, PROTOCOL_VERSIONS, TOOLS, client_label, negotiate};
use serde_json::Value;

const MASK: &str = "********";

fuzz_target!(|data: &[u8]| {
    // The activity report the CLI posts to the service is JSON too.
    if let Ok(report) = serde_json::from_slice::<McpActivityReport>(data) {
        record(&report);
    }
    let Ok(msg) = serde_json::from_slice::<Value>(data) else {
        return;
    };
    let params = msg.get("params").unwrap_or(&Value::Null);
    let method = msg
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();

    let requested = params["protocolVersion"].as_str().unwrap_or_default();
    assert!(PROTOCOL_VERSIONS.contains(&negotiate(requested)));
    let client = client_label(params["clientInfo"]["name"].as_str().unwrap_or_default());
    assert!(!client.is_empty() && client.chars().count() <= MAX_CLIENT_NAME);
    assert!(shown_clean(&client));

    let name = params["name"].as_str().unwrap_or(method);
    let arguments = params.get("arguments");
    // The named tool, or every tool when the message names none.
    let tools: Vec<_> = match offered_spec(name) {
        Some(t) => vec![t],
        None => TOOLS.iter().filter_map(|t| offered_spec(t.name)).collect(),
    };
    for (tool, spec) in tools {
        let Ok(req) = request(tool, spec, arguments) else {
            continue;
        };
        let (path, query) = req.path.split_once('?').unwrap_or((&req.path, ""));
        assert!(path.starts_with('/'));
        assert!(
            !path.contains("{") && !path.contains("}"),
            "unfilled {path}"
        );
        for segment in path.split('/').skip(1) {
            assert!(!segment.is_empty() && segment != "." && segment != "..");
            assert!(!segment.starts_with('.'), "{path}");
        }
        assert!(query.bytes().all(|b| b.is_ascii_graphic() && b != b'#'));
        for (arg, shown) in confirm_details(spec, arguments) {
            assert!(spec.params.iter().any(|p| p.arg == arg));
            assert!(shown.chars().count() <= MAX_TEXT + 1);
            assert!(shown_clean(&shown));
        }
        let text = confirm_message(&client, tool, spec, arguments);
        assert!(text.lines().all(shown_clean));
    }

    if let Some(uri) = params["uri"].as_str() {
        if let Ok((_, req)) = resolve(uri) {
            assert!(req.path.starts_with('/'));
            assert!(
                req.path
                    .split('/')
                    .skip(1)
                    .all(|s| !s.is_empty() && !s.starts_with('.'))
            );
        }
    }
    if let Ok((project, instance)) = fix_traceback_target(name, arguments) {
        for s in [project, instance] {
            assert!(!s.is_empty() && !s.starts_with('.') && !s.contains('/'));
        }
    }

    let (kept, more) = masked_arguments(arguments);
    assert!(kept.len() <= MAX_ARGUMENTS);
    if let Some(Value::Object(map)) = arguments {
        assert_eq!(kept.len() + more, map.len());
        for ((key, value), detail) in map.iter().zip(&kept) {
            if is_secret_name(key) {
                assert_eq!(detail.value, MASK);
            } else if !value.is_object() && !value.is_array() && value.as_str() != Some(MASK) {
                assert_ne!(detail.value, MASK);
            }
        }
    }
    record(&McpActivityReport {
        client: client.clone(),
        kind: McpActivityKind::Tool,
        name: name.to_owned(),
        arguments: arguments.cloned(),
        outcome: McpOutcome::Failed,
        asked: false,
        detail: Some(String::from_utf8_lossy(data).into_owned()),
    });
});

/// Records `report` and checks the entry kept.
fn record(report: &McpActivityReport) {
    let entry = McpActivityLog::default().record(0, report);
    assert!(!entry.client.is_empty() && shown_clean(&entry.client));
    assert!(!entry.name.is_empty() && shown_clean(&entry.name));
    for a in &entry.arguments {
        assert!(shown_clean(&a.name) && shown_clean(&a.value));
    }
    let Some(detail) = &entry.detail else {
        return;
    };
    assert!(shown_clean(detail));
    // A secret the detail quotes as given is masked. (Only plain secrets
    // are checked: cleaning may join text around an invisible character.)
    let mut secrets = Vec::new();
    secret_strings(
        report.arguments.as_ref().unwrap_or(&Value::Null),
        false,
        &mut secrets,
    );
    let raw = report.detail.as_deref().unwrap_or_default();
    if !shown_clean(raw) {
        return;
    }
    for s in secrets {
        if s.chars().all(|c| c.is_ascii_alphanumeric()) && !s.is_empty() && raw.contains(&s) {
            // The message names the secret's length only: a failing run's
            // output must not show it either.
            let kept = detail.contains(&s);
            assert!(
                !kept,
                "a secret of {} characters kept in the detail",
                s.len()
            );
        }
    }
}

/// Values under a secret name in `value`, anywhere below `key`.
fn secret_strings(value: &Value, secret: bool, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                secret_strings(v, secret || is_secret_name(k), out);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| secret_strings(v, secret, out)),
        Value::String(s) if secret => out.push(s.clone()),
        Value::Number(n) if secret => out.push(n.to_string()),
        _ => {}
    }
}

/// No control or invisible formatting character.
fn shown_clean(text: &str) -> bool {
    !text.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{00AD}'
                    | '\u{061C}'
                    | '\u{180E}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{2066}'..='\u{206F}'
                    | '\u{FEFF}'
                    | '\u{FFF9}'..='\u{FFFB}'
            )
    })
}
