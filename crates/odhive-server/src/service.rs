//! The state behind the API: OdHive's paths, the workspace and the instance
//! manager. The global config is read from disk on every request, so changes
//! made by the CLI are seen; changes made through the API are serialized by
//! a lock and written back at once.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use odhive_core::config::{AppPaths, GlobalConfig};
use odhive_core::container::Engine;
use odhive_core::container::odoo::stats as container_stats;
use odhive_core::container::postgres::PgConnection;
use odhive_core::db::{self, PgTarget};
use odhive_core::envcheck::CheckOptions;
use odhive_core::launch::{self, LoadedProject, Prepared, Target};
use odhive_core::mail::catcher::Catchers;
use odhive_core::mail::store::EmlStore;
use odhive_core::manager::{InstanceInfo, Manager, Notice, StopOutcome};
use odhive_core::modules::index::{IndexedModule, addons_folders};
use odhive_core::modules::{ModuleEntry, list_modules};
use odhive_core::pglog::{self, SearchDir};
use odhive_core::pgsource::{self, PgSourceError};
use odhive_core::pidfile::{self, PidRecord, RecordState, RunDir};
use odhive_core::ports::PortOwner;
use odhive_core::project::ProjectConfig;
use odhive_core::python::DiscoverOptions;
use odhive_core::setup;
use odhive_core::sources::CloneOptions;
use odhive_core::supervisor::DEFAULT_STOP_TIMEOUT;
use odhive_core::usage::{Usage, UsageMonitor};
use odhive_core::workspace::Workspace;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, watch};

use crate::api::error::{ApiError, ApiResult};
use crate::api::ws::WsLimits;
use crate::auth::Auth;
use crate::jobs::{JobKind, Jobs};
use crate::pglogs::PgLogs;

/// Shared state of the API. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Service {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    paths: AppPaths,
    auth: Auth,
    workspace: Workspace,
    manager: Manager,
    jobs: Jobs,
    clone: CloneOptions,
    discover: DiscoverOptions,
    env: CheckOptions,
    /// Serializes read-modify-write cycles of the global config.
    config_lock: Mutex<()>,
    ws_limits: WsLimits,
    /// One permit per open WebSocket ([`WsLimits::max_connections`]).
    ws_slots: Arc<Semaphore>,
    /// Turns `true` when the server begins to shut down.
    shutdown: watch::Sender<bool>,
    /// Turns `true` when a client asked the service to quit.
    quit: watch::Sender<bool>,
    /// CPU and memory samples of running instances.
    usage: Arc<std::sync::Mutex<UsageMonitor>>,
    /// Where PostgreSQL log files are looked for.
    pg_log_dirs: Vec<SearchDir>,
    /// journalctl, for servers that log to journald.
    pg_journalctl: Option<PathBuf>,
    /// Where the PostgreSQL server's systemd unit is looked for.
    pg_unit_dirs: Vec<PathBuf>,
    /// PostgreSQL logs being followed.
    pg_logs: PgLogs,
    /// The projects' mail catchers.
    mail: Catchers,
    /// MCP confirmations waiting for the developer (in memory only).
    mcp_asks: std::sync::Mutex<odhive_core::mcp::ask::Asks>,
    mcp_activity: std::sync::Mutex<odhive_core::mcp::audit::McpActivityLog>,
}

/// Tunables of a [`Service`].
#[derive(Debug, Clone)]
pub struct ServiceOptions {
    /// Limits of each WebSocket connection.
    pub ws: WsLimits,
    /// git and the repository used to clone Odoo Community.
    pub clone: CloneOptions,
    /// Where project setups look for Python interpreters and uv.
    pub discover: DiscoverOptions,
    /// What the environment check looks at. Its `discover` and
    /// `requirements` are replaced per check (by [`Self::discover`] and the
    /// registered sources).
    pub env: CheckOptions,
    /// Where PostgreSQL log files are looked for.
    pub pg_log_dirs: Vec<SearchDir>,
    /// journalctl, for servers that log to journald; `None` = no journal.
    pub pg_journalctl: Option<PathBuf>,
    /// Where the PostgreSQL server's systemd unit is looked for.
    pub pg_unit_dirs: Vec<PathBuf>,
}

impl Default for ServiceOptions {
    /// Default limits, the official Odoo repository, and Python and uv from
    /// the service's `PATH`.
    fn default() -> Self {
        Self {
            ws: WsLimits::default(),
            clone: CloneOptions::default(),
            discover: DiscoverOptions::from_env(),
            env: CheckOptions::from_env(DiscoverOptions::from_env()),
            pg_log_dirs: pglog::default_search_dirs(),
            pg_journalctl: pglog::journal::default_journalctl(),
            pg_unit_dirs: pglog::journal::default_unit_dirs(),
        }
    }
}

/// An instance this OdHive does not manage that runs according to its PID
/// file, e.g. one started by `odhive start` in a terminal.
#[derive(Debug, Clone)]
pub(crate) struct External {
    pub record: PidRecord,
    pub pid: u32,
    pub supervisor: Option<u32>,
}

/// An instance running on a database ([`Service::instances_on`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OnDatabase {
    /// Instance id.
    pub instance: String,
    /// Run by this service (else from a terminal).
    pub managed: bool,
}

/// How a stop request ended.
#[derive(Debug, Clone)]
pub(crate) enum Stopped {
    /// Stopped by the manager; `was_running` = it had not ended before.
    Managed {
        was_running: bool,
        outcome: StopOutcome,
    },
    /// Stopped through its PID file.
    External(pidfile::AttachedStop),
    /// Nothing was running.
    NotRunning,
}

impl Service {
    /// State for `paths` and `workspace` with `manager` running the instances
    /// and `auth` guarding the API. The manager should use `paths.run_dir()`
    /// for its PID files.
    #[must_use]
    pub fn new(paths: AppPaths, auth: Auth, workspace: Workspace, manager: Manager) -> Self {
        Self::with_options(paths, auth, workspace, manager, ServiceOptions::default())
    }

    /// Like [`Service::new`] with non-default `opts`.
    #[must_use]
    pub fn with_options(
        paths: AppPaths,
        auth: Auth,
        workspace: Workspace,
        manager: Manager,
        opts: ServiceOptions,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                paths,
                auth,
                workspace,
                jobs: Jobs::new(),
                clone: opts.clone,
                discover: opts.discover,
                env: opts.env,
                config_lock: Mutex::new(()),
                ws_slots: Arc::new(Semaphore::new(opts.ws.max_connections)),
                ws_limits: opts.ws,
                shutdown: watch::Sender::new(false),
                quit: watch::Sender::new(false),
                usage: Arc::default(),
                pg_log_dirs: opts.pg_log_dirs,
                pg_journalctl: opts.pg_journalctl,
                pg_unit_dirs: opts.pg_unit_dirs,
                pg_logs: PgLogs::default(),
                mail: Catchers::new(manager.registry().clone()),
                mcp_asks: std::sync::Mutex::default(),
                mcp_activity: std::sync::Mutex::default(),
                manager,
            }),
        }
    }

    /// Tells long-lived connections (WebSockets) to close: the server is
    /// shutting down. [`crate::serve`] calls it when its shutdown future
    /// resolves.
    pub fn begin_shutdown(&self) {
        self.inner.shutdown.send_replace(true);
    }

    /// Asks whoever awaits [`Service::quit_requested`] to end the service.
    pub fn request_quit(&self) {
        self.inner.quit.send_replace(true);
    }

    /// Resolves once [`Service::request_quit`] was called (also when it was
    /// called before).
    pub async fn quit_requested(&self) {
        let mut rx = self.inner.quit.subscribe();
        // The sender lives in `self`, so `wait_for` only ends on `true`.
        let _ = rx.wait_for(|quit| *quit).await;
    }

    /// Cancels the running jobs and waits up to `wait` for them to clean up.
    pub async fn cancel_jobs(&self, wait: std::time::Duration) {
        self.inner.jobs.cancel_all(wait).await;
    }

    /// Background jobs.
    #[must_use]
    pub fn jobs(&self) -> &Jobs {
        &self.inner.jobs
    }

    pub(crate) fn clone_options(&self) -> &CloneOptions {
        &self.inner.clone
    }

    pub(crate) fn discover_options(&self) -> &DiscoverOptions {
        &self.inner.discover
    }

    pub(crate) fn env_options(&self) -> &CheckOptions {
        &self.inner.env
    }

    /// Instances of project `name` that run here or elsewhere.
    pub(crate) fn running_instances(&self, name: &str) -> ApiResult<Vec<String>> {
        let mut running: Vec<String> = self
            .inner
            .manager
            .list_project(name)
            .into_iter()
            .filter(|i| !i.is_done())
            .map(|i| i.owner.to_string())
            .collect();
        running.extend(
            launch::running_records(&self.run_dir())?
                .iter()
                .filter(|r| r.project == name)
                .map(|r| r.owner().to_string()),
        );
        running.sort();
        running.dedup();
        Ok(running)
    }

    /// Instances of project `config` running on database `db`, here
    /// (`managed`) or elsewhere, sorted by id. An instance without a known
    /// database uses the one its config names.
    pub(crate) fn instances_on(
        &self,
        config: &ProjectConfig,
        db: &str,
    ) -> ApiResult<Vec<OnDatabase>> {
        self.running_where(config, |on| on == Some(db))
    }

    /// Every instance of project `config` running, here (`managed`) or
    /// elsewhere, sorted by id.
    pub(crate) fn instances_running(&self, config: &ProjectConfig) -> ApiResult<Vec<OnDatabase>> {
        self.running_where(config, |_| true)
    }

    /// Running instances of project `config` whose database passes `keep`.
    fn running_where(
        &self,
        config: &ProjectConfig,
        keep: impl Fn(Option<&str>) -> bool,
    ) -> ApiResult<Vec<OnDatabase>> {
        let configured = |id: &str| {
            config
                .instances
                .iter()
                .find(|i| i.id == id)
                .map(|i| i.db_name(&config.name))
        };
        let mut found: Vec<OnDatabase> = self
            .inner
            .manager
            .list_project(&config.name)
            .into_iter()
            .filter(|i| {
                let on = i.db.clone().or_else(|| configured(&i.owner.instance));
                !i.is_done() && keep(on.as_deref())
            })
            .map(|i| OnDatabase {
                instance: i.owner.instance,
                managed: true,
            })
            .collect();
        for rec in launch::running_records(&self.run_dir())? {
            let owner = rec.owner();
            if rec.project != config.name || self.inner.manager.get(&owner).is_some() {
                continue;
            }
            let on = rec.db.clone().or_else(|| configured(&owner.instance));
            if keep(on.as_deref()) {
                found.push(OnDatabase {
                    instance: owner.instance,
                    managed: false,
                });
            }
        }
        found.sort_by(|a, b| a.instance.cmp(&b.instance));
        found.dedup_by(|a, b| a.instance == b.instance);
        Ok(found)
    }

    /// `409 setup_running` while project `name` is being set up.
    pub(crate) fn ensure_not_setting_up(&self, name: &str) -> ApiResult<()> {
        let kind = JobKind::Setup {
            project: name.to_owned(),
        };
        let import = JobKind::ImportPreset {
            project: name.to_owned(),
        };
        match self
            .inner
            .jobs
            .running(&kind)
            .or_else(|| self.inner.jobs.running(&import))
        {
            Some(job) => Err(ApiError::conflict(
                "setup_running",
                format!("project {name} is being set up (job {})", job.id),
            )),
            None => Ok(()),
        }
    }

    /// `409 database_job_running` while a database of project `name` is
    /// being created, restored or deleted.
    pub(crate) fn ensure_no_database_job(&self, name: &str) -> ApiResult<()> {
        let busy = self.inner.jobs.list().into_iter().find(|j| {
            j.state == crate::jobs::JobState::Running && j.kind.database_project() == Some(name)
        });
        match busy {
            Some(job) => Err(ApiError::conflict(
                "database_job_running",
                format!(
                    "a database of project {name} is being created, restored, deleted, copied or backed up (job {})",
                    job.id
                ),
            )),
            None => Ok(()),
        }
    }

    /// `409 database_job_running` while database `database` of project
    /// `name` is being created, restored or deleted.
    pub(crate) fn ensure_database_idle(&self, name: &str, database: &str) -> ApiResult<()> {
        self.ensure_database_idle_except(name, database, None)
    }

    /// [`Service::ensure_database_idle`], leaving job `except` out.
    fn ensure_database_idle_except(
        &self,
        name: &str,
        database: &str,
        except: Option<u64>,
    ) -> ApiResult<()> {
        let busy = self.inner.jobs.list().into_iter().find(|j| {
            j.state == crate::jobs::JobState::Running
                && Some(j.id) != except
                && j.kind.touches(name, database)
        });
        match busy {
            Some(job) => Err(ApiError::conflict(
                "database_job_running",
                format!(
                    "database {database} of project {name} is being created, restored, deleted, copied or backed up (job {})",
                    job.id
                ),
            )),
            None => Ok(()),
        }
    }

    /// Starts the mail catcher of every project that has it on. A project
    /// that cannot be read or whose catcher cannot listen is logged and
    /// skipped (its instances' starts report it).
    pub async fn start_mail_catchers(&self) {
        let Ok(cfg) = self.config() else { return };
        for entry in &cfg.projects {
            match launch::load_project(&cfg, &entry.name) {
                Ok(project) if project.config.mail.catch => {
                    if let Err(e) = self.mail_port(&project).await {
                        tracing::warn!(project = %entry.name, "{}", e.message);
                    }
                }
                Ok(_) => {}
                Err(e) => tracing::debug!(project = %entry.name, "mail catcher not started: {e}"),
            }
        }
    }

    /// Starts test watch mode for every project that turns it on: after a
    /// Smart Reload, the changed modules' tests run on test databases of
    /// their own ([`crate::api::test_watch`]). Runs until the service ends.
    pub fn start_test_watch(&self) {
        crate::api::test_watch::spawn(self.clone());
    }

    /// Stops every mail catcher (the service is ending).
    pub async fn stop_mail_catchers(&self) {
        self.inner.mail.stop_all().await;
    }

    /// Stops project `name`'s mail catcher (the project was removed).
    pub(crate) async fn stop_mail_catcher(&self, name: &str) {
        self.inner.mail.stop(name).await;
    }

    /// The port of `project`'s mail catcher, started or restarted to match
    /// its `[mail]` settings; `None` while the catcher is off.
    ///
    /// A catcher that is on but cannot listen refuses with `409
    /// mail_catcher_unavailable`: Odoo is never started with its mail going
    /// anywhere else.
    pub(crate) async fn mail_port(&self, project: &LoadedProject) -> ApiResult<Option<u16>> {
        self.inner
            .mail
            .ensure(&project.config.name, project.dir(), &project.config.mail)
            .await
            .map_err(|e| ApiError::conflict("mail_catcher_unavailable", e.to_string()))
    }

    /// The MCP confirmations waiting for the developer.
    pub(crate) fn mcp_asks(&self) -> std::sync::MutexGuard<'_, odhive_core::mcp::ask::Asks> {
        self.inner
            .mcp_asks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The AI tool calls `odhive mcp` reported (the AI activity page).
    pub(crate) fn mcp_activity(
        &self,
    ) -> std::sync::MutexGuard<'_, odhive_core::mcp::audit::McpActivityLog> {
        self.inner
            .mcp_activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The mail catchers (their inbox events).
    #[must_use]
    pub fn mail(&self) -> &Catchers {
        &self.inner.mail
    }

    /// `project`'s inbox, whether its catcher runs or not.
    pub(crate) async fn mail_store(&self, project: &LoadedProject) -> ApiResult<Arc<EmlStore>> {
        self.inner
            .mail
            .open(&project.config.name, project.dir(), &project.config.mail)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))
    }

    /// [`launch::prepare`] with the project's mail catcher (also listening
    /// where the project's containers send mail).
    pub(crate) async fn prepare(
        &self,
        cfg: &GlobalConfig,
        project: &LoadedProject,
        instances: &[&odhive_core::project::Instance],
    ) -> ApiResult<Prepared> {
        let mail_port = self.mail_port(project).await?;
        let prepared =
            launch::prepare(cfg, &self.inner.paths, project, instances, mail_port).await?;
        if !prepared.mail_reach.is_empty() {
            self.inner
                .mail
                .reach_containers(&project.config.name, &prepared.mail_reach)
                .await;
        }
        Ok(prepared)
    }

    /// What the project's Odoo connects to: its Odoo options, or its OdHive
    /// PostgreSQL container ([`pgsource::target`]; the engine is only asked
    /// for a project using one).
    pub(crate) async fn pg_target(
        &self,
        cfg: &GlobalConfig,
        config: &ProjectConfig,
    ) -> Result<PgTarget, PgSourceError> {
        pgsource::target(&cfg.containers, &self.inner.paths.data_dir, config).await
    }

    /// [`Service::pg_target`] for an action that needs the server: a stopped
    /// container is started and waited for first.
    pub(crate) async fn pg_target_ready(
        &self,
        cfg: &GlobalConfig,
        config: &ProjectConfig,
    ) -> Result<PgTarget, PgSourceError> {
        pgsource::ready_target(
            &cfg.containers,
            &self.inner.paths.data_dir,
            config,
            pgsource::READY_TIMEOUT,
        )
        .await
    }

    /// [`Service::pg_target`] (`ready`: [`Service::pg_target_ready`]) with
    /// the container's connection, for a job that runs PostgreSQL client
    /// tools ([`odhive_core::db::PgClient`]).
    pub(crate) async fn pg_target_and_connection(
        &self,
        cfg: &GlobalConfig,
        config: &ProjectConfig,
        ready: bool,
    ) -> Result<(PgTarget, Option<PgConnection>), PgSourceError> {
        let data_dir = &self.inner.paths.data_dir;
        if ready {
            pgsource::ready_target_and_connection(
                &cfg.containers,
                data_dir,
                config,
                pgsource::READY_TIMEOUT,
            )
            .await
        } else {
            pgsource::target_and_connection(&cfg.containers, data_dir, config).await
        }
    }

    /// With the mail catcher on, looks for outgoing mail servers switched
    /// on inside `owner`'s database and reports them as
    /// [`Notice::MailServersActive`]. Runs in the background; a database
    /// that cannot be read is left alone.
    fn check_mail_servers(
        &self,
        cfg: &GlobalConfig,
        project: &LoadedProject,
        owner: PortOwner,
        database: String,
    ) {
        if !project.config.mail.catch {
            return;
        }
        let svc = self.clone();
        let (cfg, config) = (cfg.clone(), project.config.clone());
        let timeout = self.inner.env.timeout;
        let manager = self.inner.manager.clone();
        tokio::spawn(async move {
            let target = match svc.pg_target(&cfg, &config).await {
                Ok(t) => t,
                Err(e) => {
                    tracing::debug!(instance = %owner, "mail servers not checked: {e}");
                    return;
                }
            };
            match db::active_mail_servers(&target, &database, timeout).await {
                Ok(servers) if !servers.is_empty() => {
                    manager.report(&owner, Notice::MailServersActive { database, servers });
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::debug!(instance = %owner, "mail servers not checked: {e}");
                }
            }
        });
    }

    /// Turns `true` once [`Service::begin_shutdown`] was called.
    pub(crate) fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.inner.shutdown.subscribe()
    }

    pub(crate) fn pg_log_dirs(&self) -> &[SearchDir] {
        &self.inner.pg_log_dirs
    }

    /// The journal of the PostgreSQL server, when journalctl and the
    /// server's unit are there. Looks at the file system.
    pub(crate) fn pg_journal(&self) -> Option<pglog::Journal> {
        let journalctl = self.inner.pg_journalctl.clone()?;
        let unit = pglog::journal::detect_unit(&self.inner.pg_unit_dirs)?;
        Some(pglog::Journal { journalctl, unit })
    }

    pub(crate) fn pg_logs(&self) -> &PgLogs {
        &self.inner.pg_logs
    }

    pub(crate) fn ws_limits(&self) -> WsLimits {
        self.inner.ws_limits
    }

    /// A slot for one more WebSocket, held while it is open; `None` when
    /// [`WsLimits::max_connections`] are open.
    pub(crate) fn ws_slot(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.inner.ws_slots).try_acquire_owned().ok()
    }

    /// The instance manager.
    #[must_use]
    pub fn manager(&self) -> &Manager {
        &self.inner.manager
    }

    /// Who may use the API.
    #[must_use]
    pub fn auth(&self) -> &Auth {
        &self.inner.auth
    }

    pub(crate) fn paths(&self) -> &AppPaths {
        &self.inner.paths
    }

    pub(crate) fn workspace(&self) -> &Workspace {
        &self.inner.workspace
    }

    pub(crate) fn run_dir(&self) -> RunDir {
        RunDir::new(self.inner.paths.run_dir())
    }

    /// The global config as it is on disk now.
    pub(crate) fn config(&self) -> ApiResult<GlobalConfig> {
        Ok(GlobalConfig::load_or_default(&self.inner.paths)?)
    }

    /// Loads the config, lets `edit` change it and saves it when `edit`
    /// succeeds. Concurrent edits through the API are serialized.
    pub(crate) async fn edit_config<T>(
        &self,
        edit: impl FnOnce(&mut GlobalConfig) -> ApiResult<T>,
    ) -> ApiResult<T> {
        let _guard = self.inner.config_lock.lock().await;
        let mut cfg = self.config()?;
        let out = edit(&mut cfg)?;
        cfg.save(&self.inner.paths.config_file())?;
        Ok(out)
    }

    /// Loads project `name`, lets `edit` change its settings and saves them
    /// when `edit` succeeds (the save validates them first). Serialized with
    /// config edits; refused while the project is being set up, since setup
    /// writes the same file.
    pub(crate) async fn edit_project<T>(
        &self,
        name: &str,
        edit: impl FnOnce(&mut ProjectConfig) -> ApiResult<T>,
    ) -> ApiResult<T> {
        let _guard = self.inner.config_lock.lock().await;
        self.ensure_not_setting_up(name)?;
        let (_, mut project) = self.project(name)?;
        let out = edit(&mut project.config)?;
        project.config.save(project.dir())?;
        Ok(out)
    }

    /// Switches where project `name`'s Odoo runs (see
    /// [`setup::switch_odoo_runtime`]), serialized with config edits like
    /// [`Self::edit_project`]. Refused while the project is being set up,
    /// one of its databases is being worked on, or one of its instances
    /// runs (`409 odoo_container_in_use`). Returns the project as saved.
    pub(crate) async fn switch_odoo_runtime(
        &self,
        name: &str,
        container: bool,
    ) -> ApiResult<(GlobalConfig, LoadedProject, setup::RuntimeSwitch)> {
        let _guard = self.inner.config_lock.lock().await;
        let (cfg, mut project) = self.project(name)?;
        if project.config.odoo.container == container {
            return Ok((cfg, project, setup::RuntimeSwitch::default()));
        }
        self.ensure_not_setting_up(name)?;
        self.ensure_no_database_job(name)?;
        let running = self.running_instances(name)?;
        if !running.is_empty() {
            return Err(ApiError::conflict(
                "odoo_container_in_use",
                format!("stop the instances of {name} first: {}", running.join(", ")),
            ));
        }
        let switched = setup::switch_odoo_runtime(&cfg, &mut project, container).await?;
        Ok((cfg, project, switched))
    }

    /// The project `name`.
    pub(crate) fn project(&self, name: &str) -> ApiResult<(GlobalConfig, LoadedProject)> {
        let cfg = self.config()?;
        let project = launch::load_project(&cfg, name)?;
        Ok((cfg, project))
    }

    /// The modules project `name` can load: its own module folders first,
    /// then Odoo's and Enterprise's.
    pub(crate) fn modules(&self, name: &str) -> ApiResult<Vec<ModuleEntry>> {
        let (cfg, project) = self.project(name)?;
        let (community, enterprise) = project.config.resolve_sources(&cfg)?;
        let custom = project.config.resolved_addons_paths(project.dir());
        let mut source = vec![
            community.path.join("addons"),
            community.path.join("odoo").join("addons"),
        ];
        source.extend(enterprise.map(|e| e.path.clone()));
        Ok(list_modules(&custom, &source))
    }

    /// The module index of project `name`: every module its addons path
    /// holds, the copy Odoo loads, with its manifest. Scanned on the
    /// blocking pool (manifests kept from earlier scans are reused).
    pub(crate) async fn module_scan(&self, name: &str) -> ApiResult<Vec<IndexedModule>> {
        let (cfg, project) = self.project(name)?;
        let (community, enterprise) = project.config.resolve_sources(&cfg)?;
        let custom = project.config.resolved_addons_paths(project.dir());
        let folders = addons_folders(
            &community.path,
            enterprise.map(|e| e.path.as_path()),
            &custom,
        );
        let index = Arc::clone(self.inner.manager.module_index());
        tokio::task::spawn_blocking(move || index.scan(&folders))
            .await
            .map_err(|e| ApiError::internal(format!("module scan: {e}")))
    }

    /// The root process of every running instance this service knows of:
    /// its own and, through their PID files, those run elsewhere.
    pub(crate) fn running_pids(&self) -> ApiResult<Vec<(PortOwner, u32)>> {
        let mut out: Vec<(PortOwner, u32)> = self
            .inner
            .manager
            .list()
            .into_iter()
            .filter_map(|i| i.status.pid().filter(|&p| p != 0).map(|p| (i.owner, p)))
            .collect();
        for listed in self.run_dir().list()? {
            let Ok(record) = listed.record else { continue };
            let owner = record.owner();
            if out.iter().any(|(o, _)| *o == owner) || self.inner.manager.get(&owner).is_some() {
                continue;
            }
            if let RecordState::Running { pid, .. } = record.state() {
                out.push((owner, pid));
            }
        }
        Ok(out)
    }

    /// Samples the CPU and memory use of `pids`' process trees (blocking:
    /// reads the whole process table).
    pub(crate) fn sample_usage(&self, pids: &[u32]) -> HashMap<u32, Usage> {
        let mut monitor = self
            .inner
            .usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        monitor.sample(pids)
    }

    /// Instances this service runs whose Odoo runs in a container (pid 0
    /// while starting, running or stopping).
    pub(crate) fn container_instances(&self) -> Vec<PortOwner> {
        self.inner
            .manager
            .list()
            .into_iter()
            .filter(|i| i.status.pid() == Some(0))
            .map(|i| i.owner)
            .collect()
    }

    /// CPU and memory use of [`Service::container_instances`], from one
    /// engine sample each. Touches no socket when there is none of them;
    /// an engine that is off or cannot be reached gives no figures (logged),
    /// not an error.
    pub(crate) async fn container_usage(&self) -> ApiResult<Vec<(PortOwner, Usage)>> {
        let owners = self.container_instances();
        if owners.is_empty() {
            return Ok(Vec::new());
        }
        let cfg = self.config()?;
        let engine = match Engine::connect(&cfg.containers).await {
            Ok(e) => e,
            Err(e) => {
                tracing::debug!("container usage: {e}");
                return Ok(Vec::new());
            }
        };
        let keys: Vec<(String, String)> = owners
            .into_iter()
            .map(|o| (o.project, o.instance))
            .collect();
        let samples = container_stats::sample_instances(&engine, &keys).await;
        let usage = self
            .inner
            .usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .containers(samples);
        Ok(usage
            .into_iter()
            .map(|((project, instance), u)| (PortOwner::new(project, instance), u))
            .collect())
    }

    /// The running process of `owner` if another OdHive (or none) runs it.
    pub(crate) fn external(&self, owner: &PortOwner) -> ApiResult<Option<External>> {
        if self.inner.manager.get(owner).is_some() {
            return Ok(None);
        }
        let record = match self.run_dir().read(owner) {
            Ok(r) => r,
            Err(pidfile::PidFileError::Invalid(_)) => None,
            Err(e) => return Err(e.into()),
        };
        Ok(record.and_then(|record| match record.state() {
            RecordState::Running { pid, supervisor } => Some(External {
                record,
                pid,
                supervisor,
            }),
            RecordState::Stale { .. } => None,
        }))
    }

    /// Starts instance `id` of project `name`, or, with `replace`, restarts
    /// it with the current project settings (starting it if it is stopped).
    /// `once` is appended to that process's arguments only (e.g. `-u sale`).
    pub(crate) async fn start(
        &self,
        name: &str,
        id: &str,
        replace: bool,
        once: Vec<OsString>,
    ) -> ApiResult<InstanceInfo> {
        self.start_for(name, id, replace, once, None).await
    }

    /// [`Service::start`], from inside job `job` when set: that job's own
    /// work on the instance's database does not count.
    ///
    /// An instance is refused with `409 database_job_running` while another
    /// job creates, restores, deletes, copies, backs up or snapshots its
    /// database (a copy made from a database in use fails).
    pub(crate) async fn start_for(
        &self,
        name: &str,
        id: &str,
        replace: bool,
        once: Vec<OsString>,
        job: Option<u64>,
    ) -> ApiResult<InstanceInfo> {
        self.ensure_not_setting_up(name)?;
        let (cfg, project) = self.project(name)?;
        let target = Target {
            project: name.to_owned(),
            instance: Some(id.to_owned()),
        };
        let selected = project.select(&target)?;
        let owner = PortOwner::new(name, id);
        if let Some(ext) = self.external(&owner)? {
            return Err(ApiError::conflict(
                "running_elsewhere",
                format!(
                    "{owner} runs outside this OdHive (pid {}); stop it first",
                    ext.pid
                ),
            ));
        }
        let manager = &self.inner.manager;
        // Instances run elsewhere keep their database and their ports.
        let mut reservations = Vec::new();
        let others = launch::running_records(&self.run_dir())?;
        let prepared = self.prepare(&cfg, &project, &selected).await?;
        let Some(mut plan) = prepared.plans.into_iter().next() else {
            return Err(ApiError::internal(format!("no plan for {owner}")));
        };
        plan.once = once;
        if let Some(db) = plan.spec.db.as_deref() {
            self.ensure_database_idle_except(name, db, job)?;
        }
        for rec in others {
            let other = rec.owner();
            if other == owner || manager.get(&other).is_some() {
                continue;
            }
            if rec.db.is_some() && rec.db == plan.spec.db {
                return Err(ApiError::conflict(
                    "database_in_use",
                    format!(
                        "database {:?} is already used by {other}",
                        rec.db.unwrap_or_default()
                    ),
                ));
            }
            if let Ok(r) = manager
                .registry()
                .reserve(other, rec.http_port, rec.gevent_port)
            {
                reservations.push(r);
            }
        }
        let database = plan.spec.db.clone();
        let info = if replace {
            manager.replace(plan).await?
        } else {
            manager.start(plan).await?
        };
        drop(reservations);
        if let Some(database) = database {
            self.check_mail_servers(&cfg, &project, owner, database);
        }
        Ok(info)
    }

    /// Stops instance `owner`: through the manager, or through its PID file
    /// when another OdHive runs it.
    pub(crate) async fn stop(&self, owner: &PortOwner) -> ApiResult<Stopped> {
        if let Some(info) = self.inner.manager.get(owner) {
            let outcome = self.inner.manager.stop(owner).await?;
            return Ok(Stopped::Managed {
                was_running: !info.status.is_terminal(),
                outcome,
            });
        }
        match self.external(owner)? {
            Some(ext) => {
                let stop =
                    pidfile::stop_recorded(&self.run_dir(), &ext.record, DEFAULT_STOP_TIMEOUT)
                        .await?;
                Ok(Stopped::External(stop))
            }
            None => Ok(Stopped::NotRunning),
        }
    }
}
