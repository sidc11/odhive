//! A project's SMTP listener: `127.0.0.1`, plus where its containers reach
//! it ([`MailListener::add_gateways`]): the engine gateways (peers checked
//! against [`ContainerReach`]) or, on a rootless engine, a Unix socket in the
//! project's data folder (owner-only, served like the loopback socket); one
//! task per connection, the conversation itself in
//! [`super::smtp::Session`].
//!
//! Finished messages go to a [`MailSink`] (run on the blocking pool, since
//! keeping a message writes a file); the client gets `250` only once the sink
//! kept it. Nothing is ever sent anywhere else.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter};
use tokio::net::{TcpListener, TcpStream, UnixListener};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use super::gateway::ContainerReach;
use super::smtp::{
    Envelope, Limits, Output, REPLY_IDLE, REPLY_KEPT, REPLY_NOT_KEPT, REPLY_SHUTDOWN, Session,
};
use super::{IDLE_TIMEOUT_SECS, MAX_CONNECTIONS, MailSettings};
use crate::ports::MailReservation;

/// Where finished messages go.
pub trait MailSink: Send + Sync + 'static {
    /// Keeps one message. Runs on the blocking pool.
    ///
    /// # Errors
    /// Any error makes the client get a temporary refusal (`451`).
    fn deliver(&self, message: Envelope) -> io::Result<()>;
}

/// How a listener runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenerOptions {
    /// What one conversation accepts.
    pub limits: Limits,
    /// Connections handled at once; more wait for a free slot.
    pub max_connections: usize,
    /// A connection silent (or not reading replies) this long is closed.
    pub idle_timeout: Duration,
}

impl ListenerOptions {
    /// The options for a project's `[mail]` settings.
    #[must_use]
    pub fn from_settings(settings: &MailSettings) -> Self {
        Self {
            limits: Limits::from_settings(settings),
            max_connections: MAX_CONNECTIONS,
            idle_timeout: Duration::from_secs(IDLE_TIMEOUT_SECS),
        }
    }
}

/// A running listener. Dropping it (or [`MailListener::stop`]) closes the
/// listening socket and every open connection, and frees the port.
#[derive(Debug)]
pub struct MailListener {
    port: u16,
    stop: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    /// What every socket hands its connections to.
    serving: Serving,
    /// Gateway addresses listened on, beside `127.0.0.1`.
    gateways: Vec<Ipv4Addr>,
    /// Peers the gateway sockets accept (grows with each
    /// [`MailListener::add_gateways`]).
    peers: Arc<RwLock<ContainerReach>>,
    /// The Unix socket listened on for a rootless engine's containers;
    /// removed again when the listener goes.
    socket: Option<PathBuf>,
    _reservation: Option<MailReservation>,
}

/// Shared by the sockets of one listener.
#[derive(Clone)]
struct Serving {
    options: ListenerOptions,
    sink: Arc<dyn MailSink>,
    slots: Arc<Semaphore>,
}

impl std::fmt::Debug for Serving {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Serving")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

/// Who a socket accepts.
#[derive(Debug, Clone)]
enum Peers {
    /// The `127.0.0.1` socket: loopback peers.
    Loopback,
    /// A gateway socket: peers in the containers' networks.
    Containers(Arc<RwLock<ContainerReach>>),
}

impl Peers {
    fn admits(&self, peer: IpAddr) -> bool {
        match self {
            Self::Loopback => peer.is_loopback(),
            Self::Containers(reach) => reach
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .admits(peer),
        }
    }
}

impl MailListener {
    /// Binds `127.0.0.1` on the reserved port and starts accepting.
    ///
    /// # Errors
    /// The bind failed (another program took the port after it was probed).
    pub async fn start<S: MailSink>(
        reservation: MailReservation,
        options: ListenerOptions,
        sink: Arc<S>,
    ) -> io::Result<Self> {
        let port = reservation.port();
        let mut listener = Self::bind(port, options, sink).await?;
        listener._reservation = Some(reservation);
        Ok(listener)
    }

    /// Binds `127.0.0.1:port` (`0` = any free port) without a reservation.
    ///
    /// # Errors
    /// The bind failed.
    pub async fn bind<S: MailSink>(
        port: u16,
        options: ListenerOptions,
        sink: Arc<S>,
    ) -> io::Result<Self> {
        let socket = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?;
        let port = socket.local_addr()?.port();
        let (stop, stopped) = watch::channel(false);
        let serving = Serving {
            options,
            sink,
            slots: Arc::new(Semaphore::new(options.max_connections.max(1))),
        };
        let task = tokio::spawn(accept_loop(
            Acceptor::Tcp(socket, Peers::Loopback),
            serving.clone(),
            stopped,
        ));
        Ok(Self {
            port,
            stop,
            tasks: vec![task],
            serving,
            gateways: Vec::new(),
            peers: Arc::default(),
            socket: None,
            _reservation: None,
        })
    }

    /// Also listens on each of `reach`'s gateway addresses, on the same
    /// port, and on its Unix socket ([`ContainerReach::socket`], once).
    /// Every gateway socket accepts peers in the networks of every `reach`
    /// given so far. An address already listened on is skipped; one that
    /// cannot be bound (not on this machine, e.g. a rootless engine's
    /// gateway) is logged and skipped, and so is a socket path that holds
    /// something other than a socket. Returns the addresses listened on now.
    pub fn add_gateways(&mut self, reach: &ContainerReach) -> Vec<Ipv4Addr> {
        if self.socket.is_none()
            && let Some(path) = &reach.socket
        {
            match bind_unix(path) {
                Ok(socket) => {
                    tracing::info!(path = %path.display(), "mail catcher listening for containers");
                    self.tasks.push(tokio::spawn(accept_loop(
                        Acceptor::Unix(socket),
                        self.serving.clone(),
                        self.stop.subscribe(),
                    )));
                    self.socket = Some(path.clone());
                }
                Err(e) => tracing::warn!(path = %path.display(), error = %e,
                    "mail catcher: cannot listen on the containers' socket"),
            }
        }
        {
            let mut known = self
                .peers
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for p in &reach.peers {
                if !known.peers.contains(p) {
                    known.peers.push(*p);
                }
            }
        }
        let peers = Peers::Containers(Arc::clone(&self.peers));
        for &addr in &reach.binds {
            if self.gateways.contains(&addr) || addr.is_loopback() || addr.is_unspecified() {
                continue;
            }
            let std_socket = match std::net::TcpListener::bind((addr, self.port)) {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(%addr, port = self.port, error = %e,
                        "mail catcher: cannot listen on the container gateway");
                    continue;
                }
            };
            let socket = match std_socket
                .set_nonblocking(true)
                .and_then(|()| TcpListener::from_std(std_socket))
            {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(%addr, error = %e, "mail catcher: gateway socket failed");
                    continue;
                }
            };
            tracing::info!(%addr, port = self.port, "mail catcher listening for containers");
            self.tasks.push(tokio::spawn(accept_loop(
                Acceptor::Tcp(socket, peers.clone()),
                self.serving.clone(),
                self.stop.subscribe(),
            )));
            self.gateways.push(addr);
        }
        self.gateways.clone()
    }

    /// The gateway addresses listened on, beside `127.0.0.1`.
    #[must_use]
    pub fn gateways(&self) -> &[Ipv4Addr] {
        &self.gateways
    }

    /// The Unix socket listened on for the containers, if any.
    #[must_use]
    pub fn socket(&self) -> Option<&Path> {
        self.socket.as_deref()
    }

    /// The port it listens on.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Stops accepting, tells open connections it is closing and waits for
    /// them to end.
    pub async fn stop(mut self) {
        let _ = self.stop.send(true);
        for task in std::mem::take(&mut self.tasks) {
            let _ = task.await;
        }
        self.remove_socket();
    }

    fn remove_socket(&mut self) {
        if let Some(path) = self.socket.take()
            && is_socket(&path)
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

impl Drop for MailListener {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        for task in self.tasks.drain(..) {
            task.abort();
        }
        self.remove_socket();
    }
}

/// Whether `path` itself (links not followed) is a Unix socket.
fn is_socket(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket())
}

/// Binds the Unix socket at `path`, owner-only. A socket or a link left
/// there (a crash, or something the container put in the mounted folder)
/// is replaced; any other file is refused, never removed.
fn bind_unix(path: &Path) -> io::Result<UnixListener> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() || m.file_type().is_symlink() => {
            std::fs::remove_file(path)?;
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "something other than a socket is in the way",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let socket = UnixListener::bind(path)?;
    // Created with the umask (group / others without write: no connect);
    // owner-only from here on.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(socket)
}

/// A listening socket and who it accepts.
enum Acceptor {
    /// `127.0.0.1` or a gateway: peers as [`Peers`] says.
    Tcp(TcpListener, Peers),
    /// The containers' Unix socket: whoever may open it (the owner, and
    /// the project's containers running as the owner).
    Unix(UnixListener),
}

/// An accepted connection.
enum Conn {
    Tcp(TcpStream),
    Unix(tokio::net::UnixStream),
}

impl Acceptor {
    /// The next connection; `Ok(None)` for a refused peer (closed
    /// unanswered).
    async fn accept(&self) -> io::Result<Option<Conn>> {
        match self {
            Self::Tcp(socket, peers) => {
                let (stream, peer) = socket.accept().await?;
                if peers.admits(peer.ip()) {
                    Ok(Some(Conn::Tcp(stream)))
                } else {
                    // Loopback socket: unreachable, kept as a guard. Gateway
                    // socket: anything outside the containers' networks
                    // (e.g. the LAN routing to the bridge address).
                    tracing::debug!(%peer, "mail catcher: peer refused");
                    Ok(None)
                }
            }
            Self::Unix(socket) => Ok(Some(Conn::Unix(socket.accept().await?.0))),
        }
    }
}

async fn accept_loop(socket: Acceptor, serving: Serving, mut stopped: watch::Receiver<bool>) {
    let Serving {
        options,
        sink,
        slots,
    } = serving;
    let mut connections = JoinSet::new();
    loop {
        // Wait for a free slot before accepting: extra clients wait in the
        // backlog instead of being refused.
        let permit = tokio::select! {
            _ = stopped.changed() => break,
            p = Arc::clone(&slots).acquire_owned() => match p {
                Ok(p) => p,
                Err(_) => break,
            },
        };
        let accepted = tokio::select! {
            _ = stopped.changed() => break,
            a = socket.accept() => a,
        };
        // Reap finished connections so the set stays small.
        while connections.try_join_next().is_some() {}
        let conn = match accepted {
            Ok(Some(c)) => c,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(error = %e, "mail catcher: accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let sink = Arc::clone(&sink);
        let stopped = stopped.clone();
        connections.spawn(async move {
            let _permit = permit;
            let served = match conn {
                Conn::Tcp(s) => serve(s, options, sink, stopped).await,
                Conn::Unix(s) => serve(s, options, sink, stopped).await,
            };
            if let Err(e) = served {
                tracing::debug!(error = %e, "mail catcher: connection ended");
            }
        });
    }
    drop(socket);
    while connections.join_next().await.is_some() {}
}

async fn serve<S: AsyncRead + AsyncWrite>(
    stream: S,
    options: ListenerOptions,
    sink: Arc<dyn MailSink>,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<()> {
    let idle = options.idle_timeout;
    let (mut rd, wr) = tokio::io::split(stream);
    let mut wr = BufWriter::new(wr);
    let mut session = Session::new(options.limits);
    let mut buf = vec![0u8; 16 * 1024];
    let mut out = Vec::new();
    send(&mut wr, Session::greeting().as_bytes(), idle).await?;
    loop {
        let n = tokio::select! {
            _ = stopped.changed() => {
                let _ = send(&mut wr, REPLY_SHUTDOWN.as_bytes(), idle).await;
                return Ok(());
            }
            r = tokio::time::timeout(idle, rd.read(&mut buf)) => match r {
                Err(_) => {
                    let _ = send(&mut wr, REPLY_IDLE.as_bytes(), idle).await;
                    return Ok(());
                }
                Ok(r) => r?,
            },
        };
        if n == 0 {
            return Ok(());
        }
        session.feed(&buf[..n], &mut out);
        for o in out.drain(..) {
            match o {
                Output::Reply(r) => write(&mut wr, r.as_bytes(), idle).await?,
                Output::Deliver(message) => {
                    let reply = deliver(&sink, message).await;
                    write(&mut wr, reply.as_bytes(), idle).await?;
                }
                Output::Close => {
                    flush(&mut wr, idle).await?;
                    return wr.shutdown().await;
                }
            }
        }
        flush(&mut wr, idle).await?;
    }
}

async fn deliver(sink: &Arc<dyn MailSink>, message: Envelope) -> &'static str {
    let sink = Arc::clone(sink);
    match tokio::task::spawn_blocking(move || sink.deliver(message)).await {
        Ok(Ok(())) => REPLY_KEPT,
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "mail catcher: could not keep a message");
            REPLY_NOT_KEPT
        }
        Err(e) => {
            tracing::warn!(error = %e, "mail catcher: keeping a message failed");
            REPLY_NOT_KEPT
        }
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "client stopped reading replies")
}

async fn write<W: AsyncWriteExt + Unpin>(
    w: &mut W,
    bytes: &[u8],
    idle: Duration,
) -> io::Result<()> {
    tokio::time::timeout(idle, w.write_all(bytes))
        .await
        .map_err(|_| timed_out())?
}

async fn flush<W: AsyncWriteExt + Unpin>(w: &mut W, idle: Duration) -> io::Result<()> {
    tokio::time::timeout(idle, w.flush())
        .await
        .map_err(|_| timed_out())?
}

async fn send<W: AsyncWriteExt + Unpin>(w: &mut W, bytes: &[u8], idle: Duration) -> io::Result<()> {
    write(w, bytes, idle).await?;
    flush(w, idle).await
}

#[cfg(test)]
mod tests;
