//! `odhive preset`: project presets (M21). `export` saves the preset the
//! service builds (`GET /projects/{name}/preset`) to a file and lists what
//! it left out.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use odhive_core::names::validate_project_name;
use odhive_core::preset::PRESET_FILE;
use serde::Deserialize;

use super::{note, say};
use crate::cli::{PresetCommand, PresetExportArgs};
use crate::client::{API, Client};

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
}
