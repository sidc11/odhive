//! The window's pages come from the local service over HTTP, so whatever
//! Tauri lets them call is reachable by any script on those pages. The app
//! may only ever grant the Tauri parts it needs (updater, notifications,
//! window, tray): never shell, file system, process or any other plugin.
//! Adding one makes this test fail on purpose.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// Permission prefixes a capability may use.
const ALLOWED_PREFIXES: [&str; 4] = ["updater:", "notification:", "core:window:", "core:tray:"];

/// Tauri plugins the app may depend on.
const ALLOWED_PLUGINS: [&str; 3] = [
    "tauri-plugin-updater",
    "tauri-plugin-notification",
    "tauri-plugin-single-instance",
];

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_json(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// What is wrong with one capability file (empty when nothing).
fn problems(capability: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let permissions = capability["permissions"].as_array();
    for permission in permissions.into_iter().flatten() {
        let id = permission
            .as_str()
            .or_else(|| permission["identifier"].as_str())
            .unwrap_or_default();
        // App commands of our own have no `plugin:` prefix.
        let own_command = !id.is_empty() && !id.contains(':');
        if !own_command && !ALLOWED_PREFIXES.iter().any(|p| id.starts_with(p)) {
            problems.push(format!("permission {id:?} is not allowed"));
        }
    }
    if let Some(remote) = capability.get("remote") {
        for url in remote["urls"].as_array().into_iter().flatten() {
            let url = url.as_str().unwrap_or_default();
            let local = ["http://localhost:", "http://127.0.0.1:", "http://[::1]:"]
                .iter()
                .any(|p| url.starts_with(p));
            if !local {
                problems.push(format!("remote URL {url:?} is not the local service"));
            }
        }
    }
    if capability["platforms"]
        .as_array()
        .is_some_and(|p| p.iter().any(|p| p != "linux" && p != "macOS"))
    {
        problems.push("capability for a platform OdHive doesn't ship for".into());
    }
    problems
}

#[test]
fn capabilities_grant_only_the_allowed_permissions() {
    let mut files = 0;
    for entry in std::fs::read_dir(dir().join("capabilities")).unwrap() {
        let path = entry.unwrap().path();
        // Tauri also reads TOML capabilities; there must be none to miss.
        assert_eq!(
            path.extension().and_then(|e| e.to_str()),
            Some("json"),
            "{}: only JSON capability files are checked",
            path.display()
        );
        let found = problems(&read_json(&path));
        assert!(found.is_empty(), "{}: {found:?}", path.display());
        files += 1;
    }
    assert!(files > 0, "no capability file found");
}

#[test]
fn the_checker_refuses_dangerous_permissions() {
    for bad in [
        r#"{"permissions": ["shell:allow-execute"]}"#,
        r#"{"permissions": ["fs:default"]}"#,
        r#"{"permissions": ["process:allow-restart"]}"#,
        r#"{"permissions": ["opener:default"]}"#,
        r#"{"permissions": ["core:default"]}"#,
        r#"{"permissions": ["core:webview:allow-create-webview"]}"#,
        r#"{"permissions": [{"identifier": "shell:allow-spawn", "allow": []}]}"#,
        r#"{"permissions": [""]}"#,
        r#"{"remote": {"urls": ["https://*.example.com"]}, "permissions": []}"#,
        r#"{"platforms": ["windows"], "permissions": []}"#,
    ] {
        let capability: Value = serde_json::from_str(bad).unwrap();
        assert!(!problems(&capability).is_empty(), "{bad}");
    }
    let good: Value = serde_json::from_str(
        r#"{"remote": {"urls": ["http://localhost:*"]}, "permissions": ["notification:default", "check_for_updates"]}"#,
    )
    .unwrap();
    assert_eq!(problems(&good), Vec::<String>::new());
}

#[test]
fn only_the_allowed_tauri_plugins_are_dependencies() {
    let manifest = std::fs::read_to_string(dir().join("Cargo.toml")).unwrap();
    for line in manifest.lines() {
        let name = line.split(['=', ' ']).next().unwrap_or_default();
        if name.starts_with("tauri-plugin") {
            assert!(
                ALLOWED_PLUGINS.contains(&name),
                "Tauri plugin {name} is not allowed"
            );
        }
    }
    // Also through renames or other tables: the lock file has every crate.
    let lock = std::fs::read_to_string(dir().join("Cargo.lock")).unwrap();
    for line in lock.lines() {
        if let Some(name) = line
            .strip_prefix("name = \"")
            .and_then(|n| n.strip_suffix('"'))
            && name.starts_with("tauri-plugin")
            // The helper plugins are built with, not a plugin.
            && name != "tauri-plugin"
        {
            assert!(
                ALLOWED_PLUGINS.contains(&name),
                "Tauri plugin {name} is in Cargo.lock"
            );
        }
    }
}

#[test]
fn pages_get_no_global_tauri_object() {
    let config = read_json(&dir().join("tauri.conf.json"));
    assert_eq!(config["app"]["withGlobalTauri"], false);
    assert_eq!(config["app"]["security"]["freezePrototype"], true);
    // The only window is made in code, with its navigation limited there.
    assert_eq!(config["app"]["windows"], Value::Array(vec![]));
}
