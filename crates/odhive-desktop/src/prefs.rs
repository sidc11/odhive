//! The app's own settings, kept in `desktop.json` in the app's config
//! folder (beside `window.json`).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Largest file read back (it holds a few flags).
const MAX_FILE: u64 = 4096;

/// What is saved.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefs {
    /// Closing the window hides it; the app stays in the tray. Off by
    /// default: some desktops (GNOME without an extension) show no tray, so
    /// a hidden window could not be brought back.
    #[serde(default)]
    pub close_to_tray: bool,
}

/// Reads the saved settings; a missing, large or broken file gives the
/// defaults.
pub fn load(file: &Path) -> Prefs {
    let read = std::fs::metadata(file)
        .ok()
        .filter(|m| m.is_file() && m.len() <= MAX_FILE)
        .and_then(|_| std::fs::read(file).ok());
    read.and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Saves `prefs` (best effort).
pub fn save(file: &Path, prefs: &Prefs) {
    let Ok(json) = serde_json::to_vec_pretty(prefs) else {
        return;
    };
    if let Err(e) = odhive_core::fsutil::write_private_atomic(file, &json) {
        eprintln!(
            "odhive-desktop: could not save the settings to {}: {}",
            e.path.display(),
            e.source
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_bad_files_give_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("desktop.json");
        assert_eq!(load(&file), Prefs::default());
        assert!(!Prefs::default().close_to_tray);

        let on = Prefs {
            close_to_tray: true,
        };
        save(&file, &on);
        assert_eq!(load(&file), on);

        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(load(&file), Prefs::default());
        std::fs::write(&file, " ".repeat(MAX_FILE as usize + 1)).unwrap();
        assert_eq!(load(&file), Prefs::default());
        // Unknown keys from a newer version are ignored.
        std::fs::write(&file, r#"{"close_to_tray":true,"later":1}"#).unwrap();
        assert_eq!(load(&file), on);
    }
}
