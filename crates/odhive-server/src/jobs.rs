//! Background jobs: work that takes too long for one request (cloning a
//! source, setting up a project's Python environment, creating a database).
//!
//! A request starts a job and gets its [`Job`] back at once. Progress is
//! published as [`JobEvent`]s (sent over the WebSocket) and kept on the job
//! itself: its steps, the last [`MAX_OUTPUT_LINES`] lines of tool output and,
//! once it ends, its result or error. Only one job per [`JobKind`] runs at a
//! time. Cancelling a job drops its work, which kills the tool it runs and
//! removes what it left half done.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use odhive_core::config::SourceEntry;
use odhive_core::db::{
    Backup, BackupEvent, CreateEvent, CreatedDatabase, DeleteEvent, DeletedDatabase,
    DuplicateEvent, DuplicatedDatabase, MadeSafe, MakeSafeEvent, RestoreEvent, RestoredDatabase,
    RestoredSnapshot, Snapshot, SnapshotEvent,
};
use odhive_core::events::{Subscription, Topic};
use odhive_core::feature::switch::{SwitchEvent, SwitchOutcome};
use odhive_core::preset::import::{ImportEvent, Imported};
use odhive_core::requirements::InstallEvent;
use odhive_core::setup::{EnvReport, SetupEvent};
use odhive_core::sources::CloneEvent;
use odhive_core::testrun::{RunRecord, TestEvent};
use odhive_core::venv::VenvEvent;
use serde::Serialize;
use tokio::sync::{oneshot, watch};
use utoipa::ToSchema;

use crate::api::error::{ApiError, ErrorBody};
use crate::api::features::{CreatedFeature, FeatureEvent, FinishedFeature};

/// Tool output lines kept per job.
pub const MAX_OUTPUT_LINES: usize = 200;

/// Steps kept per job (the oldest go first).
pub const MAX_STEPS: usize = 200;

/// Ended jobs kept in memory (the oldest go first).
pub const MAX_FINISHED_JOBS: usize = 50;

/// Job events held per subscriber.
const JOB_EVENT_CAPACITY: usize = 1024;

/// What a job does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobKind {
    /// Shallow-clones Odoo Community and registers it.
    Clone {
        /// Odoo series, e.g. `19.0`.
        version: String,
    },
    /// Creates a project's venv and installs its requirements.
    Setup {
        /// Project name.
        project: String,
    },
    /// Creates an Odoo database for a project.
    CreateDatabase {
        /// Project name.
        project: String,
        /// Database name.
        database: String,
    },
    /// Restores an uploaded dump as a database of a project.
    RestoreDatabase {
        /// Project name.
        project: String,
        /// Database name.
        database: String,
    },
    /// Deletes a database of a project with its filestore.
    DeleteDatabase {
        /// Project name.
        project: String,
        /// Database name.
        database: String,
    },
    /// Copies a database of a project with its filestore.
    DuplicateDatabase {
        /// Project name.
        project: String,
        /// Name of the copy.
        database: String,
        /// The database copied.
        source: String,
    },
    /// Backs up a database of a project into its `backups/` folder.
    BackupDatabase {
        /// Project name.
        project: String,
        /// Database name.
        database: String,
    },
    /// Takes a snapshot of a database of a project.
    SnapshotDatabase {
        /// Project name.
        project: String,
        /// Database name.
        database: String,
    },
    /// Makes a database of a project client-safe in place (snapshot
    /// first).
    MakeDatabaseSafe {
        /// Project name.
        project: String,
        /// Database name.
        database: String,
    },
    /// Creates an OdHive PostgreSQL container (pulling its image first).
    CreateContainer {
        /// Container name.
        name: String,
    },
    /// Puts a database of a project back as a snapshot has it.
    RestoreSnapshot {
        /// Project name.
        project: String,
        /// Database name.
        database: String,
        /// The snapshot.
        snapshot: String,
    },
    /// Runs Odoo tests of a project on a throwaway database (one at a time
    /// per project).
    TestRun {
        /// Project name.
        project: String,
    },
    /// Switches a project to another feature (or back to its base branch):
    /// branches, database and instances (one at a time per project).
    SwitchFeature {
        /// Project name.
        project: String,
    },
    /// Makes a feature of a project: its branches, its database (a copy of
    /// the instance's database, when asked) and its `[[features]]` entry.
    CreateFeature {
        /// Project name.
        project: String,
        /// Feature name.
        feature: String,
        /// The feature's database.
        database: String,
        /// The database copied into it; `null` when it starts empty.
        source: Option<String>,
    },
    /// Finishes a feature of a project: deletes its merged branches and its
    /// `[[features]]` entry, and drops its database when asked.
    FinishFeature {
        /// Project name.
        project: String,
        /// Feature name.
        feature: String,
        /// The database dropped; `null` when it is kept.
        database: Option<String>,
    },
    /// Imports a reviewed preset: clones its repositories, creates the
    /// project with its settings and sets it up.
    ImportPreset {
        /// Project name.
        project: String,
    },
}

impl JobKind {
    /// The project whose features (branches, `[[features]]` entries,
    /// current feature) this job changes: a feature switch, creation or
    /// finish. One of them runs per project at a time.
    #[must_use]
    pub fn feature_project(&self) -> Option<&str> {
        match self {
            Self::SwitchFeature { project }
            | Self::CreateFeature { project, .. }
            | Self::FinishFeature { project, .. } => Some(project),
            _ => None,
        }
    }

    /// The project whose database this job creates, restores, deletes,
    /// copies or backs up.
    #[must_use]
    pub fn database_project(&self) -> Option<&str> {
        self.database().map(|(project, _)| project)
    }

    /// Project and database this job creates, restores, deletes, makes as
    /// a copy or backs up.
    #[must_use]
    pub fn database(&self) -> Option<(&str, &str)> {
        match self {
            Self::CreateDatabase { project, database }
            | Self::RestoreDatabase { project, database }
            | Self::DeleteDatabase { project, database }
            | Self::BackupDatabase { project, database }
            | Self::SnapshotDatabase { project, database }
            | Self::MakeDatabaseSafe { project, database }
            | Self::RestoreSnapshot {
                project, database, ..
            }
            | Self::DuplicateDatabase {
                project, database, ..
            } => Some((project, database)),
            _ => None,
        }
    }

    /// Whether this job works on database `database` of `project`: the one
    /// it creates, restores, deletes, makes or backs up, or the one it
    /// copies.
    #[must_use]
    pub fn touches(&self, project: &str, database: &str) -> bool {
        if self.database() == Some((project, database)) {
            return true;
        }
        match self {
            Self::DuplicateDatabase {
                project: p, source, ..
            } => p == project && source == database,
            Self::CreateFeature {
                project: p,
                database: d,
                source,
                ..
            } => p == project && (d == database || source.as_deref() == Some(database)),
            Self::FinishFeature {
                project: p,
                database: Some(d),
                ..
            } => p == project && d == database,
            _ => false,
        }
    }
}

/// Where a job stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Still working.
    Running,
    /// Done; see `result`.
    Succeeded,
    /// Ended with an error; see `error`.
    Failed,
    /// Cancelled; what it had done is undone.
    Cancelled,
}

/// One step of a job's progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, ToSchema)]
#[serde(tag = "job", rename_all = "snake_case")]
pub enum JobStep {
    /// Progress of a clone.
    Clone(CloneEvent),
    /// Progress of a project setup.
    Setup(SetupEvent),
    /// Progress of a database creation.
    CreateDatabase(CreateEvent),
    /// Progress of a database restore.
    RestoreDatabase(RestoreEvent),
    /// Progress of a database deletion.
    DeleteDatabase(DeleteEvent),
    /// Progress of a database copy.
    DuplicateDatabase(DuplicateEvent),
    /// Progress of a database backup.
    BackupDatabase(BackupEvent),
    /// Progress of a snapshot.
    SnapshotDatabase(SnapshotEvent),
    /// Progress of a snapshot restore.
    RestoreSnapshot(SnapshotEvent),
    /// Progress of making a database safe.
    MakeDatabaseSafe(MakeSafeEvent),
    /// Progress of a test run.
    TestRun(TestEvent),
    /// Progress of a feature switch.
    SwitchFeature(SwitchEvent),
    /// Progress of making a feature.
    CreateFeature(FeatureEvent),
    /// Progress of finishing a feature.
    FinishFeature(FeatureEvent),
    /// Progress of a preset import (its setup reports `setup` steps).
    ImportPreset(ImportEvent),
}

/// What a successful job produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobResult {
    /// The cloned source, registered.
    Clone {
        /// The new source.
        source: SourceEntry,
    },
    /// The project's environment.
    Setup {
        /// What was set up.
        report: EnvReport,
    },
    /// The new database.
    CreateDatabase {
        /// What was created.
        database: CreatedDatabase,
    },
    /// The restored database.
    RestoreDatabase {
        /// What was restored.
        database: RestoredDatabase,
    },
    /// The deleted database.
    DeleteDatabase {
        /// What was deleted.
        database: DeletedDatabase,
        /// The snapshot taken first, when asked.
        snapshot: Option<Snapshot>,
    },
    /// The copy.
    DuplicateDatabase {
        /// What was made.
        database: DuplicatedDatabase,
        /// Instances stopped because they ran on the source.
        stopped: Vec<String>,
        /// Those started again afterwards (instances run from a terminal
        /// are not).
        restarted: Vec<String>,
    },
    /// The new backup file.
    BackupDatabase {
        /// The file, in the project's `backups/` folder.
        backup: Backup,
        /// Older backups of the database deleted afterwards, as the
        /// project's `[backups] keep` asks.
        #[serde(default)]
        removed: Vec<String>,
    },
    /// The new snapshot.
    SnapshotDatabase {
        /// What was taken.
        snapshot: Snapshot,
        /// Instances stopped because they ran on the database.
        stopped: Vec<String>,
        /// Those started again afterwards.
        restarted: Vec<String>,
    },
    /// The database, made safe.
    MakeDatabaseSafe {
        /// What was done, with the snapshot taken first.
        database: MadeSafe,
        /// Instances stopped because they ran on the database.
        stopped: Vec<String>,
        /// Those started again afterwards, and the one asked to start.
        started: Vec<String>,
    },
    /// The new OdHive PostgreSQL container (not started).
    CreateContainer {
        /// What was created.
        container: crate::api::containers::ContainerView,
    },
    /// The database put back.
    RestoreSnapshot {
        /// What was restored.
        database: RestoredSnapshot,
        /// Instances stopped because they ran on the database.
        stopped: Vec<String>,
        /// Those started again afterwards.
        restarted: Vec<String>,
    },
    /// The ended test run (its status says how the tests went).
    TestRun {
        /// The run, as recorded in the project's `test-runs/`.
        run: RunRecord,
    },
    /// The ended watch mode runs after a Smart Reload, one per changed
    /// module (each status says how its tests went).
    TestWatch {
        /// The runs, as recorded in the project's `test-runs/`.
        runs: Vec<RunRecord>,
    },
    /// The feature switch done.
    SwitchFeature {
        /// What changed: branch, stashes, updated modules, instances.
        outcome: SwitchOutcome,
    },
    /// The new feature.
    CreateFeature {
        /// What was made.
        created: CreatedFeature,
    },
    /// The finished feature.
    FinishFeature {
        /// What was removed.
        finished: FinishedFeature,
    },
    /// The imported project.
    ImportPreset {
        /// What was made.
        imported: Imported,
    },
}

/// A background job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, ToSchema)]
pub struct Job {
    /// Id, unique while this service runs.
    pub id: u64,
    /// What it does.
    #[serde(flatten)]
    pub kind: JobKind,
    /// Where it stands.
    pub state: JobState,
    /// Start time, milliseconds since the Unix epoch.
    pub started_at: u64,
    /// End time, milliseconds since the Unix epoch.
    pub finished_at: Option<u64>,
    /// Progress steps, oldest first (tool output is in `output`).
    pub steps: Vec<JobStep>,
    /// The last lines of tool output.
    pub output: Vec<String>,
    /// Older output lines that are no longer kept.
    pub output_dropped: u64,
    /// Set when it succeeded.
    pub result: Option<JobResult>,
    /// Set when it failed.
    pub error: Option<ErrorBody>,
}

/// A change to a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, ToSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum JobEvent {
    /// A job was started.
    Started {
        /// The job.
        job: Job,
    },
    /// A job made progress.
    Step {
        /// Job id.
        id: u64,
        /// The step.
        step: JobStep,
    },
    /// A job's tool printed a line.
    Output {
        /// Job id.
        id: u64,
        /// The line.
        line: String,
    },
    /// A job ended (any state but `running`).
    Finished {
        /// The job as it ended.
        job: Job,
    },
}

/// The work of a job.
pub(crate) type Work = Pin<Box<dyn Future<Output = Result<JobResult, ApiError>> + Send>>;

/// The work of a job that ends itself when cancelled ([`Jobs::spawn_graceful`]):
/// `None` when it was cancelled.
pub(crate) type GracefulWork =
    Pin<Box<dyn Future<Output = Option<Result<JobResult, ApiError>>> + Send>>;

/// Completes when a graceful job is asked to stop ([`Jobs::spawn_graceful`]).
#[derive(Debug)]
pub(crate) struct CancelSignal(oneshot::Receiver<()>);

impl CancelSignal {
    /// Waits for the cancel; never completes when the job can no longer be
    /// cancelled.
    pub(crate) async fn cancelled(self) {
        if self.0.await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// The running and recently ended jobs. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Jobs {
    inner: Arc<Mutex<State>>,
    topic: Topic<JobEvent>,
}

#[derive(Debug, Default)]
struct State {
    next_id: u64,
    jobs: BTreeMap<u64, Slot>,
    /// Ended jobs, oldest first.
    finished: VecDeque<u64>,
}

#[derive(Debug)]
struct Slot {
    job: Job,
    output: VecDeque<String>,
    cancel: Option<oneshot::Sender<()>>,
    /// Turns `true` when the job ended.
    done: watch::Receiver<bool>,
}

impl Slot {
    fn view(&self) -> Job {
        Job {
            output: self.output.iter().cloned().collect(),
            ..self.job.clone()
        }
    }
}

impl Default for Jobs {
    fn default() -> Self {
        Self::new()
    }
}

impl Jobs {
    /// No jobs yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(State::default())),
            topic: Topic::new(JOB_EVENT_CAPACITY),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock leaves consistent data behind.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Events of every job from now on.
    #[must_use]
    pub fn subscribe(&self) -> Subscription<JobEvent> {
        self.topic.subscribe()
    }

    /// Every job, oldest first.
    #[must_use]
    pub fn list(&self) -> Vec<Job> {
        self.state().jobs.values().map(Slot::view).collect()
    }

    /// Job `id`.
    #[must_use]
    pub fn get(&self, id: u64) -> Option<Job> {
        self.state().jobs.get(&id).map(Slot::view)
    }

    /// The running job of this kind.
    #[must_use]
    pub fn running(&self, kind: &JobKind) -> Option<Job> {
        self.state()
            .jobs
            .values()
            .find(|s| s.job.state == JobState::Running && &s.job.kind == kind)
            .map(Slot::view)
    }

    /// Starts a job of `kind`; `work` gets a [`Reporter`] for its progress.
    /// Must be called within a tokio runtime. Cancelling it drops `work`.
    ///
    /// # Errors
    /// `409 job_running` when a job of the same kind runs.
    pub(crate) fn spawn(
        &self,
        kind: JobKind,
        work: impl FnOnce(Reporter) -> Work,
    ) -> Result<Job, ApiError> {
        let (job, cancel_rx, done_tx) = self.register(kind)?;
        let fut = work(self.reporter(job.id));
        let jobs = self.clone();
        let id = job.id;
        tokio::spawn(async move {
            let outcome = tokio::select! {
                r = fut => Some(r),
                Ok(()) = cancel_rx => None,
            };
            // The work is dropped here: its cleanup ran.
            jobs.finish(id, outcome);
            done_tx.send_replace(true);
        });
        Ok(job)
    }

    /// Like [`Jobs::spawn`], but a cancel is handed to `work` as a
    /// [`CancelSignal`] instead of dropping it, so it can undo what it did
    /// (async cleanup) and end itself; it returns `None` when it was
    /// cancelled.
    ///
    /// # Errors
    /// `409 job_running` when a job of the same kind runs.
    pub(crate) fn spawn_graceful(
        &self,
        kind: JobKind,
        work: impl FnOnce(Reporter, CancelSignal) -> GracefulWork,
    ) -> Result<Job, ApiError> {
        let (job, cancel_rx, done_tx) = self.register(kind)?;
        let fut = work(self.reporter(job.id), CancelSignal(cancel_rx));
        let jobs = self.clone();
        let id = job.id;
        tokio::spawn(async move {
            let outcome = fut.await;
            jobs.finish(id, outcome);
            done_tx.send_replace(true);
        });
        Ok(job)
    }

    fn reporter(&self, id: u64) -> Reporter {
        Reporter {
            jobs: self.clone(),
            id,
        }
    }

    /// Records a new running job of `kind`.
    fn register(
        &self,
        kind: JobKind,
    ) -> Result<(Job, oneshot::Receiver<()>, watch::Sender<bool>), ApiError> {
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let (done_tx, done_rx) = watch::channel(false);
        let mut st = self.state();
        if let Some(other) = st
            .jobs
            .values()
            .find(|s| s.job.state == JobState::Running && s.job.kind == kind)
        {
            return Err(ApiError::conflict(
                "job_running",
                format!("job {} does this already", other.job.id),
            ));
        }
        st.next_id += 1;
        let id = st.next_id;
        let job = Job {
            id,
            kind,
            state: JobState::Running,
            started_at: now_ms(),
            finished_at: None,
            steps: Vec::new(),
            output: Vec::new(),
            output_dropped: 0,
            result: None,
            error: None,
        };
        st.jobs.insert(
            id,
            Slot {
                job: job.clone(),
                output: VecDeque::new(),
                cancel: Some(cancel_tx),
                done: done_rx,
            },
        );
        self.topic.publish(JobEvent::Started { job: job.clone() });
        Ok((job, cancel_rx, done_tx))
    }

    fn finish(&self, id: u64, outcome: Option<Result<JobResult, ApiError>>) {
        let mut st = self.state();
        let Some(slot) = st.jobs.get_mut(&id) else {
            return;
        };
        slot.cancel = None;
        slot.job.finished_at = Some(now_ms());
        match outcome {
            Some(Ok(result)) => {
                slot.job.state = JobState::Succeeded;
                slot.job.result = Some(result);
            }
            Some(Err(e)) => {
                tracing::warn!(job = id, code = e.code, "job failed: {}", e.message);
                slot.job.state = JobState::Failed;
                slot.job.error = Some(e.body());
            }
            None => slot.job.state = JobState::Cancelled,
        }
        let job = slot.view();
        st.finished.push_back(id);
        while st.finished.len() > MAX_FINISHED_JOBS {
            if let Some(old) = st.finished.pop_front() {
                st.jobs.remove(&old);
            }
        }
        self.topic.publish(JobEvent::Finished { job });
    }

    /// Cancels job `id` and waits up to `wait` for it to end; returns the
    /// job as it is then. An ended job is returned as is.
    ///
    /// # Errors
    /// `404 unknown_job`.
    pub async fn cancel(&self, id: u64, wait: Duration) -> Result<Job, ApiError> {
        let mut done = {
            let mut st = self.state();
            let slot = st
                .jobs
                .get_mut(&id)
                .ok_or_else(|| ApiError::not_found("unknown_job", format!("no job {id}")))?;
            if let Some(tx) = slot.cancel.take() {
                let _ = tx.send(());
            }
            slot.done.clone()
        };
        let _ = tokio::time::timeout(wait, done.wait_for(|d| *d)).await;
        self.get(id)
            .ok_or_else(|| ApiError::not_found("unknown_job", format!("no job {id}")))
    }

    /// Cancels every running job and waits up to `wait` for them to end.
    pub async fn cancel_all(&self, wait: Duration) {
        let running: Vec<u64> = self
            .state()
            .jobs
            .values()
            .filter(|s| s.job.state == JobState::Running)
            .map(|s| s.job.id)
            .collect();
        let cancels = running.into_iter().map(|id| self.cancel(id, wait));
        for c in cancels {
            let _ = c.await;
        }
    }

    fn report(&self, id: u64, step: JobStep) {
        let mut st = self.state();
        let Some(slot) = st.jobs.get_mut(&id) else {
            return;
        };
        if slot.job.state != JobState::Running {
            return;
        }
        if let Some(line) = output_line(&step) {
            let line = line.to_owned();
            if slot.output.len() >= MAX_OUTPUT_LINES {
                slot.output.pop_front();
                slot.job.output_dropped += 1;
            }
            slot.output.push_back(line.clone());
            self.topic.publish(JobEvent::Output { id, line });
            return;
        }
        let steps = &mut slot.job.steps;
        // git prints progress many times per phase, Odoo once per module:
        // keep the latest only.
        let replaces = matches!(
            (steps.last(), &step),
            (
                Some(JobStep::Clone(CloneEvent::Progress { phase: a, .. })),
                JobStep::Clone(CloneEvent::Progress { phase: b, .. }),
            ) if a == b
        ) || matches!(
            (steps.last(), &step),
            (
                Some(JobStep::CreateDatabase(CreateEvent::Module { .. })),
                JobStep::CreateDatabase(CreateEvent::Module { .. }),
            )
        );
        if replaces {
            steps.pop();
        } else if steps.len() >= MAX_STEPS {
            steps.remove(0);
        }
        steps.push(step.clone());
        self.topic.publish(JobEvent::Step { id, step });
    }
}

fn output_line(step: &JobStep) -> Option<&str> {
    match step {
        JobStep::Setup(
            SetupEvent::Venv(VenvEvent::Output { line })
            | SetupEvent::Install(InstallEvent::Output { line }),
        )
        | JobStep::CreateDatabase(CreateEvent::Output { line })
        | JobStep::RestoreDatabase(RestoreEvent::Output { line })
        | JobStep::DeleteDatabase(DeleteEvent::Output { line })
        | JobStep::DuplicateDatabase(DuplicateEvent::Output { line })
        | JobStep::BackupDatabase(BackupEvent::Output { line })
        | JobStep::SnapshotDatabase(SnapshotEvent::Output { line })
        | JobStep::RestoreSnapshot(SnapshotEvent::Output { line })
        | JobStep::MakeDatabaseSafe(MakeSafeEvent::Output { line })
        | JobStep::TestRun(TestEvent::Output { line })
        | JobStep::SwitchFeature(SwitchEvent::Output { line })
        | JobStep::CreateFeature(FeatureEvent::Output { line })
        | JobStep::FinishFeature(FeatureEvent::Output { line }) => Some(line),
        _ => None,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Reports the progress of one job.
#[derive(Debug, Clone)]
pub(crate) struct Reporter {
    jobs: Jobs,
    id: u64,
}

impl Reporter {
    /// The job's id.
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Records `step` and publishes it.
    pub(crate) fn step(&self, step: JobStep) {
        self.jobs.report(self.id, step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use odhive_core::events::Delivery;

    #[test]
    fn a_copy_touches_its_source_and_the_copy() {
        let kind = JobKind::DuplicateDatabase {
            project: "shop".into(),
            database: "shop_copy".into(),
            source: "shop_main".into(),
        };
        assert_eq!(kind.database(), Some(("shop", "shop_copy")));
        assert_eq!(kind.database_project(), Some("shop"));
        assert!(kind.touches("shop", "shop_copy"));
        assert!(kind.touches("shop", "shop_main"));
        assert!(!kind.touches("shop", "other"));
        assert!(!kind.touches("other", "shop_main"));
        let delete = JobKind::DeleteDatabase {
            project: "shop".into(),
            database: "shop_main".into(),
        };
        assert!(delete.touches("shop", "shop_main"));
        assert!(!delete.touches("shop", "shop_copy"));
        let backup = JobKind::BackupDatabase {
            project: "shop".into(),
            database: "shop_main".into(),
        };
        assert_eq!(backup.database_project(), Some("shop"));
        assert!(backup.touches("shop", "shop_main"));
        assert!(!backup.touches("shop", "shop_copy"));
        let restore = JobKind::RestoreSnapshot {
            project: "shop".into(),
            database: "shop_main".into(),
            snapshot: "shop_main__snap_20261126090503".into(),
        };
        assert_eq!(restore.database(), Some(("shop", "shop_main")));
        assert!(restore.touches("shop", "shop_main"));
        let snap = JobKind::SnapshotDatabase {
            project: "shop".into(),
            database: "shop_main".into(),
        };
        assert!(snap.touches("shop", "shop_main"));
        assert!(!snap.touches("other", "shop_main"));
        let safe = JobKind::MakeDatabaseSafe {
            project: "shop".into(),
            database: "shop_main".into(),
        };
        assert_eq!(safe.database(), Some(("shop", "shop_main")));
        assert!(safe.touches("shop", "shop_main"));
        assert!(!safe.touches("shop", "shop_copy"));
        let clone = JobKind::Clone {
            version: "19.0".into(),
        };
        assert!(!clone.touches("shop", "shop_main"));
    }

    #[test]
    fn feature_jobs_touch_their_databases_and_belong_to_their_project() {
        let copy = JobKind::CreateFeature {
            project: "shop".into(),
            feature: "qr".into(),
            database: "shop_main_qr".into(),
            source: Some("shop_main".into()),
        };
        assert!(copy.touches("shop", "shop_main_qr"));
        assert!(copy.touches("shop", "shop_main"));
        assert!(!copy.touches("shop", "other"));
        assert!(!copy.touches("other", "shop_main"));
        let empty = JobKind::CreateFeature {
            project: "shop".into(),
            feature: "qr".into(),
            database: "shop_main_qr".into(),
            source: None,
        };
        assert!(!empty.touches("shop", "shop_main"));
        let drop = JobKind::FinishFeature {
            project: "shop".into(),
            feature: "qr".into(),
            database: Some("shop_main_qr".into()),
        };
        assert!(drop.touches("shop", "shop_main_qr"));
        let keep = JobKind::FinishFeature {
            project: "shop".into(),
            feature: "qr".into(),
            database: None,
        };
        assert!(!keep.touches("shop", "shop_main_qr"));
        for kind in [&copy, &drop, &keep] {
            assert_eq!(kind.feature_project(), Some("shop"));
            assert_eq!(kind.database(), None);
        }
        assert_eq!(
            JobKind::SwitchFeature {
                project: "shop".into()
            }
            .feature_project(),
            Some("shop")
        );
        assert_eq!(
            JobKind::TestRun {
                project: "shop".into()
            }
            .feature_project(),
            None
        );
        assert_eq!(setup_kind("shop").feature_project(), None);
    }

    fn setup_kind(p: &str) -> JobKind {
        JobKind::Setup { project: p.into() }
    }

    fn line(l: &str) -> JobStep {
        JobStep::Setup(SetupEvent::Install(InstallEvent::Output { line: l.into() }))
    }

    fn progress(phase: &str, percent: u8) -> JobStep {
        JobStep::Clone(CloneEvent::Progress {
            phase: phase.into(),
            percent: Some(percent),
        })
    }

    async fn wait_done(jobs: &Jobs, id: u64) -> Job {
        for _ in 0..200 {
            let job = jobs.get(id).expect("job");
            if job.state != JobState::Running {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job {id} did not end");
    }

    #[tokio::test]
    async fn a_job_reports_steps_and_output_then_its_result() {
        let jobs = Jobs::new();
        let mut sub = jobs.subscribe();
        let (go_tx, go_rx) = oneshot::channel::<()>();
        let job = jobs
            .spawn(setup_kind("shop"), |r| {
                Box::pin(async move {
                    for i in 0..(MAX_OUTPUT_LINES + 5) {
                        r.step(line(&format!("line {i}")));
                    }
                    r.step(progress("Receiving objects", 10));
                    r.step(progress("Receiving objects", 90));
                    r.step(progress("Resolving deltas", 50));
                    let _ = go_rx.await;
                    Ok(JobResult::Setup {
                        report: EnvReport {
                            base: None,
                            python: "/p/.venv/bin/python".into(),
                            installed: 0,
                        },
                    })
                })
            })
            .expect("spawn");
        assert_eq!(job.state, JobState::Running);

        // One job per kind; another kind is fine.
        let busy = jobs
            .spawn(setup_kind("shop"), |_| Box::pin(async { unreachable!() }))
            .expect_err("busy");
        assert_eq!(busy.code, "job_running");
        assert_eq!(
            jobs.running(&setup_kind("shop")).map(|j| j.id),
            Some(job.id)
        );

        tokio::time::sleep(Duration::from_millis(50)).await;
        let now = jobs.get(job.id).expect("job");
        assert_eq!(now.output.len(), MAX_OUTPUT_LINES);
        assert_eq!(now.output_dropped, 5);
        assert_eq!(now.output.first().map(String::as_str), Some("line 5"));
        assert_eq!(
            now.steps,
            vec![
                progress("Receiving objects", 90),
                progress("Resolving deltas", 50)
            ],
            "repeated progress of a phase is kept once"
        );

        go_tx.send(()).expect("go");
        let done = wait_done(&jobs, job.id).await;
        assert_eq!(done.state, JobState::Succeeded);
        assert!(done.result.is_some() && done.finished_at.is_some());

        let mut kinds = Vec::new();
        while let Ok(Delivery::Event(e)) = sub.try_recv() {
            kinds.push(match e {
                JobEvent::Started { .. } => "started",
                JobEvent::Step { .. } => "step",
                JobEvent::Output { .. } => "output",
                JobEvent::Finished { .. } => "finished",
            });
        }
        assert_eq!(kinds.first(), Some(&"started"));
        assert_eq!(kinds.last(), Some(&"finished"));
        assert_eq!(kinds.iter().filter(|k| **k == "step").count(), 3);
    }

    #[tokio::test]
    async fn database_creation_keeps_the_latest_module_step() {
        let jobs = Jobs::new();
        let kind = JobKind::CreateDatabase {
            project: "shop".into(),
            database: "shop_main".into(),
        };
        let (go_tx, go_rx) = oneshot::channel::<()>();
        let job = jobs
            .spawn(kind, |r| {
                Box::pin(async move {
                    let step = |s| JobStep::CreateDatabase(s);
                    r.step(step(CreateEvent::Step {
                        step: odhive_core::db::CreateStep::InstallModules,
                    }));
                    for index in 1..=3 {
                        r.step(step(CreateEvent::Module {
                            name: format!("m{index}"),
                            index,
                            total: 3,
                        }));
                        r.step(step(CreateEvent::Output {
                            line: format!("loading m{index}"),
                        }));
                    }
                    let _ = go_rx.await;
                    Err(ApiError::internal("stop"))
                })
            })
            .expect("spawn");
        tokio::time::sleep(Duration::from_millis(50)).await;
        let now = jobs.get(job.id).expect("job");
        assert_eq!(now.steps.len(), 2, "{:?}", now.steps);
        assert!(matches!(
            now.steps.last(),
            Some(JobStep::CreateDatabase(CreateEvent::Module {
                index: 3,
                ..
            }))
        ));
        assert_eq!(now.output.len(), 3);
        let _ = go_tx.send(());
        wait_done(&jobs, job.id).await;
    }

    struct Dropped(Arc<Mutex<bool>>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            *self.0.lock().expect("lock") = true;
        }
    }

    #[tokio::test]
    async fn cancel_drops_the_work_and_failures_keep_their_error() {
        let jobs = Jobs::new();
        let dropped = Arc::new(Mutex::new(false));
        let flag = Dropped(dropped.clone());
        let job = jobs
            .spawn(setup_kind("shop"), move |_| {
                Box::pin(async move {
                    let _flag = flag;
                    std::future::pending::<()>().await;
                    unreachable!()
                })
            })
            .expect("spawn");
        let cancelled = jobs
            .cancel(job.id, Duration::from_secs(5))
            .await
            .expect("cancel");
        assert_eq!(cancelled.state, JobState::Cancelled);
        assert!(*dropped.lock().expect("lock"), "cleanup ran");
        // Cancelling again returns the ended job.
        let again = jobs.cancel(job.id, Duration::from_secs(1)).await;
        assert_eq!(again.map(|j| j.state), Ok(JobState::Cancelled));
        assert_eq!(
            jobs.cancel(999, Duration::ZERO).await.map_err(|e| e.code),
            Err("unknown_job")
        );

        let failed = jobs
            .spawn(setup_kind("shop"), |_| {
                Box::pin(async { Err(ApiError::invalid("python", "no Python")) })
            })
            .expect("spawn after cancel");
        let failed = wait_done(&jobs, failed.id).await;
        assert_eq!(failed.state, JobState::Failed);
        assert_eq!(failed.error.map(|e| e.error), Some("python".to_owned()));
    }

    #[tokio::test]
    async fn a_graceful_job_cleans_up_before_it_ends() {
        let jobs = Jobs::new();
        let kind = JobKind::TestRun {
            project: "shop".into(),
        };
        let cleaned = Arc::new(Mutex::new(false));
        let flag = cleaned.clone();
        let job = jobs
            .spawn_graceful(kind.clone(), move |r, cancel| {
                Box::pin(async move {
                    cancel.cancelled().await;
                    // Async cleanup after the cancel, then the job ends.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    r.step(JobStep::TestRun(TestEvent::Output {
                        line: "dropped the copy".into(),
                    }));
                    *flag.lock().expect("lock") = true;
                    None
                })
            })
            .expect("spawn");
        // One run per project.
        let busy = jobs
            .spawn_graceful(kind.clone(), |_, _| Box::pin(async { None }))
            .expect_err("busy");
        assert_eq!(busy.code, "job_running");
        let other = jobs
            .spawn_graceful(
                JobKind::TestRun {
                    project: "other".into(),
                },
                |_, _| Box::pin(async { Some(Err(ApiError::internal("x"))) }),
            )
            .expect("another project");
        assert_eq!(wait_done(&jobs, other.id).await.state, JobState::Failed);

        let cancelled = jobs
            .cancel(job.id, Duration::from_secs(5))
            .await
            .expect("cancel");
        assert_eq!(cancelled.state, JobState::Cancelled);
        assert!(*cleaned.lock().expect("lock"), "cleanup ran before the end");
        assert_eq!(cancelled.output, ["dropped the copy"]);

        // A job that ends on its own keeps its result.
        let done = jobs
            .spawn_graceful(kind, |_, _| {
                Box::pin(async {
                    Some(Ok(JobResult::Setup {
                        report: EnvReport {
                            base: None,
                            python: "/p/.venv/bin/python".into(),
                            installed: 0,
                        },
                    }))
                })
            })
            .expect("spawn after the cancel");
        assert_eq!(wait_done(&jobs, done.id).await.state, JobState::Succeeded);
    }

    #[tokio::test]
    async fn only_the_newest_ended_jobs_are_kept() {
        let jobs = Jobs::new();
        let mut last = 0;
        for i in 0..(MAX_FINISHED_JOBS + 3) {
            let job = jobs
                .spawn(setup_kind(&format!("p{i}")), |_| {
                    Box::pin(async { Err(ApiError::internal("x")) })
                })
                .expect("spawn");
            wait_done(&jobs, job.id).await;
            last = job.id;
        }
        let list = jobs.list();
        assert_eq!(list.len(), MAX_FINISHED_JOBS);
        assert_eq!(list.last().map(|j| j.id), Some(last));
        assert!(jobs.get(1).is_none());
    }
}
