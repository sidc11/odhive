use std::time::{Duration, Instant};

use super::*;

fn module(root: &Path, name: &str, manifest: &str) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(dir.join(MANIFEST_FILE), manifest).expect("write");
    dir
}

fn folder(path: &Path, source: ModuleSource) -> AddonsFolder {
    AddonsFolder {
        path: path.to_path_buf(),
        source,
    }
}

fn info(text: &str) -> Result<ManifestInfo, String> {
    manifest_info(&parse_literal(text).expect("literal"), "my_mod")
}

#[test]
fn folders_follow_odoos_search_order() {
    let custom = [PathBuf::from("/p/addons"), PathBuf::from("/c/addons")];
    let got = addons_folders(Path::new("/c"), Some(Path::new("/e")), &custom);
    let paths: Vec<(&str, ModuleSource)> = got
        .iter()
        .map(|f| (f.path.to_str().expect("utf-8"), f.source))
        .collect();
    assert_eq!(
        paths,
        [
            ("/c/odoo/addons", ModuleSource::Odoo),
            ("/c/addons", ModuleSource::Odoo),
            ("/e", ModuleSource::Enterprise),
            ("/p/addons", ModuleSource::Custom),
        ]
    );
    assert_eq!(addons_folders(Path::new("/c"), None, &[]).len(), 2);
}

#[test]
fn manifest_fields_and_odoos_defaults() {
    let full = info(
        r#"{
            'name': 'My Module',
            'version': '19.0.1.2.0',
            'summary': """Does things""",
            'category': 'Sales/Sales',
            'depends': ('base', 'sale'),
            'license': 'OPL-1',
            'auto_install': ['sale', 'stock'],
            'application': True,
            'installable': False,
            'data': ['views/x.xml'],
        }"#,
    )
    .expect("full");
    assert_eq!(
        full,
        ManifestInfo {
            name: "My Module".into(),
            version: "19.0.1.2.0".into(),
            summary: "Does things".into(),
            category: "Sales/Sales".into(),
            depends: vec!["base".into(), "sale".into()],
            license: "OPL-1".into(),
            auto_install: AutoInstall::When(vec!["sale".into(), "stock".into()]),
            application: true,
            installable: false,
        }
    );
    let empty = info("{}").expect("empty");
    assert_eq!(
        empty,
        ManifestInfo {
            name: "my_mod".into(),
            version: "1.0".into(),
            summary: String::new(),
            category: "Uncategorized".into(),
            depends: Vec::new(),
            license: "LGPL-3".into(),
            auto_install: AutoInstall::Flag(false),
            application: false,
            installable: true,
        }
    );
    assert_eq!(info("{'name': '  '}").expect("blank").name, "my_mod");
    assert_eq!(info("{'version': 1.0}").expect("float").version, "1.0");
    assert_eq!(info("{'version': 2}").expect("int").version, "2");
    assert_eq!(
        info("{'auto_install': True}").expect("flag").auto_install,
        AutoInstall::Flag(true)
    );
    let long = info(&format!(
        "{{'summary': '{}'}}",
        "é".repeat(MAX_FIELD_CHARS + 10)
    ))
    .expect("long")
    .summary;
    assert_eq!(long.chars().count(), MAX_FIELD_CHARS + 1);
    assert!(long.ends_with('…'));
}

#[test]
fn wrong_field_types_are_errors() {
    for (text, want) in [
        ("[]", "manifest is not a dict"),
        ("{'name': ['x']}", "'name' is not a string"),
        ("{'summary': 3}", "'summary' is not a string"),
        ("{'depends': 'base'}", "'depends' is not a list"),
        ("{'depends': ['base', 1]}", "'depends' holds a non-string"),
        (
            "{'auto_install': ['sale', None]}",
            "'auto_install' holds a non-string",
        ),
    ] {
        assert_eq!(info(text), Err(want.into()), "{text}");
    }
    let many = format!("{{'depends': [{}]}}", "'x',".repeat(MAX_DEPENDS + 1));
    assert!(info(&many).is_err());
}

#[test]
fn first_folder_wins_and_later_copies_are_shadowed() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (base, community, own) = (
        tmp.path().join("odoo/odoo/addons"),
        tmp.path().join("odoo/addons"),
        tmp.path().join("own"),
    );
    module(&base, "base", "{'name': 'Base'}");
    module(&community, "sale", "{'name': 'Sales', 'depends': ['base']}");
    let own_sale = module(&own, "sale", "{'name': 'My sale fork'}");
    module(&own, "shop_custom", "{'name': 'Shop', 'depends': ['sale']}");
    module(&own, "broken", "{'name': 'x' +}");
    // Not modules: no manifest, a bad name, a plain file.
    fs::create_dir_all(own.join("not_a_module")).expect("mkdir");
    module(&own, "Bad-Name", "{}");
    fs::write(own.join("README"), "x").expect("write");

    let index = ModuleIndex::new();
    let folders = [
        folder(&base, ModuleSource::Odoo),
        folder(&community, ModuleSource::Odoo),
        folder(&tmp.path().join("missing"), ModuleSource::Enterprise),
        folder(&own, ModuleSource::Custom),
    ];
    let got = index.scan(&folders);
    let names: Vec<&str> = got.iter().map(|m| m.technical_name.as_str()).collect();
    assert_eq!(names, ["base", "broken", "sale", "shop_custom"]);

    let sale = &got[2];
    assert_eq!(sale.source, ModuleSource::Odoo);
    assert_eq!(sale.path, community.join("sale"));
    assert_eq!(sale.manifest.as_ref().expect("manifest").name, "Sales");
    assert_eq!(
        sale.shadowed,
        [ShadowedCopy {
            path: own_sale,
            source: ModuleSource::Custom
        }]
    );

    let broken = &got[1];
    assert!(broken.manifest.is_none());
    let error = broken.error.as_deref().expect("error");
    assert!(error.starts_with("line 1, column "), "{error}");
    assert!(!error.contains(&*own.to_string_lossy()), "{error}");
    assert_eq!(got[3].source, ModuleSource::Custom);
    assert!(got[3].shadowed.is_empty());
}

/// Manifests are data: code in one is a syntax error, never run.
#[test]
fn a_manifest_with_code_is_never_executed() {
    let tmp = tempfile::tempdir().expect("tmp");
    let marker = tmp.path().join("ran");
    let code = [
        format!(
            "{{'name': __import__('os').system('touch {}')}}",
            marker.display()
        ),
        format!("{{'name': open('{}', 'w').write('x')}}", marker.display()),
        "{'name': 'x', 'version': f'{1+1}'}".to_owned(),
        "{'name': [x for x in range(10**9)]}".to_owned(),
        "{'name': 'x'}; import os".to_owned(),
        "exec('import os')".to_owned(),
    ];
    let own = tmp.path().join("own");
    for (i, text) in code.iter().enumerate() {
        module(&own, &format!("m{i}"), text);
    }
    let got = ModuleIndex::new().scan(&[folder(&own, ModuleSource::Custom)]);
    assert_eq!(got.len(), code.len());
    for m in &got {
        assert!(m.manifest.is_none(), "{}", m.technical_name);
        assert!(m.error.is_some(), "{}", m.technical_name);
    }
    assert!(!marker.exists());
}

#[test]
fn changed_manifests_are_read_again_and_gone_modules_drop_out() {
    let tmp = tempfile::tempdir().expect("tmp");
    let own = tmp.path().join("own");
    let a = module(&own, "a", "{'version': '1.0'}");
    module(&own, "b", "{}");
    let index = ModuleIndex::new();
    let folders = [folder(&own, ModuleSource::Custom)];
    let version = |got: &[IndexedModule]| {
        got[0]
            .manifest
            .as_ref()
            .map(|m| m.version.clone())
            .expect("manifest")
    };
    assert_eq!(version(&index.scan(&folders)), "1.0");

    // Same length, new content: the change time differs (or the inode, when
    // an editor replaces the file).
    let tmp_file = a.join("new");
    fs::write(&tmp_file, "{'version': '2.0'}").expect("write");
    fs::rename(&tmp_file, a.join(MANIFEST_FILE)).expect("rename");
    let got = index.scan(&folders);
    assert_eq!(version(&got), "2.0");

    fs::remove_dir_all(own.join("b")).expect("rm");
    module(&own, "c", "{}");
    let names: Vec<String> = index
        .scan(&folders)
        .into_iter()
        .map(|m| m.technical_name)
        .collect();
    assert_eq!(names, ["a", "c"]);
    assert_eq!(index.lock().get(&own).map(HashMap::len), Some(2));
}

#[test]
fn kept_manifests_are_reused_until_forgotten() {
    let tmp = tempfile::tempdir().expect("tmp");
    let own = tmp.path().join("own");
    module(&own, "a", "{'name': 'A'}");
    let index = ModuleIndex::new();
    let folders = [folder(&own, ModuleSource::Custom)];
    index.scan(&folders);
    // What is kept is what the next scan shows while the file looks the same.
    let stamp = index.lock()[&own]["a"].stamp;
    index.lock().get_mut(&own).expect("folder").insert(
        "a".into(),
        Cached {
            stamp,
            manifest: Ok(info("{'name': 'Kept'}").expect("info")),
        },
    );
    let name = |got: Vec<IndexedModule>| got[0].manifest.clone().expect("manifest").name;
    assert_eq!(name(index.scan(&folders)), "Kept");

    // Smart Reload saw a change under the folder (here via the module folder).
    index.forget_under(&own.join("a"));
    assert!(index.lock().is_empty());
    assert_eq!(name(index.scan(&folders)), "A");
    index.forget_under(tmp.path());
    assert!(index.lock().is_empty());

    // A folder elsewhere is left alone.
    index.scan(&folders);
    index.forget_under(&tmp.path().join("other"));
    assert_eq!(index.lock().len(), 1);
}

#[test]
fn a_linked_module_folder_counts() {
    let tmp = tempfile::tempdir().expect("tmp");
    let real = module(&tmp.path().join("elsewhere"), "linked", "{'name': 'L'}");
    let own = tmp.path().join("own");
    fs::create_dir_all(&own).expect("mkdir");
    std::os::unix::fs::symlink(&real, own.join("linked")).expect("symlink");
    let got = ModuleIndex::new().scan(&[folder(&own, ModuleSource::Custom)]);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].manifest.as_ref().expect("manifest").name, "L");
}

/// M15 exit criterion: ~1000 modules list in under 1 s after the first scan.
#[test]
fn a_large_tree_lists_quickly_after_the_first_scan() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (community, enterprise) = (tmp.path().join("addons"), tmp.path().join("enterprise"));
    let manifest = "{'name': 'M', 'version': '19.0.1.0', 'depends': ['base', 'web'], \
                    'summary': 'A module', 'category': 'Hidden', 'data': ['a.xml', 'b.xml']}";
    for i in 0..700 {
        module(&community, &format!("c{i:04}"), manifest);
    }
    for i in 0..300 {
        module(&enterprise, &format!("e{i:04}"), manifest);
    }
    let folders = [
        folder(&community, ModuleSource::Odoo),
        folder(&enterprise, ModuleSource::Enterprise),
    ];
    let index = ModuleIndex::new();
    assert_eq!(index.scan(&folders).len(), 1000);
    let start = Instant::now();
    let got = index.scan(&folders);
    let took = start.elapsed();
    assert_eq!(got.len(), 1000);
    assert!(got.iter().all(|m| m.manifest.is_some()));
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[test]
fn indexed_modules_serialize_for_the_api() {
    let m = IndexedModule {
        technical_name: "sale".into(),
        path: PathBuf::from("/o/addons/sale"),
        source: ModuleSource::Odoo,
        manifest: Some(info("{'auto_install': ['x']}").expect("info")),
        error: None,
        shadowed: Vec::new(),
    };
    let json = serde_json::to_value(&m).expect("json");
    assert_eq!(json["source"], "odoo");
    assert_eq!(json["manifest"]["auto_install"], serde_json::json!(["x"]));
    assert!(json.get("error").is_none());
    assert!(json.get("shadowed").is_none());
}
