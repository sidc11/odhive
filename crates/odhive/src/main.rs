//! `odhive` — the daily driver for Odoo developers.
#![forbid(unsafe_code)]

mod autostart;
mod cli;
mod client;
mod commands;
mod mcp;
mod service;

use std::process::ExitCode;

use clap::Parser;
use odhive_core::mcp::setup;
use odhive_core::platform::{effective_uid, ensure_not_root};
use tracing_subscriber::EnvFilter;

use crate::cli::{Cli, Command, ServiceCommand, TokenCommand};

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => code,
        Err(e) => {
            // An error can quote what others wrote (an API message naming a
            // branch, git's output): shown with hidden characters escaped.
            eprintln!("Error: {}", commands::shown(&format!("{e:?}")));
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<ExitCode> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => return Ok(usage_error(&e)),
    };
    // Commands print their own output; the service logs what it does.
    let serving = matches!(&cli.command, Some(Command::Serve(a)) if a.foreground);
    let default_level = if serving { "info" } else { "warn" };
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        // No colour codes in the service log.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level)),
        )
        .init();
    ensure_not_root(effective_uid())?;

    match cli.command {
        None => service::open(cli.port, !cli.no_browser).await,
        Some(Command::Serve(args)) if args.foreground => {
            let mode = if args.detached {
                service::Mode::Detached
            } else {
                service::Mode::Foreground
            };
            service::run(cli.port, mode).await
        }
        Some(Command::Serve(_)) => service::start(cli.port).await,
        Some(Command::Quit) => service::quit().await,
        Some(Command::Token(TokenCommand::Rotate)) => service::rotate_token().await,
        Some(Command::Service(ServiceCommand::Install)) => autostart::install(cli.port).await,
        Some(Command::Service(ServiceCommand::Uninstall(args))) => {
            autostart::uninstall(args.keep_running).await
        }
        Some(Command::Mcp(args)) => match args.command {
            None => mcp::run().await,
            Some(cli::McpCommand::Install { client }) => {
                print!(
                    "{}",
                    mcp::install_text(client.into(), &setup::current_program())
                );
                Ok(ExitCode::SUCCESS)
            }
        },
        Some(command) => commands::dispatch(command, cli.port).await,
    }
}

/// Prints clap's message (help, version or a usage error) and gives its
/// exit code. A message quoting a typed value that holds hidden characters
/// is printed plain with those escaped ([`commands::shown`]); any other keeps
/// clap's colours.
fn usage_error(e: &clap::Error) -> ExitCode {
    let text = e.render().to_string();
    let safe = commands::shown(&text);
    if safe == text {
        let _ = e.print();
    } else if e.use_stderr() {
        eprint!("{safe}");
    } else {
        print!("{safe}");
    }
    ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use odhive_core::launch::Target;

    use crate::cli::{Command, ProjectCommand, SourceCommand};

    #[test]
    fn cli_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn default_port_is_7069() {
        let cli = Cli::try_parse_from(["odhive"]).expect("parse");
        assert_eq!(cli.port, 7069);
        assert!(cli.command.is_none());
        assert!(!cli.no_browser);
    }

    #[test]
    fn serve_runs_detached_only_in_the_foreground() {
        let cli = Cli::try_parse_from(["odhive", "--port", "7070", "serve", "--foreground"])
            .expect("parse");
        assert!(matches!(
            cli.command,
            Some(Command::Serve(cli::ServeArgs {
                foreground: true,
                detached: false
            }))
        ));
        assert_eq!(cli.port, 7070);
        assert!(Cli::try_parse_from(["odhive", "serve", "--detached"]).is_err());
        assert!(Cli::try_parse_from(["odhive", "quit"]).is_ok());
        assert!(Cli::try_parse_from(["odhive", "token", "rotate"]).is_ok());
        assert!(Cli::try_parse_from(["odhive", "token"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(["odhive", "mcp"])
                .expect("parse")
                .command,
            Some(Command::Mcp(cli::McpArgs { command: None }))
        ));
        assert!(Cli::try_parse_from(["odhive", "mcp", "--level", "delete"]).is_err());
        let cli =
            Cli::try_parse_from(["odhive", "--port", "7070", "service", "install"]).expect("parse");
        assert!(matches!(
            cli.command,
            Some(Command::Service(ServiceCommand::Install))
        ));
        assert!(Cli::try_parse_from(["odhive", "service", "uninstall"]).is_ok());
        assert!(Cli::try_parse_from(["odhive", "service"]).is_err());
    }

    #[test]
    fn every_command_that_prints_data_takes_json() {
        for args in [
            &["project", "list"][..],
            &["source", "list"],
            &["status"],
            &["status", "shop#main"],
            &["db", "list", "shop"],
            &["db", "snapshot", "list", "shop"],
            &["mail", "list", "shop"],
            &["mail", "show", "shop"],
            &["modules", "list", "shop"],
            &["modules", "show", "shop", "sale"],
            &["test", "shop", "-m", "sale"],
            &["test-watch", "shop"],
            &["feature", "list", "shop"],
            &["pg", "list"],
            &["odoo-container", "list"],
        ] {
            let mut all = vec!["odhive"];
            all.extend_from_slice(args);
            all.push("--json");
            assert!(Cli::try_parse_from(&all).is_ok(), "{all:?}");
        }
        // Commands that change something print progress, not data.
        assert!(Cli::try_parse_from(["odhive", "stop", "shop", "--json"]).is_err());
        assert!(
            Cli::try_parse_from(["odhive", "mail", "show", "shop", "--json", "--html"]).is_err()
        );
    }

    #[test]
    fn mcp_install_prints_for_a_known_client_and_never_writes() {
        use crate::cli::{McpArgs, McpClientArg, McpCommand};
        use odhive_core::mcp::setup::McpClient;
        let parse = |args: &[&str]| {
            let mut all = vec!["odhive", "mcp", "install"];
            all.extend_from_slice(args);
            Cli::try_parse_from(all).map(|c| c.command)
        };
        let Ok(Some(Command::Mcp(McpArgs {
            command: Some(McpCommand::Install { client }),
        }))) = parse(&["--client", "claude-code"])
        else {
            panic!("install");
        };
        assert_eq!(client, McpClientArg::ClaudeCode);
        // Every client the core knows can be named, by the same id.
        for c in McpClient::ALL {
            let Ok(Some(Command::Mcp(McpArgs {
                command: Some(McpCommand::Install { client }),
            }))) = parse(&["--client", c.id()])
            else {
                panic!("{}", c.id());
            };
            assert_eq!(McpClient::from(client), c);
        }
        assert!(parse(&[]).is_err(), "--client is required");
        assert!(parse(&["--client", "notepad"]).is_err());
        // No way to make it write another tool's config.
        assert!(parse(&["--client", "cursor", "--write"]).is_err());
        assert!(parse(&["--client", "cursor", "--yes"]).is_err());
    }

    #[test]
    fn port_zero_is_rejected() {
        assert!(Cli::try_parse_from(["odhive", "--port", "0"]).is_err());
    }

    #[test]
    fn start_takes_a_project_or_instance_target() {
        let cli = Cli::try_parse_from(["odhive", "start", "shop#test", "-q"]).expect("parse");
        let Some(Command::Start(args)) = cli.command else {
            panic!("{:?}", cli.command);
        };
        assert_eq!(
            args.target.target,
            "shop#test".parse::<Target>().expect("t")
        );
        assert!(args.quiet);
        assert!(!args.anyway, "the production check is on by default");
        for (cmd, anyway) in [("start", true), ("restart", true), ("start", false)] {
            let mut argv = vec!["odhive", cmd, "shop"];
            if anyway {
                argv.push("--anyway");
            }
            let cli = Cli::try_parse_from(argv).expect("parse");
            let Some(Command::Start(args) | Command::Restart(args)) = cli.command else {
                panic!("{:?}", cli.command);
            };
            assert_eq!(args.anyway, anyway, "{cmd}");
        }
        assert!(Cli::try_parse_from(["odhive", "stop", "shop", "--anyway"]).is_err());
        for bad in ["Shop", "shop#", "shop#a#b", "../etc"] {
            assert!(
                Cli::try_parse_from(["odhive", "stop", bad]).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn project_add_requires_a_source() {
        assert!(Cli::try_parse_from(["odhive", "project", "add", "shop"]).is_err());
        let cli = Cli::try_parse_from([
            "odhive",
            "project",
            "add",
            "shop",
            "--source",
            "odoo-19.0",
            "--addons",
            "/a",
            "--addons",
            "/b",
            "--no-requirements",
        ])
        .expect("parse");
        let Some(Command::Project(ProjectCommand::Add(args))) = cli.command else {
            panic!("{:?}", cli.command);
        };
        assert_eq!(args.addons.len(), 2);
        assert!(args.env.no_requirements && !args.no_setup);
    }

    #[test]
    fn enterprise_sources_need_a_version() {
        assert!(Cli::try_parse_from(["odhive", "source", "add", "/e", "--enterprise"]).is_err());
        let cli = Cli::try_parse_from([
            "odhive",
            "source",
            "add",
            "/e",
            "--enterprise",
            "--odoo-version",
            "19.0",
        ])
        .expect("parse");
        assert!(matches!(
            cli.command,
            Some(Command::Source(SourceCommand::Add {
                enterprise: true,
                odoo_version: Some(_),
                ..
            }))
        ));
        assert!(Cli::try_parse_from(["odhive", "source", "clone", "18.0"]).is_err());
    }

    #[test]
    fn database_commands_parse() {
        use crate::cli::{BackupFormatArg, DbCommand, SnapshotCommand};
        let parse = |args: &[&str]| {
            let mut argv = vec!["odhive", "db"];
            argv.extend_from_slice(args);
            match Cli::try_parse_from(argv).map(|c| c.command) {
                Ok(Some(Command::Db(cmd))) => Ok(cmd),
                Ok(other) => panic!("{other:?}"),
                Err(e) => Err(e),
            }
        };
        let Ok(DbCommand::Backup(b)) = parse(&["backup", "shop", "shop_main"]) else {
            panic!("backup");
        };
        assert_eq!(b.format, BackupFormatArg::Zip);
        let Ok(DbCommand::Backup(b)) = parse(&["backup", "shop", "shop_main", "--format", "dump"])
        else {
            panic!("backup");
        };
        assert_eq!(b.format, BackupFormatArg::Dump);
        assert!(parse(&["backup", "shop", "x", "--format", "tar"]).is_err());
        assert!(
            parse(&["restore", "shop", "dump.zip"]).is_err(),
            "--name is required"
        );
        let Ok(DbCommand::Restore(r)) = parse(&[
            "restore",
            "shop",
            "dump.zip",
            "--name",
            "copy",
            "--keep-uuid",
        ]) else {
            panic!("restore");
        };
        assert!(r.keep_uuid && !r.no_neutralize);
        let Ok(DbCommand::Delete(d)) = parse(&["delete", "shop", "shop_main", "-y"]) else {
            panic!("delete");
        };
        assert!(d.yes && !d.snapshot);
        let Ok(DbCommand::Duplicate(d)) = parse(&[
            "duplicate",
            "shop",
            "shop_main",
            "shop_test",
            "--stop-instances",
        ]) else {
            panic!("duplicate");
        };
        assert!(d.stop.stop_instances && !d.neutralize);
        assert!(matches!(
            parse(&["snapshot", "create", "shop", "shop_main"]),
            Ok(DbCommand::Snapshot(SnapshotCommand::Create(_)))
        ));
        assert!(matches!(
            parse(&["snapshot", "list", "shop"]),
            Ok(DbCommand::Snapshot(SnapshotCommand::List(_)))
        ));
        assert!(matches!(
            parse(&["snapshot", "restore", "shop", "s", "--yes"]),
            Ok(DbCommand::Snapshot(SnapshotCommand::Restore(_)))
        ));
        assert!(matches!(
            parse(&["snapshot", "delete", "shop", "s"]),
            Ok(DbCommand::Snapshot(SnapshotCommand::Delete(_)))
        ));
        assert!(matches!(parse(&["list", "shop"]), Ok(DbCommand::List(_))));
    }

    #[test]
    fn update_needs_a_target_and_modules() {
        assert!(Cli::try_parse_from(["odhive", "update", "shop#main"]).is_err());
        let cli = Cli::try_parse_from(["odhive", "update", "shop#main", "sale", "stock", "-q"])
            .expect("parse");
        let Some(Command::Update(args)) = cli.command else {
            panic!("{:?}", cli.command);
        };
        assert_eq!(args.modules, ["sale", "stock"]);
        assert!(args.quiet);
        assert!(Cli::try_parse_from(["odhive", "update", "Bad", "sale"]).is_err());
    }

    #[test]
    fn install_needs_a_target_and_modules() {
        assert!(Cli::try_parse_from(["odhive", "install", "shop#main"]).is_err());
        let cli =
            Cli::try_parse_from(["odhive", "install", "shop#main", "sale", "-q"]).expect("parse");
        let Some(Command::Install(args)) = cli.command else {
            panic!("{:?}", cli.command);
        };
        assert_eq!(args.modules, ["sale"]);
        assert!(args.quiet);
    }

    #[test]
    fn db_create_never_takes_a_password_argument() {
        let cli = Cli::try_parse_from([
            "odhive",
            "db",
            "create",
            "shop",
            "shop_main",
            "-i",
            "sale,stock",
            "-i",
            "web",
            "--demo",
            "--country",
            "BE",
            "--password-stdin",
        ])
        .expect("parse");
        let Some(Command::Db(crate::cli::DbCommand::Create(a))) = cli.command else {
            panic!("{:?}", cli.command);
        };
        assert_eq!(a.modules, ["sale", "stock", "web"]);
        assert!(a.demo && a.password_stdin);
        assert_eq!(a.country.as_deref(), Some("BE"));
        assert!(
            Cli::try_parse_from(["odhive", "db", "create", "shop", "x_db", "--password", "pw"])
                .is_err()
        );
    }

    #[test]
    fn logs_defaults_to_fifty_lines() {
        let cli = Cli::try_parse_from(["odhive", "logs", "shop", "-f"]).expect("parse");
        let Some(Command::Logs(args)) = cli.command else {
            panic!("{:?}", cli.command);
        };
        assert!(args.follow);
        assert_eq!(args.lines, 50);
    }

    #[test]
    fn odoo_container_commands_parse() {
        use crate::cli::OdooContainerCommand;
        let parse = |args: &[&str]| {
            let mut all = vec!["odhive", "odoo-container"];
            all.extend_from_slice(args);
            match Cli::try_parse_from(all) {
                Ok(Cli {
                    command: Some(Command::OdooContainer(cmd)),
                    ..
                }) => Ok(cmd),
                other => Err(format!("{other:?}")),
            }
        };
        assert!(matches!(
            parse(&["list"]),
            Ok(OdooContainerCommand::List(_))
        ));
        let Ok(OdooContainerCommand::Remove(r)) = parse(&["remove", "shop"]) else {
            panic!("remove");
        };
        assert_eq!(r.project, "shop");
        assert!(!r.yes);
        let Ok(OdooContainerCommand::Remove(r)) = parse(&["remove", "shop", "-y"]) else {
            panic!("remove");
        };
        assert!(r.yes);
        assert!(parse(&["remove"]).is_err());
        let Ok(OdooContainerCommand::Rebuild(r)) = parse(&["rebuild", "shop"]) else {
            panic!("rebuild");
        };
        assert_eq!(r.project, "shop");
        assert!(!r.yes);
        let Ok(OdooContainerCommand::Rebuild(r)) = parse(&["rebuild", "shop", "--yes"]) else {
            panic!("rebuild");
        };
        assert!(r.yes);
        assert!(parse(&["rebuild"]).is_err());
    }

    #[test]
    fn project_commands_choose_where_odoo_runs() {
        use crate::cli::{OdooPlace, ProjectCommand};
        let parse = |args: &[&str]| {
            let mut all = vec!["odhive", "project"];
            all.extend_from_slice(args);
            match Cli::try_parse_from(all) {
                Ok(Cli {
                    command: Some(Command::Project(cmd)),
                    ..
                }) => Ok(cmd),
                other => Err(format!("{other:?}")),
            }
        };
        let Ok(ProjectCommand::Add(a)) = parse(&[
            "create",
            "shop",
            "--source",
            "odoo-19.0",
            "--odoo-in-container",
        ]) else {
            panic!("create");
        };
        assert!(a.odoo_in_container);
        let Ok(ProjectCommand::Add(a)) = parse(&["add", "shop", "--source", "odoo-19.0"]) else {
            panic!("add");
        };
        assert!(!a.odoo_in_container, "on this machine by default");
        assert!(
            parse(&[
                "add",
                "shop",
                "--source",
                "odoo-19.0",
                "--odoo-in-container",
                "--python",
                "/usr/bin/python3",
            ])
            .is_err(),
            "a container brings its own Python"
        );

        let Ok(ProjectCommand::RunOdoo(r)) = parse(&["run-odoo", "shop", "container"]) else {
            panic!("run-odoo");
        };
        assert_eq!((r.name.as_str(), r.place), ("shop", OdooPlace::Container));
        assert!(!r.yes && !r.no_setup && !r.no_requirements);
        let Ok(ProjectCommand::RunOdoo(r)) =
            parse(&["run-odoo", "shop", "machine", "-y", "--no-setup"])
        else {
            panic!("run-odoo");
        };
        assert_eq!(r.place, OdooPlace::Machine);
        assert!(r.yes && r.no_setup);
        assert!(parse(&["run-odoo", "shop"]).is_err());
        assert!(parse(&["run-odoo", "shop", "docker"]).is_err());
        assert!(
            parse(&[
                "run-odoo",
                "shop",
                "machine",
                "--no-setup",
                "--no-requirements"
            ])
            .is_err()
        );
    }

    #[test]
    fn pg_commands_parse() {
        use crate::cli::PgCommand;
        let parse = |args: &[&str]| {
            let mut all = vec!["odhive", "pg"];
            all.extend_from_slice(args);
            match Cli::try_parse_from(all) {
                Ok(Cli {
                    command: Some(Command::Pg(cmd)),
                    ..
                }) => Ok(cmd),
                other => Err(format!("{other:?}")),
            }
        };
        assert!(matches!(parse(&["list"]), Ok(PgCommand::List(_))));
        let Ok(PgCommand::Create(c)) =
            parse(&["create", "pg16", "--version", "16", "--port", "15500"])
        else {
            panic!("create");
        };
        assert_eq!(
            (c.name.as_str(), c.major, c.port),
            ("pg16", Some(16), Some(15500))
        );
        let Ok(PgCommand::Create(c)) = parse(&["create", "pg17"]) else {
            panic!("create");
        };
        assert_eq!((c.major, c.port), (None, None));
        assert!(parse(&["create", "pg17", "--port", "0"]).is_err());
        assert!(matches!(parse(&["start", "pg17"]), Ok(PgCommand::Start(_))));
        assert!(matches!(parse(&["stop", "pg17"]), Ok(PgCommand::Stop(_))));
        // The data is kept unless asked; --yes only with --delete-data.
        let Ok(PgCommand::Remove(r)) = parse(&["remove", "pg17"]) else {
            panic!("remove");
        };
        assert!(!r.delete_data && !r.yes);
        assert!(parse(&["remove", "pg17", "--yes"]).is_err());
        let Ok(PgCommand::Remove(r)) = parse(&["remove", "pg17", "--delete-data", "-y"]) else {
            panic!("remove");
        };
        assert!(r.delete_data && r.yes);
    }

    /// Every `odhive …` line in the README's shell blocks is a command this
    /// CLI accepts, so the README can't drift from the flags.
    /// `docs/llms.txt` tells AI tools which commands print JSON: each one
    /// parses, and every `--json` the parser has is on the page.
    #[test]
    fn llms_txt_commands_parse_and_list_every_json_command() {
        let page = include_str!("../../../docs/llms.txt");
        let mut in_sh = false;
        let mut listed = Vec::new();
        for line in page.lines() {
            if line.starts_with("```") {
                in_sh = line == "```sh";
                continue;
            }
            if !in_sh || !line.starts_with("odhive") {
                continue;
            }
            let args: Vec<&str> = line.split_whitespace().collect();
            if let Err(e) = Cli::try_parse_from(&args) {
                panic!("llms.txt command `{line}` doesn't parse: {e}");
            }
            assert!(args.contains(&"--json"), "{line}");
            listed.push(args[1..args.len() - 1].join(" "));
        }
        let mut with_json = Vec::new();
        json_commands(&Cli::command(), &mut Vec::new(), &mut with_json);
        assert!(with_json.len() >= 14, "{with_json:?}");
        for path in with_json {
            assert!(
                listed
                    .iter()
                    .any(|l| l == &path || l.starts_with(&format!("{path} "))),
                "`odhive {path} --json` missing from docs/llms.txt"
            );
        }
        assert!(page.contains("odhive mcp install --client claude-code"));
    }

    fn json_commands(cmd: &clap::Command, path: &mut Vec<String>, out: &mut Vec<String>) {
        if cmd.get_arguments().any(|a| a.get_id() == "json") {
            out.push(path.join(" "));
        }
        for sub in cmd.get_subcommands() {
            path.push(sub.get_name().to_owned());
            json_commands(sub, path, out);
            path.pop();
        }
    }

    #[test]
    fn readme_commands_parse() {
        let readme = include_str!("../../../README.md");
        let mut in_sh = false;
        let mut seen = 0;
        for line in readme.lines() {
            if line.starts_with("```") {
                in_sh = line == "```sh";
                continue;
            }
            let command = line.split(" #").next().unwrap_or_default().trim();
            if !in_sh || !command.starts_with("odhive") {
                continue;
            }
            let args: Vec<&str> = command.split_whitespace().collect();
            if let Err(e) = Cli::try_parse_from(&args) {
                panic!("README command `{command}` doesn't parse: {e}");
            }
            seen += 1;
        }
        assert!(seen > 40, "only {seen} README commands found");
        for command in [
            "odhive test shop --module my_module",
            "odhive test shop --failed",
            "odhive test shop --changed",
            "odhive test-watch shop on",
            "odhive feature new shop invoice-qr --base 19.0 --switch",
            "odhive feature switch shop invoice-qr --stash",
            "odhive feature switch shop --base",
            "odhive feature finish shop invoice-qr",
            "odhive preset export shop -o odhive-preset.toml",
            "odhive project create --preset odhive-preset.toml",
            "odhive project create --preset odhive-preset.toml shop2 --yes --no-setup",
            "odhive mcp install --client claude-code",
        ] {
            assert!(readme.contains(command), "{command}");
        }
    }
}
