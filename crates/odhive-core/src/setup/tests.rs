use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use super::*;
use crate::project::DEFAULT_INSTANCE;
use crate::python::find_executable;
use crate::version::RELEASE_PY;

fn community_tree(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir.join("odoo")).expect("mkdir");
    fs::create_dir_all(dir.join("addons")).expect("mkdir");
    fs::write(dir.join("odoo-bin"), "#!/usr/bin/env python3\n").expect("write");
    fs::write(
        dir.join(RELEASE_PY),
        "version_info = (19, 0, 0, FINAL, 0, '')\n",
    )
    .expect("write");
    fs::write(dir.join("requirements.txt"), "# nothing\n").expect("write");
    fs::canonicalize(dir).expect("canonicalize")
}

struct Fixture {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    cfg: GlobalConfig,
    ws: Workspace,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = fs::canonicalize(tmp.path()).expect("canonicalize");
    let ws = Workspace::init(&base.join("ws")).expect("init").workspace;
    let mut cfg = GlobalConfig::new(base.join("ws"));
    let src = community_tree(&base.join("odoo-src"));
    community_source(&mut cfg, src.to_str().expect("utf8")).expect("register");
    Fixture {
        _tmp: tmp,
        base,
        cfg,
        ws,
    }
}

fn new_project(name: &str) -> NewProject {
    NewProject {
        name: name.into(),
        community: "odoo-19.0".into(),
        enterprise: None,
        addons_paths: Vec::new(),
        python: None,
        instance: Instance::new(DEFAULT_INSTANCE),
        catch_mail: false,
        postgres_container: None,
        odoo_container: false,
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

#[test]
fn sources_are_found_by_id_or_registered_from_a_path() {
    let mut f = fixture();
    let by_id = community_source(&mut f.cfg, "odoo-19.0").expect("by id");
    let by_path = community_source(&mut f.cfg, f.base.join("odoo-src").to_str().expect("utf8"))
        .expect("by path");
    assert_eq!(by_id, by_path);
    assert_eq!(f.cfg.sources.len(), 1);
    assert!(matches!(
        community_source(&mut f.cfg, "odoo-20.0"),
        Err(SetupError::UnknownSource { .. })
    ));
    // An id of the wrong edition is not used.
    assert!(matches!(
        enterprise_source(&mut f.cfg, "odoo-19.0", "19.0".parse().expect("v")),
        Err(SetupError::UnknownSource { .. })
    ));
}

#[test]
fn create_project_makes_private_folders_and_registers_it() {
    let mut f = fixture();
    let extra = f.base.join("my-addons");
    fs::create_dir(&extra).expect("mkdir");
    let mut new = new_project("shop");
    new.addons_paths = vec![extra.clone(), extra.clone()];
    let p = create_project(&mut f.cfg, &f.ws, &new).expect("create");

    let dir = f.ws.projects_dir().join("shop");
    assert_eq!(p.entry.path, dir);
    assert_eq!(f.cfg.projects, vec![p.entry.clone()]);
    for sub in ["", "addons", "data", "logs", "backups"] {
        assert_eq!(mode(&dir.join(sub)), 0o700, "{sub}");
    }
    let saved = ProjectConfig::load(&dir).expect("load");
    assert_eq!(saved, p.config);
    assert_eq!(
        saved.addons_paths,
        vec![PathBuf::from("addons"), extra],
        "duplicates dropped"
    );
}

#[test]
fn create_project_uses_the_given_first_instance() {
    let mut f = fixture();
    let mut new = new_project("shop");
    new.instance = Instance::new("dev");
    new.instance.http_port = Some(8070);
    new.instance.db = Some("shop_dev_db".into());
    let p = create_project(&mut f.cfg, &f.ws, &new).expect("create");
    let saved = ProjectConfig::load(&p.entry.path).expect("load");
    assert_eq!(saved.instances, vec![new.instance]);
}

#[test]
fn create_project_can_use_an_odhive_container() {
    let mut f = fixture();
    let mut new = new_project("shop");
    new.postgres_container = Some("pg17".into());
    let p = create_project(&mut f.cfg, &f.ws, &new).expect("create");
    let saved = ProjectConfig::load(&p.entry.path).expect("load");
    assert_eq!(saved.postgres.container.as_deref(), Some("pg17"));

    // A bad container name is refused and nothing is left behind.
    let mut bad = new_project("bad");
    bad.postgres_container = Some("Not A Name".into());
    assert!(create_project(&mut f.cfg, &f.ws, &bad).is_err());
    assert!(!f.ws.projects_dir().join("bad").exists());
}

#[test]
fn create_project_refuses_and_leaves_nothing_behind() {
    let mut f = fixture();
    create_project(&mut f.cfg, &f.ws, &new_project("shop")).expect("create");
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &new_project("shop")),
        Err(SetupError::AlreadyRegistered(_))
    ));
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &new_project("Bad Name")),
        Err(SetupError::Name(_))
    ));

    // A folder that exists but is not registered is not taken over.
    fs::create_dir(f.ws.projects_dir().join("taken")).expect("mkdir");
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &new_project("taken")),
        Err(SetupError::Exists(_))
    ));

    let mut bad = new_project("other");
    bad.addons_paths = vec![f.base.join("missing")];
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &bad),
        Err(SetupError::BadAddonsPath(_))
    ));
    let mut bad = new_project("other");
    bad.enterprise = Some("enterprise-19.0".into());
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &bad),
        Err(SetupError::Project(ProjectError::UnknownSource(_)))
    ));
    let mut bad = new_project("other");
    bad.instance.db = Some("bad db; drop".into());
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &bad),
        Err(SetupError::Project(_))
    ));
    let mut bad = new_project("other");
    bad.instance.http_port = Some(80);
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &bad),
        Err(SetupError::Project(_))
    ));
    assert!(!f.ws.projects_dir().join("other").exists());
    assert_eq!(f.cfg.projects.len(), 1);

    let entry = unregister_project(&mut f.cfg, "shop").expect("registered");
    assert!(entry.path.join("odhive.toml").is_file(), "files are kept");
    assert!(unregister_project(&mut f.cfg, "shop").is_none());
}

fn python3() -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH");
    find_executable(&path, "python3").expect("python3 on PATH")
}

/// Uses the stdlib venv module (no uv) and an explicit interpreter.
#[tokio::test]
async fn setup_env_creates_the_venv_then_keeps_it() {
    let mut f = fixture();
    let mut p = create_project(&mut f.cfg, &f.ws, &new_project("shop")).expect("create");
    let opts = EnvOptions {
        python: Some(python3()),
        discover: DiscoverOptions {
            path_var: None,
            uv: None,
            explicit: Vec::new(),
            timeout: Duration::from_secs(30),
        },
        recreate: false,
        install: true,
        rebuild_image: false,
    };
    let mut events = Vec::new();
    let report = match setup_env(&f.cfg, &mut p, &opts, |e| events.push(e)).await {
        Ok(r) => r,
        // Debian/Ubuntu without python3-venv cannot run this test.
        Err(SetupError::Venv(VenvError::StdlibVenvMissing { .. })) => return,
        Err(e) => panic!("{e}"),
    };
    assert_eq!(report.base.as_deref(), Some(python3().as_path()));
    assert!(report.python.is_file());
    assert_eq!(report.installed, 0);
    assert!(matches!(events.first(), Some(SetupEvent::Python { .. })));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SetupEvent::Collected { count: 0, .. }))
    );
    // The explicit interpreter is remembered.
    assert_eq!(
        ProjectConfig::load(p.dir()).expect("load").python,
        Some(python3())
    );

    let mut events = Vec::new();
    let again = setup_env(&f.cfg, &mut p, &opts, |e| events.push(e))
        .await
        .expect("again");
    assert_eq!(again.base, None);
    assert!(matches!(events.first(), Some(SetupEvent::VenvKept { .. })));
}

#[tokio::test]
async fn setup_env_refuses_a_broken_venv_unless_recreating() {
    let mut f = fixture();
    let mut p = create_project(&mut f.cfg, &f.ws, &new_project("shop")).expect("create");
    fs::create_dir(p.dir().join(VENV_DIR)).expect("mkdir");
    let mut opts = EnvOptions::from_env();
    opts.install = false;
    assert!(matches!(
        setup_env(&f.cfg, &mut p, &opts, |_| {}).await,
        Err(SetupError::BrokenVenv(_))
    ));
}

fn container_project(f: &mut Fixture) -> LoadedProject {
    let mut p = create_project(&mut f.cfg, &f.ws, &new_project("shop")).expect("create");
    p.config.odoo.container = true;
    p.config.save(p.dir()).expect("save");
    p
}

#[tokio::test]
async fn a_container_project_with_containers_off_touches_nothing() {
    let mut f = fixture();
    let mut p = container_project(&mut f);
    assert!(!f.cfg.containers.enabled);
    let mut events = Vec::new();
    let e = setup_env(&f.cfg, &mut p, &EnvOptions::from_env(), |e| events.push(e))
        .await
        .expect_err("containers are off");
    assert!(
        matches!(
            e,
            SetupError::Requirements(RequirementsError::Container(
                crate::container::ContainerError::Disabled
            ))
        ),
        "{e}"
    );
    assert!(events.is_empty());
    assert!(!p.dir().join(VENV_DIR).exists(), "no host venv");

    // The image brings the Python: an explicit interpreter is refused.
    let mut opts = EnvOptions::from_env();
    opts.python = Some(python3());
    assert!(matches!(
        setup_env(&f.cfg, &mut p, &opts, |_| {}).await,
        Err(SetupError::Project(ProjectError::PythonInContainer))
    ));
}

#[tokio::test]
async fn a_container_project_gets_its_venv_in_the_volume() {
    use crate::container::fake::{engine_with, step};
    use crate::container::odoo::tool::tests::{image_json, whole_run};
    use crate::container::odoo::{Arch, IMAGES, image_tag, tool::venv_argv};

    let mut f = fixture();
    let mut p = container_project(&mut f);
    let tag = image_tag(&IMAGES[0], Arch::Amd64);
    let version = r#"{"Version":"5.4.0","ApiVersion":"1.41","Arch":"amd64","Components":[{"Name":"Podman Engine"}]}"#;
    let mut script = vec![
        step("GET /v1.41/_ping", "200 OK", "OK"),
        step("GET /v1.41/version", "200 OK", version),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(),
        ),
        step("GET /v1.41/version", "200 OK", version),
        crate::container::odoo::tool::tests::info_step(),
    ];
    script.extend(whole_run(&venv_argv(), 0, &[(2, "venv made")]));
    let (dir, _engine, server) = engine_with(script);
    f.cfg.containers.enabled = true;
    f.cfg.containers.socket = Some(dir.path().join("engine.sock"));

    let mut events = Vec::new();
    let report = setup_env(&f.cfg, &mut p, &EnvOptions::from_env(), |e| events.push(e))
        .await
        .expect("setup");
    assert_eq!(report.base, None);
    assert_eq!(report.python, PathBuf::from("/odhive/venv/bin/python"));
    assert_eq!(report.installed, 0, "Odoo's requirements.txt lists nothing");
    assert_eq!(
        events.first(),
        Some(&SetupEvent::ContainerImage {
            image: tag,
            python: "3.12".into()
        })
    );
    assert!(events.contains(&SetupEvent::Venv(VenvEvent::Output {
        line: "venv made".into()
    })));
    assert!(events.contains(&SetupEvent::ContainerVenv {
        volume: "odhive-odoo-shop-venv".into(),
        python: "3.12".into()
    }));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SetupEvent::Collected { count: 0, .. }))
    );
    assert_eq!(server.await.expect("server").len(), 18);
    assert!(!p.dir().join(VENV_DIR).exists(), "no host venv");
}

#[tokio::test]
async fn a_rebuild_removes_the_venv_then_builds_without_the_cache() {
    use crate::container::fake::{engine_with, step};
    use crate::container::odoo::tool::tests::{image_json, whole_run};
    use crate::container::odoo::{Arch, IMAGES, image_tag, tool::venv_argv};

    let mut f = fixture();
    let mut p = container_project(&mut f);
    let tag = image_tag(&IMAGES[0], Arch::Amd64);
    let version = r#"{"Version":"5.4.0","ApiVersion":"1.41","Arch":"amd64","Components":[{"Name":"Podman Engine"}]}"#;
    let list = "GET /v1.41/containers/json?all=1&filters=";
    let volume = r#"{"Name":"odhive-odoo-shop-venv","Labels":{"io.odhive.managed":"true","io.odhive.role":"odoo","io.odhive.project":"shop","io.odhive.odoo-major":"19","io.odhive.python":"3.12"}}"#;
    let mut script = vec![
        step("GET /v1.41/_ping", "200 OK", "OK"),
        step(list, "200 OK", "[]"),
        step(list, "200 OK", "[]"),
        step("GET /v1.41/volumes/odhive-odoo-shop-venv", "200 OK", volume),
        step(
            "DELETE /v1.41/volumes/odhive-odoo-shop-venv",
            "204 No Content",
            "",
        ),
        step("GET /v1.41/version", "200 OK", version),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(),
        ),
        step(
            "POST /v1.41/build?t=localhost%2Fodhive-odoo%3A19-",
            "200 OK",
            r#"{"stream":"sha256:def\n"}"#,
        ),
        step(
            &format!("GET /v1.41/images/{tag}/json"),
            "200 OK",
            &image_json(),
        ),
        step("GET /v1.41/version", "200 OK", version),
        crate::container::odoo::tool::tests::info_step(),
    ];
    script.extend(whole_run(&venv_argv(), 0, &[(2, "venv made")]));
    let (dir, _engine, server) = engine_with(script);
    f.cfg.containers.enabled = true;
    f.cfg.containers.socket = Some(dir.path().join("engine.sock"));

    let mut opts = EnvOptions::from_env();
    opts.rebuild_image = true;
    let mut events = Vec::new();
    setup_env(&f.cfg, &mut p, &opts, |e| events.push(e))
        .await
        .expect("rebuild");
    assert_eq!(
        events.first(),
        Some(&SetupEvent::ContainerRemoved {
            containers: Vec::new(),
            venv: true,
        })
    );
    assert!(matches!(
        events.get(1),
        Some(SetupEvent::ContainerImage { .. })
    ));
    assert!(events.contains(&SetupEvent::ContainerVenv {
        volume: "odhive-odoo-shop-venv".into(),
        python: "3.12".into()
    }));
    let seen = server.await.expect("server");
    let build = seen
        .iter()
        .find(|s| s.line.starts_with("POST /v1.41/build"))
        .expect("a build");
    assert!(build.line.contains("&nocache=1 "), "{}", build.line);
    assert!(!p.dir().join(VENV_DIR).exists(), "no host venv");
}

#[tokio::test]
async fn a_rebuild_of_a_native_project_is_refused_before_anything() {
    let mut f = fixture();
    let mut p = create_project(&mut f.cfg, &f.ws, &new_project("shop")).expect("create");
    let mut opts = EnvOptions::from_env();
    opts.rebuild_image = true;
    let mut events = Vec::new();
    let e = setup_env(&f.cfg, &mut p, &opts, |e| events.push(e))
        .await
        .expect_err("native");
    assert!(
        matches!(&e, SetupError::NotInContainer(n) if n == "shop"),
        "{e}"
    );
    assert!(events.is_empty());
    assert!(!p.dir().join(VENV_DIR).exists());
}

// ------------------------------------------------------- Odoo in a container

#[test]
fn a_project_created_in_a_container_needs_containers_on_and_no_python() {
    let mut f = fixture();
    let mut new = new_project("shop");
    new.odoo_container = true;
    // Off: refused from the setting alone, nothing made.
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &new),
        Err(SetupError::Container(
            crate::container::ContainerError::Disabled
        ))
    ));
    assert!(!f.ws.projects_dir().join("shop").exists());
    assert!(f.cfg.projects.is_empty());

    f.cfg.containers.enabled = true;
    let mut with_python = new.clone();
    with_python.python = Some(python3());
    assert!(matches!(
        create_project(&mut f.cfg, &f.ws, &with_python),
        Err(SetupError::Project(ProjectError::PythonInContainer))
    ));
    assert!(!f.ws.projects_dir().join("shop").exists());

    let p = create_project(&mut f.cfg, &f.ws, &new).expect("create");
    assert!(p.config.odoo.container);
    assert!(ProjectConfig::load(p.dir()).expect("load").odoo.container);
    assert_eq!(
        container_image(&f.cfg, &p).expect("image").python_label(),
        "3.12"
    );
    // Native stays the default.
    let native = create_project(&mut f.cfg, &f.ws, &new_project("plain")).expect("create");
    assert!(!native.config.odoo.container);
}

const LIST: &str = "GET /v1.41/containers/json?all=1&filters=";

fn removal_script(volume: bool) -> Vec<(String, String)> {
    use crate::container::fake::step;
    let mut script = vec![
        step("GET /v1.41/_ping", "200 OK", "OK"),
        step(LIST, "200 OK", "[]"),
        step(LIST, "200 OK", "[]"),
    ];
    if volume {
        let labels = r#"{"Name":"odhive-odoo-shop-venv","Labels":{"io.odhive.managed":"true","io.odhive.role":"odoo","io.odhive.project":"shop","io.odhive.odoo-major":"19","io.odhive.python":"3.12"}}"#;
        script.push(step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "200 OK",
            labels,
        ));
        script.push(step(
            "DELETE /v1.41/volumes/odhive-odoo-shop-venv",
            "204 No Content",
            "",
        ));
    } else {
        script.push(step(
            "GET /v1.41/volumes/odhive-odoo-shop-venv",
            "404 Not Found",
            r#"{"message":"no such volume"}"#,
        ));
    }
    script
}

#[tokio::test]
async fn switching_to_a_container_removes_an_old_venv_volume_and_drops_python() {
    use crate::container::fake::engine_with;

    let mut f = fixture();
    let mut new = new_project("shop");
    new.python = Some(python3());
    let mut p = create_project(&mut f.cfg, &f.ws, &new).expect("create");
    fs::create_dir(p.dir().join(VENV_DIR)).expect("host venv");

    // Containers off: refused, nothing saved, no engine.
    assert!(matches!(
        switch_odoo_runtime(&f.cfg, &mut p, true).await,
        Err(SetupError::Container(
            crate::container::ContainerError::Disabled
        ))
    ));
    assert!(!ProjectConfig::load(p.dir()).expect("load").odoo.container);

    let (dir, _engine, server) = engine_with(removal_script(true));
    f.cfg.containers.enabled = true;
    f.cfg.containers.socket = Some(dir.path().join("engine.sock"));
    let s = switch_odoo_runtime(&f.cfg, &mut p, true)
        .await
        .expect("switch");
    assert_eq!(
        s,
        RuntimeSwitch {
            changed: true,
            containers: Vec::new(),
            venv_removed: true,
            python_cleared: Some(python3()),
            engine_skipped: false,
        }
    );
    let saved = ProjectConfig::load(p.dir()).expect("load");
    assert!(saved.odoo.container && saved.python.is_none());
    assert_eq!(saved, p.config);
    assert!(p.dir().join(VENV_DIR).is_dir(), "the host venv is kept");
    assert_eq!(server.await.expect("server").len(), 5);

    // Asking again changes nothing and does not contact the engine.
    f.cfg.containers.socket = Some(dir.path().join("gone.sock"));
    let again = switch_odoo_runtime(&f.cfg, &mut p, true)
        .await
        .expect("again");
    assert_eq!(again, RuntimeSwitch::default());
}

#[tokio::test]
async fn switching_back_to_this_machine_removes_the_container_side() {
    use crate::container::fake::engine_with;

    let mut f = fixture();
    let mut p = container_project(&mut f);
    let (dir, _engine, server) = engine_with(removal_script(false));
    f.cfg.containers.enabled = true;
    f.cfg.containers.socket = Some(dir.path().join("engine.sock"));
    let s = switch_odoo_runtime(&f.cfg, &mut p, false)
        .await
        .expect("switch");
    assert!(s.changed && !s.venv_removed && !s.engine_skipped && s.python_cleared.is_none());
    assert!(!ProjectConfig::load(p.dir()).expect("load").odoo.container);
    assert_eq!(server.await.expect("server").len(), 4);
}

#[tokio::test]
async fn switching_back_while_containers_are_off_leaves_the_engine_alone() {
    let mut f = fixture();
    let mut p = container_project(&mut f);
    assert!(!f.cfg.containers.enabled);
    f.cfg.containers.socket = Some(f.base.join("never.sock"));
    let s = switch_odoo_runtime(&f.cfg, &mut p, false)
        .await
        .expect("switch");
    assert!(s.changed && s.engine_skipped);
    assert!(!ProjectConfig::load(p.dir()).expect("load").odoo.container);
    assert!(!f.base.join("never.sock").exists());
}
