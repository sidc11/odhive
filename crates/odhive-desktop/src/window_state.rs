//! The window's size and place, kept between runs in `window.json` in the
//! app's config folder. All values are logical pixels. A saved place that
//! is on no screen any more (a monitor was unplugged) is dropped, and the
//! size is kept within the window's minimum and the largest screen.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Size of a new window.
pub const DEFAULT_SIZE: (f64, f64) = (1280.0, 800.0);

/// Smallest window (the UI's narrowest layout).
pub const MIN_SIZE: (f64, f64) = (360.0, 480.0);

/// Largest file read back (it holds a handful of numbers).
const MAX_FILE: u64 = 4096;

/// What is saved.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub width: f64,
    pub height: f64,
    /// Top-left corner of the window; not known on Wayland.
    #[serde(default)]
    pub position: Option<(f64, f64)>,
    #[serde(default)]
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            width: DEFAULT_SIZE.0,
            height: DEFAULT_SIZE.1,
            position: None,
            maximized: false,
        }
    }
}

/// A screen's area: left, top, width, height.
pub type Screen = (f64, f64, f64, f64);

/// Reads the saved state; a missing, large or broken file gives the default.
pub fn load(file: &Path) -> WindowState {
    let read = std::fs::metadata(file)
        .ok()
        .filter(|m| m.is_file() && m.len() <= MAX_FILE)
        .and_then(|_| std::fs::read(file).ok());
    read.and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Saves `state` (best effort: a window that can't be saved isn't an error).
pub fn save(file: &Path, state: &WindowState) {
    let Ok(json) = serde_json::to_vec_pretty(state) else {
        return;
    };
    if let Err(e) = odhive_core::fsutil::write_private_atomic(file, &json) {
        eprintln!(
            "odhive-desktop: could not save the window size to {}: {}",
            e.path.display(),
            e.source
        );
    }
}

/// `state` made to fit on `screens`.
pub fn fit(state: WindowState, screens: &[Screen]) -> WindowState {
    let finite = |v: f64, default: f64| if v.is_finite() { v } else { default };
    let (max_w, max_h) = screens
        .iter()
        .fold(None, |max: Option<(f64, f64)>, s| {
            Some(max.map_or((s.2, s.3), |m| (m.0.max(s.2), m.1.max(s.3))))
        })
        .unwrap_or((f64::INFINITY, f64::INFINITY));
    let width = finite(state.width, DEFAULT_SIZE.0)
        .min(max_w)
        .max(MIN_SIZE.0);
    let height = finite(state.height, DEFAULT_SIZE.1)
        .min(max_h)
        .max(MIN_SIZE.1);
    // Kept when the window's title bar is on a screen, so it can be moved.
    let position = state.position.filter(|&(x, y)| {
        let (grab_x, grab_y) = (x + width.min(100.0) / 2.0, y + 10.0);
        screens
            .iter()
            .any(|s| grab_x >= s.0 && grab_x < s.0 + s.2 && grab_y >= s.1 && grab_y < s.1 + s.3)
    });
    WindowState {
        width,
        height,
        position,
        maximized: state.maximized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Screen = (0.0, 0.0, 1920.0, 1080.0);
    const RIGHT: Screen = (1920.0, 0.0, 1280.0, 1024.0);

    fn state(width: f64, height: f64, position: Option<(f64, f64)>) -> WindowState {
        WindowState {
            width,
            height,
            position,
            maximized: false,
        }
    }

    #[test]
    fn saved_state_round_trips_and_bad_files_give_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/window.json");
        assert_eq!(load(&file), WindowState::default());
        let saved = WindowState {
            maximized: true,
            ..state(1000.0, 700.0, Some((10.0, 20.0)))
        };
        save(&file, &saved);
        assert_eq!(load(&file), saved);
        std::fs::write(&file, "{not json").unwrap();
        assert_eq!(load(&file), WindowState::default());
        std::fs::write(&file, vec![b' '; 5000]).unwrap();
        assert_eq!(load(&file), WindowState::default());
        std::fs::write(&file, r#"{"width": 900, "height": 600}"#).unwrap();
        assert_eq!(load(&file), state(900.0, 600.0, None));
    }

    #[test]
    fn a_place_on_a_screen_is_kept() {
        let s = state(1000.0, 700.0, Some((100.0, 50.0)));
        assert_eq!(fit(s, &[SCREEN]), s);
        let right = state(800.0, 600.0, Some((2000.0, 100.0)));
        assert_eq!(fit(right, &[SCREEN, RIGHT]), right);
    }

    #[test]
    fn a_place_off_every_screen_is_dropped() {
        // The right-hand monitor was unplugged.
        let s = state(800.0, 600.0, Some((2000.0, 100.0)));
        assert_eq!(fit(s, &[SCREEN]).position, None);
        assert_eq!(
            fit(state(800.0, 600.0, Some((-900.0, 0.0))), &[SCREEN]).position,
            None
        );
        assert_eq!(
            fit(state(800.0, 600.0, Some((100.0, 1075.0))), &[SCREEN]).position,
            None
        );
        assert_eq!(
            fit(state(800.0, 600.0, Some((f64::NAN, 0.0))), &[SCREEN]).position,
            None
        );
        // Partly off the left edge, title bar still reachable.
        let left = state(800.0, 600.0, Some((-20.0, 0.0)));
        assert_eq!(fit(left, &[SCREEN]).position, Some((-20.0, 0.0)));
    }

    #[test]
    fn the_size_stays_between_the_minimum_and_the_largest_screen() {
        assert_eq!(
            fit(state(100.0, 100.0, None), &[SCREEN]),
            state(360.0, 480.0, None)
        );
        assert_eq!(
            fit(state(5000.0, 3000.0, None), &[SCREEN, RIGHT]),
            state(1920.0, 1080.0, None)
        );
        let broken = fit(state(f64::NAN, f64::INFINITY, None), &[SCREEN]);
        assert_eq!((broken.width, broken.height), (1280.0, 800.0));
        // No screen known: only the minimum applies.
        assert_eq!(
            fit(state(3000.0, 100.0, None), &[]),
            state(3000.0, 480.0, None)
        );
    }
}
