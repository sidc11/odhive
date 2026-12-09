use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;
use crate::container::fake::{engine_with, step};

#[test]
fn the_relay_runs_python3_on_the_relay_port_and_the_mounted_socket() {
    let s = relay_spec();
    assert_eq!(s.argv[0], "python3");
    assert_eq!(s.argv[1], "-c");
    assert_eq!(s.argv[2], RELAY_SCRIPT);
    assert_eq!(s.argv[3], RELAY_PORT.to_string());
    assert_eq!(s.argv[4], "/odhive/data/odhive-mail.sock");
    assert_eq!(s.user, None, "the container's own user");
    crate::container::exec::check_spec(&s).unwrap();
}

#[test]
fn the_relay_listens_on_the_containers_loopback_only() {
    assert!(RELAY_SCRIPT.contains(r#"srv.bind(("127.0.0.1", port))"#));
    assert!(!RELAY_SCRIPT.contains("0.0.0.0"));
    assert!(
        !RELAY_SCRIPT.contains("import os"),
        "no process or file calls"
    );
    assert!(!RELAY_SCRIPT.contains(['\r', '\0']));
}

fn python3() -> Option<()> {
    match Command::new("python3").arg("-V").output() {
        Ok(o) if o.status.success() => Some(()),
        _ => {
            eprintln!("python3 not found: skipped");
            None
        }
    }
}

#[test]
fn the_relay_script_is_valid_python() {
    let Some(()) = python3() else { return };
    let out = Command::new("python3")
        .args([
            "-c",
            "import sys; compile(sys.argv[1], 'relay', 'exec')",
            RELAY_SCRIPT,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

struct Relay(Child);

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn connect(port: u16) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
            Ok(s) => return s,
            Err(e) => {
                assert!(Instant::now() < deadline, "relay not listening: {e}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// The script itself (as the container runs it) copies a conversation to
/// the Unix socket and back.
#[test]
fn the_relay_copies_both_ways_to_the_socket() {
    let Some(()) = python3() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("odhive-mail.sock");
    let upstream = UnixListener::bind(&sock).unwrap();
    let port = free_port();
    let _relay = Relay(
        Command::new("python3")
            .args(["-c", RELAY_SCRIPT, &port.to_string()])
            .arg(&sock)
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let server = std::thread::spawn(move || {
        let (mut s, _) = upstream.accept().unwrap();
        s.write_all(b"220 catcher\r\n").unwrap();
        let mut line = String::new();
        BufReader::new(s.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        s.write_all(format!("250 got {line}").as_bytes()).unwrap();
        line
    });
    let mut c = connect(port);
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut rd = BufReader::new(c.try_clone().unwrap());
    let mut greeting = String::new();
    rd.read_line(&mut greeting).unwrap();
    assert_eq!(greeting, "220 catcher\r\n");
    c.write_all(b"EHLO odoo\r\n").unwrap();
    let mut reply = String::new();
    rd.read_line(&mut reply).unwrap();
    assert_eq!(reply, "250 got EHLO odoo\r\n");
    assert_eq!(server.join().unwrap(), "EHLO odoo\r\n");
    // The catcher closing ends the client's connection too.
    let mut rest = String::new();
    assert_eq!(rd.read_line(&mut rest).unwrap(), 0, "{rest:?}");
}

#[test]
fn without_the_socket_the_relay_closes_the_connection() {
    let Some(()) = python3() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let _relay = Relay(
        Command::new("python3")
            .args(["-c", RELAY_SCRIPT, &port.to_string()])
            .arg(tmp.path().join("missing.sock"))
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let c = connect(port);
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut line = String::new();
    assert_eq!(BufReader::new(c).read_line(&mut line).unwrap(), 0);
}

#[tokio::test]
async fn start_relay_creates_and_starts_a_detached_exec() {
    let (_d, engine, server) = engine_with(vec![
        step(
            "POST /v1.41/containers/c0ffee/exec",
            "201 Created",
            r#"{"Id":"abc123"}"#,
        ),
        step("POST /v1.41/exec/abc123/start", "200 OK", ""),
    ]);
    start_relay(&engine, "c0ffee").await.unwrap();
    let seen = server.await.unwrap();
    let create: Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(create["Cmd"], json!(relay_spec().argv));
    assert_eq!(create["AttachStdout"], false);
    assert_eq!(create.get("User"), None);
    let start: Value = serde_json::from_str(&seen[1].body).unwrap();
    assert_eq!(start["Detach"], true);
}

#[tokio::test]
async fn an_exec_id_that_is_not_hex_is_not_started() {
    let (_d, engine, server) = engine_with(vec![step(
        "POST /v1.41/containers/c0ffee/exec",
        "201 Created",
        r#"{"Id":"../containers/x"}"#,
    )]);
    let e = start_relay(&engine, "c0ffee").await.unwrap_err();
    assert!(matches!(e, ContainerError::BadResponse(_)), "{e}");
    assert_eq!(server.await.unwrap().len(), 1);
}
