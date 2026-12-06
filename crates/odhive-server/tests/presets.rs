//! `GET /projects/{name}/preset`: exporting a project's setup on a real
//! temporary git repository, with secrets, paths and machine settings in
//! the project that must stay out. `POST /presets/review`: reviewing a
//! preset someone sent lists what the import would do and runs nothing.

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
                "limit_time_cpu": "120",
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
        parsed.options.get("limit_time_cpu").map(String::as_str),
        Some("120")
    );
    // Not an option of Odoo 19: the import would refuse it, so export
    // leaves it out.
    assert!(!parsed.options.contains_key("without_demo"));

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

const TEAM_PRESET: &str = r#"
format = 1
name = "teamshop"
description = "<b>Team</b> shop"

[odoo]
version = "19.0"
edition = "community"

[dev]
reload = "restart"

[[repos]]
name = "shop-addons"
url = "https://github.com/acme/shop-addons.git"
branch = "19.0"

[options]
limit_time_cpu = "120"
"#;

/// Every file under `dir`, so a test can prove nothing was written.
fn tree(dir: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for entry in entries {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let bytes = fs::read(&path).unwrap_or_default();
                out.push((path, bytes));
            }
        }
    }
    out.sort();
    out
}

#[tokio::test]
async fn reviewing_a_preset_lists_every_step_and_runs_nothing() {
    let env = Env::new();
    let api = env.app();
    api.add_source(&env.source_dir()).await;
    let before = tree(&env.home);

    let (status, body) = api
        .post(
            "/api/v1/presets/review",
            Some(json!({ "content": TEAM_PRESET })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "teamshop");
    assert_eq!(body["odoo_version"], "19.0");
    assert_eq!(body["blockers"], json!([]));
    // Plain text, as sent: the UI shows it as text, never as HTML.
    assert_eq!(body["description"], "<b>Team</b> shop");
    assert_eq!(body["fingerprint"].as_str().map(str::len), Some(64));
    let kinds: Vec<&str> = body["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .filter_map(|s| s["kind"].as_str())
        .collect();
    assert_eq!(
        kinds,
        [
            "create_project",
            "clone_repo",
            "python_env",
            "install_packages",
            "write_options",
            "dev_settings"
        ]
    );
    let folder = env.project_dir("teamshop");
    assert_eq!(body["steps"][0]["folder"], folder.display().to_string());
    assert_eq!(
        body["steps"][1]["folder"],
        folder.join("repos/shop-addons").display().to_string()
    );
    assert_eq!(
        body["steps"][1]["url"],
        "https://github.com/acme/shop-addons.git"
    );

    // Another name is reviewed as asked; Enterprise without an Enterprise
    // source is a blocker.
    let enterprise = TEAM_PRESET.replace("community", "enterprise");
    let (status, body) = api
        .post(
            "/api/v1/presets/review",
            Some(json!({ "content": enterprise, "name": "other" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "other");
    assert!(
        body["blockers"][0]
            .as_str()
            .is_some_and(|b| b.contains("Enterprise source")),
        "{body}"
    );

    // Nothing was created, cloned or written.
    assert!(!folder.exists());
    assert!(!env.project_dir("other").exists());
    assert_eq!(tree(&env.home), before);
}

#[tokio::test]
async fn a_hostile_preset_is_refused_with_the_field_named() {
    let env = Env::new();
    let api = env.app();
    api.add_source(&env.source_dir()).await;
    let base = TEAM_PRESET;
    let cases: Vec<(String, &str)> = vec![
        (
            base.replace("https://github.com/acme/shop-addons.git", "file:///etc"),
            "repos[0].url",
        ),
        (
            base.replace(
                "https://github.com/acme/shop-addons.git",
                "/home/alice/addons",
            ),
            "repos[0].url",
        ),
        (
            base.replace("branch = \"19.0\"", "branch = \"--upload-pack=x\""),
            "repos[0].branch",
        ),
        (
            base.replace("name = \"shop-addons\"", "name = \"../../escape\""),
            "repos[0].name",
        ),
        (
            format!("{base}admin_passwd = \"x\"\n"),
            "options.admin_passwd",
        ),
        (
            format!("{base}without_demo = \"all\"\n"),
            "options.without_demo",
        ),
        (
            format!("{base}limit_time_real = \"lots\"\n"),
            "options.limit_time_real",
        ),
        (
            format!("{base}[hooks]\npost = \"rm -rf ~\"\n"),
            "unknown field",
        ),
        (base.replace("format = 1", "format = 2"), "format 2"),
        (format!("{base}# {}\n", "x".repeat(70 * 1024)), "bytes"),
    ];
    for (i, (content, expected)) in cases.iter().enumerate() {
        let (status, body) = api
            .post(
                "/api/v1/presets/review",
                Some(json!({ "content": content })),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "case {i}: {body}");
        assert_eq!(body["error"], "preset_refused", "case {i}");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(message.contains(expected), "case {i}: {message}");
    }
    // A bad project name, and an unknown request field.
    let (status, body) = api
        .post(
            "/api/v1/presets/review",
            Some(json!({ "content": base, "name": "../x" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = api
        .post(
            "/api/v1/presets/review",
            Some(json!({ "content": base, "run": "now" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "bad_body");
    assert!(!env.project_dir("teamshop").exists());
}

#[tokio::test]
async fn reviewing_an_existing_project_name_is_a_blocker() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("teamshop", &source).await;
    let (status, body) = api
        .post(
            "/api/v1/presets/review",
            Some(json!({ "content": TEAM_PRESET })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["blockers"].as_array().is_some_and(|b| b
            .iter()
            .any(|x| x.as_str().is_some_and(|s| s.contains("teamshop")))),
        "{body}"
    );
}
