use std::fs;
use std::sync::Mutex;

use super::*;
use crate::feature::manage::{NewFeature, create_branches, plan_feature};
use crate::project::Instance;

// ---- a fake host ----

#[derive(Default)]
struct Host {
    /// Instances running now (OdHive's).
    running: Mutex<Vec<String>>,
    /// Every call, in order.
    calls: Mutex<Vec<String>>,
    events: Mutex<Vec<SwitchEvent>>,
    fail_snapshot: bool,
    /// Starting this instance with a non-empty `-u` fails.
    fail_update_of: Option<String>,
    fail_stop: bool,
}

impl Host {
    fn running(ids: &[&str]) -> Self {
        Self {
            running: Mutex::new(ids.iter().map(|&s| s.to_owned()).collect()),
            ..Self::default()
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn steps(&self) -> Vec<SwitchStep> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                SwitchEvent::Step { step } => Some(*step),
                SwitchEvent::Output { .. } => None,
            })
            .collect()
    }
}

impl SwitchHost for Host {
    async fn stop(&self) -> Result<Stopped, String> {
        self.calls.lock().unwrap().push("stop".into());
        if self.fail_stop {
            return Err("engine gone".into());
        }
        let stopped = std::mem::take(&mut *self.running.lock().unwrap());
        Ok(Stopped {
            restart: stopped.clone(),
            stopped,
        })
    }

    async fn snapshot(&self, database: &str) -> Result<String, String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("snapshot {database}"));
        if self.fail_snapshot {
            Err("disk full".into())
        } else {
            Ok(format!("{database}__snap_1"))
        }
    }

    async fn start(&self, id: &str, update: &[String]) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("start {id} -u {}", update.join(",")));
        if !update.is_empty() && self.fail_update_of.as_deref() == Some(id) {
            return Err("odoo-bin exited".into());
        }
        self.running.lock().unwrap().push(id.to_owned());
        Ok(())
    }

    fn event(&self, event: SwitchEvent) {
        self.events.lock().unwrap().push(event);
    }
}

// ---- real git ----

fn setup(repo: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "OdHive Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "OdHive Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output()
        .unwrap();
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

fn module(repo: &Path, name: &str, body: &str) {
    fs::create_dir_all(repo.join(name)).unwrap();
    fs::write(repo.join(name).join("__manifest__.py"), body).unwrap();
}

struct Ws {
    _dir: tempfile::TempDir,
    project_dir: PathBuf,
    repo: PathBuf,
    config: ProjectConfig,
    store: FeatureStore,
}

/// Project `acme` with instances `main` and `second`, addons repository
/// `addons` on `main` holding `sale_x`, `stock_x` and `same_x`, and feature
/// `qr` whose branch changes `sale_x`, adds `new_x` and removes `stock_x`.
async fn workspace() -> Ws {
    let dir = tempfile::tempdir().unwrap();
    let project_dir = fs::canonicalize(dir.path()).unwrap();
    let repo = project_dir.join("addons");
    module(&repo, "sale_x", "{'v': 1}\n");
    module(&repo, "stock_x", "{}\n");
    module(&repo, "same_x", "{}\n");
    fs::write(repo.join("README"), "top-level file\n").unwrap();
    setup(&repo, &["init", "-q", "-b", "main"]);
    setup(&repo, &["add", "."]);
    setup(&repo, &["commit", "-q", "-m", "init"]);

    let mut config = ProjectConfig::new("acme", "19.0");
    config.addons_paths = vec![PathBuf::from("addons")];
    config.instances.push(Instance::new("second"));
    let feature = plan_feature(
        &config,
        &NewFeature {
            name: "qr".into(),
            base: "main".into(),
            ..NewFeature::default()
        },
    )
    .unwrap();
    create_branches(&git(), std::slice::from_ref(&repo), &feature)
        .await
        .unwrap();
    config.features.push(feature);

    setup(&repo, &["switch", "-q", "feature/qr"]);
    module(&repo, "sale_x", "{'v': 2}\n");
    module(&repo, "new_x", "{}\n");
    fs::remove_dir_all(repo.join("stock_x")).unwrap();
    setup(&repo, &["add", "-A"]);
    setup(&repo, &["commit", "-q", "-m", "qr work"]);
    setup(&repo, &["switch", "-q", "main"]);

    let store = FeatureStore::new(&project_dir);
    Ws {
        _dir: dir,
        project_dir,
        repo,
        config,
        store,
    }
}

fn to(name: Option<&str>) -> SwitchRequest {
    SwitchRequest {
        to: name.map(str::to_owned),
        ..SwitchRequest::default()
    }
}

async fn run(ws: &Ws, req: &SwitchRequest, host: &Host) -> Result<SwitchOutcome, SwitchError> {
    switch_feature(&git(), &ws.store, &ws.project_dir, &ws.config, req, host, 7).await
}

#[tokio::test]
async fn a_switch_updates_only_the_changed_modules_and_comes_back() {
    let ws = workspace().await;
    let host = Host::running(&["second"]);

    let out = run(&ws, &to(Some("qr")), &host).await.unwrap();
    assert_eq!(current(&ws.repo), "feature/qr");
    assert_eq!(out.from, None);
    assert_eq!(out.to.as_deref(), Some("qr"));
    assert_eq!(out.branch, "feature/qr");
    // stock_x is gone on the feature branch, same_x did not change, README
    // belongs to no module.
    assert_eq!(out.updated, ["new_x", "sale_x"]);
    assert_eq!(out.stopped, ["second"]);
    assert_eq!(
        out.started,
        ["second", "main"],
        "the feature's instance starts too"
    );
    assert_eq!(out.snapshot, None);
    assert_eq!(
        host.calls(),
        [
            "stop",
            "start second -u new_x,sale_x",
            "start main -u new_x,sale_x"
        ]
    );
    assert_eq!(
        host.steps(),
        [
            SwitchStep::Check,
            SwitchStep::StopInstances,
            SwitchStep::SwitchBranches,
            SwitchStep::StartInstances
        ]
    );
    let rt = ws.store.load().unwrap();
    assert_eq!(rt.current.as_deref(), Some("qr"));
    assert_eq!(rt.last_used.get("qr"), Some(&7));
    assert_eq!(
        crate::feature::manage::current_database(&ws.project_dir, &ws.config).unwrap(),
        Some(("main".into(), "acme_main_qr".into()))
    );

    // Back to the base branch: stock_x is back, new_x gone.
    let host = Host::running(&["main", "second"]);
    let out = run(&ws, &to(None), &host).await.unwrap();
    assert_eq!(current(&ws.repo), "main");
    assert_eq!(out.from.as_deref(), Some("qr"));
    assert_eq!(out.to, None);
    assert_eq!(out.branch, "main");
    assert_eq!(out.updated, ["sale_x", "stock_x"]);
    assert_eq!(out.started, ["main", "second"]);
    assert_eq!(ws.store.load().unwrap().current, None);
    assert_eq!(
        crate::feature::manage::current_database(&ws.project_dir, &ws.config).unwrap(),
        None
    );
}

#[tokio::test]
async fn uncommitted_work_is_refused_before_anything_stops() {
    let ws = workspace().await;
    fs::write(ws.repo.join("same_x/models.py"), "x = 1\n").unwrap();
    let host = Host::running(&["main"]);
    let err = run(&ws, &to(Some("qr")), &host).await.unwrap_err();
    let SwitchError::Manage(ManageError::Dirty(dirty)) = &err else {
        panic!("{err:?}")
    };
    assert_eq!(dirty[0].files, ["same_x/models.py"]);
    assert!(host.calls().is_empty(), "nothing stopped");
    assert_eq!(current(&ws.repo), "main");
    assert!(ws.repo.join("same_x/models.py").exists());
}

#[tokio::test]
async fn stashed_work_comes_back_with_its_modules_and_a_snapshot_is_taken() {
    let ws = workspace().await;
    fs::write(ws.repo.join("same_x/models.py"), "x = 1\n").unwrap();
    let host = Host::running(&["main"]);
    let req = SwitchRequest {
        stash: true,
        snapshot: true,
        ..to(Some("qr"))
    };
    let out = run(&ws, &req, &host).await.unwrap();
    // The base database is left: its snapshot is taken after the stop.
    assert_eq!(out.snapshot.as_deref(), Some("acme_main__snap_1"));
    assert_eq!(host.calls()[..2], ["stop", "snapshot acme_main"]);
    assert!(out.repos[0].stashed.is_some());
    // same_x ran with the uncommitted file: it is updated too.
    assert_eq!(out.updated, ["new_x", "sale_x", "same_x"]);
    assert!(!ws.repo.join("same_x/models.py").exists());

    // Back: the work is applied again; same_x changed in the working tree.
    let host = Host::running(&["main"]);
    let out = run(&ws, &to(None), &host).await.unwrap();
    assert!(out.repos[0].restored.is_some());
    assert_eq!(out.updated, ["sale_x", "same_x", "stock_x"]);
    assert_eq!(
        fs::read_to_string(ws.repo.join("same_x/models.py")).unwrap(),
        "x = 1\n"
    );
    assert_eq!(stash_count(&ws.repo), 0);
    assert!(ws.store.load().unwrap().stashes.is_empty());
}

#[tokio::test]
async fn a_failed_start_goes_back_to_the_previous_branch_and_database() {
    let ws = workspace().await;
    fs::write(ws.repo.join("same_x/models.py"), "wip = 1\n").unwrap();
    fs::write(ws.repo.join("notes.txt"), "keep me\n").unwrap();
    let host = Host {
        fail_update_of: Some("main".into()),
        ..Host::running(&["second", "main"])
    };
    let req = SwitchRequest {
        stash: true,
        ..to(Some("qr"))
    };
    let err = run(&ws, &req, &host).await.unwrap_err();
    let SwitchError::RolledBack {
        error,
        branch,
        left,
    } = &err
    else {
        panic!("{err:?}")
    };
    assert!(error.contains("could not start instance main"), "{error}");
    assert_eq!(branch, "main");
    assert!(left.is_empty(), "{err}");

    // The previous branch, its work, and the base database are back.
    assert_eq!(current(&ws.repo), "main");
    assert_eq!(
        fs::read_to_string(ws.repo.join("same_x/models.py")).unwrap(),
        "wip = 1\n"
    );
    assert_eq!(
        fs::read_to_string(ws.repo.join("notes.txt")).unwrap(),
        "keep me\n"
    );
    assert_eq!(stash_count(&ws.repo), 0);
    let rt = ws.store.load().unwrap();
    assert_eq!(rt.current, None);
    assert!(rt.stashes.is_empty());
    assert_eq!(
        crate::feature::manage::current_database(&ws.project_dir, &ws.config).unwrap(),
        None
    );
    // `second` ran the new code with -u: it updates again on the old code;
    // `main` never started on the feature, it starts as it was.
    assert_eq!(
        host.calls(),
        [
            "stop",
            "start second -u new_x,sale_x,same_x",
            "start main -u new_x,sale_x,same_x",
            "stop",
            "start second -u new_x,sale_x,same_x",
            "start main -u ",
        ]
    );
    assert_eq!(*host.steps().last().unwrap(), SwitchStep::RollBack);
}

#[tokio::test]
async fn a_failed_snapshot_or_stop_switches_nothing() {
    let ws = workspace().await;
    let host = Host {
        fail_snapshot: true,
        ..Host::running(&["main"])
    };
    let req = SwitchRequest {
        snapshot: true,
        ..to(Some("qr"))
    };
    let err = run(&ws, &req, &host).await.unwrap_err();
    assert!(matches!(err, SwitchError::Snapshot { .. }), "{err:?}");
    assert_eq!(current(&ws.repo), "main");
    assert_eq!(
        host.calls(),
        ["stop", "snapshot acme_main", "start main -u "]
    );
    assert_eq!(ws.store.load().unwrap().current, None);

    let host = Host {
        fail_stop: true,
        ..Host::default()
    };
    let err = run(&ws, &to(Some("qr")), &host).await.unwrap_err();
    assert!(matches!(err, SwitchError::Stop(_)), "{err:?}");
    assert_eq!(current(&ws.repo), "main");
}

#[tokio::test]
async fn bad_switches_are_refused_before_anything_stops() {
    let mut ws = workspace().await;
    let host = Host::running(&["main"]);
    // Already on the base branch.
    assert!(matches!(
        run(&ws, &to(None), &host).await,
        Err(SwitchError::Same { name: None })
    ));
    // Unknown and hostile names never reach git.
    for name in ["nope", "--force", "-D", "../x"] {
        assert!(matches!(
            run(&ws, &to(Some(name)), &host).await,
            Err(SwitchError::Manage(ManageError::Unknown(_)))
        ));
    }
    // The feature branch is gone.
    setup(&ws.repo, &["branch", "-D", "feature/qr"]);
    assert!(matches!(
        run(&ws, &to(Some("qr")), &host).await,
        Err(SwitchError::Manage(ManageError::NoBranch { .. }))
    ));
    // A detached head.
    setup(&ws.repo, &["switch", "-q", "--detach", "main"]);
    ws.config.features[0].branch = "main".into();
    assert!(matches!(
        run(&ws, &to(Some("qr")), &host).await,
        Err(SwitchError::Manage(ManageError::Detached { .. }))
    ));
    assert!(host.calls().is_empty());

    // Already on the feature.
    let mut rt = FeatureRuntime::default();
    rt.set_current(Some("qr"), 1);
    ws.store.save(&rt).unwrap();
    assert!(matches!(
        run(&ws, &to(Some("qr")), &host).await,
        Err(SwitchError::Same { name: Some(_) })
    ));
}

#[tokio::test]
async fn a_preview_lists_dirty_files_and_modules_and_changes_nothing() {
    let ws = workspace().await;
    fs::write(ws.repo.join("same_x/models.py"), "x = 1\n").unwrap();
    let rt = FeatureRuntime::default();
    let p = preview_switch(&git(), &ws.project_dir, &ws.config, &rt, Some("qr"))
        .await
        .unwrap();
    assert_eq!((p.from.as_deref(), p.to.as_deref()), (None, Some("qr")));
    assert_eq!(p.branch, "feature/qr");
    assert_eq!(p.left_database, "acme_main");
    assert_eq!(
        (p.instance.as_str(), p.database.as_str()),
        ("main", "acme_main_qr")
    );
    // Uncommitted same_x counts; stock_x (removed on the branch) is listed
    // but the switch leaves it out of -u.
    assert_eq!(p.modules, ["new_x", "sale_x", "same_x", "stock_x"]);
    assert_eq!(p.update, p.modules);
    assert_eq!(p.repos.len(), 1);
    let r = &p.repos[0];
    assert_eq!(r.from, "main");
    assert_eq!(r.dirty_total, 1);
    assert_eq!(r.dirty[0].path, PathBuf::from("same_x/models.py"));
    assert!(!r.stash_pending && !r.stash_waiting);
    // Nothing changed: same branch, work in place, no stash, no state file.
    assert_eq!(current(&ws.repo), "main");
    assert!(ws.repo.join("same_x/models.py").exists());
    assert_eq!(stash_count(&ws.repo), 0);
    assert!(!ws.project_dir.join("features.json").exists());

    // Back to the base from the feature, with OdHive's stash waiting there.
    fs::remove_file(ws.repo.join("same_x/models.py")).unwrap();
    setup(&ws.repo, &["switch", "-q", "feature/qr"]);
    let mut rt = FeatureRuntime::default();
    rt.set_current(Some("qr"), 1);
    rt.stashes.push(crate::feature::manage::OdhiveStash {
        repo: ws.repo.display().to_string(),
        branch: "main".into(),
        oid: "a".repeat(40),
        created_at: 1,
    });
    let p = preview_switch(&git(), &ws.project_dir, &ws.config, &rt, None)
        .await
        .unwrap();
    assert_eq!((p.from.as_deref(), p.to.as_deref()), (Some("qr"), None));
    assert_eq!(p.branch, "main");
    assert_eq!(p.left_database, "acme_main_qr");
    assert_eq!(
        (p.instance.as_str(), p.database.as_str()),
        ("main", "acme_main")
    );
    assert_eq!(p.modules, ["new_x", "sale_x", "stock_x"]);
    assert!(p.repos[0].stash_waiting && !p.repos[0].stash_pending);
    assert!(p.repos[0].dirty.is_empty());
}

#[tokio::test]
async fn a_preview_refuses_what_the_switch_refuses_except_dirty_work() {
    let ws = workspace().await;
    let rt = FeatureRuntime::default();
    let preview = |to: Option<&'static str>| {
        let rt = rt.clone();
        let ws = &ws;
        async move { preview_switch(&git(), &ws.project_dir, &ws.config, &rt, to).await }
    };
    assert!(matches!(
        preview(None).await,
        Err(SwitchError::Same { name: None })
    ));
    for name in ["nope", "--force", "../x"] {
        assert!(matches!(
            preview(Some(name)).await,
            Err(SwitchError::Manage(ManageError::Unknown(_)))
        ));
    }
    setup(&ws.repo, &["branch", "-D", "feature/qr"]);
    assert!(matches!(
        preview(Some("qr")).await,
        Err(SwitchError::Manage(ManageError::NoBranch { .. }))
    ));
}

#[test]
fn more_modules_than_an_update_takes_update_all() {
    let few: BTreeSet<String> = ["a", "b"].iter().map(|&s| s.to_owned()).collect();
    assert_eq!(update_modules(&few), ["a", "b"]);
    let many: BTreeSet<String> = (0..=MAX_UPDATE_MODULES).map(|i| format!("m{i}")).collect();
    assert_eq!(update_modules(&many), ["all"]);
    assert!(update_modules(&BTreeSet::new()).is_empty());
}

#[test]
fn current_database_needs_features_and_a_readable_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = ProjectConfig::new("acme", "19.0");
    // No features: the state file is not even read.
    fs::write(dir.path().join("features.json"), "garbage").unwrap();
    assert_eq!(
        crate::feature::manage::current_database(dir.path(), &config).unwrap(),
        None
    );
    config.addons_paths = vec![PathBuf::from("addons")];
    config.features.push(
        plan_feature(
            &config,
            &NewFeature {
                name: "qr".into(),
                base: "main".into(),
                ..NewFeature::default()
            },
        )
        .unwrap(),
    );
    assert!(crate::feature::manage::current_database(dir.path(), &config).is_err());
    let store = FeatureStore::new(dir.path());
    let mut rt = FeatureRuntime::default();
    rt.set_current(Some("gone"), 1);
    store.save(&rt).unwrap();
    assert_eq!(
        crate::feature::manage::current_database(dir.path(), &config).unwrap(),
        None,
        "a feature no longer listed counts as the base branch"
    );
}

async fn changed(
    ws: &Ws,
    config: &ProjectConfig,
    feature: Option<&str>,
) -> Result<FeatureChanges, ManageError> {
    changed_on_feature(&git(), &ws.store, &ws.project_dir, config, feature).await
}

#[tokio::test]
async fn the_changes_of_the_checked_out_feature_are_read_against_its_merge_base() {
    let ws = workspace().await;
    // The base moves on after the feature left it: not the feature's change.
    module(&ws.repo, "same_x", "{'base': 2}\n");
    setup(&ws.repo, &["commit", "-q", "-am", "base work"]);

    // On the base branch no feature is checked out.
    assert!(matches!(
        changed(&ws, &ws.config, None).await,
        Err(ManageError::NoCurrent)
    ));

    run(&ws, &to(Some("qr")), &Host::default()).await.unwrap();
    // Uncommitted work counts: an untracked module and a top-level file.
    module(&ws.repo, "extra_x", "{}\n");
    fs::write(ws.repo.join("README"), "changed\n").unwrap();

    let c = changed(&ws, &ws.config, None).await.unwrap();
    assert_eq!(c.feature, "qr");
    assert_eq!(c.branch, "feature/qr");
    assert_eq!(c.base, "main");
    // stock_x is removed on the feature: listed, the test scope leaves it
    // out of the index lookup. same_x changed on the base only.
    assert_eq!(
        c.modules.iter().map(String::as_str).collect::<Vec<_>>(),
        ["extra_x", "new_x", "sale_x", "stock_x"]
    );
    assert_eq!(c.other_files, 1, "README belongs to no module");
    assert_eq!(changed(&ws, &ws.config, Some("qr")).await.unwrap(), c);

    // Reading changed nothing.
    assert_eq!(current(&ws.repo), "feature/qr");
    assert_eq!(stash_count(&ws.repo), 0);
    assert!(ws.repo.join("extra_x/__manifest__.py").exists());
}

#[tokio::test]
async fn changes_are_refused_off_the_feature_and_for_bad_names() {
    let ws = workspace().await;
    let mut config = ws.config.clone();
    let pay = plan_feature(
        &config,
        &NewFeature {
            name: "pay".into(),
            base: "main".into(),
            ..NewFeature::default()
        },
    )
    .unwrap();
    config.features.push(pay);
    run(&ws, &to(Some("qr")), &Host::default()).await.unwrap();

    // A name that is not a feature name never reaches git or the state.
    for bad in ["--orphan", "../qr", "QR", ""] {
        assert!(
            matches!(
                changed(&ws, &config, Some(bad)).await,
                Err(ManageError::Feature(_))
            ),
            "{bad:?}"
        );
    }
    assert!(matches!(
        changed(&ws, &config, Some("ghost")).await,
        Err(ManageError::Unknown(_))
    ));
    // Another feature's working tree is not checked out.
    assert!(matches!(
        changed(&ws, &config, Some("pay")).await,
        Err(ManageError::NotCurrent(f)) if f == "pay"
    ));

    // Switched away outside OdHive: the working tree is not the feature's.
    setup(&ws.repo, &["switch", "-q", "main"]);
    match changed(&ws, &config, None).await {
        Err(ManageError::OffBranch {
            branch, expected, ..
        }) => {
            assert_eq!(branch, "main");
            assert_eq!(expected, "feature/qr");
        }
        other => panic!("{other:?}"),
    }
    setup(&ws.repo, &["switch", "-q", "--detach", "feature/qr"]);
    assert!(matches!(
        changed(&ws, &config, None).await,
        Err(ManageError::Detached { .. })
    ));

    // The base branch is gone.
    setup(&ws.repo, &["switch", "-q", "feature/qr"]);
    setup(&ws.repo, &["branch", "-q", "-D", "main"]);
    assert!(matches!(
        changed(&ws, &config, None).await,
        Err(ManageError::NoBranch { branch, .. }) if branch == "main"
    ));
}

mod two_features;
