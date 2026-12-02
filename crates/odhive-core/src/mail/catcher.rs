//! The running mail catchers: one [`MailListener`] per project with
//! `[mail] catch = true`, writing to that project's [`EmlStore`].
//!
//! Whoever runs a project's instances runs its catcher (the service, or a
//! foreground `odhive start`), so the port written into `odoo.conf` is one
//! that is listening. [`Catchers::ensure`] brings a project's catcher in line
//! with its settings: started when off, restarted when the settings changed
//! (on the same port when it is still free), stopped when the catcher was
//! turned off.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;
use tokio::sync::Mutex;

use super::listener::{ListenerOptions, MailListener};
use super::store::{EmlStore, Retention};
use super::{DEFAULT_SMTP_PORT, MailSettings, mail_dir};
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

#[derive(Debug)]
struct Running {
    settings: MailSettings,
    dir: PathBuf,
    listener: MailListener,
    store: Arc<EmlStore>,
}

/// The catchers of one OdHive process.
#[derive(Debug)]
pub struct Catchers {
    registry: PortRegistry,
    first_port: u16,
    running: Mutex<HashMap<String, Running>>,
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
        }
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
        }
        if !settings.catch {
            return Ok(None);
        }
        let reservation = self.allocate(project, settings.port, old_port)?;
        let port = reservation.port();
        let store = Arc::new(open_store(project, dir.clone(), Retention::from(settings)).await?);
        let listener = MailListener::start(
            reservation,
            ListenerOptions::from_settings(settings),
            Arc::clone(&store),
        )
        .await
        .map_err(|source| CatcherError::Bind {
            project: project.to_owned(),
            port,
            source,
        })?;
        tracing::info!(project, port, "mail catcher listening");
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

    /// Stops `project`'s catcher (e.g. the project was deleted).
    pub async fn stop(&self, project: &str) {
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
