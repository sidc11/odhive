use std::path::{Path, PathBuf};

use super::*;
use crate::project::Instance;
use crate::supervisor::Stream;

fn project() -> ProjectConfig {
    let mut p = ProjectConfig::new("shop", "odoo-19.0");
    p.env.0.insert("PGHOST".into(), "localhost".into());
    let mut test = Instance::new("test");
    test.http_port = Some(9069);
    test.db = Some("shop_tests".into());
    test.workers = 2;
    test.extra_args = vec!["--dev=xml".into()];
    test.sql_log = true;
    test.env.0.insert("PGHOST".into(), "/run/pg-test".into());
    test.env.0.insert("STAGE".into(), "test".into());
    p.instances.push(test);
    p
}

fn plan(p: &ProjectConfig, id: &str) -> Result<InstancePlan, ManagerError> {
    InstancePlan::for_instance(
        p,
        Path::new("/w/projects/shop"),
        id,
        PathBuf::from("/w/projects/shop/.venv/bin/python"),
        PathBuf::from("/w/sources/odoo-19.0/odoo-bin"),
        Some(PathBuf::from("/w/projects/shop/odoo.conf")),
    )
}

#[test]
fn plan_takes_ports_db_and_args_from_the_instance() {
    let p = project();
    let main = plan(&p, "main").expect("main");
    assert_eq!(main.owner, PortOwner::new("shop", "main"));
    assert_eq!(main.spec.db.as_deref(), Some("shop_main"));
    assert!(main.ports_automatic());
    assert_eq!(main.spec.workers, 0);
    assert!(main.spec.extra_args.is_empty());
    assert!(!main.spec.sql_log);

    let test = plan(&p, "test").expect("test");
    assert_eq!(test.http_port, Some(9069));
    assert!(!test.ports_automatic());
    assert_eq!(test.spec.db.as_deref(), Some("shop_tests"));
    assert_eq!(test.spec.workers, 2);
    assert_eq!(test.spec.extra_args, ["--dev=xml"]);
    assert!(test.spec.sql_log);
    assert_eq!(test.spec.cwd, Path::new("/w/projects/shop"));
    assert_eq!(
        test.spec.conf.as_deref(),
        Some(Path::new("/w/projects/shop/odoo.conf"))
    );
    assert_eq!(
        main.spec.env.0.get("PGHOST").map(String::as_str),
        Some("localhost")
    );
    assert_eq!(main.spec.env.0.len(), 1);
    // The instance's own variables win over the project's.
    assert_eq!(
        test.spec.env.0.get("PGHOST").map(String::as_str),
        Some("/run/pg-test")
    );
    assert_eq!(
        test.spec.env.0.get("STAGE").map(String::as_str),
        Some("test")
    );
}

#[test]
fn plan_rejects_unknown_instances_and_invalid_projects() {
    let p = project();
    assert!(matches!(
        plan(&p, "nope"),
        Err(ManagerError::UnknownInstance { instance, .. }) if instance == "nope"
    ));

    let mut bad = project();
    bad.instances[1].extra_args = vec!["--http-port=1234".into()];
    assert!(matches!(
        plan(&bad, "test"),
        Err(ManagerError::Project(ProjectError::ManagedOption { .. }))
    ));

    let mut clash = project();
    clash.instances[1].db = Some("shop_main".into());
    assert!(matches!(
        plan(&clash, "main"),
        Err(ManagerError::Project(ProjectError::DatabaseClash(_)))
    ));
}

#[test]
fn only_fully_automatic_ports_are_retried() {
    let p = project();
    let mut one = plan(&p, "main").expect("main");
    one.gevent_port = Some(9072);
    assert!(!one.ports_automatic());
}

#[test]
fn events_serialize_flat_with_the_instance() {
    let owner = PortOwner::new("shop", "main");
    let output = ManagerEvent {
        owner: owner.clone(),
        event: InstanceEvent::Supervisor(Event::Output {
            stream: Stream::Stderr,
            line: "hello".into(),
        }),
    };
    let json = serde_json::to_value(&output).expect("json");
    assert_eq!(json["project"], "shop");
    assert_eq!(json["instance"], "main");
    assert_eq!(json["event"], "output");
    assert_eq!(json["line"], "hello");

    let retry = ManagerEvent {
        owner: owner.clone(),
        event: InstanceEvent::Manager(Notice::PortRetry {
            http_port: 8069,
            gevent_port: 8072,
            exit: ExitInfo {
                code: Some(1),
                signal: None,
                port_in_use: true,
                tail: String::new(),
            },
        }),
    };
    let json = serde_json::to_value(&retry).expect("json");
    assert_eq!(json["event"], "port_retry");
    assert_eq!(json["http_port"], 8069);
    assert_eq!(json["exit"]["code"], 1);

    let missing = ManagerEvent {
        owner: owner.clone(),
        event: InstanceEvent::Manager(Notice::DependencyMissing {
            module: "ldap".into(),
            package: Some("python-ldap".into()),
            trust: Some(crate::autofix::Trust::Table),
            action: FixAction::GiveUp {
                reason: crate::autofix::GiveUp::Limit { max: 3 },
            },
        }),
    };
    let json = serde_json::to_value(&missing).expect("json");
    assert_eq!(
        json,
        serde_json::json!({
            "project": "shop",
            "instance": "main",
            "event": "dependency_missing",
            "module": "ldap",
            "package": "python-ldap",
            "trust": {"source": "table"},
            "action": {"kind": "give_up", "reason": {"reason": "limit", "max": 3}},
        })
    );

    let status = ManagerEvent {
        owner,
        event: InstanceEvent::Supervisor(Event::Status {
            status: Status::Running { pid: 42 },
        }),
    };
    let json = serde_json::to_value(&status).expect("json");
    assert_eq!(json["event"], "status");
    assert_eq!(json["status"]["state"], "running");
}

#[test]
fn info_and_recovery_serialize() {
    let info = InstanceInfo {
        owner: PortOwner::new("shop", "main"),
        http_port: Some(8069),
        gevent_port: Some(8072),
        db: Some("shop_main".into()),
        supervised: false,
        port_retried: false,
        port_changes: Vec::new(),
        status: Status::Running { pid: 7 },
        autofix: None,
        reload: None,
    };
    let json = serde_json::to_value(&info).expect("json");
    assert_eq!(json["project"], "shop");
    assert_eq!(json["supervised"], false);
    assert_eq!(json["status"]["state"], "running");
    assert!(json.get("autofix").is_none() && json.get("reload").is_none());

    let rec = Recovery::Stale {
        owner: PortOwner::new("shop", "main"),
        pid: 7,
        killed_leftovers: true,
    };
    let json = serde_json::to_value(&rec).expect("json");
    assert_eq!(json["result"], "stale");
    assert_eq!(json["instance"], "main");

    let stop = StopOutcome::Attached {
        stop: AttachedStop {
            already_gone: false,
            killed: true,
        },
    };
    let json = serde_json::to_value(&stop).expect("json");
    assert_eq!(json["kind"], "attached");
    assert_eq!(json["stop"]["killed"], true);
}

#[test]
fn a_crash_while_reload_watches_is_not_done() {
    use crate::project::ReloadMode;
    use crate::supervisor::ExitInfo;
    let exit = ExitInfo {
        code: Some(1),
        signal: None,
        port_in_use: false,
        tail: String::new(),
    };
    let mut info = InstanceInfo {
        owner: PortOwner::new("shop", "main"),
        http_port: None,
        gevent_port: None,
        db: None,
        supervised: true,
        port_retried: false,
        port_changes: Vec::new(),
        status: Status::Crashed { exit: exit.clone() },
        autofix: None,
        reload: Some(ReloadInfo {
            mode: ReloadMode::Auto,
            watching: true,
            pending_update: vec!["m1".into()],
        }),
    };
    assert!(!info.is_done());
    let json = serde_json::to_value(&info).expect("json");
    assert_eq!(
        json["reload"],
        serde_json::json!({"mode": "auto", "watching": true, "pending_update": ["m1"]})
    );
    info.status = Status::FailedToStart { error: "x".into() };
    assert!(!info.is_done());
    // A clean exit is the end, watched or not.
    info.status = Status::Stopped { exit };
    assert!(info.is_done());
    info.status = Status::Crashed {
        exit: ExitInfo {
            code: Some(1),
            signal: None,
            port_in_use: false,
            tail: String::new(),
        },
    };
    info.reload.as_mut().expect("reload").watching = false;
    assert!(info.is_done());
}

#[test]
fn reload_notices_serialize() {
    use crate::reload::Action;
    let n = Notice::Reload {
        action: Action::Update {
            modules: vec!["m1".into()],
        },
        files: vec!["/a/m1/views/x.xml".into()],
        file_count: 1,
        modules: vec!["m1".into()],
    };
    assert_eq!(
        serde_json::to_value(&n).expect("json"),
        serde_json::json!({
            "event": "reload",
            "action": {"kind": "update", "modules": ["m1"]},
            "files": ["/a/m1/views/x.xml"],
            "file_count": 1,
            "modules": ["m1"],
        })
    );
    let n = Notice::ModuleAdded {
        module: "m9".into(),
    };
    assert_eq!(
        serde_json::to_value(&n).expect("json"),
        serde_json::json!({"event": "module_added", "module": "m9"})
    );
    let n = Notice::MailServersActive {
        database: "shop_main".into(),
        servers: vec![crate::db::MailServer {
            name: "Gmail".into(),
            host: Some("smtp.gmail.com".into()),
        }],
    };
    assert_eq!(
        serde_json::to_value(&n).expect("json"),
        serde_json::json!({
            "event": "mail_servers_active",
            "database": "shop_main",
            "servers": [{"name": "Gmail", "host": "smtp.gmail.com"}],
        })
    );
}

#[tokio::test]
async fn reported_notices_reach_subscribers() {
    let m = Manager::new(ManagerOptions::default());
    let mut rx = m.subscribe();
    let owner = PortOwner::new("shop", "main");
    m.report(
        &owner,
        Notice::MailServersActive {
            database: "shop_main".into(),
            servers: Vec::new(),
        },
    );
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("in time");
    let Some(crate::events::Delivery::Event(ev)) = got else {
        panic!("{got:?}");
    };
    assert_eq!(ev.owner, owner);
    assert!(matches!(
        ev.event,
        InstanceEvent::Manager(Notice::MailServersActive { .. })
    ));
}

#[tokio::test]
async fn unknown_instances_are_reported() {
    let m = Manager::new(ManagerOptions::default());
    let owner = PortOwner::new("shop", "main");
    assert!(m.get(&owner).is_none());
    assert!(m.list().is_empty());
    assert!(matches!(
        m.stop(&owner).await,
        Err(ManagerError::NotRunning(_))
    ));
    assert!(matches!(
        m.restart(&owner).await,
        Err(ManagerError::NotRunning(_))
    ));
    assert!(matches!(
        m.wait_for(&owner, |_| true).await,
        Err(ManagerError::NotRunning(_))
    ));
    assert!(m.recover().expect("no run dir").is_empty());
    assert!(m.shutdown().await.is_empty());
}

#[test]
fn empty_lists_left_out_of_json_read_back() {
    // API clients (the CLI) read what the service sends.
    let info = ReloadInfo {
        mode: crate::project::ReloadMode::Auto,
        watching: true,
        pending_update: Vec::new(),
    };
    let json = serde_json::to_string(&info).expect("serialize");
    assert!(!json.contains("pending_update"), "{json}");
    assert_eq!(
        serde_json::from_str::<ReloadInfo>(&json).expect("read back"),
        info
    );

    let notice = Notice::ReloadWatching {
        roots: vec![PathBuf::from("/addons")],
        modules: 1,
        unwatched: Vec::new(),
    };
    let json = serde_json::to_string(&notice).expect("serialize");
    assert!(!json.contains("unwatched"), "{json}");
    assert_eq!(
        serde_json::from_str::<Notice>(&json).expect("read back"),
        notice
    );
}

/// Smart Reload of an instance whose Odoo runs in a container: the watcher
/// stays on this machine, on the host addons folder, and the restart with
/// `-u <module>` replaces the container through the engine.
mod in_container {
    use std::fs;
    use std::time::Duration;

    use serde_json::Value;

    use super::*;
    use crate::container::fake::engine_with;
    use crate::container::odoo::instance::tests::spec as container_spec;
    use crate::events::Delivery;
    use crate::project::ReloadMode;
    use crate::reload::watch::WatchOptions;
    use crate::supervisor::container::tests::{removed_steps, start_steps, stop_steps};
    use crate::supervisor::{ContainerLaunch, Event};

    const WAIT: Duration = Duration::from_secs(20);

    async fn until(
        rx: &mut Subscription<ManagerEvent>,
        seen: &mut Vec<ManagerEvent>,
        mut done: impl FnMut(&[ManagerEvent]) -> bool,
    ) {
        let r = tokio::time::timeout(WAIT, async {
            while !done(seen) {
                match rx.recv().await.expect("bus open") {
                    Delivery::Event(e) => seen.push(e),
                    Delivery::Lagged { missed } => panic!("lagged by {missed}"),
                }
            }
        })
        .await;
        assert!(r.is_ok(), "timed out; events so far: {seen:#?}");
    }

    fn spawns(events: &[ManagerEvent]) -> usize {
        events
            .iter()
            .filter(|e| matches!(e.event, InstanceEvent::Supervisor(Event::Spawned { .. })))
            .count()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_edited_view_replaces_the_container_with_an_update_of_its_module() {
        let dir = tempfile::tempdir().expect("tempdir");
        let addons = dir.path().join("addons");
        let module = addons.join("m1");
        fs::create_dir_all(module.join("views")).expect("mkdir");
        fs::write(module.join("__manifest__.py"), "{'name': 'x'}").expect("manifest");
        fs::write(module.join("views/x.xml"), "<odoo/>").expect("view");
        fs::write(module.join("models.py"), "").expect("py");
        // Let the setup's writes pass before anything watches.
        tokio::time::sleep(Duration::from_millis(300)).await;

        let mut script = start_steps();
        script.extend(stop_steps(143, "first"));
        script.extend(removed_steps());
        script.extend(start_steps());
        script.extend(stop_steps(0, "second"));
        script.extend(removed_steps());
        let (_d, engine, server) = engine_with(script);

        let p = ProjectConfig::new("shop", "odoo-19.0");
        let mut plan = InstancePlan::for_instance(
            &p,
            dir.path(),
            "main",
            dir.path().join(".venv/bin/python"),
            dir.path().join("source/odoo-bin"),
            Some(dir.path().join("odoo.container.conf")),
        )
        .expect("plan");
        plan.logs_dir = None;
        plan.spec.container = Some(ContainerLaunch {
            engine,
            spec: container_spec(),
            mail_relay: false,
        });
        plan.reload = Some(Reload {
            mode: ReloadMode::Auto,
            roots: vec![addons.clone()],
            watch: WatchOptions {
                debounce: Duration::from_millis(150),
                max_delay: Duration::from_secs(2),
            },
        });
        let m = Manager::new(ManagerOptions {
            alloc: AllocOptions {
                http_start: 15_100,
                gevent_start: 15_150,
                scan: 40,
            },
            stop_timeout: Duration::from_secs(15),
            port_retry: false,
            ..ManagerOptions::default()
        });
        let mut rx = m.subscribe();
        let owner = PortOwner::new("shop", "main");
        m.start(plan).await.expect("start");
        let mut seen = Vec::new();
        until(&mut rx, &mut seen, |ev| {
            spawns(ev) == 1
                && ev.iter().any(|e| {
                    matches!(
                        e.event,
                        InstanceEvent::Manager(Notice::ReloadWatching { .. })
                    )
                })
        })
        .await;
        // The wait call reaches the engine.
        tokio::time::sleep(Duration::from_millis(300)).await;

        let view = module.join("views/x.xml");
        fs::write(&view, "<odoo><!-- changed --></odoo>").expect("write");
        until(&mut rx, &mut seen, |ev| spawns(ev) == 2).await;
        let action = seen.iter().find_map(|e| match &e.event {
            InstanceEvent::Manager(Notice::Reload { action, files, .. }) => {
                Some((action.clone(), files.clone()))
            }
            _ => None,
        });
        assert_eq!(
            action,
            Some((
                Action::Update {
                    modules: vec!["m1".into()]
                },
                vec![fs::canonicalize(&view).expect("canonical")]
            ))
        );
        let ports: Vec<u16> = seen
            .iter()
            .filter_map(|e| match &e.event {
                InstanceEvent::Supervisor(Event::Spawned { pid, http_port, .. }) => {
                    assert_eq!(*pid, 0, "no host process");
                    Some(*http_port)
                }
                _ => None,
            })
            .collect();
        assert_eq!(ports[0], ports[1], "the restart keeps the port");
        // Not running yet (nothing answers behind the publish): the update
        // stays pending until a container that has it runs.
        let info = m.get(&owner).expect("info");
        assert_eq!(
            info.reload.expect("reload").pending_update,
            ["m1".to_owned()]
        );
        // The wait call of the new container reaches the engine.
        tokio::time::sleep(Duration::from_millis(300)).await;

        m.shutdown().await;
        let seen = server.await.expect("engine");
        let creates: Vec<Vec<String>> = seen
            .iter()
            .filter(|s| s.line.starts_with("POST /v1.41/containers/create"))
            .map(|s| {
                let v: Value = serde_json::from_str(&s.body).expect("json");
                v["Cmd"]
                    .as_array()
                    .expect("cmd")
                    .iter()
                    .map(|a| a.as_str().expect("str").to_owned())
                    .collect()
            })
            .collect();
        assert_eq!(creates.len(), 2, "one container replaced by one");
        assert!(!creates[0].iter().any(|a| a == "-u"));
        assert_eq!(&creates[1][creates[1].len() - 2..], ["-u", "m1"]);
        assert!(
            creates[1][0].starts_with("/odhive/"),
            "the container's Python, not the host's: {:?}",
            creates[1]
        );
    }
}
