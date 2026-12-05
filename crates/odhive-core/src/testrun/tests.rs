use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::*;

#[test]
fn specs_round_trip() {
    for spec in [
        "/sale",
        "/sale,/stock",
        ":TestSale.test_confirm",
        "/sale:TestSale.test_confirm",
        "post_install/sale",
        "-/sale:TestSlow",
        "*",
        "-*/web",
        "external,-standard",
        "/sale.test_x",
    ] {
        let parsed = TagSpec::parse(spec).unwrap_or_else(|e| panic!("{spec}: {e}"));
        assert_eq!(parsed.to_string(), spec);
    }
    // A leading '+' and empty filters are dropped.
    assert_eq!(TagSpec::parse("+/sale,,").unwrap().to_string(), "/sale");
}

#[test]
fn spec_parts() {
    let spec = TagSpec::parse("-post_install/sale:TestSale.test_confirm").unwrap();
    assert_eq!(
        spec.filters(),
        [TagFilter {
            exclude: true,
            tag: Some("post_install".into()),
            module: Some("sale".into()),
            class: Some("TestSale".into()),
            method: Some("test_confirm".into()),
        }]
    );
}

#[test]
fn bad_specs_are_refused() {
    for bad in [
        "",
        ",",
        "-",
        "/",
        "/sale:",
        "--db-filter=.*",
        "/sale --addons-path=/etc",
        "/sale\n-d",
        "/sale;rm",
        "/web.test_js[mail]",
        "/../etc",
        "/sale/tests/test_x.py",
        "/sal e",
        "/säle",
        "ta*g",
        "/sale:Test-Sale",
        "\0",
    ] {
        assert!(TagSpec::parse(bad).is_err(), "{bad:?}");
    }
    let long = format!("/{}", "a".repeat(MAX_PART_LEN + 1));
    assert!(TagSpec::parse(&long).is_err());
    assert_eq!(
        TagSpec::parse(&"/a,".repeat(MAX_SPEC_LEN)),
        Err(SpecError::TooLong)
    );
    let many: Vec<_> = (0..=MAX_SPEC_FILTERS)
        .map(|_| TagFilter::module("a"))
        .collect();
    assert_eq!(TagSpec::from_filters(many), Err(SpecError::TooLong));
    assert_eq!(TagSpec::from_filters(Vec::new()), Err(SpecError::Empty));
}

#[test]
fn built_filters() {
    let spec = TagSpec::from_filters(vec![
        TagFilter::method("sale", "TestSale", "test_a"),
        TagFilter::module("stock"),
    ])
    .unwrap();
    assert_eq!(spec.to_string(), "/sale:TestSale.test_a,/stock");
    assert_eq!(TagSpec::parse(&spec.to_string()).unwrap(), spec);
}

fn plan_args(
    database: &str,
    modules: &[String],
    install: Install,
) -> Result<Vec<OsString>, PlanError> {
    let spec = TagSpec::parse("/sale").unwrap();
    odoo_args(&RunPlan {
        database,
        modules,
        install,
        spec: &spec,
        http_port: 18069,
        screenshots: Path::new("/p/test-runs/r1/screenshots"),
    })
}

#[test]
fn run_arguments() {
    let db = run_database("acme", "r1");
    let args = plan_args(&db, &["sale".into(), "stock".into()], Install::Install).unwrap();
    let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
    assert_eq!(
        args,
        [
            "-d",
            db.as_str(),
            "-i",
            "sale,stock",
            "--test-enable",
            "--test-tags=/sale",
            "--stop-after-init",
            "--with-demo",
            "--workers=0",
            "--max-cron-threads=0",
            "--http-port=18069",
            "--http-interface=127.0.0.1",
            "--screenshots=/p/test-runs/r1/screenshots",
            "--log-level=info",
        ]
    );
    let update = plan_args(&db, &["sale".into()], Install::Update).unwrap();
    assert_eq!(update[2], "-u");
}

#[test]
fn run_never_targets_a_developer_database() {
    let modules = ["sale".to_owned()];
    for db in [
        "acme",
        "postgres",
        "odhive_test_",
        "odhive_test_0123456789abcdeZ",
        "odhive_test_0123456789abcdef0",
        &base_database("acme", "19.0", &[]),
    ] {
        assert_eq!(
            plan_args(db, &modules, Install::Install),
            Err(PlanError::NotTestDatabase(db.to_owned())),
            "{db}"
        );
    }
    let db = run_database("acme", "r1");
    for bad in [
        &[][..],
        &["sale,stock".to_owned()],
        &["-d".to_owned()],
        &["Sale".to_owned()],
    ] {
        assert!(matches!(
            plan_args(&db, bad, Install::Install),
            Err(PlanError::Modules(_))
        ));
    }
    let spec = TagSpec::parse("/sale").unwrap();
    let no_port = odoo_args(&RunPlan {
        database: &db,
        modules: &modules,
        install: Install::Install,
        spec: &spec,
        http_port: 0,
        screenshots: Path::new("/x"),
    });
    assert_eq!(no_port, Err(PlanError::Port));
}

#[test]
fn database_names() {
    let base = base_database(
        "acme",
        "19.0",
        &["sale".into(), "base".into(), "sale".into()],
    );
    assert_eq!(
        base,
        base_database("acme", "19.0", &["base".into(), "sale".into()])
    );
    assert_ne!(
        base,
        base_database("acme", "20.0", &["base".into(), "sale".into()])
    );
    assert_ne!(
        base,
        base_database("shop", "19.0", &["base".into(), "sale".into()])
    );
    assert_ne!(base, base_database("acme", "19.0", &["base".into()]));
    // Parts are length-prefixed: moving a character between parts changes the hash.
    assert_ne!(
        base_database("ab", "19.0", &[]),
        base_database("a", "b19.0", &[])
    );
    let run = run_database("acme", "r1");
    assert_ne!(run, run_database("acme", "r2"));
    assert_ne!(run, run_database("shop", "r1"));
    for name in [&base, &run] {
        assert!(names::validate_db_name(name).is_ok());
        assert!(is_test_database(name));
    }
    assert!(is_run_database(&run));
    assert!(!is_run_database(&base));
    for other in ["acme", "acme__snap_20261205000000", "odhive_tbase_x", ""] {
        assert!(!is_test_database(other), "{other}");
    }
}

#[test]
fn chrome_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let path = std::env::join_paths([&a, &b]).unwrap();
    assert_eq!(find_chrome(&path), None);
    // Not executable: not Chrome.
    fs::write(a.join("chromium"), "").unwrap();
    assert_eq!(find_chrome(&path), None);
    let exe = b.join("chromium-browser");
    fs::write(&exe, "").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(find_chrome(&path), Some(exe));
    // google-chrome comes first in Odoo's order.
    let first = b.join("google-chrome");
    fs::write(&first, "").unwrap();
    fs::set_permissions(&first, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(find_chrome(&path), Some(first));
}

#[test]
fn summary_lines() {
    let line = "2026-12-05 10:00:00,123 4242 ERROR acme_test odoo.tests.result: \
                1 failed, 2 error(s) of 17 tests when loading database 'odhive_test_x'";
    assert_eq!(
        parse_summary(line),
        Some(Summary {
            failed: 1,
            errors: 2,
            total: 17
        })
    );
    let ok = "2026-12-05 10:00:00,123 4242 INFO db odoo.tests.stats: \
              0 failed, 0 error(s) of 5 tests when loading database 'db'";
    assert_eq!(
        parse_summary(ok),
        Some(Summary {
            failed: 0,
            errors: 0,
            total: 5
        })
    );
    for other in [
        "",
        "INFO odoo.modules.loading: 42 modules loaded",
        "x failed, 0 error(s) of 5 tests when loading database 'db'",
        "1 failed, 0 error(s) of 5 tests",
        "1 failed, -1 error(s) of 5 tests when loading database 'db'",
        "1 failed, 0 error(s) of 99999999999 tests when loading database 'db'",
    ] {
        assert_eq!(parse_summary(other), None, "{other}");
    }
}
