//! `GET /projects/{name}/preset`: exporting a project's setup on a real
//! temporary git repository, with secrets, paths and machine settings in
//! the project that must stay out. `POST /presets/review`: reviewing a
//! preset someone sent lists what the import would do and runs nothing.
//! `POST /presets/import`: only the confirmed review's fingerprint starts
//! anything; the import clones with a hardened git (through a test wrapper
//! that maps an https host to a local repository), creates the project and
//! writes the preset's settings.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use axum::http::StatusCode;
use odhive_core::manager::ManagerOptions;
use odhive_core::preset::{self, PRESET_FILE};
use odhive_core::project::{ProjectConfig, ReloadMode};
use odhive_core::sources::CloneOptions;
use odhive_server::ServiceOptions;
use serde_json::{Value, json};

mod common;
use common::{Api, Env, PORT, git};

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

#[tokio::test]
async fn presets_in_the_project_repositories_are_offered_read_only() {
    let env = Env::new();
    let api = env.app();
    let source = api.add_source(&env.source_dir()).await;
    api.create_project("shop", &source).await;
    let dir = env.project_dir("shop");

    // A repository sharing a good preset, next to a script that must never
    // run; one whose preset is a link to a private file; one without.
    let shared = dir.join("shop-addons");
    fs::create_dir_all(shared.join(".odhive")).expect("mkdir");
    git(&shared, &["init", "-q", "-b", "19.0"]);
    fs::write(shared.join(".odhive/preset.toml"), TEAM_PRESET).expect("preset");
    let marker = env.home.join("hook-ran");
    let hook = shared.join(".odhive/post-import.sh");
    fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", marker.display())).expect("hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");

    let private = env.home.join("id_ed25519");
    fs::write(&private, "PRIVATE KEY").expect("key");
    let linked = dir.join("linked");
    fs::create_dir_all(linked.join(".odhive")).expect("mkdir");
    git(&linked, &["init", "-q", "-b", "main"]);
    std::os::unix::fs::symlink(&private, linked.join(".odhive/preset.toml")).expect("link");

    let plain = dir.join("plain");
    fs::create_dir_all(&plain).expect("mkdir");
    git(&plain, &["init", "-q", "-b", "main"]);

    let mut p = ProjectConfig::load(&dir).expect("load");
    p.addons_paths = vec![
        PathBuf::from("shop-addons"),
        PathBuf::from("linked"),
        PathBuf::from("plain"),
    ];
    p.save(&dir).expect("save");
    let before = tree(&env.home);

    let (status, body) = api.get("/api/v1/projects/shop/repo-presets").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let found = body.as_array().expect("list");
    assert_eq!(found.len(), 2, "{body}");
    assert_eq!(found[0]["repo_name"], "shop-addons");
    assert_eq!(found[0]["repo"], shared.display().to_string());
    assert_eq!(found[0]["file"], ".odhive/preset.toml");
    assert_eq!(found[0]["content"], TEAM_PRESET);
    assert_eq!(found[0]["preset_name"], "teamshop");
    assert_eq!(found[0]["odoo_version"], "19.0");
    assert_eq!(found[0]["problem"], Value::Null);
    assert_eq!(found[1]["repo_name"], "linked");
    assert_eq!(found[1]["content"], Value::Null);
    assert!(
        found[1]["problem"]
            .as_str()
            .expect("problem")
            .contains("symbolic link"),
        "{body}"
    );
    assert!(!body.to_string().contains("PRIVATE KEY"));

    // Listing ran, imported and wrote nothing.
    assert!(!marker.exists());
    assert_eq!(tree(&env.home), before);

    // The offered text goes through the normal review.
    let (status, review) = api
        .post(
            "/api/v1/presets/review",
            Some(json!({ "content": found[0]["content"] })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{review}");
    assert_eq!(review["name"], "teamshop");

    let (status, body) = api.get("/api/v1/projects/nope/repo-presets").await;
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

/// Host the test git wrapper maps to `<home>/upstream-repos/`.
const TEST_HOST: &str = "https://git.example.test/";

/// A preset cloning `shop-addons` from [`TEST_HOST`].
const IMPORT_PRESET: &str = r#"
format = 1
name = "teamshop"

[odoo]
version = "19.0"
edition = "community"

[dev]
reload = "restart"
mail_catcher = true

[[repos]]
name = "shop-addons"
url = "https://git.example.test/shop-addons"
branch = "19.0"

[options]
limit_time_cpu = "120"

[sections.queue_job]
channels = "root:2"
"#;

/// `<home>/upstream-repos/shop-addons` (branch `19.0`, one module) and a
/// git wrapper that maps [`TEST_HOST`] there, adds a hook folder whose
/// `post-checkout` writes `<home>/hook-ran`, and logs every call in
/// `<home>/git-calls`. Returns the service using the wrapper as its git.
fn import_app(env: &Env) -> Api {
    let up = env.home.join("upstream-repos");
    let repo = up.join("shop-addons");
    fs::create_dir_all(repo.join("shop_custom")).expect("mkdir");
    fs::write(
        repo.join("shop_custom/__manifest__.py"),
        "{'name': 'Shop custom'}\n",
    )
    .expect("write");
    git(&repo, &["init", "-q", "-b", "19.0"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let hooks = env.home.join("hooks");
    fs::create_dir_all(&hooks).expect("mkdir");
    let hook = hooks.join("post-checkout");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\ntouch '{}'\n",
            env.home.join("hook-ran").display()
        ),
    )
    .expect("write");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
    let wrapper = env.home.join("git-wrapper");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{calls}'\nexport GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\nexec git -c protocol.file.allow=always -c core.hooksPath='{hooks}' -c 'url.file://{up}/.insteadOf={TEST_HOST}' \"$@\"\n",
            calls = env.home.join("git-calls").display(),
            hooks = hooks.display(),
            up = up.display(),
        ),
    )
    .expect("write");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod");
    let opts = ServiceOptions {
        clone: CloneOptions {
            git: wrapper,
            ..CloneOptions::default()
        },
        ..ServiceOptions::default()
    };
    env.app_with(ManagerOptions::default(), opts, PORT)
}

async fn review_of(api: &Api, content: &str, name: Option<&str>) -> Value {
    let (status, body) = api
        .post(
            "/api/v1/presets/review",
            Some(json!({ "content": content, "name": name })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// Hidden import folders left in the projects folder.
fn staging_left(env: &Env) -> Vec<String> {
    fs::read_dir(env.home.join("OdHive/projects"))
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn nothing_runs_before_the_review_is_confirmed() {
    let env = Env::new();
    let api = import_app(&env);
    api.add_source(&env.source_dir()).await;
    let reviewed = review_of(&api, IMPORT_PRESET, None).await;
    let fingerprint = reviewed["fingerprint"].as_str().expect("fingerprint");
    let before = tree(&env.home);

    // No fingerprint: not a confirmed review.
    let (status, body) = api
        .post(
            "/api/v1/presets/import",
            Some(json!({ "content": IMPORT_PRESET })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "bad_body", "{body}");

    // A fingerprint that is not this preset's, the preset changed after
    // the review, or another name than the reviewed one.
    let changed = IMPORT_PRESET.replace("19.0\"\n\n[options]", "main\"\n\n[options]");
    assert_ne!(changed, IMPORT_PRESET);
    for request in [
        json!({ "content": IMPORT_PRESET, "fingerprint": "0".repeat(64) }),
        json!({ "content": IMPORT_PRESET, "fingerprint": "" }),
        json!({ "content": changed, "fingerprint": fingerprint }),
        json!({ "content": IMPORT_PRESET, "name": "other", "fingerprint": fingerprint }),
    ] {
        let (status, body) = api.post("/api/v1/presets/import", Some(request)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"], "preset_changed", "{body}");
    }

    // The reviewed fingerprint of a preset that is blocked here.
    let enterprise = IMPORT_PRESET.replace("community", "enterprise");
    let blocked = review_of(&api, &enterprise, None).await;
    let (status, body) = api
        .post(
            "/api/v1/presets/import",
            Some(json!({ "content": enterprise, "fingerprint": blocked["fingerprint"] })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "preset_blocked", "{body}");

    // A hostile preset is refused before its fingerprint is even compared.
    let hostile = IMPORT_PRESET.replace(TEST_HOST, "file:///etc/");
    let (status, body) = api
        .post(
            "/api/v1/presets/import",
            Some(json!({ "content": hostile, "fingerprint": fingerprint })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "preset_refused", "{body}");

    // No job, no git, no folder, no file changed.
    let (_, jobs) = api.get("/api/v1/jobs").await;
    assert_eq!(jobs, json!([]), "{jobs}");
    assert!(!env.home.join("git-calls").exists(), "git was started");
    assert!(!env.project_dir("teamshop").exists());
    assert!(staging_left(&env).is_empty());
    assert_eq!(tree(&env.home), before);
}

#[tokio::test]
async fn a_confirmed_import_clones_creates_and_writes_the_settings() {
    let env = Env::new();
    let api = import_app(&env);
    api.add_source(&env.source_dir()).await;
    let reviewed = review_of(&api, IMPORT_PRESET, None).await;
    assert_eq!(reviewed["blockers"], json!([]), "{reviewed}");

    let (status, job) = api
        .post(
            "/api/v1/presets/import",
            Some(json!({
                "content": IMPORT_PRESET,
                "fingerprint": reviewed["fingerprint"],
                "setup": false,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["kind"], "import_preset");
    assert_eq!(job["project"], "teamshop");
    let job = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let imported = &job["result"]["imported"];
    assert_eq!(imported["project"], "teamshop");
    assert_eq!(imported["repos"], json!(["shop-addons"]));
    assert_eq!(imported["setup"], Value::Null);
    let steps: Vec<&str> = job["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .filter_map(|s| s["step"].as_str())
        .collect();
    assert_eq!(steps, ["cloning", "cloned", "project_created"], "{job}");

    // The repository is cloned on its branch, without running a hook.
    let dir = env.project_dir("teamshop");
    let repo = dir.join("repos/shop-addons");
    assert!(repo.join("shop_custom/__manifest__.py").is_file());
    assert_eq!(
        fs::read_to_string(repo.join(".git/HEAD"))
            .expect("HEAD")
            .trim(),
        "ref: refs/heads/19.0"
    );
    assert!(!env.home.join("hook-ran").exists(), "a hook ran");
    let calls = fs::read_to_string(env.home.join("git-calls")).expect("calls");
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.contains("core.hooksPath=/dev/null"), "{calls}");
    assert!(calls.contains("protocol.allow=never"), "{calls}");
    assert!(calls.contains("--no-recurse-submodules"), "{calls}");
    assert!(staging_left(&env).is_empty(), "{:?}", staging_left(&env));

    // The project has the repository as addons path (after its own
    // `addons/`) and the settings.
    let p = ProjectConfig::load(&dir).expect("load");
    assert_eq!(
        p.addons_paths,
        vec![
            PathBuf::from("addons"),
            fs::canonicalize(&repo).expect("real")
        ]
    );
    assert_eq!(
        p.odoo_options.0.get("limit_time_cpu").map(String::as_str),
        Some("120")
    );
    assert_eq!(
        p.odoo_sections["queue_job"]
            .0
            .get("channels")
            .map(String::as_str),
        Some("root:2")
    );
    assert!(p.mail.catch);
    assert!(
        p.instances
            .iter()
            .all(|i| i.reload_mode == ReloadMode::Restart)
    );
    let (status, project) = api.get("/api/v1/projects/teamshop").await;
    assert_eq!(status, StatusCode::OK, "{project}");
    assert_eq!(project["git"][0]["branch"], "19.0");

    // Its export is the same preset again.
    let (status, body) = api.get("/api/v1/projects/teamshop/preset").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let exported = preset::parse(body["content"].as_str().expect("content")).expect("parse");
    let mut sent = preset::parse(IMPORT_PRESET).expect("parse");
    sent.name = exported.name.clone();
    assert_eq!(exported.repos, sent.repos);
    assert_eq!(exported.options, sent.options);
    assert_eq!(exported.sections, sent.sections);
    assert_eq!(exported.dev, sent.dev);

    // The same import again is blocked: the project exists now.
    let (status, body) = api
        .post(
            "/api/v1/presets/import",
            Some(json!({
                "content": IMPORT_PRESET,
                "fingerprint": reviewed["fingerprint"],
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "preset_blocked", "{body}");
}

#[tokio::test]
async fn a_failed_clone_leaves_nothing_behind() {
    let env = Env::new();
    let api = import_app(&env);
    api.add_source(&env.source_dir()).await;
    let missing = IMPORT_PRESET.replace("19.0\"\n\n[options]", "nope\"\n\n[options]");
    let reviewed = review_of(&api, &missing, None).await;
    let (status, job) = api
        .post(
            "/api/v1/presets/import",
            Some(json!({ "content": missing, "fingerprint": reviewed["fingerprint"] })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let job = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(job["state"], "failed", "{job}");
    assert!(
        job["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("shop-addons")),
        "{job}"
    );
    assert!(!env.project_dir("teamshop").exists());
    assert!(staging_left(&env).is_empty(), "{:?}", staging_left(&env));
    let (_, projects) = api.get("/api/v1/projects").await;
    assert_eq!(projects, json!([]), "{projects}");
}

/// The lead's setup: two repositories on their own branches (https: the
/// test git wrapper maps that host to local folders), options of several
/// kinds, two third-party sections, Smart Reload off, mail catcher on.
const LEAD_PRESET: &str = r#"
format = 1
name = "lead"
description = "The team's Odoo 19 setup."

[odoo]
version = "19.0"
edition = "community"

[dev]
reload = "off"
mail_catcher = true

[[repos]]
name = "shop-addons"
url = "https://git.example.test/shop-addons"
branch = "19.0"

[[repos]]
name = "oca-web"
url = "https://git.example.test/oca-web"
branch = "19.0-dev"

[options]
limit_time_cpu = "120"
list_db = "False"
log_level = "debug"

[sections.queue_job]
channels = "root:2"

[sections.fs_storage]
default = "local"
"#;

async fn import_as(api: &Api, content: &str, name: Option<&str>) -> String {
    let reviewed = review_of(api, content, name).await;
    assert_eq!(reviewed["blockers"], json!([]), "{reviewed}");
    let (status, job) = api
        .post(
            "/api/v1/presets/import",
            Some(json!({
                "content": content,
                "name": name,
                "fingerprint": reviewed["fingerprint"],
                "setup": false,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    let job = api.wait_job(job["id"].as_u64().expect("id")).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    job["project"].as_str().expect("project").to_owned()
}

async fn export_of(api: &Api, project: &str) -> String {
    let (status, body) = api.get(&format!("/api/v1/projects/{project}/preset")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Only the project's own `addons/` folder stays out: every project
    // gets its own, the import makes it.
    let left: Vec<&str> = body["left_out"]
        .as_array()
        .expect("left_out")
        .iter()
        .filter_map(|l| l["item"].as_str())
        .collect();
    assert_eq!(left, ["addons path addons"], "{body}");
    body["content"].as_str().expect("content").to_owned()
}

/// `odhive.toml` of `project` with what differs between two projects by
/// nature (name, own folder in the addons paths, ports) taken out.
fn comparable(env: &Env, project: &str) -> ProjectConfig {
    let dir = fs::canonicalize(env.project_dir(project)).expect("dir");
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.name = String::new();
    for path in &mut p.addons_paths {
        if let Ok(rel) = path.strip_prefix(&dir) {
            *path = rel.to_path_buf();
        }
    }
    for instance in &mut p.instances {
        instance.http_port = None;
        instance.gevent_port = None;
    }
    p
}

#[tokio::test]
async fn export_then_import_gives_an_equal_project() {
    let env = Env::new();
    let api = import_app(&env);
    let web = env.home.join("upstream-repos/oca-web");
    fs::create_dir_all(web.join("web_tweak")).expect("mkdir");
    fs::write(web.join("web_tweak/__manifest__.py"), "{'name': 'Tweak'}\n").expect("write");
    git(&web, &["init", "-q", "-b", "19.0-dev"]);
    git(&web, &["add", "."]);
    git(&web, &["commit", "-q", "-m", "init"]);
    api.add_source(&env.source_dir()).await;

    // The lead's project, then the teammate's from the lead's export.
    assert_eq!(import_as(&api, LEAD_PRESET, None).await, "lead");
    let shared = export_of(&api, "lead").await;
    assert_eq!(import_as(&api, &shared, Some("mate")).await, "mate");

    // Same project: sources, addons paths (in order, own folder first),
    // options, sections, mail catcher, reload mode, PostgreSQL, where Odoo
    // runs, instances.
    let lead = comparable(&env, "lead");
    let mate = comparable(&env, "mate");
    assert_eq!(mate, lead);
    assert_eq!(
        lead.addons_paths,
        ["addons", "repos/shop-addons", "repos/oca-web"].map(PathBuf::from)
    );
    assert_eq!(lead.odoo_options.0.len(), 3);
    assert_eq!(lead.odoo_sections.len(), 2);
    assert!(lead.mail.catch);
    assert!(
        lead.instances
            .iter()
            .all(|i| i.reload_mode == ReloadMode::Off)
    );

    // Each clone is on its branch.
    for project in ["lead", "mate"] {
        let (_, body) = api.get(&format!("/api/v1/projects/{project}")).await;
        let branches: Vec<&str> = body["git"]
            .as_array()
            .expect("git")
            .iter()
            .filter_map(|g| g["branch"].as_str())
            .collect();
        assert_eq!(branches, ["19.0", "19.0-dev"], "{project}: {body}");
    }

    // And exporting the teammate's project gives the same preset back, as
    // the lead's file and as the original one apart from the name and the
    // description.
    let again = preset::parse(&export_of(&api, "mate").await).expect("parse");
    let mut shared = preset::parse(&shared).expect("parse");
    assert_eq!(shared.name.as_deref(), Some("lead"));
    shared.name = again.name.clone();
    assert_eq!(again, shared);
    let mut original = preset::parse(LEAD_PRESET).expect("parse");
    original.name = again.name.clone();
    original.description = again.description.clone();
    assert_eq!(again, original);
}
