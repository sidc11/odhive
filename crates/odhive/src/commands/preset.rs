//! `odhive preset`: project presets (M21). `export` saves the preset the
//! service builds (`GET /projects/{name}/preset`) to a file and lists what
//! it left out. `odhive project create --preset <file>` ([`create`]) has the
//! service review the preset, prints everything the import would do, and
//! starts the import only once the developer confirms that review.

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use hyper::Method;
use odhive_core::config::Edition;
use odhive_core::names::validate_project_name;
use odhive_core::preset::review::{ImportReview, ImportStep};
use odhive_core::preset::{MAX_PRESET_BYTES, OdooRun, PRESET_FILE, PostgresRun};
use odhive_core::project::ReloadMode;
use odhive_server::jobs::JobResult;
use serde::Deserialize;
use serde_json::json;

use super::db::{confirm, job};
use super::mail::unsafe_char;
use super::{note, say};
use crate::cli::{PresetCommand, PresetExportArgs, ProjectAddArgs};
use crate::client::{API, Client, REQUEST_TIMEOUT};

/// The API's answer (`PresetExport`).
#[derive(Debug, Deserialize)]
struct Export {
    content: String,
    left_out: Vec<LeftOut>,
}

#[derive(Debug, Deserialize)]
struct LeftOut {
    item: String,
    reason: String,
}

pub async fn run(c: &Client, cmd: PresetCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        PresetCommand::Export(a) => export(c, &a).await,
    }
}

async fn export(c: &Client, a: &PresetExportArgs) -> anyhow::Result<ExitCode> {
    validate_project_name(&a.project)
        .with_context(|| format!("invalid project name {:?}", a.project))?;
    let reply = c
        .get(&format!("{API}/projects/{}/preset", a.project))
        .await?;
    let export: Export = reply.json()?;
    let target = target(a.output.as_deref());
    match &target {
        None => {
            let mut out = std::io::stdout().lock();
            out.write_all(export.content.as_bytes())
                .context("cannot print the preset")?;
        }
        Some(path) => {
            write_new(path, &export.content)?;
            say(format!("preset {}", path.display()));
        }
    }
    for left in &export.left_out {
        note(format!("left out: {}: {}", left.item, left.reason));
    }
    Ok(ExitCode::SUCCESS)
}

/// The file to write; `None` = stdout (`-o -`).
fn target(output: Option<&Path>) -> Option<PathBuf> {
    match output {
        Some(p) if p == Path::new("-") => None,
        Some(p) => Some(p.to_path_buf()),
        None => Some(PathBuf::from(PRESET_FILE)),
    }
}

/// Writes `text` to a new file; an existing one is never replaced.
fn write_new(path: &Path, text: &str) -> anyhow::Result<()> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path);
    let mut file = match file {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            bail!("{} exists; choose another name with -o", path.display())
        }
        Err(e) => return Err(e).with_context(|| format!("cannot create {}", path.display())),
    };
    file.write_all(text.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))
}

// ------------------------------------------------------------- import

/// `odhive project create --preset <file> [name] [--yes] [--no-setup]`.
///
/// The preset is untrusted: the service checks it (`POST /presets/review`)
/// and this only prints the review, as text. Nothing runs when the review
/// lists a blocker, or until the developer answers yes (or passed `--yes`).
/// The import is then bound to that review by its fingerprint: the same
/// text and name are sent, and the service refuses anything else.
pub async fn create(c: &Client, a: &ProjectAddArgs) -> anyhow::Result<ExitCode> {
    let file = a.preset.as_deref().context("--preset is missing")?;
    if let Some(name) = &a.name {
        validate_project_name(name).with_context(|| format!("invalid project name {name:?}"))?;
    }
    let content = read_preset(file)?;
    let request = json!({ "content": content, "name": a.name });
    let review: ImportReview = c
        .call(
            Method::POST,
            &format!("{API}/presets/review"),
            Some(&request),
            REQUEST_TIMEOUT,
        )
        .await?
        .json()?;
    for line in review_lines(&review, a.no_setup) {
        say(line);
    }
    let Some(name) = review.name.clone().filter(|_| review.ready()) else {
        if review.name.is_none() {
            note(
                "the preset has no name: add one, e.g. `odhive project create --preset <file> <name>`",
            );
        }
        bail!("nothing was done; fix what is listed under \"fix first\" and run the command again");
    };
    if !a.yes {
        confirm(&format!(
            "Import the preset as project {name}? Nothing has run yet. [y/N] "
        ))
        .await?;
    }
    let body = json!({
        "content": content,
        "name": a.name,
        "fingerprint": review.fingerprint,
        "setup": !a.no_setup,
    });
    let done = job(c, Method::POST, &format!("{API}/presets/import"), &body).await?;
    if let Some(JobResult::ImportPreset { imported }) = done.result {
        say(format!(
            "created project {} in {}",
            plain(&imported.project),
            plain(&imported.folder)
        ));
        if imported.setup.is_none() {
            say(format!(
                "next: `odhive project setup {name}`, then `odhive start {name}`"
            ));
            return Ok(ExitCode::SUCCESS);
        }
    }
    say(format!("ready: `odhive start {name}`"));
    Ok(ExitCode::SUCCESS)
}

/// Reads at most [`MAX_PRESET_BYTES`] of `path` (`-` = stdin) as UTF-8; a
/// bigger file is refused before it is sent.
fn read_preset(path: &Path) -> anyhow::Result<String> {
    let limit = u64::try_from(MAX_PRESET_BYTES).unwrap_or(u64::MAX) + 1;
    let mut bytes = Vec::new();
    if path == Path::new("-") {
        std::io::stdin()
            .lock()
            .take(limit)
            .read_to_end(&mut bytes)
            .context("cannot read the preset from stdin")?;
    } else {
        std::fs::File::open(path)
            .and_then(|f| f.take(limit).read_to_end(&mut bytes))
            .with_context(|| format!("cannot read {}", path.display()))?;
    }
    if bytes.len() > MAX_PRESET_BYTES {
        bail!(
            "{} is larger than {} KiB; a preset is never that big",
            path.display(),
            MAX_PRESET_BYTES / 1024
        );
    }
    String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("{} is not UTF-8 text", path.display()))
}

/// Text from the preset (or the service) for one terminal line: control
/// characters and bidirectional overrides become `�`, so a preset cannot
/// move the cursor, rewrite earlier lines or reorder what is shown.
fn plain(s: &str) -> String {
    s.chars()
        .map(|c| if unsafe_char(c) { '\u{FFFD}' } else { c })
        .collect()
}

/// The review as lines: what the preset sets up, every step in order, and
/// what must be fixed first.
fn review_lines(r: &ImportReview, no_setup: bool) -> Vec<String> {
    let mut lines = vec![format!(
        "preset: {}",
        r.name
            .as_deref()
            .map_or_else(|| "(no name)".to_owned(), plain)
    )];
    if let Some(d) = &r.description {
        lines.push(format!("description: {}", plain(d)));
    }
    lines.push(format!(
        "Odoo {} {}, Odoo runs {}, PostgreSQL {}",
        plain(&r.odoo_version),
        match r.edition {
            Edition::Community => "Community",
            Edition::Enterprise => "Enterprise",
        },
        match r.odoo_run {
            OdooRun::Native => "on this machine",
            OdooRun::Container => "in a container",
        },
        match r.postgres_run {
            PostgresRun::Local => "on this machine",
            PostgresRun::Container => "in a container",
        },
    ));
    lines.push("the import will:".to_owned());
    for (n, step) in r.steps.iter().enumerate() {
        lines.push(format!("  {}. {}", n + 1, step_line(step, no_setup)));
    }
    if !r.blockers.is_empty() {
        lines.push("fix first:".to_owned());
        for b in &r.blockers {
            lines.push(format!("  - {}", plain(b)));
        }
    }
    lines
}

fn step_line(step: &ImportStep, no_setup: bool) -> String {
    let skipped = if no_setup {
        " (skipped: --no-setup)"
    } else {
        ""
    };
    match step {
        ImportStep::CreateProject {
            name,
            folder,
            community,
            enterprise,
        } => {
            let enterprise = enterprise
                .as_deref()
                .map_or_else(String::new, |e| format!(", Enterprise source {}", plain(e)));
            format!(
                "create project {} in {} (Odoo source {}{enterprise})",
                plain(name),
                plain(folder),
                plain(community)
            )
        }
        ImportStep::CloneRepo {
            url,
            branch,
            folder,
            ..
        } => format!(
            "clone {} (branch {}) into {}, without hooks or submodules",
            plain(url),
            plain(branch),
            plain(folder)
        ),
        ImportStep::PostgresContainer { major } => {
            format!("create a PostgreSQL {major} container (or use the existing one)")
        }
        ImportStep::OdooContainer { python } => format!(
            "build the Odoo container image and its Python {} environment{skipped}",
            plain(python)
        ),
        ImportStep::PythonEnv { python } => format!(
            "create the Python environment ({}){skipped}",
            python.as_deref().map_or_else(
                || "the newest Python here that this Odoo supports".to_owned(),
                |p| format!("Python {}", plain(p))
            )
        ),
        ImportStep::InstallPackages => {
            format!("install Odoo's Python packages (requirements.txt){skipped}")
        }
        ImportStep::WriteOptions {
            options,
            section_entries,
            sections,
        } => {
            let mut line = format!("write {options} odoo.conf option(s)");
            if !sections.is_empty() {
                let names: Vec<String> = sections.iter().map(|s| plain(s)).collect();
                line.push_str(&format!(
                    " and {section_entries} entr(ies) in [{}]",
                    names.join("], [")
                ));
            }
            line
        }
        ImportStep::DevSettings {
            reload,
            mail_catcher,
        } => format!(
            "Smart Reload {}, mail catcher {}",
            match reload {
                ReloadMode::Auto => "auto",
                ReloadMode::Restart => "restart",
                ReloadMode::Off => "off",
            },
            if *mail_catcher { "on" } else { "off" }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn args(extra: &[&str]) -> PresetExportArgs {
        let mut argv = vec!["odhive", "preset", "export", "shop"];
        argv.extend_from_slice(extra);
        match crate::cli::Cli::try_parse_from(argv)
            .expect("parse")
            .command
        {
            Some(crate::cli::Command::Preset(PresetCommand::Export(a))) => a,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_output_defaults_to_the_preset_file_and_dash_prints() {
        assert_eq!(
            target(args(&[]).output.as_deref()),
            Some(PathBuf::from(PRESET_FILE))
        );
        assert_eq!(
            target(args(&["-o", "team.toml"]).output.as_deref()),
            Some(PathBuf::from("team.toml"))
        );
        assert_eq!(target(args(&["-o", "-"]).output.as_deref()), None);
    }

    #[test]
    fn an_existing_file_is_never_replaced() {
        let tmp = tempfile::tempdir().expect("tmp");
        let path = tmp.path().join(PRESET_FILE);
        write_new(&path, "format = 1\n").expect("write");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "format = 1\n"
        );
        let err = write_new(&path, "other").expect_err("exists");
        assert!(err.to_string().contains("exists"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "format = 1\n"
        );
    }

    #[test]
    fn the_answer_is_read() {
        let body = r#"{"file_name":"odhive-preset.toml","content":"format = 1\n","left_out":[{"item":"option admin_passwd","reason":"looks like a secret"}]}"#;
        let export: Export = serde_json::from_str(body).expect("json");
        assert_eq!(export.content, "format = 1\n");
        assert_eq!(export.left_out[0].item, "option admin_passwd");
        assert_eq!(export.left_out[0].reason, "looks like a secret");
    }

    fn add_args(argv: &[&str]) -> Result<ProjectAddArgs, clap::Error> {
        let mut all = vec!["odhive", "project", "create"];
        all.extend_from_slice(argv);
        match crate::cli::Cli::try_parse_from(all)?.command {
            Some(crate::cli::Command::Project(crate::cli::ProjectCommand::Add(a))) => Ok(a),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn create_takes_a_preset_instead_of_a_source() {
        let a = add_args(&["--preset", "team.toml"]).expect("preset alone");
        assert_eq!(a.preset.as_deref(), Some(Path::new("team.toml")));
        assert_eq!(a.name, None);
        assert!(!a.yes);
        let a = add_args(&["shop", "--preset", "team.toml", "--yes", "--no-setup"]).expect("all");
        assert_eq!(a.name.as_deref(), Some("shop"));
        assert!(a.yes && a.no_setup);
        let a = add_args(&["shop", "--source", "odoo-19.0"]).expect("no preset");
        assert_eq!(a.name_and_source().expect("both"), ("shop", "odoo-19.0"));

        // A preset sets these up itself; mixing them in is refused.
        for extra in [
            &["--source", "odoo-19.0"][..],
            &["--enterprise", "e"],
            &["--addons", "x"],
            &["--python", "/usr/bin/python3"],
            &["--no-requirements"],
            &["--odoo-in-container"],
        ] {
            let mut argv = vec!["shop", "--preset", "team.toml"];
            argv.extend_from_slice(extra);
            assert!(add_args(&argv).is_err(), "{extra:?}");
        }
        // Without a preset the name and source are needed, and --yes has
        // nothing to confirm.
        assert!(add_args(&["--source", "odoo-19.0"]).is_err());
        assert!(add_args(&["shop"]).is_err());
        let a = add_args(&["shop", "--source", "odoo-19.0", "--yes"]).expect("parsed");
        let err = a.name_and_source().expect_err("--yes").to_string();
        assert!(err.contains("--yes goes with --preset only"), "{err}");
    }

    #[test]
    fn a_preset_is_read_up_to_the_size_limit_as_utf8() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ok = tmp.path().join("ok.toml");
        std::fs::write(&ok, "format = 1\n").expect("write");
        assert_eq!(read_preset(&ok).expect("read"), "format = 1\n");

        let at_limit = tmp.path().join("limit.toml");
        std::fs::write(&at_limit, "#".repeat(MAX_PRESET_BYTES)).expect("write");
        assert_eq!(
            read_preset(&at_limit).expect("read").len(),
            MAX_PRESET_BYTES
        );

        let big = tmp.path().join("big.toml");
        std::fs::write(&big, "#".repeat(MAX_PRESET_BYTES + 1)).expect("write");
        let err = read_preset(&big).expect_err("too big").to_string();
        assert!(err.contains("larger than 64 KiB"), "{err}");

        let binary = tmp.path().join("bin.toml");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).expect("write");
        let err = read_preset(&binary).expect_err("binary").to_string();
        assert!(err.contains("not UTF-8"), "{err}");

        let err = read_preset(&tmp.path().join("missing.toml"))
            .expect_err("missing")
            .to_string();
        assert!(err.contains("cannot read"), "{err}");
    }

    fn sample_review() -> ImportReview {
        ImportReview {
            name: Some("teamshop".into()),
            description: Some("Shop \u{1b}[2Jsetup\nline two \u{202e}evil".into()),
            odoo_version: "19.0".into(),
            edition: Edition::Enterprise,
            odoo_run: OdooRun::Native,
            postgres_run: PostgresRun::Container,
            steps: vec![
                ImportStep::CreateProject {
                    name: "teamshop".into(),
                    folder: "/home/dev/OdHive/projects/teamshop".into(),
                    community: "odoo-19.0".into(),
                    enterprise: Some("enterprise-19.0".into()),
                },
                ImportStep::CloneRepo {
                    name: "shop-addons".into(),
                    url: "https://git.example.test/shop-addons".into(),
                    branch: "19.0".into(),
                    folder: "/home/dev/OdHive/projects/teamshop/repos/shop-addons".into(),
                },
                ImportStep::PostgresContainer { major: 17 },
                ImportStep::PythonEnv {
                    python: Some("3.12".into()),
                },
                ImportStep::InstallPackages,
                ImportStep::WriteOptions {
                    options: 2,
                    section_entries: 1,
                    sections: vec!["queue_job".into()],
                },
                ImportStep::DevSettings {
                    reload: ReloadMode::Restart,
                    mail_catcher: true,
                },
            ],
            blockers: vec![],
            fingerprint: "ab".repeat(32),
        }
    }

    #[test]
    fn the_review_lists_every_step_as_plain_text() {
        let lines = review_lines(&sample_review(), false);
        let text = lines.join("\n");
        assert_eq!(lines[0], "preset: teamshop");
        // The description cannot move the cursor, add a line or reorder text.
        assert_eq!(
            lines[1],
            "description: Shop \u{FFFD}[2Jsetup\u{FFFD}line two \u{FFFD}evil"
        );
        assert!(
            !text.contains('\u{1b}') && !text.contains('\u{202e}'),
            "{text}"
        );
        assert_eq!(
            lines[2],
            "Odoo 19.0 Enterprise, Odoo runs on this machine, PostgreSQL in a container"
        );
        for (line, want) in lines[4..].iter().zip([
            "  1. create project teamshop in /home/dev/OdHive/projects/teamshop (Odoo source odoo-19.0, Enterprise source enterprise-19.0)",
            "  2. clone https://git.example.test/shop-addons (branch 19.0) into /home/dev/OdHive/projects/teamshop/repos/shop-addons, without hooks or submodules",
            "  3. create a PostgreSQL 17 container (or use the existing one)",
            "  4. create the Python environment (Python 3.12)",
            "  5. install Odoo's Python packages (requirements.txt)",
            "  6. write 2 odoo.conf option(s) and 1 entr(ies) in [queue_job]",
            "  7. Smart Reload restart, mail catcher on",
        ]) {
            assert_eq!(line, want);
        }
        assert_eq!(lines.len(), 11, "{text}");
        assert!(!text.contains("fix first"), "{text}");

        let skipped = review_lines(&sample_review(), true).join("\n");
        assert!(
            skipped.contains("(Python 3.12) (skipped: --no-setup)"),
            "{skipped}"
        );
        assert!(
            skipped.contains("(requirements.txt) (skipped: --no-setup)"),
            "{skipped}"
        );
    }

    #[test]
    fn blockers_are_listed_and_a_review_reads_back_from_json() {
        let mut r = sample_review();
        r.name = None;
        r.blockers = vec![
            "choose a project name".into(),
            "register an Odoo 19.0 Community source first \u{7}".into(),
        ];
        assert!(!r.ready());
        let lines = review_lines(&r, false);
        assert_eq!(lines[0], "preset: (no name)");
        let at = lines
            .iter()
            .position(|l| l == "fix first:")
            .expect("blockers");
        assert_eq!(lines[at + 1], "  - choose a project name");
        assert_eq!(
            lines[at + 2],
            "  - register an Odoo 19.0 Community source first \u{FFFD}"
        );

        // What the service sends is what is shown.
        let sent = serde_json::to_string(&sample_review()).expect("json");
        let read: ImportReview = serde_json::from_str(&sent).expect("read");
        assert_eq!(read, sample_review());
        assert!(read.ready());
    }
}
