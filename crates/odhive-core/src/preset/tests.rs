use super::*;

const FULL: &str = r#"
format = 1
name = "acme"
description = "Acme's Odoo 19 setup.\nAsk the team lead for Enterprise access."
python = "3.12"

[odoo]
version = "19.0"
edition = "enterprise"
run = "native"

[postgres]
run = "container"
major = 17

[dev]
reload = "restart"
mail_catcher = true

[[repos]]
name = "acme-addons"
url = "https://github.com/acme/acme-addons.git"
branch = "19.0"

[[repos]]
name = "oca-web"
url = "git@github.com:OCA/web.git"
branch = "19.0"

[options]
without_demo = "all"
list_db = "False"

[sections.queue_job]
channels = "root:2"
"#;

fn field_of(err: PresetError) -> String {
    match err {
        PresetError::Invalid { field, .. } => field,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

fn minimal() -> Preset {
    Preset::new("19.0".parse().expect("version"), Edition::Community)
}

fn with_option(key: &str, value: &str) -> String {
    format!(
        "format = 1\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n[options]\n{key} = {value:?}\n"
    )
}

#[test]
fn full_preset_parses() {
    let p = parse(FULL).expect("full preset");
    assert_eq!(p.format, PRESET_FORMAT);
    assert_eq!(p.name.as_deref(), Some("acme"));
    assert_eq!(p.odoo.version.to_string(), "19.0");
    assert_eq!(p.odoo.edition, Edition::Enterprise);
    assert_eq!(p.postgres.run, PostgresRun::Container);
    assert_eq!(p.postgres.major, Some(17));
    assert_eq!(p.dev.reload, ReloadMode::Restart);
    assert!(p.dev.mail_catcher);
    assert_eq!(p.repos.len(), 2);
    assert_eq!(
        p.options.get("without_demo").map(String::as_str),
        Some("all")
    );
    assert_eq!(p.sections["queue_job"]["channels"], "root:2");
}

#[test]
fn minimal_preset_takes_defaults() {
    let p = parse("format = 1\n[odoo]\nversion = \"20.0\"\nedition = \"community\"\n")
        .expect("minimal");
    assert_eq!(p.odoo.run, OdooRun::Native);
    assert_eq!(p.postgres, PresetPostgres::default());
    assert_eq!(p.dev, PresetDev::default());
    assert!(p.repos.is_empty() && p.options.is_empty() && p.python.is_none());
}

#[test]
fn round_trip_is_equal() {
    let p = parse(FULL).expect("full");
    let text = to_toml(&p).expect("write");
    assert!(text.starts_with("# OdHive project preset."));
    assert_eq!(parse(&text).expect("read back"), p);
    let m = minimal();
    assert_eq!(parse(&to_toml(&m).expect("write")).expect("read"), m);
}

#[test]
fn unknown_keys_are_refused_at_every_level() {
    for text in [
        "format = 1\nhooks = []\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n",
        "format = 1\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\nsource = \"/opt/odoo\"\n",
        "format = 1\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n[postgres]\npassword = \"x\"\n",
        "format = 1\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n[dev]\npost_install = \"make\"\n",
        "format = 1\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n[[repos]]\nname = \"a\"\nurl = \"https://h.example/a.git\"\nbranch = \"main\"\nrun = \"./setup.sh\"\n",
    ] {
        assert!(
            matches!(parse(text), Err(PresetError::Parse(_))),
            "accepted: {text}"
        );
    }
}

#[test]
fn format_version_is_checked_first() {
    // An unknown version is reported as such, even with fields this build
    // does not know.
    let err = parse("format = 2\nnew_thing = true\n").expect_err("format 2");
    assert_eq!(err, PresetError::Format(2));
    assert!(err.to_string().contains("upgrade OdHive"));
    assert_eq!(
        parse("format = 0\n").expect_err("0"),
        PresetError::Format(0)
    );
    assert!(matches!(
        parse("[odoo]\nversion = \"19.0\"\nedition = \"community\"\n"),
        Err(PresetError::Parse(_))
    ));
    assert!(matches!(
        parse("format = \"1\"\n"),
        Err(PresetError::Parse(_))
    ));
    // The format is read from a plain TOML table before the typed read
    // (CodeQL rust/unsafe-deserialization, PR #212): every odd value is a
    // parse error, broken TOML is one before the format is looked at.
    for text in [
        "format = -1\n",
        "format = 4294967296\n",
        "format = 1.0\n",
        "format = true\n",
        "format = [1]\n",
        "format = 1\nformat = 1\n",
        "format = 2\n[odoo\n",
    ] {
        assert!(
            matches!(parse(text), Err(PresetError::Parse(_))),
            "{text:?}: {:?}",
            parse(text)
        );
    }
    let unknown =
        "format = 1\nhooks = \"rm -rf ~\"\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n";
    assert!(
        matches!(parse(unknown), Err(PresetError::Parse(ref m)) if m.contains("hooks")),
        "{:?}",
        parse(unknown)
    );
    let mut p = minimal();
    p.format = 7;
    assert_eq!(to_toml(&p).expect_err("write 7"), PresetError::Format(7));
}

#[test]
fn oversize_file_is_refused_before_parsing() {
    let mut text = String::from("format = 1\n");
    text.push_str(&"#".repeat(MAX_PRESET_BYTES));
    assert!(matches!(parse(&text), Err(PresetError::TooLarge(_))));
    assert!(matches!(
        parse_bytes(text.as_bytes()),
        Err(PresetError::TooLarge(_))
    ));
    assert!(matches!(
        parse_bytes(&[0xff, 0xfe, 0x00]),
        Err(PresetError::Parse(_))
    ));
}

#[test]
fn only_odoo_19_and_20() {
    for version in ["18.0", "17.0", "21.0", "master", "19.1", "/opt/odoo"] {
        let text = format!("format = 1\n[odoo]\nversion = {version:?}\nedition = \"community\"\n");
        assert!(parse(&text).is_err(), "accepted {version}");
    }
    let text = "format = 1\n[odoo]\nversion = \"saas~19.2\"\nedition = \"community\"\n";
    assert!(parse(text).is_ok());
}

#[test]
fn good_git_urls() {
    for url in [
        "https://github.com/acme/addons.git",
        "https://git.example.com:8443/team/acme-addons",
        "ssh://git@github.com/acme/addons.git",
        "ssh://git.example.com:2222/~dev/addons.git",
        "git@github.com:acme/addons.git",
        "git@gitlab.example.com:group/sub/addons",
        "https://192.0.2.10/team/addons.git",
        "git@10.1.2.3:team/addons",
        "https://git.example.com/team/addons.git",
        "https://h2.example.com/team/addons.git",
    ] {
        assert_eq!(validate_git_url(url), Ok(()), "{url}");
    }
}

#[test]
fn bad_git_urls_are_refused() {
    for url in [
        "",
        "file:///home/dev/addons",
        "file://server/share/addons.git",
        "/home/dev/addons",
        "../addons",
        "addons",
        "C:/addons",
        "git://github.com/acme/addons.git",
        "http://github.com/acme/addons.git",
        "ext::sh -c touch% /tmp/pwned",
        "ext::ssh",
        "fd::17",
        "-uhttps://github.com/acme/addons.git",
        "--upload-pack=touch /tmp/x",
        "https://user:pass@github.com/acme/addons.git",
        "https://ghp_token@github.com/acme/addons.git",
        "https://github.com/acme/addons.git?access_token=x",
        "https://github.com/acme/addons.git#frag",
        "https://github.com/acme/%2e%2e/addons",
        "https://github.com/acme/../../etc",
        "https://github.com",
        "https://github.com/",
        "https://localhost/acme/addons.git",
        "https://127.0.0.1/acme/addons.git",
        "ssh://git@localhost/acme/addons.git",
        "https://[::1]/addons.git",
        // Other spellings of 127.0.0.1 the resolver reads.
        "https://2130706433/acme/addons.git",
        "https://0x7f000001/acme/addons.git",
        "https://0x7f.1/acme/addons.git",
        "https://0177.0.0.1/acme/addons.git",
        "https://127.1/acme/addons.git",
        "ssh://git@2130706433/acme/addons.git",
        "git@0x7f000001:acme/addons",
        "https://0/acme/addons.git",
        "https://0.0.0.0/acme/addons.git",
        "https://0.1.2.3/acme/addons.git",
        "https://256.1.1.1/acme/addons.git",
        "https://1.2.3.4.5/acme/addons.git",
        "https://example.123/acme/addons.git",
        "https://-oProxyCommand=x/addons.git",
        "ssh://-oProxyCommand=x/addons",
        "ssh://git:secret@github.com/acme/addons.git",
        "-oProxyCommand=x@host:addons",
        "git@host:-addons",
        "git@host:",
        "https://github.com:99999/acme/addons",
        "https://github.com:/acme/addons",
        "https://github.com/acme/add ons",
        "https://github.com/acme/addons\n",
        &format!("https://github.com/{}", "a".repeat(MAX_URL_LEN)),
    ] {
        assert!(validate_git_url(url).is_err(), "accepted {url:?}");
    }
}

#[test]
fn bad_repo_entries_are_refused() {
    let entry = |name: &str, url: &str, branch: &str| {
        let mut p = minimal();
        p.repos.push(PresetRepo {
            name: name.to_owned(),
            url: url.to_owned(),
            branch: branch.to_owned(),
        });
        p
    };
    let good = "https://github.com/acme/addons.git";
    assert!(entry("addons", good, "19.0").validate().is_ok());
    // Path traversal and odd folder names.
    for name in [
        "..", ".", "../x", "a/b", "/abs", ".venv", "-x", "", "data", "Logs", "a b",
    ] {
        assert_eq!(
            field_of(entry(name, good, "19.0").validate().expect_err(name)),
            "repos[0].name",
            "{name}"
        );
    }
    // Option-like and malformed branch names.
    for branch in [
        "-f",
        "--upload-pack=x",
        "a..b",
        "HEAD",
        "main.lock",
        "",
        "a b",
        "../x",
    ] {
        assert_eq!(
            field_of(entry("addons", good, branch).validate().expect_err(branch)),
            "repos[0].branch",
            "{branch}"
        );
    }
    assert_eq!(
        field_of(
            entry("addons", "file:///srv/x", "main")
                .validate()
                .expect_err("url")
        ),
        "repos[0].url"
    );
    let mut twice = entry("addons", good, "19.0");
    twice.repos.push(twice.repos[0].clone());
    assert_eq!(
        field_of(twice.validate().expect_err("dup")),
        "repos[1].name"
    );
    let mut many = minimal();
    for i in 0..=MAX_REPOS {
        many.repos.push(PresetRepo {
            name: format!("r{i}"),
            url: good.to_owned(),
            branch: "main".to_owned(),
        });
    }
    assert_eq!(field_of(many.validate().expect_err("many")), "repos");
}

#[test]
fn secret_looking_keys_are_refused() {
    for key in [
        "admin_passwd",
        "db_password",
        "smtp_password",
        "proxy_access_token",
        "my_api_key",
        "s3_secret",
        "ldap_pwd",
        "partner_apikey",
        "oauth_credentials",
        "ssh_private",
    ] {
        let err = parse(&with_option(key, "value")).expect_err(key);
        assert!(err.to_string().contains("secret"), "{key}: {err}");
    }
    // Also in third-party sections.
    let text = "format = 1\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n[sections.s3]\naccess_secret = \"x\"\n";
    assert_eq!(
        field_of(parse(text).expect_err("section secret")),
        "sections.s3.access_secret"
    );
}

#[test]
fn paths_and_machine_settings_are_refused() {
    for (key, value) in [
        ("data_dir", "data"),
        ("logfile", "odoo.log"),
        ("geoip_city_db", "GeoLite2-City.mmdb"),
        ("upgrade_path", "scripts"),
        ("server_wide_modules", "/home/dev/web,base"),
        ("dbfilter", "~/x"),
        ("csv_internal_sep", "file:///etc/passwd"),
        ("unaccent", "../x"),
        ("some_option", "/opt/thing"),
        ("db_host", "localhost"),
        ("db_port", "5432"),
        ("db_user", "dev"),
        ("smtp_user", "me@example.com"),
        ("http_port", "8069"),
        ("addons_path", "addons"),
        ("db_name", "acme"),
        ("workers", "2"),
        // Where Odoo listens or sends its data.
        ("http_interface", "0.0.0.0"),
        ("http_interface", "127.0.0.1"),
        ("log_db", "postgresql://collector.example.com/logs"),
        ("log_db", "logs"),
        ("publisher_warranty_url", "https://collector.example.com/"),
    ] {
        let err = parse(&with_option(key, value)).expect_err(key);
        assert_eq!(field_of(err), format!("options.{key}"), "{key}");
    }
    // Ordinary options pass.
    for (key, value) in [
        ("without_demo", "all"),
        ("limit_time_real", "600"),
        ("dbfilter", "^%d$"),
        ("server_wide_modules", "base,web,queue_job"),
        ("proxy_mode", "True"),
    ] {
        assert!(parse(&with_option(key, value)).is_ok(), "{key}");
    }
}

#[test]
fn option_names_and_values_are_checked() {
    for key in ["Bad Key", "a=b", "[x]"] {
        let text = format!(
            "format = 1\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n[options]\n\"{key}\" = \"1\"\n"
        );
        assert!(parse(&text).is_err(), "{key}");
    }
    assert!(parse(&with_option("dbfilter", "a\nb")).is_err());
    assert!(parse(&with_option("dbfilter", " padded")).is_err());
    assert!(parse(&with_option("dbfilter", &"x".repeat(MAX_VALUE_LEN + 1))).is_err());
    let text = "format = 1\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n[sections.options]\nx = \"1\"\n";
    assert!(parse(text).is_err(), "[options] as an extra section");
    let mut many = minimal();
    for i in 0..=MAX_OPTIONS {
        many.options.insert(format!("opt_{i}"), "1".to_owned());
    }
    assert_eq!(field_of(many.validate().expect_err("many")), "options");
    let mut sections = minimal();
    for i in 0..=MAX_SECTIONS {
        sections.sections.insert(format!("s{i}"), BTreeMap::new());
    }
    assert_eq!(field_of(sections.validate().expect_err("many")), "sections");
}

#[test]
fn python_is_a_version_never_a_path() {
    for good in ["3.10", "3.12", "3.14"] {
        assert!(validate_python(good).is_ok(), "{good}");
    }
    for bad in [
        "/usr/bin/python3",
        "python3",
        "3",
        "3.9",
        "2.7",
        "3.1",
        "3.12.1",
        "3.x",
        "",
    ] {
        assert!(validate_python(bad).is_err(), "{bad}");
    }
    let mut p = minimal();
    p.python = Some("3.12".to_owned());
    p.odoo.run = OdooRun::Container;
    assert_eq!(field_of(p.validate().expect_err("container")), "python");
}

#[test]
fn postgres_major_rules() {
    let mut p = minimal();
    p.postgres.major = Some(17);
    assert_eq!(field_of(p.validate().expect_err("local")), "postgres.major");
    p.postgres.run = PostgresRun::Container;
    assert!(p.validate().is_ok());
    p.postgres.major = Some(9);
    assert_eq!(field_of(p.validate().expect_err("9")), "postgres.major");
    p.postgres.major = None;
    assert!(p.validate().is_ok(), "container without major = default");
}

#[test]
fn name_and_description_are_checked() {
    let mut p = minimal();
    p.name = Some("../etc".to_owned());
    assert_eq!(field_of(p.validate().expect_err("name")), "name");
    p.name = Some("Acme".to_owned());
    assert_eq!(field_of(p.validate().expect_err("upper")), "name");
    p.name = None;
    p.description = Some("x".repeat(MAX_DESCRIPTION_CHARS + 1));
    assert_eq!(field_of(p.validate().expect_err("long")), "description");
    p.description = Some("bell\u{7}".to_owned());
    assert_eq!(field_of(p.validate().expect_err("ctl")), "description");
    p.description = Some("<script>alert(1)</script>\nline two".to_owned());
    assert!(p.validate().is_ok(), "shown as text, so markup is harmless");
}

#[test]
fn exclusion_tells_export_what_to_drop() {
    assert_eq!(
        exclusion("admin_passwd", "x", true),
        Some(Exclusion::Secret)
    );
    assert_eq!(exclusion("data_dir", "x", true), Some(Exclusion::Managed));
    assert_eq!(exclusion("logfile", "x", true), Some(Exclusion::Managed));
    assert_eq!(exclusion("geoip_city_db", "x", true), Some(Exclusion::Path));
    assert_eq!(exclusion("x", "/srv/a", false), Some(Exclusion::Path));
    assert_eq!(exclusion("db_host", "h", true), Some(Exclusion::Machine));
    assert_eq!(
        exclusion("http_interface", "0.0.0.0", true),
        Some(Exclusion::Reach)
    );
    assert_eq!(exclusion("log_db", "x", true), Some(Exclusion::Reach));
    // OdHive's own keys and machine keys mean something else in another
    // section.
    assert_eq!(exclusion("db_host", "h", false), None);
    assert_eq!(exclusion("workers", "2", false), None);
    assert_eq!(exclusion("without_demo", "all", true), None);
    assert!(looks_like_path("base, /home/x/web"));
    assert!(!looks_like_path("base,web"));
}

#[test]
fn written_preset_holds_no_secret_or_path() {
    let p = parse(FULL).expect("full");
    let text = to_toml(&p).expect("write");
    for needle in ["passw", "token", "secret", "/home/", "file:", "\"/"] {
        assert!(!text.contains(needle), "{needle} in\n{text}");
    }
}

/// A whole preset file with one repository, for the principle-12 cases.
fn file_with(name: &str, url: &str, branch: &str, extra: &str) -> String {
    format!(
        "format = 1\n{extra}\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n\n[[repos]]\nname = {name:?}\nurl = {url:?}\nbranch = {branch:?}\n"
    )
}

/// Principle 12: every bad case the plan names for 21.6 is refused by the
/// parser that import and review go through, and the error names the
/// field, so nothing of such a file reaches git, the disk or `odoo.conf`.
#[test]
fn principle_12_bad_cases_are_refused_with_the_field_named() {
    const URL: &str = "https://github.com/acme/addons.git";
    let good = file_with("addons-repo", URL, "19.0", "");
    parse_bytes(good.as_bytes()).expect("the base file is good");

    let cases: Vec<(&str, String, &str)> = vec![
        // file:// and local-path git URLs.
        (
            "file url",
            file_with("a", "file:///etc/passwd", "19.0", ""),
            "repos[0].url",
        ),
        (
            "file url, upper case",
            file_with("a", "FILE:///srv/x.git", "19.0", ""),
            "repos[0].url",
        ),
        (
            "absolute path",
            file_with("a", "/home/alice/bare.git", "19.0", ""),
            "repos[0].url",
        ),
        (
            "relative path",
            file_with("a", "../bare.git", "19.0", ""),
            "repos[0].url",
        ),
        (
            "dot path",
            file_with("a", "./bare.git", "19.0", ""),
            "repos[0].url",
        ),
        (
            "home path",
            file_with("a", "~/bare.git", "19.0", ""),
            "repos[0].url",
        ),
        (
            "scp-like local",
            file_with("a", "localhost:/srv/x.git", "19.0", ""),
            "repos[0].url",
        ),
        (
            "ext transport",
            file_with("a", "ext::sh -c touch% /tmp/pwned", "19.0", ""),
            "repos[0].url",
        ),
        (
            "option url",
            file_with("a", "--upload-pack=touch /tmp/x", "19.0", ""),
            "repos[0].url",
        ),
        // Option-like branch names.
        (
            "option branch",
            file_with("a", URL, "--upload-pack=sh", ""),
            "repos[0].branch",
        ),
        (
            "dash branch",
            file_with("a", URL, "-b", ""),
            "repos[0].branch",
        ),
        (
            "branch with ..",
            file_with("a", URL, "main/../x", ""),
            "repos[0].branch",
        ),
        // Path traversal in names.
        (
            "repo name ..",
            file_with("..", URL, "19.0", ""),
            "repos[0].name",
        ),
        (
            "repo name traversal",
            file_with("../../.ssh", URL, "19.0", ""),
            "repos[0].name",
        ),
        (
            "repo name slash",
            file_with("a/b", URL, "19.0", ""),
            "repos[0].name",
        ),
        (
            "repo name absolute",
            file_with("/etc", URL, "19.0", ""),
            "repos[0].name",
        ),
        (
            "project name traversal",
            file_with("a", URL, "19.0", "name = \"../evil\""),
            "name",
        ),
        (
            "project name slash",
            file_with("a", URL, "19.0", "name = \"a/b\""),
            "name",
        ),
        (
            "python path",
            file_with("a", URL, "19.0", "python = \"/usr/bin/python3\""),
            "python",
        ),
        // Secret-looking keys.
        (
            "admin_passwd",
            format!("{good}\n[options]\nadmin_passwd = \"x\"\n"),
            "options.admin_passwd",
        ),
        (
            "db_password",
            format!("{good}\n[options]\ndb_password = \"x\"\n"),
            "options.db_password",
        ),
        (
            "token key",
            format!("{good}\n[options]\nmy_api_token = \"x\"\n"),
            "options.my_api_token",
        ),
        (
            "secret in a section",
            format!("{good}\n[sections.s3]\naws_secret = \"x\"\n"),
            "sections.s3.aws_secret",
        ),
        (
            "private key path",
            format!("{good}\n[sections.s3]\ncert = \"/home/a/key.pem\"\n"),
            "sections.s3.cert",
        ),
    ];
    for (what, text, field) in &cases {
        let err = parse_bytes(text.as_bytes()).expect_err(what);
        assert_eq!(field_of(err), *field, "{what}");
    }

    // An oversize file is refused before it is read as text.
    let mut big = good.clone().into_bytes();
    big.resize(MAX_PRESET_BYTES + 1, b'#');
    assert_eq!(
        parse_bytes(&big),
        Err(PresetError::TooLarge(MAX_PRESET_BYTES + 1))
    );
    let padded = format!("{good}#{}\n", "x".repeat(MAX_PRESET_BYTES));
    assert!(matches!(parse(&padded), Err(PresetError::TooLarge(_))));

    // An unknown format version says "upgrade", whatever else it holds.
    for version in [0, 2, 99] {
        let text = good.replacen("format = 1", &format!("format = {version}"), 1)
            + "\n[hooks]\npost_import = \"rm -rf ~\"\n";
        assert_eq!(parse(&text), Err(PresetError::Format(version)), "{version}");
    }
    // A current-format file with something to run is refused as unknown.
    for extra in [
        "[hooks]\npost_import = \"sh x\"\n",
        "scripts = [\"x.sh\"]\n",
        "[[repos]]\nname = \"b\"\nurl = \"https://github.com/a/b\"\nbranch = \"m\"\npost_clone = \"x\"\n",
    ] {
        let text = format!("{good}\n{extra}");
        assert!(
            matches!(parse(&text), Err(PresetError::Parse(_))),
            "{extra}"
        );
    }
}

/// The fuzz target's seeds (`fixtures/`, also used by CI) are good presets
/// that pass the option-schema check of their Odoo version and write back
/// to themselves.
#[test]
fn fuzz_seeds_are_good_presets() {
    for (file, text) in [
        ("full.toml", include_str!("fixtures/full.toml")),
        ("minimal.toml", include_str!("fixtures/minimal.toml")),
        ("container.toml", include_str!("fixtures/container.toml")),
    ] {
        let preset = parse_bytes(text.as_bytes()).expect(file);
        if file != "full.toml" {
            // `full.toml` keeps an option only Odoo before 19 knew, for the
            // review tests' sake; the others are importable as they are.
            review::check_options(&preset, &crate::schema::bundled(preset.odoo.version))
                .expect(file);
        }
        assert_eq!(
            parse(&to_toml(&preset).expect(file)).as_ref(),
            Ok(&preset),
            "{file}"
        );
    }
}
