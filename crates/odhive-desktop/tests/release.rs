//! The release build's Tauri settings (`tauri.release*.conf.json`, merged
//! over `tauri.conf.json` by `.github/workflows/release.yml`).

use std::path::{Path, PathBuf};

use serde_json::Value;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn read_json(name: &str) -> Value {
    let path = dir().join(name);
    serde_json::from_str(&read(&path)).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The `version = "…"` of a TOML table.
fn toml_version(text: &str, table: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == format!("[{table}]");
        } else if inside && let Some(rest) = line.strip_prefix("version") {
            let value = rest.trim_start().strip_prefix('=')?.trim();
            return Some(value.trim_matches('"').to_string());
        }
    }
    None
}

#[test]
fn the_app_takes_the_workspace_version() {
    // No version in tauri.conf.json: Tauri reads it from Cargo.toml.
    assert!(read_json("tauri.conf.json").get("version").is_none());
    let desktop = toml_version(&read(&dir().join("Cargo.toml")), "package");
    let workspace = toml_version(&read(&dir().join("../../Cargo.toml")), "workspace.package");
    assert!(workspace.is_some());
    assert_eq!(desktop, workspace);
    assert_eq!(desktop.as_deref(), Some(env!("CARGO_PKG_VERSION")));
}

#[test]
fn the_release_bundles_odhive_next_to_the_app_and_signs_updates() {
    let release = read_json("tauri.release.conf.json");
    assert_eq!(release["bundle"]["active"], true);
    // Installed as `odhive` next to the app, where service.rs looks for it.
    assert_eq!(
        release["bundle"]["externalBin"],
        serde_json::json!(["binaries/odhive"])
    );
    // Ad-hoc signed on macOS until there is a Developer ID.
    assert_eq!(release["bundle"]["macOS"]["signingIdentity"], "-");
    // Not overridden: updater bundles and their signatures are made.
    assert!(release["bundle"].get("createUpdaterArtifacts").is_none());
    assert!(release.get("plugins").is_none());
    assert_eq!(
        read_json("tauri.conf.json")["bundle"]["createUpdaterArtifacts"],
        true
    );
}

#[test]
fn linux_packages_are_named_odhive_and_show_as_odhive_in_the_menu() {
    let linux = read_json("tauri.release-linux.conf.json");
    // Tauri names the package after the product name (kebab case): `OdHive`
    // would be `od-hive`.
    assert_eq!(linux["productName"], "odhive");
    let deb = &linux["bundle"]["linux"]["deb"];
    let rpm = &linux["bundle"]["linux"]["rpm"];
    // notify-rust links libdbus; Tauri adds WebKitGTK, GTK and the tray.
    assert_eq!(deb["depends"], serde_json::json!(["libdbus-1-3"]));
    assert_eq!(rpm["depends"], serde_json::json!(["dbus-libs"]));
    for template in [&deb["desktopTemplate"], &rpm["desktopTemplate"]] {
        let text = read(&dir().join(template.as_str().unwrap()));
        assert!(text.lines().any(|l| l == "Name=OdHive"), "{text}");
        assert!(text.lines().any(|l| l == "Exec={{exec}}"), "{text}");
    }
}
