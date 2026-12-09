//! The running mail catchers: one [`MailListener`] per project with
//! `[mail] catch = true`, writing to that project's [`EmlStore`].
//!
//! Whoever runs a project's instances runs its catcher (the service, or a
//! foreground `odhive start`), so the port written into `odoo.conf` is one
//! that is listening. [`Catchers::ensure`] brings a project's catcher in line
//! with its settings: started when off, restarted when the settings changed
//! (on the same port when it is still free), stopped when the catcher was
//! turned off.
//!
//! [`Catchers::reach_containers`] adds the listeners a project's containers
//! send to ([`ContainerReach`]: engine gateways, or a Unix socket in the
//! project's data folder on a rootless engine); they are kept across
//! restarts of the catcher.
//!
//! [`Catchers::open`] hands out a project's store whether its catcher runs or
//! not (the inbox stays readable after the catcher was turned off), and every
//! change to an inbox is published as a [`MailEvent`] on
//! [`Catchers::subscribe`].

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use thiserror::Error;
use tokio::sync::Mutex;

use super::gateway::ContainerReach;
use super::listener::{ListenerOptions, MailListener, MailSink};
use super::smtp::Envelope;
use super::store::{EmlStore, Retention, StoredMail};
use super::{DEFAULT_SMTP_PORT, MailSettings, mail_dir};
use crate::events::{Subscription, Topic};
use crate::ports::{AllocError, DEFAULT_SCAN, PortRegistry};

/// Why a catcher could not be started.
#[derive(Debug, Error)]
pub enum CatcherError {
    /// No port for it.
    #[error("mail catcher of {project}: {source}")]
    Port {
        /// Project.
        project: String,
        /// Allocator error.
        #[source]
        source: AllocError,
    },
    /// The mail folder could not be read.
    #[error("mail catcher of {project}: cannot read {}: {source}", dir.display())]
    Store {
        /// Project.
        project: String,
        /// Folder.
        dir: PathBuf,
        /// I/O error.
        #[source]
        source: io::Error,
    },
    /// The port was taken between the probe and the bind.
    #[error("mail catcher of {project}: cannot listen on 127.0.0.1:{port}: {source}")]
    Bind {
        /// Project.
        project: String,
        /// Port.
        port: u16,
        /// Bind error.
        #[source]
        source: io::Error,
    },
}

/// Mail events held per subscriber.
pub const MAIL_EVENT_CAPACITY: usize = 256;

/// A change to a project's inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MailEvent {
    /// A message was caught (older ones may have been dropped by the
    /// retention limits on the way).
    Caught {
        /// Project.
        project: String,
        /// The new message.
        mail: StoredMail,
    },
    /// One message was deleted.
    Deleted {
        /// Project.
        project: String,
        /// Its id.
        id: String,
    },
    /// Every message of the project was deleted.
    Cleared {
        /// Project.
        project: String,
    },
}

/// The listener's sink: keeps the message, then tells the subscribers.
#[derive(Debug)]
struct Inbox {
    project: String,
    store: Arc<EmlStore>,
    events: Topic<MailEvent>,
}

impl MailSink for Inbox {
    fn deliver(&self, message: Envelope) -> io::Result<()> {
        let mail = self.store.write(&message)?;
        self.events.publish(MailEvent::Caught {
            project: self.project.clone(),
            mail,
        });
        Ok(())
    }
}

#[derive(Debug)]
struct Running {
    settings: MailSettings,
    dir: PathBuf,
    listener: MailListener,
    store: Arc<EmlStore>,
}

/// Tries at a scanned port lost to another process between probe and bind.
const BIND_ATTEMPTS: u32 = 4;

/// The catchers of one OdHive process.
#[derive(Debug)]
pub struct Catchers {
    registry: PortRegistry,
    first_port: u16,
    running: Mutex<HashMap<String, Running>>,
    /// Stores of projects whose catcher is off, opened to be read.
    idle: Mutex<HashMap<String, (PathBuf, Arc<EmlStore>)>>,
    /// Gateway listeners asked for per project, applied to every new
    /// listener of that project.
    reach: Mutex<HashMap<String, ContainerReach>>,
    events: Topic<MailEvent>,
}

impl Catchers {
    /// Catchers whose ports come from `registry` (the one the instances'
    /// ports come from, so they never meet).
    #[must_use]
    pub fn new(registry: PortRegistry) -> Self {
        Self::with_first_port(registry, DEFAULT_SMTP_PORT)
    }

    /// [`Catchers::new`] scanning from `first_port` (tests).
    #[must_use]
    pub fn with_first_port(registry: PortRegistry, first_port: u16) -> Self {
        Self {
            registry,
            first_port,
            running: Mutex::default(),
            idle: Mutex::default(),
            reach: Mutex::default(),
            events: Topic::new(MAIL_EVENT_CAPACITY),
        }
    }

    /// Every inbox change from now on.
    #[must_use]
    pub fn subscribe(&self) -> Subscription<MailEvent> {
        self.events.subscribe()
    }

    /// Tells the subscribers about a change made through a store handed out
    /// by [`Catchers::open`] (delete, clear).
    pub fn publish(&self, event: MailEvent) {
        self.events.publish(event);
    }

    /// Makes `project`'s catcher match `settings` and returns its port, or
    /// `None` when the catcher is off (a running one is stopped).
    ///
    /// # Errors
    /// No port could be had, or the bind failed; nothing runs then.
    pub async fn ensure(
        &self,
        project: &str,
        project_dir: &Path,
        settings: &MailSettings,
    ) -> Result<Option<u16>, CatcherError> {
        let mut running = self.running.lock().await;
        let dir = mail_dir(project_dir);
        if let Some(r) = running.get(project)
            && settings.catch
            && r.settings == *settings
            && r.dir == dir
        {
            return Ok(Some(r.listener.port()));
        }
        let old = running.remove(project);
        let old_port = old.as_ref().map(|r| r.listener.port());
        if let Some(r) = old {
            r.listener.stop().await;
            // Readable until the next open looks at it again.
            self.idle
                .lock()
                .await
                .insert(project.to_owned(), (r.dir, r.store));
        }
        if !settings.catch {
            return Ok(None);
        }
        let idle = self.idle.lock().await.remove(project);
        let store = match idle {
            Some((d, store)) if d == dir => {
                set_retention(project, &store, Retention::from(settings)).await?;
                store
            }
            _ => Arc::new(open_store(project, dir.clone(), Retention::from(settings)).await?),
        };
        let sink = Arc::new(Inbox {
            project: project.to_owned(),
            store: Arc::clone(&store),
            events: self.events.clone(),
        });
        let mut attempt = 1;
        let (mut listener, port) = loop {
            let reservation = self.allocate(project, settings.port, old_port)?;
            let port = reservation.port();
            match MailListener::start(
                reservation,
                ListenerOptions::from_settings(settings),
                Arc::clone(&sink),
            )
            .await
            {
                Ok(listener) => break (listener, port),
                // Taken between the probe and the bind (another process
                // scanning at the same time): the scan finds the next one.
                Err(e)
                    if settings.port.is_none()
                        && e.kind() == io::ErrorKind::AddrInUse
                        && attempt < BIND_ATTEMPTS =>
                {
                    attempt += 1;
                }
                Err(source) => {
                    return Err(CatcherError::Bind {
                        project: project.to_owned(),
                        port,
                        source,
                    });
                }
            }
        };
        tracing::info!(project, port, "mail catcher listening");
        if let Some(reach) = self.reach.lock().await.get(project) {
            listener.add_gateways(reach);
        }
        running.insert(
            project.to_owned(),
            Running {
                settings: *settings,
                dir,
                listener,
                store,
            },
        );
        Ok(Some(port))
    }

    /// The pinned port; else the port it had before a restart when still
    /// free; else the first free one from [`Self::with_first_port`].
    fn allocate(
        &self,
        project: &str,
        pinned: Option<u16>,
        previous: Option<u16>,
    ) -> Result<crate::ports::MailReservation, CatcherError> {
        let err = |source| CatcherError::Port {
            project: project.to_owned(),
            source,
        };
        if pinned.is_none()
            && let Some(p) = previous
            && let Ok(r) =
                self.registry
                    .allocate_mail(project, Some(p), self.first_port, DEFAULT_SCAN)
        {
            return Ok(r);
        }
        self.registry
            .allocate_mail(project, pinned, self.first_port, DEFAULT_SCAN)
            .map_err(err)
    }

    /// Makes `project`'s catcher also listen where its containers send mail
    /// (kept for later restarts of the catcher). Returns the gateway
    /// addresses its running listener is on now (empty with the catcher
    /// off or nothing to listen on).
    pub async fn reach_containers(
        &self,
        project: &str,
        reach: &ContainerReach,
    ) -> Vec<std::net::Ipv4Addr> {
        let mut running = self.running.lock().await;
        let mut asked = self.reach.lock().await;
        let entry = asked.entry(project.to_owned()).or_default();
        for b in &reach.binds {
            if !entry.binds.contains(b) {
                entry.binds.push(*b);
            }
        }
        for p in &reach.peers {
            if !entry.peers.contains(p) {
                entry.peers.push(*p);
            }
        }
        if reach.socket.is_some() {
            entry.socket.clone_from(&reach.socket);
        }
        match running.get_mut(project) {
            Some(r) => r.listener.add_gateways(reach),
            None => Vec::new(),
        }
    }

    /// The Unix socket `project`'s running catcher listens on for its
    /// containers (a rootless engine), if any.
    pub async fn socket(&self, project: &str) -> Option<PathBuf> {
        self.running
            .lock()
            .await
            .get(project)
            .and_then(|r| r.listener.socket().map(Path::to_path_buf))
    }

    /// The port of `project`'s running catcher.
    pub async fn port(&self, project: &str) -> Option<u16> {
        self.running
            .lock()
            .await
            .get(project)
            .map(|r| r.listener.port())
    }

    /// The store of `project`'s running catcher (its index is the one the
    /// listener adds to).
    pub async fn store(&self, project: &str) -> Option<Arc<EmlStore>> {
        self.running
            .lock()
            .await
            .get(project)
            .map(|r| Arc::clone(&r.store))
    }

    /// `project`'s store: the running catcher's, else one opened from
    /// `<project_dir>/mail/` (kept for the next call) — so the inbox stays
    /// readable with the catcher off. The retention limits of `settings`
    /// are applied to a store that is not running.
    ///
    /// # Errors
    /// The folder exists but cannot be read.
    pub async fn open(
        &self,
        project: &str,
        project_dir: &Path,
        settings: &MailSettings,
    ) -> Result<Arc<EmlStore>, CatcherError> {
        let dir = mail_dir(project_dir);
        if let Some(r) = self.running.lock().await.get(project)
            && r.dir == dir
        {
            return Ok(Arc::clone(&r.store));
        }
        let mut idle = self.idle.lock().await;
        let retention = Retention::from(settings);
        if let Some((d, store)) = idle.get(project)
            && *d == dir
        {
            let store = Arc::clone(store);
            set_retention(project, &store, retention).await?;
            return Ok(store);
        }
        let store = Arc::new(open_store(project, dir.clone(), retention).await?);
        idle.insert(project.to_owned(), (dir, Arc::clone(&store)));
        Ok(store)
    }

    /// Stops `project`'s catcher and lets go of its store (e.g. the project
    /// was deleted).
    pub async fn stop(&self, project: &str) {
        self.idle.lock().await.remove(project);
        self.reach.lock().await.remove(project);
        let r = self.running.lock().await.remove(project);
        if let Some(r) = r {
            r.listener.stop().await;
        }
    }

    /// Stops every catcher.
    pub async fn stop_all(&self) {
        let all: Vec<Running> = self.running.lock().await.drain().map(|(_, r)| r).collect();
        for r in all {
            r.listener.stop().await;
        }
    }
}

/// Applies new limits to an open store on the blocking pool.
async fn set_retention(
    project: &str,
    store: &Arc<EmlStore>,
    retention: Retention,
) -> Result<(), CatcherError> {
    let s = Arc::clone(store);
    tokio::task::spawn_blocking(move || s.set_retention(retention))
        .await
        .map_err(io::Error::other)
        .and_then(|r| r)
        .map(drop)
        .map_err(|source| CatcherError::Store {
            project: project.to_owned(),
            dir: store.dir().to_owned(),
            source,
        })
}

/// Opens (indexes and prunes) a store on the blocking pool.
async fn open_store(
    project: &str,
    dir: PathBuf,
    retention: Retention,
) -> Result<EmlStore, CatcherError> {
    let err_dir = dir.clone();
    let err = |source| CatcherError::Store {
        project: project.to_owned(),
        dir: err_dir,
        source,
    };
    tokio::task::spawn_blocking(move || EmlStore::open(dir, retention))
        .await
        .map_err(io::Error::other)
        .and_then(|r| r)
        .map_err(err)
}

#[cfg(test)]
mod tests;
