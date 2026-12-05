use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use super::*;

#[test]
fn feature_names() {
    for good in ["invoice-qr", "a", "0fix", "x_y-z", &"a".repeat(40)] {
        assert!(validate_feature_name(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "-rf",
        "_x",
        "Invoice",
        "a b",
        "a/b",
        "a.b",
        "é",
        "x\0",
        &"a".repeat(41),
    ] {
        assert_eq!(
            validate_feature_name(bad),
            Err(FeatureError::Name(bad.to_owned())),
            "{bad:?}"
        );
    }
}

#[test]
fn branch_names() {
    for good in [
        "main",
        "19.0",
        "feature/invoice-qr",
        "saas-19.1",
        "a/b/c",
        "x_y",
        "v1.2-rc",
    ] {
        assert!(validate_branch(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "-f",
        "--force",
        "--end-of-options",
        "HEAD",
        "a..b",
        "a//b",
        "/a",
        "a/",
        ".hidden",
        "a/.b",
        "a.",
        "a.lock",
        "a/b.lock/c",
        "a b",
        "a~1",
        "a^",
        "a:b",
        "a?",
        "a*",
        "a[",
        "a\\b",
        "a@{1}",
        "@",
        "a\nb",
        &"a".repeat(201),
    ] {
        assert!(validate_branch(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn derived_names() {
    assert_eq!(feature_branch("invoice-qr").unwrap(), "feature/invoice-qr");
    assert!(feature_branch("--x").is_err());
    assert_eq!(
        feature_database("shop", "invoice-qr").unwrap(),
        "shop_invoice-qr"
    );
    let long = "d".repeat(30);
    let name = "n".repeat(33);
    assert!(matches!(
        feature_database(&long, &name),
        Err(FeatureError::Database { .. })
    ));
    assert!(feature_database(&long, &"n".repeat(32)).is_ok());
    assert!(feature_database("shop", "Bad").is_err());
    assert_eq!(
        stash_message("invoice-qr").unwrap(),
        "odhive: leaving feature invoice-qr"
    );
}

#[test]
fn stash_references() {
    assert!(is_object_id(&"a".repeat(40)));
    assert!(is_object_id(&"0".repeat(64)));
    for bad in ["", "abc", &"A".repeat(40), &"g".repeat(40), &"a".repeat(41)] {
        assert!(!is_object_id(bad), "{bad}");
    }
    assert!(is_stash_entry("stash@{0}"));
    assert!(is_stash_entry("stash@{12}"));
    for bad in ["stash@{}", "stash@{-1}", "stash@{1", "stash", "stash@{1}x"] {
        assert!(!is_stash_entry(bad), "{bad}");
    }
}

fn arg_strings(op: &GitOp) -> Vec<String> {
    op.args()
        .unwrap()
        .into_iter()
        .map(|a| a.into_string().unwrap())
        .collect()
}

#[test]
fn names_come_after_end_of_options() {
    let ops = [
        GitOp::CreateBranch {
            branch: "feature/x".into(),
            base: "main".into(),
        },
        GitOp::Switch {
            branch: "feature/x".into(),
        },
        GitOp::DiffNames {
            from: "main".into(),
            to: Some("feature/x".into()),
        },
        GitOp::MergeBase {
            a: "main".into(),
            b: "feature/x".into(),
        },
        GitOp::IsMerged {
            branch: "feature/x".into(),
            into: "main".into(),
        },
        GitOp::DeleteMerged {
            branch: "feature/x".into(),
        },
        GitOp::StashApply {
            oid: "a".repeat(40),
        },
        GitOp::StashDrop {
            entry: "stash@{0}".into(),
        },
    ];
    for op in ops {
        let args = arg_strings(&op);
        let end = args
            .iter()
            .position(|a| a == "--end-of-options")
            .unwrap_or_else(|| panic!("{op:?}"));
        // Before it: the subcommand (and stash's action), then flags only.
        let words = args[..end].iter().filter(|a| !a.starts_with('-')).count();
        assert!(words <= 2 && end + 1 < args.len(), "{args:?}");
    }
}

#[test]
fn no_destructive_or_network_arguments() {
    let ops = [
        GitOp::Status,
        GitOp::CurrentBranch,
        GitOp::Branches,
        GitOp::StashList,
        GitOp::StashPush {
            feature: "x".into(),
        },
        GitOp::Switch {
            branch: "main".into(),
        },
        GitOp::DeleteMerged {
            branch: "feature/x".into(),
        },
        GitOp::DiffNames {
            from: "main".into(),
            to: None,
        },
    ];
    let allowed = ["status", "branch", "switch", "stash", "diff", "merge-base"];
    for op in ops {
        let args = arg_strings(&op);
        assert!(allowed.contains(&args[0].as_str()), "{args:?}");
        for bad in [
            "-D",
            "-f",
            "--force",
            "--discard-changes",
            "--hard",
            "--remote",
        ] {
            assert!(!args.iter().any(|a| a == bad), "{bad} in {args:?}");
        }
    }
    assert!(GIT_HARDENING.contains(&"core.hooksPath=/dev/null"));
    assert!(GIT_HARDENING.contains(&"protocol.allow=never"));
    assert!(GIT_HARDENING.contains(&"core.fsmonitor=false"));
}

#[test]
fn hostile_names_are_refused_before_git_runs() {
    let bad = [
        GitOp::Switch {
            branch: "--orphan=x".into(),
        },
        GitOp::CreateBranch {
            branch: "x".into(),
            base: "--upload-pack=touch /tmp/p".into(),
        },
        GitOp::DiffNames {
            from: "main".into(),
            to: Some("--output=/etc/passwd".into()),
        },
        GitOp::DeleteMerged {
            branch: "-D".into(),
        },
        GitOp::IsMerged {
            branch: "x".into(),
            into: "../../etc".into(),
        },
        GitOp::StashPush {
            feature: "x --all".into(),
        },
        GitOp::StashApply {
            oid: "stash@{0}".into(),
        },
        GitOp::StashDrop {
            entry: "--all".into(),
        },
        GitOp::MergeBase {
            a: "main".into(),
            b: "HEAD@{1}".into(),
        },
    ];
    for op in bad {
        assert!(op.args().is_err(), "{op:?}");
        assert!(op.command(Path::new("git"), Path::new("/")).is_err());
    }
}

#[test]
fn command_has_hardening_and_clean_environment() {
    let cmd = GitOp::Status
        .command(Path::new("/usr/bin/git"), Path::new("/w/addons"))
        .unwrap();
    assert_eq!(cmd.get_program(), "/usr/bin/git");
    assert_eq!(cmd.get_current_dir(), Some(Path::new("/w/addons")));
    let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
    assert_eq!(&args[..GIT_HARDENING.len()], GIT_HARDENING);
    assert_eq!(args[GIT_HARDENING.len()], "status");
    let envs: Vec<_> = cmd.get_envs().collect();
    for key in GIT_ENV_REMOVED {
        assert!(envs.contains(&(key.as_ref(), None)), "{key}");
    }
    assert!(envs.contains(&("LC_ALL".as_ref(), Some("C".as_ref()))));
    assert!(envs.contains(&("GIT_TERMINAL_PROMPT".as_ref(), Some("0".as_ref()))));
}

fn feature(name: &str) -> Feature {
    Feature {
        name: name.into(),
        branch: format!("feature/{name}"),
        base: "main".into(),
        instance: "main".into(),
        database: format!("shop_{name}"),
        repos: vec![PathBuf::from("addons")],
    }
}

#[test]
fn features_are_checked_against_the_project() {
    let instances = vec![
        ("main".to_owned(), "shop".to_owned()),
        ("qa".to_owned(), "shop_qa".to_owned()),
    ];
    let addons = vec![PathBuf::from("addons"), PathBuf::from("/src/oca")];
    let ok = |fs: &[Feature]| validate_features(fs, &instances, &addons);

    assert!(ok(&[]).is_ok());
    let mut two_repos = feature("b");
    two_repos.repos.push("/src/oca".into());
    assert!(ok(&[feature("a"), two_repos]).is_ok());

    let mut f = feature("a");
    f.instance = "nope".into();
    assert!(matches!(
        ok(&[f]),
        Err(FeatureError::UnknownInstance { .. })
    ));

    let mut f = feature("qa");
    f.database = "shop_qa".into();
    assert!(matches!(
        ok(&[f]),
        Err(FeatureError::InstanceDatabase { .. })
    ));

    let mut f = feature("a");
    f.repos = vec!["../elsewhere".into()];
    assert!(matches!(ok(&[f]), Err(FeatureError::UnknownRepo { .. })));

    let mut f = feature("a");
    f.repos.clear();
    assert!(matches!(ok(&[f]), Err(FeatureError::Repos(_))));
    let mut f = feature("a");
    f.repos.push("addons".into());
    assert!(matches!(ok(&[f]), Err(FeatureError::Repos(_))));

    let mut f = feature("a");
    f.branch = "--force".into();
    assert!(matches!(ok(&[f]), Err(FeatureError::Branch(_))));
    let mut f = feature("a");
    f.branch = "main".into();
    assert!(matches!(ok(&[f]), Err(FeatureError::Branch(_))));

    let mut f = feature("a");
    f.database = "x;drop".into();
    assert!(matches!(ok(&[f]), Err(FeatureError::Database { .. })));

    assert!(matches!(
        ok(&[feature("a"), feature("a")]),
        Err(FeatureError::Duplicate(_))
    ));
    let mut b = feature("b");
    b.database = "shop_a".into();
    assert!(matches!(
        ok(&[feature("a"), b]),
        Err(FeatureError::Duplicate(_))
    ));

    let many: Vec<_> = (0..=MAX_FEATURES)
        .map(|i| feature(&format!("f{i}")))
        .collect();
    assert_eq!(ok(&many), Err(FeatureError::TooMany));
}

// ---- real git: every argument vector is one git understands ----

fn git(repo: &Path, op: &GitOp) -> Output {
    let mut cmd = op.command(Path::new("git"), repo).expect("valid op");
    cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "OdHive Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "OdHive Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid");
    cmd.output().expect("run git")
}

fn ok(repo: &Path, op: &GitOp) -> String {
    let out = git(repo, op);
    assert!(out.status.success(), "{op:?}: {out:?}");
    String::from_utf8(out.stdout).expect("utf-8")
}

/// Plain git for test setup only (init, add, commit).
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

fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    setup(&repo, &["init", "-q", "-b", "main"]);
    fs::create_dir_all(repo.join("shop_custom")).unwrap();
    fs::write(repo.join("shop_custom/__manifest__.py"), "{'name': 'x'}\n").unwrap();
    setup(&repo, &["add", "."]);
    setup(&repo, &["commit", "-q", "-m", "init"]);
    (dir, repo)
}

fn z_list(text: &str) -> Vec<&str> {
    text.split('\0').filter(|s| !s.is_empty()).collect()
}

#[test]
fn real_git_feature_round_trip() {
    let (_dir, repo) = repo();
    // A hook that would leave a mark if git ran it.
    fs::write(
        repo.join(".git/hooks/post-checkout"),
        "#!/bin/sh\ntouch hook-ran\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            repo.join(".git/hooks/post-checkout"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    assert_eq!(ok(&repo, &GitOp::CurrentBranch).trim(), "main");
    let branch = feature_branch("invoice-qr").unwrap();
    ok(
        &repo,
        &GitOp::CreateBranch {
            branch: branch.clone(),
            base: "main".into(),
        },
    );
    let branches = ok(&repo, &GitOp::Branches);
    assert!(branches.lines().any(|l| l == branch), "{branches}");
    ok(
        &repo,
        &GitOp::Switch {
            branch: branch.clone(),
        },
    );
    assert_eq!(ok(&repo, &GitOp::CurrentBranch).trim(), branch);
    assert!(!repo.join("hook-ran").exists(), "hooks must not run");

    // Commit a change on the feature, then see it in the diff.
    fs::create_dir_all(repo.join("invoice_qr")).unwrap();
    fs::write(repo.join("invoice_qr/__manifest__.py"), "{}\n").unwrap();
    setup(&repo, &["add", "."]);
    setup(&repo, &["commit", "-q", "-m", "qr"]);
    let diff = ok(
        &repo,
        &GitOp::DiffNames {
            from: "main".into(),
            to: Some(branch.clone()),
        },
    );
    assert_eq!(z_list(&diff), ["invoice_qr/__manifest__.py"]);
    let base = ok(
        &repo,
        &GitOp::MergeBase {
            a: "main".into(),
            b: branch.clone(),
        },
    );
    assert!(is_object_id(base.trim()), "{base}");

    // Dirty tree: tracked and untracked changes.
    fs::write(repo.join("shop_custom/__manifest__.py"), "{'v': 2}\n").unwrap();
    fs::write(repo.join("shop_custom/new.py"), "x = 1\n").unwrap();
    let status = ok(&repo, &GitOp::Status);
    let entries = z_list(&status);
    assert!(
        entries.contains(&" M shop_custom/__manifest__.py"),
        "{entries:?}"
    );
    assert!(entries.contains(&"?? shop_custom/new.py"), "{entries:?}");
    let worktree = ok(
        &repo,
        &GitOp::DiffNames {
            from: base.trim().into(),
            to: None,
        },
    );
    assert_eq!(
        z_list(&worktree),
        ["invoice_qr/__manifest__.py", "shop_custom/__manifest__.py"]
    );

    // Stash, switch away and back, apply: nothing is lost.
    ok(
        &repo,
        &GitOp::StashPush {
            feature: "invoice-qr".into(),
        },
    );
    assert!(z_list(&ok(&repo, &GitOp::Status)).is_empty());
    ok(
        &repo,
        &GitOp::Switch {
            branch: "main".into(),
        },
    );
    assert!(!repo.join("invoice_qr").exists());
    ok(
        &repo,
        &GitOp::Switch {
            branch: branch.clone(),
        },
    );
    let list = ok(&repo, &GitOp::StashList);
    let (oid, entry) = list.trim().split_once(' ').expect("one stash");
    assert!(is_object_id(oid) && is_stash_entry(entry), "{list}");
    ok(&repo, &GitOp::StashApply { oid: oid.into() });
    assert_eq!(
        fs::read_to_string(repo.join("shop_custom/__manifest__.py")).unwrap(),
        "{'v': 2}\n"
    );
    assert!(repo.join("shop_custom/new.py").exists());
    ok(
        &repo,
        &GitOp::StashDrop {
            entry: entry.into(),
        },
    );
    assert!(ok(&repo, &GitOp::StashList).trim().is_empty());
}

#[test]
fn real_git_refuses_to_lose_work_or_delete_unmerged() {
    let (_dir, repo) = repo();
    let branch = feature_branch("wip").unwrap();
    ok(
        &repo,
        &GitOp::CreateBranch {
            branch: branch.clone(),
            base: "main".into(),
        },
    );
    ok(
        &repo,
        &GitOp::Switch {
            branch: branch.clone(),
        },
    );
    fs::write(
        repo.join("shop_custom/__manifest__.py"),
        "{'v': 'feature'}\n",
    )
    .unwrap();
    setup(&repo, &["commit", "-qam", "feature change"]);

    // Not merged: is-ancestor says no and --delete refuses.
    let merged = git(
        &repo,
        &GitOp::IsMerged {
            branch: branch.clone(),
            into: "main".into(),
        },
    );
    assert_eq!(merged.status.code(), Some(1));
    ok(
        &repo,
        &GitOp::Switch {
            branch: "main".into(),
        },
    );
    let delete = git(
        &repo,
        &GitOp::DeleteMerged {
            branch: branch.clone(),
        },
    );
    assert!(!delete.status.success(), "{delete:?}");
    assert!(ok(&repo, &GitOp::Branches).lines().any(|l| l == branch));

    // An uncommitted change that the switch would overwrite: git refuses
    // and the change is still there.
    fs::write(repo.join("shop_custom/__manifest__.py"), "{'v': 'local'}\n").unwrap();
    let switch = git(
        &repo,
        &GitOp::Switch {
            branch: branch.clone(),
        },
    );
    assert!(!switch.status.success(), "{switch:?}");
    assert_eq!(ok(&repo, &GitOp::CurrentBranch).trim(), "main");
    assert_eq!(
        fs::read_to_string(repo.join("shop_custom/__manifest__.py")).unwrap(),
        "{'v': 'local'}\n"
    );

    // A missing branch is not guessed from a remote.
    let missing = git(
        &repo,
        &GitOp::Switch {
            branch: "feature/nope".into(),
        },
    );
    assert!(!missing.status.success());

    // Once merged, the branch can be deleted.
    setup(&repo, &["checkout", "-q", "--", "."]);
    setup(&repo, &["merge", "-q", "--ff-only", &branch]);
    let merged = git(
        &repo,
        &GitOp::IsMerged {
            branch: branch.clone(),
            into: "main".into(),
        },
    );
    assert!(merged.status.success());
    ok(
        &repo,
        &GitOp::DeleteMerged {
            branch: branch.clone(),
        },
    );
    assert!(!ok(&repo, &GitOp::Branches).lines().any(|l| l == branch));
}

#[test]
fn features_round_trip_through_toml() {
    let text = r#"
name = "invoice-qr"
branch = "feature/invoice-qr"
base = "19.0"
instance = "main"
database = "shop_invoice-qr"
repos = ["addons"]
"#;
    let f: Feature = toml::from_str(text).unwrap();
    assert_eq!(f.base, "19.0");
    let back: Feature = toml::from_str(&toml::to_string(&f).unwrap()).unwrap();
    assert_eq!(back, f);
    let extra = format!("{text}stash = \"x\"\n");
    assert!(toml::from_str::<Feature>(&extra).is_err());
}
