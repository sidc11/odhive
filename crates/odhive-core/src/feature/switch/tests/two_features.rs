//! Task 20.8: two features side by side, work that must never be lost, and
//! names that look like options.

use super::*;
use crate::feature::FeatureError;

/// [`workspace`] plus feature `pay`, branched from `main`, whose branch
/// changes `stock_x` and adds `pay_x` (`qr` changes `sale_x`, adds `new_x`
/// and removes `stock_x`; `same_x` is the same everywhere).
async fn two_features() -> Ws {
    let mut ws = workspace().await;
    let feature = plan_feature(
        &ws.config,
        &NewFeature {
            name: "pay".into(),
            base: "main".into(),
            ..NewFeature::default()
        },
    )
    .unwrap();
    create_branches(&git(), std::slice::from_ref(&ws.repo), &feature)
        .await
        .unwrap();
    ws.config.features.push(feature);

    setup(&ws.repo, &["switch", "-q", "feature/pay"]);
    module(&ws.repo, "stock_x", "{'v': 2}\n");
    module(&ws.repo, "pay_x", "{}\n");
    setup(&ws.repo, &["add", "-A"]);
    setup(&ws.repo, &["commit", "-q", "-m", "pay work"]);
    setup(&ws.repo, &["switch", "-q", "main"]);
    ws
}

fn database(ws: &Ws) -> Option<(String, String)> {
    crate::feature::manage::current_database(&ws.project_dir, &ws.config).unwrap()
}

fn read(ws: &Ws, rel: &str) -> Option<String> {
    fs::read_to_string(ws.repo.join(rel)).ok()
}

#[tokio::test]
async fn two_features_keep_their_own_databases_and_update_only_their_changes() {
    let ws = two_features().await;
    let (qr, pay) = (&ws.config.features[0], &ws.config.features[1]);
    assert_ne!(qr.database, pay.database);
    assert_eq!(
        (qr.database.as_str(), pay.database.as_str()),
        ("acme_main_qr", "acme_main_pay")
    );

    // Base → qr.
    let host = Host::running(&["main"]);
    let out = run(&ws, &to(Some("qr")), &host).await.unwrap();
    assert_eq!(out.updated, ["new_x", "sale_x"]);
    assert_eq!(database(&ws), Some(("main".into(), "acme_main_qr".into())));

    // qr → pay: the database left is qr's (its snapshot is of qr's), the
    // update holds what differs between the two branches and is there on
    // pay (new_x is not), never same_x.
    let host = Host::running(&["main"]);
    let req = SwitchRequest {
        snapshot: true,
        ..to(Some("pay"))
    };
    let out = run(&ws, &req, &host).await.unwrap();
    assert_eq!(current(&ws.repo), "feature/pay");
    assert_eq!(out.from.as_deref(), Some("qr"));
    assert_eq!(out.snapshot.as_deref(), Some("acme_main_qr__snap_1"));
    assert_eq!(out.updated, ["pay_x", "sale_x", "stock_x"]);
    assert_eq!(
        host.calls(),
        [
            "stop",
            "snapshot acme_main_qr",
            "start main -u pay_x,sale_x,stock_x"
        ]
    );
    assert_eq!(database(&ws), Some(("main".into(), "acme_main_pay".into())));

    // pay → qr gives qr's database back; pay_x and stock_x are gone there,
    // new_x is back.
    let host = Host::running(&["main"]);
    let out = run(&ws, &to(Some("qr")), &host).await.unwrap();
    assert_eq!(current(&ws.repo), "feature/qr");
    assert_eq!(out.updated, ["new_x", "sale_x"]);
    assert_eq!(database(&ws), Some(("main".into(), "acme_main_qr".into())));

    // Back to the base: only qr's own changes are updated (stock_x is back,
    // new_x gone), the instance database is the instance's again.
    let host = Host::running(&["main"]);
    let out = run(&ws, &to(None), &host).await.unwrap();
    assert_eq!(current(&ws.repo), "main");
    assert_eq!(out.updated, ["sale_x", "stock_x"]);
    assert_eq!(database(&ws), None);

    // Both features were used; each keeps its own last use.
    let rt = ws.store.load().unwrap();
    assert!(rt.last_used.contains_key("qr") && rt.last_used.contains_key("pay"));
}

#[tokio::test]
async fn each_feature_gets_back_only_its_own_uncommitted_work() {
    let ws = two_features().await;
    let stash = |name: &str| SwitchRequest {
        stash: true,
        ..to(Some(name))
    };

    // Work on qr: a changed tracked file and a new file.
    run(&ws, &to(Some("qr")), &Host::default()).await.unwrap();
    fs::write(ws.repo.join("sale_x/models.py"), "qr = 1\n").unwrap();
    fs::write(ws.repo.join("same_x/__manifest__.py"), "{'qr': 1}\n").unwrap();

    // To pay, stashing qr's work: none of it shows on pay.
    let out = run(&ws, &stash("pay"), &Host::default()).await.unwrap();
    assert!(out.repos[0].stashed.is_some());
    assert_eq!(read(&ws, "sale_x/models.py"), None);
    assert_eq!(read(&ws, "same_x/__manifest__.py").as_deref(), Some("{}\n"));
    assert!(
        out.updated.contains(&"same_x".to_owned()),
        "ran with qr's work"
    );

    // Work on pay, then back to qr: qr's work is back, pay's is put away.
    fs::write(ws.repo.join("pay_x/models.py"), "pay = 1\n").unwrap();
    let out = run(&ws, &stash("qr"), &Host::default()).await.unwrap();
    assert!(out.repos[0].stashed.is_some() && out.repos[0].restored.is_some());
    assert_eq!(read(&ws, "sale_x/models.py").as_deref(), Some("qr = 1\n"));
    assert_eq!(
        read(&ws, "same_x/__manifest__.py").as_deref(),
        Some("{'qr': 1}\n")
    );
    assert_eq!(read(&ws, "pay_x/models.py"), None);
    assert_eq!(stash_count(&ws.repo), 1, "pay's work waits in its stash");

    // Commit qr's work with the developer's own git; back to pay: its work
    // is back and no stash is left behind.
    setup(&ws.repo, &["add", "-A"]);
    setup(&ws.repo, &["commit", "-q", "-m", "more qr work"]);
    let out = run(&ws, &to(Some("pay")), &Host::default()).await.unwrap();
    assert!(out.repos[0].restored.is_some());
    assert_eq!(read(&ws, "pay_x/models.py").as_deref(), Some("pay = 1\n"));
    assert_eq!(read(&ws, "sale_x/models.py"), None);
    assert_eq!(stash_count(&ws.repo), 0);
    assert!(ws.store.load().unwrap().stashes.is_empty());
}

#[tokio::test]
async fn a_failed_switch_between_features_keeps_the_previous_one_whole() {
    let ws = two_features().await;
    run(&ws, &to(Some("qr")), &Host::default()).await.unwrap();
    fs::write(ws.repo.join("sale_x/models.py"), "wip = 1\n").unwrap();
    fs::write(ws.repo.join("sale_x/untracked.xml"), "<odoo/>\n").unwrap();

    let host = Host {
        fail_update_of: Some("main".into()),
        ..Host::running(&["main"])
    };
    let req = SwitchRequest {
        stash: true,
        snapshot: true,
        ..to(Some("pay"))
    };
    let err = run(&ws, &req, &host).await.unwrap_err();
    let SwitchError::RolledBack { branch, left, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(branch, "feature/qr");
    assert!(left.is_empty(), "{err}");

    // qr's branch, its work and its database are back; pay is untouched.
    assert_eq!(current(&ws.repo), "feature/qr");
    assert_eq!(read(&ws, "sale_x/models.py").as_deref(), Some("wip = 1\n"));
    assert_eq!(
        read(&ws, "sale_x/untracked.xml").as_deref(),
        Some("<odoo/>\n")
    );
    assert_eq!(stash_count(&ws.repo), 0);
    let rt = ws.store.load().unwrap();
    assert_eq!(rt.current.as_deref(), Some("qr"));
    assert!(rt.stashes.is_empty());
    assert_eq!(database(&ws), Some(("main".into(), "acme_main_qr".into())));
    // The snapshot is of qr's database; main starts again as it was.
    assert_eq!(host.calls()[1], "snapshot acme_main_qr");
    assert_eq!(host.calls().last().unwrap(), "start main -u ");
    // The feature/pay branch holds only its own commit.
    setup(
        &ws.repo,
        &["diff", "--quiet", "main", "feature/pay", "--", "sale_x"],
    );
}

#[tokio::test]
async fn option_like_branches_and_bases_never_reach_a_switch() {
    // An odhive.toml edited by hand is validated on load; a config that
    // skipped it is still refused before anything stops or switches.
    for (branch, base) in [
        ("--orphan", "main"),
        ("-b", "main"),
        ("feature/qr", "--detach"),
    ] {
        let mut ws = workspace().await;
        ws.config.features[0].branch = branch.into();
        ws.config.features[0].base = base.into();
        let host = Host::running(&["main"]);
        if base == "main" {
            let err = run(&ws, &to(Some("qr")), &host).await.unwrap_err();
            assert!(matches!(err, SwitchError::Manage(_)), "{branch}: {err:?}");
        } else {
            // On the feature, going back to a base that looks like an option.
            let mut rt = FeatureRuntime::default();
            rt.set_current(Some("qr"), 1);
            ws.store.save(&rt).unwrap();
            setup(&ws.repo, &["switch", "-q", "feature/qr"]);
            let err = run(&ws, &to(None), &host).await.unwrap_err();
            assert!(matches!(err, SwitchError::Manage(_)), "{base}: {err:?}");
        }
        assert!(host.calls().is_empty(), "{branch} {base}: nothing stopped");
        assert!(
            ["main", "feature/qr"].contains(&current(&ws.repo).as_str()),
            "no branch named like an option was made"
        );
        let out = std::process::Command::new("git")
            .args(["branch", "--list"])
            .current_dir(&ws.repo)
            .output()
            .unwrap();
        let list = String::from_utf8(out.stdout).unwrap();
        assert!(
            !list.contains("-orphan") && !list.contains("detach"),
            "{list}"
        );
    }
}

#[tokio::test]
async fn a_feature_repo_outside_the_project_addons_is_refused() {
    let mut ws = workspace().await;
    ws.config.features[0].repos = vec![PathBuf::from("../elsewhere")];
    let host = Host::running(&["main"]);
    let err = run(&ws, &to(Some("qr")), &host).await.unwrap_err();
    assert!(
        matches!(
            err,
            SwitchError::Manage(ManageError::Feature(FeatureError::UnknownRepo { .. }))
        ),
        "{err:?}"
    );
    assert!(host.calls().is_empty());
    assert_eq!(current(&ws.repo), "main");

    // The preview refuses it the same way.
    let rt = FeatureRuntime::default();
    assert!(
        preview_switch(&git(), &ws.project_dir, &ws.config, &rt, Some("qr"))
            .await
            .is_err()
    );
}
