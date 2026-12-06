//! The audit of AI tool calls (M22, task 22.5): what the **AI activity**
//! page shows.
//!
//! `odhive mcp` reports every tool call, resource read and prompt it handled
//! ([`McpActivityReport`]): the client, what was called, the arguments it was
//! given and how it ended ([`McpOutcome`]). The service keeps the newest
//! [`MAX_ENTRIES`] in memory ([`McpActivityLog`]); nothing is written to disk.
//!
//! The service trusts none of it as given: the client name goes through
//! [`client_label`], names and argument values through
//! [`clean_text`](super::clean_text), and every value under a name that
//! looks like a secret (password, token, key, …), at any depth, is replaced
//! by [`MASK`] before it is kept ([`masked_arguments`]). So a secret an AI
//! tool passes along never reaches the page, the API or the service log.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use super::ask::AskDetail;
use super::{MAX_CLIENT_NAME, clean_text, client_label};
use crate::conf::MASK;
use crate::preset::SECRET_KEY_PARTS;
use crate::schema::SECRET_KEYS;

/// Calls kept; older ones are dropped first.
pub const MAX_ENTRIES: usize = 500;

/// Arguments kept per call; the rest are counted, not shown.
pub const MAX_ARGUMENTS: usize = 20;

/// Longest argument value kept (characters, before the `…`).
pub const MAX_VALUE: usize = 200;

/// Longest outcome detail kept (characters).
pub const MAX_DETAIL: usize = 300;

/// Name parts that mark a value as a secret, beyond the option names of
/// [`SECRET_KEYS`] and [`SECRET_KEY_PARTS`].
const MORE_SECRET_PARTS: &[&str] = &["auth", "cookie", "session", "bearer"];

/// What the AI tool used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpActivityKind {
    /// `tools/call`
    Tool,
    /// `resources/read`
    Resource,
    /// `prompts/get`
    Prompt,
}

/// How a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpOutcome {
    /// OdHive did it.
    Done,
    /// The service refused it or could not be reached.
    Failed,
    /// Its arguments were refused before anything was sent.
    Invalid,
    /// Above the granted level, an unknown tool, or AI access is off.
    Denied,
    /// The developer said no.
    Declined,
    /// The developer did not answer in time.
    NoAnswer,
    /// The AI tool cancelled it while the developer was asked.
    Cancelled,
    /// It needed the developer's confirmation and OdHive could not ask.
    NotAsked,
}

impl McpOutcome {
    /// Name, as in the API.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Invalid => "invalid",
            Self::Denied => "denied",
            Self::Declined => "declined",
            Self::NoAnswer => "no_answer",
            Self::Cancelled => "cancelled",
            Self::NotAsked => "not_asked",
        }
    }
}

/// One call, as `odhive mcp` reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct McpActivityReport {
    /// The AI tool's name (`clientInfo.name`).
    pub client: String,
    /// What was used.
    pub kind: McpActivityKind,
    /// The tool, resource or prompt name.
    pub name: String,
    /// The arguments it was given (a resource's: its `uri`).
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub arguments: Option<Value>,
    /// How it ended.
    pub outcome: McpOutcome,
    /// The developer was asked first (and, unless the outcome says
    /// otherwise, said yes).
    #[serde(default)]
    pub asked: bool,
    /// Why it failed or was refused.
    #[serde(default)]
    pub detail: Option<String>,
}

/// One call, as the AI activity page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct McpActivity {
    /// Number of the entry; grows by one per call while the service runs.
    pub seq: u64,
    /// When it was recorded (Unix seconds).
    pub at: u64,
    /// The AI tool (cleaned name).
    pub client: String,
    /// What was used.
    pub kind: McpActivityKind,
    /// The tool, resource or prompt name (cleaned).
    pub name: String,
    /// The arguments, cleaned, with secret values masked.
    pub arguments: Vec<AskDetail>,
    /// Arguments left out beyond [`MAX_ARGUMENTS`].
    pub more_arguments: usize,
    /// How it ended.
    pub outcome: McpOutcome,
    /// The developer was asked first.
    pub asked: bool,
    /// Why it failed or was refused (cleaned, secrets masked).
    pub detail: Option<String>,
}

/// Whether a value named `name` is a secret.
#[must_use]
pub fn is_secret_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SECRET_KEYS.contains(&lower.as_str())
        || SECRET_KEY_PARTS
            .iter()
            .chain(MORE_SECRET_PARTS)
            .any(|p| lower.contains(p))
}

/// `value` with every value under a secret name, at any depth, replaced by
/// [`MASK`].
#[must_use]
pub fn mask_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if is_secret_name(k) {
                        Value::String(MASK.to_owned())
                    } else {
                        mask_value(v)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(mask_value).collect()),
        other => other.clone(),
    }
}

/// Text cleaned and cut to `max` characters, with `…` when cut.
fn cut(text: &str, max: usize) -> String {
    let mut out = clean_text(text, max);
    if clean_text(text, max + 1).chars().count() > max {
        out.push('…');
    }
    out
}

/// The arguments as they are kept: one entry per top-level name (cleaned),
/// each value cleaned, cut to [`MAX_VALUE`] and masked when it is a secret
/// or holds one; at most [`MAX_ARGUMENTS`], plus how many were left out.
/// Arguments that are not an object are kept as one entry, `arguments`.
#[must_use]
pub fn masked_arguments(arguments: Option<&Value>) -> (Vec<AskDetail>, usize) {
    let text = |v: &Value| match mask_value(v) {
        Value::String(s) => cut(&s, MAX_VALUE),
        other => cut(&other.to_string(), MAX_VALUE),
    };
    match arguments {
        None | Some(Value::Null) => (Vec::new(), 0),
        Some(Value::Object(map)) => {
            let kept = map
                .iter()
                .take(MAX_ARGUMENTS)
                .map(|(k, v)| {
                    let name = clean_text(k, MAX_CLIENT_NAME);
                    let value = if is_secret_name(k) {
                        MASK.to_owned()
                    } else {
                        text(v)
                    };
                    AskDetail {
                        name: if name.is_empty() {
                            "?".to_owned()
                        } else {
                            name
                        },
                        value,
                    }
                })
                .collect();
            (kept, map.len().saturating_sub(MAX_ARGUMENTS))
        }
        Some(other) => (
            vec![AskDetail {
                name: "arguments".to_owned(),
                value: text(other),
            }],
            0,
        ),
    }
}

/// `text` with every argument value that is masked in `arguments` replaced
/// by [`MASK`] too, so an error quoting a secret argument doesn't show it.
fn masked_detail(text: &str, arguments: Option<&Value>) -> String {
    let mut out = text.to_owned();
    let mut secrets = Vec::new();
    collect_secrets(arguments.unwrap_or(&Value::Null), false, &mut secrets);
    for s in secrets {
        if !s.is_empty() {
            out = out.replace(&s, MASK);
        }
    }
    cut(&out, MAX_DETAIL)
}

fn collect_secrets(value: &Value, secret: bool, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                collect_secrets(v, secret || is_secret_name(k), out);
            }
        }
        Value::Array(items) => {
            for v in items {
                collect_secrets(v, secret, out);
            }
        }
        Value::String(s) if secret => out.push(s.clone()),
        Value::Number(n) if secret => out.push(n.to_string()),
        _ => {}
    }
}

/// The calls one service has seen, newest last.
#[derive(Debug, Default)]
pub struct McpActivityLog {
    entries: VecDeque<McpActivity>,
    next: u64,
}

impl McpActivityLog {
    /// Keeps `report`, recorded at `at` (Unix seconds), cleaned and masked;
    /// drops the oldest entry past [`MAX_ENTRIES`].
    pub fn record(&mut self, at: u64, report: &McpActivityReport) -> McpActivity {
        self.next += 1;
        let (arguments, more_arguments) = masked_arguments(report.arguments.as_ref());
        let name = clean_text(&report.name, MAX_CLIENT_NAME);
        let entry = McpActivity {
            seq: self.next,
            at,
            client: client_label(&report.client),
            kind: report.kind,
            name: if name.is_empty() {
                "unknown".to_owned()
            } else {
                name
            },
            arguments,
            more_arguments,
            outcome: report.outcome,
            asked: report.asked,
            detail: report
                .detail
                .as_deref()
                .map(|d| masked_detail(d, report.arguments.as_ref()))
                .filter(|d| !d.is_empty()),
        };
        self.entries.push_back(entry.clone());
        while self.entries.len() > MAX_ENTRIES {
            self.entries.pop_front();
        }
        entry
    }

    /// Up to `limit` entries newer than `after` (a `seq`), newest first.
    #[must_use]
    pub fn list(&self, limit: usize, after: u64) -> Vec<McpActivity> {
        self.entries
            .iter()
            .rev()
            .take_while(|e| e.seq > after)
            .take(limit)
            .cloned()
            .collect()
    }

    /// Forgets every entry (numbers keep growing).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn report(name: &str, arguments: Value) -> McpActivityReport {
        McpActivityReport {
            client: "claude\u{202e}  code".to_owned(),
            kind: McpActivityKind::Tool,
            name: name.to_owned(),
            arguments: Some(arguments),
            outcome: McpOutcome::Done,
            asked: false,
            detail: None,
        }
    }

    #[test]
    fn secret_names_are_recognized() {
        for name in [
            "password",
            "db_password",
            "admin_passwd",
            "API_KEY",
            "token",
            "access_token",
            "client_secret",
            "Authorization",
            "cookie",
            "session_id",
            "private_key",
        ] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["project", "database", "modules", "scope", "instance", "uri"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn secrets_are_masked_at_any_depth_and_never_kept() {
        let mut log = McpActivityLog::default();
        let e = log.record(
            7,
            &report(
                "run_tests",
                json!({
                    "project": "shop",
                    "password": "hunter2",
                    "scope": {"kind": "module", "token": "s3cr3t", "list": [{"api_key": 42}]},
                }),
            ),
        );
        assert_eq!(e.client, "claude code");
        assert_eq!(e.at, 7);
        assert_eq!(e.seq, 1);
        let shown = serde_json::to_string(&e).expect("json");
        // Failure messages name the check only, never the secret value.
        let kept = ["hunter2", "s3cr3t", "42"]
            .iter()
            .filter(|s| shown.contains(*s))
            .count();
        assert_eq!(kept, 0, "a secret value was kept");
        let by_name = |n: &str| {
            e.arguments
                .iter()
                .find(|a| a.name == n)
                .map(|a| a.value.clone())
                .expect(n)
        };
        assert_eq!(by_name("password"), MASK);
        assert_eq!(by_name("project"), "shop");
        assert!(by_name("scope").contains(MASK), "{}", by_name("scope"));
        assert!(by_name("scope").contains("module"));
    }

    #[test]
    fn a_detail_quoting_a_secret_is_masked() {
        let mut log = McpActivityLog::default();
        let mut r = report(
            "snapshot",
            json!({"database": "d", "db_password": "pa55word"}),
        );
        r.outcome = McpOutcome::Failed;
        r.detail = Some("login with pa55word\nfailed \u{202e}(bad)".to_owned());
        let e = log.record(1, &r);
        assert_eq!(
            e.detail.as_deref(),
            Some("login with ******** failed (bad)")
        );
        r.detail = Some(" \n".to_owned());
        assert_eq!(log.record(1, &r).detail, None);
    }

    #[test]
    fn names_and_values_are_cleaned_and_cut() {
        let mut log = McpActivityLog::default();
        let mut args = serde_json::Map::new();
        args.insert("a\u{200b}b\nc".to_owned(), json!("x".repeat(500)));
        for i in 0..30 {
            args.insert(format!("k{i:02}"), json!(i));
        }
        let e = log.record(1, &report("\u{202e}", Value::Object(args)));
        assert_eq!(e.name, "unknown");
        assert_eq!(e.arguments.len(), MAX_ARGUMENTS);
        assert_eq!(e.more_arguments, 31 - MAX_ARGUMENTS);
        let first = &e.arguments[0];
        assert_eq!(first.name, "ab c");
        assert_eq!(first.value.chars().count(), MAX_VALUE + 1);
        assert!(first.value.ends_with('…'));

        let e = log.record(2, &report("x", json!(["password", 1])));
        assert_eq!(e.arguments.len(), 1);
        assert_eq!(e.arguments[0].name, "arguments");
        let mut r = report("x", Value::Null);
        r.arguments = None;
        assert!(log.record(3, &r).arguments.is_empty());
    }

    #[test]
    fn the_log_keeps_the_newest_and_lists_newest_first() {
        let mut log = McpActivityLog::default();
        for i in 0..(MAX_ENTRIES as u64 + 5) {
            log.record(i, &report("list_projects", json!({})));
        }
        let all = log.list(usize::MAX, 0);
        assert_eq!(all.len(), MAX_ENTRIES);
        assert_eq!(all[0].seq, MAX_ENTRIES as u64 + 5);
        assert_eq!(all[MAX_ENTRIES - 1].seq, 6);
        assert_eq!(log.list(3, 0).len(), 3);
        let newer = log.list(100, MAX_ENTRIES as u64 + 2);
        assert_eq!(
            newer.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![
                MAX_ENTRIES as u64 + 5,
                MAX_ENTRIES as u64 + 4,
                MAX_ENTRIES as u64 + 3
            ]
        );
        log.clear();
        assert!(log.list(10, 0).is_empty());
        assert_eq!(
            log.record(1, &report("x", json!({}))).seq,
            MAX_ENTRIES as u64 + 6
        );
    }

    #[test]
    fn reports_from_odhive_mcp_parse_and_refuse_unknown_fields() {
        let r: McpActivityReport = serde_json::from_value(json!({
            "client": "c", "kind": "resource", "name": "odoo_conf",
            "arguments": {"uri": "odhive://projects/s/odoo.conf"},
            "outcome": "no_answer"
        }))
        .expect("parse");
        assert_eq!(r.kind, McpActivityKind::Resource);
        assert_eq!(r.outcome, McpOutcome::NoAnswer);
        assert!(!r.asked);
        assert!(
            serde_json::from_value::<McpActivityReport>(json!({
                "client": "c", "kind": "tool", "name": "x", "outcome": "done", "seq": 1
            }))
            .is_err()
        );
        for o in [
            McpOutcome::Done,
            McpOutcome::Failed,
            McpOutcome::Invalid,
            McpOutcome::Denied,
            McpOutcome::Declined,
            McpOutcome::NoAnswer,
            McpOutcome::Cancelled,
            McpOutcome::NotAsked,
        ] {
            assert_eq!(serde_json::to_value(o).expect("json"), json!(o.as_str()));
        }
    }
}
