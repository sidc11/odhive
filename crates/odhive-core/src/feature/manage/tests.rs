use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::project::Instance;

// ---- planning ----

fn project() -> ProjectConfig {
    let mut p = ProjectConfig::new("acme", "19.0");
    p.addons_paths = vec![PathBuf::from("addons"), PathBuf::from("extra")];
    p.instances.push(Instance::new("second"));
    p
}

fn new(name: &str) -> NewFeature {
    NewFeature {
        name: name.into(),
        base: "19.0".into(),
        ..NewFeature::default()
    }
}

#[test]
fn a_new_feature_gets_its_branch_database_instance_and_repo() {
    let p = project();
    let f = plan_feature(&p, &new("invoice-qr")).unwrap();
    assert_eq!(f.branch, "feature/invoice-qr");
    assert_eq!(f.database, "acme_main_invoice-qr");
    assert_eq!(f.instance, "main");
    assert_eq!(f.repos, [PathBuf::from("addons")]);
    assert_eq!(f.base, "19.0");

    let f = plan_feature(
        &p,
        &NewFeature {
            instance: Some("second".into()),
            branch: Some("dev/qr".into()),
            repos: vec![PathBuf::from("extra"), PathBuf::from("addons")],
            ..new("qr")
        },
    )
    .unwrap();
    assert_eq!(f.branch, "dev/qr");
    assert_eq!(f.database, "acme_second_qr");
    assert_eq!(f.repos.len(), 2);
}

#[test]
fn bad_new_features_are_refused() {
    let mut p = project();
    p.features
        .push(plan_feature(&p, &new("invoice-qr")).unwrap());
    assert!(matches!(
        plan_feature(&p, &new("invoice-qr")),
        Err(ManageError::Exists(_))
    ));
    // Same branch as another feature.
    let same_branch = NewFeature {
        branch: Some("feature/invoice-qr".into()),
        ..new("other")
    };
    assert!(matches!(
        plan_feature(&p, &same_branch),
        Err(ManageError::Feature(FeatureError::Duplicate(_)))
    ));
    for bad in [
        new("--force"),
        new("Bad"),
        new("../x"),
        NewFeature {
            base: "--orphan".into(),
            ..new("a")
        },
        NewFeature {
            branch: Some("-D".into()),
            ..new("b")
        },
        NewFeature {
            branch: Some("19.0".into()),
            ..new("c")
        },
        NewFeature {
            repos: vec![PathBuf::from("/etc")],
            ..new("d")
        },
        NewFeature {
            repos: vec![PathBuf::from("addons"), PathBuf::from("addons")],
            ..new("e")
        },
        new(&"x".repeat(41)),
    ] {
        assert!(
            matches!(plan_feature(&p, &bad), Err(ManageError::Feature(_))),
            "{bad:?}"
        );
    }
    assert!(matches!(
        plan_feature(
            &p,
            &NewFeature {
                instance: Some("nope".into()),
                ..new("f")
            }
        ),
        Err(ManageError::NoInstance(_))
    ));
    // The derived database would be an instance's own database.
    p.instances[1].db = Some("acme_main_g".into());
    assert!(matches!(
        plan_feature(&p, &new("g")),
        Err(ManageError::Feature(FeatureError::InstanceDatabase { .. }))
    ));
    assert!(matches!(
        find_feature(&p, "nope"),
        Err(ManageError::Unknown(_))
    ));
    assert_eq!(find_feature(&p, "invoice-qr").unwrap().name, "invoice-qr");
}

#[test]
fn a_feature_database_is_copied_at_least_as_safe_as_its_base() {
    let f = plan_feature(&project(), &new("qr")).unwrap();
    let copy = |safety| FeatureDatabase::Copy { safety };
    let r = feature_copy_request(
        &f,
        "acme_main",
        copy(SafetyLevel::Neutralize),
        None,
        Some(8070),
    )
    .unwrap()
    .unwrap();
    assert_eq!(r.source, "acme_main");
    assert_eq!(r.name, "acme_main_qr");
    assert!(r.neutralize);
    assert_eq!(r.safety, SafetyLevel::Neutralize);
    assert_eq!(r.http_port, Some(8070));
    // The base was anonymized: the copy is too, whatever was asked.
    let r = feature_copy_request(
        &f,
        "acme_main",
        copy(SafetyLevel::DevLogins),
        Some(SafetyLevel::Anonymize),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(r.safety, SafetyLevel::Anonymize);
    // A higher level asked than the base's is kept.
    let r = feature_copy_request(
        &f,
        "acme_main",
        copy(SafetyLevel::Anonymize),
        Some(SafetyLevel::Neutralize),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(r.safety, SafetyLevel::Anonymize);
    assert!(
        feature_copy_request(&f, "acme_main", FeatureDatabase::Empty, None, None)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        feature_copy_request(
            &f,
            "acme_main_qr",
            copy(SafetyLevel::Neutralize),
            None,
            None
        ),
        Err(ManageError::SameDatabase(_))
    ));
    // The API shape: a missing level is Odoo's neutralization only.
    let parsed: FeatureDatabase = serde_json::from_str(r#"{"kind":"copy"}"#).unwrap();
    assert_eq!(parsed, copy(SafetyLevel::Neutralize));
    let parsed: FeatureDatabase = serde_json::from_str(r#"{"kind":"empty"}"#).unwrap();
    assert_eq!(parsed, FeatureDatabase::Empty);
    assert!(serde_json::from_str::<FeatureDatabase>(r#"{"kind":"drop"}"#).is_err());
}

// ---- runtime state ----

const OID: &str = "0123456789abcdef0123456789abcdef01234567";

#[test]
fn runtime_state_round_trips_privately() {
    let dir = tempfile::tempdir().unwrap();
    let store = FeatureStore::new(dir.path());
    assert_eq!(store.load().unwrap(), FeatureRuntime::default());
    let mut state = FeatureRuntime::default();
    state.set_current(Some("invoice-qr"), 7);
    state.stashes.push(OdhiveStash {
        repo: "/home/dev/addons".into(),
        branch: "feature/invoice-qr".into(),
        oid: OID.into(),
        created_at: 5,
    });
    store.save(&state).unwrap();
    let mode = fs::metadata(dir.path().join(STATE_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let back = store.load().unwrap();
    assert_eq!(back, state);
    assert_eq!(back.last_used["invoice-qr"], 7);
    assert!(
        back.stash_for("/home/dev/addons", "feature/invoice-qr")
            .is_some()
    );
    assert!(back.stash_for("/home/dev/addons", "main").is_none());

    state.set_current(None, 9);
    assert_eq!(state.current, None);
    assert_eq!(state.last_used["invoice-qr"], 7);
    state.set_current(Some("invoice-qr"), 9);
    state.forget("invoice-qr");
    assert_eq!(state.current, None);
    assert!(state.last_used.is_empty());
}

#[test]
fn bad_runtime_state_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = FeatureStore::new(dir.path());
    let file = dir.path().join(STATE_FILE);
    let stash = |repo: &str, branch: &str, oid: &str| {
        format!(
            r#"{{"stashes":[{{"repo":"{repo}","branch":"{branch}","oid":"{oid}","created_at":1}}]}}"#
        )
    };
    for bad in [
        "not json".to_owned(),
        r#"{"current":"--force"}"#.to_owned(),
        r#"{"last_used":{"Bad":1}}"#.to_owned(),
        r#"{"extra":1}"#.to_owned(),
        stash("/r", "-D", OID),
        stash("/r", "main", "stash@{0}"),
        stash("relative", "main", OID),
    ] {
        fs::write(&file, &bad).unwrap();
        assert!(
            matches!(store.load(), Err(ManageError::State { .. })),
            "{bad}"
        );
    }
    fs::write(&file, " ".repeat(300 * 1024)).unwrap();
    assert!(matches!(store.load(), Err(ManageError::State { .. })));
    let hostile = FeatureRuntime {
        current: Some("../x".into()),
        ..FeatureRuntime::default()
    };
    assert!(store.save(&hostile).is_err());
}

#[tokio::test]
async fn hostile_names_are_refused_before_git_runs() {
    // A git that does not exist: reaching it would be `GitError::NotFound`.
    let git = Git::new("/nonexistent/git");
    let mut runtime = FeatureRuntime::default();
    let roots = [PathBuf::from("/tmp")];
    for to in ["--force", "-", "a..b", "HEAD", "x y"] {
        assert!(
            matches!(
                switch_branches(&git, &mut runtime, &roots, to, true, 0).await,
                Err(ManageError::Feature(FeatureError::Branch(_)))
            ),
            "{to}"
        );
    }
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
        .with_env("GIT_AUTHOR_NAME", "OdHive Test")
        .with_env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .with_env("GIT_COMMITTER_NAME", "OdHive Test")
        .with_env("GIT_COMMITTER_EMAIL", "test@example.invalid")
}

/// A repository on `main` with module `mod_<name>`.
fn make_repo(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    fs::create_dir_all(repo.join(format!("mod_{name}"))).unwrap();
    fs::write(repo.join(format!("mod_{name}/__manifest__.py")), "{}\n").unwrap();
    setup(&repo, &["init", "-q", "-b", "main"]);
    setup(&repo, &["add", "."]);
    setup(&repo, &["commit", "-q", "-m", "init"]);
    repo
}

/// A project folder with two addons repositories `addons` and `extra`, and
/// feature `qr` on both.
fn workspace() -> (tempfile::TempDir, PathBuf, ProjectConfig, Feature) {
    let dir = tempfile::tempdir().unwrap();
    let project_dir = fs::canonicalize(dir.path()).unwrap();
    make_repo(&project_dir, "addons");
    make_repo(&project_dir, "extra");
    let config = project();
    let feature = plan_feature(
        &config,
        &NewFeature {
            base: "main".into(),
            repos: vec![PathBuf::from("addons"), PathBuf::from("extra")],
            ..new("qr")
        },
    )
    .unwrap();
    (dir, project_dir, config, feature)
}

fn current(repo: &Path) -> String {
    let out = std::process::Command::new("git")
        .args(["branch", "--show-current"])
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn stash_count(repo: &Path) -> usize {
    let out = std::process::Command::new("git")
        .args(["stash", "list"])
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().lines().count()
}

#[tokio::test]
async fn real_git_create_checks_every_repository_first() {
    let (_dir, project_dir, config, feature) = workspace();
    let git = git();
    let roots = feature_roots(&project_dir, &config, &feature).unwrap();
    assert_eq!(
        roots,
        [project_dir.join("addons"), project_dir.join("extra")]
    );

    // The branch exists in the second repository: nothing is created.
    setup(&roots[1], &["branch", "feature/qr"]);
    assert!(matches!(
        create_branches(&git, &roots, &feature).await,
        Err(ManageError::BranchExists { .. })
    ));
    assert!(
        !git.branches(&roots[0])
            .await
            .unwrap()
            .contains(&feature.branch)
    );
    setup(&roots[1], &["branch", "-D", "feature/qr"]);

    // No base branch.
    let mut other = feature.clone();
    other.base = "19.0".into();
    assert!(matches!(
        create_branches(&git, &roots, &other).await,
        Err(ManageError::NoBranch { .. })
    ));

    create_branches(&git, &roots, &feature).await.unwrap();
    for root in &roots {
        assert!(git.branches(root).await.unwrap().contains(&feature.branch));
        assert_eq!(current(root), "main", "create does not switch");
    }
    assert!(
        git.is_merged(&roots[0], "feature/qr", "main")
            .await
            .unwrap()
    );
    assert!(matches!(
        git.is_merged(&roots[0], "feature/none", "main").await,
        Err(GitError::Failed { .. })
    ));

    // An addons path outside any repository.
    let mut bad = config.clone();
    bad.addons_paths.push(PathBuf::from("plain"));
    fs::create_dir_all(project_dir.join("plain")).unwrap();
    let mut f = feature.clone();
    f.repos = vec![PathBuf::from("plain")];
    // `git::head` walks up; keep it from finding a repository above.
    if crate::git::head(&project_dir.join("plain")).is_none() {
        assert!(matches!(
            feature_roots(&project_dir, &bad, &f),
            Err(ManageError::NotARepo(_))
        ));
    }
    f.repos = vec![PathBuf::from("/etc")];
    assert!(matches!(
        feature_roots(&project_dir, &bad, &f),
        Err(ManageError::Feature(FeatureError::UnknownRepo { .. }))
    ));
}

#[tokio::test]
async fn real_git_new_branches_are_removed_again_unless_they_got_work() {
    let (_dir, project_dir, config, feature) = workspace();
    let git = git();
    let roots = feature_roots(&project_dir, &config, &feature).unwrap();
    create_branches(&git, &roots, &feature).await.unwrap();
    assert!(remove_new_branches(&git, &roots, &feature).await.is_empty());
    for root in &roots {
        assert!(!git.branches(root).await.unwrap().contains(&feature.branch));
    }

    // A commit on the new branch in the second repository: only
    // `branch --delete` runs, so that branch and its work stay.
    create_branches(&git, &roots, &feature).await.unwrap();
    setup(&roots[1], &["switch", "-q", "feature/qr"]);
    fs::write(roots[1].join("mod_extra/models.py"), "x = 1\n").unwrap();
    setup(&roots[1], &["add", "."]);
    setup(&roots[1], &["commit", "-q", "-m", "work"]);
    setup(&roots[1], &["switch", "-q", "main"]);
    let left = remove_new_branches(&git, &roots, &feature).await;
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].contains("feature/qr"), "{left:?}");
    assert!(
        !git.branches(&roots[0])
            .await
            .unwrap()
            .contains(&feature.branch)
    );
    assert!(
        git.branches(&roots[1])
            .await
            .unwrap()
            .contains(&feature.branch)
    );
}

#[tokio::test]
async fn real_git_switch_stashes_and_brings_work_back() {
    let (_dir, project_dir, config, feature) = workspace();
    let git = git();
    let roots = feature_roots(&project_dir, &config, &feature).unwrap();
    create_branches(&git, &roots, &feature).await.unwrap();
    let mut rt = FeatureRuntime::default();

    // Clean switch to the feature.
    let done = switch_branches(&git, &mut rt, &roots, "feature/qr", false, 1)
        .await
        .unwrap();
    assert_eq!(done.len(), 2);
    assert!(done.iter().all(|d| d.from == "main" && d.stashed.is_none()));
    assert!(roots.iter().all(|r| current(r) == "feature/qr"));

    // Work on the feature: a tracked change and a new file.
    let manifest = roots[0].join("mod_addons/__manifest__.py");
    fs::write(&manifest, "{'v': 2}\n").unwrap();
    fs::write(roots[0].join("mod_addons/new.py"), "x = 1\n").unwrap();

    // Without stash: refused, nothing changes.
    let err = switch_branches(&git, &mut rt, &roots, "main", false, 2)
        .await
        .unwrap_err();
    let ManageError::Dirty(dirty) = err else {
        panic!("{err:?}")
    };
    assert_eq!(dirty.len(), 1);
    assert_eq!(dirty[0].repo, roots[0].display().to_string());
    assert_eq!(dirty[0].total, 2);
    assert!(roots.iter().all(|r| current(r) == "feature/qr"));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "{'v': 2}\n");

    // With stash: the work goes into OdHive's stash.
    let done = switch_branches(&git, &mut rt, &roots, "main", true, 3)
        .await
        .unwrap();
    assert!(done[0].stashed.is_some());
    assert!(done[1].stashed.is_none());
    assert!(roots.iter().all(|r| current(r) == "main"));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "{}\n");
    assert!(!roots[0].join("mod_addons/new.py").exists());
    let kept = rt
        .stash_for(&roots[0].display().to_string(), "feature/qr")
        .unwrap();
    assert_eq!(kept.created_at, 3);
    assert_eq!(stash_count(&roots[0]), 1);

    // Back to the feature: the work is applied and the stash dropped.
    let done = switch_branches(&git, &mut rt, &roots, "feature/qr", false, 4)
        .await
        .unwrap();
    assert!(done[0].restored.is_some(), "{done:?}");
    assert!(done[0].restore_problem.is_none());
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "{'v': 2}\n");
    assert!(roots[0].join("mod_addons/new.py").exists());
    assert!(rt.stashes.is_empty());
    assert_eq!(stash_count(&roots[0]), 0);

    // Switching to the branch already checked out changes nothing.
    let done = switch_branches(&git, &mut rt, &roots, "feature/qr", false, 5)
        .await
        .unwrap();
    assert!(done.iter().all(|d| d.stashed.is_none()));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "{'v': 2}\n");

    // A missing target branch is refused before anything changes.
    assert!(matches!(
        switch_branches(&git, &mut rt, &roots, "feature/nope", true, 6).await,
        Err(ManageError::NoBranch { .. })
    ));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "{'v': 2}\n");
}

#[tokio::test]
async fn real_git_failed_switch_rolls_every_repository_back() {
    let (_dir, project_dir, config, feature) = workspace();
    let git = git();
    let roots = feature_roots(&project_dir, &config, &feature).unwrap();
    create_branches(&git, &roots, &feature).await.unwrap();
    let mut rt = FeatureRuntime::default();

    // Uncommitted work in the first repository; the second one's index is
    // locked, so its switch fails after the first one switched.
    let manifest = roots[0].join("mod_addons/__manifest__.py");
    fs::write(&manifest, "{'wip': 1}\n").unwrap();
    fs::write(roots[0].join("untracked.txt"), "keep me\n").unwrap();
    fs::write(roots[1].join(".git/index.lock"), "").unwrap();

    let err = switch_branches(&git, &mut rt, &roots, "feature/qr", true, 1)
        .await
        .unwrap_err();
    let ManageError::Failed { repo, left, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(*repo, roots[1].display().to_string());
    assert!(left.is_empty(), "{err}");
    assert!(err.to_string().contains("everything was put back"), "{err}");
    // Both repositories are on their previous branch, the work is back in
    // the working tree and no stash is left behind.
    assert!(roots.iter().all(|r| current(r) == "main"));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "{'wip': 1}\n");
    assert_eq!(
        fs::read_to_string(roots[0].join("untracked.txt")).unwrap(),
        "keep me\n"
    );
    assert_eq!(stash_count(&roots[0]), 0);
    assert!(rt.stashes.is_empty());

    fs::remove_file(roots[1].join(".git/index.lock")).unwrap();
    switch_branches(&git, &mut rt, &roots, "feature/qr", true, 2)
        .await
        .unwrap();
    assert!(roots.iter().all(|r| current(r) == "feature/qr"));
}

#[tokio::test]
async fn real_git_detached_heads_and_pending_stashes_are_refused() {
    let (_dir, project_dir, config, feature) = workspace();
    let git = git();
    let roots = feature_roots(&project_dir, &config, &feature).unwrap();
    create_branches(&git, &roots, &feature).await.unwrap();
    let mut rt = FeatureRuntime::default();

    setup(&roots[1], &["switch", "-q", "--detach", "main"]);
    assert!(matches!(
        switch_branches(&git, &mut rt, &roots, "feature/qr", true, 1).await,
        Err(ManageError::Detached { .. })
    ));
    setup(&roots[1], &["switch", "-q", "main"]);

    // Leave dirty work on main, come back, and make main dirty again before
    // the first stash was applied: a second stash for main is refused.
    let file = roots[0].join("mod_addons/a.py");
    fs::write(&file, "1\n").unwrap();
    switch_branches(&git, &mut rt, &roots, "feature/qr", true, 2)
        .await
        .unwrap();
    assert_eq!(rt.stashes.len(), 1);
    // Fake a failed apply: forget the stash on the way back by hand.
    let pending = rt.stashes.clone();
    rt.stashes.clear();
    switch_branches(&git, &mut rt, &roots, "main", false, 3)
        .await
        .unwrap();
    assert!(!file.exists());
    rt.stashes = pending;
    fs::write(roots[0].join("mod_addons/b.py"), "2\n").unwrap();
    assert!(matches!(
        switch_branches(&git, &mut rt, &roots, "feature/qr", true, 4).await,
        Err(ManageError::Stashed { .. })
    ));
    assert!(roots[0].join("mod_addons/b.py").exists());

    // Dropped by hand: OdHive forgets it on the next switch.
    setup(&roots[0], &["stash", "drop", "-q"]);
    fs::remove_file(roots[0].join("mod_addons/b.py")).unwrap();
    switch_branches(&git, &mut rt, &roots, "feature/qr", false, 5)
        .await
        .unwrap();
    assert!(rt.stashes.is_empty());
}

#[tokio::test]
async fn real_git_finish_deletes_only_merged_branches() {
    let (_dir, project_dir, mut config, feature) = workspace();
    let git = git();
    let roots = feature_roots(&project_dir, &config, &feature).unwrap();
    create_branches(&git, &roots, &feature).await.unwrap();
    config.features.push(feature.clone());
    let mut rt = FeatureRuntime::default();

    switch_branches(&git, &mut rt, &roots, "feature/qr", false, 1)
        .await
        .unwrap();
    rt.set_current(Some("qr"), 1);
    fs::write(roots[0].join("mod_addons/qr.py"), "qr = 1\n").unwrap();
    setup(&roots[0], &["add", "."]);
    setup(&roots[0], &["commit", "-q", "-m", "qr"]);

    // The current feature cannot be finished.
    assert!(matches!(
        finish_branches(&git, &mut rt, &roots, &feature).await,
        Err(ManageError::Current(_))
    ));
    rt.set_current(None, 2);
    // Its branch is still checked out.
    assert!(matches!(
        finish_branches(&git, &mut rt, &roots, &feature).await,
        Err(ManageError::Current(_))
    ));

    // Leave work on the feature in OdHive's stash.
    fs::write(roots[0].join("mod_addons/wip.py"), "w = 1\n").unwrap();
    switch_branches(&git, &mut rt, &roots, "main", true, 3)
        .await
        .unwrap();

    let list = list_features(&git, &project_dir, &config, &rt).await;
    assert_eq!(list.len(), 1);
    assert!(!list[0].current);
    assert_eq!(list[0].last_used, Some(1));
    assert!(list[0].problem.is_none());
    assert_eq!(list[0].repos[0].merged, Some(false));
    assert_eq!(list[0].repos[1].merged, Some(true));
    assert!(list[0].repos[0].stashed);
    assert!(
        list[0]
            .repos
            .iter()
            .all(|r| r.branch_exists && !r.checked_out)
    );

    // Not merged: refused, both branches stay.
    assert!(matches!(
        finish_branches(&git, &mut rt, &roots, &feature).await,
        Err(ManageError::NotMerged { .. })
    ));
    setup(&roots[0], &["merge", "-q", "--ff-only", "feature/qr"]);
    // Merged, but OdHive keeps a stash of work on it.
    assert!(matches!(
        finish_branches(&git, &mut rt, &roots, &feature).await,
        Err(ManageError::Stashed { .. })
    ));
    for root in &roots {
        assert!(git.branches(root).await.unwrap().contains(&feature.branch));
    }
    setup(&roots[0], &["stash", "pop", "-q"]);
    assert!(roots[0].join("mod_addons/wip.py").exists());

    // Already deleted by hand in one repository: skipped.
    setup(&roots[1], &["branch", "-d", "feature/qr"]);
    let deleted = finish_branches(&git, &mut rt, &roots, &feature)
        .await
        .unwrap();
    assert_eq!(deleted, [roots[0].display().to_string()]);
    for root in &roots {
        assert!(!git.branches(root).await.unwrap().contains(&feature.branch));
    }
    let list = list_features(&git, &project_dir, &config, &rt).await;
    assert!(
        list[0]
            .repos
            .iter()
            .all(|r| !r.branch_exists && r.merged.is_none())
    );

    // A feature whose repository cannot be read has a problem.
    config.features[0].repos = vec![PathBuf::from("extra")];
    fs::rename(roots[1].join(".git"), roots[1].join("git-moved")).unwrap();
    let list = list_features(&git, &project_dir, &config, &rt).await;
    if crate::git::head(&roots[1]).is_none() {
        assert!(list[0].problem.is_some(), "{list:?}");
    }
}

#[test]
fn a_listed_feature_keeps_its_entry_repos_apart_from_their_states() {
    let p = project();
    let feature = plan_feature(&p, &new("qr")).unwrap();
    let info = FeatureInfo {
        feature,
        current: false,
        last_used: None,
        repos: vec![FeatureRepo {
            repo: "/work/addons".into(),
            branch_exists: true,
            merged: Some(false),
            checked_out: false,
            stashed: false,
        }],
        problem: None,
    };
    let text = serde_json::to_string(&info).unwrap();
    assert_eq!(text.matches("\"repos\":").count(), 1, "{text}");
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["repos"], serde_json::json!(["addons"]), "{text}");
    assert_eq!(value["repo_states"][0]["repo"], "/work/addons", "{text}");
}
