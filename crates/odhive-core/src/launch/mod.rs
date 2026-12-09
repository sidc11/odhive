//! From a registered project to runnable instances: find the project, write
//! its `odoo.conf`, build an [`InstancePlan`] per instance, and report what
//! runs according to the PID files.
//!
//! Instances are addressed as `<project>` (every instance) or
//! `<project>#<instance>` ([`Target`]).

use std::fmt;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use thiserror::Error;

use crate::autofix::Trusted;
use crate::conf::{self, ConfContext, ConfError, DATA_DIR};
use crate::config::{AppPaths, GlobalConfig, ProjectEntry, SourceEntry};
use crate::container::ContainerError;
use crate::container::odoo::instance::{ContainerConf, container_conf};
use crate::container::odoo::reach::{check_host_postgres, pg_plan};
use crate::container::odoo::tool::VENV_PYTHON;
use crate::container::odoo::{OdooContainerSpec, ToolEnv, has_venv};
use crate::db::PgTarget;
use crate::db::{ODOO_TOOL_TIMEOUT, OdooInContainer};
use crate::fsutil::DIR_MODE;
use crate::logs::LOGS_DIR;
use crate::mail::gateway::ContainerReach;
use crate::manager::{AutoFix, InstancePlan, ManagerError, Reload};
use crate::names::{self, NameError};
use crate::pidfile::{PidFileError, PidRecord, RecordState, RunDir};
use crate::ports::PortOwner;
use crate::project::{AutofixMode, Instance, ProjectConfig, ProjectError};
use crate::python::find_executable;
use crate::reload::watch::WatchOptions;
use crate::requirements::{self, InstallOptions, Installer};
use crate::schema::{self, OptionSchema, SchemaError, SchemaOrigin};
use crate::supervisor::ContainerLaunch;
use crate::venv::{VENV_DIR, VenvTool, venv_python};

/// Folder for cached option schemas, inside the app data dir.
pub const SCHEMA_CACHE_DIR: &str = "schema";

/// Interface Odoo listens on unless the project sets `http_interface`.
pub const DEFAULT_HTTP_INTERFACE: &str = "127.0.0.1";

/// Time allowed for option introspection.
const SCHEMA_TIMEOUT: Duration = Duration::from_secs(30);

/// The `odoo.conf` Odoo in a container reads (container paths), next to the
/// project's `odoo.conf`; mounted read-only into each instance container.
pub const CONTAINER_CONF_FILE: &str = "odoo.container.conf";

/// Time allowed to ask PostgreSQL on this machine what it listens on.
const HOST_PG_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors from finding or preparing a project.
#[derive(Debug, Error)]
pub enum LaunchError {
    /// `<project>[#<instance>]` is malformed.
    #[error("invalid target {0:?}: use <project> or <project>#<instance>")]
    BadTarget(String),
    /// A name in the target is invalid.
    #[error(transparent)]
    Name(#[from] NameError),
    /// No project with this name is registered.
    #[error("no project named {0:?}; see `odhive project list`")]
    UnknownProject(String),
    /// The project has no such instance.
    #[error("project {project:?} has no instance {instance:?} (instances: {known})")]
    UnknownInstance {
        /// Project name.
        project: String,
        /// Requested instance.
        instance: String,
        /// Instances it has.
        known: String,
    },
    /// The project file names another project.
    #[error("{path} belongs to project {found:?}, not {expected:?}")]
    NameMismatch {
        /// Project folder.
        path: PathBuf,
        /// Registered name.
        expected: String,
        /// Name in the file.
        found: String,
    },
    /// The project has no venv yet.
    #[error("{0} has no Python environment; run `odhive project setup {1}`")]
    NoVenv(PathBuf, String),
    /// The project's Odoo runs in a container and its venv volume is missing.
    #[error(
        "project {0:?} runs Odoo in a container and has no Python environment there yet; run `odhive project setup {0}`"
    )]
    NoContainerVenv(String),
    /// Odoo in a container could not be prepared (engine, image, network,
    /// paths, or PostgreSQL on this machine unreachable from a container).
    #[error(transparent)]
    Container(#[from] ContainerError),
    /// `odoo-bin` is missing from the Community source.
    #[error("{0} not found; is the Odoo source still there?")]
    NoOdooBin(PathBuf),
    /// The project file is invalid or its sources are unknown.
    #[error(transparent)]
    Project(#[from] ProjectError),
    /// `odoo.conf` could not be written.
    #[error(transparent)]
    Conf(#[from] ConfError),
    /// The option schema could not be loaded.
    #[error(transparent)]
    Schema(#[from] SchemaError),
    /// An instance plan could not be built.
    #[error(transparent)]
    Manager(#[from] ManagerError),
    /// PID files could not be read.
    #[error(transparent)]
    PidFile(#[from] PidFileError),
    /// The project's feature state (`features.json`) could not be read, so
    /// the database of the current feature is unknown.
    #[error(transparent)]
    Feature(#[from] crate::feature::manage::ManageError),
    /// The project's OdHive PostgreSQL container could not be used.
    #[error(transparent)]
    Postgres(#[from] crate::pgsource::PgSourceError),
    /// A project folder could not be created.
    #[error("{path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
}

/// `<project>` or `<project>#<instance>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    /// Project name.
    pub project: String,
    /// One instance, or `None` for all of them.
    pub instance: Option<String>,
}

impl Target {
    /// Every instance of `project`.
    #[must_use]
    pub fn project(project: impl Into<String>) -> Self {
        Self {
            project: project.into(),
            instance: None,
        }
    }

    /// Whether `owner` is addressed by this target.
    #[must_use]
    pub fn matches(&self, owner: &PortOwner) -> bool {
        owner.project == self.project && self.instance.as_ref().is_none_or(|i| *i == owner.instance)
    }
}

impl FromStr for Target {
    type Err = LaunchError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (project, instance) = match s.split_once('#') {
            Some((p, i)) if !i.contains('#') => (p, Some(i)),
            Some(_) => return Err(LaunchError::BadTarget(s.to_owned())),
            None => (s, None),
        };
        names::validate_project_name(project)?;
        if let Some(i) = instance {
            names::validate_instance_id(i)?;
        }
        Ok(Self {
            project: project.to_owned(),
            instance: instance.map(str::to_owned),
        })
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.instance {
            Some(i) => write!(f, "{}#{i}", self.project),
            None => f.write_str(&self.project),
        }
    }
}

/// A registered project and its settings.
#[derive(Debug, Clone)]
pub struct LoadedProject {
    /// Registry entry (name and folder).
    pub entry: ProjectEntry,
    /// `odhive.toml`.
    pub config: ProjectConfig,
}

impl LoadedProject {
    /// Project folder.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.entry.path
    }

    /// The project's log folder.
    #[must_use]
    pub fn logs_dir(&self) -> PathBuf {
        self.entry.path.join(LOGS_DIR)
    }

    /// The instances `target` selects, in project order.
    ///
    /// # Errors
    /// [`LaunchError::UnknownInstance`].
    pub fn select(&self, target: &Target) -> Result<Vec<&Instance>, LaunchError> {
        let all = &self.config.instances;
        match &target.instance {
            None => Ok(all.iter().collect()),
            Some(id) => all
                .iter()
                .find(|i| i.id == *id)
                .map(|i| vec![i])
                .ok_or_else(|| LaunchError::UnknownInstance {
                    project: self.config.name.clone(),
                    instance: id.clone(),
                    known: all
                        .iter()
                        .map(|i| i.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                }),
        }
    }
}

/// Finds `name` in the registry and loads its `odhive.toml`.
///
/// # Errors
/// [`LaunchError::UnknownProject`], [`LaunchError::NameMismatch`] or
/// [`LaunchError::Project`].
pub fn load_project(cfg: &GlobalConfig, name: &str) -> Result<LoadedProject, LaunchError> {
    let entry = cfg
        .projects
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| LaunchError::UnknownProject(name.to_owned()))?
        .clone();
    let config = ProjectConfig::load(&entry.path)?;
    if config.name != entry.name {
        return Err(LaunchError::NameMismatch {
            path: entry.path,
            expected: entry.name,
            found: config.name,
        });
    }
    Ok(LoadedProject { entry, config })
}

/// What [`prepare`] produced.
#[derive(Debug, Clone)]
pub struct Prepared {
    /// One plan per selected instance.
    pub plans: Vec<InstancePlan>,
    /// The written `odoo.conf`.
    pub conf: PathBuf,
    /// Where the option schema came from.
    pub schema_origin: SchemaOrigin,
    /// Custom addons folders left out of `addons_path`: missing, or without
    /// any module (Odoo refuses an addons folder with no module in it).
    pub skipped_addons: Vec<PathBuf>,
    /// Why the project's requirements could not be read for the dependency
    /// auto-fix (only the built-in table is trusted then).
    pub trusted_error: Option<String>,
    /// Odoo in a container: the `odoo.conf` it reads ([`CONTAINER_CONF_FILE`]);
    /// `None` for a project running on this machine.
    pub container_conf: Option<PathBuf>,
    /// Odoo in a container: a line for the user about how PostgreSQL on this
    /// machine is reached (see [`crate::container::odoo::reach::HostListen::note`]).
    pub container_note: Option<String>,
    /// Odoo in a container: where the database tools run `odoo-bin` (the
    /// project's tool container, with [`CONTAINER_CONF_FILE`] mounted and
    /// the instances' PostgreSQL network); `None` on this machine.
    pub odoo_tools: Option<OdooInContainer>,
    /// Odoo in a container with the mail catcher on: where the catcher must
    /// also listen for the instance containers (hand it to
    /// [`crate::mail::catcher::Catchers::reach_containers`]): the engine
    /// gateways, or on a rootless engine a Unix socket in the data folder
    /// (the instance containers then run the relay); empty otherwise.
    pub mail_reach: ContainerReach,
}

/// The tool container environment of `project` (Odoo in a container): the
/// Community source, then Enterprise and the project's addons folders that
/// hold modules (the folders the requirements come from), and `data/`.
#[must_use]
pub fn tool_env(
    cfg: &GlobalConfig,
    project: &LoadedProject,
    community: &SourceEntry,
    enterprise: Option<&SourceEntry>,
) -> ToolEnv {
    let dir = project.dir();
    let mut addons: Vec<PathBuf> = enterprise.iter().map(|e| e.path.clone()).collect();
    addons.extend(
        project
            .config
            .resolved_addons_paths(dir)
            .into_iter()
            .filter(|p| has_modules(p)),
    );
    ToolEnv::new(
        cfg.containers.clone(),
        &project.config.name,
        community.odoo_version,
        community.path.clone(),
        addons,
        dir.join(DATA_DIR),
    )
}

/// Where the dependency auto-fix installs: the project's tool container
/// when its Odoo runs in a container (`[odoo] container`), else `host`.
#[must_use]
pub fn installer(
    cfg: &GlobalConfig,
    project: &LoadedProject,
    community: &SourceEntry,
    enterprise: Option<&SourceEntry>,
    host: InstallOptions,
) -> Installer {
    if project.config.odoo.container {
        Installer::container(tool_env(cfg, project, community, enterprise))
    } else {
        Installer::Host(host)
    }
}

/// Writes the project's `odoo.conf` and builds the plans of `instances`.
///
/// `addons_path` lists Community `addons`, Enterprise, then the project's own
/// folders that contain at least one module; those folders are also what
/// Smart Reload watches (Odoo's own sources are not). `http_interface` defaults to
/// [`DEFAULT_HTTP_INTERFACE`], so a new instance is reachable from this
/// machine only. `mail_port` is the project's running mail catcher: Odoo's
/// mail goes there (see [`conf::MAIL_KEYS`]).
///
/// # Errors
/// See [`LaunchError`].
pub async fn prepare(
    cfg: &GlobalConfig,
    paths: &AppPaths,
    project: &LoadedProject,
    instances: &[&Instance],
    mail_port: Option<u16>,
) -> Result<Prepared, LaunchError> {
    let dir = project.dir();
    let (community, enterprise) = project.config.resolve_sources(cfg)?;
    // Odoo in a container runs the venv in its volume: no host `.venv`.
    let in_container = project.config.odoo.container;
    let python = if in_container {
        PathBuf::from(VENV_PYTHON)
    } else {
        venv_python(&dir.join(VENV_DIR))
    };
    if !in_container && !python.is_file() {
        return Err(LaunchError::NoVenv(
            dir.join(VENV_DIR),
            project.config.name.clone(),
        ));
    }
    let odoo_bin = community.path.join("odoo-bin");
    if !odoo_bin.is_file() {
        return Err(LaunchError::NoOdooBin(odoo_bin));
    }
    for sub in [DATA_DIR, LOGS_DIR] {
        let p = dir.join(sub);
        DirBuilder::new()
            .recursive(true)
            .mode(DIR_MODE)
            .create(&p)
            .map_err(|source| LaunchError::Io { path: p, source })?;
    }

    // The host can't run the container's Python: the cached or bundled
    // schema is used.
    let loaded = schema::load_schema(
        community,
        (!in_container).then_some(python.as_path()),
        &paths.data_dir.join(SCHEMA_CACHE_DIR),
        SCHEMA_TIMEOUT,
    )
    .await?;

    // An OdHive PostgreSQL container is started and must accept logins
    // before Odoo starts; its connection goes into odoo.conf only.
    let pg = crate::pgsource::ensure_ready(
        &cfg.containers,
        &paths.data_dir,
        &project.config,
        crate::pgsource::READY_TIMEOUT,
    )
    .await?;
    let StartConf {
        ctx,
        mut config,
        skipped_addons,
    } = start_conf(&project.config, dir, community, enterprise, mail_port);
    if let Some(pg) = &pg {
        pg.apply(&mut config.odoo_options);
    }
    // Smart Reload watches the custom folders Odoo loads modules from.
    let watched: Vec<PathBuf> = project
        .config
        .resolved_addons_paths(dir)
        .into_iter()
        .filter(|p| !skipped_addons.contains(p))
        .collect();

    let conf = conf::write_conf(&config, dir, &ctx, Some(&loaded.schema))?;
    let container = if in_container {
        Some(
            container_launch(
                &tool_env(cfg, project, community, enterprise),
                project,
                &ctx,
                &config,
                &loaded.schema,
            )
            .await?,
        )
    } else {
        None
    };

    let mut trusted_error = None;
    let trusted = if instances.iter().all(|i| i.autofix_mode == AutofixMode::Off) {
        Arc::new(Trusted::builtin())
    } else {
        // Same sources as the requirements install of `project setup`.
        let mut extra: Vec<PathBuf> = enterprise.iter().map(|e| e.path.clone()).collect();
        extra.extend(
            project
                .config
                .resolved_addons_paths(dir)
                .into_iter()
                .filter(|p| has_modules(p)),
        );
        match requirements::collect(&community.path, &extra) {
            Ok(plan) => Arc::new(Trusted::from_plan(&plan)),
            Err(e) => {
                trusted_error = Some(e.to_string());
                Arc::new(Trusted::builtin())
            }
        }
    };
    // uv venvs have no pip; uv installs into any venv.
    let uv = std::env::var_os("PATH").and_then(|p| find_executable(&p, "uv"));
    let install = installer(
        cfg,
        project,
        community,
        enterprise,
        InstallOptions::new(python.clone(), VenvTool::prefer_uv(uv)),
    );

    // The current feature's instance runs on the feature's database.
    let feature_db = crate::feature::manage::current_database(dir, &project.config)?;
    let plans = instances
        .iter()
        .map(|i| {
            let mut plan = InstancePlan::for_instance(
                &project.config,
                dir,
                &i.id,
                python.clone(),
                odoo_bin.clone(),
                Some(container.as_ref().map_or(&conf, |c| &c.conf).clone()),
            )?;
            if let Some((id, db)) = &feature_db
                && *id == i.id
            {
                plan.spec.db = Some(db.clone());
            }
            if let Some(c) = &container {
                plan.spec.container = Some(c.for_instance(&i.id));
            }
            plan.autofix = Some(AutoFix {
                mode: i.autofix_mode,
                install: install.clone(),
                trusted: trusted.clone(),
            });
            plan.reload = Some(Reload {
                mode: i.reload_mode,
                roots: watched.clone(),
                watch: WatchOptions::default(),
            });
            Ok(plan)
        })
        .collect::<Result<Vec<_>, ManagerError>>()?;
    Ok(Prepared {
        plans,
        conf,
        schema_origin: loaded.origin,
        skipped_addons,
        trusted_error,
        container_conf: container.as_ref().map(|c| c.conf.clone()),
        odoo_tools: container
            .as_ref()
            .map(|c| c.odoo_tools(cfg, project, community, enterprise)),
        mail_reach: container
            .as_ref()
            .map(|c| c.mail_reach.clone())
            .unwrap_or_default(),
        container_note: container.and_then(|c| c.note),
    })
}

/// What [`container_launch`] prepared for a project's instance containers.
#[derive(Debug, Clone)]
struct PreparedContainer {
    /// Connected engine.
    engine: crate::container::Engine,
    /// The spec every instance container starts from (no instance yet).
    spec: OdooContainerSpec,
    /// The container's `odoo.conf` on the host.
    conf: PathBuf,
    /// See [`Prepared::container_note`].
    note: Option<String>,
    /// See [`Prepared::mail_reach`].
    mail_reach: ContainerReach,
}

impl PreparedContainer {
    /// Where the database tools run `odoo-bin` for this project.
    fn odoo_tools(
        &self,
        cfg: &GlobalConfig,
        project: &LoadedProject,
        community: &SourceEntry,
        enterprise: Option<&SourceEntry>,
    ) -> OdooInContainer {
        let mut tool = tool_env(cfg, project, community, enterprise);
        tool.mounts.conf = Some(self.conf.clone());
        OdooInContainer {
            tool,
            network: self.spec.network.clone(),
            timeout: ODOO_TOOL_TIMEOUT,
        }
    }

    fn for_instance(&self, instance: &str) -> ContainerLaunch {
        let mut spec = self.spec.clone();
        spec.instance = Some(instance.to_owned());
        ContainerLaunch {
            engine: self.engine.clone(),
            spec,
            mail_relay: self.mail_reach.relayed(),
        }
    }
}

/// Odoo in a container: connects to the engine (refused while containers
/// are off), reuses or builds the image, checks the venv volume exists, sets
/// up how PostgreSQL is reached (the M16 container's network, or PostgreSQL
/// on this machine, refused when it listens on `localhost` only), and writes
/// [`CONTAINER_CONF_FILE`] from the native start's `ctx` and `config`.
async fn container_launch(
    env: &ToolEnv,
    project: &LoadedProject,
    ctx: &ConfContext,
    config: &ProjectConfig,
    schema: &OptionSchema,
) -> Result<PreparedContainer, LaunchError> {
    let dir = project.dir();
    let name = &project.config.name;
    let engine = env.connect().await?;
    let image = env.prepare(&engine).await?;
    if !has_venv(&engine, name, &image.python).await? {
        return Err(LaunchError::NoContainerVenv(name.clone()));
    }
    let pg_container = project.config.postgres.container.as_deref();
    let pg = pg_plan(&engine, pg_container).await?;
    let mail_reach = if ctx.mail_port.is_some() {
        crate::container::odoo::reach::mail_reach(&engine, pg.network.as_deref(), &env.mounts.data)
            .await
    } else {
        ContainerReach::default()
    };
    let note = if pg_container.is_none() {
        let target = PgTarget::for_project(&config.odoo_options, &config.env);
        let listen =
            check_host_postgres(&target, config.odoo_options.get("db_host"), HOST_PG_TIMEOUT).await;
        listen.require()?;
        listen.note()
    } else {
        None
    };

    let path = dir.join(CONTAINER_CONF_FILE);
    let mut mounts = env.mounts.clone();
    mounts.conf = Some(path.clone());
    let ContainerConf { ctx, options } = container_conf(
        ctx,
        &config.odoo_options,
        dir,
        &mounts,
        &pg.reach,
        mail_reach.relayed(),
    )?;
    let mut inside = config.clone();
    inside.odoo_options = options;
    conf::write_conf_at(&inside, &path, &ctx, Some(schema))?;

    Ok(PreparedContainer {
        engine,
        spec: OdooContainerSpec {
            project: name.clone(),
            instance: None,
            image: image.image,
            odoo_major: env.version.major,
            user: image.user,
            mounts,
            ports: None,
            network: pg.network,
            cmd: Vec::new(),
            env: std::collections::BTreeMap::new(),
        },
        conf: path,
        note,
        mail_reach,
    })
}

/// What a start writes into `odoo.conf`: the project's options with
/// [`DEFAULT_HTTP_INTERFACE`] unless set, and the addons path without the
/// project's folders that hold no module yet (Odoo refuses those), and the
/// mail catcher's port while it is on.
#[derive(Debug, Clone)]
pub struct StartConf {
    /// Generated paths.
    pub ctx: ConfContext,
    /// The project with the start defaults applied.
    pub config: ProjectConfig,
    /// Custom addons folders left out of `addons_path`.
    pub skipped_addons: Vec<PathBuf>,
}

/// See [`StartConf`].
#[must_use]
pub fn start_conf(
    project: &ProjectConfig,
    dir: &Path,
    community: &SourceEntry,
    enterprise: Option<&SourceEntry>,
    mail_port: Option<u16>,
) -> StartConf {
    let mut ctx = ConfContext::for_project(project, dir, community, enterprise);
    ctx.mail_port = mail_port;
    let skipped_addons: Vec<PathBuf> = project
        .resolved_addons_paths(dir)
        .into_iter()
        .filter(|p| !has_modules(p))
        .collect();
    ctx.addons_paths.retain(|p| !skipped_addons.contains(p));
    let mut config = project.clone();
    config
        .odoo_options
        .0
        .entry("http_interface".into())
        .or_insert_with(|| DEFAULT_HTTP_INTERFACE.into());
    StartConf {
        ctx,
        config,
        skipped_addons,
    }
}

/// Whether `dir` holds at least one module (a subfolder with a manifest).
#[must_use]
pub fn has_modules(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.path().join("__manifest__.py").is_file())
    })
}

/// Where one instance stands, from the PID files. Read-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct InstanceState {
    /// The instance.
    #[serde(flatten)]
    pub owner: PortOwner,
    /// Database it uses (or would use).
    pub db: String,
    /// Its PID record, if there is one.
    #[serde(skip)]
    pub record: Option<PidRecord>,
    /// What the record says, if there is one; `None` = stopped.
    pub run: Option<RecordState>,
}

impl InstanceState {
    /// The process runs.
    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(self.run, Some(RecordState::Running { .. }))
    }
}

/// The state of every instance of `project` that `target` selects.
///
/// # Errors
/// [`LaunchError::UnknownInstance`] or I/O errors reading the run dir.
pub fn states(
    run: &RunDir,
    project: &LoadedProject,
    target: &Target,
) -> Result<Vec<InstanceState>, LaunchError> {
    let name = &project.config.name;
    project
        .select(target)?
        .into_iter()
        .map(|i| {
            let owner = PortOwner::new(name, &i.id);
            let record = match run.read(&owner) {
                Ok(r) => r,
                // Unusable files are cleaned up by the next recovery.
                Err(PidFileError::Invalid(_)) => None,
                Err(e) => return Err(e.into()),
            };
            Ok(InstanceState {
                db: record
                    .as_ref()
                    .and_then(|r| r.db.clone())
                    .unwrap_or_else(|| i.db_name(name)),
                run: record.as_ref().map(PidRecord::state),
                record,
                owner,
            })
        })
        .collect()
}

/// Every valid record whose process runs, across all projects.
///
/// # Errors
/// I/O errors reading the run dir.
pub fn running_records(run: &RunDir) -> Result<Vec<PidRecord>, LaunchError> {
    Ok(run
        .list()?
        .into_iter()
        .filter_map(|l| l.record.ok())
        .filter(|r| matches!(r.state(), RecordState::Running { .. }))
        .collect())
}

#[cfg(test)]
mod tests;
