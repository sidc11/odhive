use std::os::unix::fs::symlink;

use super::*;
use crate::pidfile::{ProcessId, RECORD_VERSION};
use crate::python::find_executable;
use crate::setup::{NewProject, community_source, create_project};
use crate::workspace::Workspace;

#[test]
fn targets_parse_and_match() {
    let t: Target = "shop".parse().expect("parse");
    assert_eq!(t, Target::project("shop"));
    assert_eq!(t.to_string(), "shop");
    assert!(t.matches(&PortOwner::new("shop", "main")));
    assert!(!t.matches(&PortOwner::new("shop2", "main")));

    let t: Target = "shop#test".parse().expect("parse");
    assert_eq!(t.instance.as_deref(), Some("test"));
    assert_eq!(t.to_string(), "shop#test");
    assert!(t.matches(&PortOwner::new("shop", "test")));
    assert!(!t.matches(&PortOwner::new("shop", "main")));

    for bad in ["", "#main", "shop#", "a#b#c", "Shop", "../x", "shop#a/b"] {
        assert!(bad.parse::<Target>().is_err(), "{bad:?}");
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    cfg: GlobalConfig,
    paths: AppPaths,
    project: LoadedProject,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = fs::canonicalize(tmp.path()).expect("canonicalize");
    let src = base.join("odoo-src");
    fs::create_dir_all(src.join("odoo")).expect("mkdir");
    fs::create_dir_all(src.join("addons")).expect("mkdir");
    fs::write(src.join("odoo-bin"), "").expect("write");
    fs::write(
        src.join("odoo/release.py"),
        "version_info = (19, 0, 0, FINAL, 0, '')\n",
    )
    .expect("write");
    let ws = Workspace::init(&base.join("ws")).expect("init").workspace;
    let mut cfg = GlobalConfig::new(base.join("ws"));
    community_source(&mut cfg, src.to_str().expect("utf8")).expect("source");
    let extra = base.join("custom");
    fs::create_dir_all(extra.join("my_mod")).expect("mkdir");
    fs::write(extra.join("my_mod/__manifest__.py"), "{'name': 'M'}").expect("write");
    let new = NewProject {
        name: "shop".into(),
        community: "odoo-19.0".into(),
        enterprise: None,
        addons_paths: vec![extra],
        python: None,
        instance: crate::project::Instance::new(crate::project::DEFAULT_INSTANCE),
        catch_mail: false,
        postgres_container: None,
        odoo_container: false,
    };
    let project = create_project(&mut cfg, &ws, &new).expect("create");
    let paths = AppPaths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        home_dir: base.clone(),
    };
    Fixture {
        _tmp: tmp,
        base,
        cfg,
        paths,
        project,
    }
}

fn fake_venv(project: &LoadedProject) -> PathBuf {
    let bin = project.dir().join(".venv/bin");
    fs::create_dir_all(&bin).expect("mkdir");
    let path = std::env::var_os("PATH").expect("PATH");
    let py = find_executable(&path, "python3").expect("python3");
    symlink(py, bin.join("python")).expect("symlink");
    bin.join("python")
}

#[test]
fn load_project_checks_registry_and_name() {
    let mut f = fixture();
    let p = load_project(&f.cfg, "shop").expect("load");
    assert_eq!(p.config.name, "shop");
    assert!(matches!(
        load_project(&f.cfg, "nope"),
        Err(LaunchError::UnknownProject(_))
    ));
    f.cfg.projects.push(ProjectEntry {
        name: "alias".into(),
        path: p.entry.path.clone(),
    });
    assert!(matches!(
        load_project(&f.cfg, "alias"),
        Err(LaunchError::NameMismatch { .. })
    ));
}

#[test]
fn select_picks_instances_or_lists_the_known_ones() {
    let mut f = fixture();
    f.project
        .config
        .instances
        .push(crate::project::Instance::new("test"));
    let all = f.project.select(&Target::project("shop")).expect("all");
    assert_eq!(all.len(), 2);
    let one = f
        .project
        .select(&"shop#test".parse().expect("t"))
        .expect("one");
    assert_eq!(one[0].id, "test");
    let err = f
        .project
        .select(&"shop#nope".parse().expect("t"))
        .expect_err("unknown");
    assert!(err.to_string().contains("main, test"), "{err}");
}

#[tokio::test]
async fn prepare_needs_a_venv() {
    let f = fixture();
    let all = f.project.select(&Target::project("shop")).expect("all");
    assert!(matches!(
        prepare(&f.cfg, &f.paths, &f.project, &all, None).await,
        Err(LaunchError::NoVenv(..))
    ));
}

#[tokio::test]
async fn prepare_writes_a_loopback_conf_without_empty_addons_and_builds_plans() {
    let f = fixture();
    let python = fake_venv(&f.project);
    let all = f.project.select(&Target::project("shop")).expect("all");
    let prepared = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect("prepare");

    assert!(
        prepared.odoo_tools.is_none(),
        "odoo-bin runs on this machine"
    );
    let conf = fs::read_to_string(&prepared.conf).expect("conf");
    assert!(conf.contains("http_interface = 127.0.0.1"), "{conf}");
    let addons = conf
        .lines()
        .find(|l| l.starts_with("addons_path"))
        .expect("addons_path");
    assert!(addons.contains(&*f.base.join("odoo-src/addons").to_string_lossy()));
    assert!(addons.contains(&*f.base.join("custom").to_string_lossy()));
    assert!(!addons.contains(&*f.project.dir().join("addons").to_string_lossy()));
    assert_eq!(
        prepared.skipped_addons,
        vec![f.project.dir().join("addons")]
    );
    // The fake source has no tools/config.py: the bundled schema is used.
    assert!(matches!(
        prepared.schema_origin,
        SchemaOrigin::Bundled { .. }
    ));

    let plan = &prepared.plans[0];
    assert_eq!(plan.owner, PortOwner::new("shop", "main"));
    assert_eq!(plan.spec.python, python);
    assert_eq!(plan.spec.odoo_bin, f.base.join("odoo-src/odoo-bin"));
    assert_eq!(plan.spec.conf.as_deref(), Some(prepared.conf.as_path()));
    assert_eq!(plan.spec.db.as_deref(), Some("shop_main"));
    assert!(plan.ports_automatic());
}

#[tokio::test]
async fn a_configured_http_interface_is_kept() {
    let mut f = fixture();
    fake_venv(&f.project);
    f.project
        .config
        .odoo_options
        .0
        .insert("http_interface".into(), "0.0.0.0".into());
    let all = f.project.select(&Target::project("shop")).expect("all");
    let prepared = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect("prepare");
    let conf = fs::read_to_string(&prepared.conf).expect("conf");
    assert!(conf.contains("http_interface = 0.0.0.0"), "{conf}");
}

#[tokio::test]
async fn the_mail_catcher_port_goes_into_the_conf() {
    let f = fixture();
    fake_venv(&f.project);
    let all = f.project.select(&Target::project("shop")).expect("all");
    let prepared = prepare(&f.cfg, &f.paths, &f.project, &all, Some(2530))
        .await
        .expect("prepare");
    let conf = fs::read_to_string(&prepared.conf).expect("conf");
    assert!(conf.contains("smtp_server = 127.0.0.1\n"), "{conf}");
    assert!(conf.contains("smtp_port = 2530\n"), "{conf}");
    let without = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect("prepare");
    let conf = fs::read_to_string(&without.conf).expect("conf");
    assert!(!conf.contains("smtp_"), "{conf}");
}

#[tokio::test]
async fn a_container_project_does_not_start_while_containers_are_off() {
    let mut f = fixture();
    fake_venv(&f.project);
    f.project.config.postgres.container = Some("shop".into());
    assert!(!f.cfg.containers.enabled);
    let all = f.project.select(&Target::project("shop")).expect("all");
    let err = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect_err("off");
    assert!(
        matches!(
            &err,
            LaunchError::Postgres(crate::pgsource::PgSourceError::Container {
                source: crate::container::ContainerError::Disabled,
                ..
            })
        ),
        "{err:?}"
    );
    assert!(err.to_string().contains("OdHive PostgreSQL shop"), "{err}");
    assert!(!f.project.dir().join(crate::conf::CONF_FILE).exists());
}

#[test]
fn states_report_stopped_running_and_stale() {
    let f = fixture();
    let run = RunDir::new(f.base.join("run"));
    let target = Target::project("shop");
    let s = states(&run, &f.project, &target).expect("states");
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].run, None);
    assert_eq!(s[0].db, "shop_main");
    assert!(!s[0].is_running());
    assert!(running_records(&run).expect("records").is_empty());

    let me = ProcessId::current().expect("me");
    let mut record = PidRecord {
        version: RECORD_VERSION,
        project: "shop".into(),
        instance: "main".into(),
        process: me,
        http_port: 18_069,
        gevent_port: 18_072,
        db: Some("custom_db".into()),
        odoo_bin: "/x/odoo-bin".into(),
        supervisor: None,
    };
    run.write(&record).expect("write");
    let s = states(&run, &f.project, &target).expect("states");
    assert!(s[0].is_running());
    assert_eq!(s[0].db, "custom_db");
    assert_eq!(
        running_records(&run).expect("records"),
        vec![record.clone()]
    );

    record.process.start_time += 1;
    run.write(&record).expect("write");
    let s = states(&run, &f.project, &target).expect("states");
    assert_eq!(s[0].run, Some(RecordState::Stale { pid: me.pid }));
    assert!(running_records(&run).expect("records").is_empty());
}

#[test]
fn auto_fix_installs_in_the_tool_container_for_odoo_in_a_container() {
    let mut f = fixture();
    let (community, enterprise) = f.project.config.resolve_sources(&f.cfg).expect("sources");
    let host = InstallOptions::new(PathBuf::from("/v/bin/python"), VenvTool::Stdlib);
    let native = installer(&f.cfg, &f.project, community, enterprise, host.clone());
    assert!(matches!(native, Installer::Host(ref o) if o.python == host.python));

    f.project.config.odoo.container = true;
    let (community, enterprise) = f.project.config.resolve_sources(&f.cfg).expect("sources");
    let Installer::Container { env, .. } =
        installer(&f.cfg, &f.project, community, enterprise, host)
    else {
        panic!("expected the container installer");
    };
    assert_eq!(env.project, "shop");
    assert_eq!(env.version.major, 19);
    assert_eq!(env.settings, f.cfg.containers);
    assert_eq!(env.mounts.source, f.base.join("odoo-src"));
    // Only addons folders that hold modules, like the requirements.
    assert_eq!(env.mounts.addons, vec![f.base.join("custom")]);
    assert_eq!(env.mounts.data, f.project.dir().join("data"));
    assert_eq!(env.mounts.conf, None);
}

/// The engine calls of a container project's prepare: connect, the image
/// (reused), the engine kind, then the venv volume (`volume` answers it).
fn container_prepare_script(volume: (&str, String)) -> Vec<(String, String)> {
    use crate::container::fake::step;
    use crate::container::odoo::tool::tests::image_json;
    use crate::container::odoo::{Arch, IMAGES, image_tag};
    let tag = image_tag(&IMAGES[0], Arch::Amd64);
    let version = r#"{"Version":"5.4.0","ApiVersion":"1.41","Arch":"amd64","Components":[{"Name":"Podman Engine"}]}"#;
    vec![
        step("GET /v1.41/_ping", "200 OK", "OK"),
        step("GET /v1.41/version", "200 OK", version),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(),
        ),
        step("GET /v1.41/version", "200 OK", version),
        crate::container::odoo::tool::tests::info_step(),
        step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            volume.0,
            &volume.1,
        ),
    ]
}

fn container_fixture(f: &mut Fixture, socket: &Path) {
    f.project.config.odoo.container = true;
    f.cfg.containers.enabled = true;
    f.cfg.containers.socket = Some(socket.to_path_buf());
}

#[tokio::test]
async fn a_native_project_never_touches_the_engine_with_containers_on() {
    let dir = tempfile::tempdir().expect("tmp");
    let socket = dir.path().join("engine.sock");
    let listener = tokio::net::UnixListener::bind(&socket).expect("bind");
    let mut f = fixture();
    f.cfg.containers.enabled = true;
    f.cfg.containers.socket = Some(socket.clone());
    assert!(!f.project.config.odoo.container);
    fake_venv(&f.project);
    let all = f.project.select(&Target::project("shop")).expect("all");
    let prepared = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect("prepare");
    assert!(prepared.container_conf.is_none());
    assert!(prepared.odoo_tools.is_none());
    assert!(!f.project.dir().join(CONTAINER_CONF_FILE).exists());
    let accepted =
        tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept()).await;
    assert!(
        accepted.is_err(),
        "a native project connected to the engine"
    );
}

#[tokio::test]
async fn a_container_project_with_containers_off_touches_no_engine_and_needs_no_host_venv() {
    let mut f = fixture();
    f.project.config.odoo.container = true;
    assert!(!f.cfg.containers.enabled);
    let all = f.project.select(&Target::project("shop")).expect("all");
    let e = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect_err("containers are off");
    assert!(
        matches!(e, LaunchError::Container(ContainerError::Disabled)),
        "{e}"
    );
    assert!(!f.project.dir().join(CONTAINER_CONF_FILE).exists());
}

#[tokio::test]
async fn a_container_project_starts_its_instances_in_containers() {
    use crate::container::odoo::tool::tests::volume_json;
    use crate::container::odoo::{
        Arch, CONF_TARGET, DATA_TARGET, IMAGES, SOURCE_TARGET, image_tag,
    };

    let (dir, _engine, server) =
        crate::container::fake::engine_with(container_prepare_script(("200 OK", volume_json())));
    let mut f = fixture();
    container_fixture(&mut f, &dir.path().join("engine.sock"));
    // Another machine: never connected to from here.
    f.project
        .config
        .odoo_options
        .0
        .insert("db_host".into(), "db.example.org".into());
    f.project
        .config
        .instances
        .push(crate::project::Instance::new("test"));
    let all = f.project.select(&Target::project("shop")).expect("all");
    let prepared = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect("prepare");
    assert_eq!(server.await.expect("server").len(), 6);
    assert!(!f.project.dir().join(VENV_DIR).exists(), "no host venv");

    // The project's own odoo.conf keeps host paths.
    let native = fs::read_to_string(&prepared.conf).expect("conf");
    assert!(native.contains(&*f.base.join("custom").to_string_lossy()));
    assert!(native.contains("http_interface = 127.0.0.1"), "{native}");

    // The container's has container paths only.
    let path = f.project.dir().join(CONTAINER_CONF_FILE);
    assert_eq!(prepared.container_conf.as_deref(), Some(path.as_path()));
    assert_eq!(prepared.container_note, None);
    // The database tools run odoo-bin in the tool container, with the
    // container's conf and the instances' network.
    let tools = prepared.odoo_tools.as_ref().expect("odoo tools");
    assert_eq!(tools.tool.project, "shop");
    assert_eq!(tools.tool.mounts.conf.as_deref(), Some(path.as_path()));
    assert_eq!(tools.tool.mounts.addons, vec![f.base.join("custom")]);
    assert_eq!(tools.network, None);
    let inside = fs::read_to_string(&path).expect("container conf");
    assert!(!inside.contains(&*f.base.to_string_lossy()), "{inside}");
    let addons = inside
        .lines()
        .find(|l| l.starts_with("addons_path"))
        .expect("addons_path");
    assert!(
        addons.contains(&format!("{SOURCE_TARGET}/addons")),
        "{addons}"
    );
    assert!(addons.contains("/odhive/addons/0"), "{addons}");
    assert!(
        inside.contains(&format!("data_dir = {DATA_TARGET}")),
        "{inside}"
    );
    assert!(inside.contains("http_interface = 0.0.0.0"), "{inside}");
    assert!(inside.contains("db_host = db.example.org"), "{inside}");
    let mode = fs::metadata(&path).expect("meta").permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );

    assert_eq!(prepared.plans.len(), 2);
    for (plan, id) in prepared.plans.iter().zip(["main", "test"]) {
        assert_eq!(plan.spec.python, PathBuf::from(VENV_PYTHON));
        assert_eq!(plan.spec.conf.as_deref(), Some(path.as_path()));
        let c = plan.spec.container.as_ref().expect("container launch");
        assert_eq!(c.spec.project, "shop");
        assert_eq!(c.spec.instance.as_deref(), Some(id));
        assert_eq!(c.spec.image, image_tag(&IMAGES[0], Arch::Amd64));
        assert_eq!(c.spec.odoo_major, 19);
        assert_eq!(c.spec.network, None, "PostgreSQL elsewhere: default bridge");
        assert_eq!(c.spec.mounts.conf.as_deref(), Some(path.as_path()));
        assert_eq!(
            c.spec.mounts.path_map().to_container(&path),
            Some(PathBuf::from(CONF_TARGET))
        );
        assert_eq!(c.spec.mounts.addons, vec![f.base.join("custom")]);
        assert_eq!(c.spec.ports, None, "filled in by each start");
        assert!(c.spec.cmd.is_empty(), "filled in by each start");
        // Auto-fix installs through the tool container.
        let fix = plan.autofix.as_ref().expect("autofix");
        assert!(matches!(fix.install, Installer::Container { .. }));
    }
}

#[tokio::test]
async fn a_container_project_without_its_venv_volume_is_told_to_run_setup() {
    let (dir, _engine, server) = crate::container::fake::engine_with(container_prepare_script((
        "404 Not Found",
        r#"{"message":"no such volume"}"#.into(),
    )));
    let mut f = fixture();
    container_fixture(&mut f, &dir.path().join("engine.sock"));
    let all = f.project.select(&Target::project("shop")).expect("all");
    let e = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect_err("no venv volume");
    assert!(
        matches!(e, LaunchError::NoContainerVenv(ref p) if p == "shop"),
        "{e}"
    );
    assert!(e.to_string().contains("odhive project setup shop"), "{e}");
    assert_eq!(server.await.expect("server").len(), 6);
    assert!(!f.project.dir().join(CONTAINER_CONF_FILE).exists());
}

#[tokio::test]
async fn postgres_on_this_machine_is_checked_before_a_container_start() {
    use crate::container::odoo::tool::tests::volume_json;

    let (dir, _engine, server) =
        crate::container::fake::engine_with(container_prepare_script(("200 OK", volume_json())));
    let mut f = fixture();
    container_fixture(&mut f, &dir.path().join("engine.sock"));
    // A loopback PostgreSQL that does not answer: checked, not refused.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let o = &mut f.project.config.odoo_options.0;
    o.insert("db_host".into(), "127.0.0.1".into());
    o.insert("db_port".into(), port.to_string());
    let all = f.project.select(&Target::project("shop")).expect("all");
    let prepared = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect("prepare");
    server.await.expect("server");
    let note = prepared.container_note.expect("a note");
    assert!(note.contains("could not check"), "{note}");
    let inside =
        fs::read_to_string(f.project.dir().join(CONTAINER_CONF_FILE)).expect("container conf");
    assert!(
        inside.contains(&format!("db_host = {}", crate::container::odoo::HOST_ALIAS)),
        "{inside}"
    );
    assert!(inside.contains(&format!("db_port = {port}")), "{inside}");
}

#[test]
fn container_traceback_paths_map_back_to_host_files() {
    use crate::editor::{allowed_file, container_host_path, project_roots};

    let mut f = fixture();
    let host = |p: &str| container_host_path(&f.cfg, &f.project, p);
    // A native project never maps: its log already names host files.
    assert_eq!(host("/odhive/addons/0/my_mod/models/x.py"), None);

    f.project.config.odoo.container = true;
    let host = |p: &str| container_host_path(&f.cfg, &f.project, p);
    // The mounts of the project's containers: source, addons in
    // `addons_path` order (only folders holding modules), data.
    assert_eq!(
        host("/odhive/source/odoo/release.py"),
        Some(f.base.join("odoo-src/odoo/release.py"))
    );
    assert_eq!(
        host("/odhive/addons/0/my_mod/__manifest__.py"),
        Some(f.base.join("custom/my_mod/__manifest__.py"))
    );
    assert_eq!(
        host("/odhive/data/filestore/x"),
        Some(f.project.dir().join("data/filestore/x"))
    );
    // Not a mount, or not a container path: left as logged.
    for p in [
        "/odhive/venv/lib/python3.12/site-packages/x.py",
        "/usr/local/lib/python3.12/threading.py",
        "/odhive/addons/1/x.py",
        "/odhive/addons/0/../../../etc/passwd",
        "/odhive/addonsX/0/x.py",
        "odhive/addons/0/x.py",
        "/odhive/source\0/x.py",
    ] {
        assert_eq!(host(p), None, "{p}");
    }

    // The mapped path still goes through the root check.
    let roots = project_roots(&f.cfg, &f.project);
    let file = host("/odhive/addons/0/my_mod/__manifest__.py").expect("mapped");
    assert_eq!(
        allowed_file(&roots, file.to_str().expect("utf8"), 3).expect("allowed"),
        f.base.join("custom/my_mod/__manifest__.py")
    );
}

#[tokio::test]
async fn the_current_features_instance_runs_on_the_feature_database() {
    use crate::feature::Feature;
    use crate::feature::manage::{FeatureRuntime, FeatureStore};

    let mut f = fixture();
    fake_venv(&f.project);
    let repo = f.project.config.addons_paths[0].clone();
    f.project
        .config
        .instances
        .push(crate::project::Instance::new("second"));
    f.project.config.features.push(Feature {
        name: "qr".into(),
        branch: "feature/qr".into(),
        base: "main".into(),
        instance: "main".into(),
        database: "shop_main_qr".into(),
        repos: vec![repo],
    });
    let dbs = |prepared: &Prepared| -> Vec<Option<String>> {
        prepared.plans.iter().map(|p| p.spec.db.clone()).collect()
    };
    let all = f.project.select(&Target::project("shop")).expect("all");

    // On the base branch: every instance on its own database.
    let prepared = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect("prepare");
    assert_eq!(
        dbs(&prepared),
        [Some("shop_main".into()), Some("shop_second".into())]
    );

    // On feature qr: its instance runs on the feature database, others not.
    let store = FeatureStore::new(f.project.dir());
    let mut rt = FeatureRuntime::default();
    rt.set_current(Some("qr"), 1);
    store.save(&rt).expect("save");
    let prepared = prepare(&f.cfg, &f.paths, &f.project, &all, None)
        .await
        .expect("prepare");
    assert_eq!(
        dbs(&prepared),
        [Some("shop_main_qr".into()), Some("shop_second".into())]
    );

    // An unreadable state file: refused, never the instance's own database.
    fs::write(f.project.dir().join("features.json"), "{ not json").expect("write");
    assert!(matches!(
        prepare(&f.cfg, &f.paths, &f.project, &all, None).await,
        Err(LaunchError::Feature(_))
    ));
}
