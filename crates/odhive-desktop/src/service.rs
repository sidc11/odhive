//! Finding the OdHive background service, starting it when it isn't
//! running, and getting a one-time sign-in link for the window.
//!
//! The service is the same one the CLI and the browser tab use: the desktop
//! app never runs Odoo itself. It starts the service with the `odhive`
//! binary installed next to it (`odhive serve`, never through a shell), so
//! closing the window leaves the service and its instances running.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use odhive_core::config::AppPaths;
use odhive_core::service_lock::{self, ServiceState};
use odhive_core::token::{self, Token};
use serde::Deserialize;

use crate::http;

/// How long a new service gets to answer (as `odhive` itself waits).
const START_WAIT: Duration = Duration::from_secs(30);

const POLL: Duration = Duration::from_millis(100);

/// Set to the absolute path of an `odhive` binary to use that one instead
/// of the one next to the app (for development builds).
pub const BIN_ENV: &str = "ODHIVE_BIN";

/// A running service and the token to use it.
pub struct Up {
    pub state: ServiceState,
    token: Token,
}

/// Makes sure the service runs (starting it if needed) and answers.
pub fn ensure(paths: &AppPaths) -> anyhow::Result<Up> {
    if service_lock::probe(&paths.data_dir)?.is_none() {
        start(&odhive_binary()?)?;
    }
    wait_ready(paths)
}

/// `odhive serve`: starts the service in the background (through the
/// service manager when start on login is set up) and returns once it
/// answers, or when another one already runs.
fn start(odhive: &Path) -> anyhow::Result<()> {
    let output = Command::new(odhive)
        .arg("serve")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .with_context(|| format!("could not run {}", odhive.display()))?;
    // A service started meanwhile (by a second launch or the CLI) is fine:
    // `wait_ready` finds it.
    if !output.status.success() && service_lock::probe(&AppPaths::discover()?.data_dir)?.is_none() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("could not start the OdHive service: {}", stderr.trim());
    }
    Ok(())
}

/// The `odhive` binary: `$ODHIVE_BIN` when set, else the one next to this
/// app (where the installers put it).
fn odhive_binary() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe().context("could not find the OdHive app")?;
    pick_binary(std::env::var_os(BIN_ENV).map(PathBuf::from), &exe)
}

fn pick_binary(configured: Option<PathBuf>, exe: &Path) -> anyhow::Result<PathBuf> {
    if let Some(path) = configured.filter(|p| !p.as_os_str().is_empty()) {
        if !path.is_absolute() {
            bail!("{BIN_ENV} must be an absolute path, not {}", path.display());
        }
        if !path.is_file() {
            bail!("{BIN_ENV} names no file: {}", path.display());
        }
        return Ok(path);
    }
    let sibling = exe.with_file_name("odhive");
    if sibling.is_file() {
        Ok(sibling)
    } else {
        bail!(
            "the odhive program is missing next to the app ({}); reinstall OdHive",
            sibling.display()
        )
    }
}

/// Waits until the service publishes its state and answers its health check.
fn wait_ready(paths: &AppPaths) -> anyhow::Result<Up> {
    let deadline = Instant::now() + START_WAIT;
    loop {
        if let Some(Some(state)) = service_lock::probe(&paths.data_dir)?
            // The service creates the token before it publishes its state.
            && let Ok(Some(token)) = token::load(&paths.token_file())
            && http::request(state.port, &token, "GET", "/api/v1/health")
                .is_ok_and(|reply| reply.is_success())
        {
            return Ok(Up { state, token });
        }
        if Instant::now() >= deadline {
            bail!(
                "the OdHive service did not answer within {} s",
                START_WAIT.as_secs()
            );
        }
        std::thread::sleep(POLL);
    }
}

#[derive(Deserialize)]
struct LoginCode {
    path: String,
}

impl Up {
    /// A fresh one-time sign-in link (valid 60 s, once) for the window.
    pub fn login_url(&self) -> anyhow::Result<String> {
        let code: LoginCode =
            http::request(self.state.port, &self.token, "POST", "/api/v1/auth/codes")?.json()?;
        login_url(self.state.port, &code.path)
    }
}

/// `http://localhost:<port><path>` for a `/login?t=<hex>` path only.
fn login_url(port: u16, path: &str) -> anyhow::Result<String> {
    let code = path
        .strip_prefix("/login?t=")
        .filter(|code| !code.is_empty() && code.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("unexpected sign-in link from the OdHive service")?;
    Ok(format!("http://localhost:{port}/login?t={code}"))
}

/// Whether `url` is a page of the service on `port`: the only pages the
/// window may show.
pub fn is_own_page(url: &tauri::Url, port: u16) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        && url.port() == Some(port)
        && url.username().is_empty()
        && url.password().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_links_only_take_a_hex_code() {
        assert_eq!(
            login_url(7069, "/login?t=00ff").unwrap(),
            "http://localhost:7069/login?t=00ff"
        );
        for path in [
            "/login?t=",
            "/login?t=zz",
            "//evil.example/login?t=00",
            "/login?t=00&next=http://evil.example",
            "http://evil.example/login?t=00",
        ] {
            assert!(login_url(7069, path).is_err(), "{path}");
        }
    }

    #[test]
    fn only_pages_of_the_service_are_own_pages() {
        let own = |s: &str| is_own_page(&tauri::Url::parse(s).unwrap(), 7069);
        assert!(own("http://localhost:7069/"));
        assert!(own("http://127.0.0.1:7069/logs/a/b"));
        assert!(own("http://[::1]:7069/help"));
        assert!(!own("http://localhost:8069/web"));
        assert!(!own("https://localhost:7069/"));
        assert!(!own("http://localhost/"));
        assert!(!own("http://evil.example:7069/"));
        assert!(!own("http://user@localhost:7069/"));
        assert!(!own("file:///etc/passwd"));
        assert!(!own("tauri://localhost/"));
    }

    #[test]
    fn the_odhive_binary_is_the_configured_one_or_the_one_next_to_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("odhive-desktop");
        assert!(pick_binary(None, &exe).is_err());
        std::fs::write(dir.path().join("odhive"), "").unwrap();
        assert_eq!(pick_binary(None, &exe).unwrap(), dir.path().join("odhive"));
        assert_eq!(
            pick_binary(Some(PathBuf::new()), &exe).unwrap(),
            dir.path().join("odhive")
        );
        assert!(pick_binary(Some("odhive".into()), &exe).is_err());
        assert!(pick_binary(Some(dir.path().join("missing")), &exe).is_err());
        let other = dir.path().join("other");
        std::fs::write(&other, "").unwrap();
        assert_eq!(pick_binary(Some(other.clone()), &exe).unwrap(), other);
    }
}
