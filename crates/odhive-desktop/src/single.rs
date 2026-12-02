//! One app at a time. The first app holds an exclusive lock on
//! `<data dir>/desktop/app.lock` and listens on the socket `show.sock`
//! next to it (the folder is `0700`, so only this user can connect). A
//! second launch finds the lock taken, connects to the socket — which
//! brings the open window to the front — and ends.
//!
//! Not `tauri-plugin-single-instance`: it pulls zbus 5, whose `zvariant`,
//! `zbus_names` and `zvariant_derive` RustSec marks unmaintained
//! (RUSTSEC-2026-0370/0371/0372, no fixed version yet).

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager as _, Runtime};

/// Folder (in OdHive's data folder) holding the lock and the socket.
pub const DIR_NAME: &str = "desktop";
const LOCK_NAME: &str = "app.lock";
const SOCKET_NAME: &str = "show.sock";

/// How long a second launch keeps trying to reach the first one (it may
/// just be starting, or ending for an update).
pub const WAIT: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(100);

/// What a launch found.
#[derive(Debug)]
pub enum Claim {
    /// No other app: this one goes on.
    First(Guard),
    /// Another app is open and was asked to show its window.
    Shown,
    /// Another app holds the lock but didn't answer.
    Busy,
}

/// Held by the first app for as long as it runs.
#[derive(Debug)]
pub struct Guard {
    lock: File,
    socket: PathBuf,
    listener: UnixListener,
}

/// Takes the lock in `dir` (created `0700`), or asks the app holding it to
/// show its window.
pub fn claim(dir: &Path) -> io::Result<Claim> {
    crate::private_dir::ensure(dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        // Never a link.
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(LOCK_NAME))?;
    let socket = dir.join(SOCKET_NAME);
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return listen(lock, socket).map(Claim::First),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
        if show_other(&socket).is_ok() {
            return Ok(Claim::Shown);
        }
        if start.elapsed() >= WAIT {
            return Ok(Claim::Busy);
        }
        std::thread::sleep(RETRY);
    }
}

/// Listens on `socket`, replacing a socket left by an app that ended.
fn listen(lock: File, socket: PathBuf) -> io::Result<Guard> {
    match std::fs::symlink_metadata(&socket) {
        Ok(meta) if meta.file_type().is_socket() => std::fs::remove_file(&socket)?,
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} is not a socket",
                socket.display()
            )));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(&socket)?;
    Ok(Guard {
        lock,
        socket,
        listener,
    })
}

/// Asks the app listening on `socket` to show its window.
fn show_other(socket: &Path) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(RETRY))?;
    // The connection itself is the request; the text is for people.
    let _ = stream.write_all(b"show\n");
    Ok(())
}

impl Guard {
    /// Calls `show` for every later launch, on a thread, until the app ends.
    pub fn serve(&self, show: impl Fn() + Send + 'static) -> io::Result<()> {
        let listener = self.listener.try_clone()?;
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    // Nothing is read: a connection only means "show".
                    Ok(_) => show(),
                    Err(e) => eprintln!("odhive-desktop: {e}"),
                }
            }
        });
        Ok(())
    }

    /// Gives way to the next app: later launches no longer find this one.
    pub fn release(self) {
        let _ = std::fs::remove_file(&self.socket);
        let _ = self.lock.unlock();
    }
}

/// The guard, kept by the app until it restarts.
pub struct Held(pub Mutex<Option<Guard>>);

/// Before a restart: the new app must not find this one and end.
pub fn release<R: Runtime>(app: &AppHandle<R>) {
    if let Some(held) = app.try_state::<Held>()
        && let Some(guard) = held.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        guard.release();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn a_second_launch_shows_the_first_window_and_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(DIR_NAME);
        let Claim::First(guard) = claim(&dir).unwrap() else {
            panic!("the first launch goes on");
        };
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let (shown, seen) = channel();
        guard.serve(move || shown.send(()).unwrap()).unwrap();

        assert!(matches!(claim(&dir).unwrap(), Claim::Shown));
        seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(claim(&dir).unwrap(), Claim::Shown));
        seen.recv_timeout(Duration::from_secs(5)).unwrap();

        // Released (before a restart): the next launch is the first.
        guard.release();
        assert!(matches!(claim(&dir).unwrap(), Claim::First(_)));
    }

    #[test]
    fn a_socket_left_by_an_ended_app_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(DIR_NAME);
        let Claim::First(guard) = claim(&dir).unwrap() else {
            panic!("first");
        };
        // Ended without cleaning up: the lock goes with the process, the
        // socket file stays.
        drop(guard);
        assert!(dir.join(SOCKET_NAME).exists());
        let Claim::First(again) = claim(&dir).unwrap() else {
            panic!("the stale socket is not another app");
        };
        let (shown, seen) = channel();
        again.serve(move || shown.send(()).unwrap()).unwrap();
        let mut stream = UnixStream::connect(dir.join(SOCKET_NAME)).unwrap();
        seen.recv_timeout(Duration::from_secs(5)).unwrap();
        // Nothing is ever written back.
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut buf = [0; 8];
        assert!(!matches!(stream.read(&mut buf), Ok(n) if n > 0));
    }

    #[test]
    fn a_held_lock_with_no_answer_is_busy_not_first() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(DIR_NAME);
        let Claim::First(guard) = claim(&dir).unwrap() else {
            panic!("first");
        };
        // Lock still held, socket gone (an app ending for an update).
        std::fs::remove_file(dir.join(SOCKET_NAME)).unwrap();
        let start = Instant::now();
        assert!(matches!(claim(&dir).unwrap(), Claim::Busy));
        assert!(start.elapsed() >= WAIT);
        drop(guard);
    }

    #[test]
    fn links_and_other_files_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(DIR_NAME);
        crate::private_dir::ensure(&dir).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("elsewhere"), dir.join(LOCK_NAME)).unwrap();
        assert!(claim(&dir).is_err());
        assert!(!tmp.path().join("elsewhere").exists());

        std::fs::remove_file(dir.join(LOCK_NAME)).unwrap();
        std::fs::write(dir.join(SOCKET_NAME), "not a socket").unwrap();
        assert!(claim(&dir).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join(SOCKET_NAME)).unwrap(),
            "not a socket"
        );
    }
}
