use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command as StdCommand;

use super::*;
use crate::preset::parse;
use crate::project::ReloadMode;
use crate::python::{Origin, PyVersion};

/// Host the test git wrapper rewrites to a local folder.
const TEST_HOST: &str = "https://git.example.test/";

fn run_git(dir: &Path, args: &[&str]) {
    let out = StdCommand::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.test")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.test")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `<base>/upstream/addons.git`-like repository with branches `19.0` and
/// `other`.
fn upstream(base: &Path) -> PathBuf {
    let repo = base.join("upstream/addons");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-q", "-b", "19.0"]);
    fs::create_dir_all(repo.join("shop")).unwrap();
    fs::write(repo.join("shop/__manifest__.py"), "{'name': 'Shop'}\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-q", "-m", "init"]);
    run_git(&repo, &["branch", "other"]);
    repo
}

/// A `git` wrapper that maps [`TEST_HOST`] to `<base>/upstream/`, allows
/// `file` for that, and installs a `post-checkout` hook folder that writes
/// `<base>/hook-ran` (OdHive's own `core.hooksPath` must win). Every call
/// is logged in `<base>/git-calls`.
fn wrapper(base: &Path) -> PathBuf {
    let hooks = base.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(
        &hook,
        format!("#!/bin/sh\ntouch '{}'\n", base.join("hook-ran").display()),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let path = base.join("git-wrapper");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{calls}'\nexport GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\nexec git -c protocol.file.allow=always -c core.hooksPath='{hooks}' -c 'url.file://{up}/.insteadOf={TEST_HOST}' \"$@\"\n",
            calls = base.join("git-calls").display(),
            hooks = hooks.display(),
            up = base.join("upstream").display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn strs(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn clone_args_are_hardened() {
    let args = strs(
        &clone_args(
            "web",
            "https://github.com/OCA/web.git",
            "19.0",
            Path::new("/p/repos/web"),
        )
        .unwrap(),
    );
    let n = GIT_HARDENING.len();
    assert_eq!(&args[..n], GIT_HARDENING.map(str::to_owned).as_slice());
    assert_eq!(args[n..n + 2], ["-c", "protocol.https.allow=always"]);
    assert_eq!(
        args[n + 2..],
        [
            "clone",
            "--no-recurse-submodules",
            "--template=",
            "--single-branch",
            "--no-tags",
            "--branch",
            "19.0",
            "--",
            "https://github.com/OCA/web.git",
            "/p/repos/web",
        ]
    );
    assert!(args.contains(&"core.hooksPath=/dev/null".to_owned()));
    assert!(args.contains(&"protocol.allow=never".to_owned()));

    for ssh in [
        "git@github.com:OCA/web.git",
        "ssh://git@host.example/web.git",
    ] {
        let args = strs(&clone_args("web", ssh, "19.0", Path::new("/d")).unwrap());
        assert!(
            args.contains(&"protocol.ssh.allow=always".to_owned()),
            "{ssh}"
        );
        assert!(!args.iter().any(|a| a.contains("https.allow")), "{ssh}");
    }
}

#[test]
fn clone_args_check_url_and_branch_again() {
    for url in [
        "file:///srv/x.git",
        "/srv/x.git",
        "ext::sh -c touch% /tmp/x",
        "--upload-pack=touch /tmp/x",
        "git://host/x.git",
        "http://host/x.git",
        "https://user:pw@host/x.git",
        "https://localhost/x.git",
    ] {
        let err = clone_args("r", url, "main", Path::new("/d")).unwrap_err();
        assert!(
            matches!(&err, PresetError::Invalid { field, .. } if field == "repos.r.url"),
            "{url}: {err:?}"
        );
    }
    for branch in ["--upload-pack=x", "-b", "a..b", "x y", ""] {
        let err =
            clone_args("r", "https://host.example/x.git", branch, Path::new("/d")).unwrap_err();
        assert!(
            matches!(&err, PresetError::Invalid { field, .. } if field == "repos.r.branch"),
            "{branch}: {err:?}"
        );
    }
}

#[test]
fn clone_command_clears_git_environment() {
    let cmd = clone_command(
        Path::new("git"),
        "r",
        "https://host.example/x.git",
        "main",
        Path::new("/d"),
    )
    .unwrap();
    let envs: Vec<(String, Option<String>)> = cmd
        .as_std()
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    for key in GIT_ENV_REMOVED {
        assert!(envs.contains(&(key.to_owned(), None)), "{key}");
    }
    assert!(envs.contains(&("GIT_TERMINAL_PROMPT".into(), Some("0".into()))));
    assert!(envs.contains(&("LC_ALL".into(), Some("C".into()))));
}

#[tokio::test]
async fn clones_the_branch_without_running_hooks() {
    let base = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    upstream(&base);
    let git = wrapper(&base);
    let dest = base.join("project/repos/addons");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    clone_repo(
        &git,
        "addons",
        &format!("{TEST_HOST}addons"),
        "other",
        &dest,
    )
    .await
    .expect("clone");
    assert!(dest.join("shop/__manifest__.py").is_file());
    assert_eq!(
        fs::read_to_string(dest.join(".git/HEAD")).unwrap().trim(),
        "ref: refs/heads/other"
    );
    assert!(
        !base.join("hook-ran").exists(),
        "a hook ran during the clone"
    );
    assert!(
        !dest.join(".git/hooks").exists()
            || fs::read_dir(dest.join(".git/hooks"))
                .unwrap()
                .next()
                .is_none(),
        "hook samples were copied"
    );
}

#[tokio::test]
async fn failed_clone_leaves_nothing_and_names_the_repo() {
    let base = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    upstream(&base);
    let git = wrapper(&base);
    let dest = base.join("repos/addons");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let err = clone_repo(&git, "addons", &format!("{TEST_HOST}addons"), "nope", &dest)
        .await
        .unwrap_err();
    match err {
        ImportError::GitFailed { name, stderr } => {
            assert_eq!(name, "addons");
            assert!(stderr.contains("nope"), "{stderr}");
        }
        other => panic!("{other:?}"),
    }
    assert!(!dest.exists());
}

#[tokio::test]
async fn refused_url_never_starts_git() {
    let base = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(base.path()).unwrap();
    let git = wrapper(&base);
    let dest = base.join("d");
    for url in ["file:///etc", "/etc", "ext::sh -c id"] {
        let err = clone_repo(&git, "r", url, "main", &dest).await.unwrap_err();
        assert!(matches!(err, ImportError::Preset(_)), "{url}: {err:?}");
    }
    assert!(!base.join("git-calls").exists(), "git was started");
    assert!(!dest.exists());
}

#[tokio::test]
async fn missing_git_is_named() {
    let dest = tempfile::tempdir().unwrap();
    let err = clone_repo(
        Path::new("/nonexistent/git"),
        "r",
        "https://host.example/x.git",
        "main",
        &dest.path().join("x"),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ImportError::GitNotFound(_)), "{err:?}");
}

#[test]
fn stderr_tail_is_bounded_and_clean() {
    let mut tail = VecDeque::new();
    for i in 0..50 {
        keep_line(&mut tail, format!("line {i}\x1b[31m").as_bytes());
    }
    keep_line(&mut tail, b"   ");
    keep_line(&mut tail, "x".repeat(1000).as_bytes());
    assert_eq!(tail.len(), STDERR_LINES);
    assert_eq!(tail.back().unwrap().len(), STDERR_LINE_LEN);
    assert!(tail.iter().all(|l| !l.contains('\x1b')));
    assert_eq!(tail.front().unwrap(), "line 31[31m");
}

fn interp(path: &str, minor: u8, patch: u16, implementation: &str, free: bool) -> Interpreter {
    Interpreter {
        path: PathBuf::from(path),
        version: PyVersion {
            major: 3,
            minor,
            patch,
        },
        implementation: implementation.to_owned(),
        free_threaded: free,
        origins: vec![Origin::Path],
    }
}

#[test]
fn python_for_picks_the_newest_patch_of_the_minor() {
    let found = [
        interp("/a", 12, 1, "cpython", false),
        interp("/b", 12, 7, "cpython", false),
        interp("/c", 12, 9, "pypy", false),
        interp("/d", 12, 9, "cpython", true),
        interp("/e", 13, 0, "cpython", false),
    ];
    assert_eq!(
        python_for(&found, "3.12").unwrap().path,
        PathBuf::from("/b")
    );
    assert_eq!(
        python_for(&found, "3.13").unwrap().path,
        PathBuf::from("/e")
    );
    assert!(python_for(&found, "3.11").is_none());
    assert!(python_for(&found, "nonsense").is_none());
    assert!(python_for(&[], "3.12").is_none());
}

#[test]
fn apply_sets_options_sections_reload_and_mail() {
    let preset = parse(
        r#"
format = 1
[odoo]
version = "19.0"
edition = "community"
[dev]
reload = "restart"
mail_catcher = true
[options]
limit_time_cpu = "120"
[sections.queue_job]
channels = "root:2"
"#,
    )
    .unwrap();
    let mut config = ProjectConfig::new("shop", "odoo-19.0");
    config.instances.push(crate::project::Instance::new("test"));
    apply(&mut config, &preset).unwrap();
    assert_eq!(
        config
            .odoo_options
            .0
            .get("limit_time_cpu")
            .map(String::as_str),
        Some("120")
    );
    assert_eq!(
        config.odoo_sections["queue_job"]
            .0
            .get("channels")
            .map(String::as_str),
        Some("root:2")
    );
    assert!(
        config
            .instances
            .iter()
            .all(|i| i.reload_mode == ReloadMode::Restart)
    );
    assert!(config.mail.catch);
}
