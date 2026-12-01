//! In-app updates from GitHub Releases (`tauri-plugin-updater`, driven from
//! Rust only: the pages get no updater permission).
//!
//! The app reads the release's `latest.json` at start (at most once a day)
//! and from Help → Check for Updates. It never updates silently: it shows
//! the new version and its notes and asks first. Only an AppImage or a
//! macOS `.app` replaces itself; the package (signed with the release key,
//! public key in `tauri.conf.json`) is checked by the plugin before it is
//! installed, and its signed version must be the announced one. An install
//! made by a package manager (`.deb`, `.rpm`, AUR, Homebrew) only gets a
//! notice with the command to run: its files belong to the package manager.
//! Running instances are stopped first, or the update waits.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::IgnoredAny;
use tauri::{AppHandle, Manager as _, Runtime, Url};
use tauri_plugin_updater::UpdaterExt as _;

use crate::service::Up;
use crate::tray::{self, Owner, Snapshot};

/// Least time between two checks made at start.
pub const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where the releases are.
const RELEASES: &str = "https://github.com/sidc11/odhive/releases";

/// Most characters of release notes shown.
const MAX_NOTES: usize = 1500;

/// Most running instances named in a question.
const MAX_NAMED: usize = 8;

/// How long reading the release or the project list may take.
const CHECK_WAIT: Duration = Duration::from_secs(30);

/// How long a stop may take.
const STOP_WAIT: Duration = Duration::from_secs(40);

/// How OdHive was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// A Linux AppImage at this path: replaced in place.
    AppImage(PathBuf),
    /// A macOS app bundle: replaced in place.
    MacApp,
    /// Owned by a package manager (or unknown): notice only.
    Package(Manager),
}

/// Who owns the files of an install that isn't replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Deb,
    Rpm,
    /// Arch Linux (AUR).
    Pacman,
    Homebrew,
    /// Built from source, or not known: the release page only.
    Other,
}

impl Install {
    /// Whether the app may replace its own files.
    pub fn replaces_itself(&self) -> bool {
        matches!(self, Self::AppImage(_) | Self::MacApp)
    }
}

/// Package names an OdHive package may have: the `.deb`/`.rpm`, the
/// Homebrew cask (`odhive-desktop`) and the AUR package (`odhive-bin`), all
/// made by the release (`ci/release/packages.mjs`).
const PACKAGES: [&str; 3] = ["odhive", "odhive-desktop", "odhive-bin"];

/// The AUR package (`ci/release/packages.mjs`).
const AUR_PACKAGE: &str = "odhive-bin";
/// The Homebrew cask with the desktop app (`ci/release/packages.mjs`); the
/// formula `odhive` holds the CLI only.
const HOMEBREW_CASK: &str = "odhive-desktop";

/// Finds how the app at `exe` was installed. `appimage` is `$APPIMAGE`;
/// package databases are looked up under `root` (`/` outside tests).
pub fn detect(macos: bool, exe: &Path, appimage: Option<&Path>, root: &Path) -> Install {
    let under = |path: &str| root.join(path);
    if macos {
        let text = exe.to_string_lossy();
        let brew = text.contains("/Cellar/")
            || text.contains("/Caskroom/")
            || ["opt/homebrew/Caskroom", "usr/local/Caskroom"]
                .iter()
                .any(|dir| PACKAGES.iter().any(|p| under(dir).join(p).exists()));
        if brew {
            return Install::Package(Manager::Homebrew);
        }
        // `…/OdHive.app/Contents/MacOS/odhive-desktop`
        let bundle = exe
            .parent()
            .filter(|d| d.ends_with("Contents/MacOS"))
            .and_then(|d| d.parent()?.parent())
            .and_then(|app| app.extension())
            .is_some_and(|ext| ext == "app");
        return if bundle {
            Install::MacApp
        } else {
            Install::Package(Manager::Other)
        };
    }
    if let Some(image) = appimage.filter(|p| {
        p.is_absolute()
            && p.is_file()
            && p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("appimage"))
    }) {
        return Install::AppImage(image.to_path_buf());
    }
    let deb = PACKAGES.iter().any(|p| {
        under("var/lib/dpkg/info")
            .join(format!("{p}.list"))
            .exists()
    });
    if deb {
        return Install::Package(Manager::Deb);
    }
    let pacman = std::fs::read_dir(under("var/lib/pacman/local"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // `<name>-<version>-<release>`
            PACKAGES.iter().any(|p| {
                name.strip_prefix(p)
                    .and_then(|rest| rest.strip_prefix('-'))
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            })
        });
    if pacman {
        return Install::Package(Manager::Pacman);
    }
    let rpm = exe.starts_with("/usr")
        && ["var/lib/rpm", "usr/lib/sysimage/rpm"]
            .iter()
            .any(|dir| under(dir).is_dir());
    Install::Package(if rpm { Manager::Rpm } else { Manager::Other })
}

/// How the user updates a package-managed install to `version`.
pub fn update_command(manager: Manager, version: &str) -> Option<String> {
    let deb_arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    let rpm_arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    Some(match manager {
        Manager::Deb => format!("sudo apt install ./odhive_{version}_{deb_arch}.deb"),
        Manager::Rpm => format!("sudo dnf install ./odhive-{version}-1.{rpm_arch}.rpm"),
        Manager::Pacman => format!("yay -Syu {AUR_PACKAGE}  (or your AUR helper)"),
        Manager::Homebrew => format!("brew upgrade --cask {HOMEBREW_CASK}"),
        Manager::Other => return None,
    })
}

/// Whether a check at start is due: none yet, or the last one a day ago
/// (or in the future: the clock was changed).
pub fn due(last: Option<u64>, now: u64) -> bool {
    last.is_none_or(|last| last > now || now - last >= DAY.as_secs())
}

/// The release page of `version` (a plain version: digits, dots, letters,
/// `-` and `+` only), else the list of releases.
pub fn release_page(version: &str) -> Url {
    let plain = !version.is_empty()
        && version.len() <= 64
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
    let page = if plain {
        format!("{RELEASES}/tag/v{version}")
    } else {
        RELEASES.to_string()
    };
    page.parse().expect("the release page is a valid link")
}

/// Release notes as plain text: no control characters (lines kept), at
/// most [`MAX_NOTES`] characters.
pub fn notes_text(notes: Option<&str>) -> String {
    let clean: String = notes
        .unwrap_or_default()
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    let clean = clean.trim();
    if clean.chars().count() <= MAX_NOTES {
        return clean.to_string();
    }
    let mut cut: String = clean.chars().take(MAX_NOTES).collect();
    cut.push('…');
    cut
}

/// The question (or notice) shown for an update.
pub fn offer_text(current: &str, version: &str, notes: &str, install: &Install) -> String {
    let mut text = format!("OdHive {version} is available (you have {current}).");
    if !notes.is_empty() {
        text.push_str("\n\nWhat's new:\n");
        text.push_str(notes);
    }
    match install {
        Install::AppImage(_) | Install::MacApp => {
            text.push_str("\n\nInstall it now? OdHive restarts when it is done.");
        }
        Install::Package(manager) => match update_command(*manager, version) {
            Some(command) => {
                text.push_str(
                    "\n\nOdHive was installed with your package manager; update it there:\n",
                );
                text.push_str(&command);
            }
            None => text.push_str("\n\nDownload it from the release page."),
        },
    }
    text
}

/// The question asked when instances run.
pub fn running_text(running: &[Owner]) -> String {
    let mut names: Vec<String> = running
        .iter()
        .take(MAX_NAMED)
        .map(|o| format!("{}/{}", o.project, o.id))
        .collect();
    if running.len() > MAX_NAMED {
        names.push(format!("and {} more", running.len() - MAX_NAMED));
    }
    let count = tray::count_text(running.len());
    format!(
        "{count}: {}.\n\nStop them and update now, or update later?",
        names.join(", ")
    )
}

/// Seconds since 1970.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Updater state, kept by the app.
#[derive(Default)]
pub struct Updates {
    busy: AtomicBool,
    up: OnceLock<Up>,
}

/// The service answers: running instances can be asked about.
pub fn connected<R: Runtime>(app: &AppHandle<R>, up: &Up) {
    if let Some(updates) = app.try_state::<Updates>() {
        let _ = updates.up.set(up.clone());
    }
}

/// Checks at start when a day went by since the last check; quiet unless
/// there is an update.
pub fn check_at_start<R: Runtime>(app: &AppHandle<R>) {
    let last = app.try_state::<crate::Settings>().and_then(|s| {
        s.prefs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .updates_checked
    });
    if due(last, now()) {
        spawn(app, false);
    }
}

/// Help → Check for Updates: always says what it found.
pub fn check_now<R: Runtime>(app: &AppHandle<R>) {
    spawn(app, true);
}

fn spawn<R: Runtime>(app: &AppHandle<R>, manual: bool) {
    let Some(updates) = app.try_state::<Updates>() else {
        return;
    };
    // One check at a time; a second click while asking does nothing.
    if updates.busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = run(&app, manual) {
            eprintln!("odhive-desktop: update: {e:#}");
            if manual {
                tell(&app, &format!("Could not check for updates: {e:#}"));
            }
        }
        if let Some(updates) = app.try_state::<Updates>() {
            updates.busy.store(false, Ordering::SeqCst);
        }
    });
}

fn run<R: Runtime>(app: &AppHandle<R>, manual: bool) -> anyhow::Result<()> {
    let updater = app.updater_builder().timeout(CHECK_WAIT).build()?;
    let found = tauri::async_runtime::block_on(updater.check());
    remember_check(app);
    let Some(update) = found? else {
        if manual {
            let current = app.package_info().version.to_string();
            tell(app, &format!("OdHive {current} is the latest version."));
        }
        return Ok(());
    };
    let exe = std::env::current_exe()?;
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let install = detect(
        cfg!(target_os = "macos"),
        &exe,
        appimage.as_deref(),
        Path::new("/"),
    );
    let notes = notes_text(update.body.as_deref());
    let text = offer_text(&update.current_version, &update.version, &notes, &install);
    let page = release_page(&update.version);
    if !install.replaces_itself() {
        if ask(app, &text, "Open Release Page", "Close") {
            crate::links::open_in_browser(&page, None);
        }
        return Ok(());
    }
    if !ask(app, &text, "Install and Restart", "Later") {
        return Ok(());
    }
    let running = running(app);
    if !running.is_empty() {
        if !ask(
            app,
            &running_text(&running),
            "Stop and Update",
            "Update Later",
        ) {
            return Ok(());
        }
        stop(app, running)?;
    }
    set_title(app, &format!("OdHive — downloading {}…", update.version));
    // Checked against the public key (and the signed version) before
    // anything is replaced.
    let installed = tauri::async_runtime::block_on(update.download_and_install(|_, _| {}, || {}));
    set_title(app, "OdHive");
    installed?;
    app.restart();
}

/// Notes the check's time (at most one check at start a day).
fn remember_check<R: Runtime>(app: &AppHandle<R>) {
    if let Some(settings) = app.try_state::<crate::Settings>() {
        let mut prefs = settings.prefs.lock().unwrap_or_else(|e| e.into_inner());
        prefs.updates_checked = Some(now());
        crate::prefs::save(&settings.file, &prefs);
    }
}

/// The running instances (none when the service doesn't answer).
fn running<R: Runtime>(app: &AppHandle<R>) -> Vec<Owner> {
    let Some(up) = app.try_state::<Updates>().and_then(|u| u.up.get().cloned()) else {
        return Vec::new();
    };
    up.call("GET", "/api/v1/projects", CHECK_WAIT)
        .ok()
        .filter(|reply| reply.is_success())
        .and_then(|reply| tray::parse_projects(&reply.body).ok())
        .map(|projects| Snapshot::Projects(projects).running())
        .unwrap_or_default()
}

/// Stops `running` (all at once); fails when one doesn't stop.
fn stop<R: Runtime>(app: &AppHandle<R>, running: Vec<Owner>) -> anyhow::Result<()> {
    let Some(up) = app.try_state::<Updates>().and_then(|u| u.up.get().cloned()) else {
        return Ok(());
    };
    set_title(app, "OdHive — stopping instances…");
    let stops: Vec<_> = running
        .into_iter()
        .map(|owner| {
            let up = up.clone();
            std::thread::spawn(move || {
                up.call("POST", &owner.path("stop"), STOP_WAIT)
                    .and_then(|reply| reply.json::<IgnoredAny>())
                    .map_err(|e| {
                        anyhow::anyhow!("could not stop {}/{}: {e:#}", owner.project, owner.id)
                    })
                    .map(drop)
            })
        })
        .collect();
    let results: Vec<_> = stops.into_iter().map(|s| s.join()).collect();
    set_title(app, "OdHive");
    tray::refresh(app);
    for result in results {
        result.map_err(|_| anyhow::anyhow!("stopping an instance failed"))??;
    }
    Ok(())
}

fn set_title<R: Runtime>(app: &AppHandle<R>, title: &str) {
    if let Some(window) = app.get_webview_window(crate::MAIN) {
        let _ = window.set_title(title);
    }
}

fn dialog<R: Runtime>(app: &AppHandle<R>, text: &str) -> rfd::MessageDialog {
    // Plain lines only (a NUL would also stop the GTK dialog).
    let text: String = text
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    let mut dialog = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("OdHive Update")
        .set_description(text);
    if let Some(window) = app.get_webview_window(crate::MAIN) {
        dialog = dialog.set_parent(&window);
    }
    dialog
}

/// Asks with the buttons `yes` and `no`; true when `yes` was chosen.
fn ask<R: Runtime>(app: &AppHandle<R>, text: &str, yes: &str, no: &str) -> bool {
    crate::show_window(app);
    let answer = dialog(app, text)
        .set_buttons(rfd::MessageButtons::OkCancelCustom(yes.into(), no.into()))
        .show();
    // GTK answers Ok for the first button, macOS its label.
    match answer {
        rfd::MessageDialogResult::Ok | rfd::MessageDialogResult::Yes => true,
        rfd::MessageDialogResult::Custom(label) => label == yes,
        _ => false,
    }
}

fn tell<R: Runtime>(app: &AppHandle<R>, text: &str) {
    crate::show_window(app);
    dialog(app, text)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use base64::Engine as _;
    use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

    use super::*;

    fn owner(project: &str, id: &str) -> Owner {
        Owner {
            project: project.into(),
            id: id.into(),
        }
    }

    // --- Signed packages ---------------------------------------------------

    fn b64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    struct Key {
        public: String,
        secret: minisign::SecretKey,
    }

    fn key() -> Key {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        Key {
            public: b64(&pair.pk.to_box().unwrap().to_string()),
            secret: pair.sk,
        }
    }

    /// The release tool's signature of `data`; `version` goes into the
    /// signed (trusted) comment.
    fn sign(key: &Key, data: &[u8], version: Option<&str>) -> String {
        let trusted = match version {
            Some(v) => format!("timestamp:1\tfile:odhive.AppImage\tversion:{v}"),
            None => "timestamp:1\tfile:odhive.AppImage".into(),
        };
        let signature =
            minisign::sign(None, &key.secret, Cursor::new(data), Some(&trusted), None).unwrap();
        b64(&signature.to_string())
    }

    /// The app's own updater configuration.
    fn config() -> serde_json::Value {
        let text =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"))
                .unwrap();
        let config: serde_json::Value = serde_json::from_str(&text).unwrap();
        config["plugins"]["updater"].clone()
    }

    /// A mock app at version 0.2.0 with the app's updater settings, except
    /// the public key.
    fn app(public: &str) -> tauri::App<MockRuntime> {
        let mut context = mock_context(noop_assets());
        context
            .config_mut()
            .plugins
            .0
            .insert("updater".into(), config());
        context.package_info_mut().version = "0.2.0".parse().unwrap();
        mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().pubkey(public).build())
            .build(context)
            .unwrap()
    }

    /// What `latest.json` announces for the test target.
    fn latest(version: &str, signature: &str) -> serde_json::Value {
        serde_json::json!({
            "version": version,
            "notes": "Fixes",
            "pub_date": "2026-12-01T00:00:00Z",
            "platforms": {
                "test": {"signature": signature, "url": "https://github.com/sidc11/odhive/releases/download/v0.3.0/odhive.AppImage"}
            }
        })
    }

    fn announced(
        app: &tauri::App<MockRuntime>,
        json: serde_json::Value,
    ) -> Option<tauri_plugin_updater::Update> {
        app.updater_builder()
            .target("test")
            .build()
            .unwrap()
            .restore_update(json)
            .unwrap()
    }

    const PACKAGE: &[u8] = b"\x7fELF the new OdHive";

    #[test]
    fn a_package_signed_with_the_release_key_is_accepted() {
        let key = key();
        let app = app(&key.public);
        let update = announced(&app, latest("0.3.0", &sign(&key, PACKAGE, Some("0.3.0")))).unwrap();
        assert_eq!(update.version, "0.3.0");
        assert_eq!(update.body.as_deref(), Some("Fixes"));
        update.verify(PACKAGE).unwrap();
    }

    #[test]
    fn a_tampered_package_is_refused() {
        let key = key();
        let app = app(&key.public);
        let update = announced(&app, latest("0.3.0", &sign(&key, PACKAGE, Some("0.3.0")))).unwrap();
        let mut tampered = PACKAGE.to_vec();
        tampered[5] ^= 1;
        assert!(update.verify(&tampered).is_err());
        assert!(update.install(&tampered).is_err());
    }

    #[test]
    fn a_package_signed_by_another_key_or_not_at_all_is_refused() {
        let release = key();
        let other = key();
        let app = app(&release.public);
        let forged =
            announced(&app, latest("0.3.0", &sign(&other, PACKAGE, Some("0.3.0")))).unwrap();
        assert!(forged.verify(PACKAGE).is_err());
        for signature in ["", "bm90IGEgc2lnbmF0dXJl"] {
            let unsigned = announced(&app, latest("0.3.0", signature)).unwrap();
            assert!(unsigned.verify(PACKAGE).is_err(), "{signature:?}");
        }
    }

    #[test]
    fn an_old_package_announced_as_new_is_refused() {
        // A real old release (signed as 0.1.0) offered as 0.3.0.
        let key = key();
        let app = app(&key.public);
        let update = announced(&app, latest("0.3.0", &sign(&key, PACKAGE, Some("0.1.0")))).unwrap();
        assert!(update.verify(PACKAGE).is_err());
        let no_version = announced(&app, latest("0.3.0", &sign(&key, PACKAGE, None))).unwrap();
        assert!(no_version.verify(PACKAGE).is_err());
    }

    #[test]
    fn the_same_or_an_older_version_is_no_update() {
        let key = key();
        let app = app(&key.public);
        for version in ["0.2.0", "0.1.9", "0.2.0-rc.1"] {
            let signature = sign(&key, PACKAGE, Some(version));
            assert!(
                announced(&app, latest(version, &signature)).is_none(),
                "{version}"
            );
        }
    }

    #[test]
    fn updates_come_signed_from_github_over_https_only() {
        let config = config();
        let endpoints = config["endpoints"].as_array().unwrap();
        assert!(!endpoints.is_empty());
        for endpoint in endpoints {
            assert!(
                endpoint
                    .as_str()
                    .unwrap()
                    .starts_with("https://github.com/sidc11/odhive/releases/"),
                "{endpoint}"
            );
        }
        assert_eq!(config["requireSignedVersion"], true);
        // Nothing that weakens the checks.
        for key in [
            "allowDowngrades",
            "dangerousInsecureTransportProtocol",
            "dangerousAcceptInvalidCerts",
            "dangerousAcceptInvalidHostnames",
        ] {
            assert!(config.get(key).is_none_or(|v| v == false), "{key}");
        }
        // The public key is a minisign key.
        let public = base64::engine::general_purpose::STANDARD
            .decode(config["pubkey"].as_str().unwrap())
            .unwrap();
        let public = String::from_utf8(public).unwrap();
        assert!(public.starts_with("untrusted comment: minisign public key: "));
        minisign::PublicKeyBox::from_string(&public)
            .unwrap()
            .into_public_key()
            .unwrap();
    }

    #[test]
    fn the_release_runbook_names_the_built_in_key() {
        let public = base64::engine::general_purpose::STANDARD
            .decode(config()["pubkey"].as_str().unwrap())
            .unwrap();
        let public = String::from_utf8(public).unwrap();
        let id = public
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("untrusted comment: minisign public key: "))
            .unwrap();
        assert_eq!(id.len(), 16, "{id}");
        let runbook = include_str!("../../../docs/RELEASING.md");
        assert!(
            runbook.contains(&format!("key ID `{id}`")),
            "docs/RELEASING.md must name the updater key ID {id}"
        );
        // The passwordless key made in 11.6 never signed a release.
        assert_ne!(id, "1DB923E0E24B64A8");
    }

    // --- How OdHive was installed ------------------------------------------

    #[test]
    fn an_appimage_replaces_itself() {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("OdHive_0.2.0_amd64.AppImage");
        std::fs::write(&image, b"").unwrap();
        let exe = Path::new("/tmp/.mount_OdHive/usr/bin/odhive-desktop");
        let found = detect(false, exe, Some(&image), root.path());
        assert_eq!(found, Install::AppImage(image.clone()));
        assert!(found.replaces_itself());
        // `$APPIMAGE` must name an existing `.AppImage` by its full path.
        for bad in [
            root.path().join("missing.AppImage"),
            PathBuf::from("OdHive.AppImage"),
            root.path().to_path_buf(),
        ] {
            assert_eq!(
                detect(false, exe, Some(&bad), root.path()),
                Install::Package(Manager::Other),
                "{}",
                bad.display()
            );
        }
    }

    #[test]
    fn package_managed_installs_get_a_notice_only() {
        let exe = Path::new("/usr/bin/odhive-desktop");
        let cases: [(&str, bool, Manager); 5] = [
            ("var/lib/dpkg/info/odhive.list", false, Manager::Deb),
            ("var/lib/pacman/local/odhive-0.2.0-1", true, Manager::Pacman),
            (
                "var/lib/pacman/local/odhive-bin-0.2.0-1",
                true,
                Manager::Pacman,
            ),
            ("var/lib/rpm", true, Manager::Rpm),
            ("usr/lib/sysimage/rpm", true, Manager::Rpm),
        ];
        for (path, dir, manager) in cases {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join(path);
            if dir {
                std::fs::create_dir_all(&path).unwrap();
            } else {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"").unwrap();
            }
            let found = detect(false, exe, None, root.path());
            assert_eq!(found, Install::Package(manager), "{}", path.display());
            assert!(!found.replaces_itself());
            assert!(update_command(manager, "0.3.0").is_some());
        }
        // Another package named like it, or a build from source.
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("var/lib/pacman/local/odhive-cli-git-1")).unwrap();
        let home = Path::new("/home/me/odhive/target/release/odhive-desktop");
        assert_eq!(
            detect(false, home, None, root.path()),
            Install::Package(Manager::Other)
        );
        assert_eq!(update_command(Manager::Other, "0.3.0"), None);
    }

    #[test]
    fn a_package_install_beats_a_stray_appimage_variable_only_when_it_is_not_an_appimage() {
        let root = tempfile::tempdir().unwrap();
        let info = root.path().join("var/lib/dpkg/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join("odhive.list"), b"").unwrap();
        let exe = Path::new("/usr/bin/odhive-desktop");
        let not_an_image = root.path().join("notes.txt");
        std::fs::write(&not_an_image, b"").unwrap();
        assert_eq!(
            detect(false, exe, Some(&not_an_image), root.path()),
            Install::Package(Manager::Deb)
        );
    }

    #[test]
    fn macos_app_bundles_replace_themselves_unless_homebrew_owns_them() {
        let root = tempfile::tempdir().unwrap();
        let app = Path::new("/Applications/OdHive.app/Contents/MacOS/odhive-desktop");
        assert_eq!(detect(true, app, None, root.path()), Install::MacApp);
        let cellar = Path::new("/opt/homebrew/Cellar/odhive/0.2.0/bin/odhive-desktop");
        assert_eq!(
            detect(true, cellar, None, root.path()),
            Install::Package(Manager::Homebrew)
        );
        for cask in ["odhive", "odhive-desktop"] {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("opt/homebrew/Caskroom").join(cask)).unwrap();
            assert_eq!(
                detect(true, app, None, root.path()),
                Install::Package(Manager::Homebrew),
                "{cask}"
            );
        }
        let loose = Path::new("/Users/me/odhive/target/release/odhive-desktop");
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            detect(true, loose, None, empty.path()),
            Install::Package(Manager::Other)
        );
    }

    // --- What is shown -----------------------------------------------------

    #[test]
    fn checks_at_start_happen_at_most_once_a_day() {
        let day = DAY.as_secs();
        assert!(due(None, 1_000_000));
        assert!(!due(Some(1_000_000), 1_000_000 + day - 1));
        assert!(due(Some(1_000_000), 1_000_000 + day));
        // The clock went back: check again.
        assert!(due(Some(1_000_000 + 10), 1_000_000));
    }

    #[test]
    fn the_offer_shows_version_notes_and_what_happens() {
        let text = offer_text("0.2.0", "0.3.0", "Faster", &Install::MacApp);
        assert!(text.starts_with("OdHive 0.3.0 is available (you have 0.2.0)."));
        assert!(text.contains("What's new:\nFaster"));
        assert!(text.contains("Install it now?"));
        let deb = offer_text("0.2.0", "0.3.0", "", &Install::Package(Manager::Deb));
        assert!(!deb.contains("What's new"));
        assert!(deb.contains("sudo apt install ./odhive_0.3.0_"));
        assert!(!deb.contains("Install it now?"));
        let brew = offer_text("0.2.0", "0.3.0", "", &Install::Package(Manager::Homebrew));
        assert!(brew.contains("brew upgrade --cask odhive-desktop"));
        let other = offer_text("0.2.0", "0.3.0", "", &Install::Package(Manager::Other));
        assert!(other.contains("release page"));
    }

    #[test]
    fn the_notice_names_the_packages_the_release_builds() {
        // Tauri names the .deb/.rpm and their package after the Linux
        // release build's product name.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.release-linux.conf.json");
        let linux: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let name = linux["productName"].as_str().unwrap();
        assert!(PACKAGES.contains(&name));
        let deb = update_command(Manager::Deb, "0.1.0").unwrap();
        assert!(deb.contains(&format!("./{name}_0.1.0_")), "{deb}");
        let rpm = update_command(Manager::Rpm, "0.1.0").unwrap();
        assert!(rpm.contains(&format!("./{name}-0.1.0-1.")), "{rpm}");

        // A dpkg database listing that package is a .deb install.
        let root = tempfile::tempdir().unwrap();
        let info = root.path().join("var/lib/dpkg/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join(format!("{name}.list")), "").unwrap();
        assert_eq!(
            detect(
                false,
                Path::new("/usr/bin/odhive-desktop"),
                None,
                root.path()
            ),
            Install::Package(Manager::Deb)
        );
    }

    #[test]
    fn the_notice_names_the_aur_package_and_homebrew_cask_the_release_makes() {
        let packages = include_str!("../../../ci/release/packages.mjs");
        assert!(packages.contains(&format!("pkgname={AUR_PACKAGE}\n")));
        assert!(packages.contains(&format!("cask \"{HOMEBREW_CASK}\" do")));
        assert!(PACKAGES.contains(&AUR_PACKAGE) && PACKAGES.contains(&HOMEBREW_CASK));
        let aur = update_command(Manager::Pacman, "0.1.0").unwrap();
        assert!(aur.starts_with("yay -Syu odhive-bin "), "{aur}");
        let brew = update_command(Manager::Homebrew, "0.1.0").unwrap();
        assert_eq!(brew, "brew upgrade --cask odhive-desktop");
        // A package named like it is not ours (`odhive-bin-git`, `odhive-cli`).
        for other in [
            "odhive-bin-git-1-1",
            "odhive-binary-1.0-1",
            "odhive-cli-0.1.0-1",
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("var/lib/pacman/local").join(other)).unwrap();
            assert_eq!(
                detect(
                    false,
                    Path::new("/usr/bin/odhive-desktop"),
                    None,
                    root.path()
                ),
                Install::Package(Manager::Other),
                "{other}"
            );
        }
    }

    #[test]
    fn notes_are_plain_and_short() {
        assert_eq!(notes_text(None), "");
        assert_eq!(notes_text(Some("  a\u{0}b\u{1b}[31m\nc\r  ")), "ab[31m\nc");
        let long = "x".repeat(MAX_NOTES + 10);
        let cut = notes_text(Some(&long));
        assert_eq!(cut.chars().count(), MAX_NOTES + 1);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn the_release_page_link_is_built_from_a_plain_version_only() {
        assert_eq!(
            release_page("0.3.0").as_str(),
            "https://github.com/sidc11/odhive/releases/tag/v0.3.0"
        );
        assert_eq!(
            release_page("0.3.0-rc.1+b2").as_str(),
            "https://github.com/sidc11/odhive/releases/tag/v0.3.0-rc.1+b2"
        );
        for bad in ["", "0.3.0/../../x", "0.3.0?x", "1 2"] {
            assert_eq!(release_page(bad).as_str(), RELEASES, "{bad}");
        }
    }

    #[test]
    fn running_instances_are_named_before_asking() {
        let text = running_text(&[owner("shop", "main"), owner("crm", "dev")]);
        assert!(text.starts_with("2 instances running: shop/main, crm/dev."));
        assert!(text.contains("update later?"));
        let many: Vec<_> = (0..10).map(|i| owner("p", &format!("i{i}"))).collect();
        let text = running_text(&many);
        assert!(text.contains("p/i7, and 2 more."));
        assert!(!text.contains("p/i8"));
    }
}
