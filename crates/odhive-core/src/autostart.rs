//! Where `odhive service install` puts the systemd user unit that starts
//! the OdHive service at login. Shared by the CLI (which writes it) and the
//! desktop app (which shows whether start on login is on).

use std::path::{Path, PathBuf};

use crate::config::AppPaths;

/// Name of the systemd user unit.
pub const SYSTEMD_UNIT: &str = "odhive.service";

/// Where the unit file goes: `$XDG_CONFIG_HOME/systemd/user/odhive.service`
/// (`config_dir` is `$XDG_CONFIG_HOME/odhive`).
#[must_use]
pub fn unit_file(paths: &AppPaths) -> PathBuf {
    paths
        .config_dir
        .parent()
        .map_or_else(|| paths.home_dir.join(".config"), Path::to_path_buf)
        .join("systemd/user")
        .join(SYSTEMD_UNIT)
}

/// Whether the service is installed, so it starts at login.
#[must_use]
pub fn installed(paths: &AppPaths) -> bool {
    unit_file(paths).is_file()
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
    fn the_unit_goes_where_systemd_looks() {
        assert_eq!(
            unit_file(&paths(Path::new("/home/me"))),
            Path::new("/home/me/.config/systemd/user/odhive.service")
        );
    }

    #[test]
    fn installed_means_the_file_is_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = paths(dir.path());
        assert!(!installed(&paths));
        let file = unit_file(&paths);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        std::fs::create_dir(&file).expect("mkdir");
        assert!(!installed(&paths), "a folder is not a unit");
        std::fs::remove_dir(&file).expect("rmdir");
        std::fs::write(&file, "").expect("write");
        assert!(installed(&paths));
    }
}
