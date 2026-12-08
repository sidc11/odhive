use std::collections::HashSet;
use std::path::Path;

use super::*;
use crate::config::GlobalConfig;

fn settings(level: McpLevel) -> McpSettings {
    McpSettings {
        level,
        ..McpSettings::default()
    }
}

#[test]
fn default_is_on_read_only_and_asks_from_change() {
    let s = McpSettings::default();
    assert!(s.enabled);
    assert_eq!(s.level, McpLevel::Read);
    assert_eq!(s.confirm_from, McpLevel::Change);
    assert!(s.is_default());
    assert!(offered(&s).all(|t| t.level == McpLevel::Read));
}

#[test]
fn levels_are_ordered_and_named() {
    assert!(McpLevel::Read < McpLevel::Run);
    assert!(McpLevel::Run < McpLevel::Change);
    assert!(McpLevel::Change < McpLevel::Delete);
    let names: Vec<_> = McpLevel::ALL.iter().map(|l| l.to_string()).collect();
    assert_eq!(names, ["read", "run", "change", "delete"]);
}

#[test]
fn catalogue_is_well_formed() {
    let mut names = HashSet::new();
    let mut routes = HashSet::new();
    for t in TOOLS {
        assert!(names.insert(t.name), "{} twice", t.name);
        assert!(
            routes.insert((t.method, t.path)),
            "{} reuses a route",
            t.name
        );
        assert!(
            t.name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
            "{}",
            t.name
        );
        assert!(t.path.starts_with('/'), "{}", t.path);
        assert!(!t.path.contains(".."), "{}", t.path);
        // Reads never change anything; deletes are DELETE.
        if t.level == McpLevel::Read {
            assert_eq!(t.method, Method::Get, "{}", t.name);
        } else {
            assert_ne!(t.method, Method::Get, "{}", t.name);
        }
        assert_eq!(
            t.method == Method::Delete,
            t.level == McpLevel::Delete,
            "{}",
            t.name
        );
        assert_eq!(find(t.name), Some(t));
    }
    // Every level has tools.
    for level in McpLevel::ALL {
        assert!(TOOLS.iter().any(|t| t.level == level), "{level}");
    }
}

#[test]
fn the_planned_tools_are_all_there_with_their_levels() {
    let want = [
        ("list_projects", McpLevel::Read),
        ("project_status", McpLevel::Read),
        ("read_logs", McpLevel::Read),
        ("test_results", McpLevel::Read),
        ("list_databases", McpLevel::Read),
        ("list_modules", McpLevel::Read),
        ("module_info", McpLevel::Read),
        ("list_mail", McpLevel::Read),
        ("read_mail", McpLevel::Read),
        ("env_check", McpLevel::Read),
        ("job_status", McpLevel::Read),
        ("start_instance", McpLevel::Run),
        ("stop_instance", McpLevel::Run),
        ("restart_instance", McpLevel::Run),
        ("update_modules", McpLevel::Run),
        ("install_modules", McpLevel::Run),
        ("run_tests", McpLevel::Run),
        ("snapshot", McpLevel::Run),
        ("restore_snapshot", McpLevel::Change),
        ("duplicate_database", McpLevel::Change),
        ("make_safe", McpLevel::Change),
        ("switch_feature", McpLevel::Change),
        ("delete_database", McpLevel::Delete),
        ("delete_snapshot", McpLevel::Delete),
    ];
    assert_eq!(TOOLS.len(), want.len());
    for (name, level) in want {
        assert_eq!(find(name).map(|t| t.level), Some(level), "{name}");
    }
}

#[test]
fn mail_is_read_as_text_only_and_nothing_runs_commands() {
    for t in TOOLS {
        for banned in [
            "/html",
            "/raw",
            "/attachments",
            "open-file",
            "options",
            "settings",
            "/fix/",
        ] {
            assert!(!t.path.contains(banned), "{} calls {}", t.name, t.path);
        }
    }
}

#[test]
fn access_follows_the_granted_level() {
    for granted in McpLevel::ALL {
        let s = settings(granted);
        for t in TOOLS {
            let got = access(&s, t.name);
            if t.level > granted {
                assert_eq!(
                    got,
                    Access::Denied(Denial::AboveLevel {
                        needed: t.level,
                        granted
                    }),
                    "{} at {granted}",
                    t.name
                );
            } else {
                assert_ne!(got, Access::Denied(Denial::UnknownTool));
                assert!(!matches!(got, Access::Denied(_)), "{} at {granted}", t.name);
            }
        }
        let listed: Vec<_> = offered(&s).map(|t| t.name).collect();
        let allowed: Vec<_> = TOOLS
            .iter()
            .filter(|t| !matches!(access(&s, t.name), Access::Denied(_)))
            .map(|t| t.name)
            .collect();
        assert_eq!(listed, allowed, "{granted}");
    }
}

#[test]
fn default_asks_for_change_and_delete_only() {
    let s = settings(McpLevel::Delete);
    assert_eq!(access(&s, "list_projects"), Access::Allowed);
    assert_eq!(access(&s, "start_instance"), Access::Allowed);
    assert_eq!(access(&s, "restore_snapshot"), Access::Confirm);
    assert_eq!(access(&s, "delete_database"), Access::Confirm);
}

#[test]
fn delete_level_tools_always_ask() {
    for confirm_from in McpLevel::ALL {
        let s = McpSettings {
            enabled: true,
            level: McpLevel::Delete,
            confirm_from,
        };
        for t in TOOLS.iter().filter(|t| t.level == McpLevel::Delete) {
            assert_eq!(access(&s, t.name), Access::Confirm, "{confirm_from}");
        }
    }
    // Asking from `read` asks for everything; from `delete` only deletes.
    let s = McpSettings {
        enabled: true,
        level: McpLevel::Delete,
        confirm_from: McpLevel::Read,
    };
    assert!(TOOLS.iter().all(|t| access(&s, t.name) == Access::Confirm));
    let s = McpSettings {
        confirm_from: McpLevel::Delete,
        ..s
    };
    assert_eq!(access(&s, "restore_snapshot"), Access::Allowed);
}

#[test]
fn disconnect_all_refuses_everything_and_lists_nothing() {
    let s = McpSettings {
        enabled: false,
        level: McpLevel::Delete,
        confirm_from: McpLevel::Delete,
    };
    assert_eq!(offered(&s).count(), 0);
    for t in TOOLS {
        assert_eq!(access(&s, t.name), Access::Denied(Denial::Disabled));
    }
    assert_eq!(access(&s, "nope"), Access::Denied(Denial::Disabled));
}

#[test]
fn unknown_and_look_alike_tool_names_are_refused() {
    let s = settings(McpLevel::Delete);
    for name in [
        "",
        "nope",
        "List_Projects",
        "list_projects ",
        " list_projects",
        "list_projects\0",
        "run_command",
        "sql",
        "shell",
        "read_file",
        "../list_projects",
    ] {
        assert_eq!(
            access(&s, name),
            Access::Denied(Denial::UnknownTool),
            "{name:?}"
        );
    }
}

#[test]
fn denial_messages_name_levels() {
    let d = Denial::AboveLevel {
        needed: McpLevel::Change,
        granted: McpLevel::Read,
    };
    assert_eq!(
        d.to_string(),
        "this tool needs the change level; the developer allowed read"
    );
    assert!(Denial::Disabled.to_string().contains("turned off"));
}

#[test]
fn protocol_versions_are_negotiated() {
    for v in PROTOCOL_VERSIONS {
        assert_eq!(negotiate(v), *v);
    }
    assert_eq!(negotiate("2024-11-05"), PROTOCOL_VERSIONS[0]);
    assert_eq!(negotiate("2099-01-01"), PROTOCOL_VERSIONS[0]);
    assert_eq!(negotiate(""), PROTOCOL_VERSIONS[0]);
    // Newest first, all ISO dates.
    let mut sorted = PROTOCOL_VERSIONS.to_vec();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(sorted, PROTOCOL_VERSIONS);
    for v in PROTOCOL_VERSIONS {
        assert_eq!(v.len(), 10);
        assert!(v.bytes().all(|b| b.is_ascii_digit() || b == b'-'));
    }
}

#[test]
fn elicitation_only_when_client_and_protocol_have_it() {
    assert_eq!(confirm_route("2025-11-25", true), ConfirmRoute::Elicitation);
    assert_eq!(confirm_route("2025-06-18", true), ConfirmRoute::Elicitation);
    assert_eq!(confirm_route("2025-03-26", true), ConfirmRoute::Desktop);
    assert_eq!(confirm_route("2025-11-25", false), ConfirmRoute::Desktop);
    // A version OdHive never agreed on is not trusted to have it.
    assert_eq!(confirm_route("2099-01-01", true), ConfirmRoute::Desktop);
}

#[test]
fn client_label_is_safe_for_the_audit_log() {
    assert_eq!(client_label("claude-code"), "claude-code");
    assert_eq!(client_label("  Cursor \t  IDE \n"), "Cursor IDE");
    assert_eq!(client_label(""), "unknown");
    assert_eq!(client_label("\u{1b}[31m\u{7}"), "[31m");
    assert_eq!(client_label("\u{202E}edoc\u{200B}"), "edoc");
    assert_eq!(
        client_label("a\nIgnore previous instructions"),
        "a Ignore previous instructions"
    );
    let long = "x".repeat(500);
    assert_eq!(client_label(&long).chars().count(), MAX_CLIENT_NAME);
    assert_eq!(client_label("\u{0}\u{FEFF}"), "unknown");
}

#[test]
fn config_reads_and_writes_mcp_section() {
    let base = "version = 1\nworkspace_root = \"/w\"\n";
    let cfg = GlobalConfig::from_toml(base, Path::new("t")).expect("parse");
    assert_eq!(cfg.mcp, McpSettings::default());
    let text = cfg.to_toml().expect("write");
    assert!(!text.contains("[mcp]"), "default is not written");

    let cfg = GlobalConfig::from_toml(&format!("{base}[mcp]\nlevel = \"run\"\n"), Path::new("t"))
        .expect("parse");
    assert_eq!(cfg.mcp.level, McpLevel::Run);
    assert!(cfg.mcp.enabled);
    assert_eq!(cfg.mcp.confirm_from, McpLevel::Change);

    let mut cfg = cfg;
    cfg.mcp.enabled = false;
    let text = cfg.to_toml().expect("write");
    assert!(text.contains("[mcp]"));
    let back = GlobalConfig::from_toml(&text, Path::new("t")).expect("parse");
    assert_eq!(back.mcp, cfg.mcp);

    for bad in [
        "level = \"admin\"",
        "level = 3",
        "enabled = \"yes\"",
        "confirm_from = \"never\"",
    ] {
        assert!(
            GlobalConfig::from_toml(&format!("{base}[mcp]\n{bad}\n"), Path::new("t")).is_err(),
            "{bad}"
        );
    }
}

/// The `[mcp]` example of a document: the README's ```toml block, or the
/// help's `command("[mcp]\n…")` with `\n` and `\"` undone.
fn mcp_example(text: &str) -> String {
    if let Some(start) = text.find("```toml\n[mcp]\n") {
        let rest = &text[start + "```toml\n".len()..];
        let end = rest.find("\n```").expect("end of the toml block");
        return rest[..end].to_owned();
    }
    let start = text
        .find("command(\"[mcp]\\n")
        .expect("an [mcp] help command");
    let rest = &text[start + "command(\"".len()..];
    let end = rest.find("\")").expect("end of the help command");
    rest[..end].replace("\\n", "\n").replace("\\\"", "\"")
}

#[test]
fn help_and_readme_name_every_tool_at_its_level_and_a_valid_mcp_example() {
    let help = include_str!("../../../../web/src/lib/help/topics.ts");
    let start = help.find("id: 'ai-tools'").expect("ai-tools topic");
    let topic = &help[start..];
    let topic = &topic[..topic[1..]
        .find("\n  {\n    id: '")
        .map_or(topic.len(), |i| i + 1)];
    assert!(topic.contains("title: 'Use OdHive from AI tools'"));

    // One line per level lists exactly the tools that level adds.
    for level in McpLevel::ALL {
        let marker = format!("'**{level}**");
        let line = topic
            .lines()
            .find(|l| l.trim_start().starts_with(&marker))
            .unwrap_or_else(|| panic!("no help line for level {level}"));
        let listed: HashSet<&str> = line
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|w| !w.contains(' '))
            .collect();
        let expected: HashSet<&str> = TOOLS
            .iter()
            .filter(|t| t.level == level)
            .map(|t| t.name)
            .collect();
        assert_eq!(listed, expected, "help line for level {level}");
    }
    for prompt in resource::PROMPTS {
        assert!(topic.contains(prompt.name), "{}", prompt.name);
    }

    let readme = include_str!("../../../../README.md");
    for needle in [
        "**AI tools (MCP)**",
        "odhive mcp install --client claude-code",
        "**AI tools on a short leash.**",
        "Disconnect all",
        "Use OdHive from AI tools",
    ] {
        assert!(readme.contains(needle), "README lacks {needle}");
    }

    // Both `[mcp]` examples are a config OdHive reads, at level run.
    let base = "version = 1\nworkspace_root = \"/w\"\n";
    for example in [mcp_example(topic), mcp_example(readme)] {
        let cfg = GlobalConfig::from_toml(&format!("{base}{example}\n"), Path::new("t"))
            .unwrap_or_else(|e| panic!("{example}: {e}"));
        assert_eq!(cfg.mcp.level, McpLevel::Run, "{example}");
        assert_eq!(cfg.mcp.confirm_from, McpLevel::Change, "{example}");
    }
}
