//! Native notifications: errors (`ERROR`, `CRITICAL`), tracebacks and
//! crashes of the instances the service runs.
//!
//! A thread asks the service every few seconds which instances it runs
//! (`GET /api/v1/instances`) and reads each one's new log entries from
//! where it stopped (`…/logs?from=`). Entries already in the log when the
//! app starts are not reported. An instance gets at most one notification
//! per [`COOLDOWN`]; entries found meanwhile are counted into the next one
//! ("4 errors in shop/main"). A crash is reported at once. Muted instances
//! (tray, or the notification's Mute button on Linux) are still read but
//! never shown. Clicking a notification opens the instance's logs in the
//! window.
//!
//! Notifications are sent from Rust: the window's pages get no Tauri
//! permission for them.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use odhive_core::logs::parse::Level;
use odhive_core::names::{validate_instance_id, validate_project_name};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tauri::{AppHandle, Runtime};

use crate::http::TIMEOUT;
use crate::service::Up;
use crate::tray::Owner;

/// How often the instances are read.
const POLL: Duration = Duration::from_secs(3);

/// Least time between two notifications about the same instance.
pub const COOLDOWN: Duration = Duration::from_secs(30);

/// Log entries per request.
pub const PAGE: usize = 50;

/// Pages read per instance and round; the rest waits for the next round.
const MAX_PAGES: usize = 20;

/// Longest notification text, in characters.
const MAX_TEXT: usize = 200;

/// Notifications whose click is still awaited (one thread each). Past
/// this, Linux shows them without a click action and macOS skips them.
const MAX_WAITING: usize = 8;

/// Action id of the notification's Mute button.
pub const MUTE: &str = "mute";

/// Action id of a click on the notification.
const DEFAULT: &str = "default";

/// An instance the service runs, as the watcher needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub owner: Owner,
    /// Status `state` as the service writes it (`running`, `crashed`, …).
    pub state: String,
    /// Why it ended, for `crashed` and `failed_to_start`.
    pub ended: Option<String>,
}

// The parts of `GET /api/v1/instances` the watcher uses.
#[derive(Deserialize)]
struct ApiInfo {
    project: String,
    instance: String,
    #[serde(default)]
    supervised: bool,
    status: ApiStatus,
}

#[derive(Deserialize)]
struct ApiStatus {
    state: String,
    #[serde(default)]
    exit: Option<ApiExit>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct ApiExit {
    #[serde(default)]
    code: Option<i32>,
    #[serde(default)]
    signal: Option<i32>,
    #[serde(default)]
    tail: String,
}

/// Reads the instance list. Only instances this service started (their
/// output is captured) are kept, and only with valid names.
pub fn parse_instances(body: &[u8]) -> anyhow::Result<Vec<Seen>> {
    let infos: Vec<ApiInfo> = serde_json::from_slice(body)?;
    Ok(infos
        .into_iter()
        .filter(|i| {
            i.supervised
                && validate_project_name(&i.project).is_ok()
                && validate_instance_id(&i.instance).is_ok()
        })
        .map(|i| {
            let ended = match i.status.state.as_str() {
                "crashed" => Some(exit_text(i.status.exit.as_ref())),
                "failed_to_start" => i.status.error.clone(),
                _ => None,
            };
            Seen {
                owner: Owner {
                    project: i.project,
                    id: i.instance,
                },
                state: i.status.state,
                ended,
            }
        })
        .collect())
}

/// "Exited with code 1: <last output line>".
fn exit_text(exit: Option<&ApiExit>) -> String {
    let Some(exit) = exit else {
        return "It stopped by itself".to_owned();
    };
    let how = match (exit.code, exit.signal) {
        (Some(code), _) => format!("Exited with code {code}"),
        (None, Some(signal)) => format!("Killed by signal {signal}"),
        (None, None) => "It stopped by itself".to_owned(),
    };
    match exit.tail.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(last) => format!("{how}: {}", last.trim()),
        None => how,
    }
}

/// What kind of entry is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Error,
    Critical,
    Traceback,
}

/// A log entry worth a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub kind: Kind,
    /// The exception line, else the message's first line.
    pub text: String,
}

/// A page of log entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub alerts: Vec<Alert>,
    /// Entries in the page.
    pub len: usize,
    /// `from` for the next page.
    pub next: u64,
}

// The parts of a log page the watcher uses.
#[derive(Deserialize)]
struct ApiPage {
    records: Vec<ApiRecord>,
    next: u64,
}

#[derive(Deserialize)]
struct ApiRecord {
    #[serde(default)]
    level: Option<Level>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    exceptions: Vec<String>,
    /// Lines OdHive wrote itself (installs, reloads) are never reported.
    #[serde(default)]
    mark: Option<IgnoredAny>,
}

/// Reads a log page, keeping the entries worth a notification.
pub fn parse_page(body: &[u8]) -> anyhow::Result<Page> {
    let page: ApiPage = serde_json::from_slice(body)?;
    let len = page.records.len();
    let alerts = page.records.into_iter().filter_map(alert).collect();
    Ok(Page {
        alerts,
        len,
        next: page.next,
    })
}

fn alert(record: ApiRecord) -> Option<Alert> {
    if record.mark.is_some() {
        return None;
    }
    let kind = match (record.level, record.exceptions.is_empty()) {
        (Some(Level::Critical), _) => Kind::Critical,
        (_, false) => Kind::Traceback,
        (Some(Level::Error), true) => Kind::Error,
        _ => return None,
    };
    let text = match record.exceptions.last() {
        Some(exception) => exception.clone(),
        None => record.message.lines().next().unwrap_or_default().to_owned(),
    };
    Some(Alert { kind, text })
}

/// A notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub owner: Owner,
    pub title: String,
    pub body: String,
}

/// Where the watcher reads from (the service; a fake in tests).
pub trait Source {
    /// The instances the service runs.
    fn instances(&self) -> anyhow::Result<Vec<Seen>>;
    /// Up to `limit` entries of `owner`'s log from `from`; `None` = only
    /// the newest.
    fn logs(&self, owner: &Owner, from: Option<u64>, limit: usize) -> anyhow::Result<Page>;
}

/// What the watcher knows about one instance.
#[derive(Debug)]
struct Track {
    /// Next log entry to read; `None` = start at the newest.
    cursor: Option<u64>,
    state: String,
    /// Entries found but not reported yet, and the first of them.
    held: usize,
    first: Option<Alert>,
    last_sent: Option<Instant>,
}

/// Turns what the service reports into notifications.
#[derive(Debug, Default)]
pub struct Watcher {
    tracks: BTreeMap<Owner, Track>,
    /// The first round is done: instances seen from now on are new.
    started: bool,
}

impl Watcher {
    /// One round: reads the instances and their new log entries, and
    /// returns the notifications due now.
    pub fn poll(&mut self, source: &impl Source, now: Instant) -> Vec<Note> {
        let Ok(seen) = source.instances() else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        self.tracks
            .retain(|owner, _| seen.iter().any(|s| &s.owner == owner));
        for instance in seen {
            let started = self.started;
            let track = self
                .tracks
                .entry(instance.owner.clone())
                .or_insert_with(|| Track {
                    // Already running when the app started: its old
                    // entries are not news. Started since: read it all.
                    cursor: started.then_some(1),
                    state: if started {
                        String::new()
                    } else {
                        instance.state.clone()
                    },
                    held: 0,
                    first: None,
                    last_sent: None,
                });
            if instance.state != track.state {
                if let Some(ended) = &instance.ended {
                    notes.push(crash_note(&instance, ended));
                }
                track.state = instance.state.clone();
            }
            read_logs(source, &instance.owner, track);
            if track.held > 0 && track.last_sent.is_none_or(|t| now - t >= COOLDOWN) {
                let first = track.first.take().unwrap_or(Alert {
                    kind: Kind::Error,
                    text: String::new(),
                });
                notes.push(error_note(&instance.owner, track.held, &first));
                track.held = 0;
                track.last_sent = Some(now);
            }
        }
        self.started = true;
        notes
    }
}

/// Reads `owner`'s new log entries into `track`.
fn read_logs(source: &impl Source, owner: &Owner, track: &mut Track) {
    let mut restarted = false;
    for _ in 0..MAX_PAGES {
        let Some(from) = track.cursor else {
            if let Ok(page) = source.logs(owner, None, 1) {
                track.cursor = Some(page.next);
            }
            return;
        };
        // A page too large for one answer (huge tracebacks): one at a time.
        let read = source
            .logs(owner, Some(from), PAGE)
            .or_else(|_| source.logs(owner, Some(from), 1));
        let Ok(page) = read else {
            return;
        };
        // A new log (the instance was started again): from its start.
        if page.next < from {
            if restarted {
                return;
            }
            restarted = true;
            track.cursor = Some(1);
            continue;
        }
        for alert in page.alerts {
            track.held += 1;
            track.first.get_or_insert(alert);
        }
        track.cursor = Some(page.next);
        if page.len < PAGE {
            return;
        }
    }
}

fn crash_note(instance: &Seen, ended: &str) -> Note {
    let key = instance.owner.key();
    let title = if instance.state == "failed_to_start" {
        format!("{key} could not start")
    } else {
        format!("{key} crashed")
    };
    Note {
        owner: instance.owner.clone(),
        title,
        body: plain(ended),
    }
}

fn error_note(owner: &Owner, count: usize, first: &Alert) -> Note {
    let key = owner.key();
    let title = if count > 1 {
        format!("{count} errors in {key}")
    } else {
        match first.kind {
            Kind::Error => format!("Error in {key}"),
            Kind::Critical => format!("Critical error in {key}"),
            Kind::Traceback => format!("Traceback in {key}"),
        }
    };
    Note {
        owner: owner.clone(),
        title,
        body: plain(&first.text),
    }
}

/// `text` on one line, at most [`MAX_TEXT`] characters.
pub fn plain(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_TEXT {
        return line;
    }
    let mut short: String = line.chars().take(MAX_TEXT - 1).collect();
    short.push('…');
    short
}

/// `text` safe as a Linux notification body, which may be read as markup.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The service, read through the API.
struct Service<'a>(&'a Up);

impl Source for Service<'_> {
    fn instances(&self) -> anyhow::Result<Vec<Seen>> {
        let reply = self.0.call("GET", "/api/v1/instances", TIMEOUT)?;
        if !reply.is_success() {
            anyhow::bail!("answered {}", reply.status);
        }
        parse_instances(&reply.body)
    }

    fn logs(&self, owner: &Owner, from: Option<u64>, limit: usize) -> anyhow::Result<Page> {
        let query = match from {
            Some(from) => format!("from={from}&limit={limit}"),
            None => format!("limit={limit}"),
        };
        let reply = self
            .0
            .call("GET", &format!("{}?{query}", owner.path("logs")), TIMEOUT)?;
        if !reply.is_success() {
            anyhow::bail!("answered {}", reply.status);
        }
        parse_page(&reply.body)
    }
}

/// Watches the service until the app ends.
pub fn watch<R: Runtime>(app: AppHandle<R>, up: Up) {
    #[cfg(target_os = "macos")]
    set_application(&app);
    std::thread::spawn(move || {
        let mut watcher = Watcher::default();
        loop {
            for note in watcher.poll(&Service(&up), Instant::now()) {
                if !crate::muted(&app, &note.owner) {
                    show(&app, up.state.port, note);
                }
            }
            std::thread::sleep(POLL);
        }
    });
}

/// Notification Center shows notifications of a known app: OdHive once
/// bundled, Terminal for a development build.
#[cfg(target_os = "macos")]
fn set_application<R: Runtime>(app: &AppHandle<R>) {
    let id = if cfg!(debug_assertions) {
        "com.apple.Terminal".to_owned()
    } else {
        app.config().identifier.clone()
    };
    if let Err(e) = notify_rust::set_application(&id) {
        eprintln!("odhive-desktop: notifications may not show: {e}");
    }
}

static WAITING: AtomicUsize = AtomicUsize::new(0);

/// Shows `note`; a click opens the instance's logs.
fn show<R: Runtime>(app: &AppHandle<R>, port: u16, note: Note) {
    let mut notification = notify_rust::Notification::new();
    notification.summary(&note.title);
    #[cfg(target_os = "linux")]
    notification
        .body(&escape_markup(&note.body))
        .appname("OdHive")
        .action(DEFAULT, "Show Logs")
        .action(MUTE, "Mute");
    #[cfg(not(target_os = "linux"))]
    notification.body(&note.body);

    if WAITING.fetch_add(1, Ordering::SeqCst) >= MAX_WAITING {
        WAITING.fetch_sub(1, Ordering::SeqCst);
        // On macOS a notification is only sent while its click is awaited.
        if cfg!(target_os = "macos") {
            eprintln!("odhive-desktop: notification skipped: {}", note.title);
        } else if let Err(e) = notification.show() {
            eprintln!("odhive-desktop: could not show a notification: {e}");
        }
        return;
    }
    let app = app.clone();
    // The handle stays on the thread that showed it (it isn't `Send`).
    std::thread::spawn(move || {
        match notification.show() {
            Ok(handle) => handle.wait_for_action(|action| match action {
                DEFAULT => crate::open_logs(&app, port, &note.owner),
                MUTE => crate::set_muted(&app, &note.owner, true),
                _ => {}
            }),
            Err(e) => eprintln!("odhive-desktop: could not show a notification: {e}"),
        }
        WAITING.fetch_sub(1, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    fn owner(project: &str, id: &str) -> Owner {
        Owner {
            project: project.to_owned(),
            id: id.to_owned(),
        }
    }

    fn seen(project: &str, id: &str, state: &str) -> Seen {
        Seen {
            owner: owner(project, id),
            state: state.to_owned(),
            ended: None,
        }
    }

    fn error(text: &str) -> Alert {
        Alert {
            kind: Kind::Error,
            text: text.to_owned(),
        }
    }

    /// A service whose logs are lists of alerts (`None` = a quiet entry).
    #[derive(Default)]
    struct Fake {
        instances: RefCell<Vec<Seen>>,
        logs: RefCell<HashMap<Owner, Vec<Option<Alert>>>>,
        down: RefCell<bool>,
    }

    impl Fake {
        fn log(&self, owner: &Owner, entries: impl IntoIterator<Item = Option<Alert>>) {
            self.logs
                .borrow_mut()
                .entry(owner.clone())
                .or_default()
                .extend(entries);
        }
    }

    impl Source for Fake {
        fn instances(&self) -> anyhow::Result<Vec<Seen>> {
            if *self.down.borrow() {
                anyhow::bail!("down");
            }
            Ok(self.instances.borrow().clone())
        }

        fn logs(&self, owner: &Owner, from: Option<u64>, limit: usize) -> anyhow::Result<Page> {
            let logs = self.logs.borrow();
            let entries = logs.get(owner).map(Vec::as_slice).unwrap_or_default();
            let end = entries.len() as u64 + 1;
            let from = from.unwrap_or(end.saturating_sub(limit as u64).max(1));
            let start = usize::try_from(from - 1).unwrap().min(entries.len());
            let page: Vec<_> = entries[start..].iter().take(limit).collect();
            Ok(Page {
                alerts: page.iter().filter_map(|a| (*a).clone()).collect(),
                len: page.len(),
                next: from.min(end) + page.len() as u64,
            })
        }
    }

    #[test]
    fn old_entries_are_not_news_and_new_errors_are_reported() {
        let fake = Fake::default();
        let shop = owner("shop", "main");
        fake.instances
            .borrow_mut()
            .push(seen("shop", "main", "running"));
        fake.log(&shop, [Some(error("old")), None]);
        let mut watcher = Watcher::default();
        let t = Instant::now();
        assert_eq!(watcher.poll(&fake, t), vec![]);

        fake.log(&shop, [None, Some(error("boom\nmore")), None]);
        let notes = watcher.poll(&fake, t + POLL);
        assert_eq!(
            notes,
            vec![Note {
                owner: shop.clone(),
                title: "Error in shop/main".into(),
                body: "boom more".into(),
            }]
        );
        assert_eq!(watcher.poll(&fake, t + 2 * POLL), vec![]);
    }

    #[test]
    fn bursts_are_counted_into_one_notification_per_cooldown() {
        let fake = Fake::default();
        let shop = owner("shop", "main");
        fake.instances
            .borrow_mut()
            .push(seen("shop", "main", "running"));
        let mut watcher = Watcher::default();
        let t = Instant::now();
        watcher.poll(&fake, t);

        // More than one page at once.
        let burst = (0..PAGE + 3).map(|i| Some(error(&format!("e{i}"))));
        fake.log(&shop, burst);
        let notes = watcher.poll(&fake, t + POLL);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, format!("{} errors in shop/main", PAGE + 3));
        assert_eq!(notes[0].body, "e0");

        // Within the cooldown: held back, then counted.
        fake.log(&shop, [Some(error("a")), Some(error("b"))]);
        assert_eq!(watcher.poll(&fake, t + 2 * POLL), vec![]);
        fake.log(&shop, [Some(error("c"))]);
        assert_eq!(watcher.poll(&fake, t + 3 * POLL), vec![]);
        let notes = watcher.poll(&fake, t + POLL + COOLDOWN);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, "3 errors in shop/main");
        assert_eq!(notes[0].body, "a");
    }

    #[test]
    fn a_crash_is_reported_at_once_but_not_one_seen_at_start() {
        let fake = Fake::default();
        let mut gone = seen("crm", "test", "crashed");
        gone.ended = Some("Exited with code 1".into());
        fake.instances.borrow_mut().push(gone);
        fake.instances
            .borrow_mut()
            .push(seen("shop", "main", "running"));
        let mut watcher = Watcher::default();
        let t = Instant::now();
        assert_eq!(watcher.poll(&fake, t), vec![]);

        let shop = owner("shop", "main");
        fake.log(&shop, [Some(error("first"))]);
        assert_eq!(watcher.poll(&fake, t + POLL).len(), 1);

        // Crashes right after an error: not held back by the cooldown.
        fake.instances.borrow_mut()[1] = Seen {
            owner: shop.clone(),
            state: "crashed".into(),
            ended: Some("Killed by signal 9".into()),
        };
        let notes = watcher.poll(&fake, t + 2 * POLL);
        assert_eq!(
            notes,
            vec![Note {
                owner: shop,
                title: "shop/main crashed".into(),
                body: "Killed by signal 9".into(),
            }]
        );
        assert_eq!(watcher.poll(&fake, t + 3 * POLL), vec![]);
    }

    #[test]
    fn instances_started_later_are_read_from_their_first_entry() {
        let fake = Fake::default();
        let mut watcher = Watcher::default();
        let t = Instant::now();
        watcher.poll(&fake, t);

        // Started and failed between two rounds.
        let mut new = seen("shop", "main", "failed_to_start");
        new.ended = Some("could not spawn odoo-bin".into());
        fake.instances.borrow_mut().push(new);
        let shop = owner("shop", "main");
        let traceback = Alert {
            kind: Kind::Traceback,
            text: "ImportError: x".into(),
        };
        fake.log(&shop, [None, Some(traceback)]);
        let notes = watcher.poll(&fake, t + POLL);
        let titles: Vec<_> = notes.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(
            titles,
            ["shop/main could not start", "Traceback in shop/main"]
        );
    }

    #[test]
    fn a_new_log_after_a_restart_is_read_from_its_start() {
        let fake = Fake::default();
        let shop = owner("shop", "main");
        fake.instances
            .borrow_mut()
            .push(seen("shop", "main", "running"));
        fake.log(&shop, (0..10).map(|_| None));
        let mut watcher = Watcher::default();
        let t = Instant::now();
        watcher.poll(&fake, t);

        // Stopped and started again between two rounds: a shorter log.
        fake.logs.borrow_mut().insert(
            shop.clone(),
            vec![
                None,
                Some(Alert {
                    kind: Kind::Critical,
                    text: "Failed to initialize database `x`.".into(),
                }),
            ],
        );
        let notes = watcher.poll(&fake, t + POLL);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, "Critical error in shop/main");
    }

    #[test]
    fn an_unreachable_service_changes_nothing() {
        let fake = Fake::default();
        let shop = owner("shop", "main");
        fake.instances
            .borrow_mut()
            .push(seen("shop", "main", "running"));
        let mut watcher = Watcher::default();
        let t = Instant::now();
        watcher.poll(&fake, t);
        *fake.down.borrow_mut() = true;
        fake.log(&shop, [Some(error("while down"))]);
        assert_eq!(watcher.poll(&fake, t + POLL), vec![]);
        *fake.down.borrow_mut() = false;
        assert_eq!(watcher.poll(&fake, t + 2 * POLL).len(), 1);
    }

    #[test]
    fn reads_instances_as_the_service_writes_them() {
        let body = br#"[
            {"project":"shop","instance":"main","http_port":8069,"supervised":true,
             "port_retried":false,"port_changes":[],"status":{"state":"running","pid":4}},
            {"project":"shop","instance":"old","supervised":true,"port_retried":false,
             "port_changes":[],"status":{"state":"crashed","exit":{"code":1,"signal":null,
             "port_in_use":false,"tail":"line\nImportError: No module named x\n\n"}}},
            {"project":"shop","instance":"k","supervised":true,"status":{"state":"crashed",
             "exit":{"code":null,"signal":9,"port_in_use":false,"tail":""}}},
            {"project":"shop","instance":"f","supervised":true,
             "status":{"state":"failed_to_start","error":"no python"}},
            {"project":"crm","instance":"main","supervised":false,"status":{"state":"running","pid":5}},
            {"project":"../x","instance":"main","supervised":true,"status":{"state":"running","pid":6}}
        ]"#;
        let seen = parse_instances(body).unwrap();
        let got: Vec<_> = seen
            .iter()
            .map(|s| (s.owner.key(), s.state.as_str(), s.ended.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("shop/main".to_owned(), "running", None),
                (
                    "shop/old".to_owned(),
                    "crashed",
                    Some("Exited with code 1: ImportError: No module named x")
                ),
                ("shop/k".to_owned(), "crashed", Some("Killed by signal 9")),
                ("shop/f".to_owned(), "failed_to_start", Some("no python")),
            ]
        );
    }

    #[test]
    fn reports_errors_criticals_and_tracebacks_only() {
        let body = br#"{"skipped":0,"next":9,"records":[
            {"seq":1,"timestamp":"t","pid":1,"level":"info","db":null,"logger":"a","message":"hi","locations":[],"exceptions":[],"truncated":false},
            {"seq":2,"level":"warning","message":"careful","locations":[],"exceptions":[],"truncated":false},
            {"seq":3,"level":"error","message":"bad thing\nmore","locations":[],"exceptions":[],"truncated":false},
            {"seq":4,"level":"critical","message":"Failed","locations":[],"exceptions":["E: 1"],"truncated":false},
            {"seq":5,"level":"warning","message":"w","locations":[],"exceptions":["KeyError: 'a'","ValueError: b"],"truncated":false},
            {"seq":6,"message":"Traceback (most recent call last):","locations":[],"exceptions":["SyntaxError: x"],"truncated":false},
            {"seq":7,"level":"error","message":"install failed","locations":[],"exceptions":[],"truncated":false,
             "mark":{"at":"t","kind":"install_failed","package":"x"}},
            {"seq":8,"level":"debug","message":"d","locations":[],"exceptions":[],"truncated":false}
        ]}"#;
        let page = parse_page(body).unwrap();
        assert_eq!((page.len, page.next), (8, 9));
        let got: Vec<_> = page
            .alerts
            .iter()
            .map(|a| (a.kind, a.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (Kind::Error, "bad thing"),
                (Kind::Critical, "E: 1"),
                (Kind::Traceback, "ValueError: b"),
                (Kind::Traceback, "SyntaxError: x"),
            ]
        );
    }

    #[test]
    fn reads_what_the_service_types_serialize_to() {
        use odhive_core::logs::parse::parse_all;
        use odhive_core::logs::store::Record;
        use odhive_core::supervisor::{ExitInfo, Status};

        let crashed = Status::Crashed {
            exit: ExitInfo {
                code: Some(3),
                signal: None,
                port_in_use: false,
                tail: "boom".into(),
            },
        };
        let body = serde_json::json!([
            {"project": "shop", "instance": "main", "supervised": true, "status": crashed},
            {"project": "shop", "instance": "f", "supervised": true,
             "status": Status::FailedToStart { error: "no venv".into() }},
        ]);
        let seen = parse_instances(body.to_string().as_bytes()).unwrap();
        assert_eq!(seen[0].ended.as_deref(), Some("Exited with code 3: boom"));
        assert_eq!(seen[1].state, "failed_to_start");

        let log = "2026-11-22 06:27:41,016 6340 INFO demo odoo.modules: loaded\n\
                   2026-11-22 06:27:42,016 6340 ERROR demo odoo.http: Exception during request\n\
                   Traceback (most recent call last):\n  File \"/o/http.py\", line 1, in f\n\
                   KeyError: 'partner'\n";
        let records: Vec<Record> = parse_all(log)
            .into_iter()
            .zip(1..)
            .map(|(entry, seq)| Record {
                seq,
                entry,
                mark: None,
            })
            .collect();
        let body = serde_json::json!({"records": records, "skipped": 0, "next": 3});
        let page = parse_page(body.to_string().as_bytes()).unwrap();
        assert_eq!(
            page.alerts,
            [Alert {
                kind: Kind::Traceback,
                text: "KeyError: 'partner'".into(),
            }]
        );
    }

    #[test]
    fn texts_are_one_short_line_and_never_markup() {
        assert_eq!(plain("  a\n\tb  "), "a b");
        let long = plain(&"x".repeat(500));
        assert_eq!(long.chars().count(), MAX_TEXT);
        assert!(long.ends_with('…'));
        assert_eq!(
            escape_markup("<a href=\"x\">&</a>"),
            "&lt;a href=\"x\"&gt;&amp;&lt;/a&gt;"
        );
    }
}
