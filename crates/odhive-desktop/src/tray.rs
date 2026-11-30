//! The tray icon: how many instances run, start and stop per project, Open
//! OdHive, keep in the tray when the window closes, start on login, and
//! Quit (asking
//! whether to stop the running instances first).
//!
//! It reads the projects from the service every few seconds (and right
//! after one of its own actions) and rebuilds its menu when something
//! changed. Starting and stopping go through the same API as the browser.
//! The tray's menu item ids start with `tray:`; ids are checked again when
//! clicked, so only real project and instance names reach the API.

use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use odhive_core::names::{validate_instance_id, validate_project_name};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Manager as _, Runtime};

use crate::http::TIMEOUT;
use crate::service::Up;

/// How often the projects are read.
const POLL: Duration = Duration::from_secs(3);

/// How long a stop may take (Odoo gets 15 s before it is killed).
const STOP_WAIT: Duration = Duration::from_secs(40);

/// Longest text of a problem shown in the menu.
const MAX_PROBLEM: usize = 90;

const PREFIX: &str = "tray:";
const OPEN: &str = "tray:open";
const CLOSE_TO_TRAY: &str = "tray:close-to-tray";
const START_ON_LOGIN: &str = "tray:start-on-login";
const QUIT: &str = "tray:quit";
const QUIT_STOPPING: &str = "tray:quit-stopping";
const START: &str = "tray:start:";
const STOP: &str = "tray:stop:";
const MUTE: &str = "tray:mute:";

/// An instance of a project.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Owner {
    pub project: String,
    pub id: String,
}

impl Owner {
    /// `project/id`, checked to be valid names.
    pub fn parse(key: &str) -> Option<Self> {
        owner(key)
    }

    /// `project/id`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.project, self.id)
    }

    pub fn path(&self, verb: &str) -> String {
        format!(
            "/api/v1/projects/{}/instances/{}/{verb}",
            self.project, self.id
        )
    }
}

/// What a tray item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Open,
    Start(Owner),
    Stop(Owner),
    ToggleCloseToTray,
    ToggleStartOnLogin,
    /// Mute or unmute an instance's notifications.
    ToggleMute(Owner),
    /// Quit the app; `stop` = stop the running instances first.
    Quit {
        stop: bool,
    },
}

/// The action of the tray item `id`; `None` for other menus' items and for
/// ids that don't name a valid project and instance.
pub fn action(id: &str) -> Option<Action> {
    if !id.starts_with(PREFIX) {
        return None;
    }
    Some(match id {
        OPEN => Action::Open,
        CLOSE_TO_TRAY => Action::ToggleCloseToTray,
        START_ON_LOGIN => Action::ToggleStartOnLogin,
        QUIT => Action::Quit { stop: false },
        QUIT_STOPPING => Action::Quit { stop: true },
        _ => {
            if let Some(rest) = id.strip_prefix(START) {
                Action::Start(owner(rest)?)
            } else if let Some(rest) = id.strip_prefix(MUTE) {
                Action::ToggleMute(owner(rest)?)
            } else {
                Action::Stop(owner(id.strip_prefix(STOP)?)?)
            }
        }
    })
}

fn owner(text: &str) -> Option<Owner> {
    let (project, id) = text.split_once('/')?;
    validate_project_name(project).ok()?;
    validate_instance_id(id).ok()?;
    Some(Owner {
        project: project.to_owned(),
        id: id.to_owned(),
    })
}

fn item_id(prefix: &str, owner: &Owner) -> String {
    format!("{prefix}{}", owner.key())
}

/// Where an instance is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Not running (also after it ended or failed to start).
    Stopped,
    Starting,
    Running,
    Stopping,
    /// Run outside this service (a terminal): it can be stopped here.
    Elsewhere,
}

impl State {
    /// It runs (or is about to) and counts as running.
    pub fn is_running(self) -> bool {
        !matches!(self, Self::Stopped)
    }
}

/// A project as the tray shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    /// The project's files could not be read.
    pub broken: bool,
    pub instances: Vec<(String, State)>,
}

/// What the tray knows about the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Snapshot {
    /// The service is not known yet.
    Starting,
    /// The last read failed.
    Unreachable,
    Projects(Vec<Project>),
}

impl Snapshot {
    /// The instances that run.
    pub fn running(&self) -> Vec<Owner> {
        let Self::Projects(projects) = self else {
            return Vec::new();
        };
        projects
            .iter()
            .flat_map(|p| {
                p.instances
                    .iter()
                    .filter(|(_, state)| state.is_running())
                    .map(|(id, _)| Owner {
                        project: p.name.clone(),
                        id: id.clone(),
                    })
            })
            .collect()
    }
}

// The parts of `GET /api/v1/projects` the tray uses.
#[derive(Deserialize)]
struct ApiProject {
    name: String,
    #[serde(default)]
    error: Option<IgnoredAny>,
    #[serde(default)]
    instances: Vec<ApiInstance>,
}

#[derive(Deserialize)]
struct ApiInstance {
    id: String,
    #[serde(default)]
    live: Option<ApiLive>,
    #[serde(default)]
    external: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct ApiLive {
    status: ApiStatus,
}

#[derive(Deserialize)]
struct ApiStatus {
    state: String,
}

/// Reads the project list answered by the service. Names that are not
/// valid project or instance names are left out.
pub fn parse_projects(body: &[u8]) -> anyhow::Result<Vec<Project>> {
    let projects: Vec<ApiProject> = serde_json::from_slice(body)?;
    Ok(projects
        .into_iter()
        .filter(|p| validate_project_name(&p.name).is_ok())
        .map(|p| Project {
            name: p.name,
            broken: p.error.is_some(),
            instances: p
                .instances
                .into_iter()
                .filter(|i| validate_instance_id(&i.id).is_ok())
                .map(|i| {
                    let state = match (
                        i.live.as_ref().map(|l| l.status.state.as_str()),
                        &i.external,
                    ) {
                        (Some("starting"), _) => State::Starting,
                        (Some("running"), _) => State::Running,
                        (Some("stopping"), _) => State::Stopping,
                        (_, Some(_)) => State::Elsewhere,
                        _ => State::Stopped,
                    };
                    (i.id, state)
                })
                .collect(),
        })
        .collect())
}

/// An entry of the tray menu, before it is made into a native menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// Shown, not clickable.
    Note(String),
    Item {
        id: String,
        text: String,
    },
    Check {
        id: String,
        text: String,
        checked: bool,
    },
    Sub {
        text: String,
        entries: Vec<Entry>,
    },
    Separator,
}

fn item(id: impl Into<String>, text: impl Into<String>) -> Entry {
    Entry::Item {
        id: id.into(),
        text: text.into(),
    }
}

/// "3 instances running".
pub fn count_text(running: usize) -> String {
    match running {
        0 => "No instances running".to_owned(),
        1 => "1 instance running".to_owned(),
        n => format!("{n} instances running"),
    }
}

/// `text` as a plain menu label: one line, not too long, and no `&` read
/// as a keyboard shortcut marker.
pub fn plain(text: &str) -> String {
    let line: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_PROBLEM)
        .collect();
    line.replace('&', "&&")
}

/// The app's settings shown as checks in the tray menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    pub close_to_tray: bool,
    pub start_on_login: bool,
    /// Instances (`project/id`) whose notifications are muted.
    pub muted: BTreeSet<String>,
}

/// The tray menu for `snapshot`.
pub fn layout(snapshot: &Snapshot, options: Options, problem: Option<&str>) -> Vec<Entry> {
    let running = snapshot.running().len();
    let mut out = vec![Entry::Note(match snapshot {
        Snapshot::Starting => "OdHive is starting…".to_owned(),
        Snapshot::Unreachable => "The OdHive service is not answering".to_owned(),
        Snapshot::Projects(_) => count_text(running),
    })];
    if let Some(problem) = problem {
        out.push(Entry::Note(plain(problem)));
    }
    if let Snapshot::Projects(projects) = snapshot {
        let shown: Vec<Entry> = projects
            .iter()
            .filter_map(|p| project_menu(p, &options.muted))
            .collect();
        if !shown.is_empty() {
            out.push(Entry::Separator);
            out.extend(shown);
        }
    }
    out.push(Entry::Separator);
    out.push(item(OPEN, "Open OdHive"));
    out.push(Entry::Check {
        id: CLOSE_TO_TRAY.to_owned(),
        text: "Keep in Tray When Closed".to_owned(),
        checked: options.close_to_tray,
    });
    // Needs the service's port, so only once it answers.
    if let Snapshot::Projects(_) = snapshot {
        out.push(Entry::Check {
            id: START_ON_LOGIN.to_owned(),
            text: "Start OdHive on Login".to_owned(),
            checked: options.start_on_login,
        });
    }
    out.push(Entry::Separator);
    out.push(if running == 0 {
        item(QUIT, "Quit OdHive")
    } else {
        let them = if running == 1 { "it" } else { "them" };
        Entry::Sub {
            text: "Quit OdHive".to_owned(),
            entries: vec![
                item(
                    QUIT_STOPPING,
                    format!("Stop {} and Quit", count_noun(running)),
                ),
                item(QUIT, format!("Quit, Leave {them} Running")),
            ],
        }
    });
    out
}

/// "1 instance" / "2 instances".
fn count_noun(n: usize) -> String {
    if n == 1 {
        "1 instance".to_owned()
    } else {
        format!("{n} instances")
    }
}

/// A project's submenu: one start or stop item per instance, then whether
/// each instance's notifications are shown.
fn project_menu(project: &Project, muted: &BTreeSet<String>) -> Option<Entry> {
    if project.broken {
        return Some(Entry::Note(format!("{} (can't be read)", project.name)));
    }
    if project.instances.is_empty() {
        return None;
    }
    let mut entries: Vec<Entry> = project
        .instances
        .iter()
        .map(|(id, state)| {
            let owner = Owner {
                project: project.name.clone(),
                id: id.clone(),
            };
            match state {
                State::Stopped => item(item_id(START, &owner), format!("Start {id}")),
                State::Starting => item(item_id(STOP, &owner), format!("Stop {id} (starting)")),
                State::Running => item(item_id(STOP, &owner), format!("Stop {id}")),
                State::Elsewhere => item(
                    item_id(STOP, &owner),
                    format!("Stop {id} (run in a terminal)"),
                ),
                State::Stopping => Entry::Note(format!("{id} is stopping…")),
            }
        })
        .collect();
    // Run in a terminal: its output isn't read, so nothing to notify.
    let notified: Vec<Entry> = project
        .instances
        .iter()
        .filter(|(_, state)| *state != State::Elsewhere)
        .map(|(id, _)| {
            let owner = Owner {
                project: project.name.clone(),
                id: id.clone(),
            };
            Entry::Check {
                id: item_id(MUTE, &owner),
                text: format!("Notifications for {id}"),
                checked: !muted.contains(&owner.key()),
            }
        })
        .collect();
    if !notified.is_empty() {
        entries.push(Entry::Separator);
        entries.extend(notified);
    }
    let running = project
        .instances
        .iter()
        .filter(|(_, s)| s.is_running())
        .count();
    let text = if running == 0 {
        project.name.clone()
    } else {
        format!("{} ({running} running)", project.name)
    };
    Some(Entry::Sub { text, entries })
}

/// Makes `entries` into native menu items.
fn native<R: Runtime>(
    app: &AppHandle<R>,
    entries: &[Entry],
) -> tauri::Result<Vec<Box<dyn IsMenuItem<R>>>> {
    let mut out: Vec<Box<dyn IsMenuItem<R>>> = Vec::with_capacity(entries.len());
    for entry in entries {
        out.push(match entry {
            Entry::Note(text) => Box::new(MenuItem::new(app, text, false, None::<&str>)?),
            Entry::Item { id, text } => {
                Box::new(MenuItem::with_id(app, id, text, true, None::<&str>)?)
            }
            Entry::Check { id, text, checked } => Box::new(CheckMenuItem::with_id(
                app,
                id,
                text,
                true,
                *checked,
                None::<&str>,
            )?),
            Entry::Sub { text, entries } => {
                let sub = Submenu::new(app, text, true)?;
                for child in native(app, entries)? {
                    sub.append(child.as_ref())?;
                }
                Box::new(sub)
            }
            Entry::Separator => Box::new(PredefinedMenuItem::separator(app)?),
        });
    }
    Ok(out)
}

fn native_menu<R: Runtime>(app: &AppHandle<R>, entries: &[Entry]) -> tauri::Result<Menu<R>> {
    let menu = Menu::new(app)?;
    for item in native(app, entries)? {
        menu.append(item.as_ref())?;
    }
    Ok(menu)
}

/// What the tray shows now.
struct Shown {
    snapshot: Snapshot,
    problem: Option<String>,
    /// The layout last made into the native menu.
    entries: Vec<Entry>,
}

/// The tray, kept as app state.
pub struct Tray<R: Runtime> {
    icon: TrayIcon<R>,
    up: OnceLock<Up>,
    shown: Mutex<Shown>,
    /// Wakes the poller to read the projects now.
    wake: Mutex<Sender<()>>,
}

/// Creates the tray icon. The service isn't known yet: [`connected`] starts
/// reading it.
pub fn create<R: Runtime>(app: &AppHandle<R>, options: Options) -> anyhow::Result<()> {
    let entries = layout(&Snapshot::Starting, options, None);
    let mut builder = TrayIconBuilder::with_id("main")
        .menu(&native_menu(app, &entries)?)
        .show_menu_on_left_click(true)
        .tooltip("OdHive");
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let icon = builder.build(app)?;
    let (wake, woken) = channel();
    app.manage(Tray {
        icon,
        up: OnceLock::new(),
        shown: Mutex::new(Shown {
            snapshot: Snapshot::Starting,
            problem: None,
            entries,
        }),
        wake: Mutex::new(wake),
    });
    let poller = app.clone();
    std::thread::spawn(move || poll(&poller, &woken));
    Ok(())
}

/// The service answers: the tray starts reading its projects.
pub fn connected<R: Runtime>(app: &AppHandle<R>, up: &Up) {
    if let Some(tray) = app.try_state::<Tray<R>>() {
        let _ = tray.up.set(up.clone());
        tray.wake();
    }
}

impl<R: Runtime> Tray<R> {
    fn wake(&self) {
        let _ = self.wake.lock().unwrap_or_else(|e| e.into_inner()).send(());
    }

    fn shown(&self) -> std::sync::MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Reads the projects every [`POLL`], or when woken, until the app ends.
fn poll<R: Runtime>(app: &AppHandle<R>, woken: &Receiver<()>) {
    loop {
        if let Some(tray) = app.try_state::<Tray<R>>()
            && let Some(up) = tray.up.get()
        {
            let snapshot = up
                .call("GET", "/api/v1/projects", TIMEOUT)
                .and_then(|reply| {
                    if !reply.is_success() {
                        anyhow::bail!("answered {}", reply.status);
                    }
                    parse_projects(&reply.body)
                })
                .map_or(Snapshot::Unreachable, Snapshot::Projects);
            tray.shown().snapshot = snapshot;
            refresh(app);
        }
        match woken.recv_timeout(POLL) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Rebuilds the menu when what it shows changed.
pub fn refresh<R: Runtime>(app: &AppHandle<R>) {
    let Some(tray) = app.try_state::<Tray<R>>() else {
        return;
    };
    let options = crate::options(app);
    let (entries, running) = {
        let mut shown = tray.shown();
        let entries = layout(&shown.snapshot, options, shown.problem.as_deref());
        if entries == shown.entries {
            return;
        }
        shown.entries = entries.clone();
        (entries, shown.snapshot.running().len())
    };
    // Not under the lock: off the main thread, menus are built by the main
    // thread, which may be waiting for the lock itself.
    let built = native_menu(app, &entries).and_then(|menu| tray.icon.set_menu(Some(menu)));
    if let Err(e) = built {
        eprintln!("odhive-desktop: could not update the tray menu: {e}");
        tray.shown().entries.clear();
        return;
    }
    // A number beside the icon (macOS menu bar, Linux indicator label).
    let title = (running > 0).then(|| running.to_string());
    let _ = tray.icon.set_title(title);
    let _ = tray
        .icon
        .set_tooltip(Some(format!("OdHive — {}", count_text(running))));
}

/// Shows `problem` in the menu until the next action.
pub fn set_problem<R: Runtime>(app: &AppHandle<R>, problem: Option<String>) {
    if let Some(tray) = app.try_state::<Tray<R>>() {
        tray.shown().problem = problem;
    }
    refresh(app);
}

/// Does a tray action.
pub fn run<R: Runtime>(app: &AppHandle<R>, action: Action) {
    match action {
        Action::Open => crate::show_window(app),
        Action::ToggleCloseToTray => {
            crate::toggle_close_to_tray(app);
            refresh(app);
        }
        Action::ToggleStartOnLogin => crate::toggle_start_on_login(app),
        Action::ToggleMute(owner) => {
            let muted = crate::muted(app, &owner);
            crate::set_muted(app, &owner, !muted);
        }
        Action::Start(owner) => in_background(app, move |up| {
            up.call("POST", &owner.path("start"), TIMEOUT)
                .and_then(|reply| reply.json::<IgnoredAny>())
                .map_err(|e| format!("Could not start {}/{}: {e:#}", owner.project, owner.id))
                .map(drop)
        }),
        Action::Stop(owner) => in_background(app, move |up| {
            up.call("POST", &owner.path("stop"), STOP_WAIT)
                .and_then(|reply| reply.json::<IgnoredAny>())
                .map_err(|e| format!("Could not stop {}/{}: {e:#}", owner.project, owner.id))
                .map(drop)
        }),
        Action::Quit { stop: false } => app.exit(0),
        Action::Quit { stop: true } => quit_stopping(app),
    }
}

/// Runs `work` on a thread with the service, then shows its problem (if
/// any) and reads the projects again.
fn in_background<R: Runtime>(
    app: &AppHandle<R>,
    work: impl FnOnce(&Up) -> Result<(), String> + Send + 'static,
) {
    let Some(up) = app.try_state::<Tray<R>>().and_then(|t| t.up.get().cloned()) else {
        return;
    };
    set_problem(app, None);
    let app = app.clone();
    std::thread::spawn(move || {
        let problem = work(&up).err();
        if let Some(problem) = &problem {
            eprintln!("odhive-desktop: {problem}");
        }
        set_problem(&app, problem);
        if let Some(tray) = app.try_state::<Tray<R>>() {
            tray.wake();
        }
    });
}

/// Hides the window, stops every running instance (all at once), then
/// quits. Instances that fail to stop are left as they are.
fn quit_stopping<R: Runtime>(app: &AppHandle<R>) {
    let Some(tray) = app.try_state::<Tray<R>>() else {
        app.exit(0);
        return;
    };
    let running = tray.shown().snapshot.running();
    let Some(up) = tray.up.get().cloned() else {
        app.exit(0);
        return;
    };
    crate::hide_window(app);
    let _ = tray.icon.set_tooltip(Some("OdHive — stopping instances…"));
    let app = app.clone();
    std::thread::spawn(move || {
        let stops: Vec<_> = running
            .into_iter()
            .map(|owner| {
                let up = up.clone();
                std::thread::spawn(move || {
                    if let Err(e) = up
                        .call("POST", &owner.path("stop"), STOP_WAIT)
                        .and_then(|reply| reply.json::<IgnoredAny>())
                    {
                        eprintln!(
                            "odhive-desktop: could not stop {}/{}: {e:#}",
                            owner.project, owner.id
                        );
                    }
                })
            })
            .collect();
        for stop in stops {
            let _ = stop.join();
        }
        app.exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Options = Options {
        close_to_tray: true,
        start_on_login: true,
        muted: BTreeSet::new(),
    };
    const OFF: Options = Options {
        close_to_tray: false,
        start_on_login: false,
        muted: BTreeSet::new(),
    };

    fn owner(project: &str, id: &str) -> Owner {
        Owner {
            project: project.into(),
            id: id.into(),
        }
    }

    fn ids(entries: &[Entry]) -> Vec<String> {
        let mut out = Vec::new();
        for e in entries {
            match e {
                Entry::Item { id, .. } | Entry::Check { id, .. } => out.push(id.clone()),
                Entry::Sub { entries, .. } => out.extend(ids(entries)),
                Entry::Note(_) | Entry::Separator => {}
            }
        }
        out
    }

    #[test]
    fn item_ids_name_only_valid_projects_and_instances() {
        assert_eq!(action(OPEN), Some(Action::Open));
        assert_eq!(action(QUIT), Some(Action::Quit { stop: false }));
        assert_eq!(action(QUIT_STOPPING), Some(Action::Quit { stop: true }));
        assert_eq!(action(CLOSE_TO_TRAY), Some(Action::ToggleCloseToTray));
        assert_eq!(action(START_ON_LOGIN), Some(Action::ToggleStartOnLogin));
        assert_eq!(
            action("tray:start:acme/main"),
            Some(Action::Start(owner("acme", "main")))
        );
        assert_eq!(
            action("tray:stop:my_shop-2/staging"),
            Some(Action::Stop(owner("my_shop-2", "staging")))
        );
        assert_eq!(
            action("tray:mute:acme/main"),
            Some(Action::ToggleMute(owner("acme", "main")))
        );
        for id in [
            "quit",
            "about",
            "tray:",
            "tray:other",
            "tray:start:acme",
            "tray:start:acme/",
            "tray:start:/main",
            "tray:start:acme/main/x",
            "tray:start:../main",
            "tray:start:acme/..",
            "tray:stop:acme/main?x=1",
            "tray:stop:ACME/main",
            "tray:stop:acme/ma in",
            "tray:mute:acme",
            "tray:mute:../x/main",
        ] {
            assert_eq!(action(id), None, "{id}");
        }
    }

    #[test]
    fn every_item_of_the_layout_has_its_action() {
        let snapshot = Snapshot::Projects(parse_projects(SAMPLE).unwrap());
        for id in ids(&layout(&snapshot, ON, Some("x"))) {
            assert!(action(&id).is_some(), "{id}");
        }
    }

    const SAMPLE: &[u8] = br#"[
        {"name":"acme","path":"/p/acme","instances":[
            {"id":"main","db":"acme_main","live":{"status":{"state":"running","pid":3}},"external":null},
            {"id":"staging","db":"s","live":{"status":{"state":"crashed","exit":{}}},"external":null},
            {"id":"test","db":"t","live":null,"external":{"pid":9,"supervisor":null,"http_port":8071}},
            {"id":"new","db":"n"}
        ]},
        {"name":"shop","path":"/p/shop","instances":[
            {"id":"main","db":"m","live":{"status":{"state":"stopping","pid":4}},"external":null},
            {"id":"b","db":"b","live":{"status":{"state":"starting","pid":5}},"external":null}
        ]},
        {"name":"broken","path":"/p/broken","error":"bad project.toml","instances":[]},
        {"name":"empty","path":"/p/empty","instances":[]},
        {"name":"Bad Name","path":"/p","instances":[{"id":"main"}]},
        {"name":"odd","path":"/p","instances":[{"id":"../x"}]}
    ]"#;

    #[test]
    fn reads_the_state_of_every_instance() {
        let projects = parse_projects(SAMPLE).unwrap();
        let names: Vec<_> = projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["acme", "shop", "broken", "empty", "odd"]);
        assert_eq!(
            projects[0].instances,
            [
                ("main".into(), State::Running),
                ("staging".into(), State::Stopped),
                ("test".into(), State::Elsewhere),
                ("new".into(), State::Stopped),
            ]
        );
        assert_eq!(
            projects[1].instances,
            [
                ("main".into(), State::Stopping),
                ("b".into(), State::Starting)
            ]
        );
        assert!(projects[2].broken);
        assert!(projects[4].instances.is_empty());
        assert!(parse_projects(b"{}").is_err());
    }

    #[test]
    fn the_menu_counts_running_instances_and_offers_start_or_stop() {
        let snapshot = Snapshot::Projects(parse_projects(SAMPLE).unwrap());
        assert_eq!(
            snapshot.running(),
            [
                owner("acme", "main"),
                owner("acme", "test"),
                owner("shop", "main"),
                owner("shop", "b"),
            ]
        );
        let entries = layout(&snapshot, OFF, None);
        assert_eq!(entries[0], Entry::Note("4 instances running".into()));
        let acme = entries
            .iter()
            .find_map(|e| match e {
                Entry::Sub { text, entries } if text == "acme (2 running)" => Some(entries),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            ids(acme),
            [
                "tray:stop:acme/main",
                "tray:start:acme/staging",
                "tray:stop:acme/test",
                "tray:start:acme/new",
                "tray:mute:acme/main",
                "tray:mute:acme/staging",
                "tray:mute:acme/new",
            ]
        );
        assert!(entries.contains(&Entry::Note("broken (can't be read)".into())));
        // No submenu for a project without instances.
        assert!(!format!("{entries:?}").contains("empty"));
        // Stopping: shown, nothing to click.
        assert!(format!("{entries:?}").contains("main is stopping…"));
        assert!(entries.contains(&Entry::Check {
            id: CLOSE_TO_TRAY.into(),
            text: "Keep in Tray When Closed".into(),
            checked: false,
        }));
        assert!(entries.contains(&Entry::Check {
            id: START_ON_LOGIN.into(),
            text: "Start OdHive on Login".into(),
            checked: false,
        }));
        let on = layout(&snapshot, ON, None);
        assert!(on.contains(&Entry::Check {
            id: START_ON_LOGIN.into(),
            text: "Start OdHive on Login".into(),
            checked: true,
        }));
    }

    #[test]
    fn each_instance_run_here_has_its_notifications_check() {
        let snapshot = Snapshot::Projects(parse_projects(SAMPLE).unwrap());
        let options = Options {
            muted: BTreeSet::from(["acme/staging".to_owned()]),
            ..OFF
        };
        let entries = layout(&snapshot, options, None);
        let acme = entries
            .iter()
            .find_map(|e| match e {
                Entry::Sub { text, entries } if text.starts_with("acme") => Some(entries),
                _ => None,
            })
            .unwrap();
        let checks: Vec<_> = acme
            .iter()
            .filter_map(|e| match e {
                Entry::Check { text, checked, .. } => Some((text.as_str(), *checked)),
                _ => None,
            })
            .collect();
        // `test` runs in a terminal: its output isn't read.
        assert_eq!(
            checks,
            [
                ("Notifications for main", true),
                ("Notifications for staging", false),
                ("Notifications for new", true),
            ]
        );
        assert_eq!(owner("acme", "main").key(), "acme/main");
        assert_eq!(Owner::parse("acme/main"), Some(owner("acme", "main")));
    }

    #[test]
    fn quit_asks_whether_to_stop_running_instances() {
        let none = layout(&Snapshot::Projects(Vec::new()), OFF, None);
        assert_eq!(none[0], Entry::Note("No instances running".into()));
        assert_eq!(none.last(), Some(&item(QUIT, "Quit OdHive")));

        let snapshot = Snapshot::Projects(parse_projects(SAMPLE).unwrap());
        let Some(Entry::Sub { text, entries }) = layout(&snapshot, OFF, None).pop() else {
            panic!("Quit should ask");
        };
        assert_eq!(text, "Quit OdHive");
        assert_eq!(
            entries,
            [
                item(QUIT_STOPPING, "Stop 4 instances and Quit"),
                item(QUIT, "Quit, Leave them Running"),
            ]
        );

        let one = Snapshot::Projects(vec![Project {
            name: "acme".into(),
            broken: false,
            instances: vec![("main".into(), State::Running)],
        }]);
        let Some(Entry::Sub { entries, .. }) = layout(&one, OFF, None).pop() else {
            panic!("Quit should ask");
        };
        assert_eq!(entries[0], item(QUIT_STOPPING, "Stop 1 instance and Quit"));
        assert_eq!(entries[1], item(QUIT, "Quit, Leave it Running"));
    }

    #[test]
    fn before_and_without_the_service_only_open_and_quit_are_offered() {
        for snapshot in [Snapshot::Starting, Snapshot::Unreachable] {
            let entries = layout(&snapshot, ON, None);
            assert_eq!(ids(&entries), [OPEN, CLOSE_TO_TRAY, QUIT]);
        }
        let entries = layout(&Snapshot::Unreachable, ON, None);
        assert_eq!(
            entries[0],
            Entry::Note("The OdHive service is not answering".into())
        );
    }

    #[test]
    fn problems_are_one_short_plain_line() {
        let entries = layout(
            &Snapshot::Projects(Vec::new()),
            OFF,
            Some("Could not start a/b:\nports  & database taken"),
        );
        assert_eq!(
            entries[1],
            Entry::Note("Could not start a/b: ports && database taken".into())
        );
        let long = "x".repeat(500);
        assert_eq!(plain(&long).chars().count(), MAX_PROBLEM);
        assert_eq!(plain("a&&b"), "a&&&&b");
    }

    #[test]
    fn states_are_read_as_the_service_writes_them() {
        use odhive_core::supervisor::Status;
        for (status, state) in [
            (Status::Starting { pid: 1 }, State::Starting),
            (Status::Running { pid: 1 }, State::Running),
            (Status::Stopping { pid: 1 }, State::Stopping),
            (Status::FailedToStart { error: "x".into() }, State::Stopped),
        ] {
            let body = serde_json::json!([{
                "name": "acme",
                "instances": [{"id": "main", "live": {"status": status}, "external": null}],
            }]);
            let projects = parse_projects(body.to_string().as_bytes()).unwrap();
            assert_eq!(projects[0].instances, [("main".into(), state)]);
        }
    }

    #[test]
    fn counts_read_naturally() {
        assert_eq!(count_text(0), "No instances running");
        assert_eq!(count_text(1), "1 instance running");
        assert_eq!(count_text(12), "12 instances running");
    }

    #[test]
    fn api_paths_use_the_checked_names() {
        assert_eq!(
            owner("acme", "main").path("stop"),
            "/api/v1/projects/acme/instances/main/stop"
        );
    }
}
