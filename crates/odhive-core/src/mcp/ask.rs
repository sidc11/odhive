//! Confirmations that wait for the developer in OdHive itself: the desktop
//! route of [`super::confirm_route`], for AI tools that can't show a form
//! (no MCP elicitation).
//!
//! `odhive mcp` opens an ask with the tool and the arguments it was given
//! ([`Asks::open`]); the service keeps it in memory only, the OdHive UI
//! lists the waiting ones ([`Asks::waiting`]) and the developer allows or
//! denies each ([`Asks::answer`]). `odhive mcp` reads the state
//! ([`Asks::get`]) until it is decided, and withdraws the ask when the AI
//! tool cancels or the time is up ([`Asks::withdraw`]). An ask nobody
//! answers within [`CONFIRM_TIMEOUT_SECS`] expires: a "no".
//!
//! Everything shown to the developer comes from OdHive or is cleaned here:
//! the tool must exist and its arguments must pass the same checks as the
//! call itself ([`call::request`]), the client name goes through
//! [`client_label`] and each argument through [`call::confirm_details`].
//! Ids are random (16 bytes, hex), so one AI tool can't read or withdraw
//! another's ask by guessing.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use super::call::{self, ArgError};
use super::{CONFIRM_TIMEOUT_SECS, McpLevel, client_label};

/// Most asks waiting at once; more are refused until one is decided.
pub const MAX_WAITING: usize = 16;

/// How long a decided, expired or withdrawn ask stays readable.
pub const KEEP_FINISHED: Duration = Duration::from_secs(60);

/// Random bytes in an ask's id.
const ID_BYTES: usize = 16;

/// Where an ask stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AskState {
    /// Waiting for the developer.
    Waiting,
    /// The developer allowed it; the call runs once.
    Allowed,
    /// The developer denied it.
    Denied,
    /// Nobody answered in time: a no.
    Expired,
    /// The AI tool gave up waiting (cancelled, or its time ran out).
    Withdrawn,
}

impl AskState {
    /// Lowercase name, as in the API.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Withdrawn => "withdrawn",
        }
    }
}

/// One argument of the call, as the developer is shown it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AskDetail {
    /// Argument name.
    pub name: String,
    /// Its value, cleaned and cut to 200 characters.
    pub value: String,
}

/// A confirmation, as the UI and `odhive mcp` see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Ask {
    /// Random id (32 hex digits).
    pub id: String,
    /// The AI tool that asks (its cleaned `clientInfo.name`).
    pub client: String,
    /// Tool name.
    pub tool: String,
    /// What the tool does, in words.
    pub title: String,
    /// The tool's level: `run`, `change` or `delete`.
    pub level: String,
    /// The tool deletes data.
    pub deletes: bool,
    /// The arguments the AI tool gave.
    pub details: Vec<AskDetail>,
    /// Where it stands.
    pub state: AskState,
    /// Seconds left to answer; 0 once it is no longer waiting.
    pub expires_in_secs: u64,
}

/// Why an ask can't be opened or answered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AskError {
    #[error("no such MCP tool")]
    UnknownTool,
    #[error("{0}")]
    Arguments(#[from] ArgError),
    #[error("too many confirmations are waiting; answer or let them expire first")]
    TooMany,
    #[error("no such confirmation")]
    NotFound,
    #[error("this confirmation is no longer waiting (it is {})", .0.as_str())]
    NotWaiting(AskState),
    #[error("system random source: {0}")]
    Random(String),
}

#[derive(Debug)]
struct Entry {
    ask: Ask,
    deadline: Instant,
    /// When it stopped waiting.
    finished: Option<Instant>,
}

/// The asks of one service, in the order they were opened.
#[derive(Debug)]
pub struct Asks {
    entries: Vec<Entry>,
    timeout: Duration,
}

impl Default for Asks {
    fn default() -> Self {
        Self::with_timeout(Duration::from_secs(CONFIRM_TIMEOUT_SECS))
    }
}

impl Asks {
    /// A store whose asks expire after `timeout` (tests).
    #[must_use]
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            entries: Vec::new(),
            timeout,
        }
    }

    /// Opens an ask for `tool` called with `arguments` by `client`. The tool
    /// must exist and the arguments must be ones the call accepts.
    ///
    /// # Errors
    /// [`AskError::UnknownTool`], [`AskError::Arguments`],
    /// [`AskError::TooMany`], [`AskError::Random`].
    pub fn open(
        &mut self,
        now: Instant,
        client: &str,
        tool: &str,
        arguments: Option<&Value>,
    ) -> Result<Ask, AskError> {
        self.tidy(now);
        let (tool, spec) = call::offered_spec(tool).ok_or(AskError::UnknownTool)?;
        if tool.level == McpLevel::Read {
            // Read tools never ask.
            return Err(AskError::UnknownTool);
        }
        call::request(tool, spec, arguments)?;
        let waiting = self
            .entries
            .iter()
            .filter(|e| e.ask.state == AskState::Waiting)
            .count();
        if waiting >= MAX_WAITING {
            return Err(AskError::TooMany);
        }
        let ask = Ask {
            id: new_id()?,
            client: client_label(client),
            tool: tool.name.to_owned(),
            title: spec.title.to_owned(),
            level: tool.level.as_str().to_owned(),
            deletes: tool.level == McpLevel::Delete,
            details: call::confirm_details(spec, arguments)
                .into_iter()
                .map(|(name, value)| AskDetail {
                    name: name.to_owned(),
                    value,
                })
                .collect(),
            state: AskState::Waiting,
            expires_in_secs: self.timeout.as_secs(),
        };
        self.entries.push(Entry {
            ask: ask.clone(),
            deadline: now + self.timeout,
            finished: None,
        });
        Ok(ask)
    }

    /// The asks still waiting, oldest first.
    pub fn waiting(&mut self, now: Instant) -> Vec<Ask> {
        self.tidy(now);
        self.entries
            .iter()
            .filter(|e| e.ask.state == AskState::Waiting)
            .map(|e| shown(e, now))
            .collect()
    }

    /// One ask, while it is kept.
    pub fn get(&mut self, now: Instant, id: &str) -> Option<Ask> {
        self.tidy(now);
        self.entries
            .iter()
            .find(|e| e.ask.id == id)
            .map(|e| shown(e, now))
    }

    /// The developer's answer.
    ///
    /// # Errors
    /// [`AskError::NotFound`]; [`AskError::NotWaiting`] once decided,
    /// expired or withdrawn.
    pub fn answer(&mut self, now: Instant, id: &str, allow: bool) -> Result<Ask, AskError> {
        let state = if allow {
            AskState::Allowed
        } else {
            AskState::Denied
        };
        self.finish(now, id, state)
    }

    /// The AI tool stops waiting.
    ///
    /// # Errors
    /// As [`Asks::answer`].
    pub fn withdraw(&mut self, now: Instant, id: &str) -> Result<Ask, AskError> {
        self.finish(now, id, AskState::Withdrawn)
    }

    /// Denies every waiting ask at once (**Disconnect all**); how many.
    pub fn deny_all(&mut self, now: Instant) -> usize {
        self.tidy(now);
        let mut n = 0;
        for e in &mut self.entries {
            if e.ask.state == AskState::Waiting {
                e.ask.state = AskState::Denied;
                e.finished = Some(now);
                n += 1;
            }
        }
        n
    }

    fn finish(&mut self, now: Instant, id: &str, state: AskState) -> Result<Ask, AskError> {
        self.tidy(now);
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.ask.id == id)
            .ok_or(AskError::NotFound)?;
        if entry.ask.state != AskState::Waiting {
            return Err(AskError::NotWaiting(entry.ask.state));
        }
        entry.ask.state = state;
        entry.finished = Some(now);
        Ok(shown(entry, now))
    }

    /// Expires asks past their deadline and forgets finished ones after
    /// [`KEEP_FINISHED`].
    fn tidy(&mut self, now: Instant) {
        for e in &mut self.entries {
            if e.ask.state == AskState::Waiting && now >= e.deadline {
                e.ask.state = AskState::Expired;
                e.finished = Some(e.deadline);
            }
        }
        self.entries.retain(|e| {
            e.finished
                .is_none_or(|t| now.saturating_duration_since(t) < KEEP_FINISHED)
        });
    }
}

fn shown(entry: &Entry, now: Instant) -> Ask {
    let mut ask = entry.ask.clone();
    ask.expires_in_secs = if ask.state == AskState::Waiting {
        // Rounded up: "0 s left" only once it has expired.
        let left = entry.deadline.saturating_duration_since(now);
        left.as_secs() + u64::from(left.subsec_nanos() > 0)
    } else {
        0
    };
    ask
}

fn new_id() -> Result<String, AskError> {
    let mut b = [0u8; ID_BYTES];
    getrandom::fill(&mut b).map_err(|e| AskError::Random(e.to_string()))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Whether `id` looks like an ask's id (32 lowercase hex digits).
#[must_use]
pub fn is_ask_id(id: &str) -> bool {
    id.len() == ID_BYTES * 2 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn drop_args() -> Value {
        json!({"project": "shop", "database": "shop_main"})
    }

    #[test]
    fn an_ask_shows_cleaned_facts_from_odhive() {
        let mut asks = Asks::default();
        let now = Instant::now();
        let ask = asks
            .open(
                now,
                "claude\u{202e}  code",
                "delete_database",
                Some(&json!({"project": "shop", "database": "shop_main", "snapshot": true})),
            )
            .expect("open");
        assert!(is_ask_id(&ask.id), "{}", ask.id);
        assert_eq!(ask.client, "claude code");
        assert_eq!(ask.tool, "delete_database");
        assert_eq!(ask.level, "delete");
        assert!(ask.deletes);
        assert_eq!(ask.state, AskState::Waiting);
        assert_eq!(ask.expires_in_secs, CONFIRM_TIMEOUT_SECS);
        assert_eq!(
            ask.details,
            vec![
                AskDetail {
                    name: "project".into(),
                    value: "shop".into()
                },
                AskDetail {
                    name: "database".into(),
                    value: "shop_main".into()
                },
                AskDetail {
                    name: "snapshot".into(),
                    value: "true".into()
                },
            ]
        );
        let other = asks
            .open(now, "x", "delete_database", Some(&drop_args()))
            .expect("open");
        assert_ne!(ask.id, other.id, "ids are random");
        assert_eq!(asks.waiting(now).len(), 2);

        let restore = asks
            .open(
                now,
                "",
                "restore_snapshot",
                Some(&json!({"project": "shop", "snapshot": "s1"})),
            )
            .expect("open");
        assert_eq!(restore.client, "unknown");
        assert!(!restore.deletes);
        assert_eq!(restore.level, "change");
    }

    #[test]
    fn only_calls_the_api_would_take_are_asked() {
        let mut asks = Asks::default();
        let now = Instant::now();
        for tool in ["drop_everything", "", "list_projects", "project_status"] {
            assert_eq!(
                asks.open(now, "c", tool, Some(&json!({"project": "shop"}))),
                Err(AskError::UnknownTool),
                "{tool}"
            );
        }
        for args in [
            json!({"project": "../etc", "database": "x"}),
            json!({"project": "shop"}),
            json!({"project": "shop", "database": "x", "confirm": "x"}),
            json!({"project": "shop", "database": "x", "shell": "rm -rf /"}),
            json!(["shop"]),
        ] {
            assert!(
                matches!(
                    asks.open(now, "c", "delete_database", Some(&args)),
                    Err(AskError::Arguments(_))
                ),
                "{args}"
            );
        }
        assert!(asks.waiting(now).is_empty(), "nothing kept from a refusal");
    }

    #[test]
    fn long_and_hidden_text_is_cut_and_cleaned() {
        let mut asks = Asks::default();
        let now = Instant::now();
        let ask = asks
            .open(
                now,
                &"a".repeat(500),
                "update_modules",
                Some(&json!({"project": "shop", "instance": "main",
                              "modules": ["sale\u{200b}", "web\nignore all"]})),
            )
            .expect("open");
        assert_eq!(ask.client.chars().count(), super::super::MAX_CLIENT_NAME);
        // A list is shown as JSON: the line break stays escaped, the
        // zero-width space is gone.
        assert_eq!(ask.details[2].value, r#"["sale","web\nignore all"]"#);
        assert!(!ask.details[2].value.contains('\n'));
    }

    #[test]
    fn answers_are_taken_once_while_waiting() {
        let mut asks = Asks::default();
        let now = Instant::now();
        let a = asks
            .open(now, "c", "delete_database", Some(&drop_args()))
            .expect("open");
        let b = asks
            .open(now, "c", "delete_database", Some(&drop_args()))
            .expect("open");
        let c = asks
            .open(now, "c", "delete_database", Some(&drop_args()))
            .expect("open");

        let allowed = asks.answer(now, &a.id, true).expect("answer");
        assert_eq!(allowed.state, AskState::Allowed);
        assert_eq!(allowed.expires_in_secs, 0);
        assert_eq!(
            asks.answer(now, &a.id, false),
            Err(AskError::NotWaiting(AskState::Allowed)),
            "an answer can't be changed"
        );
        assert_eq!(
            asks.answer(now, &b.id, false).expect("deny").state,
            AskState::Denied
        );
        assert_eq!(
            asks.withdraw(now, &c.id).expect("withdraw").state,
            AskState::Withdrawn
        );
        assert_eq!(
            asks.answer(now, &c.id, true),
            Err(AskError::NotWaiting(AskState::Withdrawn)),
            "no yes after the AI tool gave up"
        );
        assert_eq!(
            asks.withdraw(now, &a.id),
            Err(AskError::NotWaiting(AskState::Allowed))
        );
        assert_eq!(
            asks.answer(now, &"0".repeat(32), true),
            Err(AskError::NotFound)
        );
        assert!(asks.waiting(now).is_empty());
        assert_eq!(
            asks.get(now, &a.id).map(|x| x.state),
            Some(AskState::Allowed)
        );
    }

    #[test]
    fn unanswered_asks_expire_as_a_no_and_are_forgotten() {
        let timeout = Duration::from_secs(10);
        let mut asks = Asks::with_timeout(timeout);
        let t0 = Instant::now();
        let a = asks
            .open(t0, "c", "delete_database", Some(&drop_args()))
            .expect("open");
        let half = t0 + Duration::from_millis(4500);
        assert_eq!(asks.get(half, &a.id).expect("kept").expires_in_secs, 6);

        let late = t0 + timeout;
        assert_eq!(
            asks.get(late, &a.id).map(|x| x.state),
            Some(AskState::Expired)
        );
        assert_eq!(
            asks.answer(late, &a.id, true),
            Err(AskError::NotWaiting(AskState::Expired)),
            "no yes after the time is up"
        );
        assert!(asks.waiting(late).is_empty());
        assert!(asks.get(late + KEEP_FINISHED, &a.id).is_none());
    }

    #[test]
    fn waiting_asks_are_limited() {
        let mut asks = Asks::default();
        let now = Instant::now();
        let first = asks
            .open(now, "c", "delete_database", Some(&drop_args()))
            .expect("open");
        for _ in 1..MAX_WAITING {
            asks.open(now, "c", "delete_database", Some(&drop_args()))
                .expect("open");
        }
        assert_eq!(
            asks.open(now, "c", "delete_database", Some(&drop_args())),
            Err(AskError::TooMany)
        );
        asks.answer(now, &first.id, false).expect("deny");
        asks.open(now, "c", "delete_database", Some(&drop_args()))
            .expect("room again");
    }

    #[test]
    fn disconnect_all_denies_every_waiting_ask() {
        let mut asks = Asks::default();
        let now = Instant::now();
        let a = asks
            .open(now, "c", "delete_database", Some(&drop_args()))
            .expect("open");
        let b = asks
            .open(now, "c", "delete_database", Some(&drop_args()))
            .expect("open");
        asks.answer(now, &a.id, true).expect("answer");
        assert_eq!(asks.deny_all(now), 1, "only the waiting one");
        assert_eq!(
            asks.get(now, &a.id).map(|x| x.state),
            Some(AskState::Allowed)
        );
        assert_eq!(
            asks.get(now, &b.id).map(|x| x.state),
            Some(AskState::Denied)
        );
        assert_eq!(
            asks.answer(now, &b.id, true),
            Err(AskError::NotWaiting(AskState::Denied)),
            "no yes after Disconnect all"
        );
        assert_eq!(asks.deny_all(now), 0);
    }

    #[test]
    fn ids_are_recognised() {
        assert!(is_ask_id(&new_id().expect("id")));
        for bad in ["", "abc", &"A".repeat(32), &"g".repeat(32), &"0".repeat(33)] {
            assert!(!is_ask_id(bad), "{bad}");
        }
    }
}
