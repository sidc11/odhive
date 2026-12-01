//! `odhive service install|uninstall`: lets systemd start the OdHive
//! service at login through a user unit.
//!
//! The installed service runs `odhive serve --foreground --detached`, the
//! same command the launcher starts. Once installed, the launcher starts the
//! service through systemd instead of spawning it itself, so there is only
//! ever one owner.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use odhive_core::config::AppPaths;
use odhive_core::python::find_executable;
use odhive_core::service_lock;

pub use odhive_core::autostart::{SYSTEMD_UNIT, installed, unit_file};

/// How long systemd gets to stop the service (instances stop in parallel,
/// 15 s each at most, and jobs get 20 s to clean up).
const STOP_TIMEOUT_SECS: u32 = 90;

/// How long one `systemctl` call may take.
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(120);

/// What the installed service runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// Absolute path of the `odhive` executable.
    pub exe: String,
    pub port: u16,
    /// `PATH` for the service: systemd's own one usually lacks the folders
    /// where uv, git or Python live.
    pub path_var: String,
}

impl Spec {
    fn args(&self) -> Vec<String> {
        [
            self.exe.as_str(),
            "--port",
            &self.port.to_string(),
            "serve",
            "--foreground",
            "--detached",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }
}

/// A value that goes into the unit file: UTF-8 without control characters,
/// so nothing can start a new line or key.
fn plain(what: &str, value: &OsStr) -> anyhow::Result<String> {
    let Some(s) = value.to_str() else {
        bail!("{what} is not valid UTF-8: {}", value.display());
    };
    if s.chars().any(char::is_control) {
        bail!("{what} contains control characters: {s:?}");
    }
    Ok(s.to_owned())
}

/// Only the absolute entries of `path_var`: relative ones would resolve
/// against the service's working directory.
fn service_path(path_var: &OsStr) -> anyhow::Result<String> {
    let dirs: Vec<PathBuf> = std::env::split_paths(path_var)
        .filter(|d| d.is_absolute())
        .collect();
    let joined = std::env::join_paths(dirs).context("PATH has an entry with ':'")?;
    plain("PATH", &joined)
}

impl Spec {
    /// The spec for this executable and environment.
    pub fn for_current(port: u16) -> anyhow::Result<Self> {
        let exe = std::env::current_exe().context("could not find the odhive executable")?;
        let exe = std::fs::canonicalize(&exe)
            .with_context(|| format!("could not resolve {}", exe.display()))?;
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        Ok(Self {
            exe: plain("the odhive path", exe.as_os_str())?,
            port,
            path_var: service_path(&path_var)?,
        })
    }
}

/// One argument of a systemd `ExecStart=` line: quoted, with backslashes,
/// quotes, specifiers (`%`) and variable references (`$`) escaped.
fn systemd_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A quoted `Environment=` assignment (no `$` expansion there).
fn systemd_env(key: &str, value: &str) -> String {
    let mut out = format!("\"{key}=");
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The systemd user unit.
pub fn systemd_unit(spec: &Spec) -> String {
    let exec = spec
        .args()
        .iter()
        .map(|a| systemd_arg(a))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "# Installed by `odhive service install`; remove with `odhive service uninstall`.\n\
         [Unit]\n\
         Description=OdHive: Odoo development servers\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec}\n\
         Environment={env}\n\
         WorkingDirectory=/\n\
         UMask=0077\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         # SIGTERM to OdHive only: it stops its Odoo instances itself.\n\
         KillMode=mixed\n\
         TimeoutStopSec={STOP_TIMEOUT_SECS}\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        env = systemd_env("PATH", &spec.path_var),
    )
}

/// Runs `systemctl --user` with `args`; returns its error output on failure.
async fn systemctl(args: &[&str]) -> anyhow::Result<Result<(), String>> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(exe) = find_executable(&path, "systemctl") else {
        bail!("`systemctl` not found: OdHive can only install its service with systemd");
    };
    let child = tokio::process::Command::new(&exe)
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(SYSTEMCTL_TIMEOUT, child)
        .await
        .with_context(|| format!("`systemctl --user {}` did not finish", args.join(" ")))?
        .with_context(|| format!("could not run {}", exe.display()))?;
    if out.status.success() {
        return Ok(Ok(()));
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    Ok(Err(format!(
        "`systemctl --user {}` failed ({}){}",
        args.join(" "),
        out.status,
        if err.is_empty() {
            String::new()
        } else {
            format!(": {err}")
        }
    )))
}

/// Like [`systemctl`], but a failure is an error.
async fn must(args: &[&str]) -> anyhow::Result<()> {
    systemctl(args).await?.map_err(anyhow::Error::msg)
}

/// Asks systemd to start the installed service now.
pub async fn start_installed() -> anyhow::Result<()> {
    must(&["start", SYSTEMD_UNIT]).await
}

/// Where to read the installed service's output.
pub fn log_hint() -> String {
    format!("journalctl --user -u {SYSTEMD_UNIT}")
}

/// `odhive service install`.
pub async fn install(port: u16) -> anyhow::Result<ExitCode> {
    let paths = AppPaths::discover()?;
    let spec = Spec::for_current(port)?;
    let file = unit_file(&paths);
    let reinstall = file.is_file();
    let running = service_lock::probe(&paths.data_dir)?.is_some();
    odhive_core::fsutil::write_private_atomic(&file, systemd_unit(&spec).as_bytes())
        .map_err(|e| anyhow::anyhow!("could not write {}: {}", e.path.display(), e.source))?;

    let registered = match must(&["daemon-reload"]).await {
        Ok(()) => must(&["enable", SYSTEMD_UNIT]).await,
        Err(e) => Err(e),
    };
    if let Err(e) = registered {
        // Not half-installed: the launcher would try to start it.
        let _ = std::fs::remove_file(&file);
        let _ = systemctl(&["daemon-reload"]).await;
        return Err(e.context("could not register the OdHive service"));
    }
    eprintln!(
        "{} the OdHive service with systemd ({}): it starts when you log in",
        if reinstall { "Updated" } else { "Installed" },
        file.display()
    );

    if running {
        eprintln!(
            "OdHive is already running; the new service definition applies from its next start (`odhive quit`, then `odhive`)"
        );
        return Ok(ExitCode::SUCCESS);
    }
    must(&["start", SYSTEMD_UNIT]).await?;
    let state = crate::service::wait_started(&paths)
        .await
        .with_context(|| format!("see {}", log_hint()))?;
    eprintln!(
        "OdHive is running at http://localhost:{} (pid {})",
        state.port, state.pid
    );
    Ok(ExitCode::SUCCESS)
}

/// `odhive service uninstall`: stops the service (and its instances) and
/// removes its unit. With `keep_running` (the desktop app's "Start on
/// Login" turned off) the service keeps running until it is quit; it just
/// won't start at the next login.
pub async fn uninstall(keep_running: bool) -> anyhow::Result<ExitCode> {
    let paths = AppPaths::discover()?;
    let file = unit_file(&paths);
    if !file.is_file() {
        eprintln!("The OdHive service is not installed");
        return Ok(ExitCode::SUCCESS);
    }
    // A running unit stays active after its file is gone.
    if keep_running {
        must(&["disable", SYSTEMD_UNIT]).await?;
    } else {
        must(&["disable", "--now", SYSTEMD_UNIT]).await?;
    }
    std::fs::remove_file(&file).with_context(|| format!("could not remove {}", file.display()))?;
    must(&["daemon-reload"]).await?;
    eprintln!("Removed the OdHive service ({})", file.display());
    if keep_running && service_lock::probe(&paths.data_dir)?.is_some() {
        eprintln!("OdHive keeps running until you quit it (`odhive quit`)");
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Spec {
        Spec {
            exe: "/home/me/.cargo/bin/odhive".into(),
            port: 7069,
            path_var: "/home/me/.local/bin:/usr/bin".into(),
        }
    }

    #[test]
    fn the_unit_runs_the_detached_service_on_the_port() {
        let unit = systemd_unit(&spec());
        assert!(
            unit.contains(
                "ExecStart=\"/home/me/.cargo/bin/odhive\" \"--port\" \"7069\" \"serve\" \"--foreground\" \"--detached\"\n"
            ),
            "{unit}"
        );
        assert!(unit.contains("Environment=\"PATH=/home/me/.local/bin:/usr/bin\"\n"));
        assert!(unit.contains("KillMode=mixed\n"));
        assert!(unit.contains("Restart=on-failure\n"));
        assert!(unit.contains("WantedBy=default.target\n"));
    }

    #[test]
    fn unit_values_are_escaped() {
        assert_eq!(systemd_arg(r#"/a b/%h$X"q\"#), r#""/a b/%%h$$X\"q\\""#);
        assert_eq!(systemd_env("PATH", r#"/a%n:/b"c"#), r#""PATH=/a%%n:/b\"c""#);
        let mut s = spec();
        s.exe = "/opt/my apps/odhive".into();
        assert!(systemd_unit(&s).contains("ExecStart=\"/opt/my apps/odhive\" "));
    }

    #[test]
    fn values_with_control_characters_or_bad_utf8_are_refused() {
        assert!(plain("x", OsStr::new("/a\nExecStart=/bin/evil")).is_err());
        assert!(plain("x", OsStr::new("/a\tb")).is_err());
        assert_eq!(plain("x", OsStr::new("/a b")).expect("ok"), "/a b");
        use std::os::unix::ffi::OsStrExt as _;
        assert!(plain("x", OsStr::from_bytes(b"/a\xff")).is_err());
    }

    #[test]
    fn the_service_path_keeps_only_absolute_entries() {
        assert_eq!(
            service_path(OsStr::new("/usr/bin::.:bin:/home/me/.local/bin")).expect("path"),
            "/usr/bin:/home/me/.local/bin"
        );
        assert_eq!(service_path(OsStr::new("")).expect("path"), "");
    }
}
