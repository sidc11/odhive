//! `odhive feature …`: a project's features (a git branch of its addons
//! repositories with a database of its own), through the OdHive service's
//! feature endpoints and jobs. Names are checked here as the API checks them
//! (principle 12), so a bad name fails before anything is sent. Progress
//! goes to stderr, the outcome to stdout.
//!
//! A switch reads the preview first: uncommitted work is listed and, without
//! `--stash`, refused before anything stops. Feature jobs cannot be
//! cancelled (a switch half done always ends switched or put back).

use std::io::Write as _;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use hyper::Method;
use odhive_core::db::safety::SafetyLevel;
use odhive_core::feature::manage::FeatureDatabase;
use odhive_core::feature::switch::SwitchOutcome;
use odhive_core::feature::{validate_branch, validate_feature_name};
use odhive_core::names::{validate_instance_id, validate_project_name};
use odhive_server::jobs::JobResult;
use serde_json::{Value, json};

use super::db::{ask, instances_note, job, print_safety};
use super::{note, say, table_lines};
use crate::cli::{
    FeatureCommand, FeatureFinishArgs, FeatureListArgs, FeatureNewArgs, FeatureSwitchArgs,
};
use crate::client::{API, Client};

/// Uncommitted files listed per repository; the rest are counted.
const MAX_DIRTY_SHOWN: usize = 20;

pub async fn run(c: &Client, cmd: FeatureCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        FeatureCommand::List(a) => list(c, &a).await,
        FeatureCommand::New(a) => new(c, &a).await,
        FeatureCommand::Switch(a) => {
            check_project(&a.project)?;
            switch(c, &a.project, &target(&a)?, a.stash, a.snapshot).await
        }
        FeatureCommand::Finish(a) => finish(c, &a).await,
    }
}

fn check_project(name: &str) -> anyhow::Result<()> {
    validate_project_name(name).with_context(|| format!("invalid project name {name:?}"))
}

fn check_feature(name: &str) -> anyhow::Result<()> {
    validate_feature_name(name).with_context(|| format!("invalid feature name {name:?}"))
}

fn check_branch(what: &str, name: &str) -> anyhow::Result<()> {
    validate_branch(name).with_context(|| format!("invalid {what} {name:?}"))
}

async fn feature_list(c: &Client, project: &str) -> anyhow::Result<Value> {
    c.get(&format!("{API}/projects/{project}/features"))
        .await?
        .json()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

// ------------------------------------------------------------------ list

async fn list(c: &Client, a: &FeatureListArgs) -> anyhow::Result<ExitCode> {
    check_project(&a.project)?;
    let list = feature_list(c, &a.project).await?;
    if a.json {
        let text = serde_json::to_string_pretty(&list).context("could not encode the list")?;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{text}");
        return Ok(ExitCode::SUCCESS);
    }
    for problem in list["repos"]["problems"].as_array().into_iter().flatten() {
        note(format!(
            "{}: {}",
            problem["addons_path"].as_str().unwrap_or("?"),
            problem["message"].as_str().unwrap_or("cannot be read")
        ));
    }
    for line in list_lines(&a.project, &list, now_ms()) {
        say(line);
    }
    Ok(ExitCode::SUCCESS)
}

/// The text list: each repository's branch and uncommitted count, the
/// current feature, then a table of the features.
fn list_lines(project: &str, list: &Value, now: u64) -> Vec<String> {
    let mut out = Vec::new();
    for repo in list["repos"]["repos"].as_array().into_iter().flatten() {
        let on = match (repo["branch"].as_str(), repo["commit"].as_str()) {
            (Some(b), _) => format!("on {b}"),
            (None, Some(c)) => format!("detached at {c}"),
            (None, None) => "detached".to_owned(),
        };
        let dirty = repo["dirty_total"].as_u64().unwrap_or(0);
        let dirty = if dirty == 0 {
            String::new()
        } else {
            format!(", {dirty} uncommitted file(s)")
        };
        out.push(format!(
            "{}: {on}{dirty}",
            repo["root"].as_str().unwrap_or("?")
        ));
    }
    let features = list["features"].as_array().map_or(&[][..], Vec::as_slice);
    if features.is_empty() {
        out.push(format!(
            "no features; `odhive feature new {project} <name>` makes one"
        ));
        return out;
    }
    out.push(match list["current"].as_str() {
        Some(f) => format!("current feature: {f}"),
        None => "current feature: none (base branch)".to_owned(),
    });
    let rows: Vec<Vec<String>> = features
        .iter()
        .map(|f| {
            let text = |k: &str| f[k].as_str().unwrap_or("-").to_owned();
            vec![
                if f["current"].as_bool() == Some(true) {
                    "*".to_owned()
                } else {
                    String::new()
                },
                text("name"),
                text("branch"),
                text("base"),
                text("database"),
                f["last_used"]
                    .as_u64()
                    .map_or_else(|| "never".to_owned(), |t| ago(now, t)),
                state(f),
            ]
        })
        .collect();
    out.extend(table_lines(
        &[
            "",
            "FEATURE",
            "BRANCH",
            "BASE",
            "DATABASE",
            "LAST USED",
            "STATE",
        ],
        &rows,
    ));
    out
}

/// A feature's merged state over its repositories, its stashed work and
/// why it could not be read.
fn state(f: &Value) -> String {
    let repos = f["repo_states"].as_array().map_or(&[][..], Vec::as_slice);
    let mut parts = Vec::new();
    let with_branch: Vec<&Value> = repos
        .iter()
        .filter(|r| r["branch_exists"].as_bool() == Some(true))
        .collect();
    if with_branch.is_empty() {
        parts.push("no branch");
    } else if with_branch
        .iter()
        .any(|r| r["merged"].as_bool() == Some(false))
    {
        parts.push("not merged");
    } else if with_branch
        .iter()
        .all(|r| r["merged"].as_bool() == Some(true))
    {
        parts.push("merged");
    }
    if repos.iter().any(|r| r["stashed"].as_bool() == Some(true)) {
        parts.push("stashed work");
    }
    let mut s = parts.join(", ");
    if let Some(p) = f["problem"].as_str() {
        if !s.is_empty() {
            s.push_str(", ");
        }
        s.push_str(p);
    }
    s
}

/// `3 min ago`-style age of `then` (milliseconds since the epoch).
fn ago(now: u64, then: u64) -> String {
    let secs = now.saturating_sub(then) / 1000;
    match secs {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{} min ago", secs / 60),
        3_600..86_400 => format!("{} h ago", secs / 3_600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

// ------------------------------------------------------------------- new

async fn new(c: &Client, a: &FeatureNewArgs) -> anyhow::Result<ExitCode> {
    let mut body = new_body(a)?;
    if a.base.is_none() {
        let list = feature_list(c, &a.project).await?;
        let base = default_base(&list).context(
            "no base branch to start from (the repository's head is detached?); name it with --base",
        )?;
        check_branch("base branch", &base)?;
        note(format!("starting from {base}"));
        body["base"] = json!(base);
    }
    let job = job(
        c,
        Method::POST,
        &format!("{API}/projects/{}/features", a.project),
        &body,
    )
    .await?;
    if let Some(JobResult::CreateFeature { created }) = job.result {
        instances_note("stopped", &created.stopped);
        instances_note("started again", &created.restarted);
        let f = &created.feature;
        say(format!(
            "made feature {}: branch {} from {} in {}",
            f.name,
            f.branch,
            f.base,
            created.repos.join(", ")
        ));
        match &created.database {
            Some(d) => {
                say(format!("database {} copied from {}", d.name, d.source));
                print_safety(d.safety.as_ref(), d.dev_password.as_deref());
            }
            None => say(format!(
                "database {} starts empty: `odhive db create {} {}` creates it",
                f.database, a.project, f.database
            )),
        }
    }
    if a.switch_to {
        return switch(c, &a.project, &Some(a.name.clone()), a.stash, false).await;
    }
    Ok(ExitCode::SUCCESS)
}

/// The create request, with every name checked; `base` is `null` when the
/// service's list must tell it.
fn new_body(a: &FeatureNewArgs) -> anyhow::Result<Value> {
    check_project(&a.project)?;
    check_feature(&a.name)?;
    if let Some(b) = &a.base {
        check_branch("base branch", b)?;
    }
    if let Some(b) = &a.branch {
        check_branch("branch", b)?;
    }
    if let Some(i) = &a.instance {
        validate_instance_id(i).with_context(|| format!("invalid instance {i:?}"))?;
    }
    if let Some(r) = a
        .repos
        .iter()
        .find(|r| r.as_os_str().is_empty() || r.to_string_lossy().starts_with('-'))
    {
        bail!("invalid addons path {:?}", r.display().to_string());
    }
    let database = if a.empty {
        FeatureDatabase::Empty
    } else {
        FeatureDatabase::Copy {
            safety: a.safety.map(SafetyLevel::from).unwrap_or_default(),
        }
    };
    let mut body = json!({
        "name": a.name,
        "base": a.base,
        "database": database,
        "stop_instances": a.stop.stop_instances,
    });
    if let Some(i) = &a.instance {
        body["instance"] = json!(i);
    }
    if let Some(b) = &a.branch {
        body["branch"] = json!(b);
    }
    if !a.repos.is_empty() {
        body["repos"] = json!(a.repos);
    }
    Ok(body)
}

/// The base a new feature starts from by default, as the web UI picks it:
/// the current feature's base, else the branch the first repository is on.
fn default_base(list: &Value) -> Option<String> {
    if let Some(current) = list["current"].as_str()
        && let Some(f) = list["features"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|f| f["name"].as_str() == Some(current))
    {
        return f["base"].as_str().map(str::to_owned);
    }
    list["repos"]["repos"][0]["branch"]
        .as_str()
        .map(str::to_owned)
}

// ---------------------------------------------------------------- switch

/// The feature `odhive feature switch` goes to; `None` = the base branch.
fn target(a: &FeatureSwitchArgs) -> anyhow::Result<Option<String>> {
    match (&a.feature, a.base) {
        (Some(f), false) => {
            check_feature(f)?;
            Ok(Some(f.clone()))
        }
        (None, true) => Ok(None),
        _ => bail!("name a feature or pass --base, not both"),
    }
}

async fn switch(
    c: &Client,
    project: &str,
    to: &Option<String>,
    stash: bool,
    snapshot: bool,
) -> anyhow::Result<ExitCode> {
    let query = to.as_ref().map(|f| format!("?to={f}")).unwrap_or_default();
    let preview: Value = c
        .get(&format!("{API}/projects/{project}/features/preview{query}"))
        .await?
        .json()?;
    for line in preview_lines(&preview) {
        note(line);
    }
    if let Some(why) = refusal(&preview, stash) {
        bail!("{why}");
    }
    let job = job(
        c,
        Method::POST,
        &format!("{API}/projects/{project}/features/switch"),
        &json!({ "to": to, "stash": stash, "snapshot": snapshot }),
    )
    .await?;
    if let Some(JobResult::SwitchFeature { outcome }) = job.result {
        for line in outcome_lines(project, &outcome) {
            say(line);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// What the switch will do, from the preview: where it goes, the
/// uncommitted files of each repository and the modules it updates.
fn preview_lines(p: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let to = p["to"]
        .as_str()
        .map_or_else(|| "the base branch".to_owned(), |f| format!("feature {f}"));
    out.push(format!(
        "switching to {to} (branch {}): {} runs on {}",
        p["branch"].as_str().unwrap_or("?"),
        p["instance"].as_str().unwrap_or("?"),
        p["database"].as_str().unwrap_or("?"),
    ));
    for repo in p["repos"].as_array().into_iter().flatten() {
        let total = repo["dirty_total"].as_u64().unwrap_or(0);
        let name = repo["repo"].as_str().unwrap_or("?");
        if total > 0 {
            out.push(format!("{total} uncommitted file(s) in {name}:"));
            let files = repo["dirty"].as_array().map_or(&[][..], Vec::as_slice);
            for f in files.iter().take(MAX_DIRTY_SHOWN) {
                out.push(format!(
                    "  {} {}",
                    f["code"].as_str().unwrap_or("??"),
                    f["path"].as_str().unwrap_or("?")
                ));
            }
            let shown = u64::try_from(files.len().min(MAX_DIRTY_SHOWN)).unwrap_or(u64::MAX);
            if total > shown {
                out.push(format!("  and {} more", total - shown));
            }
        }
        if repo["stash_waiting"].as_bool() == Some(true) {
            out.push(format!(
                "work stashed on {} in {name} comes back",
                p["branch"].as_str().unwrap_or("?")
            ));
        }
    }
    let update: Vec<&str> = p["update"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    out.push(if update.is_empty() {
        "no module changed: nothing to update".to_owned()
    } else {
        format!("modules to update: {}", update.join(", "))
    });
    out
}

/// Why the switch is refused before anything stops: uncommitted work
/// without `--stash`, or uncommitted work where OdHive still keeps a stash
/// of that branch.
fn refusal(p: &Value, stash: bool) -> Option<String> {
    let dirty: Vec<&Value> = p["repos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["dirty_total"].as_u64().unwrap_or(0) > 0)
        .collect();
    let names = |list: &[&Value]| {
        list.iter()
            .map(|r| r["repo"].as_str().unwrap_or("?"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if dirty.is_empty() {
        return None;
    }
    if !stash {
        return Some(format!(
            "not switched: uncommitted changes in {}; commit them first, or pass --stash (OdHive applies the stash again when you come back)",
            names(&dirty)
        ));
    }
    let pending: Vec<&Value> = dirty
        .into_iter()
        .filter(|r| r["stash_pending"].as_bool() == Some(true))
        .collect();
    if pending.is_empty() {
        None
    } else {
        Some(format!(
            "not switched: OdHive still keeps a stash of this branch in {} that it could not apply; apply it (`git stash list`) or commit your changes first",
            names(&pending)
        ))
    }
}

/// What the switch did.
fn outcome_lines(project: &str, o: &SwitchOutcome) -> Vec<String> {
    let mut out = vec![match &o.to {
        Some(f) => format!("{project} is on feature {f} (branch {})", o.branch),
        None => format!("{project} is back on the base branch {}", o.branch),
    }];
    for r in &o.repos {
        if r.stashed.is_some() {
            out.push(format!(
                "  work left on {} in {} stashed; it comes back when you switch to it again",
                r.from, r.repo
            ));
        }
        if r.restored.is_some() {
            out.push(format!(
                "  stashed work on {} in {} restored",
                o.branch, r.repo
            ));
        }
        if let Some(p) = &r.restore_problem {
            out.push(format!(
                "  stashed work in {} not applied (kept by git): {p}",
                r.repo
            ));
        }
    }
    if let Some(s) = &o.snapshot {
        out.push(format!("  snapshot {s}"));
    }
    out.push(if o.updated.is_empty() {
        "  no module updated".to_owned()
    } else {
        format!("  updated: {}", o.updated.join(", "))
    });
    if !o.started.is_empty() {
        out.push(format!("  started: {}", o.started.join(", ")));
    }
    out
}

// ---------------------------------------------------------------- finish

async fn finish(c: &Client, a: &FeatureFinishArgs) -> anyhow::Result<ExitCode> {
    check_project(&a.project)?;
    check_feature(&a.feature)?;
    let mut body = json!({ "drop_database": a.drop_database });
    if a.drop_database {
        let list = feature_list(c, &a.project).await?;
        let database = list["features"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|f| f["name"].as_str() == Some(a.feature.as_str()))
            .and_then(|f| f["database"].as_str())
            .with_context(|| format!("{} has no feature {}", a.project, a.feature))?
            .to_owned();
        if !a.yes {
            let answer = ask(&format!(
                "Finish {} and drop its database {database} with its filestore? Type the database name to confirm: ",
                a.feature
            ))
            .await?;
            if answer.trim() != database {
                bail!("not finished: the name typed is not {database}");
            }
        }
        body["confirm"] = json!(database);
    }
    let job = job(
        c,
        Method::POST,
        &format!("{API}/projects/{}/features/{}/finish", a.project, a.feature),
        &body,
    )
    .await?;
    if let Some(JobResult::FinishFeature { finished }) = job.result {
        let deleted = if finished.deleted_in.is_empty() {
            "no branch left to delete".to_owned()
        } else {
            format!("branch deleted in {}", finished.deleted_in.join(", "))
        };
        say(format!("finished {}: {deleted}", finished.feature));
        say(match finished.database {
            Some(d) => format!("database {} dropped", d.name),
            None => "its database is kept".to_owned(),
        });
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;
    use odhive_core::feature::manage::RepoSwitch;

    fn parse(argv: &[&str]) -> Result<FeatureCommand, clap::Error> {
        let mut full = vec!["odhive", "feature"];
        full.extend_from_slice(argv);
        match crate::cli::Cli::try_parse_from(full)?.command {
            Some(crate::cli::Command::Feature(c)) => Ok(c),
            other => panic!("{other:?}"),
        }
    }

    fn new_args(argv: &[&str]) -> FeatureNewArgs {
        let mut full = vec!["new"];
        full.extend_from_slice(argv);
        match parse(&full).expect("parse") {
            FeatureCommand::New(a) => a,
            other => panic!("{other:?}"),
        }
    }

    fn switch_args(argv: &[&str]) -> Result<FeatureSwitchArgs, clap::Error> {
        let mut full = vec!["switch"];
        full.extend_from_slice(argv);
        match parse(&full)? {
            FeatureCommand::Switch(a) => Ok(a),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_create_request_comes_from_the_flags() {
        let body = new_body(&new_args(&["shop", "invoice-qr", "--base", "19.0"])).expect("body");
        assert_eq!(
            body,
            json!({
                "name": "invoice-qr",
                "base": "19.0",
                "database": { "kind": "copy", "safety": "neutralize" },
                "stop_instances": false,
            })
        );
        let body = new_body(&new_args(&[
            "shop",
            "qr",
            "--branch",
            "dev/qr",
            "--instance",
            "main",
            "--repo",
            "addons",
            "--repo",
            "../extra",
            "--safety",
            "anonymize",
            "--stop-instances",
        ]))
        .expect("body");
        assert_eq!(
            body,
            json!({
                "name": "qr",
                "base": null,
                "branch": "dev/qr",
                "instance": "main",
                "repos": ["addons", "../extra"],
                "database": { "kind": "copy", "safety": "anonymize" },
                "stop_instances": true,
            })
        );
        let body = new_body(&new_args(&["shop", "qr", "--base", "main", "--empty"])).expect("body");
        assert_eq!(body["database"], json!({ "kind": "empty" }));
    }

    #[test]
    fn bad_names_and_flags_are_refused_before_anything_is_sent() {
        let refused = |argv: &[&str]| new_body(&new_args(argv)).expect_err("refused").to_string();
        // Option-like and traversal names (principle 12).
        assert!(refused(&["shop", "--", "--force"]).contains("feature name"));
        assert!(refused(&["shop", "QR"]).contains("feature name"));
        assert!(refused(&["shop", "../qr"]).contains("feature name"));
        assert!(refused(&["shop", "qr", "--base=--orphan"]).contains("base branch"));
        assert!(refused(&["shop", "qr", "--base", "main..x"]).contains("base branch"));
        assert!(refused(&["shop", "qr", "--branch=-D"]).contains("branch"));
        assert!(refused(&["shop", "qr", "--branch", "HEAD"]).contains("branch"));
        assert!(refused(&["shop", "qr", "--instance", "../x"]).contains("instance"));
        assert!(refused(&["shop", "qr", "--repo=--git-dir=/x"]).contains("addons path"));
        assert!(refused(&["../shop", "qr"]).contains("project name"));
        // Flags that do not go together.
        assert!(parse(&["new", "shop", "qr", "--empty", "--safety", "anonymize"]).is_err());
        assert!(parse(&["new", "shop", "qr", "--stash"]).is_err());
        assert!(parse(&["finish", "shop", "qr", "--yes"]).is_err());
        // A switch names one target.
        assert!(switch_args(&["shop"]).is_err());
        assert!(switch_args(&["shop", "qr", "--base"]).is_err());
        assert_eq!(
            target(&switch_args(&["shop", "qr"]).expect("parse")).expect("target"),
            Some("qr".to_owned())
        );
        assert_eq!(
            target(&switch_args(&["shop", "--base"]).expect("parse")).expect("target"),
            None
        );
        let err =
            target(&switch_args(&["shop", "--", "--force"]).expect("parse")).expect_err("refused");
        assert!(err.to_string().contains("feature name"), "{err}");
    }

    fn list() -> Value {
        json!({
            "current": "qr",
            "repos": {
                "repos": [
                    { "root": "/p/addons", "branch": "feature/qr", "dirty_total": 2 },
                    { "root": "/p/extra", "branch": null, "commit": "abc1234", "dirty_total": 0 },
                ],
                "problems": [],
            },
            "features": [
                {
                    "name": "qr", "branch": "feature/qr", "base": "19.0", "instance": "main",
                    "database": "shop_main_qr", "repos": ["addons"], "current": true,
                    "last_used": 1_000_000_000_u64,
                    "repo_states": [{ "repo": "/p/addons", "branch_exists": true, "merged": false, "checked_out": true, "stashed": false }],
                },
                {
                    "name": "done", "branch": "feature/done", "base": "19.0", "instance": "main",
                    "database": "shop_main_done", "repos": ["addons"], "current": false,
                    "repo_states": [{ "repo": "/p/addons", "branch_exists": true, "merged": true, "checked_out": false, "stashed": true }],
                },
                {
                    "name": "gone", "branch": "feature/gone", "base": "19.0", "instance": "main",
                    "database": "shop_main_gone", "repos": ["addons"], "current": false,
                    "repo_states": [{ "repo": "/p/addons", "branch_exists": false, "checked_out": false, "stashed": false }],
                    "problem": "git failed",
                },
            ],
        })
    }

    #[test]
    fn the_list_shows_repositories_features_and_their_state() {
        let lines = list_lines("shop", &list(), 1_000_000_000 + 5 * 60_000);
        assert_eq!(
            lines[..4],
            [
                "/p/addons: on feature/qr, 2 uncommitted file(s)",
                "/p/extra: detached at abc1234",
                "current feature: qr",
                "   FEATURE  BRANCH        BASE  DATABASE        LAST USED  STATE",
            ]
        );
        assert_eq!(
            lines[4],
            "*  qr       feature/qr    19.0  shop_main_qr    5 min ago  not merged"
        );
        assert_eq!(
            lines[5],
            "   done     feature/done  19.0  shop_main_done  never      merged, stashed work"
        );
        assert_eq!(
            lines[6],
            "   gone     feature/gone  19.0  shop_main_gone  never      no branch, git failed"
        );
        let empty =
            json!({ "current": null, "repos": { "repos": [], "problems": [] }, "features": [] });
        assert_eq!(
            list_lines("shop", &empty, 0),
            ["no features; `odhive feature new shop <name>` makes one"]
        );
        assert_eq!(ago(10_000, 9_000), "just now");
        assert_eq!(ago(2 * 3_600_000, 0), "2 h ago");
        assert_eq!(ago(3 * 86_400_000, 0), "3 days ago");
    }

    #[test]
    fn a_new_feature_starts_from_the_current_features_base_or_the_branch_checked_out() {
        assert_eq!(default_base(&list()).as_deref(), Some("19.0"));
        let mut l = list();
        l["current"] = Value::Null;
        assert_eq!(default_base(&l).as_deref(), Some("feature/qr"));
        l["repos"]["repos"][0]["branch"] = Value::Null;
        assert_eq!(default_base(&l), None);
    }

    fn preview(dirty: u64, pending: bool) -> Value {
        let files: Vec<Value> = (0..dirty)
            .map(|i| json!({ "path": format!("shop_x/f{i}.py"), "code": " M" }))
            .collect();
        json!({
            "from": null, "to": "qr", "branch": "feature/qr", "left_database": "shop_main",
            "instance": "main", "database": "shop_main_qr",
            "repos": [{ "repo": "/p/addons", "from": "19.0", "dirty": files, "dirty_total": dirty,
                        "stash_pending": pending, "stash_waiting": true }],
            "modules": ["shop_x"], "update": ["shop_x"],
        })
    }

    #[test]
    fn the_preview_lists_uncommitted_work_and_refuses_it_without_stash() {
        let lines = preview_lines(&preview(23, false));
        assert_eq!(
            lines[0],
            "switching to feature qr (branch feature/qr): main runs on shop_main_qr"
        );
        assert_eq!(lines[1], "23 uncommitted file(s) in /p/addons:");
        assert_eq!(lines[2], "   M shop_x/f0.py");
        assert_eq!(lines[22], "  and 3 more");
        assert_eq!(
            lines[23],
            "work stashed on feature/qr in /p/addons comes back"
        );
        assert_eq!(lines[24], "modules to update: shop_x");

        assert_eq!(refusal(&preview(0, true), false), None);
        let why = refusal(&preview(1, false), false).expect("refused");
        assert!(why.contains("uncommitted changes in /p/addons"), "{why}");
        assert!(why.contains("--stash"), "{why}");
        assert_eq!(refusal(&preview(1, false), true), None);
        let why = refusal(&preview(1, true), true).expect("refused");
        assert!(why.contains("still keeps a stash"), "{why}");

        let mut back = preview(0, false);
        back["to"] = Value::Null;
        back["update"] = json!([]);
        let lines = preview_lines(&back);
        assert!(
            lines[0].starts_with("switching to the base branch"),
            "{lines:?}"
        );
        assert_eq!(
            lines.last().map(String::as_str),
            Some("no module changed: nothing to update")
        );
    }

    #[test]
    fn the_outcome_says_where_the_work_went() {
        let o = SwitchOutcome {
            from: None,
            to: Some("qr".into()),
            branch: "feature/qr".into(),
            repos: vec![RepoSwitch {
                repo: "/p/addons".into(),
                from: "19.0".into(),
                stashed: Some("0123abcd".into()),
                restored: Some("4567ef01".into()),
                restore_problem: None,
            }],
            updated: vec!["shop_x".into()],
            snapshot: Some("shop_main@2026-12-06T10-00-00".into()),
            stopped: vec!["shop#main".into()],
            started: vec!["shop#main".into()],
        };
        assert_eq!(
            outcome_lines("shop", &o),
            [
                "shop is on feature qr (branch feature/qr)",
                "  work left on 19.0 in /p/addons stashed; it comes back when you switch to it again",
                "  stashed work on feature/qr in /p/addons restored",
                "  snapshot shop_main@2026-12-06T10-00-00",
                "  updated: shop_x",
                "  started: shop#main",
            ]
        );
        let back = SwitchOutcome {
            to: None,
            branch: "19.0".into(),
            repos: Vec::new(),
            updated: Vec::new(),
            snapshot: None,
            started: Vec::new(),
            ..o
        };
        assert_eq!(
            outcome_lines("shop", &back),
            [
                "shop is back on the base branch 19.0",
                "  no module updated"
            ]
        );
    }
}
