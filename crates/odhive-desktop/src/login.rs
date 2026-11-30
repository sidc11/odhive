//! "Start OdHive on Login": the same systemd user unit / launchd agent as
//! `odhive service install`. The app runs the `odhive` binary next to it
//! (never through a shell) to turn it on or off, so there is one place
//! that writes the unit; whether it is on is read from the unit's file.
//!
//! Turning it off keeps the running service (and the instances it runs)
//! going: it only stops starting at the next login.

use std::path::Path;
use std::process::{Command, Stdio};

use odhive_core::autostart;
use odhive_core::config::AppPaths;

/// Longest problem text kept from the `odhive` output.
const MAX_PROBLEM: usize = 300;

/// Whether the service starts at login.
pub fn enabled(paths: &AppPaths) -> bool {
    autostart::installed(paths)
}

/// The `odhive` arguments that turn start on login `on` or off for the
/// service on `port`.
pub fn args(on: bool, port: u16) -> Vec<String> {
    if on {
        vec![
            "--port".to_owned(),
            port.to_string(),
            "service".to_owned(),
            "install".to_owned(),
        ]
    } else {
        ["service", "uninstall", "--keep-running"]
            .map(str::to_owned)
            .to_vec()
    }
}

/// Turns start on login on or off with `odhive`; blocks until it is done.
/// The error is a short line to show.
pub fn set(odhive: &Path, on: bool, port: u16) -> Result<(), String> {
    let output = Command::new(odhive)
        .args(args(on, port))
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("Could not run {}: {e}", odhive.display()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(problem(on, &String::from_utf8_lossy(&output.stderr)))
}

/// What went wrong, from `odhive`'s error output: its last line (the error
/// itself) after a short lead.
fn problem(on: bool, stderr: &str) -> String {
    let what = if on {
        "Could not turn on start on login"
    } else {
        "Could not turn off start on login"
    };
    let last = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(|l| l.strip_prefix("Error: ").unwrap_or(l));
    match last {
        Some(line) => {
            let line: String = line.chars().take(MAX_PROBLEM).collect();
            format!("{what}: {line}")
        }
        None => what.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_installs_the_service_on_the_port_and_off_keeps_it_running() {
        assert_eq!(args(true, 7069), ["--port", "7069", "service", "install"]);
        assert_eq!(
            args(false, 7069),
            ["service", "uninstall", "--keep-running"]
        );
    }

    #[test]
    fn problems_name_what_failed_and_the_last_error_line() {
        assert_eq!(
            problem(
                true,
                "Installed …\nError: could not register the OdHive service\n\n"
            ),
            "Could not turn on start on login: could not register the OdHive service"
        );
        assert_eq!(problem(false, "  \n"), "Could not turn off start on login");
        let long = "x".repeat(1000);
        assert!(problem(true, &long).chars().count() < MAX_PROBLEM + 40);
    }

    #[test]
    fn it_runs_odhive_and_reports_its_error() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("args");
        let fake = dir.path().join("odhive");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\necho \"$*\" > '{}'\n[ \"$1\" = service ] && exit 0\necho 'Error: no bus' >&2\nexit 1\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(set(&fake, false, 7069), Ok(()));
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "service uninstall --keep-running\n"
        );
        assert_eq!(
            set(&fake, true, 7070),
            Err("Could not turn on start on login: no bus".to_owned())
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "--port 7070 service install\n"
        );
        assert!(set(&dir.path().join("missing"), true, 7069).is_err());
    }
}
