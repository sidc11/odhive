//! `odhive debug-bundle`: saves the project's debug bundle, the zip the web
//! UI downloads (secrets masked by the service), to a file.

use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use odhive_core::names::{validate_instance_id, validate_project_name};

use super::say;
use crate::cli::DebugBundleArgs;
use crate::client::{API, Client};

pub async fn save(c: &Client, a: &DebugBundleArgs) -> anyhow::Result<ExitCode> {
    let query = query(a)?;
    let path = format!("{API}/projects/{}/debug-bundle?{query}", a.project);
    // Written under a temporary name in the target folder, renamed when
    // complete: an interrupted download leaves no half zip behind.
    let dir = match &a.output {
        Some(out) => out
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
        None => PathBuf::from("."),
    };
    let part = dir.join(format!(".odhive-debug-{}.part", std::process::id()));
    let mut file = create_private(&part).await?;
    let saved = c.download(&path, &mut file).await;
    drop(file);
    let name = match saved {
        Ok(Ok(name)) => name,
        Ok(Err(reply)) => {
            let _ = tokio::fs::remove_file(&part).await;
            reply.check()?;
            unreachable!("an error reply")
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(e);
        }
    };
    let target = a.output.clone().unwrap_or_else(|| {
        dir.join(name.unwrap_or_else(|| format!("odhive-debug-{}.zip", a.project)))
    });
    // Never overwrite: a hard link fails when the name is taken.
    let linked = tokio::fs::hard_link(&part, &target).await;
    let _ = tokio::fs::remove_file(&part).await;
    match linked {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            bail!("{} exists; choose another name with -o", target.display())
        }
        Err(e) => return Err(e).with_context(|| format!("cannot save {}", target.display())),
    }
    say(format!("debug bundle {}", target.display()));
    Ok(ExitCode::SUCCESS)
}

/// The bundle request's query, names checked as the API checks them.
fn query(a: &DebugBundleArgs) -> anyhow::Result<String> {
    validate_project_name(&a.project)
        .with_context(|| format!("invalid project name {:?}", a.project))?;
    let mut q = vec![
        format!("sql={}", a.sql),
        format!("postgres={}", !a.no_postgres),
    ];
    if a.no_logs {
        q.push("instances=".to_owned());
    } else if !a.instances.is_empty() {
        for id in &a.instances {
            validate_instance_id(id).with_context(|| format!("invalid instance id {id:?}"))?;
        }
        q.push(format!("instances={}", a.instances.join(",")));
    }
    Ok(q.join("&"))
}

/// Creates `path` readable by the user only (the bundle holds logs).
async fn create_private(path: &Path) -> anyhow::Result<tokio::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true).mode(0o600);
    let file = opts
        .open(path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    Ok(tokio::fs::File::from_std(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(extra: &[&str]) -> DebugBundleArgs {
        use clap::Parser;
        let mut argv = vec!["odhive", "debug-bundle", "shop"];
        argv.extend_from_slice(extra);
        match crate::cli::Cli::try_parse_from(argv)
            .expect("parse")
            .command
        {
            Some(crate::cli::Command::DebugBundle(a)) => a,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_query_says_what_goes_in() {
        assert_eq!(query(&args(&[])).expect("q"), "sql=false&postgres=true");
        assert_eq!(
            query(&args(&[
                "--instance",
                "main",
                "--instance",
                "test",
                "--sql",
                "--no-postgres"
            ]))
            .expect("q"),
            "sql=true&postgres=false&instances=main,test"
        );
        assert_eq!(
            query(&args(&["--no-logs"])).expect("q"),
            "sql=false&postgres=true&instances="
        );
        assert!(query(&args(&["--instance", "a&sql=true"])).is_err());
        use clap::Parser;
        assert!(
            crate::cli::Cli::try_parse_from([
                "odhive",
                "debug-bundle",
                "shop",
                "--no-logs",
                "--instance",
                "x"
            ])
            .is_err()
        );
    }

    #[tokio::test]
    async fn bundle_files_are_private_and_never_replace_a_file() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().expect("tmp");
        let path = tmp.path().join("b.zip");
        drop(create_private(&path).await.expect("create"));
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(create_private(&path).await.is_err());
    }
}
