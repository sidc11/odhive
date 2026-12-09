//! `odhive start`, `restart` and `stop`.
//!
//! While the background service runs, these commands go through its API
//! (see `remote`). Without it, `start` runs in the foreground: it
//! supervises the instances, prints their log entries (the manager writes
//! them to `<project>/logs/<instance>.log`), and stops them on Ctrl+C.
//! `stop` works from any terminal through the PID files: it interrupts the
//! recorded process, and the supervising `start` sees it exit.
//!
//! A missing Python module is handled by the manager's auto-fix; `start`
//! prints what it does and, in `ask` mode or for an untrusted package, asks
//! on the terminal (without a terminal nothing is installed).
//!
//! Smart Reload (the instance's `reload_mode`) restarts instances when their
//! custom modules change; a crashed instance then waits for the fix instead
//! of ending the run.

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, IsTerminal, Write};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, bail};
use odhive_core::autofix::Trust;
use odhive_core::db::PgTarget;
use odhive_core::events::{Delivery, LogEvent};
use odhive_core::launch::{self, Target};
use odhive_core::logs::store::Record;
use odhive_core::mail::{self, catcher::Catchers};
use odhive_core::manager::{
    FixAction, InstanceEvent, InstanceInfo, Manager, ManagerEvent, ManagerOptions, Notice, Recovery,
};
use odhive_core::pgsource;
use odhive_core::pidfile::{self, RecordState};
use odhive_core::ports::PortOwner;
use odhive_core::reload::Action;
use odhive_core::requirements::Origin;
use odhive_core::schema::SchemaOrigin;
use odhive_core::supervisor::{DEFAULT_STOP_TIMEOUT, Event, ExitInfo, Status};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::{Ctx, say};

/// How often the run loop re-checks whether every instance has ended.
const CHECK_EVERY: Duration = Duration::from_millis(250);
/// How long the look at a database's own mail servers may take.
const MAIL_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// What to say when the production check holds back `action` of `owner`.
pub(super) fn production_hint(owner: &PortOwner, action: &str, message: &str) -> String {
    format!(
        "{owner} was not started: {message}.\n\
         Restore or duplicate it with a safety level, or `odhive {action} {owner} --anyway` \
         starts it as it is"
    )
}

/// Refuses when a plan's database is not neutralized and still live (the
/// production check, 17.4). A database the check can't read is left to
/// Odoo, which then reports the same problem.
async fn production_check(
    ctx: &Ctx,
    project: &launch::LoadedProject,
    plans: &[odhive_core::manager::InstancePlan],
    action: &str,
) -> anyhow::Result<()> {
    let Ok(target) =
        pgsource::target(&ctx.cfg.containers, &ctx.paths.data_dir, &project.config).await
    else {
        return Ok(());
    };
    for plan in plans {
        let Some(db) = plan.spec.db.as_deref() else {
            continue;
        };
        match odhive_core::db::safety::production_check(&target, db, MAIL_CHECK_TIMEOUT).await {
            Ok(check) if check.warn => bail!(
                "{}",
                production_hint(
                    &plan.owner,
                    action,
                    &format!(
                        "{db} is not neutralized and still live: {}",
                        check.lines().join("; ")
                    )
                )
            ),
            Ok(_) => {}
            Err(e) => tracing::warn!(database = db, "production check skipped: {e}"),
        }
    }
    Ok(())
}

pub async fn start(
    ctx: &Ctx,
    target: &Target,
    quiet: bool,
    anyway: bool,
) -> anyhow::Result<ExitCode> {
    start_as(ctx, target, quiet, anyway, "start").await
}

async fn start_as(
    ctx: &Ctx,
    target: &Target,
    quiet: bool,
    anyway: bool,
    action: &str,
) -> anyhow::Result<ExitCode> {
    // Installed before anything is spawned: a Ctrl+C during startup is then
    // handled by the loop below instead of killing OdHive and orphaning Odoo.
    let mut signals = Signals::new()?;
    let project = launch::load_project(&ctx.cfg, &target.project)?;
    let selected = project.select(target)?;
    let run = ctx.run_dir();
    let manager = Manager::new(ManagerOptions {
        run_dir: Some(run.clone()),
        ..ManagerOptions::default()
    });

    let mut attached = HashSet::new();
    let mut elsewhere = Vec::new();
    for r in manager.recover()? {
        match r {
            Recovery::Attached { owner, .. } => {
                attached.insert(owner);
            }
            Recovery::SupervisedElsewhere { owner, pid, by } => {
                if target.matches(&owner) {
                    bail!(
                        "{owner} is already running (pid {pid}, in odhive process {by}); \
                         use `odhive restart {target}` or `odhive stop {target}`"
                    );
                }
                elsewhere.push(owner);
            }
            Recovery::Stale { owner, pid, .. } => {
                tracing::info!(instance = %owner, pid, "removed stale pid file");
            }
            Recovery::Invalid { path, reason } => {
                say(format!(
                    "warning: removed unusable {}: {reason}",
                    path.display()
                ));
            }
        }
    }
    // Instances that other OdHive processes run keep their ports and databases.
    let mut foreign_ports = Vec::new();
    let mut foreign_dbs = BTreeMap::new();
    for owner in elsewhere {
        if let Ok(Some(rec)) = run.read(&owner) {
            if let Ok(r) = manager
                .registry()
                .reserve(owner.clone(), rec.http_port, rec.gevent_port)
            {
                foreign_ports.push(r);
            }
            if let Some(db) = rec.db {
                foreign_dbs.insert(db, owner);
            }
        }
    }

    // Without the service, this run keeps the project's mail itself.
    let catchers = Catchers::new(manager.registry().clone());
    let mail_port = catchers
        .ensure(&project.config.name, project.dir(), &project.config.mail)
        .await?;
    if let Some(port) = mail_port {
        say(format!(
            "mail catcher on 127.0.0.1:{port}; Odoo's mail is kept in {}",
            mail::mail_dir(project.dir()).display()
        ));
    }
    let prepared = launch::prepare(&ctx.cfg, &ctx.paths, &project, &selected, mail_port).await?;
    if mail_port.is_some() && project.config.odoo.container && prepared.mail_reach.is_empty() {
        say(
            "note: the mail catcher cannot be reached from Odoo in a container on this \
             engine; sending mail fails in Odoo"
                .to_owned(),
        );
    }
    if !prepared.mail_reach.is_empty() {
        let on = catchers
            .reach_containers(&project.config.name, &prepared.mail_reach)
            .await;
        if let Some(port) = mail_port
            && !on.is_empty()
        {
            let addrs: Vec<String> = on.iter().map(|a| format!("{a}:{port}")).collect();
            say(format!(
                "mail catcher also on {} for the project's containers",
                addrs.join(", ")
            ));
        }
        if let Some(socket) = catchers.socket(&project.config.name).await {
            say(format!(
                "mail catcher also on {} for the project's containers (relayed inside each \
                 instance container)",
                socket.display()
            ));
        }
    }
    for p in &prepared.skipped_addons {
        say(format!(
            "note: {} has no modules yet; left out of addons_path",
            p.display()
        ));
    }
    if let SchemaOrigin::Bundled { reason } = &prepared.schema_origin {
        tracing::info!(%reason, "using the bundled Odoo option list");
    }
    if let Some(e) = &prepared.trusted_error {
        say(format!(
            "warning: requirements could not be read ({e}); only OdHive's built-in package table is trusted for missing modules"
        ));
    }
    for plan in &prepared.plans {
        if let Some(db) = &plan.spec.db
            && let Some(by) = foreign_dbs.get(db)
        {
            bail!("database {db:?} is already used by {by}");
        }
    }
    if !anyway {
        production_check(ctx, &project, &prepared.plans, action).await?;
    }

    // The database the mail check reads: the project's container, if any,
    // was started by `prepare`.
    let mail_target = if mail_port.is_some() {
        pgsource::target(&ctx.cfg.containers, &ctx.paths.data_dir, &project.config)
            .await
            .ok()
    } else {
        None
    };
    let mut rx = manager.subscribe();
    let mut log_rx = manager.subscribe_logs();
    let mut out = Output::new(quiet, prepared.plans.len() > 1);
    let mut ours = Vec::new();
    for plan in prepared.plans {
        let owner = plan.owner.clone();
        if let Some(target) = &mail_target
            && let Some(db) = plan.spec.db.clone()
        {
            check_mail_servers(&manager, target.clone(), owner.clone(), db);
        }
        let started = if attached.contains(&owner) {
            say(format!(
                "{owner}: left running by an earlier OdHive; restarting it here to capture its output"
            ));
            manager.replace(plan).await
        } else {
            manager.start(plan).await
        };
        if let Err(e) = started {
            stop_all(&manager, &ours).await;
            return Err(e).with_context(|| format!("could not start {owner}"));
        }
        ours.push(owner);
    }

    let mut stopper = None;
    let mut forced = false;
    let mut prompt = Prompt::new();
    let mut fixes = JoinSet::new();
    loop {
        let waiting = stopper.is_none() && (prompt.open > 0 || !fixes.is_empty());
        if rx.is_empty() && log_rx.is_empty() && !waiting && all_done(&manager, &ours) {
            break;
        }
        tokio::select! {
            () = signals.next() => {
                if stopper.is_some() {
                    say("forcing stop");
                    forced = true;
                    break;
                }
                say("stopping… (press Ctrl+C again to force)");
                let (m, o) = (manager.clone(), ours.clone());
                stopper = Some(tokio::spawn(async move { stop_all(&m, &o).await }));
            }
            ev = rx.recv() => match ev {
                Some(Delivery::Event(ev)) => {
                    out.event(manager.get(&ev.owner).as_ref(), &ev);
                    if stopper.is_none()
                        && let InstanceEvent::Manager(Notice::DependencyMissing {
                            module,
                            package: Some(package),
                            action: FixAction::Confirm,
                            ..
                        }) = &ev.event
                    {
                        prompt.ask(&ev.owner, module, package);
                    }
                }
                Some(Delivery::Lagged { missed }) => {
                    say(format!("warning: {missed} instance events were not shown"));
                }
                None => break,
            },
            ev = log_rx.recv() => match ev {
                Some(Delivery::Event(ev)) => out.log(&ev),
                Some(Delivery::Lagged { missed }) => {
                    say(format!("warning: {missed} log entries were not shown; the log file has them"));
                }
                None => break,
            },
            Some((owner, yes)) = prompt.answers.recv() => {
                prompt.open -= 1;
                if stopper.is_some() {
                    continue;
                }
                if yes {
                    let m = manager.clone();
                    fixes.spawn(async move { (owner.clone(), m.confirm_fix(&owner).await) });
                } else if let Ok(c) = manager.decline_fix(&owner) {
                    say(format!("{owner}: not installing {}", c.package));
                }
            }
            Some(done) = fixes.join_next(), if !fixes.is_empty() => {
                if let Ok((owner, Err(e))) = done {
                    say(format!("{owner}: {e}"));
                }
            }
            () = tokio::time::sleep(CHECK_EVERY) => {}
        }
    }
    if forced {
        // Dropping the manager kills the process groups.
        drop(manager);
        return Ok(ExitCode::FAILURE);
    }
    for ev in log_rx.drain() {
        out.log(&ev);
    }
    for ev in rx.drain() {
        out.event(manager.get(&ev.owner).as_ref(), &ev);
    }
    if let Some(s) = stopper {
        let _ = s.await;
    }
    // Ended instances stay listed (ports held) until stopped.
    stop_all(&manager, &ours).await;
    catchers.stop_all().await;
    drop(foreign_ports);
    Ok(if out.failed() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Reports the outgoing mail servers switched on inside `db`, which Odoo
/// uses instead of the mail catcher (in the background; a database that
/// cannot be read, or isn't made yet, is left alone).
fn check_mail_servers(manager: &Manager, target: PgTarget, owner: PortOwner, db: String) {
    let manager = manager.clone();
    tokio::spawn(async move {
        if let Ok(servers) =
            odhive_core::db::active_mail_servers(&target, &db, MAIL_CHECK_TIMEOUT).await
            && !servers.is_empty()
        {
            manager.report(
                &owner,
                Notice::MailServersActive {
                    database: db,
                    servers,
                },
            );
        }
    });
}

pub async fn restart(
    ctx: &Ctx,
    target: &Target,
    quiet: bool,
    anyway: bool,
) -> anyhow::Result<ExitCode> {
    stop_running(ctx, target).await?;
    start_as(ctx, target, quiet, anyway, "restart").await
}

pub async fn stop(ctx: &Ctx, target: &Target) -> anyhow::Result<ExitCode> {
    if stop_running(ctx, target).await? == 0 {
        say(format!("{target}: nothing is running"));
    }
    Ok(ExitCode::SUCCESS)
}

/// Stops every running instance `target` selects; returns how many.
async fn stop_running(ctx: &Ctx, target: &Target) -> anyhow::Result<usize> {
    let project = launch::load_project(&ctx.cfg, &target.project)?;
    let run = ctx.run_dir();
    let mut jobs = JoinSet::new();
    let mut count = 0;
    for state in launch::states(&run, &project, target)? {
        let Some(record) = state.record else {
            continue;
        };
        let running = matches!(state.run, Some(RecordState::Running { .. }));
        if running {
            say(format!("stopping {}…", state.owner));
            count += 1;
        }
        let run = run.clone();
        jobs.spawn(async move {
            let result = pidfile::stop_recorded(&run, &record, DEFAULT_STOP_TIMEOUT).await;
            (state.owner, running, result)
        });
    }
    let mut failed = false;
    while let Some(job) = jobs.join_next().await {
        let (owner, running, result) = job.context("stop task failed")?;
        match result {
            Ok(s) if running && s.killed => say(format!(
                "{owner}: killed (did not stop within {}s)",
                DEFAULT_STOP_TIMEOUT.as_secs()
            )),
            Ok(_) if running => say(format!("{owner}: stopped")),
            Ok(_) => {}
            Err(e) => {
                say(format!("{owner}: {e}"));
                failed = true;
            }
        }
    }
    if failed {
        bail!("some instances could not be stopped");
    }
    Ok(count)
}

/// SIGINT (Ctrl+C), SIGTERM and SIGHUP (terminal closed) all mean "stop".
pub(super) struct Signals {
    int: Signal,
    term: Signal,
    hup: Signal,
}

impl Signals {
    pub(super) fn new() -> anyhow::Result<Self> {
        Ok(Self {
            int: signal(SignalKind::interrupt())?,
            term: signal(SignalKind::terminate())?,
            hup: signal(SignalKind::hangup())?,
        })
    }

    pub(super) async fn next(&mut self) {
        tokio::select! {
            _ = self.int.recv() => {}
            _ = self.term.recv() => {}
            _ = self.hup.recv() => {}
        }
    }
}

async fn stop_all(manager: &Manager, owners: &[PortOwner]) {
    let mut jobs = JoinSet::new();
    for o in owners {
        let (m, o) = (manager.clone(), o.clone());
        jobs.spawn(async move { m.stop(&o).await });
    }
    while jobs.join_next().await.is_some() {}
}

fn all_done(manager: &Manager, owners: &[PortOwner]) -> bool {
    owners
        .iter()
        .all(|o| manager.get(o).is_none_or(|i| i.is_done()))
}

/// Asks the terminal whether to install packages, one question at a time.
/// The reading thread is detached: an unanswered question never keeps OdHive
/// from exiting.
pub(super) struct Prompt {
    questions: Option<std::sync::mpsc::Sender<(PortOwner, String)>>,
    pub(super) answers: mpsc::UnboundedReceiver<(PortOwner, bool)>,
    tx: mpsc::UnboundedSender<(PortOwner, bool)>,
    /// Questions not answered yet.
    pub(super) open: usize,
}

impl Prompt {
    pub(super) fn new() -> Self {
        let (tx, answers) = mpsc::unbounded_channel();
        Self {
            questions: None,
            answers,
            tx,
            open: 0,
        }
    }

    pub(super) fn ask(&mut self, owner: &PortOwner, module: &str, package: &str) {
        if !std::io::stdin().is_terminal() {
            say(format!(
                "{owner}: not installing {package} without confirmation; run `odhive start` in a terminal to be asked, or install it into the project's .venv yourself"
            ));
            return;
        }
        let questions = self.questions.get_or_insert_with(|| {
            let (q_tx, q_rx) = std::sync::mpsc::channel::<(PortOwner, String)>();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let stdin = std::io::stdin();
                for (owner, question) in q_rx {
                    {
                        let mut out = std::io::stdout().lock();
                        let _ = write!(out, "{} [y/N] ", super::shown(&question));
                        let _ = out.flush();
                    }
                    let mut line = String::new();
                    let yes = stdin.lock().read_line(&mut line).is_ok()
                        && matches!(line.trim(), "y" | "Y" | "yes");
                    if tx.send((owner, yes)).is_err() {
                        return;
                    }
                }
            });
            q_tx
        });
        let question =
            format!("{owner}: install {package} (for module {module:?}) into the project's venv?");
        if questions.send((owner.clone(), question)).is_ok() {
            self.open += 1;
        }
    }
}

/// Prints instance events and log entries.
pub(super) struct Output {
    quiet: bool,
    prefix: bool,
    /// Instances whose last outcome is a crash or a failed start.
    failed: HashSet<PortOwner>,
}

impl Output {
    pub(super) fn new(quiet: bool, prefix: bool) -> Self {
        Self {
            quiet,
            prefix,
            failed: HashSet::new(),
        }
    }

    pub(super) fn failed(&self) -> bool {
        !self.failed.is_empty()
    }

    fn log(&self, ev: &LogEvent) {
        self.record(&ev.owner, &ev.record);
    }

    /// Prints one log entry of `owner`.
    pub(super) fn record(&self, owner: &PortOwner, record: &Record) {
        if self.quiet {
            return;
        }
        let text = record.entry.to_string();
        if self.prefix {
            for line in text.lines() {
                say(format!("[{}] {line}", owner.instance));
            }
        } else {
            say(text);
        }
    }

    /// Prints `ev`; `info` is what is known about its instance now.
    pub(super) fn event(&mut self, info: Option<&InstanceInfo>, ev: &ManagerEvent) {
        let owner = &ev.owner;
        match &ev.event {
            InstanceEvent::Supervisor(Event::Spawned {
                pid,
                http_port,
                changes,
                ..
            }) => {
                for c in changes {
                    say(format!("{owner}: {c}"));
                }
                say(format!(
                    "{owner}: starting (pid {pid}) on http://localhost:{http_port}"
                ));
            }
            // The manager turns output into log entries.
            InstanceEvent::Supervisor(Event::Output { .. })
            | InstanceEvent::Manager(Notice::Attached { .. }) => {}
            InstanceEvent::Supervisor(Event::Status { status }) => match status {
                Status::Running { .. } => {
                    // Recovered, e.g. after a missing dependency was installed.
                    self.failed.remove(owner);
                    let port = info.and_then(|i| i.http_port);
                    say(match port {
                        Some(p) => format!("{owner}: running at http://localhost:{p}"),
                        None => format!("{owner}: running"),
                    });
                }
                Status::Stopped { .. } => say(format!("{owner}: stopped")),
                Status::Crashed { exit } => {
                    self.failed.insert(owner.clone());
                    say(format!("{owner}: crashed ({})", describe(exit)));
                    if exit.port_in_use {
                        say(
                            "hint: its port is in use by another program; free it or change http_port in odhive.toml",
                        );
                    }
                    if info
                        .and_then(|i| i.reload.as_ref())
                        .is_some_and(|r| r.watching)
                    {
                        say(format!(
                            "{owner}: waiting for a file change to restart it (Ctrl+C to quit)"
                        ));
                    }
                }
                Status::FailedToStart { error } => {
                    self.failed.insert(owner.clone());
                    say(format!("{owner}: failed to start: {error}"));
                }
                Status::Starting { .. } | Status::Stopping { .. } => {}
            },
            InstanceEvent::Manager(Notice::PortRetry { http_port, .. }) => {
                say(format!(
                    "{owner}: port {http_port} was taken at the last moment; retrying on other ports"
                ));
            }
            InstanceEvent::Manager(Notice::LogFile { error }) => {
                say(format!(
                    "warning: {owner}: log file failed ({error}); its log is kept in memory only"
                ));
            }
            InstanceEvent::Manager(Notice::DependencyMissing {
                module,
                package,
                trust,
                action,
            }) => {
                let pkg = package.as_deref().unwrap_or("?");
                say(match action {
                    FixAction::Install => format!(
                        "{owner}: missing Python module {module:?}; installing {pkg} ({})",
                        trust.as_ref().map_or_else(String::new, trust_text)
                    ),
                    FixAction::Confirm => match trust {
                        Some(t) => format!(
                            "{owner}: missing Python module {module:?}; {pkg} ({}) waits for confirmation (autofix_mode = \"ask\")",
                            trust_text(t)
                        ),
                        None => format!(
                            "{owner}: missing Python module {module:?}; {pkg} is not in the project's requirements or OdHive's package table, so it is not installed without confirmation"
                        ),
                    },
                    FixAction::Report => format!(
                        "{owner}: missing Python module {module:?} (package {pkg}); autofix_mode is \"off\", install it into the project's .venv"
                    ),
                    FixAction::GiveUp { reason } => {
                        format!("{owner}: missing Python module {module:?}: {reason}")
                    }
                });
            }
            InstanceEvent::Manager(Notice::DependencyInstalling {
                package,
                attempt,
                max,
                ..
            }) => say(format!(
                "{owner}: installing {package} (attempt {attempt}/{max})…"
            )),
            InstanceEvent::Manager(Notice::DependencyInstalled { package }) => {
                say(format!("{owner}: installed {package}; restarting"));
            }
            // The error ends with the system-library hint, when there is one.
            InstanceEvent::Manager(Notice::DependencyFailed { package, error, .. }) => {
                say(format!("{owner}: installing {package} failed: {error}"));
            }
            InstanceEvent::Manager(Notice::SystemLibraryMissing { hint }) => {
                say(format!("{owner}: hint: {hint}"));
            }
            InstanceEvent::Manager(Notice::ReloadWatching {
                roots,
                modules,
                unwatched,
            }) => {
                let roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
                say(format!(
                    "{owner}: smart reload watching {} ({modules} modules)",
                    roots.join(", ")
                ));
                for u in unwatched {
                    say(format!(
                        "note: {} links outside its addons folder and is not watched; add its real folder to addons_paths",
                        u.display()
                    ));
                }
            }
            InstanceEvent::Manager(Notice::ReloadFailed { error }) => {
                say(format!("warning: {owner}: smart reload is off: {error}"));
            }
            InstanceEvent::Manager(Notice::Reload {
                action,
                files,
                file_count,
                ..
            }) => {
                let changed = match (files.first(), file_count) {
                    (Some(f), 1) => f.display().to_string(),
                    _ => format!("{file_count} files"),
                };
                say(match action {
                    Action::Restart => format!("{owner}: {changed} changed; restarting"),
                    Action::Update { modules } => format!(
                        "{owner}: {changed} changed; restarting with -u {}",
                        modules.join(",")
                    ),
                    Action::RefreshBrowser { modules } => format!(
                        "{owner}: static files of {} changed; refresh the Odoo page",
                        modules.join(", ")
                    ),
                });
            }
            InstanceEvent::Manager(Notice::MailServersActive { database, servers }) => {
                let names: Vec<String> = servers
                    .iter()
                    .map(|s| match &s.host {
                        Some(host) => format!("{} ({host})", s.name),
                        None => s.name.clone(),
                    })
                    .collect();
                say(format!(
                    "warning: {owner}: database {database} has outgoing mail servers of its own switched on: {}; \
                     Odoo sends through them, past the mail catcher. Switch them off in Settings → Technical → Outgoing Mail Servers",
                    names.join(", ")
                ));
            }
            InstanceEvent::Manager(Notice::ModuleAdded { module }) => {
                say(format!(
                    "{owner}: new module {module}; install it from the OdHive UI, from Apps (after Update Apps List) or with -i {module}"
                ));
            }
        }
    }
}

fn trust_text(trust: &Trust) -> String {
    match trust {
        Trust::Table => "from OdHive's package table".into(),
        Trust::Listed {
            origin: Origin::File { path, line },
        } => format!("listed in {}:{line}", path.display()),
        Trust::Listed {
            origin: Origin::Manifest { module, .. },
        } => format!("required by module {module}"),
        Trust::Listed {
            origin: Origin::Missing { .. },
        } => "requested".into(),
    }
}

fn describe(exit: &ExitInfo) -> String {
    match (exit.code, exit.signal) {
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(sig)) => format!("killed by signal {sig}"),
        (None, None) => "unknown exit".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_production_hint_names_the_way_out() {
        let hint = production_hint(
            &PortOwner::new("shop", "main"),
            "restart",
            "shop_main is not neutralized and still live: web.base.url is https://erp.example",
        );
        assert!(hint.starts_with("shop#main was not started: shop_main is not neutralized"));
        assert!(
            hint.contains("`odhive restart shop#main --anyway`"),
            "{hint}"
        );
        assert!(hint.contains("safety level"), "{hint}");
    }
}
