//! The list of third-party crates shown on the About page
//! (`web/src/lib/help/crates.json`) must match what the `odhive` binary is
//! built from: the normal (not dev or build) dependencies of `odhive`, on
//! every platform OdHive ships for.
//!
//! After changing dependencies run this test with `ODHIVE_UPDATE_LICENSES=1`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// Targets of the release builds (Linux musl and macOS, both arches).
const TARGETS: [&str; 4] = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
];

fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn metadata() -> Value {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .current_dir(workspace())
        .args(["metadata", "--format-version", "1", "--locked"]);
    for target in TARGETS {
        command.args(["--filter-platform", target]);
    }
    let output = command.output().expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cargo metadata prints JSON")
}

/// `{name, version, license, repository}` of every third-party crate the
/// binary is built from, sorted by name and version.
fn shipped_crates(meta: &Value) -> Vec<Value> {
    let packages: BTreeMap<&str, &Value> = meta["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .map(|package| (package["id"].as_str().expect("id"), package))
        .collect();
    let nodes: BTreeMap<&str, &Value> = meta["resolve"]["nodes"]
        .as_array()
        .expect("resolve nodes")
        .iter()
        .map(|node| (node["id"].as_str().expect("id"), node))
        .collect();
    let root = packages
        .values()
        .find(|package| package["name"] == "odhive" && package["source"].is_null())
        .and_then(|package| package["id"].as_str())
        .expect("the odhive package");

    let mut seen = BTreeSet::new();
    let mut todo = vec![root];
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        for dep in nodes[id]["deps"].as_array().expect("deps") {
            let normal = dep["dep_kinds"]
                .as_array()
                .expect("dep_kinds")
                .iter()
                .any(|kind| kind["kind"].is_null());
            if normal {
                todo.push(dep["pkg"].as_str().expect("pkg"));
            }
        }
    }

    let mut crates: Vec<Value> = seen
        .iter()
        .map(|id| packages[id])
        // Workspace members have no source; they are OdHive itself.
        .filter(|package| !package["source"].is_null())
        .map(|package| {
            serde_json::json!({
                "name": package["name"],
                "version": package["version"],
                "license": package["license"],
                "repository": package["repository"],
            })
        })
        .collect();
    crates.sort_by(|a, b| {
        (a["name"].as_str(), a["version"].as_str())
            .cmp(&(b["name"].as_str(), b["version"].as_str()))
    });
    crates
}

#[test]
fn committed_crate_list_is_up_to_date() {
    let file = workspace().join("web/src/lib/help/crates.json");
    let crates = shipped_crates(&metadata());
    assert!(crates.len() > 50, "too few crates: {}", crates.len());
    for entry in &crates {
        assert!(
            entry["license"].is_string(),
            "{} {} declares no license",
            entry["name"],
            entry["version"]
        );
    }
    let current = serde_json::to_string_pretty(&crates).expect("serializes") + "\n";
    if std::env::var_os("ODHIVE_UPDATE_LICENSES").is_some() {
        std::fs::write(&file, &current).expect("write");
        return;
    }
    let committed = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(
        committed == current,
        "{} is out of date; run `ODHIVE_UPDATE_LICENSES=1 cargo nextest run -p odhive --test licenses`",
        file.display()
    );
}
