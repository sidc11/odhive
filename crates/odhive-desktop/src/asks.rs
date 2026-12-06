//! Native notifications for the questions AI tools ask the developer
//! through `odhive mcp` when they can't show a form themselves.
//!
//! A thread reads the waiting questions every few seconds
//! (`GET /api/v1/mcp/confirmations`) and shows a notification for each one
//! it hasn't seen yet, also those already waiting when the app starts. The
//! notification only tells: it has no Allow button. Clicking it shows the
//! window, where OdHive's prompt asks Allow / Deny. Nothing is answered
//! from here, so a question is never allowed by a stray click.
//!
//! The text comes from the service, which already cleaned what the AI tool
//! sent; it is cut to one short line again and escaped for Linux
//! notification markup.

use std::collections::BTreeSet;
use std::time::Duration;

use odhive_core::mcp::ask::is_ask_id;
use serde::Deserialize;
use tauri::{AppHandle, Runtime};

use crate::http::TIMEOUT;
use crate::notify::{escape_markup, plain};
use crate::service::Up;

/// How often the questions are read (each one waits 120 s at most).
const POLL: Duration = Duration::from_secs(3);

/// Most details named in a notification body.
const MAX_DETAILS: usize = 4;

/// Longest text of the details in a notification body, in characters.
const MAX_DETAILS_TEXT: usize = 140;

/// Action id of a click on the notification.
const DEFAULT: &str = "default";

/// A waiting question, as the notification needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    pub client: String,
    pub title: String,
    pub deletes: bool,
    /// `name: value`, in the tool's order.
    pub details: Vec<(String, String)>,
}

// The parts of an `Ask` the notification uses.
#[derive(Deserialize)]
struct ApiAsk {
    id: String,
    client: String,
    title: String,
    #[serde(default)]
    deletes: bool,
    #[serde(default)]
    details: Vec<ApiDetail>,
    state: String,
}

#[derive(Deserialize)]
struct ApiDetail {
    name: String,
    value: String,
}

/// Reads the list of questions, keeping the waiting ones with a valid id.
pub fn parse_questions(body: &[u8]) -> anyhow::Result<Vec<Question>> {
    let asks: Vec<ApiAsk> = serde_json::from_slice(body)?;
    Ok(asks
        .into_iter()
        .filter(|a| a.state == "waiting" && is_ask_id(&a.id))
        .map(|a| Question {
            id: a.id,
            client: a.client,
            title: a.title,
            deletes: a.deletes,
            details: a.details.into_iter().map(|d| (d.name, d.value)).collect(),
        })
        .collect())
}

/// A notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub title: String,
    pub body: String,
}

/// The notification for `question`.
pub fn note(question: &Question) -> Note {
    let title = plain(&format!(
        "{} asks OdHive to: {}",
        question.client, question.title
    ));
    let mut parts: Vec<String> = question
        .details
        .iter()
        .take(MAX_DETAILS)
        .map(|(name, value)| format!("{name}: {value}"))
        .collect();
    if question.details.len() > MAX_DETAILS {
        parts.push("…".to_owned());
    }
    let mut body = String::new();
    // First, so a long list of details never cuts it off.
    if question.deletes {
        body.push_str("This deletes data. ");
    }
    let details = cut(&parts.join(", "), MAX_DETAILS_TEXT);
    if !details.is_empty() {
        body.push_str(&details);
        body.push_str(". ");
    }
    body.push_str("Allow or deny it in OdHive.");
    Note {
        title,
        body: plain(&body),
    }
}

/// `text` on one line, at most `max` characters.
fn cut(text: &str, max: usize) -> String {
    let line = plain(text);
    if line.chars().count() <= max {
        return line;
    }
    let mut short: String = line.chars().take(max - 1).collect();
    short.push('…');
    short
}

/// Turns the waiting questions into notifications, once per question.
#[derive(Debug, Default)]
pub struct Watcher {
    /// Ids already notified that are still waiting.
    seen: BTreeSet<String>,
}

impl Watcher {
    /// One round: the notifications due for `waiting` (`None` = the list
    /// could not be read, nothing changes).
    pub fn poll(&mut self, waiting: Option<Vec<Question>>) -> Vec<Note> {
        let Some(waiting) = waiting else {
            return Vec::new();
        };
        self.seen.retain(|id| waiting.iter().any(|q| &q.id == id));
        waiting
            .iter()
            .filter(|q| self.seen.insert(q.id.clone()))
            .map(note)
            .collect()
    }
}

/// The waiting questions, read through the API.
fn read(up: &Up) -> anyhow::Result<Vec<Question>> {
    let reply = up.call("GET", "/api/v1/mcp/confirmations", TIMEOUT)?;
    if !reply.is_success() {
        anyhow::bail!("answered {}", reply.status);
    }
    parse_questions(&reply.body)
}

/// Watches the questions until the app ends.
pub fn watch<R: Runtime>(app: AppHandle<R>, up: Up) {
    std::thread::spawn(move || {
        let mut watcher = Watcher::default();
        loop {
            for note in watcher.poll(read(&up).ok()) {
                show(&app, note);
            }
            std::thread::sleep(POLL);
        }
    });
}

/// Shows `note`; a click shows the window with OdHive's prompt.
fn show<R: Runtime>(app: &AppHandle<R>, note: Note) {
    let mut notification = notify_rust::Notification::new();
    notification
        .summary(&note.title)
        .body(&escape_markup(&note.body))
        .appname("OdHive")
        .action(DEFAULT, "Open OdHive");
    let app = app.clone();
    // The handle stays on the thread that showed it (it isn't `Send`).
    std::thread::spawn(move || match notification.show() {
        Ok(handle) => handle.wait_for_action(|action| {
            if action == DEFAULT {
                crate::show_window(&app);
            }
        }),
        Err(e) => eprintln!("odhive-desktop: could not show a notification: {e}"),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(id: &str) -> Question {
        Question {
            id: id.to_owned(),
            client: "claude-code".into(),
            title: "Start an instance".into(),
            deletes: false,
            details: vec![
                ("project".into(), "shop".into()),
                ("instance".into(), "main".into()),
            ],
        }
    }

    fn id(n: u8) -> String {
        format!("{n:032x}")
    }

    #[test]
    fn each_waiting_question_is_notified_once() {
        let mut watcher = Watcher::default();
        // Waiting when the app starts: still news.
        let notes = watcher.poll(Some(vec![question(&id(1))]));
        assert_eq!(
            notes,
            vec![Note {
                title: "claude-code asks OdHive to: Start an instance".into(),
                body: "project: shop, instance: main. Allow or deny it in OdHive.".into(),
            }]
        );
        assert_eq!(watcher.poll(Some(vec![question(&id(1))])), vec![]);
        // Unreadable list: nothing forgotten, nothing shown.
        assert_eq!(watcher.poll(None), vec![]);
        assert_eq!(
            watcher
                .poll(Some(vec![question(&id(1)), question(&id(2))]))
                .len(),
            1
        );
        // Answered, then a new one.
        assert_eq!(watcher.poll(Some(vec![question(&id(2))])), vec![]);
        assert_eq!(watcher.poll(Some(vec![question(&id(3))])).len(), 1);
    }

    #[test]
    fn deleting_questions_say_so_and_long_ones_are_cut() {
        let mut q = question(&id(1));
        q.title = "Delete a database".into();
        q.deletes = true;
        q.details = (0..6).map(|i| (format!("a{i}"), "x".repeat(60))).collect();
        let n = note(&q);
        assert!(n.body.contains("This deletes data."), "{}", n.body);
        assert!(!n.body.contains("a4:"));
        assert!(n.body.chars().count() <= 200);
        assert!(n.body.starts_with("This deletes data. a0: x"), "{}", n.body);
        assert!(
            n.body.ends_with("…. Allow or deny it in OdHive."),
            "{}",
            n.body
        );

        let mut q = question(&id(1));
        q.details.clear();
        q.client = "x\n\n<b>y</b>".into();
        let n = note(&q);
        assert_eq!(n.body, "Allow or deny it in OdHive.");
        assert_eq!(n.title, "x <b>y</b> asks OdHive to: Start an instance");
        assert_eq!(
            escape_markup(&n.title),
            "x &lt;b&gt;y&lt;/b&gt; asks OdHive to: Start an instance"
        );
    }

    #[test]
    fn reads_waiting_questions_as_the_service_writes_them() {
        use odhive_core::mcp::ask::Asks;
        use serde_json::json;
        use std::time::Instant;

        let mut asks = Asks::default();
        let now = Instant::now();
        let open = asks
            .open(
                now,
                "claude-code",
                "start_instance",
                Some(&json!({"project": "shop", "instance": "main"})),
            )
            .unwrap();
        let other = asks
            .open(
                now,
                "cursor",
                "delete_snapshot",
                Some(&json!({"project": "shop", "snapshot": "s1"})),
            )
            .unwrap();
        let done = asks.answer(now, &other.id, false).unwrap();
        let mut list = serde_json::to_value(asks.waiting(now)).unwrap();
        // A finished one and a bad id are left out.
        let done = serde_json::to_value(done).unwrap();
        let mut bad = list[0].clone();
        bad["id"] = json!("../x");
        list.as_array_mut().unwrap().extend([done, bad]);

        let got = parse_questions(list.to_string().as_bytes()).unwrap();
        assert_eq!(
            got,
            vec![Question {
                id: open.id,
                client: "claude-code".into(),
                title: "Start an instance".into(),
                deletes: false,
                details: vec![
                    ("project".into(), "shop".into()),
                    ("instance".into(), "main".into()),
                ],
            }]
        );
        assert!(parse_questions(b"{}").is_err());
    }
}
