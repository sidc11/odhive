//! The desktop app is its own Cargo workspace with its own `Cargo.lock`,
//! built with `--locked` in CI. A dependency added to `odhive-core` must be
//! in that lock file too, or the desktop job fails on a stale lock.

use std::collections::BTreeSet;

fn read(rel: &str) -> String {
    let path = format!("{}/{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn desktop_lock_lists_every_core_dependency() {
    let manifest: toml::Table = toml::from_str(&read("Cargo.toml")).unwrap();
    let wanted: BTreeSet<String> = manifest["dependencies"]
        .as_table()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let lock: toml::Table = toml::from_str(&read("../odhive-desktop/Cargo.lock")).unwrap();
    let core = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"].as_str() == Some("odhive-core"))
        .expect("odhive-core in the desktop lock file");
    // Entries are "name" or "name version" when several versions exist.
    let listed: BTreeSet<String> = core["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap().split(' ').next().unwrap().to_owned())
        .collect();
    let missing: Vec<_> = wanted.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "crates/odhive-desktop/Cargo.lock is stale, missing {missing:?}: run `cargo metadata` in crates/odhive-desktop"
    );
}
