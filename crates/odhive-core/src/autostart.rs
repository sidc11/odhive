//! Where `odhive service install` puts the definition that starts the
//! OdHive service at login: a systemd user unit on Linux, a launchd agent
//! on macOS. Shared by the CLI (which writes it) and the desktop app
//! (which shows whether start on login is on).

use std::path::{Path, PathBuf};

use crate::config::AppPaths;

/// Name of the systemd user unit.
pub const SYSTEMD_UNIT: &str = "odhive.service";

/// Label of the launchd agent.
pub const LAUNCHD_LABEL: &str = "io.github.sidc11.odhive";

/// The service manager of this platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Systemd,
    Launchd,
}

impl Manager {
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Launchd
        } else {
            Self::Systemd
        }
    }

    /// Where the unit / agent file goes.
    #[must_use]
    pub fn file(self, paths: &AppPaths) -> PathBuf {
        match self {
            // `config_dir` is `$XDG_CONFIG_HOME/odhive`.
            Self::Systemd => paths
                .config_dir
                .parent()
                .map_or_else(|| paths.home_dir.join(".config"), Path::to_path_buf)
                .join("systemd/user")
                .join(SYSTEMD_UNIT),
            Self::Launchd => paths
                .home_dir
                .join("Library/LaunchAgents")
                .join(format!("{LAUNCHD_LABEL}.plist")),
        }
    }
}

/// Whether the service is installed for this platform's service manager,
/// so it starts at login.
#[must_use]
pub fn installed(paths: &AppPaths) -> bool {
    Manager::current().file(paths).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(home: &Path) -> AppPaths {
        AppPaths {
            config_dir: home.join(".config/odhive"),
            data_dir: home.join(".local/share/odhive"),
            home_dir: home.to_path_buf(),
        }
    }

    #[test]
    fn files_go_where_the_service_managers_look() {
        let paths = paths(Path::new("/home/me"));
        assert_eq!(
            Manager::Systemd.file(&paths),
            Path::new("/home/me/.config/systemd/user/odhive.service")
        );
        assert_eq!(
            Manager::Launchd.file(&paths),
            Path::new("/home/me/Library/LaunchAgents/io.github.sidc11.odhive.plist")
        );
    }

    #[test]
    fn installed_means_the_file_is_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = paths(dir.path());
        assert!(!installed(&paths));
        let file = Manager::current().file(&paths);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        std::fs::create_dir(&file).expect("mkdir");
        assert!(!installed(&paths), "a folder is not a unit");
        std::fs::remove_dir(&file).expect("rmdir");
        std::fs::write(&file, "").expect("write");
        assert!(installed(&paths));
    }
}
