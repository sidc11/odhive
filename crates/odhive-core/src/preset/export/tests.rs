use std::path::{Path, PathBuf};

use super::*;
use crate::preset::{PostgresRun, parse, to_toml};
use crate::project::ReloadMode;

/// A project with every kind of thing that must not travel.
const PROJECT: &str = r#"
version = 1
name = "acme"
python = "/home/alice/.pyenv/versions/3.12.3/bin/python3"
addons_paths = ["acme-addons", "/home/alice/work/oca-web", "addons", "/srv/mono/odoo/addons", "detached", "no-remote", "local-remote", "with-token"]
postgres_log = "/var/log/postgresql/postgresql-17-main.log"

[sources]
community = "odoo-19.0"
enterprise = "enterprise-19.0"

[env]
AWS_SECRET = "env-secret-value"
PGPASSFILE = "/home/alice/.pgpass"

[odoo_options]
admin_passwd = "master-secret-value"
db_password = "db-secret-value"
smtp_password = "smtp-secret-value"
smtp_user = "alice@example.com"
my_api_token = "token-secret-value"
db_host = "db.alice.lan"
db_user = "alice"
geoip_database = "/usr/share/GeoIP/GeoLite2-City.mmdb"
server_wide_modules = "base,web,/home/alice/hack"
without_demo = "all"
list_db = "False"
limit_time_cpu = "120"
http_interface = "0.0.0.0"
log_db = "postgresql://logs.alice.lan/odoo"

[odoo_sections.queue_job]
channels = "root:2"
jobrunner_password = "queue-secret-value"
cert = "~/certs/queue.pem"

[odoo_sections.only_secrets]
secret = "section-secret-value"

[mail]
catch = true

[[instances]]
id = "main"
reload_mode = "restart"

[[instances]]
id = "test"
reload_mode = "off"
"#;

const SECRETS: &[&str] = &[
    "master-secret-value",
    "db-secret-value",
    "smtp-secret-value",
    "token-secret-value",
    "queue-secret-value",
    "section-secret-value",
    "env-secret-value",
    "s3cr3t-token",
    "hunter2",
    "alice@example.com",
];

fn config() -> ProjectConfig {
    let mut cfg = ProjectConfig::from_toml(PROJECT, Path::new("/home/alice/acme/odhive.toml"))
        .expect("project");
    // Set after loading: a project on a container may not set db_host and
    // friends, but export must not rely on that.
    cfg.postgres.container = Some("acme-pg".to_owned());
    for (key, value) in [
        ("data_dir", "/home/alice/.local/share/Odoo"),
        ("http_port", "8069"),
    ] {
        cfg.odoo_options.0.insert(key.to_owned(), value.to_owned());
    }
    cfg
}

fn repo(path: &str, root: Option<&str>, branch: Option<&str>, url: Option<&str>) -> RepoFacts {
    RepoFacts {
        addons_path: path.to_owned(),
        root: root.map(PathBuf::from),
        at_root: root.is_some(),
        branch: branch.map(str::to_owned),
        url: url.map(str::to_owned),
        problem: None,
    }
}

fn facts() -> ExportFacts {
    let mut inside = repo(
        "/srv/mono/odoo/addons",
        Some("/srv/mono"),
        Some("main"),
        Some("https://github.com/acme/mono.git"),
    );
    inside.at_root = false;
    ExportFacts {
        version: OdooVersion::new(19, 0, false).expect("version"),
        edition: Edition::Enterprise,
        python: Some("3.12.3".to_owned()),
        postgres_major: Some(17),
        repos: vec![
            repo(
                "acme-addons",
                Some("/home/alice/acme/acme-addons"),
                Some("19.0"),
                Some("https://alice:s3cr3t-token@github.com/acme/acme-addons.git"),
            ),
            repo(
                "/home/alice/work/oca-web",
                Some("/home/alice/work/oca-web"),
                Some("19.0-dev"),
                Some("ssh://git:hunter2@github.com/OCA/web.git"),
            ),
            repo("addons", None, None, None),
            inside,
            repo(
                "detached",
                Some("/home/alice/acme/detached"),
                None,
                Some("git@github.com:a/b.git"),
            ),
            repo(
                "no-remote",
                Some("/home/alice/acme/no-remote"),
                Some("main"),
                None,
            ),
            repo(
                "local-remote",
                Some("/home/alice/acme/local-remote"),
                Some("main"),
                Some("/home/alice/bare/local.git"),
            ),
            repo(
                "with-token",
                Some("/home/alice/other/acme-addons"),
                Some("--upload-pack=evil"),
                Some("https://github.com/acme/x.git"),
            ),
        ],
    }
}

fn items(exported: &Exported) -> Vec<&str> {
    exported.left_out.iter().map(|l| l.item.as_str()).collect()
}

#[test]
fn an_exported_preset_holds_no_secret_and_no_path() {
    let exported = build(&config(), &facts()).expect("build");
    let text = to_toml(&exported.preset).expect("toml");
    // Failure messages name the index only: a test must not print secrets.
    for (i, secret) in SECRETS.iter().enumerate() {
        assert!(!text.contains(secret), "SECRETS[{i}] is in the preset");
    }
    for path_like in [
        "/home/",
        "/srv/",
        "/usr/",
        "/var/",
        "~/",
        ".pyenv",
        "/bin/python",
    ] {
        assert!(!text.contains(path_like), "{path_like} leaked:\n{text}");
    }
    for key in [
        "admin_passwd",
        "db_password",
        "smtp_password",
        "smtp_user",
        "my_api_token",
        "db_host",
        "db_user",
        "http_interface",
        "log_db",
        "data_dir",
        "geoip_database",
        "server_wide_modules",
        "jobrunner_password",
        "cert",
        "only_secrets",
        "AWS_SECRET",
        "PGPASSFILE",
        "postgres_log",
    ] {
        assert!(!text.contains(key), "{key} leaked:\n{text}");
    }
    // What travels is read back by the strict import parser unchanged.
    assert_eq!(parse(&text).expect("parse"), exported.preset);
    // The summary names what stayed out, never a value.
    let summary = format!("{:?}", exported.left_out);
    for (i, secret) in SECRETS.iter().enumerate() {
        assert!(!summary.contains(secret), "SECRETS[{i}] is in the summary");
    }
}

#[test]
fn the_preset_keeps_what_a_teammate_needs() {
    let exported = build(&config(), &facts()).expect("build");
    let p = &exported.preset;
    assert_eq!(p.name.as_deref(), Some("acme"));
    assert_eq!(p.odoo.version.to_string(), "19.0");
    assert_eq!(p.odoo.edition, Edition::Enterprise);
    assert_eq!(p.odoo.run, OdooRun::Native);
    assert_eq!(p.python.as_deref(), Some("3.12"));
    assert_eq!(p.postgres.run, PostgresRun::Container);
    assert_eq!(p.postgres.major, Some(17));
    assert_eq!(p.dev.reload, ReloadMode::Restart);
    assert!(p.dev.mail_catcher);
    let repos: Vec<(&str, &str, &str)> = p
        .repos
        .iter()
        .map(|r| (r.name.as_str(), r.url.as_str(), r.branch.as_str()))
        .collect();
    assert_eq!(
        repos,
        [
            (
                "acme-addons",
                "https://github.com/acme/acme-addons.git",
                "19.0"
            ),
            ("oca-web", "ssh://git@github.com/OCA/web.git", "19.0-dev"),
        ]
    );
    let options: Vec<&str> = p.options.keys().map(String::as_str).collect();
    // `without_demo` is not an option of Odoo 19 (it has `with_demo`).
    assert_eq!(options, ["limit_time_cpu", "list_db"]);
    let sections: Vec<&str> = p.sections.keys().map(String::as_str).collect();
    assert_eq!(sections, ["queue_job"]);
    assert_eq!(
        p.sections["queue_job"].keys().collect::<Vec<_>>(),
        ["channels"]
    );

    let left = items(&exported);
    for item in [
        "Smart Reload mode",
        "addons path addons",
        "addons path /srv/mono/odoo/addons",
        "addons path detached",
        "addons path no-remote",
        "addons path local-remote",
        "addons path with-token",
        "option admin_passwd",
        "option db_host",
        "option http_interface",
        "option log_db",
        "option data_dir",
        "option http_port",
        "option server_wide_modules",
        "option without_demo",
        "option [queue_job] jobrunner_password",
        "option [queue_job] cert",
        "option [only_secrets] secret",
        "environment variables",
    ] {
        assert!(left.contains(&item), "{item} not listed: {left:?}");
    }
}

#[test]
fn container_projects_carry_no_python_and_unknown_majors_fall_back() {
    let mut cfg = config();
    cfg.odoo.container = true;
    let mut f = facts();
    f.postgres_major = Some(9);
    let exported = build(&cfg, &f).expect("build");
    assert_eq!(exported.preset.odoo.run, OdooRun::Container);
    assert_eq!(exported.preset.python, None);
    assert_eq!(exported.preset.postgres.major, None);
    assert!(items(&exported).contains(&"PostgreSQL version"));

    f.postgres_major = None;
    let exported = build(&cfg, &f).expect("build");
    assert_eq!(exported.preset.postgres.run, PostgresRun::Container);
    assert_eq!(exported.preset.postgres.major, None);

    cfg.odoo.container = false;
    f.python = Some("2.7.18".to_owned());
    let exported = build(&cfg, &f).expect("build");
    assert_eq!(exported.preset.python, None);
    assert!(items(&exported).contains(&"Python version"));
}

#[test]
fn a_plain_project_exports_a_minimal_preset() {
    let cfg = ProjectConfig::new("shop", "odoo-20.0");
    let f = ExportFacts {
        version: OdooVersion::new(20, 0, false).expect("version"),
        edition: Edition::Community,
        python: None,
        postgres_major: None,
        repos: vec![repo("addons", None, None, None)],
    };
    let exported = build(&cfg, &f).expect("build");
    let text = to_toml(&exported.preset).expect("toml");
    assert!(text.contains("format = 1"));
    assert!(!text.contains("[postgres]"), "{text}");
    assert_eq!(parse(&text).expect("parse"), exported.preset);
    assert_eq!(items(&exported), ["addons path addons"]);
}

#[test]
fn repository_names_are_folder_names_and_unique() {
    let mut f = facts();
    f.repos = vec![
        repo(
            "a",
            Some("/x/My Addons.git"),
            Some("main"),
            Some("https://h.io/a/b.git"),
        ),
        repo(
            "b",
            Some("/y/my-addons-git"),
            Some("main"),
            Some("https://h.io/a/c.git"),
        ),
        repo(
            "c",
            Some("/z/data"),
            Some("main"),
            Some("https://h.io/a/d.git"),
        ),
        repo(
            "d",
            Some("/z/_.."),
            Some("main"),
            Some("https://h.io/a/e.git"),
        ),
        repo(
            "e",
            Some("/z/data"),
            Some("main"),
            Some("https://h.io/a/d.git"),
        ),
    ];
    let exported = build(&config(), &f).expect("build");
    let names: Vec<&str> = exported
        .preset
        .repos
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    // The same root twice is one repository.
    assert_eq!(
        names,
        ["My-Addons-git", "my-addons-git-2", "repo", "repo-2"]
    );
}

#[test]
fn credentials_are_stripped_from_remote_urls() {
    for (raw, clean) in [
        (
            "https://u:p@github.com/a/b.git",
            "https://github.com/a/b.git",
        ),
        (
            "https://tok@github.com/a/b.git",
            "https://github.com/a/b.git",
        ),
        ("https://a@b@h.io/x", "https://h.io/x"),
        ("https://github.com/a/b.git", "https://github.com/a/b.git"),
        ("ssh://git:pw@h.io:22/a.git", "ssh://git@h.io:22/a.git"),
        ("ssh://git@h.io/a.git", "ssh://git@h.io/a.git"),
        ("git@github.com:a/b.git", "git@github.com:a/b.git"),
        ("/srv/git/a.git", "/srv/git/a.git"),
    ] {
        assert_eq!(strip_credentials(raw), clean, "{raw}");
    }
}

#[test]
fn the_python_version_comes_from_pyvenv_cfg() {
    let cfg = "home = /usr/bin\ninclude-system-site-packages = false\nversion = 3.12.3\n";
    assert_eq!(pyvenv_version(cfg).as_deref(), Some("3.12.3"));
    let uv = "home = /x\nimplementation = CPython\nversion_info = 3.13.1\n";
    assert_eq!(pyvenv_version(uv).as_deref(), Some("3.13.1"));
    assert_eq!(pyvenv_version("home = /usr/bin\n"), None);
    assert_eq!(python_major_minor("3.12.3").as_deref(), Some("3.12"));
    assert_eq!(python_major_minor("3.13").as_deref(), Some("3.13"));
    assert_eq!(python_major_minor("3"), None);
    assert_eq!(python_major_minor("/usr/bin/python3.12"), None);
}

// ---- real git ----

fn setup(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=OdHive Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn init(dir: &Path, branch: &str) {
    std::fs::create_dir_all(dir).expect("mkdir");
    setup(dir, &["init", "-q", "-b", branch]);
    setup(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
}

#[tokio::test]
async fn gather_reads_branches_remotes_and_the_venv() {
    let tmp = tempfile::tempdir().expect("tmp");
    let project = tmp.path().join("acme");
    init(&project.join("acme-addons"), "19.0");
    setup(
        &project.join("acme-addons"),
        &[
            "remote",
            "add",
            "origin",
            "https://bob:tok@github.com/acme/acme-addons.git",
        ],
    );
    init(&project.join("mono"), "main");
    std::fs::create_dir_all(project.join("mono/addons")).expect("mkdir");
    init(&project.join("lonely"), "main");
    std::fs::create_dir_all(project.join("plain")).expect("mkdir");
    std::fs::create_dir_all(project.join(VENV_DIR)).expect("venv");
    std::fs::write(
        project.join(VENV_DIR).join("pyvenv.cfg"),
        "home = /usr/bin\nversion = 3.12.7\n",
    )
    .expect("pyvenv");

    let mut cfg = ProjectConfig::new("acme", "odoo-19.0");
    cfg.addons_paths = ["acme-addons", "mono/addons", "lonely", "plain"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let source = SourceEntry {
        id: "odoo-19.0".to_owned(),
        edition: Edition::Community,
        odoo_version: OdooVersion::new(19, 0, false).expect("version"),
        path: tmp.path().join("odoo"),
    };
    let git = Git::new("git")
        .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
        .with_env("GIT_CONFIG_NOSYSTEM", "1");
    let facts = gather(&git, &project, &cfg, &source, false, None).await;
    assert_eq!(facts.python.as_deref(), Some("3.12.7"));
    assert_eq!(facts.edition, Edition::Community);
    let [addons, mono, lonely, plain] = facts.repos.as_slice() else {
        panic!("{:?}", facts.repos);
    };
    assert!(addons.at_root);
    assert_eq!(addons.branch.as_deref(), Some("19.0"));
    assert_eq!(
        addons.url.as_deref(),
        Some("https://bob:tok@github.com/acme/acme-addons.git")
    );
    assert!(!mono.at_root);
    assert!(mono.root.is_some());
    assert!(lonely.at_root);
    assert_eq!(lonely.url, None);
    assert_eq!(lonely.problem, None);
    assert_eq!(plain.root, None);

    let exported = build(&cfg, &facts).expect("build");
    let text = to_toml(&exported.preset).expect("toml");
    assert!(!text.contains("tok"), "{text}");
    assert!(!text.contains(&tmp.path().display().to_string()), "{text}");
    assert_eq!(exported.preset.repos.len(), 1);
    assert_eq!(
        exported.preset.repos[0].url,
        "https://github.com/acme/acme-addons.git"
    );
    assert_eq!(exported.preset.python.as_deref(), Some("3.12"));
}
