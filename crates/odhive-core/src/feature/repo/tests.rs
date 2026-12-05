use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::*;

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

// ---- parsing ----

#[test]
fn porcelain_status_is_parsed() {
    let out = b" M a/b.py\0?? new file.txt\0A  added.py\0R  new.py\0old.py\0D  gone.py\0";
    let files = parse_status(out).unwrap();
    let got: Vec<(&str, &str)> = files
        .iter()
        .map(|f| (f.code.as_str(), f.path.to_str().unwrap()))
        .collect();
    assert_eq!(
        got,
        [
            (" M", "a/b.py"),
            ("??", "new file.txt"),
            ("A ", "added.py"),
            ("R ", "new.py"),
            ("D ", "gone.py"),
        ]
    );
    assert!(files[1].is_untracked());
    assert!(!files[0].is_untracked());
    assert_eq!(parse_status(b"").unwrap(), []);
}

#[test]
fn garbage_status_is_an_error() {
    for bad in [&b"x\0"[..], b"MMMx\0", b"?? \0"] {
        assert!(
            matches!(parse_status(bad), Err(GitError::Unexpected(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn non_utf8_paths_are_kept_as_bytes() {
    let files = parse_status(b"?? caf\xe9.py\0").unwrap();
    assert_eq!(files[0].path.as_os_str().as_bytes(), b"caf\xe9.py");
    assert_eq!(
        z_paths(b"a\0b\xff\0\0"),
        [p("a"), PathBuf::from(OsStr::from_bytes(b"b\xff"))]
    );
}

// ---- changed modules ----

fn module(root: &Path, rel: &str) {
    fs::create_dir_all(root.join(rel)).unwrap();
    fs::write(root.join(rel).join("__manifest__.py"), "{}\n").unwrap();
}

#[test]
fn files_map_to_the_module_folder_holding_the_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    module(root, "shop_custom");
    module(root, "shop_custom/static/lib/vendored"); // not loaded by Odoo
    module(root, "extra/addons/shop_report");
    module(root, "extra/addons/inner/nested_mod");
    fs::create_dir_all(root.join("no_manifest")).unwrap();
    module(root, "outside_mod");
    let addons = [root.to_path_buf(), root.join("extra/addons")];

    let files = [
        p("shop_custom/models/sale.py"),
        p("shop_custom/static/lib/vendored/x.js"),
        p("extra/addons/shop_report/views/report.xml"),
        p("extra/addons/inner/nested_mod/x.py"), // "inner" has no manifest
        p("no_manifest/x.py"),
        p("README.md"),
        p("extra/addons/requirements.txt"),
        p("Bad_Name/x.py"),
    ];
    let got = changed_modules(root, &addons, &files);
    // extra/addons is deeper than the root path, so shop_report is mapped
    // through it; "extra" itself holds no manifest.
    assert_eq!(got.modules, set(&["shop_custom", "shop_report"]));
    assert_eq!(got.other_files, 5);

    // Only the subfolder is an addons path: root modules are not mapped.
    let got = changed_modules(root, &[root.join("extra/addons")], &[p("outside_mod/x.py")]);
    assert_eq!(got.modules, set(&[]));
    assert_eq!(got.other_files, 1);
}

#[test]
fn added_or_removed_modules_count_through_their_manifest_in_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let files = [
        p("removed_mod/__manifest__.py"),
        p("removed_mod/models/x.py"),
        p("never_a_module/x.py"),
    ];
    let got = changed_modules(root, &[root.to_path_buf()], &files);
    assert_eq!(got.modules, set(&["removed_mod"]));
    assert_eq!(got.other_files, 1);
}

#[test]
fn paths_that_leave_the_addons_are_never_mapped() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    module(&root, "addons/a");
    module(dir.path(), "escaped");
    let addons = [root.join("addons")];
    let files = [
        p("addons/../../escaped/x.py"),
        p("/etc/passwd"),
        root.join("addons/a/x.py"),
        p("addons/a/../a/x.py"),
    ];
    let got = changed_modules(&root, &addons, &files);
    assert_eq!(got.modules, set(&[]));
    assert_eq!(got.other_files, files.len());
    // An addons path outside the repository root is ignored.
    let got = changed_modules(&root, &[dir.path().to_path_buf()], &[p("escaped/x.py")]);
    assert_eq!(got.other_files, 1);
}

// ---- fake git programs ----

fn script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("fake-git");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
async fn hostile_names_are_refused_before_git_runs() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let fake = script(dir.path(), &format!("touch '{}'", marker.display()));
    let git = Git::new(fake);
    for (from, to) in [
        ("--output=/tmp/x", None),
        ("main", Some("--ext-diff")),
        ("-p", None),
        ("a..b", None),
        ("HEAD", None),
    ] {
        let err = git.diff_files(dir.path(), from, to).await.unwrap_err();
        assert!(matches!(err, GitError::Refused(_)), "{from} {to:?}: {err}");
    }
    let err = git
        .merge_base(dir.path(), "main", "--all")
        .await
        .unwrap_err();
    assert!(matches!(err, GitError::Refused(_)));
    let err = git
        .changed_since_base(dir.path(), "--exec=x", "feature/a")
        .await
        .unwrap_err();
    assert!(matches!(err, GitError::Refused(_)));
    assert!(!marker.exists(), "git must not run for a refused name");
}

#[tokio::test]
async fn missing_git_failures_timeouts_and_floods_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let err = Git::new(dir.path().join("nope"))
        .current_branch(dir.path())
        .await
        .unwrap_err();
    assert!(matches!(err, GitError::NotFound(_)), "{err}");

    let fake = script(
        dir.path(),
        "echo 'fatal: not a git repository' >&2; exit 128",
    );
    let err = Git::new(&fake).branches(dir.path()).await.unwrap_err();
    match err {
        GitError::Failed { stderr, .. } => assert_eq!(stderr, "fatal: not a git repository"),
        other => panic!("{other}"),
    }

    let fake = script(dir.path(), "exec sleep 30");
    let start = std::time::Instant::now();
    let err = Git::new(&fake)
        .with_timeout(Duration::from_millis(200))
        .status(dir.path())
        .await
        .unwrap_err();
    assert!(matches!(err, GitError::Timeout(_)), "{err}");
    assert!(start.elapsed() < Duration::from_secs(10));

    let fake = script(dir.path(), "head -c 9000000 /dev/zero");
    let err = Git::new(&fake).status(dir.path()).await.unwrap_err();
    assert!(matches!(err, GitError::TooLarge), "{err}");

    let fake = script(dir.path(), "echo 'not an id'");
    let err = Git::new(&fake)
        .merge_base(dir.path(), "main", "feature/a")
        .await
        .unwrap_err();
    assert!(matches!(err, GitError::Unexpected(_)), "{err}");
}

#[tokio::test]
async fn git_gets_the_hardened_argument_vector_and_no_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("args");
    let fake = script(
        dir.path(),
        &format!(
            "for a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{}'; cat; printf 'main\\n'",
            log.display()
        ),
    );
    let branch = Git::new(&fake).current_branch(dir.path()).await.unwrap();
    assert_eq!(branch.as_deref(), Some("main"));
    let args = fs::read_to_string(&log).unwrap();
    let args: Vec<&str> = args.lines().collect();
    let mut want: Vec<&str> = crate::feature::GIT_HARDENING.to_vec();
    want.extend(["branch", "--show-current"]);
    assert_eq!(args, want);
}

// ---- real git ----

fn setup(repo: &Path, args: &[&str]) {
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
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn git() -> Git {
    Git::new("git")
        .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
        .with_env("GIT_CONFIG_NOSYSTEM", "1")
}

/// A repository whose root is an addons path (`shop_custom`, `shop_sale`)
/// and which has a second addons path `extra` (`shop_report`), with a
/// `feature/a` branch that changes `shop_sale` and `shop_report`.
fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let repo = fs::canonicalize(dir.path()).unwrap().join("addons");
    fs::create_dir_all(&repo).unwrap();
    setup(&repo, &["init", "-q", "-b", "main"]);
    module(&repo, "shop_custom");
    module(&repo, "shop_sale");
    module(&repo, "extra/shop_report");
    fs::write(repo.join("shop_sale/sale.py"), "a = 1\n").unwrap();
    fs::write(repo.join("extra/shop_report/r.xml"), "<odoo/>\n").unwrap();
    setup(&repo, &["add", "."]);
    setup(&repo, &["commit", "-q", "-m", "init"]);
    setup(&repo, &["switch", "-q", "-c", "feature/a"]);
    fs::write(repo.join("shop_sale/sale.py"), "a = 2\n").unwrap();
    fs::remove_file(repo.join("extra/shop_report/r.xml")).unwrap();
    module(&repo, "shop_new");
    setup(&repo, &["add", "-A"]);
    setup(&repo, &["commit", "-q", "-m", "feature"]);
    setup(&repo, &["switch", "-q", "main"]);
    (dir, repo)
}

#[tokio::test]
async fn real_git_branches_status_and_changed_modules() {
    let (_dir, repo) = repo();
    let git = git();
    let addons = [repo.clone(), repo.join("extra")];

    assert_eq!(
        git.current_branch(&repo).await.unwrap().as_deref(),
        Some("main")
    );
    assert_eq!(git.branches(&repo).await.unwrap(), ["feature/a", "main"]);
    assert_eq!(git.status(&repo).await.unwrap(), []);

    // Between the two branch tips: the modules a switch would update.
    let files = git
        .diff_files(&repo, "main", Some("feature/a"))
        .await
        .unwrap();
    let got = changed_modules(&repo, &addons, &files);
    // shop_new exists only on feature/a, yet its manifest is in the list.
    assert_eq!(got.modules, set(&["shop_new", "shop_report", "shop_sale"]));
    assert_eq!(got.other_files, 0);

    // Dirty files: a change, a staged file and an untracked one.
    setup(&repo, &["switch", "-q", "feature/a"]);
    fs::write(repo.join("shop_custom/x.py"), "x\n").unwrap();
    fs::write(repo.join("notes.txt"), "n\n").unwrap();
    fs::write(repo.join("shop_new/__manifest__.py"), "{'v': 2}\n").unwrap();
    setup(&repo, &["add", "shop_new/__manifest__.py"]);
    let dirty = git.status(&repo).await.unwrap();
    let codes: Vec<(String, String)> = dirty
        .iter()
        .map(|f| (f.code.clone(), f.path.display().to_string()))
        .collect();
    assert_eq!(
        codes,
        [
            ("M ".to_owned(), "shop_new/__manifest__.py".to_owned()),
            ("??".to_owned(), "notes.txt".to_owned()),
            ("??".to_owned(), "shop_custom/x.py".to_owned()),
        ]
    );

    // "Changed on this feature": committed, staged and untracked work since
    // the merge base with main.
    let mb = git.merge_base(&repo, "main", "feature/a").await.unwrap();
    assert!(is_object_id(&mb));
    let files = git
        .changed_since_base(&repo, "main", "feature/a")
        .await
        .unwrap();
    let got = changed_modules(&repo, &addons, &files);
    assert_eq!(
        got.modules,
        set(&["shop_custom", "shop_new", "shop_report", "shop_sale"])
    );
    assert_eq!(got.other_files, 1, "notes.txt");

    // Reading never changes the repository.
    assert_eq!(git.status(&repo).await.unwrap(), dirty);
    assert_eq!(
        git.current_branch(&repo).await.unwrap().as_deref(),
        Some("feature/a")
    );
}

#[tokio::test]
async fn real_git_detached_head_and_unrelated_histories() {
    let (_dir, repo) = repo();
    let git = git();
    setup(&repo, &["switch", "-q", "--detach", "main"]);
    assert_eq!(git.current_branch(&repo).await.unwrap(), None);
    let state = git.repo_state(&repo).await.unwrap();
    assert_eq!(state.branch, None);
    assert_eq!(state.commit.as_deref().map(str::len), Some(7));

    setup(&repo, &["switch", "-q", "--orphan", "lonely"]);
    fs::write(repo.join("x"), "x").unwrap();
    setup(&repo, &["add", "x"]);
    setup(&repo, &["commit", "-q", "-m", "lonely"]);
    let err = git.merge_base(&repo, "main", "lonely").await.unwrap_err();
    assert!(matches!(err, GitError::Failed { .. }), "{err}");
}

#[tokio::test]
async fn real_git_overview_groups_addons_paths_by_repository() {
    let (dir, repo) = repo();
    let git = git();
    let plain = dir.path().join("not-a-repo");
    fs::create_dir_all(&plain).unwrap();
    fs::write(repo.join("dirty.txt"), "d").unwrap();

    let overview = git
        .repos_state(&[repo.clone(), plain.clone(), repo.join("extra")])
        .await;
    assert_eq!(overview.repos.len(), 1);
    let state = &overview.repos[0];
    assert_eq!(state.root, repo.display().to_string());
    assert_eq!(
        state.addons_paths,
        [
            repo.display().to_string(),
            repo.join("extra").display().to_string()
        ]
    );
    assert_eq!(state.branch.as_deref(), Some("main"));
    assert_eq!(state.branches, ["feature/a", "main"]);
    assert_eq!(state.branches_total, 2);
    assert_eq!(state.dirty_total, 1);
    assert_eq!(state.dirty[0].path, p("dirty.txt"));

    assert_eq!(overview.problems.len(), 1);
    assert_eq!(
        overview.problems[0].addons_path,
        plain.display().to_string()
    );
    assert!(overview.problems[0].not_a_repo);
}

#[tokio::test]
async fn real_git_long_dirty_lists_are_capped_but_counted() {
    let (_dir, repo) = repo();
    let many = repo.join("shop_custom/many");
    fs::create_dir_all(&many).unwrap();
    for i in 0..(MAX_DIRTY_LISTED + 5) {
        fs::write(many.join(format!("f{i}.txt")), "x").unwrap();
    }
    let state = git().repo_state(&repo).await.unwrap();
    assert_eq!(state.dirty.len(), MAX_DIRTY_LISTED);
    assert_eq!(state.dirty_total, MAX_DIRTY_LISTED + 5);
}

#[tokio::test]
async fn repository_hooks_never_run() {
    let (_dir, repo) = repo();
    // fsmonitor would run a program from the repository on status.
    let hook = repo.join("monitor.sh");
    fs::write(
        &hook,
        format!("#!/bin/sh\ntouch '{}'\n", repo.join("ran").display()),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    setup(&repo, &["config", "core.fsmonitor", hook.to_str().unwrap()]);
    git().status(&repo).await.unwrap();
    assert!(!repo.join("ran").exists());
}
