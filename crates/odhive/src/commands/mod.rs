//! Subcommand implementations. All logic lives in `odhive-core` (or, while it
//! runs, in the OdHive service, reached over its API); this layer
//! parses, prints and maps results to exit codes.

mod bundle;
mod db;
mod feature;
pub mod logs;
mod mail;
mod modules;
mod odoo_container;
mod pg;
mod preset;
pub mod project;
mod remote;
pub mod run;
pub mod source;
pub mod status;
mod test;

use std::io::Write;
use std::process::ExitCode;

use anyhow::Context;
use odhive_core::config::{AppPaths, GlobalConfig};
use odhive_core::pidfile::RunDir;
use odhive_core::workspace::{Workspace, bootstrap};

use crate::cli::{Command, ProjectCommand, SourceCommand};

/// Paths, global config and workspace of one CLI invocation.
pub struct Ctx {
    pub paths: AppPaths,
    pub cfg: GlobalConfig,
    pub ws: Workspace,
}

impl Ctx {
    pub fn open(paths: AppPaths) -> anyhow::Result<Self> {
        let boot = bootstrap(&paths).context("could not prepare the OdHive workspace")?;
        Ok(Self {
            paths,
            cfg: boot.config,
            ws: boot.workspace,
        })
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let file = self.paths.config_file();
        self.cfg
            .save(&file)
            .with_context(|| format!("could not save {}", file.display()))
    }

    pub fn run_dir(&self) -> RunDir {
        RunDir::new(self.paths.run_dir())
    }
}

/// Runs `command`: through the API of the OdHive service when it runs (it
/// then owns the workspace and the instances), else in this process.
/// Commands only the service does start it (on `port`) when it doesn't run.
pub async fn dispatch(command: Command, port: u16) -> anyhow::Result<ExitCode> {
    let paths = AppPaths::discover()?;
    if let Command::Test(args) = command {
        return Ok(test::run(&paths, port, &args).await);
    }
    if needs_service(&command) {
        let client = crate::service::ensure(&paths, port).await?;
        return match command {
            Command::Db(cmd) => db::run(&client, cmd).await,
            Command::DebugBundle(args) => bundle::save(&client, &args).await,
            Command::Mail(cmd) => mail::run(&client, cmd).await,
            Command::Modules(cmd) => modules::run(&client, cmd).await,
            Command::Pg(cmd) => pg::run(&client, cmd).await,
            Command::Test(_) => unreachable!("started before the service is asked for"),
            Command::TestWatch(args) => test::watch(&client, &args).await,
            Command::Feature(cmd) => feature::run(&client, cmd).await,
            Command::Preset(cmd) => preset::run(&client, cmd).await,
            Command::Project(ProjectCommand::Add(args)) => preset::create(&client, &args).await,
            Command::OdooContainer(cmd) => odoo_container::run(&client, cmd).await,
            Command::Project(ProjectCommand::RunOdoo(args)) => {
                odoo_container::run_odoo(&client, &args).await
            }
            Command::Update(args) => remote::update(&client, &args).await,
            Command::Install(args) => remote::install(&client, &args).await,
            _ => unreachable!("needs_service lists these"),
        };
    }
    if let Some(client) = crate::service::connect(&paths).await?
        && let Some(code) = remote::dispatch(&client, &command).await?
    {
        return Ok(code);
    }
    let mut ctx = Ctx::open(paths)?;
    match command {
        Command::Project(ProjectCommand::Add(args)) => project::add(&mut ctx, args).await,
        Command::Project(ProjectCommand::Setup(args)) => project::setup(&mut ctx, args).await,
        Command::Project(ProjectCommand::List) => project::list(&ctx),
        Command::Project(ProjectCommand::Remove { name }) => project::remove(&mut ctx, &name),
        Command::Source(SourceCommand::Add {
            path,
            enterprise,
            odoo_version,
        }) => source::add(
            &mut ctx,
            &path,
            enterprise.then_some(odoo_version).flatten(),
        ),
        Command::Source(SourceCommand::Clone { version }) => source::clone(&mut ctx, version).await,
        Command::Source(SourceCommand::List) => source::list(&ctx),
        Command::Source(SourceCommand::Remove { id }) => source::remove(&mut ctx, &id),
        Command::Start(args) => {
            run::start(&ctx, &args.target.target, args.quiet, args.anyway).await
        }
        Command::Restart(args) => {
            run::restart(&ctx, &args.target.target, args.quiet, args.anyway).await
        }
        Command::Stop(args) => run::stop(&ctx, &args.target).await,
        Command::Status(args) => status::status(&ctx, args.target.as_ref()),
        Command::Logs(args) => logs::logs(&ctx, &args.target.target, args.follow, args.lines).await,
        Command::Serve(_) | Command::Quit | Command::Service(_) | Command::Token(_) => {
            unreachable!("handled by the service module")
        }
        Command::Mcp(_) => unreachable!("handled by the mcp module"),
        Command::Db(_)
        | Command::DebugBundle(_)
        | Command::Mail(_)
        | Command::Modules(_)
        | Command::Pg(_)
        | Command::OdooContainer(_)
        | Command::Project(ProjectCommand::RunOdoo(_))
        | Command::Test(_)
        | Command::TestWatch(_)
        | Command::Feature(_)
        | Command::Preset(_)
        | Command::Update(_)
        | Command::Install(_) => {
            unreachable!("run through the service")
        }
    }
}

/// Commands only the service does: they need its job runner, its running
/// instances, its log buffers, its mail catchers, its module index and
/// database reads, its container checks (in use by a running instance),
/// or its feature jobs (instances stopped and started around a switch).
fn needs_service(command: &Command) -> bool {
    if let Command::Project(ProjectCommand::Add(args)) = command {
        // A preset is reviewed and imported by the service only.
        return args.preset.is_some();
    }
    matches!(
        command,
        Command::Db(_)
            | Command::DebugBundle(_)
            | Command::Mail(_)
            | Command::Modules(_)
            | Command::Pg(_)
            | Command::OdooContainer(_)
            | Command::Project(ProjectCommand::RunOdoo(_))
            | Command::Test(_)
            | Command::TestWatch(_)
            | Command::Feature(_)
            | Command::Preset(_)
            | Command::Update(_)
            | Command::Install(_)
    )
}

/// Prints a progress line to stderr, keeping stdout for results.
pub fn note(line: impl std::fmt::Display) {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{line}");
}

/// Prints a line to stdout, ignoring a closed pipe (`odhive logs | head`).
pub fn say(line: impl std::fmt::Display) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
}

/// Prints a table with left-aligned columns.
pub fn table(header: &[&str], rows: &[Vec<String>]) {
    for line in table_lines(header, rows) {
        say(line);
    }
}

/// The lines of a table with left-aligned columns.
pub fn table_lines(header: &[&str], rows: &[Vec<String>]) -> Vec<String> {
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let mut s = String::new();
        for (i, (cell, w)) in cells.iter().zip(&widths).enumerate() {
            if i + 1 == cells.len() {
                s.push_str(cell);
            } else {
                s.push_str(&format!("{cell:<w$}  "));
            }
        }
        s.trim_end().to_owned()
    };
    let mut out = vec![line(header.to_vec())];
    for row in rows {
        out.push(line(row.iter().map(String::as_str).collect()));
    }
    out
}
