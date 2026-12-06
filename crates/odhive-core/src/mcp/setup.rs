//! How to connect an AI tool to `odhive mcp` (task 22.6).
//!
//! For each MCP client OdHive knows, the exact command to run (when the
//! client has one) and the config snippet to paste, with the file it goes
//! in. OdHive only **prints** these: it never writes another tool's config
//! file. Printing is all the CLI (`odhive mcp install --client …`), the
//! service (`GET /mcp/setup`) and the UI (copy buttons) do.
//!
//! The snippet starts `odhive mcp` by the name `odhive` when that name on
//! `PATH` is this very program, else by its full path ([`program`]), so an
//! AI tool started from the desktop (with a shorter `PATH`) still finds it.

use std::ffi::OsStr;
use std::path::Path;

use serde::Serialize;

/// The name the server is registered under in every client's config.
pub const SERVER_KEY: &str = "odhive";

/// An MCP client OdHive gives setup steps for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum McpClient {
    ClaudeCode,
    Cursor,
    Vscode,
    Windsurf,
    Codex,
    Gemini,
    /// Any other MCP client that starts stdio servers.
    Other,
}

impl McpClient {
    pub const ALL: [Self; 7] = [
        Self::ClaudeCode,
        Self::Cursor,
        Self::Vscode,
        Self::Windsurf,
        Self::Codex,
        Self::Gemini,
        Self::Other,
    ];

    /// The id used on the command line and in the API.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Cursor => "cursor",
            Self::Vscode => "vscode",
            Self::Windsurf => "windsurf",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Other => "other",
        }
    }

    /// The client's name as people know it.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Cursor => "Cursor",
            Self::Vscode => "VS Code",
            Self::Windsurf => "Windsurf",
            Self::Codex => "Codex CLI",
            Self::Gemini => "Gemini CLI",
            Self::Other => "Another MCP client",
        }
    }

    /// The client with this id.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }
}

/// The format of a config snippet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SnippetFormat {
    Json,
    Toml,
}

/// How to connect one client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct McpSetup {
    pub client: McpClient,
    /// The client's name.
    pub title: String,
    /// A command to run in a terminal that registers `odhive mcp` with the
    /// client, when the client has one.
    pub command: Option<String>,
    /// Where the snippet goes (a file of the client's, `~` for home).
    pub file: String,
    /// What to put in that file (merge the `odhive` entry when the file
    /// already has others).
    pub snippet: String,
    pub format: SnippetFormat,
    /// The steps, in order.
    pub steps: Vec<String>,
}

/// How the AI tool should start OdHive: `odhive` when that name on
/// `path_var` is `exe` itself, else `exe`'s full path.
#[must_use]
pub fn program(exe: &Path, path_var: &OsStr) -> String {
    let same = crate::python::find_executable(path_var, "odhive").is_some_and(|found| {
        match (std::fs::canonicalize(&found), std::fs::canonicalize(exe)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    });
    if same {
        "odhive".to_owned()
    } else {
        exe.to_string_lossy().into_owned()
    }
}

/// [`program`] for the running executable and `PATH`; `odhive` when either
/// is unknown.
#[must_use]
pub fn current_program() -> String {
    match (std::env::current_exe(), std::env::var_os("PATH")) {
        (Ok(exe), Some(path)) => program(&exe, &path),
        (Ok(exe), None) => exe.to_string_lossy().into_owned(),
        _ => "odhive".to_owned(),
    }
}

/// `word` quoted for a POSIX shell when it needs it.
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:=@+,".contains(&b));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// `{"<key>": {"odhive": {…server}}}`, pretty-printed.
fn json_servers(key: &str, server: serde_json::Value) -> String {
    let mut servers = serde_json::Map::new();
    servers.insert(SERVER_KEY.to_owned(), server);
    let mut root = serde_json::Map::new();
    root.insert(key.to_owned(), serde_json::Value::Object(servers));
    serde_json::to_string_pretty(&serde_json::Value::Object(root)).unwrap_or_default() + "\n"
}

/// The usual `mcpServers` snippet most clients read.
fn mcp_servers(program: &str) -> String {
    json_servers(
        "mcpServers",
        serde_json::json!({ "command": program, "args": ["mcp"] }),
    )
}

const MERGE: &str =
    "If the file already lists other servers, add only the `odhive` entry next to them.";
const CHECK: &str = "Start OdHive (run `odhive` or open the app): `odhive mcp` uses the running OdHive and never starts it.";
const LEVEL: &str = "By default AI tools can only read: raise the level in `[mcp]` of OdHive's `config.toml`. Every call shows on the AI activity page.";

/// How to connect `client`, starting `odhive mcp` as `program`.
#[must_use]
pub fn setup(client: McpClient, program: &str) -> McpSetup {
    let prog = shell_word(program);
    let run = |cmd: String| format!("Run `{cmd}` in a terminal.");
    let (command, file, snippet, format, mut steps) = match client {
        McpClient::ClaudeCode => {
            let cmd = format!("claude mcp add --scope user {SERVER_KEY} -- {prog} mcp");
            let steps = vec![
                run(cmd.clone()),
                "Or, for one project only, put the snippet in `.mcp.json` at the project's root.".to_owned(),
                "In Claude Code, `/mcp` lists `odhive` once it is connected.".to_owned(),
            ];
            (Some(cmd), ".mcp.json".to_owned(), mcp_servers(program), SnippetFormat::Json, steps)
        }
        McpClient::Cursor => (
            None,
            "~/.cursor/mcp.json".to_owned(),
            mcp_servers(program),
            SnippetFormat::Json,
            vec![
                "Open `~/.cursor/mcp.json` (all projects) or `.cursor/mcp.json` in a project, and paste the snippet.".to_owned(),
                "In Cursor's settings, under MCP, `odhive` shows as connected.".to_owned(),
            ],
        ),
        McpClient::Vscode => {
            let server = serde_json::json!({ "name": SERVER_KEY, "command": program, "args": ["mcp"] });
            let cmd = format!("code --add-mcp {}", shell_word(&server.to_string()));
            let steps = vec![
                run(cmd.clone()),
                "Or put the snippet in `.vscode/mcp.json` of a workspace.".to_owned(),
                "In Copilot Chat's agent mode, the tools list shows OdHive's tools.".to_owned(),
            ];
            let snippet = json_servers(
                "servers",
                serde_json::json!({ "type": "stdio", "command": program, "args": ["mcp"] }),
            );
            (Some(cmd), ".vscode/mcp.json".to_owned(), snippet, SnippetFormat::Json, steps)
        }
        McpClient::Windsurf => (
            None,
            "~/.codeium/windsurf/mcp_config.json".to_owned(),
            mcp_servers(program),
            SnippetFormat::Json,
            vec![
                "Open `~/.codeium/windsurf/mcp_config.json` and paste the snippet.".to_owned(),
                "In Windsurf's Cascade panel, refresh the MCP servers.".to_owned(),
            ],
        ),
        McpClient::Codex => {
            let cmd = format!("codex mcp add {SERVER_KEY} -- {prog} mcp");
            let snippet = format!(
                "[mcp_servers.{SERVER_KEY}]\ncommand = {}\nargs = [\"mcp\"]\n",
                toml::Value::String(program.to_owned())
            );
            let steps = vec![
                run(cmd.clone()),
                "Or add the snippet to `~/.codex/config.toml`.".to_owned(),
                "In Codex, `/mcp` lists `odhive`.".to_owned(),
            ];
            (Some(cmd), "~/.codex/config.toml".to_owned(), snippet, SnippetFormat::Toml, steps)
        }
        McpClient::Gemini => {
            let cmd = format!("gemini mcp add --scope user {SERVER_KEY} {prog} mcp");
            let steps = vec![
                run(cmd.clone()),
                "Or add the snippet to `~/.gemini/settings.json`.".to_owned(),
                "In Gemini CLI, `/mcp` lists `odhive`.".to_owned(),
            ];
            (Some(cmd), "~/.gemini/settings.json".to_owned(), mcp_servers(program), SnippetFormat::Json, steps)
        }
        McpClient::Other => (
            None,
            "the client's MCP config".to_owned(),
            mcp_servers(program),
            SnippetFormat::Json,
            vec![
                format!("Add a stdio server named `{SERVER_KEY}` that runs `{prog} mcp` (no arguments besides `mcp`, no environment, no URL)."),
                "Most clients take the snippet as it is; follow your client's MCP docs for the file.".to_owned(),
            ],
        ),
    };
    // Right after the step that names the file.
    steps.insert(if command.is_some() { 2 } else { 1 }, MERGE.to_owned());
    steps.insert(0, CHECK.to_owned());
    steps.push(LEVEL.to_owned());
    McpSetup {
        client,
        title: client.title().to_owned(),
        command,
        file,
        snippet,
        format,
        steps,
    }
}

/// [`setup`] for every client, in [`McpClient::ALL`] order.
#[must_use]
pub fn all(program: &str) -> Vec<McpSetup> {
    McpClient::ALL
        .into_iter()
        .map(|c| setup(c, program))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn ids_round_trip_and_serialize_as_ids() {
        for client in McpClient::ALL {
            assert_eq!(McpClient::from_id(client.id()), Some(client));
            assert_eq!(
                serde_json::to_value(client).expect("json"),
                serde_json::json!(client.id())
            );
        }
        assert_eq!(McpClient::from_id("Cursor"), None);
        assert_eq!(McpClient::from_id(""), None);
    }

    #[test]
    fn every_snippet_starts_odhive_mcp_and_nothing_else() {
        for program in ["odhive", "/home/dev/.cargo/bin/odhive"] {
            for s in all(program) {
                let (command, args) = match s.format {
                    SnippetFormat::Json => {
                        let v: serde_json::Value =
                            serde_json::from_str(&s.snippet).expect("snippet is JSON");
                        let root = v.as_object().expect("object");
                        assert_eq!(root.len(), 1, "{:?}", s.client);
                        let servers = root.values().next().expect("servers");
                        let server = servers
                            .as_object()
                            .and_then(|m| (m.len() == 1).then(|| m.get(SERVER_KEY)).flatten())
                            .expect("only odhive");
                        (server["command"].clone(), server["args"].clone())
                    }
                    SnippetFormat::Toml => {
                        let v: toml::Table = s.snippet.parse().expect("snippet is TOML");
                        let server = &v["mcp_servers"][SERVER_KEY];
                        (
                            serde_json::json!(server["command"].as_str()),
                            serde_json::json!(
                                server["args"]
                                    .as_array()
                                    .expect("args")
                                    .iter()
                                    .map(|a| a.as_str())
                                    .collect::<Vec<_>>()
                            ),
                        )
                    }
                };
                assert_eq!(command, serde_json::json!(program), "{:?}", s.client);
                assert_eq!(args, serde_json::json!(["mcp"]), "{:?}", s.client);
                // No token, no URL, no environment: `odhive mcp` reads the
                // user's token file itself.
                for word in ["token", "http", "env", "Authorization"] {
                    assert!(!s.snippet.contains(word), "{:?} {word}", s.client);
                }
                assert!(s.steps.len() >= 3, "{:?}", s.client);
                assert!(s.steps[0].contains("never starts it"));
                assert!(s.steps.iter().any(|t| t == MERGE));
            }
        }
    }

    #[test]
    fn commands_are_exact_and_quote_what_a_shell_would_split() {
        let s = setup(McpClient::ClaudeCode, "odhive");
        assert_eq!(
            s.command.as_deref(),
            Some("claude mcp add --scope user odhive -- odhive mcp")
        );
        assert_eq!(
            setup(McpClient::Codex, "odhive").command.as_deref(),
            Some("codex mcp add odhive -- odhive mcp")
        );
        assert_eq!(
            setup(McpClient::Gemini, "odhive").command.as_deref(),
            Some("gemini mcp add --scope user odhive odhive mcp")
        );
        assert_eq!(
            setup(McpClient::Vscode, "odhive").command.as_deref(),
            Some(r#"code --add-mcp '{"args":["mcp"],"command":"odhive","name":"odhive"}'"#)
        );
        for client in [McpClient::Cursor, McpClient::Windsurf, McpClient::Other] {
            assert_eq!(setup(client, "odhive").command, None);
        }

        let odd = "/home/a b/it's $(id)/odhive";
        let s = setup(McpClient::ClaudeCode, odd);
        assert_eq!(
            s.command.as_deref(),
            Some(r"claude mcp add --scope user odhive -- '/home/a b/it'\''s $(id)/odhive' mcp")
        );
        let v: serde_json::Value = serde_json::from_str(&s.snippet).expect("json");
        assert_eq!(v["mcpServers"]["odhive"]["command"], odd);
        let t: toml::Table = setup(McpClient::Codex, "C:\\x\"y")
            .snippet
            .parse()
            .expect("toml");
        assert_eq!(
            t["mcp_servers"]["odhive"]["command"].as_str(),
            Some("C:\\x\"y")
        );
        assert_eq!(shell_word(""), "''");
    }

    #[test]
    fn the_program_is_odhive_only_when_path_finds_this_one() {
        let dir = tempfile::tempdir().expect("tmp");
        let bin = dir.path().join("bin");
        let other = dir.path().join("other");
        for d in [&bin, &other] {
            std::fs::create_dir(d).expect("dir");
            let f = d.join("odhive");
            std::fs::write(&f, b"#!/bin/sh\n").expect("write");
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let exe = bin.join("odhive");
        let path = |dirs: &[&Path]| std::env::join_paths(dirs).expect("join");
        assert_eq!(program(&exe, &path(&[&bin])), "odhive");
        assert_eq!(
            program(&exe, &path(&[&other, &bin])),
            exe.to_string_lossy(),
            "another odhive first on PATH"
        );
        assert_eq!(program(&exe, &path(&[])), exe.to_string_lossy());
        assert_eq!(program(&exe, OsStr::new("relative")), exe.to_string_lossy());
    }
}
