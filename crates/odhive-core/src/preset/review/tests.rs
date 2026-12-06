use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use super::*;
use crate::config::{ProjectEntry, SourceEntry};
use crate::preset::{PRESET_FORMAT, parse};
use crate::version::OdooVersion;

const FULL: &str = r#"
format = 1
name = "acme"
description = "Acme shop\nOdoo 19 with OCA web"
python = "3.12"

[odoo]
version = "19.0"
edition = "enterprise"

[postgres]
run = "container"
major = 16

[dev]
reload = "restart"
mail_catcher = true

[[repos]]
name = "acme-addons"
url = "https://github.com/acme/acme-addons.git"
branch = "19.0"

[[repos]]
name = "web"
url = "git@github.com:OCA/web.git"
branch = "19.0"

[options]
limit_time_cpu = "120"
list_db = "False"
log_level = "debug"

[sections.queue_job]
channels = "root:2"
"#;

fn v19() -> OdooVersion {
    OdooVersion::new(19, 0, false).expect("version")
}

fn source(id: &str, edition: Edition, version: OdooVersion) -> SourceEntry {
    SourceEntry {
        id: id.to_owned(),
        edition,
        odoo_version: version,
        path: PathBuf::from(format!("/srv/odoo/{id}")),
    }
}

/// A machine with every source and containers on.
fn machine(root: &Path) -> GlobalConfig {
    let mut cfg = GlobalConfig::new(root.to_path_buf());
    cfg.sources = vec![
        source("odoo-19.0", Edition::Community, v19()),
        source("aaa-19.0", Edition::Community, v19()),
        source("enterprise-19.0", Edition::Enterprise, v19()),
        source(
            "odoo-20.0",
            Edition::Community,
            OdooVersion::new(20, 0, false).expect("version"),
        ),
    ];
    cfg.containers.enabled = true;
    cfg
}

fn preset_with_options(options: &[(&str, &str)]) -> Preset {
    let mut p = Preset::new(v19(), Edition::Community);
    p.options = options
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect::<BTreeMap<_, _>>();
    p
}

#[test]
fn a_full_preset_lists_every_step_in_order_and_is_ready() {
    let tmp = tempfile::tempdir().expect("tmp");
    let projects = tmp.path().join("projects");
    fs::create_dir(&projects).expect("mkdir");
    let preset = parse(FULL).expect("parse");
    let r = review(&preset, None, &machine(tmp.path()), &projects).expect("review");

    assert!(r.ready(), "{:?}", r.blockers);
    assert_eq!(r.name.as_deref(), Some("acme"));
    assert_eq!(r.odoo_version, "19.0");
    assert_eq!(r.edition, Edition::Enterprise);
    assert_eq!(
        r.description.as_deref(),
        Some("Acme shop\nOdoo 19 with OCA web")
    );
    let folder = projects.join("acme");
    assert_eq!(
        r.steps,
        [
            ImportStep::CreateProject {
                name: "acme".into(),
                folder: folder.display().to_string(),
                // The first by id when several are registered.
                community: "aaa-19.0".into(),
                enterprise: Some("enterprise-19.0".into()),
            },
            ImportStep::CloneRepo {
                name: "acme-addons".into(),
                url: "https://github.com/acme/acme-addons.git".into(),
                branch: "19.0".into(),
                folder: folder.join("repos/acme-addons").display().to_string(),
            },
            ImportStep::CloneRepo {
                name: "web".into(),
                url: "git@github.com:OCA/web.git".into(),
                branch: "19.0".into(),
                folder: folder.join("repos/web").display().to_string(),
            },
            ImportStep::PostgresContainer { major: 16 },
            ImportStep::PythonEnv {
                python: Some("3.12".into())
            },
            ImportStep::InstallPackages,
            ImportStep::WriteOptions {
                options: 3,
                section_entries: 1,
                sections: vec!["queue_job".into()],
            },
            ImportStep::DevSettings {
                reload: ReloadMode::Restart,
                mail_catcher: true,
            },
        ]
    );
    // Review wrote nothing.
    assert_eq!(fs::read_dir(&projects).expect("read").count(), 0);
}

#[test]
fn a_container_preset_builds_the_odoo_image_and_installs_nothing_here() {
    let tmp = tempfile::tempdir().expect("tmp");
    let mut preset = Preset::new(
        OdooVersion::new(20, 0, false).expect("version"),
        Edition::Community,
    );
    preset.odoo.run = OdooRun::Container;
    preset.postgres.run = PostgresRun::Container;
    let r = review(&preset, Some("shop"), &machine(tmp.path()), tmp.path()).expect("review");
    assert!(r.ready(), "{:?}", r.blockers);
    assert!(r.steps.contains(&ImportStep::PostgresContainer {
        major: PG_DEFAULT_MAJOR
    }));
    assert!(r.steps.contains(&ImportStep::OdooContainer {
        python: "3.13".into()
    }));
    assert!(!r.steps.contains(&ImportStep::InstallPackages));
    assert!(!r.steps.iter().any(|s| matches!(
        s,
        ImportStep::PythonEnv { .. } | ImportStep::WriteOptions { .. }
    )));
}

#[test]
fn what_this_machine_lacks_is_a_blocker_not_an_error() {
    let tmp = tempfile::tempdir().expect("tmp");
    let preset = parse(FULL).expect("parse");

    // No source, no Enterprise, containers off.
    let bare = GlobalConfig::new(tmp.path().to_path_buf());
    let r = review(&preset, None, &bare, tmp.path()).expect("review");
    assert!(!r.ready());
    let all = r.blockers.join("\n");
    for part in ["Community source", "Enterprise source", "containers on"] {
        assert!(all.contains(part), "{part} missing in {all}");
    }

    // A registered project of that name, and a folder of another.
    let mut cfg = machine(tmp.path());
    cfg.projects.push(ProjectEntry {
        name: "acme".into(),
        path: tmp.path().join("elsewhere"),
    });
    let r = review(&preset, None, &cfg, tmp.path()).expect("review");
    assert_eq!(r.blockers.len(), 1, "{:?}", r.blockers);
    assert!(r.blockers[0].contains("project named \"acme\""));
    fs::create_dir(tmp.path().join("other")).expect("mkdir");
    let r = review(&preset, Some("other"), &cfg, tmp.path()).expect("review");
    assert_eq!(r.blockers.len(), 1, "{:?}", r.blockers);
    assert!(r.blockers[0].contains("folder"));

    // No name anywhere.
    let mut unnamed = preset.clone();
    unnamed.name = None;
    let r = review(&unnamed, None, &cfg, tmp.path()).expect("review");
    assert!(!r.ready());
    assert!(r.blockers.iter().any(|b| b.contains("project name")));
    assert!(
        !r.steps
            .iter()
            .any(|s| matches!(s, ImportStep::CreateProject { .. }))
    );
    // Repositories are still listed, relative to the project.
    assert!(r.steps.iter().any(|s| matches!(
        s,
        ImportStep::CloneRepo { folder, .. } if folder == "repos/web"
    )));
}

#[test]
fn a_bad_name_or_a_refused_preset_is_an_error() {
    let tmp = tempfile::tempdir().expect("tmp");
    let cfg = machine(tmp.path());
    let preset = parse(FULL).expect("parse");
    for bad in ["../escape", "-rf", "Upper", "", "a/b"] {
        assert!(
            matches!(
                review(&preset, Some(bad), &cfg, tmp.path()),
                Err(PresetError::Invalid { ref field, .. }) if field == "name"
            ),
            "{bad:?} accepted"
        );
    }
    // A preset changed in memory after parse is checked again.
    let mut changed = preset;
    changed.repos[0].url = "file:///etc".into();
    assert!(review(&changed, None, &cfg, tmp.path()).is_err());
    changed.format = PRESET_FORMAT + 1;
    assert_eq!(
        review(&changed, None, &cfg, tmp.path()),
        Err(PresetError::Format(PRESET_FORMAT + 1))
    );
}

#[test]
fn options_are_checked_against_the_schema_of_the_odoo_version() {
    let schema = schema::bundled(v19());
    let ok = preset_with_options(&[
        ("limit_time_cpu", "120"),
        ("list_db", "False"),
        ("log_level", "debug"),
        ("proxy_mode", "True"),
        ("limit_time_real", "None"),
    ]);
    assert_eq!(check_options(&ok, &schema), Ok(()));

    for (key, value, reason) in [
        // Odoo 19 has `with_demo`, not `without_demo`.
        ("without_demo", "all", "not an option of Odoo 19.0"),
        ("my_module_setting", "1", "[sections.<name>]"),
        ("test_enable", "True", "does not read it from odoo.conf"),
        ("admin_passwd", "x", "secret"),
        // Path options outside `PATH_KEYS`, with values parse lets through.
        ("bin_path", "bin", "path"),
        ("log_config", "x.ini", "path"),
        ("limit_time_cpu", "lots", "integer"),
        ("list_db", "maybe", "true/false"),
        ("log_level", "loud", "expected one of"),
    ] {
        let p = preset_with_options(&[(key, value)]);
        match check_options(&p, &schema) {
            Err(PresetError::Invalid { field, reason: got }) => {
                assert_eq!(field, format!("options.{key}"));
                assert!(got.contains(reason), "{key}: {got}");
                assert!(
                    !got.contains(value) || value.len() < 3,
                    "{key}: value in {got}"
                );
            }
            other => panic!("{key} = {value}: {other:?}"),
        }
    }
    // Review checks them too.
    let tmp = tempfile::tempdir().expect("tmp");
    let p = preset_with_options(&[("without_demo", "all")]);
    assert!(matches!(
        review(&p, Some("shop"), &machine(tmp.path()), tmp.path()),
        Err(PresetError::Invalid { field, .. }) if field == "options.without_demo"
    ));
}

#[test]
fn third_party_sections_keep_the_form_checks_only() {
    let tmp = tempfile::tempdir().expect("tmp");
    let mut p = Preset::new(v19(), Edition::Community);
    p.sections.insert(
        "queue_job".into(),
        BTreeMap::from([("channels".into(), "root:2".into())]),
    );
    let r = review(&p, Some("shop"), &machine(tmp.path()), tmp.path()).expect("review");
    assert!(r.ready());
    // Secrets in a section are still refused (parse's checks).
    p.sections
        .get_mut("queue_job")
        .expect("section")
        .insert("jobrunner_password".into(), "x".into());
    assert!(review(&p, Some("shop"), &machine(tmp.path()), tmp.path()).is_err());
}

#[test]
fn the_fingerprint_follows_content_and_name_not_formatting() {
    let tmp = tempfile::tempdir().expect("tmp");
    let cfg = machine(tmp.path());
    let a = parse(FULL).expect("parse");
    // Same preset, written differently: comments, other order, spacing.
    let reformatted = format!(
        "# from a teammate\n{}",
        FULL.replace("list_db = \"False\"\n", "")
    )
    .replace("[options]\n", "[options]\nlist_db   =   \"False\"\n");
    let b = parse(&reformatted).expect("parse");
    assert_eq!(a, b);
    let fa = review(&a, None, &cfg, tmp.path())
        .expect("review")
        .fingerprint;
    let fb = review(&b, None, &cfg, tmp.path())
        .expect("review")
        .fingerprint;
    assert_eq!(fa, fb);
    assert_eq!(fa.len(), 64);

    let other_name = review(&a, Some("acme2"), &cfg, tmp.path())
        .expect("review")
        .fingerprint;
    assert_ne!(fa, other_name);
    let mut changed = a.clone();
    changed.repos[1].branch = "19.0-fix".into();
    let fc = review(&changed, None, &cfg, tmp.path())
        .expect("review")
        .fingerprint;
    assert_ne!(fa, fc);
}

#[test]
fn an_exported_preset_passes_the_import_review() {
    use crate::preset::export::{ExportFacts, build};
    use crate::project::ProjectConfig;

    let mut config = ProjectConfig::new("acme", "odoo-19.0");
    for (key, value) in [
        ("limit_time_cpu", "120"),
        ("without_demo", "all"),
        ("bin_path", "bin"),
        ("my_module_setting", "1"),
    ] {
        config
            .odoo_options
            .0
            .insert(key.to_owned(), value.to_owned());
    }
    let facts = ExportFacts {
        version: v19(),
        edition: Edition::Community,
        python: Some("3.12.3".into()),
        postgres_major: None,
        repos: Vec::new(),
    };
    let exported = build(&config, &facts).expect("build");
    let text = to_toml(&exported.preset).expect("toml");
    let back = parse(&text).expect("parse");
    assert_eq!(back, exported.preset);
    let keys: Vec<&str> = back.options.keys().map(String::as_str).collect();
    assert_eq!(keys, ["limit_time_cpu"]);
    for item in [
        "option without_demo",
        "option bin_path",
        "option my_module_setting",
    ] {
        assert!(
            exported.left_out.iter().any(|l| l.item == item),
            "{item} not listed"
        );
    }
    let tmp = tempfile::tempdir().expect("tmp");
    let r = review(&back, None, &machine(tmp.path()), tmp.path()).expect("review");
    assert!(r.ready(), "{:?}", r.blockers);
}
