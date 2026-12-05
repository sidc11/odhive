use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::container::fake::{Seen, engine_with, held, step};
use crate::container::odoo::check_safe;
use crate::container::odoo::instance::tests::{
    INSPECT, create_steps, inspected, launch as launch_spec, log_reply, spec as container_spec,
};
use crate::ports::{AllocOptions, PortOwner, PortRegistry, Reservation};
use crate::supervisor::{self, Event, Status, Stream, SuperviseOptions, Supervised};

const WAIT: Duration = Duration::from_secs(10);
const WAIT_CALL: &str = "POST /v1.41/containers/c0ffee/wait";
const DELETE: &str = "DELETE /v1.41/containers/c0ffee";

/// Ports from a range no other test of this crate uses (integration tests
/// use 12000–14500 and 31000).
fn reserve(reg: &PortRegistry, base: u16) -> Reservation {
    reg.allocate(
        PortOwner::new("shop", "main"),
        None,
        None,
        &AllocOptions {
            http_start: base,
            gevent_start: base + 50,
            scan: 40,
        },
    )
    .expect("allocate")
}

fn in_container(engine: crate::container::Engine) -> LaunchSpec {
    let mut s = launch_spec();
    s.container = Some(ContainerLaunch {
        engine,
        spec: container_spec(),
    });
    s
}

/// Everything up to a running container.
fn start_steps() -> Vec<(String, String)> {
    let mut script = vec![step(INSPECT, "404 Not Found", "{}")];
    script.extend(create_steps());
    script.extend([
        step(INSPECT, "200 OK", &inspected("created")),
        step("POST /v1.41/containers/c0ffee/start", "204 No Content", ""),
        step(INSPECT, "200 OK", &inspected("running")),
    ]);
    script
}

/// Logs read back and the container removed.
fn finish_steps(lines: &[&str]) -> Vec<(String, String)> {
    vec![
        step(INSPECT, "200 OK", &inspected("exited")),
        (
            "GET /v1.41/containers/c0ffee/logs?stdout=1&stderr=1&timestamps=1&tail=20".into(),
            log_reply(lines),
        ),
        step(INSPECT, "200 OK", &inspected("exited")),
        step(DELETE, "204 No Content", ""),
    ]
}

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Event>>>);

impl Events {
    fn sink(&self) -> impl FnMut(Event) + Send + 'static {
        let events = self.0.clone();
        move |e| events.lock().expect("lock").push(e)
    }

    fn all(&self) -> Vec<Event> {
        self.0.lock().expect("lock").clone()
    }
}

async fn until(sup: &Supervised, f: impl FnMut(&Status) -> bool) -> Status {
    tokio::time::timeout(WAIT, sup.wait_for(f))
        .await
        .expect("in time")
        .expect("supervisor alive")
}

/// Answers every connection like Odoo does, on `127.0.0.1:port`.
async fn odoo_answering(port: u16) -> tokio::task::JoinHandle<()> {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .expect("bind");
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n").await;
        }
    })
}

fn created(seen: &[Seen]) -> Value {
    let c = seen
        .iter()
        .find(|s| s.line.starts_with("POST /v1.41/containers/create"))
        .expect("created");
    serde_json::from_str(&c.body).expect("json")
}

#[tokio::test]
async fn a_container_that_exits_by_itself_is_crashed_with_its_last_lines() {
    let mut script = start_steps();
    script.push(step(WAIT_CALL, "200 OK", r#"{"StatusCode":1}"#));
    script.extend(finish_steps(&[
        "Traceback (most recent call last):",
        "boom",
    ]));
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let ports = reserve(&reg, 14_600);
    let http = ports.http();
    let events = Events::default();
    let opts = SuperviseOptions {
        once: vec!["-u".into(), "sale".into()],
        ..SuperviseOptions::default()
    };
    let sup = supervisor::start(in_container(engine), ports, opts, events.sink()).unwrap();
    let status = until(&sup, Status::is_terminal).await;
    let Status::Crashed { exit } = status else {
        panic!("{status:?}")
    };
    assert_eq!((exit.code, exit.signal), (Some(1), None));
    assert!(exit.tail.ends_with("boom"), "{}", exit.tail);

    let all = events.all();
    assert!(matches!(
        all.first(),
        Some(Event::Spawned { pid: 0, http_port, .. }) if *http_port == http
    ));
    assert!(
        all.iter()
            .any(|e| matches!(e, Event::Output { stream: Stream::Stderr, line } if line == "boom"))
    );

    let seen = server.await.unwrap();
    assert!(seen.last().unwrap().line.starts_with(DELETE), "removed");
    let body = created(&seen);
    check_safe(&body).unwrap();
    let cmd: Vec<&str> = body["Cmd"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(cmd.ends_with(&["-u", "sale"]), "{cmd:?}");
    assert!(cmd.contains(&"8069"), "Odoo's own port inside: {cmd:?}");
    assert_eq!(
        body["HostConfig"]["PortBindings"]["8069/tcp"][0]["HostPort"],
        http.to_string()
    );
    assert_eq!(
        body["HostConfig"]["PortBindings"]["8069/tcp"][0]["HostIp"],
        "127.0.0.1"
    );
    let env: Vec<&str> = body["Env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(env.contains(&"PYTHONUNBUFFERED=1"), "{env:?}");
}

#[tokio::test]
async fn a_stop_goes_through_the_engine_once_odoo_answers() {
    let reg = PortRegistry::new();
    let ports = reserve(&reg, 14_700);
    let odoo = odoo_answering(ports.http()).await;
    let mut script = start_steps();
    // The wait answers once the stop went through.
    script.push(held(WAIT_CALL, 3, "200 OK", r#"{"StatusCode":143}"#));
    script.extend([
        step(INSPECT, "200 OK", &inspected("running")),
        step(
            "POST /v1.41/containers/c0ffee/stop?t=15",
            "204 No Content",
            "",
        ),
        step(INSPECT, "200 OK", &inspected("exited")),
    ]);
    script.extend(finish_steps(&["odoo: Initiating shutdown"]));
    let (_d, engine, server) = engine_with(script);
    let events = Events::default();
    let sup = supervisor::start(
        in_container(engine),
        ports,
        SuperviseOptions::default(),
        events.sink(),
    )
    .unwrap();
    assert_eq!(
        until(&sup, |s| matches!(s, Status::Running { .. })).await,
        Status::Running { pid: 0 }
    );
    let status = tokio::time::timeout(WAIT, sup.stop())
        .await
        .unwrap()
        .unwrap();
    let Status::Stopped { exit } = status else {
        panic!("{status:?}")
    };
    assert_eq!((exit.code, exit.signal), (None, Some(15)));
    assert_eq!(exit.tail, "odoo: Initiating shutdown");
    assert!(events.all().iter().any(|e| matches!(
        e,
        Event::Status {
            status: Status::Stopping { pid: 0 }
        }
    )));
    let seen = server.await.unwrap();
    assert!(seen.last().unwrap().line.starts_with(DELETE));
    odoo.abort();
}

#[tokio::test]
async fn a_container_that_will_not_start_fails_to_start() {
    let mut script = vec![step(INSPECT, "404 Not Found", "{}")];
    script.extend(create_steps());
    script.extend([
        step(INSPECT, "200 OK", &inspected("created")),
        step(
            "POST /v1.41/containers/c0ffee/start",
            "500 Internal Server Error",
            r#"{"message":"port is already allocated"}"#,
        ),
        step(INSPECT, "200 OK", &inspected("created")),
        step(DELETE, "204 No Content", ""),
    ]);
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let events = Events::default();
    let sup = supervisor::start(
        in_container(engine),
        reserve(&reg, 14_800),
        SuperviseOptions::default(),
        events.sink(),
    )
    .unwrap();
    let status = until(&sup, Status::is_terminal).await;
    assert!(
        matches!(&status, Status::FailedToStart { error } if error.contains("already allocated")),
        "{status:?}"
    );
    assert!(
        !events
            .all()
            .iter()
            .any(|e| matches!(e, Event::Spawned { .. })),
        "nothing spawned"
    );
    assert_eq!(sup.shutdown().await.unwrap(), status);
    server.await.unwrap();
}

#[tokio::test]
async fn dropping_the_supervisor_removes_its_container() {
    let mut script = start_steps();
    // Never answered before the container is removed.
    script.push(held(WAIT_CALL, 99, "200 OK", r#"{"StatusCode":137}"#));
    script.extend([
        // remove of a running container: get, stop (get, stop, get), delete
        step(INSPECT, "200 OK", &inspected("running")),
        step(INSPECT, "200 OK", &inspected("running")),
        step(
            "POST /v1.41/containers/c0ffee/stop?t=30",
            "204 No Content",
            "",
        ),
        step(INSPECT, "200 OK", &inspected("exited")),
        step(DELETE, "204 No Content", ""),
    ]);
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let events = Events::default();
    let sup = supervisor::start(
        in_container(engine),
        reserve(&reg, 14_900),
        SuperviseOptions::default(),
        events.sink(),
    )
    .unwrap();
    tokio::time::timeout(WAIT, async {
        while !events
            .all()
            .iter()
            .any(|e| matches!(e, Event::Spawned { .. }))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // Let the wait call reach the engine.
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(sup);
    let seen = tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
    assert!(seen.last().unwrap().line.starts_with(DELETE), "removed");
}

#[tokio::test]
async fn readiness_needs_an_answer_from_behind_the_publish() {
    // Nothing listens.
    let free = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = free.local_addr().unwrap();
    drop(free);
    assert!(!answers_http(addr).await);

    // A publish with nothing behind it: accepted, then closed.
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr: SocketAddr = l.local_addr().unwrap();
    let closer = tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            drop(s);
        }
    });
    assert!(!answers_http(addr).await);
    closer.abort();

    // Odoo answering.
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let odoo = odoo_answering(port).await;
    assert!(answers_http(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await);
    odoo.abort();
}

#[tokio::test]
async fn each_start_gets_its_ports_command_and_env() {
    let (_d, engine, _server) = engine_with(Vec::new());
    let mut l = ContainerLaunch {
        engine,
        spec: container_spec(),
    };
    let mut s = launch_spec();
    s.env.0.insert("PYTHONUNBUFFERED".into(), "0".into());
    s.env.0.insert("STAGE".into(), "x".into());
    let c = start_spec(&l, &s, 9000, 9001, &["-i".into(), "crm".into()]).unwrap();
    assert_eq!(c.ports, Some((9000, 9001)));
    assert_eq!(
        c.cmd.first().map(String::as_str),
        Some("/odhive/venv/bin/python")
    );
    assert!(c.cmd.ends_with(&["-i".to_owned(), "crm".to_owned()]));
    assert_eq!(c.env["PYTHONUNBUFFERED"], "0", "the project's value wins");
    assert_eq!(c.env["STAGE"], "x");
    assert_eq!(c.env["ODOO_STAGE"], "dev", "the launch's own env stays");

    l.spec.instance = None;
    assert!(matches!(
        start_spec(&l, &s, 9000, 9001, &[]),
        Err(ContainerError::Invalid(_))
    ));
    s.extra_args = vec!["--http-port=1".into()];
    l.spec = container_spec();
    assert!(
        start_spec(&l, &s, 9000, 9001, &[]).is_err(),
        "managed option"
    );
}

async fn spawned(events: &Events, n: usize) {
    tokio::time::timeout(WAIT, async {
        while events
            .all()
            .iter()
            .filter(|e| matches!(e, Event::Spawned { .. }))
            .count()
            < n
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // Let the wait call reach the engine.
    tokio::time::sleep(Duration::from_millis(150)).await;
}

fn stop_steps(wait_code: i64) -> Vec<(String, String)> {
    vec![
        held(
            WAIT_CALL,
            3,
            "200 OK",
            &format!(r#"{{"StatusCode":{wait_code}}}"#),
        ),
        step(INSPECT, "200 OK", &inspected("running")),
        step(
            "POST /v1.41/containers/c0ffee/stop?t=15",
            "204 No Content",
            "",
        ),
        step(INSPECT, "200 OK", &inspected("exited")),
    ]
}

#[tokio::test]
async fn a_restart_replaces_the_container_with_the_one_off_arguments() {
    let mut script = start_steps();
    script.extend(stop_steps(143));
    script.extend(finish_steps(&["first"]));
    script.extend(start_steps());
    script.extend(stop_steps(0));
    script.extend(finish_steps(&["second"]));
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let events = Events::default();
    let sup = supervisor::start(
        in_container(engine),
        reserve(&reg, 14_950),
        SuperviseOptions::default(),
        events.sink(),
    )
    .unwrap();
    spawned(&events, 1).await;
    let pid = tokio::time::timeout(WAIT, sup.restart_with(vec!["-u".into(), "web".into()]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pid, 0);
    spawned(&events, 2).await;
    let status = tokio::time::timeout(WAIT, sup.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(status, Status::Stopped { .. }), "{status:?}");

    let seen = server.await.unwrap();
    let creates: Vec<Value> = seen
        .iter()
        .filter(|s| s.line.starts_with("POST /v1.41/containers/create"))
        .map(|s| serde_json::from_str(&s.body).unwrap())
        .collect();
    assert_eq!(creates.len(), 2);
    let last = |v: &Value| {
        v["Cmd"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .take(2)
            .map(|a| a.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_ne!(last(&creates[0]), ["web", "-u"]);
    assert_eq!(
        last(&creates[1]),
        ["web", "-u"],
        "only the restart has them"
    );
}
