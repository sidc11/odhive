//! The mail relay inside an instance container on a rootless engine (24.2).
//!
//! A rootless engine's `host.containers.internal` is this machine's LAN
//! address, and nothing on this machine may be listened on for it. So the
//! project's mail catcher listens on a Unix socket in the project's data
//! folder ([`crate::mail::gateway::relay_socket`]), which only the project's
//! containers have mounted, and [`start_relay`] runs [`RELAY_SCRIPT`] in the
//! instance container: it listens on `127.0.0.1:`[`RELAY_PORT`] of the
//! container's own network namespace (where `odoo.conf` sends Odoo's mail)
//! and copies each connection to the socket and back. Nothing is opened on
//! any network; the SMTP conversation and its checks stay the catcher's.
//!
//! The relay is Python's standard library only (the image's `python3`), an
//! argument list run through the engine's exec API (no shell), as the
//! container's user; it ends with the container.

use super::DATA_TARGET;
use crate::container::exec::{ExecSpec, spawn_detached};
use crate::container::{ContainerError, Engine};
use crate::mail::gateway::{MAIL_SOCKET, RELAY_PORT};

/// The relay: `python3 -c RELAY_SCRIPT <port> <socket>`.
pub const RELAY_SCRIPT: &str = r#"
import socket, sys, threading
port, path = int(sys.argv[1]), sys.argv[2]
srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", port))
srv.listen(16)
slots = threading.BoundedSemaphore(16)

def pipe(a, b):
    try:
        while True:
            data = a.recv(65536)
            if not data:
                break
            b.sendall(data)
    except OSError:
        pass
    finally:
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

def serve(conn):
    try:
        up = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            up.connect(path)
        except OSError:
            up.close()
            return
        back = threading.Thread(target=pipe, args=(up, conn), daemon=True)
        back.start()
        pipe(conn, up)
        back.join()
        up.close()
    finally:
        conn.close()
        slots.release()

while True:
    conn, _ = srv.accept()
    slots.acquire()
    threading.Thread(target=serve, args=(conn,), daemon=True).start()
"#;

/// The catcher's socket as the container sees it (the data folder mount).
#[must_use]
pub fn socket_target() -> String {
    format!("{DATA_TARGET}/{MAIL_SOCKET}")
}

/// What [`start_relay`] runs in the container.
#[must_use]
pub fn relay_spec() -> ExecSpec {
    ExecSpec {
        argv: vec![
            "python3".to_owned(),
            "-c".to_owned(),
            RELAY_SCRIPT.to_owned(),
            RELAY_PORT.to_string(),
            socket_target(),
        ],
        env: Vec::new(),
        user: None,
    }
}

/// Starts the relay in the running instance container `id` (OdHive's, as
/// [`super::instance::start_instance`] returned it) and returns at once.
///
/// # Errors
/// Engine errors.
pub async fn start_relay(engine: &Engine, id: &str) -> Result<(), ContainerError> {
    spawn_detached(engine, id, &relay_spec()).await
}

#[cfg(test)]
mod tests;
