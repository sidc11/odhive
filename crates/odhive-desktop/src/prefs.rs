//! The app's own settings, kept in `desktop.json` in the app's config
//! folder (beside `window.json`).

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::tray::Owner;

/// Largest file read back (a few flags and the muted instances).
const MAX_FILE: u64 = 64 * 1024;

/// Most instances kept muted.
pub const MAX_MUTED: usize = 500;

/// What is saved.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefs {
    /// Closing the window hides it; the app stays in the tray. Off by
    /// default: some desktops (GNOME without an extension) show no tray, so
    /// a hidden window could not be brought back.
    #[serde(default)]
    pub close_to_tray: bool,
    /// Instances (`project/id`) whose notifications are not shown.
    #[serde(default)]
    pub muted: BTreeSet<String>,
    /// When updates were last looked for (seconds since 1970).
    #[serde(default)]
    pub updates_checked: Option<u64>,
}

impl Prefs {
    pub fn is_muted(&self, owner: &Owner) -> bool {
        self.muted.contains(&owner.key())
    }

    /// Mutes or unmutes `owner`; past [`MAX_MUTED`] nothing more is muted.
    pub fn set_muted(&mut self, owner: &Owner, muted: bool) {
        if !muted {
            self.muted.remove(&owner.key());
        } else if self.muted.len() < MAX_MUTED {
            self.muted.insert(owner.key());
        }
    }
}

/// Reads the saved settings; a missing, large or broken file gives the
/// defaults.
pub fn load(file: &Path) -> Prefs {
    let read = std::fs::metadata(file)
        .ok()
        .filter(|m| m.is_file() && m.len() <= MAX_FILE)
        .and_then(|_| std::fs::read(file).ok());
    let mut prefs: Prefs = read
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    // Only names an instance can have, and not too many.
    prefs.muted = std::mem::take(&mut prefs.muted)
        .into_iter()
        .filter(|key| Owner::parse(key).is_some())
        .take(MAX_MUTED)
        .collect();
    prefs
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
            ..Prefs::default()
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

    #[test]
    fn muted_instances_are_kept_and_checked_when_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("desktop.json");
        let shop = Owner::parse("shop/main").unwrap();
        let mut prefs = Prefs::default();
        prefs.set_muted(&shop, true);
        assert!(prefs.is_muted(&shop));
        save(&file, &prefs);
        assert!(load(&file).is_muted(&shop));
        prefs.set_muted(&shop, false);
        assert!(!prefs.is_muted(&shop));

        std::fs::write(
            &file,
            r#"{"muted":["shop/main","../x/main","shop","a/b/c"]}"#,
        )
        .unwrap();
        assert_eq!(load(&file).muted, BTreeSet::from(["shop/main".to_owned()]));

        let mut full = Prefs::default();
        for i in 0..MAX_MUTED + 5 {
            full.set_muted(&Owner::parse(&format!("p{i}/main")).unwrap(), true);
        }
        assert_eq!(full.muted.len(), MAX_MUTED);
    }
}
