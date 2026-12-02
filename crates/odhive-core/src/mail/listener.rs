//! A project's SMTP listener: `127.0.0.1` only, one task per connection,
//! the conversation itself in [`super::smtp::Session`].
//!
//! Finished messages go to a [`MailSink`] (run on the blocking pool, since
//! keeping a message writes a file); the client gets `250` only once the sink
//! kept it. Nothing is ever sent anywhere else.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufWriter};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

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
    task: Option<tokio::task::JoinHandle<()>>,
    _reservation: Option<MailReservation>,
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
        let task = tokio::spawn(accept_loop(socket, options, sink, stopped));
        Ok(Self {
            port,
            stop,
            task: Some(task),
            _reservation: None,
        })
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
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for MailListener {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn accept_loop<S: MailSink>(
    socket: TcpListener,
    options: ListenerOptions,
    sink: Arc<S>,
    mut stopped: watch::Receiver<bool>,
) {
    let slots = Arc::new(Semaphore::new(options.max_connections.max(1)));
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
        let (stream, peer) = match accepted {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(error = %e, "mail catcher: accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        if !peer.ip().is_loopback() {
            // Unreachable with a 127.0.0.1 socket; kept as a guard.
            continue;
        }
        let sink = Arc::clone(&sink);
        let stopped = stopped.clone();
        connections.spawn(async move {
            let _permit = permit;
            if let Err(e) = serve(stream, options, sink, stopped).await {
                tracing::debug!(error = %e, "mail catcher: connection ended");
            }
        });
    }
    drop(socket);
    while connections.join_next().await.is_some() {}
}

async fn serve<S: MailSink>(
    stream: TcpStream,
    options: ListenerOptions,
    sink: Arc<S>,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<()> {
    let idle = options.idle_timeout;
    let (mut rd, wr) = stream.into_split();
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

async fn deliver<S: MailSink>(sink: &Arc<S>, message: Envelope) -> &'static str {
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
