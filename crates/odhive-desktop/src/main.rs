//! OdHive desktop app: one window on the local OdHive service.
//!
//! The window shows the same pages as the browser tab, served by the
//! service on `http://localhost:<port>`; it is signed in with a one-time
//! code. Until the service answers it shows a starting page bundled with
//! the app. The pages get no Tauri permissions (see `capabilities/`), the
//! window never leaves the service's own pages, and outside links open in
//! the user's browser. A tray icon starts and stops instances and can
//! keep the app running when the window is closed.

#![forbid(unsafe_code)]

mod http;
mod links;
mod menu;
mod prefs;
mod private_dir;
mod service;
mod tray;
mod window_state;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::Context as _;
use links::Target;
use odhive_core::config::AppPaths;
use prefs::Prefs;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{
    AppHandle, Manager as _, RunEvent, Runtime, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};
use window_state::WindowState;

/// Label of the one window.
const MAIN: &str = "main";

/// How long a failure waits for the starting page to be shown.
const PAGE_WAIT: Duration = Duration::from_secs(10);

/// The service's port, once it answers.
type Port = Arc<OnceLock<u16>>;

/// The window's last normal size and place, saved when the app ends.
struct Tracker {
    file: PathBuf,
    state: Mutex<WindowState>,
}

impl Tracker {
    fn save(&self) {
        let state = *self.state.lock().unwrap_or_else(|e| e.into_inner());
        window_state::save(&self.file, &state);
    }
}

/// The app's settings and where they are saved.
struct Settings {
    file: PathBuf,
    prefs: Mutex<Prefs>,
}

fn main() -> anyhow::Result<()> {
    let paths = AppPaths::discover()?;
    let port = Port::default();
    let menu_port = port.clone();

    let app = tauri::Builder::default()
        .menu(menu::build)
        // Gets the tray menu's clicks too.
        .on_menu_event(move |app, event| {
            let id = event.id().as_ref();
            match tray::action(id) {
                Some(action) => tray::run(app, action),
                None => on_menu(app, id, menu_port.get().copied()),
            }
        })
        .setup(move |app| {
            let file = app.path().app_config_dir()?.join("desktop.json");
            let prefs = prefs::load(&file);
            app.manage(Settings {
                file,
                prefs: Mutex::new(prefs),
            });
            // Some desktops have no tray; the app works without it.
            if let Err(e) = tray::create(app.handle(), prefs.close_to_tray) {
                eprintln!("odhive-desktop: no tray icon: {e:#}");
            }
            let (loaded_tx, loaded_rx) = sync_channel(1);
            let window = open_window(app.handle(), port.clone(), loaded_tx)?;
            std::thread::spawn(move || connect(&window, &paths, &port, &loaded_rx));
            Ok(())
        })
        .build(tauri::generate_context!())
        .context("the OdHive window failed")?;
    app.run(|app, event| match event {
        RunEvent::Exit => {
            if let Some(tracker) = app.try_state::<Tracker>() {
                tracker.save();
            }
        }
        // The Dock icon was clicked while the window was in the tray.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_window(app),
        _ => {}
    });
    Ok(())
}

/// Opens the window on the starting page, at its saved size and place.
fn open_window<R: Runtime>(
    app: &AppHandle<R>,
    port: Port,
    loaded: SyncSender<()>,
) -> anyhow::Result<WebviewWindow<R>> {
    // The web view keeps the session cookie (the API token) there.
    let data = app.path().app_local_data_dir()?;
    private_dir::ensure(&data)?;
    let file = app.path().app_config_dir()?.join("window.json");
    let saved = window_state::fit(window_state::load(&file), &screens(app));

    let nav_port = port.clone();
    let new_app = app.clone();
    let mut builder = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .data_directory(data)
        .title("OdHive")
        .inner_size(saved.width, saved.height)
        .min_inner_size(window_state::MIN_SIZE.0, window_state::MIN_SIZE.1)
        .maximized(saved.maximized)
        .on_navigation(move |url| follow(url, nav_port.get().copied()))
        .on_page_load(move |_, payload| {
            if payload.event() == PageLoadEvent::Finished {
                let _ = loaded.try_send(());
            }
        })
        // `target="_blank"` links: never a second window.
        .on_new_window(move |url, _| {
            let port = port.get().copied();
            if follow(&url, port)
                && let Some(window) = new_app.get_webview_window(MAIN)
            {
                let _ = window.navigate(url);
            }
            NewWindowResponse::Deny
        });
    if let Some((x, y)) = saved.position {
        builder = builder.position(x, y);
    }
    let window = builder.build()?;

    app.manage(Tracker {
        file,
        state: Mutex::new(saved),
    });
    let tracked = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Resized(_) | WindowEvent::Moved(_) => track(&tracked),
        WindowEvent::CloseRequested { api, .. } => {
            if let Some(tracker) = tracked.try_state::<Tracker>() {
                tracker.save();
            }
            if close_to_tray(tracked.app_handle()) {
                api.prevent_close();
                let _ = tracked.hide();
            }
        }
        _ => {}
    });
    Ok(window)
}

/// Whether closing the window keeps the app in the tray (set, and there is
/// a tray to bring it back from).
fn close_to_tray<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<tray::Tray<R>>().is_some()
        && app.try_state::<Settings>().is_some_and(|s| {
            s.prefs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .close_to_tray
        })
}

/// Turns "Keep in Tray When Closed" on or off and saves it.
fn toggle_close_to_tray<R: Runtime>(app: &AppHandle<R>) {
    if let Some(settings) = app.try_state::<Settings>() {
        let mut prefs = settings.prefs.lock().unwrap_or_else(|e| e.into_inner());
        prefs.close_to_tray = !prefs.close_to_tray;
        prefs::save(&settings.file, &prefs);
    }
}

/// Brings the window back (from the tray, minimized or behind others).
fn show_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn hide_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.hide();
    }
}

/// Whether the window may show `url`; outside links go to the browser.
fn follow(url: &Url, port: Option<u16>) -> bool {
    match links::target(url, port) {
        Target::Window => true,
        Target::Browser => {
            links::open_in_browser(url, port);
            false
        }
        Target::Nowhere => false,
    }
}

/// Notes the window's size and place, unless it is maximized, minimized or
/// full screen (then the size to go back to is kept).
fn track<R: Runtime>(window: &WebviewWindow<R>) {
    let Some(tracker) = window.try_state::<Tracker>() else {
        return;
    };
    let mut state = tracker.state.lock().unwrap_or_else(|e| e.into_inner());
    state.maximized = window.is_maximized().unwrap_or(false);
    let special = state.maximized
        || window.is_minimized().unwrap_or(true)
        || window.is_fullscreen().unwrap_or(true);
    if special {
        return;
    }
    let Ok(scale) = window.scale_factor() else {
        return;
    };
    if let Ok(size) = window.inner_size() {
        let size = size.to_logical::<f64>(scale);
        (state.width, state.height) = (size.width, size.height);
    }
    // Not known on Wayland.
    state.position = window
        .outer_position()
        .ok()
        .map(|p| p.to_logical::<f64>(scale))
        .map(|p| (p.x, p.y));
}

/// The screens' areas in logical pixels.
fn screens<R: Runtime>(app: &AppHandle<R>) -> Vec<window_state::Screen> {
    let monitors = app.available_monitors().unwrap_or_default();
    monitors
        .iter()
        .map(|m| {
            let scale = m.scale_factor();
            let pos = m.position().to_logical::<f64>(scale);
            let size = m.size().to_logical::<f64>(scale);
            (pos.x, pos.y, size.width, size.height)
        })
        .collect()
}

/// Starts or finds the service, then signs the window in; on failure the
/// starting page shows why.
fn connect<R: Runtime>(
    window: &WebviewWindow<R>,
    paths: &AppPaths,
    port: &Port,
    loaded: &Receiver<()>,
) {
    let signed_in = service::ensure(paths).and_then(|up| {
        let url: Url = up.login_url()?.parse().context("bad sign-in link")?;
        Ok((up.clone(), up.state.port, url))
    });
    match signed_in {
        Ok((up, service_port, url)) => {
            let _ = port.set(service_port);
            tray::connected(window.app_handle(), &up);
            if let Err(e) = window.navigate(url) {
                eprintln!("odhive-desktop: could not open OdHive: {e}");
            }
        }
        Err(e) => {
            let message = format!("{e:#}");
            eprintln!("odhive-desktop: {message}");
            let _ = loaded.recv_timeout(PAGE_WAIT);
            if let Err(e) = window.eval(problem_script(&message)) {
                eprintln!("odhive-desktop: could not show the problem: {e}");
            }
        }
    }
}

/// Script for the starting page that shows `message` as text.
fn problem_script(message: &str) -> String {
    let text = serde_json::to_string(message).unwrap_or_else(|_| "\"\"".into());
    format!(
        "(function (m) {{ var d = document; d.getElementById('problem').textContent = m; \
         d.getElementById('starting').hidden = true; d.getElementById('failed').hidden = false; }})({text});"
    )
}

fn on_menu<R: Runtime>(app: &AppHandle<R>, id: &str, port: Option<u16>) {
    let Some(action) = menu::action(id) else {
        return;
    };
    let Some(window) = app.get_webview_window(MAIN) else {
        return;
    };
    let done = match action {
        menu::Action::Page(path) => match port {
            Some(port) => format!("http://localhost:{port}{path}")
                .parse()
                .map_err(|_| tauri::Error::InvalidWebviewUrl("bad page link"))
                .and_then(|url| window.navigate(url)),
            // Still starting: there is no page to show yet.
            None => Ok(()),
        },
        menu::Action::Reload => window.reload(),
        menu::Action::ToggleFullscreen => window
            .is_fullscreen()
            .and_then(|full| window.set_fullscreen(!full)),
        menu::Action::Quit => {
            app.exit(0);
            Ok(())
        }
    };
    if let Err(e) = done {
        eprintln!("odhive-desktop: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_problem_is_shown_as_text_never_as_script() {
        let message = "port 7069 ');alert(1);(' \"x\"\n</script>\u{2028}";
        let script = problem_script(message);
        // The message is one JSON string literal, the only argument.
        let argument = script
            .rsplit_once("})(")
            .and_then(|(_, rest)| rest.strip_suffix(");"))
            .unwrap();
        assert_eq!(serde_json::from_str::<String>(argument).unwrap(), message);
        assert!(script.contains(".textContent = m;"));
        assert!(!script.contains("innerHTML"));
    }
}
