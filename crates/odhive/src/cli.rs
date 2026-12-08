//! Command-line interface definition.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use odhive_core::db::BackupFormat;
use odhive_core::db::safety::SafetyLevel;
use odhive_core::launch::Target;
use odhive_core::ports::DEFAULT_UI_PORT;
use odhive_core::version::OdooVersion;

/// Your Odoo servers, one hive.
///
/// Without a command, OdHive starts its background service (if it isn't
/// running) and opens the web UI in your browser.
#[derive(Debug, Parser)]
#[command(name = "odhive", version, about)]
pub struct Cli {
    /// Preferred UI port; the next free port is used if it is busy.
    #[arg(long, default_value_t = DEFAULT_UI_PORT, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: u16,

    /// Print the sign-in link instead of opening the browser.
    #[arg(long)]
    pub no_browser: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create, list and remove projects.
    #[command(subcommand)]
    Project(ProjectCommand),
    /// Register Odoo source trees shared by projects.
    #[command(subcommand)]
    Source(SourceCommand),
    /// Start instances and show their output until Ctrl+C.
    Start(RunArgs),
    /// Stop running instances, then start them in this terminal.
    Restart(RunArgs),
    /// Stop running instances.
    Stop(TargetArg),
    /// Show which instances run.
    Status(StatusArgs),
    /// Show an instance's log.
    Logs(LogsArgs),
    /// Restart an instance with `-u <modules>` once and show its output.
    Update(UpdateArgs),
    /// Restart an instance with `-i <modules>` once (install them) and show
    /// its output.
    Install(InstallArgs),
    /// Create, back up, restore, copy, delete and snapshot a project's
    /// databases.
    #[command(subcommand)]
    Db(DbCommand),
    /// Read and clear the mail a project's mail catcher caught.
    #[command(subcommand)]
    Mail(MailCommand),
    /// List a project's modules and show one, with its state in each
    /// database and its dependencies.
    #[command(subcommand)]
    Modules(ModulesCommand),
    /// Run a project's Odoo tests on a throwaway database (never one of
    /// yours). Exit code 0 when all pass, 1 when tests fail, 2 when the run
    /// could not run or did not finish.
    Test(TestArgs),
    /// Show or switch a project's test watch mode: after a Smart Reload,
    /// the reloaded modules' tests run on test databases of their own.
    TestWatch(TestWatchArgs),
    /// Work on features: a git branch of the project's addons repositories
    /// with a database of its own. Switching moves the branch and the
    /// database and updates only the modules that changed.
    #[command(subcommand)]
    Feature(FeatureCommand),
    /// Share a project's setup as one file (a preset): Odoo version and
    /// edition, addons repositories and branches, Python, PostgreSQL,
    /// `odoo.conf` options and Smart Reload mode, without secrets or paths.
    #[command(subcommand)]
    Preset(PresetCommand),
    /// List, create, start, stop and remove OdHive's PostgreSQL containers
    /// (Docker / Podman; turned on under This machine in the web UI).
    #[command(subcommand)]
    Pg(PgCommand),
    /// List projects' Odoo containers and venv volumes (Odoo run in Docker /
    /// Podman), and remove them for a project.
    #[command(subcommand)]
    OdooContainer(OdooContainerCommand),
    /// Save a project's debug bundle (settings, logs, environment; secrets
    /// masked) as a zip.
    DebugBundle(DebugBundleArgs),
    /// Start the background service that serves the web UI and API.
    Serve(ServeArgs),
    /// Stop the background service and the instances it runs.
    Quit,
    /// Let systemd start the service at login.
    #[command(subcommand)]
    Service(ServiceCommand),
    /// Manage the API token the CLI and the desktop app sign in with.
    #[command(subcommand)]
    Token(TokenCommand),
    /// Serve MCP on stdin / stdout for an AI tool (it starts this command
    /// itself). Uses the running OdHive service; never starts it.
    Mcp(McpArgs),
}

#[derive(Debug, Args)]
pub struct McpArgs {
    #[command(subcommand)]
    pub command: Option<McpCommand>,
}

#[derive(Debug, Subcommand)]
pub enum McpCommand {
    /// Print how to connect an AI tool to `odhive mcp`: the command to run
    /// and the config snippet to paste. Nothing is written: OdHive never
    /// edits another tool's config.
    Install {
        /// The AI tool.
        #[arg(long, value_enum)]
        client: McpClientArg,
    },
}

/// The AI tools `odhive mcp install` knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum McpClientArg {
    ClaudeCode,
    Cursor,
    Vscode,
    Windsurf,
    Codex,
    Gemini,
    Other,
}

impl From<McpClientArg> for odhive_core::mcp::setup::McpClient {
    fn from(c: McpClientArg) -> Self {
        match c {
            McpClientArg::ClaudeCode => Self::ClaudeCode,
            McpClientArg::Cursor => Self::Cursor,
            McpClientArg::Vscode => Self::Vscode,
            McpClientArg::Windsurf => Self::Windsurf,
            McpClientArg::Codex => Self::Codex,
            McpClientArg::Gemini => Self::Gemini,
            McpClientArg::Other => Self::Other,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum TokenCommand {
    /// Replace the API token and sign every browser out.
    Rotate,
}

#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Install and start the service for your user (uses --port).
    Install,
    /// Stop the service and its instances, and remove it.
    Uninstall(UninstallArgs),
}

#[derive(Debug, Args)]
pub struct UninstallArgs {
    /// Keep the running service (and its instances) running; it just
    /// won't start at the next login.
    #[arg(long)]
    pub keep_running: bool,
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Run in this terminal until Ctrl+C instead of in the background.
    #[arg(long)]
    pub foreground: bool,
    /// Started by the launcher without a terminal (internal).
    #[arg(long, hide = true, requires = "foreground")]
    pub detached: bool,
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Create a project in the workspace and set up its Python environment.
    #[command(visible_alias = "create")]
    Add(ProjectAddArgs),
    /// Create or update a project's venv and install its requirements.
    Setup(ProjectSetupArgs),
    /// List projects.
    List(JsonArg),
    /// Unregister a project. Its folder is kept.
    Remove {
        /// Project name.
        name: String,
    },
    /// Run a project's Odoo on this machine or in a container OdHive
    /// manages (refused while one of its instances runs), then set it up
    /// again. The other side's Odoo containers and venv volume are removed;
    /// the project's `.venv` folder is kept.
    RunOdoo(ProjectRunOdooArgs),
}

/// Where a project's Odoo runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OdooPlace {
    /// On this machine, with its own Python.
    Machine,
    /// In a container OdHive manages (needs containers on).
    Container,
}

#[derive(Debug, Args)]
pub struct ProjectRunOdooArgs {
    /// Project name.
    pub name: String,
    /// Where its Odoo runs.
    #[arg(value_enum)]
    pub place: OdooPlace,
    /// Switch without asking.
    #[arg(short, long)]
    pub yes: bool,
    /// Only switch; set the project up later with `odhive project setup`.
    #[arg(long)]
    pub no_setup: bool,
    /// Do not install Python requirements in the setup.
    #[arg(long, conflicts_with = "no_setup")]
    pub no_requirements: bool,
}

#[derive(Debug, Args)]
pub struct ProjectAddArgs {
    /// Project name: lowercase letters, digits, '_' and '-'. With
    /// `--preset` it may be left out to use the preset's name.
    #[arg(required_unless_present = "preset")]
    pub name: Option<String>,
    /// Odoo Community source: a registered id or the path of an Odoo tree.
    #[arg(long, value_name = "ID|PATH", required_unless_present = "preset")]
    pub source: Option<String>,
    /// Create the project from a preset file (`odhive preset export`).
    /// Everything the import would do is listed first and nothing runs
    /// until you confirm it.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = ["source", "enterprise", "addons", "python", "no_requirements", "odoo_in_container"]
    )]
    pub preset: Option<PathBuf>,
    /// With `--preset`: import without asking once the review lists no
    /// blocker.
    #[arg(short, long)]
    pub yes: bool,
    /// Odoo Enterprise source: a registered id or the path of an Enterprise tree.
    #[arg(long, value_name = "ID|PATH")]
    pub enterprise: Option<String>,
    /// Extra addons folder (repeatable).
    #[arg(long = "addons", value_name = "DIR")]
    pub addons: Vec<PathBuf>,
    #[command(flatten)]
    pub env: EnvArgs,
    /// Only create the project; set up its venv later with `odhive project setup`.
    #[arg(long)]
    pub no_setup: bool,
    /// Run Odoo (and its Python) in a container OdHive manages instead of
    /// on this machine. Needs containers on (This machine in the web UI).
    #[arg(long, conflicts_with = "python")]
    pub odoo_in_container: bool,
}

impl ProjectAddArgs {
    /// Name and `--source` of a project created without a preset (clap
    /// asks for both when `--preset` is not given).
    ///
    /// # Errors
    /// One of them is missing, or `--yes` is given: it only confirms a
    /// preset's review. (clap's `requires` is dropped when `--source`,
    /// which conflicts with `--preset`, is present, so it is checked here.)
    pub fn name_and_source(&self) -> anyhow::Result<(&str, &str)> {
        if self.yes {
            anyhow::bail!("--yes goes with --preset only");
        }
        match (self.name.as_deref(), self.source.as_deref()) {
            (Some(name), Some(source)) => Ok((name, source)),
            _ => anyhow::bail!("give a project name and --source, or --preset <file>"),
        }
    }
}

#[derive(Debug, Args)]
pub struct ProjectSetupArgs {
    /// Project name.
    pub name: String,
    #[command(flatten)]
    pub env: EnvArgs,
    /// Delete and rebuild an existing venv.
    #[arg(long)]
    pub recreate: bool,
}

#[derive(Debug, Args)]
pub struct EnvArgs {
    /// Python interpreter for the venv (default: newest one Odoo supports).
    #[arg(long, value_name = "PATH")]
    pub python: Option<PathBuf>,
    /// Do not install Python requirements.
    #[arg(long)]
    pub no_requirements: bool,
}

#[derive(Debug, Subcommand)]
pub enum SourceCommand {
    /// Register an existing Odoo Community or Enterprise tree.
    Add {
        /// Path of the tree.
        path: PathBuf,
        /// It is an Enterprise tree (needs --odoo-version).
        #[arg(long, requires = "odoo_version")]
        enterprise: bool,
        /// Odoo version of an Enterprise tree, e.g. 19.0.
        #[arg(long, value_name = "VERSION")]
        odoo_version: Option<OdooVersion>,
    },
    /// Shallow-clone Odoo Community into the workspace.
    Clone {
        /// Odoo version, e.g. 19.0.
        version: OdooVersion,
    },
    /// List sources.
    List(JsonArg),
    /// Unregister a source. Its files are kept.
    Remove {
        /// Source id.
        id: String,
    },
}

#[derive(Debug, Args)]
pub struct TargetArg {
    /// `<project>` (all its instances) or `<project>#<instance>`.
    #[arg(value_name = "PROJECT[#INSTANCE]")]
    pub target: Target,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    #[command(flatten)]
    pub target: TargetArg,
    /// Do not print instance output (it is still written to the log file).
    #[arg(short, long)]
    pub quiet: bool,
    /// Start even on a database that is not neutralized and still has live
    /// mail servers, payment providers or a production URL.
    #[arg(long)]
    pub anyway: bool,
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// `<project>` or `<project>#<instance>`; all projects when omitted.
    #[arg(value_name = "PROJECT[#INSTANCE]")]
    pub target: Option<Target>,
    #[command(flatten)]
    pub json: JsonArg,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    #[command(flatten)]
    pub target: TargetArg,
    /// Keep printing new lines.
    #[arg(short, long)]
    pub follow: bool,
    /// Number of lines to show first.
    #[arg(short = 'n', long, default_value_t = 50)]
    pub lines: usize,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// `<project>#<instance>`, or `<project>` when it has one instance.
    #[arg(value_name = "PROJECT[#INSTANCE]")]
    pub target: Target,
    /// Technical module names; `all` updates every installed module.
    #[arg(required = true, value_name = "MODULE")]
    pub modules: Vec<String>,
    /// Do not print instance output (it is still written to the log file).
    #[arg(short, long)]
    pub quiet: bool,
}

#[derive(Debug, Args)]
pub struct TestWatchArgs {
    /// Project name.
    pub project: String,
    /// `on` or `off`; without it, shows the current state.
    #[arg(value_enum)]
    pub state: Option<OnOff>,
    #[command(flatten)]
    pub json: JsonArg,
}

#[derive(Debug, Subcommand)]
pub enum PresetCommand {
    /// Export a project's setup as a preset file. Passwords, tokens,
    /// paths and this machine's settings are left out and listed.
    Export(PresetExportArgs),
}

#[derive(Debug, Args)]
pub struct PresetExportArgs {
    /// Project name.
    pub project: String,
    /// Where to save the preset (default: `odhive-preset.toml` in the
    /// current folder; `-` prints it). An existing file is never
    /// overwritten.
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum FeatureCommand {
    /// List a project's features (branch, base, database, last used,
    /// merged) and the branch each addons repository is on.
    List(FeatureListArgs),
    /// Make a feature: its branch from the base, and its database (a
    /// neutralized copy of the instance's database, or empty).
    New(FeatureNewArgs),
    /// Switch to a feature (or back to the base branch): instances stop,
    /// the branches switch, the instances start on the feature's database
    /// with `-u` of the modules that changed. Uncommitted work is never
    /// lost: the switch refuses it, or stashes it with `--stash`.
    Switch(FeatureSwitchArgs),
    /// Finish a merged feature: delete its branches (only when merged into
    /// the base) and remove it; its database is kept unless
    /// `--drop-database`.
    Finish(FeatureFinishArgs),
}

#[derive(Debug, Args)]
pub struct FeatureListArgs {
    /// Project name.
    pub project: String,
    /// Print the list as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct FeatureNewArgs {
    /// Project name.
    pub project: String,
    /// Feature name: lower-case letters, digits, `-` and `_`.
    pub name: String,
    /// The branch it starts from and is merged into; default the current
    /// feature's base, else the branch the first repository is on.
    #[arg(long, value_name = "BRANCH")]
    pub base: Option<String>,
    /// The branch to make; default `feature/<name>`.
    #[arg(long, value_name = "BRANCH")]
    pub branch: Option<String>,
    /// The instance that runs it; default the project's first.
    #[arg(long)]
    pub instance: Option<String>,
    /// An addons path entry (as `odhive.toml` writes it) whose repository
    /// gets the branch (repeat for several); default the first addons path.
    #[arg(long = "repo", value_name = "ADDONS_PATH")]
    pub repos: Vec<PathBuf>,
    /// Start with no database (create it later under the feature's
    /// database name) instead of a copy.
    #[arg(long, conflicts_with = "safety")]
    pub empty: bool,
    /// How far to make the copy client-safe (never below the level of the
    /// database copied). Default `neutralize`.
    #[arg(long, value_enum, value_name = "LEVEL")]
    pub safety: Option<SafetyArg>,
    #[command(flatten)]
    pub stop: StopInstancesArg,
    /// Switch to it once it is made.
    #[arg(long = "switch")]
    pub switch_to: bool,
    /// With `--switch`: stash uncommitted work instead of refusing it.
    #[arg(long, requires = "switch_to")]
    pub stash: bool,
}

#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("to").required(true).args(["feature", "base"])))]
pub struct FeatureSwitchArgs {
    /// Project name.
    pub project: String,
    /// The feature to switch to.
    pub feature: Option<String>,
    /// Go back to the current feature's base branch instead.
    #[arg(long)]
    pub base: bool,
    /// Stash uncommitted work (OdHive applies it again when you come back
    /// to that branch). Without it, uncommitted work refuses the switch:
    /// commit it with your own tools first.
    #[arg(long)]
    pub stash: bool,
    /// Take a snapshot of the database being left first.
    #[arg(long)]
    pub snapshot: bool,
}

#[derive(Debug, Args)]
pub struct FeatureFinishArgs {
    /// Project name.
    pub project: String,
    /// Feature name.
    pub feature: String,
    /// Drop the feature's database and filestore too (asks for its name).
    #[arg(long)]
    pub drop_database: bool,
    /// With `--drop-database`: do not ask for the name.
    #[arg(long, short, requires = "drop_database")]
    pub yes: bool,
}

/// A switch on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

/// What `odhive test` runs and how it reports.
#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("scope").required(true).args(["module", "tags", "failed", "changed"])))]
pub struct TestArgs {
    /// Project name.
    pub project: String,
    /// A module of the project to test (repeat for several).
    #[arg(long, short, value_name = "MODULE")]
    pub module: Vec<String>,
    /// An Odoo tag spec, e.g. `/sale_custom:TestOrder.test_total` or
    /// `/sale_custom,-post_install`; the modules it names are installed.
    #[arg(long, value_name = "SPEC", allow_hyphen_values = true)]
    pub tags: Option<String>,
    /// Re-run only the tests that failed, raised an error or did not finish
    /// in the newest run with results (or in `--run`).
    #[arg(long)]
    pub failed: bool,
    /// With `--failed`: the run to re-run the failures of.
    #[arg(long, conflicts_with_all = ["module", "tags", "changed"], value_name = "RUN_ID")]
    pub run: Option<String>,
    /// Test the modules changed on the feature checked out since it left its
    /// base branch (committed, uncommitted and untracked files).
    #[arg(long, conflicts_with_all = ["module", "tags", "failed"])]
    pub changed: bool,
    /// Build the template database with the dependencies again (after a
    /// dependency's code changed).
    #[arg(long)]
    pub fresh_base: bool,
    /// Longest the template build and the tests may each take, in seconds.
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=86_400))]
    pub timeout: Option<u64>,
    /// Print the run and its per-test results as JSON on stdout (progress
    /// stays on stderr).
    #[arg(long, conflicts_with = "junit")]
    pub json: bool,
    /// Also write the results as JUnit XML to this file, for CI.
    #[arg(long, value_name = "FILE")]
    pub junit: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    /// `<project>#<instance>`, or `<project>` when it has one instance.
    #[arg(value_name = "PROJECT[#INSTANCE]")]
    pub target: Target,
    /// Technical module names (`all` is refused: name the modules).
    #[arg(required = true, value_name = "MODULE")]
    pub modules: Vec<String>,
    /// Do not print instance output (it is still written to the log file).
    #[arg(short, long)]
    pub quiet: bool,
}

#[derive(Debug, Subcommand)]
pub enum DbCommand {
    /// List the databases the project's Odoo offers.
    List(ListArgs),
    /// Create an Odoo database. The admin password is asked for on the
    /// terminal (or read from stdin with `--password-stdin`), never taken
    /// as an argument.
    Create(DbCreateArgs),
    /// Back up a database into the project's `backups/` folder.
    Backup(DbBackupArgs),
    /// Restore a dump (Odoo backup zip, `pg_dump` file or SQL script) as a
    /// new database. Restore only dumps you trust.
    Restore(DbRestoreArgs),
    /// Copy a database with its filestore.
    Duplicate(DbDuplicateArgs),
    /// Delete a database and its filestore.
    Delete(DbDeleteArgs),
    /// Make a database the project already has client-safe: a snapshot
    /// first (restore it to undo), then Odoo's neutralization and OdHive's
    /// steps of the level.
    MakeSafe(DbMakeSafeArgs),
    /// Take, list, restore and delete instant restore points.
    #[command(subcommand)]
    Snapshot(SnapshotCommand),
}

/// `--json` on a command that prints data.
#[derive(Debug, Args)]
pub struct JsonArg {
    /// Print the answer as JSON (the schema of the service API's answer)
    /// instead of text, for scripts and AI tools.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Project name.
    pub project: String,
    #[command(flatten)]
    pub json: JsonArg,
}

#[derive(Debug, Args)]
pub struct ProjectArg {
    /// Project name.
    pub project: String,
}

#[derive(Debug, Args)]
pub struct DbArg {
    /// Project name.
    pub project: String,
    /// Database name.
    pub database: String,
}

#[derive(Debug, Args)]
pub struct StopInstancesArg {
    /// Stop the project's instances running on the database first (and
    /// start them again afterwards).
    #[arg(long)]
    pub stop_instances: bool,
}

#[derive(Debug, Args)]
pub struct DbBackupArgs {
    #[command(flatten)]
    pub db: DbArg,
    /// `zip`: Odoo's backup with the filestore; `dump`: a `pg_dump` archive only.
    #[arg(long, value_enum, default_value_t = BackupFormatArg::Zip)]
    pub format: BackupFormatArg,
}

/// [`BackupFormat`] on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum BackupFormatArg {
    Zip,
    Dump,
}

/// [`SafetyLevel`] on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SafetyArg {
    /// Odoo's neutralization plus the subscription link, database UUID,
    /// mail servers, webhooks and `web.base.url`.
    Neutralize,
    /// Also one development password for every active user (printed once),
    /// two-factor off, API keys removed.
    DevLogins,
    /// Also partners' emails, phones, streets and bank account numbers
    /// replaced or cleared.
    Anonymize,
}

impl From<SafetyArg> for SafetyLevel {
    fn from(a: SafetyArg) -> Self {
        match a {
            SafetyArg::Neutralize => Self::Neutralize,
            SafetyArg::DevLogins => Self::DevLogins,
            SafetyArg::Anonymize => Self::Anonymize,
        }
    }
}

impl From<BackupFormatArg> for BackupFormat {
    fn from(f: BackupFormatArg) -> Self {
        match f {
            BackupFormatArg::Zip => Self::Zip,
            BackupFormatArg::Dump => Self::Dump,
        }
    }
}

#[derive(Debug, Args)]
pub struct DbRestoreArgs {
    /// Project name.
    pub project: String,
    /// The dump file.
    pub file: PathBuf,
    /// Name of the new database.
    #[arg(long, value_name = "DATABASE")]
    pub name: String,
    /// Keep the database as it was: no neutralization (mail servers and
    /// crons stay on).
    #[arg(long)]
    pub no_neutralize: bool,
    /// Keep the database UUID (a moved database, not a copy).
    #[arg(long)]
    pub keep_uuid: bool,
    /// How far to make the restored database client-safe. Default
    /// `neutralize`.
    #[arg(
        long,
        value_enum,
        value_name = "LEVEL",
        conflicts_with = "no_neutralize"
    )]
    pub safety: Option<SafetyArg>,
}

#[derive(Debug, Args)]
pub struct DbCreateArgs {
    /// Project name.
    pub project: String,
    /// New database name.
    pub name: String,
    /// Modules to install besides `base` (`sale,stock` or repeated).
    #[arg(
        short = 'i',
        long = "install",
        value_name = "MODULE",
        value_delimiter = ','
    )]
    pub modules: Vec<String>,
    /// Install demo data.
    #[arg(long)]
    pub demo: bool,
    /// Language, e.g. `fr_BE` (also the admin's). Default `en_US`.
    #[arg(long, value_name = "LANG")]
    pub language: Option<String>,
    /// Two-letter country code of the main company (sets its currency).
    #[arg(long, value_name = "CODE")]
    pub country: Option<String>,
    /// Admin login. Default `admin`.
    #[arg(long)]
    pub login: Option<String>,
    /// Read the admin password from the first line of stdin instead of
    /// asking on the terminal.
    #[arg(long)]
    pub password_stdin: bool,
}

#[derive(Debug, Args)]
pub struct DbDuplicateArgs {
    #[command(flatten)]
    pub db: DbArg,
    /// Name of the copy.
    pub name: String,
    /// Neutralize the copy (mail servers off, crons off, …).
    #[arg(long)]
    pub neutralize: bool,
    /// Neutralize the copy and make it client-safe at this level (implies
    /// `--neutralize`).
    #[arg(long, value_enum, value_name = "LEVEL")]
    pub safety: Option<SafetyArg>,
    #[command(flatten)]
    pub stop: StopInstancesArg,
}

#[derive(Debug, Args)]
pub struct DbMakeSafeArgs {
    #[command(flatten)]
    pub db: DbArg,
    /// How far to make it client-safe. Default `neutralize`.
    #[arg(long, value_enum, value_name = "LEVEL")]
    pub safety: Option<SafetyArg>,
    #[command(flatten)]
    pub stop: StopInstancesArg,
}

#[derive(Debug, Args)]
pub struct DbDeleteArgs {
    #[command(flatten)]
    pub db: DbArg,
    /// Delete without asking to type the name.
    #[arg(short, long)]
    pub yes: bool,
    /// Take a snapshot first, to undo the delete with.
    #[arg(long)]
    pub snapshot: bool,
}

#[derive(Debug, Subcommand)]
pub enum SnapshotCommand {
    /// Take a snapshot of a database.
    Create(SnapshotCreateArgs),
    /// List a project's snapshots.
    List(ListArgs),
    /// Put a database back as it was when the snapshot was taken.
    Restore(SnapshotRestoreArgs),
    /// Delete a snapshot.
    Delete(SnapshotDeleteArgs),
}

#[derive(Debug, Args)]
pub struct SnapshotCreateArgs {
    #[command(flatten)]
    pub db: DbArg,
    #[command(flatten)]
    pub stop: StopInstancesArg,
}

#[derive(Debug, Args)]
pub struct SnapshotArg {
    /// Project name.
    pub project: String,
    /// Snapshot name, `<database>__snap_<YYYYMMDDHHMMSS>`.
    pub snapshot: String,
}

#[derive(Debug, Args)]
pub struct SnapshotRestoreArgs {
    #[command(flatten)]
    pub snapshot: SnapshotArg,
    /// Restore without asking (the database's current state is lost).
    #[arg(short, long)]
    pub yes: bool,
    #[command(flatten)]
    pub stop: StopInstancesArg,
}

#[derive(Debug, Args)]
pub struct SnapshotDeleteArgs {
    #[command(flatten)]
    pub snapshot: SnapshotArg,
    /// Delete without asking.
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct DebugBundleArgs {
    /// Project name.
    pub project: String,
    /// Where to save the zip (default: `odhive-debug-<project>-<time>.zip`
    /// in the current folder). An existing file is never overwritten.
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
    /// Instances whose logs are added (repeatable; default: all).
    #[arg(long = "instance", value_name = "ID", conflicts_with = "no_logs")]
    pub instances: Vec<String>,
    /// Add no instance logs.
    #[arg(long)]
    pub no_logs: bool,
    /// Keep Odoo's SQL query lines (they can hold values such as password
    /// hashes; masked where recognised).
    #[arg(long)]
    pub sql: bool,
    /// Leave out the PostgreSQL server log.
    #[arg(long)]
    pub no_postgres: bool,
}

#[derive(Debug, Subcommand)]
pub enum MailCommand {
    /// List the mail a project caught, newest first.
    List(MailListArgs),
    /// Show one caught mail (the newest without an id).
    Show(MailShowArgs),
    /// Delete every mail a project caught.
    Clear(MailClearArgs),
}

#[derive(Debug, Args)]
pub struct MailListArgs {
    /// Project name.
    pub project: String,
    /// Only mail whose subject, sender or recipients contain this text.
    #[arg(short, long, value_name = "TEXT")]
    pub search: Option<String>,
    /// Number of mails to show (1–500).
    #[arg(short = 'n', long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=500))]
    pub limit: u16,
    #[command(flatten)]
    pub json: JsonArg,
}

#[derive(Debug, Args)]
pub struct MailShowArgs {
    /// Project name.
    pub project: String,
    /// Mail id, as `odhive mail list` shows it; the newest mail when omitted.
    pub id: Option<String>,
    /// Print the whole message as received (`.eml`), e.g. to save it with
    /// `> mail.eml`.
    #[arg(long, conflicts_with_all = ["html", "headers", "json"])]
    pub raw: bool,
    /// Print the HTML body's source instead of the text.
    #[arg(long)]
    pub html: bool,
    /// Also print every header.
    #[arg(long)]
    pub headers: bool,
    /// Print the parsed message as JSON (the schema of the service API's
    /// answer: headline, every header, text and HTML body, attachments)
    /// instead of text, for scripts and AI tools.
    #[arg(long, conflicts_with_all = ["html", "headers"])]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct MailClearArgs {
    /// Project name.
    pub project: String,
    /// Clear without asking.
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum ModulesCommand {
    /// List a project's modules with their state in each database its
    /// instances use (custom modules unless `--source` says otherwise).
    List(ModulesListArgs),
    /// Show one module: manifest, folder, state per database and its
    /// dependencies.
    Show(ModulesShowArgs),
}

/// Where the modules `odhive modules list` shows come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ModuleSourceArg {
    /// The project's own module folders.
    Custom,
    /// The Odoo (Community) source tree.
    Odoo,
    /// The Enterprise tree.
    Enterprise,
    /// Every folder of the addons path.
    All,
}

/// Which states `odhive modules list` keeps (in at least one database).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ModuleStateArg {
    /// Installed (also when marked to update or remove).
    Installed,
    /// Not installed, or not known to the database yet.
    NotInstalled,
    /// Installed, and the manifest's version is newer.
    NeedsUpdate,
    /// Marked to install, update or remove at the next update.
    Pending,
    /// Manifest unreadable, a dependency that can't be loaded, or a cycle.
    Problems,
}

#[derive(Debug, Args)]
pub struct ModulesListArgs {
    /// Project name.
    pub project: String,
    /// Only modules whose technical name, name or summary contain this text.
    #[arg(short, long, value_name = "TEXT")]
    pub search: Option<String>,
    /// Where the modules come from.
    #[arg(long, value_enum, default_value_t = ModuleSourceArg::Custom)]
    pub source: ModuleSourceArg,
    /// Shorthand for `--source all`.
    #[arg(short, long, conflicts_with = "source")]
    pub all: bool,
    /// Only this category; a parent (`Sales`) also takes its subcategories.
    #[arg(short, long, value_name = "CATEGORY")]
    pub category: Option<String>,
    /// Only modules in this state in at least one database.
    #[arg(long, value_enum)]
    pub state: Option<ModuleStateArg>,
    /// Read only this database (one the project's instances use).
    #[arg(short, long, value_name = "NAME")]
    pub database: Option<String>,
    #[command(flatten)]
    pub json: JsonArg,
}

#[derive(Debug, Args)]
pub struct ModulesShowArgs {
    /// Project name.
    pub project: String,
    /// Technical name of the module (its folder name).
    pub module: String,
    #[command(flatten)]
    pub json: JsonArg,
}

#[derive(Debug, Subcommand)]
pub enum PgCommand {
    /// List OdHive's PostgreSQL containers with their state, version, port,
    /// data size and the projects using them.
    List(JsonArg),
    /// Create a PostgreSQL container from the pinned official image (pulled
    /// when needed), published on 127.0.0.1 only. It is not started.
    Create(PgCreateArgs),
    /// Start a container (already running is fine).
    Start(PgNameArg),
    /// Stop a container (refused while an instance using it runs).
    Stop(PgNameArg),
    /// Remove a container. Its data is kept unless `--delete-data` is given.
    Remove(PgRemoveArgs),
}

#[derive(Debug, Args)]
pub struct PgNameArg {
    /// Container name, as `odhive pg list` shows it.
    pub name: String,
}

#[derive(Debug, Args)]
pub struct PgCreateArgs {
    /// Name: lowercase letters, digits, '_' and '-'.
    pub name: String,
    /// PostgreSQL major version (default: the one `odhive pg list` marks).
    #[arg(long = "version", value_name = "MAJOR")]
    pub major: Option<u16>,
    /// Port on 127.0.0.1 (default: the first free one from 15432).
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,
}

#[derive(Debug, Args)]
pub struct PgRemoveArgs {
    #[command(flatten)]
    pub name: PgNameArg,
    /// Also delete its data volume and password (asks to type the name).
    #[arg(long)]
    pub delete_data: bool,
    /// Delete the data without asking to type the name.
    #[arg(short, long, requires = "delete_data")]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum OdooContainerCommand {
    /// List each project's Odoo containers (instances and the tool
    /// container) and venv volume, with the projects set to run Odoo in a
    /// container.
    List(JsonArg),
    /// Remove a project's Odoo containers and venv volume (refused while one
    /// of its instances runs). The image stays; `odhive project setup` makes
    /// the venv again.
    Remove(OdooContainerRemoveArgs),
    /// Rebuild a project's Odoo container (refused while one of its
    /// instances runs): its containers and venv volume are removed, the
    /// image is built again without the engine's cache, and the venv and
    /// requirements are installed again.
    Rebuild(OdooContainerRebuildArgs),
}

#[derive(Debug, Args)]
pub struct OdooContainerRebuildArgs {
    /// Project name.
    pub project: String,
    /// Rebuild without asking.
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct OdooContainerRemoveArgs {
    /// Project name.
    pub project: String,
    /// Remove without asking.
    #[arg(short, long)]
    pub yes: bool,
}
