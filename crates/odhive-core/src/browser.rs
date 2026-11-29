//! Finding the program that opens a link or a page in the user's browser.
//! Used by the CLI (sign-in page) and the desktop app (outside links).
//! The program is run directly with the link as its one argument, never
//! through a shell.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::python::find_executable;

/// The program that opens a link in the browser: the first entry of
/// `$BROWSER` (a program, run without a shell), else `open` on macOS and
/// `xdg-open` on Linux when there is a display.
#[must_use]
pub fn opener() -> Option<PathBuf> {
    let display = ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|d| !d.is_empty()));
    pick(
        std::env::var("BROWSER").ok().as_deref(),
        &std::env::var_os("PATH").unwrap_or_default(),
        cfg!(target_os = "macos"),
        display,
    )
}

fn pick(browser: Option<&str>, path: &OsStr, macos: bool, display: bool) -> Option<PathBuf> {
    let find = |name: &str| {
        let p = Path::new(name);
        if p.is_absolute() {
            p.is_file().then(|| p.to_path_buf())
        } else if name.contains('/') {
            None
        } else {
            find_executable(path, name)
        }
    };
    if let Some(browser) = browser.filter(|b| !b.is_empty()) {
        let first = browser.split(':').next().unwrap_or_default().trim();
        return find(first);
    }
    if macos {
        return find("open");
    }
    if display { find("xdg-open") } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn program(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn browser_variable_wins_and_is_never_a_shell_line() {
        let dir = tempfile::tempdir().unwrap();
        let firefox = program(dir.path(), "firefox");
        let xdg = program(dir.path(), "xdg-open");
        let path = dir.path().as_os_str();
        assert_eq!(
            pick(Some("firefox:chromium"), path, false, true),
            Some(firefox.clone())
        );
        let absolute = firefox.to_str().unwrap();
        assert_eq!(pick(Some(absolute), path, false, true), Some(firefox));
        assert_eq!(pick(Some("./firefox"), path, false, true), None);
        assert_eq!(pick(Some("missing"), path, false, true), None);
        assert_eq!(pick(Some(""), path, false, true), Some(xdg));
    }

    #[test]
    fn linux_needs_a_display_and_macos_uses_open() {
        let dir = tempfile::tempdir().unwrap();
        let xdg = program(dir.path(), "xdg-open");
        let open = program(dir.path(), "open");
        let path = dir.path().as_os_str();
        assert_eq!(pick(None, path, false, true), Some(xdg));
        assert_eq!(pick(None, path, false, false), None);
        assert_eq!(pick(None, path, true, false), Some(open));
    }
}
