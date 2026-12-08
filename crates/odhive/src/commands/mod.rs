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
            Command::Project(ProjectCommand::List(_))
            | Command::Source(SourceCommand::List(_))
            | Command::Status(_) => remote::dispatch(&client, &command)
                .await?
                .context("the service answers lists and states"),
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
        Command::Project(ProjectCommand::List(_)) => project::list(&ctx),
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
        Command::Source(SourceCommand::List(_)) => source::list(&ctx),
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
    // `--json` prints the service API's answer, so the schema is the same
    // whichever way it is asked (API, MCP, CLI).
    if let Command::Project(ProjectCommand::List(a)) | Command::Source(SourceCommand::List(a)) =
        command
    {
        return a.json;
    }
    if let Command::Status(a) = command {
        return a.json.json;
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

/// Prints `value` to stdout as pretty JSON (`--json`). The schema is the
/// one the service API answers with (its OpenAPI document), so a script or
/// an AI tool reads the same fields whichever way it asks.
pub fn print_json(value: &impl serde::Serialize) -> anyhow::Result<()> {
    say(json_text(value)?);
    Ok(())
}

/// `value` as pretty JSON, with every character a terminal could act on
/// (controls, bidirectional and invisible format characters) written as a
/// `\uXXXX` escape: the text reads back the same, but nothing of it (mail,
/// logs, module manifests are written by others) reaches the terminal raw.
pub fn json_text(value: &impl serde::Serialize) -> anyhow::Result<String> {
    let text =
        serde_json::to_string_pretty(value).context("could not encode the answer as JSON")?;
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        // Outside strings the pretty JSON is ASCII and line breaks only, and
        // inside them serde already escapes C0 controls: any other unsafe
        // character is inside a string, where an escape is valid.
        if (c.is_control() && c != '\n') || is_format(c) {
            let mut units = [0u16; 2];
            for u in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

/// Bidirectional embeddings, overrides and isolates and the invisible
/// format characters (zero-width marks, soft hyphen, BOM).
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::json_text;

    #[test]
    fn json_output_escapes_what_a_terminal_could_act_on_and_reads_back_the_same() {
        let value = json!({
            "subject": "pay \u{202E}fdp.exe\u{1b}[2J\u{7f}\u{9b}31m zero\u{200B}width\u{FEFF}",
            "lines": ["a\nb\tc", "caf\u{e9} \u{1F41D}"],
        });
        let text = json_text(&value).expect("encodes");
        for c in text.chars() {
            assert!(
                c == '\n' || !(c.is_control() || super::is_format(c)),
                "{c:?} left raw in {text}"
            );
        }
        assert!(text.contains("\\u202e") && text.contains("\\u007f") && text.contains("\\u009b"));
        assert!(
            text.contains("caf\u{e9} \u{1F41D}"),
            "other text stays as it is"
        );
        let back: Value = serde_json::from_str(&text).expect("still JSON");
        assert_eq!(back, value);
    }
}
