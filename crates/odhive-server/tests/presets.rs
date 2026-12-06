//! `GET /projects/{name}/preset`: exporting a project's setup on a real
//! temporary git repository, with secrets, paths and machine settings in
//! the project that must stay out.

use std::fs;
use std::path::PathBuf;

use axum::http::StatusCode;
use odhive_core::preset::{self, PRESET_FILE};
use odhive_core::project::ProjectConfig;
use serde_json::json;

mod common;
use common::{Env, git};

#[tokio::test]
async fn the_export_holds_no_secret_and_no_path_and_says_what_stayed_out() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let dir = env.project_dir("shop");

    // A shareable repository (credentials in its remote URL) and one with
    // only a local remote.
    let shared = dir.join("shop-addons");
    fs::create_dir_all(&shared).expect("mkdir");
    git(&shared, &["init", "-q", "-b", "19.0"]);
    git(&shared, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git(
        &shared,
        &[
            "remote",
            "add",
            "origin",
            "https://bob:ghp_s3cr3t@github.com/acme/shop-addons.git",
        ],
    );
    let local = dir.join("scratch");
    fs::create_dir_all(&local).expect("mkdir");
    git(&local, &["init", "-q", "-b", "main"]);
    git(&local, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let bare = env.project_dir("shop").join("bare.git");
    git(
        &local,
        &["remote", "add", "origin", bare.to_str().expect("utf-8")],
    );

    let mut p = ProjectConfig::load(&dir).expect("load");
    p.addons_paths = vec![
        PathBuf::from("shop-addons"),
        PathBuf::from("scratch"),
        PathBuf::from("addons"),
    ];
    p.env.0.insert("API_KEY".into(), "env-s3cr3t".into());
    p.mail.catch = true;
    p.save(&dir).expect("save");
    let (status, body) = api
        .put(
            "/api/v1/projects/shop/options",
            json!({ "secrets": {
                "admin_passwd": "master-s3cr3t",
                "db_password": "db-s3cr3t",
            }, "options": {
                "db_user": "alice",
                "without_demo": "all",
                "geoip_database": "/usr/share/GeoIP/GeoLite2-City.mmdb",
            } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let before = fs::read(dir.join("odhive.toml")).expect("read");
    let (status, body) = api.get("/api/v1/projects/shop/preset").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["file_name"], PRESET_FILE);
    let content = body["content"].as_str().expect("content");
    let whole = body.to_string();
    // Failure messages name the index only: a test must not print secrets.
    for (i, secret) in ["s3cr3t", "alice", "ghp_"].iter().enumerate() {
        assert!(!whole.contains(secret), "secret #{i} is in the answer");
    }
    let home = env.project_dir("shop").display().to_string();
    for path in [home.as_str(), "/usr/share", "bare.git"] {
        assert!(!content.contains(path), "{path} in the preset:\n{content}");
    }

    let parsed = preset::parse(content).expect("the export is a valid preset");
    assert_eq!(parsed.name.as_deref(), Some("shop"));
    assert!(parsed.dev.mail_catcher);
    assert_eq!(parsed.repos.len(), 1);
    assert_eq!(parsed.repos[0].name, "shop-addons");
    assert_eq!(
        parsed.repos[0].url,
        "https://github.com/acme/shop-addons.git"
    );
    assert_eq!(parsed.repos[0].branch, "19.0");
    assert_eq!(
        parsed.options.get("without_demo").map(String::as_str),
        Some("all")
    );

    let left: Vec<&str> = body["left_out"]
        .as_array()
        .expect("left_out")
        .iter()
        .filter_map(|l| l["item"].as_str())
        .collect();
    for item in [
        "addons path scratch",
        "addons path addons",
        "option admin_passwd",
        "option db_password",
        "option db_user",
        "option geoip_database",
        "environment variables",
    ] {
        assert!(left.contains(&item), "{item} not listed: {left:?}");
    }

    // Exporting changed nothing.
    assert_eq!(fs::read(dir.join("odhive.toml")).expect("read"), before);
}

#[tokio::test]
async fn an_unknown_project_has_no_preset() {
    let env = Env::new();
    let api = env.app();
    let (status, body) = api.get("/api/v1/projects/nope/preset").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}
