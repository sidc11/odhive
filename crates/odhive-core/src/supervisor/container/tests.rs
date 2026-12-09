use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::container::fake::{Seen, engine_with, held, held_raw, step};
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
        mail_relay: false,
    });
    s
}

/// Everything up to a running container.
pub(crate) fn start_steps() -> Vec<(String, String)> {
    let mut script = vec![step(INSPECT, "404 Not Found", "{}")];
    script.extend(create_steps());
    script.extend([
        step(INSPECT, "200 OK", &inspected("created")),
        step("POST /v1.41/containers/c0ffee/start", "204 No Content", ""),
        step(INSPECT, "200 OK", &inspected("running")),
    ]);
    script
}

const FOLLOW: &str = "GET /v1.41/containers/c0ffee/logs?follow=1&stdout=1&stderr=1 ";

/// The followed log, answered once `after` later steps were answered:
/// `(1 = stdout | 2 = stderr, line)` frames, chunked like Docker does.
fn follow_step(after: usize, lines: &[(u8, &str)]) -> (String, String) {
    let mut body = Vec::new();
    for (kind, text) in lines {
        let payload = format!("{text}\n");
        body.extend_from_slice(&[*kind, 0, 0, 0]);
        body.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
        body.extend_from_slice(payload.as_bytes());
    }
    let mut answer = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.multiplexed-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    if !body.is_empty() {
        answer.push_str(&format!("{:x}\r\n", body.len()));
        answer.push_str(&String::from_utf8(body).unwrap());
        answer.push_str("\r\n");
    }
    answer.push_str("0\r\n\r\n");
    held_raw(FOLLOW, after, answer)
}

/// The container removed after its log was followed.
pub(crate) fn removed_steps() -> Vec<(String, String)> {
    vec![
        step(INSPECT, "200 OK", &inspected("exited")),
        step(DELETE, "204 No Content", ""),
    ]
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
    script.push(follow_step(
        1,
        &[
            (2, "INFO odoo: Odoo version 19.0"),
            (1, "print from an addon"),
            (2, "Traceback (most recent call last):"),
            (2, "boom"),
        ],
    ));
    script.push(step(WAIT_CALL, "200 OK", r#"{"StatusCode":1}"#));
    script.extend(removed_steps());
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
    let output: Vec<(Stream, &str)> = all
        .iter()
        .filter_map(|e| match e {
            Event::Output { stream, line } => Some((*stream, line.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        output,
        [
            (Stream::Stderr, "INFO odoo: Odoo version 19.0"),
            (Stream::Stdout, "print from an addon"),
            (Stream::Stderr, "Traceback (most recent call last):"),
            (Stream::Stderr, "boom"),
        ],
        "each line once, with its stream"
    );

    let seen = server.await.unwrap();
    assert!(seen.last().unwrap().line.starts_with(DELETE), "removed");
    assert!(
        !seen.iter().any(|s| s.line.contains("tail=")),
        "followed lines are not read again"
    );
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
    // The follow and the wait answer once the stop went through.
    script.push(follow_step(3, &[(2, "odoo: Initiating shutdown")]));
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
    script.extend(removed_steps());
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
    script.push(follow_step(99, &[]));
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
        mail_relay: false,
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

pub(crate) fn stop_steps(wait_code: i64, line: &str) -> Vec<(String, String)> {
    vec![
        follow_step(3, &[(2, line)]),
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
    script.extend(stop_steps(143, "first"));
    script.extend(removed_steps());
    script.extend(start_steps());
    script.extend(stop_steps(0, "second"));
    script.extend(removed_steps());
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

/// A restart is not the end of the instance: between the old container
/// and the new one it is `stopping`, never `stopped` (a foreground
/// `odhive start` ends once every instance is stopped).
#[tokio::test]
async fn a_restart_never_reports_stopped_before_the_new_container() {
    let mut script = start_steps();
    script.extend(stop_steps(143, "first"));
    script.extend(removed_steps());
    script.extend(start_steps());
    script.extend(stop_steps(0, "second"));
    script.extend(removed_steps());
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let events = Events::default();
    let sup = supervisor::start(
        in_container(engine),
        reserve(&reg, 15_070),
        SuperviseOptions::default(),
        events.sink(),
    )
    .unwrap();
    spawned(&events, 1).await;
    tokio::time::timeout(WAIT, sup.restart())
        .await
        .unwrap()
        .unwrap();
    spawned(&events, 2).await;
    let status = tokio::time::timeout(WAIT, sup.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(status, Status::Stopped { .. }), "{status:?}");
    server.await.unwrap();

    let all = events.all();
    let second = all
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, Event::Spawned { .. }))
        .nth(1)
        .map(|(i, _)| i)
        .expect("two spawns");
    let before: Vec<&Status> = all[..second]
        .iter()
        .filter_map(|e| match e {
            Event::Status { status } => Some(status),
            _ => None,
        })
        .collect();
    assert!(
        before.iter().any(|s| matches!(s, Status::Stopping { .. })),
        "{before:?}"
    );
    assert!(
        !before
            .iter()
            .any(|s| matches!(s, Status::Stopped { .. } | Status::Crashed { .. })),
        "{before:?}"
    );
    // The last status is the shutdown's.
    assert!(
        all.iter()
            .rev()
            .find_map(|e| match e {
                Event::Status { status } => Some(status),
                _ => None,
            })
            .is_some_and(|s| matches!(s, Status::Stopped { .. })),
    );
}

#[tokio::test]
async fn without_a_follow_the_last_lines_are_read_at_the_exit() {
    let mut script = start_steps();
    script.push(step(
        FOLLOW,
        "500 Internal Server Error",
        r#"{"message":"logs are not available"}"#,
    ));
    script.push(step(WAIT_CALL, "200 OK", r#"{"StatusCode":3}"#));
    script.extend(finish_steps(&["read at the exit"]));
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let events = Events::default();
    let sup = supervisor::start(
        in_container(engine),
        reserve(&reg, 14_980),
        SuperviseOptions::default(),
        events.sink(),
    )
    .unwrap();
    let status = until(&sup, Status::is_terminal).await;
    let Status::Crashed { exit } = status else {
        panic!("{status:?}")
    };
    assert_eq!(exit.code, Some(3));
    assert_eq!(exit.tail, "read at the exit");
    assert!(events.all().iter().any(|e| matches!(
        e,
        Event::Output { stream: Stream::Stderr, line } if line == "read at the exit"
    )));
    let seen = server.await.unwrap();
    assert!(seen.iter().any(|s| s.line.contains("tail=20")));
    assert!(seen.last().unwrap().line.starts_with(DELETE), "removed");
}

#[tokio::test]
async fn a_followed_port_clash_is_flagged() {
    let mut script = start_steps();
    script.push(follow_step(
        1,
        &[(2, "OSError: [Errno 98] Address already in use")],
    ));
    script.push(step(WAIT_CALL, "200 OK", r#"{"StatusCode":1}"#));
    script.extend(removed_steps());
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let sup = supervisor::start(
        in_container(engine),
        reserve(&reg, 14_990),
        SuperviseOptions::default(),
        |_| {},
    )
    .unwrap();
    let status = until(&sup, Status::is_terminal).await;
    let Status::Crashed { exit } = status else {
        panic!("{status:?}")
    };
    assert!(exit.port_in_use);
    server.await.unwrap();
}

/// A start the engine refuses because the host port is still taken: the
/// container is created, its start fails, and it is removed again.
fn port_taken_steps(message: &str) -> Vec<(String, String)> {
    let mut script = vec![step(INSPECT, "404 Not Found", "{}")];
    script.extend(create_steps());
    script.extend([
        step(INSPECT, "200 OK", &inspected("created")),
        step(
            "POST /v1.41/containers/c0ffee/start",
            "500 Internal Server Error",
            &format!(r#"{{"message":"{message}"}}"#),
        ),
        step(INSPECT, "200 OK", &inspected("created")),
        step(DELETE, "204 No Content", ""),
    ]);
    script
}

#[tokio::test]
async fn a_restart_tries_again_while_the_old_publish_holds_the_port() {
    let mut script = start_steps();
    script.extend(stop_steps(143, "first"));
    script.extend(removed_steps());
    script.extend(port_taken_steps(
        "driver failed programming external connectivity: Bind for 127.0.0.1:15010 failed: port is already allocated",
    ));
    script.extend(port_taken_steps(
        "rootlessport listen tcp 127.0.0.1:15010: bind: address already in use",
    ));
    script.extend(start_steps());
    script.extend(stop_steps(0, "second"));
    script.extend(removed_steps());
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let ports = reserve(&reg, 15_010);
    let http = ports.http();
    let events = Events::default();
    let sup = supervisor::start(
        in_container(engine),
        ports,
        SuperviseOptions::default(),
        events.sink(),
    )
    .unwrap();
    spawned(&events, 1).await;
    let pid = tokio::time::timeout(WAIT, sup.restart_with(vec!["-u".into(), "sale".into()]))
        .await
        .unwrap()
        .expect("started on the third try");
    assert_eq!(pid, 0);
    spawned(&events, 2).await;
    let status = tokio::time::timeout(WAIT, sup.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(status, Status::Stopped { .. }), "{status:?}");

    let all = events.all();
    let spawns: Vec<u16> = all
        .iter()
        .filter_map(|e| match e {
            Event::Spawned { http_port, .. } => Some(*http_port),
            _ => None,
        })
        .collect();
    assert_eq!(spawns, [http, http], "same port after the restart");
    assert!(
        !all.iter().any(|e| matches!(
            e,
            Event::Status {
                status: Status::FailedToStart { .. }
            }
        )),
        "the tries in between are not reported"
    );
    let seen = server.await.unwrap();
    let creates: Vec<Value> = seen
        .iter()
        .filter(|s| s.line.starts_with("POST /v1.41/containers/create"))
        .map(|s| serde_json::from_str(&s.body).unwrap())
        .collect();
    assert_eq!(creates.len(), 4, "first start, two refused, then started");
    for c in &creates[1..] {
        let cmd: Vec<&str> = c["Cmd"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        assert_eq!(&cmd[cmd.len() - 2..], ["-u", "sale"], "every try has them");
    }
}

#[tokio::test]
async fn a_restart_gives_up_when_the_port_stays_taken() {
    let mut script = start_steps();
    script.extend(stop_steps(143, "first"));
    script.extend(removed_steps());
    for _ in 0..RESTART_TRIES {
        script.extend(port_taken_steps("port is already allocated"));
    }
    let (_d, engine, server) = engine_with(script);
    let reg = PortRegistry::new();
    let events = Events::default();
    let sup = supervisor::start(
        in_container(engine),
        reserve(&reg, 15_040),
        SuperviseOptions::default(),
        events.sink(),
    )
    .unwrap();
    spawned(&events, 1).await;
    let err = tokio::time::timeout(WAIT, sup.restart())
        .await
        .unwrap()
        .expect_err("port stays taken");
    assert!(err.to_string().contains("already allocated"), "{err}");
    assert!(
        matches!(sup.status(), Status::FailedToStart { error } if error.contains("already allocated"))
    );
    drop(sup);
    let seen = server.await.unwrap();
    let starts = seen
        .iter()
        .filter(|s| s.line.starts_with("POST /v1.41/containers/c0ffee/start"))
        .count();
    assert_eq!(starts, 1 + RESTART_TRIES as usize);
}

#[test]
fn only_a_taken_host_port_is_worth_another_try() {
    let api = |message: &str| ContainerError::Api {
        status: 500,
        message: message.into(),
    };
    assert!(host_port_taken(&api(
        "Bind for 127.0.0.1:8069 failed: port is already allocated"
    )));
    assert!(host_port_taken(&api(
        "rootlessport listen tcp 127.0.0.1:8069: bind: Address already in use"
    )));
    assert!(!host_port_taken(&api("no such image")));
    assert!(!host_port_taken(&ContainerError::Invalid(
        "port is already allocated".into()
    )));
}

const RELAY_EXEC: &str = "POST /v1.41/containers/c0ffee/exec";

#[tokio::test]
async fn a_relayed_launch_starts_the_mail_relay_in_the_new_container() {
    let mut script = start_steps();
    script.extend([
        step(RELAY_EXEC, "201 Created", r#"{"Id":"beef"}"#),
        step("POST /v1.41/exec/beef/start", "200 OK", ""),
    ]);
    let (_d, engine, server) = engine_with(script);
    let l = ContainerLaunch {
        engine,
        spec: container_spec(),
        mail_relay: true,
    };
    let mut r = launch(&l, &launch_spec(), 9000, 9001, &[]).await.unwrap();
    r.disarm();
    let seen = server.await.unwrap();
    let exec = seen
        .iter()
        .find(|s| s.line.starts_with(RELAY_EXEC))
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&exec.body).unwrap();
    assert_eq!(
        body["Cmd"],
        serde_json::json!(crate::container::odoo::relay::relay_spec().argv)
    );
}

#[tokio::test]
async fn a_relay_that_will_not_start_leaves_odoo_running() {
    let mut script = start_steps();
    script.push(step(
        RELAY_EXEC,
        "500 Internal Server Error",
        r#"{"message":"no"}"#,
    ));
    let (_d, engine, server) = engine_with(script);
    let l = ContainerLaunch {
        engine,
        spec: container_spec(),
        mail_relay: true,
    };
    let mut r = launch(&l, &launch_spec(), 9000, 9001, &[]).await.unwrap();
    assert!(r.container.is_running());
    r.disarm();
    server.await.unwrap();
}

#[tokio::test]
async fn without_the_relay_no_exec_is_made() {
    let (_d, engine, server) = engine_with(start_steps());
    let l = ContainerLaunch {
        engine,
        spec: container_spec(),
        mail_relay: false,
    };
    let mut r = launch(&l, &launch_spec(), 9000, 9001, &[]).await.unwrap();
    r.disarm();
    let seen = server.await.unwrap();
    assert!(seen.iter().all(|s| !s.line.contains("/exec")));
}
