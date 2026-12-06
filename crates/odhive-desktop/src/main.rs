//! OdHive desktop app: one window on the local OdHive service.
//!
//! The window shows the same pages as the browser tab, served by the
//! service on `http://localhost:<port>`; it is signed in with a one-time
//! code. Until the service answers it shows a starting page bundled with
//! the app. The pages get no Tauri permissions (see `capabilities/`), the
//! window never leaves the service's own pages, and outside links open in
//! the user's browser. A tray icon starts and stops instances and can
//! keep the app running when the window is closed; the tray and the app
//! menu turn start on login on and off. Errors, tracebacks and crashes of
//! the instances show as native notifications. Updates come from GitHub
//! Releases, signed, and are only installed when the user says so; the
//! About page asks for a check through a link the window stops at. One app
//! at a time: a second launch brings the open window to the front.

#![forbid(unsafe_code)]

mod asks;
mod http;
mod links;
mod login;
mod menu;
mod notify;
mod prefs;
mod private_dir;
mod quit;
mod service;
mod single;
mod tray;
mod update;
mod window_state;

use std::ffi::OsStr;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::Context as _;
use links::Target;
use odhive_core::config::AppPaths;
use prefs::Prefs;
use tauri::menu::MenuItemKind;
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

/// WebKitGTK's DMA-BUF renderer leaves the window blank or ends with a
/// Wayland "Error 71 (Protocol error)" on some GPUs; the app turns it off
/// unless the user set this variable (to anything, `0` included).
const DMABUF_ENV: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";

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

/// Start on login: the service's paths and port, and whether it is being
/// changed right now.
struct Login {
    paths: AppPaths,
    port: Port,
    busy: AtomicBool,
}

fn main() -> anyhow::Result<()> {
    if needs_dmabuf_off(std::env::var_os(DMABUF_ENV).as_deref()) {
        // The variable must be set before WebKit starts, and setting it in
        // this process is `unsafe`: run this program again with it, in
        // place (same process, no shell). Every launcher is covered: menu
        // entry, AppImage, terminal.
        let e = relaunch_with_dmabuf_off();
        eprintln!("odhive-desktop: could not turn off the DMA-BUF renderer: {e}");
    }
    let paths = AppPaths::discover()?;
    let guard = match single::claim(&paths.data_dir.join(single::DIR_NAME)) {
        Ok(single::Claim::First(guard)) => Some(guard),
        Ok(single::Claim::Shown) => {
            eprintln!(
                "odhive-desktop: OdHive is already open; its window was brought to the front"
            );
            return Ok(());
        }
        Ok(single::Claim::Busy) => {
            eprintln!("odhive-desktop: OdHive is already open but does not answer");
            return Ok(());
        }
        // Never a reason not to open.
        Err(e) => {
            eprintln!("odhive-desktop: could not check for another open OdHive: {e}");
            None
        }
    };
    let port = Port::default();
    let menu_port = port.clone();
    let menu_paths = paths.clone();
    let login = Login {
        paths: paths.clone(),
        port: port.clone(),
        busy: AtomicBool::new(false),
    };

    let app = tauri::Builder::default()
        // Driven from Rust only: the pages get no updater permission.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .menu(move |app| menu::build(app, login::enabled(&menu_paths)))
        // Gets the tray menu's clicks too.
        .on_menu_event(move |app, event| {
            let id = event.id().as_ref();
            match tray::action(id) {
                Some(action) => tray::run(app, action),
                None => on_menu(app, id, menu_port.get().copied()),
            }
        })
        .setup(move |app| {
            let mut guard = guard;
            let file = app.path().app_config_dir()?.join("desktop.json");
            let prefs = prefs::load(&file);
            let options = tray::Options {
                close_to_tray: prefs.close_to_tray,
                start_on_login: login::enabled(&login.paths),
                muted: prefs.muted.clone(),
            };
            app.manage(Settings {
                file,
                prefs: Mutex::new(prefs),
            });
            app.manage(login);
            app.manage(update::Updates::default());
            app.manage(quit::Asking::default());
            if let Some(guard) = &guard {
                let shower = app.handle().clone();
                if let Err(e) = guard.serve(move || show_window(&shower)) {
                    eprintln!("odhive-desktop: later launches can't show this window: {e}");
                }
            }
            app.manage(single::Held(Mutex::new(guard.take())));
            // Some desktops have no tray; the app works without it.
            if let Err(e) = tray::create(app.handle(), options) {
                eprintln!("odhive-desktop: no tray icon: {e:#}");
            }
            let (loaded_tx, loaded_rx) = sync_channel(1);
            let window = open_window(app.handle(), port.clone(), loaded_tx)?;
            std::thread::spawn(move || connect(&window, &paths, &port, &loaded_rx));
            update::check_at_start(app.handle());
            Ok(())
        })
        .build(tauri::generate_context!())
        .context("the OdHive window failed")?;
    app.run(|app, event| {
        if let RunEvent::Exit = event
            && let Some(tracker) = app.try_state::<Tracker>()
        {
            tracker.save();
        }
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
    let nav_app = app.clone();
    let new_app = app.clone();
    let mut builder = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .data_directory(data)
        .title("OdHive")
        .inner_size(saved.width, saved.height)
        .min_inner_size(window_state::MIN_SIZE.0, window_state::MIN_SIZE.1)
        .maximized(saved.maximized)
        .initialization_script(desktop_script(&app.package_info().version.to_string()))
        .on_navigation(move |url| {
            let port = nav_port.get().copied();
            // The About page's "Check for updates" button.
            if links::is_check_for_updates(url, port) {
                update::check_now(&nav_app);
                return false;
            }
            follow(url, port)
        })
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

/// Whether `owner`'s notifications are muted.
fn muted<R: Runtime>(app: &AppHandle<R>, owner: &tray::Owner) -> bool {
    app.try_state::<Settings>().is_some_and(|s| {
        s.prefs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_muted(owner)
    })
}

/// Mutes or unmutes `owner`'s notifications, saves it and updates the tray.
fn set_muted<R: Runtime>(app: &AppHandle<R>, owner: &tray::Owner, muted: bool) {
    if let Some(settings) = app.try_state::<Settings>() {
        let mut prefs = settings.prefs.lock().unwrap_or_else(|e| e.into_inner());
        prefs.set_muted(owner, muted);
        prefs::save(&settings.file, &prefs);
    }
    tray::refresh(app);
}

/// Shows the window on `owner`'s logs.
fn open_logs<R: Runtime>(app: &AppHandle<R>, port: u16, owner: &tray::Owner) {
    show_window(app);
    // The names were checked: letters, digits, `-` and `_` only.
    if let Err(e) = show_page(app, port, &format!("/logs/{}/{}", owner.project, owner.id)) {
        eprintln!("odhive-desktop: could not open the logs: {e}");
    }
}

/// Shows the service's page `path` in the window.
fn show_page<R: Runtime>(app: &AppHandle<R>, port: u16, path: &str) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window(MAIN) else {
        return Ok(());
    };
    format!("http://localhost:{port}{path}")
        .parse()
        .map_err(|_| tauri::Error::InvalidWebviewUrl("bad page link"))
        .and_then(|url| window.navigate(url))
}

/// The settings the tray shows.
fn options<R: Runtime>(app: &AppHandle<R>) -> tray::Options {
    tray::Options {
        muted: app
            .try_state::<Settings>()
            .map(|s| {
                s.prefs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .muted
                    .clone()
            })
            .unwrap_or_default(),
        close_to_tray: close_to_tray(app),
        start_on_login: app
            .try_state::<Login>()
            .is_some_and(|l| login::enabled(&l.paths)),
    }
}

/// Turns start on login on or off (in the background: the service manager
/// may take a while), then shows the outcome in both menus.
fn toggle_start_on_login<R: Runtime>(app: &AppHandle<R>) {
    let Some(state) = app.try_state::<Login>() else {
        return;
    };
    // Before the service answers its port is unknown; one change at a time.
    let Some(port) = state.port.get().copied() else {
        sync_login_check(app);
        return;
    };
    if state.busy.swap(true, Ordering::SeqCst) {
        sync_login_check(app);
        return;
    }
    let on = !login::enabled(&state.paths);
    tray::set_problem(app, None);
    let app = app.clone();
    std::thread::spawn(move || {
        let done = service::odhive_binary()
            .map_err(|e| format!("{e:#}"))
            .and_then(|odhive| login::set(&odhive, on, port));
        if let Some(state) = app.try_state::<Login>() {
            state.busy.store(false, Ordering::SeqCst);
        }
        let problem = done.err();
        if let Some(problem) = &problem {
            eprintln!("odhive-desktop: {problem}");
        }
        sync_login_check(&app);
        tray::set_problem(&app, problem);
    });
}

/// Sets the app menu's "Start OdHive on Login" check to what is installed
/// (a click flips it before anything is done).
fn sync_login_check<R: Runtime>(app: &AppHandle<R>) {
    let Some(state) = app.try_state::<Login>() else {
        return;
    };
    let on = login::enabled(&state.paths);
    let check = app.menu().and_then(|menu| find_check(&menu.items().ok()?));
    if let Some(check) = check
        && let Err(e) = check.set_checked(on)
    {
        eprintln!("odhive-desktop: could not update the menu: {e}");
    }
}

/// The "Start OdHive on Login" check among `items` and their submenus.
fn find_check<R: Runtime>(items: &[MenuItemKind<R>]) -> Option<tauri::menu::CheckMenuItem<R>> {
    items.iter().find_map(|item| match item {
        MenuItemKind::Check(check) if check.id() == menu::START_ON_LOGIN => Some(check.clone()),
        MenuItemKind::Submenu(sub) => find_check(&sub.items().ok()?),
        _ => None,
    })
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
            update::connected(window.app_handle(), &up);
            asks::watch(window.app_handle().clone(), up.clone());
            notify::watch(window.app_handle().clone(), up);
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

/// Whether to run again with the DMA-BUF renderer off: only when the user
/// didn't set the variable (so `…=0` keeps it on).
fn needs_dmabuf_off(value: Option<&OsStr>) -> bool {
    value.is_none()
}

/// Replaces this process with this program, its arguments, and
/// [`DMABUF_ENV`] `=1`. Returns only on failure.
fn relaunch_with_dmabuf_off() -> std::io::Error {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return e,
    };
    let mut args = std::env::args_os();
    let mut command = Command::new(exe);
    if let Some(arg0) = args.next() {
        command.arg0(arg0);
    }
    command.args(args).env(DMABUF_ENV, "1").exec()
}

/// Script run at the start of every page: tells the pages they are in the
/// desktop app (and its version), so About can offer "Check for updates".
/// Data only; the pages still get no Tauri permission.
fn desktop_script(version: &str) -> String {
    let version = serde_json::to_string(version).unwrap_or_else(|_| "\"\"".into());
    format!(
        "Object.defineProperty(window, 'odhiveDesktop', {{ value: Object.freeze({{ version: {version} }}) }});"
    )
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
    if action == menu::Action::ToggleStartOnLogin {
        toggle_start_on_login(app);
        return;
    }
    if action == menu::Action::CheckForUpdates {
        update::check_now(app);
        return;
    }
    let Some(window) = app.get_webview_window(MAIN) else {
        return;
    };
    let done = match action {
        menu::Action::Page(path) => match port {
            Some(port) => show_page(app, port, path),
            // Still starting: there is no page to show yet.
            None => Ok(()),
        },
        menu::Action::Reload => window.reload(),
        menu::Action::ToggleFullscreen => window
            .is_fullscreen()
            .and_then(|full| window.set_fullscreen(!full)),
        menu::Action::ToggleStartOnLogin | menu::Action::CheckForUpdates => Ok(()),
        menu::Action::Quit => {
            quit::ask(app);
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
    fn the_dma_buf_renderer_is_turned_off_unless_the_user_chose() {
        assert!(needs_dmabuf_off(None));
        assert!(!needs_dmabuf_off(Some(OsStr::new("1"))));
        assert!(!needs_dmabuf_off(Some(OsStr::new("0"))));
        assert!(!needs_dmabuf_off(Some(OsStr::new(""))));
        assert_eq!(DMABUF_ENV, "WEBKIT_DISABLE_DMABUF_RENDERER");
    }

    #[test]
    fn the_desktop_script_only_sets_the_version_as_data() {
        let version = "1.2.3'); alert(1); ('\u{2028}";
        let script = desktop_script(version);
        let argument = script
            .split_once("version: ")
            .and_then(|(_, rest)| rest.strip_suffix(" }) });"))
            .unwrap();
        assert_eq!(serde_json::from_str::<String>(argument).unwrap(), version);
        assert!(script.starts_with("Object.defineProperty(window, 'odhiveDesktop', "));
        assert_eq!(
            desktop_script("0.1.0"),
            "Object.defineProperty(window, 'odhiveDesktop', { value: Object.freeze({ version: \"0.1.0\" }) });"
        );
    }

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
