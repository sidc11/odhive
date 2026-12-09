//! AI tools through MCP (Model Context Protocol): the design, recorded as code.
//!
//! # Transport
//! `odhive mcp` is a **stdio** MCP server: the AI tool (Claude Code, Cursor,
//! any MCP client) starts it as a child process and talks JSON-RPC 2.0 over
//! its stdin / stdout, one message per line ([`MAX_MESSAGE_BYTES`] at most).
//! It reaches the running OdHive service exactly like the CLI does, over the
//! service's loopback address with the user's token file, so MCP adds **no
//! new network listener** (principle 1). MCP over HTTP on the service was
//! turned down: it would put a second protocol on the listener that any
//! local process or web page can reach, needs its own `Origin` / session
//! handling, and the token would have to be handed to the AI tool's config
//! instead of staying in OdHive's private run folder. `odhive mcp` does not
//! start the service: when OdHive is not running every tool answers that it
//! is not running, so the developer decides when OdHive runs.
//!
//! # SDK
//! A small JSON-RPC layer of our own instead of the `rmcp` SDK. OdHive needs
//! only `initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`,
//! `resources/read`, `prompts/list`, `prompts/get`, the server-to-client
//! `elicitation/create` and the `notifications/*` it must accept. That fits in
//! a few hundred lines on `serde_json`, which OdHive already uses, while the
//! SDK would bring a macro crate, a JSON-schema crate and a fast-moving API
//! into the dependency tree (`cargo deny`, supply chain). Protocol versions:
//! [`PROTOCOL_VERSIONS`], chosen with [`negotiate`].
//!
//! # Permission levels
//! `[mcp]` in `config.toml` ([`McpSettings`]) holds the level the developer
//! grants ([`McpLevel`], **read** by default) and from which level a tool
//! asks first (**change** by default; **delete** always asks, whatever the
//! setting). Every tool has one fixed level in [`TOOLS`]; [`access`] decides.
//! `odhive mcp` reads `[mcp]` again on every call, so lowering the level or
//! **Disconnect all** (`enabled = false`) takes effect on the next call
//! without restarting the AI tool.
//!
//! # No new logic in the MCP layer
//! Each tool is one call of an existing, documented service operation
//! ([`McpTool::method`] / [`McpTool::path`]); a test of the server checks
//! that every one is in its OpenAPI document. Arguments go through the same
//! checks as the API's. No tool runs commands, SQL or Python, and no tool
//! reads files outside a project. Instance settings (ports, `extra_args`,
//! environment) are left out on purpose: they could start Odoo with any
//! flag. Mail is read as text only (never the HTML or raw message).
//!
//! # How the developer confirms
//! [`confirm_route`]: through MCP **elicitation** (`elicitation/create`, a
//! yes / no form the AI tool shows to the person, not to the model) when the
//! client announced the `elicitation` capability and the protocol version
//! has it; otherwise in OdHive itself: the service keeps the question
//! ([`ask`], `/mcp/confirmations`) for a desktop notification and a prompt in
//! the OdHive UI. No answer within [`CONFIRM_TIMEOUT_SECS`] is a "no".

use serde::{Deserialize, Serialize};

pub mod ask;
pub mod audit;
pub mod call;
pub mod data;
pub mod resource;
pub mod setup;

/// Name `odhive mcp` gives itself in `initialize` (`serverInfo.name`).
pub const SERVER_NAME: &str = "odhive";

/// MCP protocol versions `odhive mcp` speaks, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

/// Oldest protocol version that has elicitation.
const ELICITATION_SINCE: &str = "2025-06-18";

/// A line on stdin longer than this is refused without being parsed.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// Seconds to wait for the developer's answer before a confirmation counts
/// as "no".
pub const CONFIRM_TIMEOUT_SECS: u64 = 120;

/// Longest client name kept for the audit log.
pub const MAX_CLIENT_NAME: usize = 64;

/// What an AI tool may do, lowest first. Each level includes the ones below.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    utoipa::ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum McpLevel {
    /// Status, logs, tracebacks, module index, inbox, env check, test results.
    #[default]
    Read,
    /// Start, stop, restart, `-u` / `-i`, run tests, take a snapshot.
    Run,
    /// Restore, duplicate, make safe, switch feature.
    Change,
    /// Delete a database or a snapshot; always asks.
    Delete,
}

impl McpLevel {
    /// Every level, lowest first.
    pub const ALL: [Self; 4] = [Self::Read, Self::Run, Self::Change, Self::Delete];

    /// The name used in `config.toml`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Run => "run",
            Self::Change => "change",
            Self::Delete => "delete",
        }
    }
}

impl std::fmt::Display for McpLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `[mcp]` in `config.toml`. Not written while it is the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct McpSettings {
    /// MCP on. **Disconnect all** sets it to `false`: every call is refused.
    #[serde(default = "on")]
    pub enabled: bool,
    /// Highest level a tool may have.
    #[serde(default)]
    pub level: McpLevel,
    /// Tools at this level or above ask the developer first. Delete-level
    /// tools always ask, even when this is set to `delete`.
    #[serde(default = "default_confirm_from")]
    pub confirm_from: McpLevel,
}

fn on() -> bool {
    true
}

fn default_confirm_from() -> McpLevel {
    McpLevel::Change
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            level: McpLevel::Read,
            confirm_from: default_confirm_from(),
        }
    }
}

impl McpSettings {
    /// True when nothing differs from the default.
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// HTTP method of the service operation a tool calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`
    Get,
    /// `POST`
    Post,
    /// `DELETE`
    Delete,
}

impl Method {
    /// Lowercase name, as in the OpenAPI document.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
            Self::Delete => "delete",
        }
    }
}

/// One MCP tool: a stable name, its level and the one service operation it
/// calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpTool {
    /// Tool name (stable, `snake_case`).
    pub name: &'static str,
    /// Level a developer must grant before it is offered.
    pub level: McpLevel,
    /// Method of the service operation.
    pub method: Method,
    /// Path of the service operation below `/api/v1`.
    pub path: &'static str,
}

const fn tool(name: &'static str, level: McpLevel, method: Method, path: &'static str) -> McpTool {
    McpTool {
        name,
        level,
        method,
        path,
    }
}

/// Every tool `odhive mcp` offers.
pub const TOOLS: &[McpTool] = &[
    // read
    tool("list_projects", McpLevel::Read, Method::Get, "/projects"),
    tool(
        "project_status",
        McpLevel::Read,
        Method::Get,
        "/projects/{name}",
    ),
    tool(
        "read_logs",
        McpLevel::Read,
        Method::Get,
        "/projects/{name}/instances/{id}/logs",
    ),
    tool(
        "test_results",
        McpLevel::Read,
        Method::Get,
        "/projects/{name}/test-runs/{run}/results",
    ),
    tool(
        "list_databases",
        McpLevel::Read,
        Method::Get,
        "/projects/{name}/databases",
    ),
    tool(
        "list_modules",
        McpLevel::Read,
        Method::Get,
        "/projects/{name}/module-index",
    ),
    tool(
        "module_info",
        McpLevel::Read,
        Method::Get,
        "/projects/{name}/module-index/{module}",
    ),
    tool(
        "list_mail",
        McpLevel::Read,
        Method::Get,
        "/projects/{name}/mail",
    ),
    tool(
        "read_mail",
        McpLevel::Read,
        Method::Get,
        "/projects/{name}/mail/{id}",
    ),
    tool("env_check", McpLevel::Read, Method::Get, "/environment"),
    tool("job_status", McpLevel::Read, Method::Get, "/jobs/{id}"),
    // run
    tool(
        "start_instance",
        McpLevel::Run,
        Method::Post,
        "/projects/{name}/instances/{id}/start",
    ),
    tool(
        "stop_instance",
        McpLevel::Run,
        Method::Post,
        "/projects/{name}/instances/{id}/stop",
    ),
    tool(
        "restart_instance",
        McpLevel::Run,
        Method::Post,
        "/projects/{name}/instances/{id}/restart",
    ),
    tool(
        "update_modules",
        McpLevel::Run,
        Method::Post,
        "/projects/{name}/instances/{id}/update",
    ),
    tool(
        "install_modules",
        McpLevel::Run,
        Method::Post,
        "/projects/{name}/instances/{id}/install",
    ),
    tool(
        "run_tests",
        McpLevel::Run,
        Method::Post,
        "/projects/{name}/test-runs",
    ),
    tool(
        "snapshot",
        McpLevel::Run,
        Method::Post,
        "/projects/{name}/databases/{database}/snapshot",
    ),
    // change
    tool(
        "restore_snapshot",
        McpLevel::Change,
        Method::Post,
        "/projects/{name}/snapshots/{snapshot}/restore",
    ),
    tool(
        "duplicate_database",
        McpLevel::Change,
        Method::Post,
        "/projects/{name}/databases/{database}/duplicate",
    ),
    tool(
        "make_safe",
        McpLevel::Change,
        Method::Post,
        "/projects/{name}/databases/{database}/make-safe",
    ),
    tool(
        "switch_feature",
        McpLevel::Change,
        Method::Post,
        "/projects/{name}/features/switch",
    ),
    // delete
    tool(
        "delete_database",
        McpLevel::Delete,
        Method::Delete,
        "/projects/{name}/databases/{database}",
    ),
    tool(
        "delete_snapshot",
        McpLevel::Delete,
        Method::Delete,
        "/projects/{name}/snapshots/{snapshot}",
    ),
];

/// The tool called `name`, if there is one.
#[must_use]
pub fn find(name: &str) -> Option<&'static McpTool> {
    TOOLS.iter().find(|t| t.name == name)
}

/// The tools listed to a client under `settings` (`tools/list`): those at or
/// below the granted level, none while MCP is off.
pub fn offered(settings: &McpSettings) -> impl Iterator<Item = &'static McpTool> + '_ {
    TOOLS
        .iter()
        .filter(move |t| settings.enabled && t.level <= settings.level)
}

/// Why a tool call is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denial {
    /// MCP is off (`enabled = false`, **Disconnect all**).
    Disabled,
    /// No tool has that name.
    UnknownTool,
    /// The tool needs a higher level than the developer granted.
    AboveLevel {
        /// Level of the tool.
        needed: McpLevel,
        /// Level in `[mcp]`.
        granted: McpLevel,
    },
}

impl std::fmt::Display for Denial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => f.write_str("OdHive's AI access is turned off"),
            Self::UnknownTool => f.write_str("no such tool"),
            Self::AboveLevel { needed, granted } => write!(
                f,
                "this tool needs the {needed} level; the developer allowed {granted}"
            ),
        }
    }
}

/// What happens with a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// Runs at once.
    Allowed,
    /// Runs only after the developer says yes.
    Confirm,
    /// Refused; nothing runs.
    Denied(Denial),
}

/// Decides a call of the tool `name` under `settings`.
#[must_use]
pub fn access(settings: &McpSettings, name: &str) -> Access {
    if !settings.enabled {
        return Access::Denied(Denial::Disabled);
    }
    let Some(tool) = find(name) else {
        return Access::Denied(Denial::UnknownTool);
    };
    if tool.level > settings.level {
        return Access::Denied(Denial::AboveLevel {
            needed: tool.level,
            granted: settings.level,
        });
    }
    if tool.level >= settings.confirm_from.min(McpLevel::Delete) {
        Access::Confirm
    } else {
        Access::Allowed
    }
}

/// The protocol version to answer a client's `initialize` with: the
/// client's when OdHive speaks it, else the newest OdHive speaks (the client
/// then decides whether to go on).
#[must_use]
pub fn negotiate(requested: &str) -> &'static str {
    PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|v| *v == requested)
        .unwrap_or(PROTOCOL_VERSIONS[0])
}

/// How a confirmation reaches the developer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmRoute {
    /// `elicitation/create`: the AI tool shows a yes / no form to the person.
    Elicitation,
    /// A desktop notification plus a prompt in the OdHive UI.
    Desktop,
}

/// The confirmation route for a session that agreed on `protocol` and whose
/// client did or did not announce the `elicitation` capability.
#[must_use]
pub fn confirm_route(protocol: &str, client_elicitation: bool) -> ConfirmRoute {
    // Protocol versions are ISO dates, so text order is date order.
    if client_elicitation && PROTOCOL_VERSIONS.contains(&protocol) && protocol >= ELICITATION_SINCE
    {
        ConfirmRoute::Elicitation
    } else {
        ConfirmRoute::Desktop
    }
}

/// The client's `clientInfo.name` made safe for the audit log and the AI
/// activity page: control and format characters dropped, whitespace runs
/// turned into one space, at most [`MAX_CLIENT_NAME`] characters;
/// `"unknown"` when nothing is left.
#[must_use]
pub fn client_label(name: &str) -> String {
    let out = clean_text(name, MAX_CLIENT_NAME);
    if out.is_empty() {
        "unknown".to_owned()
    } else {
        out
    }
}

/// Text from an AI tool made safe to show the developer: control and
/// invisible format characters dropped, whitespace runs turned into one
/// space, at most `max` characters.
#[must_use]
pub fn clean_text(name: &str, max: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in name.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() || is_format(c) {
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
        if out.chars().count() >= max {
            break;
        }
    }
    out
}

/// Invisible characters that could disguise a name or hide text from the
/// developer while an AI tool still reads it: bidi overrides, zero-width
/// marks, invisible fillers, variation selectors (which can carry bytes)
/// and the Unicode tag characters (which spell ASCII no one sees).
pub(crate) fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

#[cfg(test)]
mod tests;
