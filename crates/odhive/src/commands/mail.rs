//! `odhive mail …`: the inbox of a project's mail catcher, read through the
//! OdHive service (it owns the stores and tells open inboxes about
//! changes). Mail is written by whoever sent it, so nothing of it reaches
//! the terminal unfiltered: control characters (escape sequences included)
//! and bidirectional overrides are shown as `�`. Only `--raw` into a pipe or
//! a file gives the bytes as received.

use std::io::IsTerminal;
use std::process::ExitCode;

use anyhow::{Context, bail};
use hyper::Method;
use odhive_core::mail::parse::Mailbox;
use odhive_core::mail::store::{StoredMail, parse_id};
use odhive_core::names::validate_project_name;
use odhive_server::api::mail::{MailCleared, MailList, MailMessage};
use tokio::io::AsyncWriteExt;

use super::db::{confirm, size};
use super::{print_json, say, table};
use crate::cli::{MailClearArgs, MailCommand, MailListArgs, MailShowArgs};
use crate::client::{API, Client, SLOW_TIMEOUT};

/// Longest subject shown in a list row, in characters.
const SUBJECT_WIDTH: usize = 60;
/// Longest address list shown in a list row, in characters.
const ADDRESS_WIDTH: usize = 32;

pub async fn run(c: &Client, cmd: MailCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        MailCommand::List(a) => list(c, &a).await,
        MailCommand::Show(a) => show(c, &a).await,
        MailCommand::Clear(a) => clear(c, &a).await,
    }
}

/// Checks the project name as the API does; returns the inbox's API path.
fn inbox_path(project: &str) -> anyhow::Result<String> {
    validate_project_name(project).with_context(|| format!("invalid project name {project:?}"))?;
    Ok(format!("{API}/projects/{project}/mail"))
}

/// The list request: search text (percent-encoded) and page size.
fn list_path(a: &MailListArgs) -> anyhow::Result<String> {
    let mut path = format!("{}?limit={}", inbox_path(&a.project)?, a.limit);
    if let Some(q) = a.search.as_deref().filter(|q| !q.is_empty()) {
        path.push_str("&q=");
        path.push_str(&encode(q));
    }
    Ok(path)
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub(super) fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ------------------------------------------------------------------ list

async fn list(c: &Client, a: &MailListArgs) -> anyhow::Result<ExitCode> {
    let page: MailList = c.get(&list_path(a)?).await?.json()?;
    if a.json.json {
        print_json(&page)?;
        return Ok(ExitCode::SUCCESS);
    }
    if page.total == 0 {
        say(format!("no mail caught for {}", a.project));
    } else if page.mails.is_empty() {
        say(format!(
            "no mail of {} matches {:?}",
            a.project,
            clean_line(a.search.as_deref().unwrap_or_default())
        ));
    } else {
        table(
            &["ID", "RECEIVED (UTC)", "FROM", "TO", "SUBJECT"],
            &rows(&page.mails),
        );
        let shown = page.mails.len();
        let mut summary = if a.search.is_some() {
            format!(
                "{shown} of {} matching, {} in the inbox",
                page.matched, page.total
            )
        } else {
            format!("{shown} of {}", page.total)
        };
        summary.push_str(&format!(" ({})", size(page.total_bytes)));
        if shown < page.matched {
            summary.push_str("; -n shows more");
        }
        say(summary);
        say(format!("`odhive mail show {} <id>` shows one", a.project));
    }
    say(catcher_line(&a.project, &page));
    Ok(ExitCode::SUCCESS)
}

/// Whether the catcher runs, and where Odoo's mail goes when it doesn't.
fn catcher_line(project: &str, page: &MailList) -> String {
    match (page.catching, page.port) {
        (true, Some(port)) => format!("the mail catcher of {project} listens on 127.0.0.1:{port}"),
        (true, None) => format!("the mail catcher of {project} is on but not listening"),
        (false, _) => format!(
            "the mail catcher of {project} is off: turn it on on the project's Mail page, or set `catch = true` under `[mail]` in its odhive.toml"
        ),
    }
}

fn rows(mails: &[StoredMail]) -> Vec<Vec<String>> {
    mails
        .iter()
        .map(|m| {
            let h = &m.headline;
            let to = if h.to.is_empty() {
                h.envelope_to.join(", ")
            } else {
                addresses(&h.to)
            };
            let mut subject = clean_line(&h.subject);
            if subject.is_empty() {
                subject = "(no subject)".to_owned();
            }
            if h.attachments > 0 {
                subject.push_str(&format!(" [{} att.]", h.attachments));
            }
            vec![
                m.id.clone(),
                utc(m.received_ms / 1000),
                cut(&addresses(&h.from), ADDRESS_WIDTH),
                cut(&clean_line(&to), ADDRESS_WIDTH),
                cut(&subject, SUBJECT_WIDTH),
            ]
        })
        .collect()
}

/// Bare addresses, comma-separated (names are in `show`).
fn addresses(list: &[Mailbox]) -> String {
    let parts: Vec<String> = list.iter().map(|m| clean_line(&m.address)).collect();
    parts.join(", ")
}

/// `s` cut to `max` characters, with `…` when cut.
pub(super) fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ------------------------------------------------------------------ show

async fn show(c: &Client, a: &MailShowArgs) -> anyhow::Result<ExitCode> {
    let inbox = inbox_path(&a.project)?;
    let id = match &a.id {
        Some(id) => {
            if parse_id(id).is_none() {
                bail!(
                    "invalid mail id {:?}; `odhive mail list {}` shows them",
                    id,
                    a.project
                );
            }
            id.clone()
        }
        None => newest(c, &inbox, &a.project).await?,
    };
    let path = format!("{inbox}/{id}");
    if a.raw {
        return raw(c, &format!("{path}/raw")).await;
    }
    let mail: MailMessage = c.get(&path).await?.json()?;
    if a.json {
        print_json(&mail)?;
        return Ok(ExitCode::SUCCESS);
    }
    for line in render(&mail, a.html, a.headers)? {
        say(line);
    }
    Ok(ExitCode::SUCCESS)
}

/// The id of the newest mail of the inbox.
async fn newest(c: &Client, inbox: &str, project: &str) -> anyhow::Result<String> {
    let page: MailList = c.get(&format!("{inbox}?limit=1")).await?.json()?;
    match page.mails.into_iter().next() {
        Some(m) => Ok(m.id),
        None => bail!("no mail caught for {project}"),
    }
}

/// The lines `show` prints.
fn render(m: &MailMessage, html: bool, headers: bool) -> anyhow::Result<Vec<String>> {
    let p = &m.mail;
    let h = &p.headline;
    let mut out = Vec::new();
    if headers {
        for (name, value) in &p.headers {
            out.push(format!("{}: {}", clean_line(name), clean_line(value)));
        }
    } else {
        let mut field = |name: &str, value: String| {
            if !value.is_empty() {
                out.push(format!("{name:<9} {value}"));
            }
        };
        field("From:", mailboxes(&h.from));
        field("To:", mailboxes(&h.to));
        field("Cc:", mailboxes(&h.cc));
        field("Bcc:", clean_line(&bcc(m).join(", ")));
        field("Reply-To:", mailboxes(&p.reply_to));
        field(
            "Date:",
            h.date
                .map(|d| utc(u64::try_from(d).unwrap_or(0)))
                .unwrap_or_default(),
        );
        field("Subject:", clean_line(&h.subject));
    }
    out.push(format!(
        "{:<9} {} (caught {} UTC, {})",
        "Id:",
        m.id,
        utc(m.received_ms / 1000),
        size(m.size)
    ));
    for a in &p.attachment_list {
        out.push(format!(
            "{:<9} {}. {} ({}, {})",
            "Attached:",
            a.index,
            clean_line(&a.name),
            clean_line(&a.content_type),
            size(a.size as u64)
        ));
    }
    out.push(String::new());
    let body = if html {
        p.html
            .as_deref()
            .context("this mail has no HTML body; leave out --html")?
    } else {
        p.text.as_deref().unwrap_or("(no text body)")
    };
    out.push(clean(body.trim_end()));
    Ok(out)
}

/// Envelope recipients not in To or Cc: the Bcc of the message.
fn bcc(m: &MailMessage) -> Vec<String> {
    let h = &m.mail.headline;
    h.envelope_to
        .iter()
        .filter(|r| {
            !h.to
                .iter()
                .chain(&h.cc)
                .any(|m| m.address.eq_ignore_ascii_case(r))
        })
        .cloned()
        .collect()
}

/// `Name <address>, …`.
fn mailboxes(list: &[Mailbox]) -> String {
    let parts: Vec<String> = list
        .iter()
        .map(|m| match m.name.as_deref().filter(|n| !n.is_empty()) {
            Some(name) => format!("{} <{}>", clean_line(name), clean_line(&m.address)),
            None => clean_line(&m.address),
        })
        .collect();
    parts.join(", ")
}

/// Prints the stored message: as received into a pipe or file, filtered on
/// a terminal.
async fn raw(c: &Client, path: &str) -> anyhow::Result<ExitCode> {
    if std::io::stdout().is_terminal() {
        let mut buf = Vec::new();
        if let Err(reply) = c.download(path, &mut buf).await? {
            reply.check()?;
        }
        say(clean(String::from_utf8_lossy(&buf).trim_end()));
    } else {
        let mut out = tokio::io::stdout();
        if let Err(reply) = c.download(path, &mut out).await? {
            reply.check()?;
        }
        out.flush().await.context("could not write")?;
    }
    Ok(ExitCode::SUCCESS)
}

// ----------------------------------------------------------------- clear

async fn clear(c: &Client, a: &MailClearArgs) -> anyhow::Result<ExitCode> {
    let inbox = inbox_path(&a.project)?;
    if !a.yes {
        confirm(&format!("Delete all mail caught for {}? [y/N] ", a.project)).await?;
    }
    let done: MailCleared = c
        .call(Method::DELETE, &inbox, None::<&()>, SLOW_TIMEOUT)
        .await?
        .json()?;
    say(match done.deleted {
        1 => format!("deleted 1 mail of {}", a.project),
        n => format!("deleted {n} mails of {}", a.project),
    });
    Ok(ExitCode::SUCCESS)
}

// ------------------------------------------------------------- terminal

/// Characters a terminal could act on: controls (C0, DEL, C1) and the
/// bidirectional embeddings, overrides and isolates.
pub(super) fn unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Mail text for the terminal: lines and tabs kept, `\r\n` read as a line
/// end, anything else unsafe shown as `�`.
fn clean(s: &str) -> String {
    s.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            c if unsafe_char(c) => '\u{FFFD}',
            c => c,
        })
        .collect()
}

/// One line of mail text: line breaks and tabs become spaces, anything else
/// unsafe `�`.
pub(super) fn clean_line(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' => ' ',
            c if unsafe_char(c) => '\u{FFFD}',
            c => c,
        })
        .collect()
}

/// `YYYY-MM-DD HH:MM` (UTC) of Unix seconds.
fn utc(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX / 2);
    let (y, m, d) = civil_from_days(days);
    let rest = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60
    )
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use odhive_core::mail::parse::{AttachmentInfo, Headline, ParsedMail};

    fn args(extra: &[&str]) -> crate::cli::MailCommand {
        use clap::Parser;
        let mut argv = vec!["odhive", "mail"];
        argv.extend_from_slice(extra);
        match crate::cli::Cli::try_parse_from(argv)
            .expect("parse")
            .command
        {
            Some(crate::cli::Command::Mail(cmd)) => cmd,
            other => panic!("{other:?}"),
        }
    }

    fn mailbox(name: Option<&str>, address: &str) -> Mailbox {
        Mailbox {
            name: name.map(str::to_owned),
            address: address.to_owned(),
        }
    }

    #[test]
    fn arguments_parse_and_bad_ones_are_refused() {
        let MailCommand::List(l) = args(&["list", "shop", "-s", "reset", "-n", "5"]) else {
            panic!("list");
        };
        assert_eq!((l.search.as_deref(), l.limit), (Some("reset"), 5));
        let MailCommand::Show(s) = args(&["show", "shop"]) else {
            panic!("show");
        };
        assert_eq!(s.id, None);
        let MailCommand::Clear(c) = args(&["clear", "shop", "-y"]) else {
            panic!("clear");
        };
        assert!(c.yes);
        use clap::Parser;
        for bad in [
            &["odhive", "mail", "list", "shop", "-n", "0"][..],
            &["odhive", "mail", "list", "shop", "-n", "501"],
            &["odhive", "mail", "show", "shop", "--raw", "--html"],
            &["odhive", "mail", "clear"],
        ] {
            assert!(crate::cli::Cli::try_parse_from(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn requests_check_names_and_encode_the_search() {
        let MailCommand::List(l) = args(&["list", "shop", "-s", "a&limit=1 é/"]) else {
            panic!("list");
        };
        assert_eq!(
            list_path(&l).expect("path"),
            format!("{API}/projects/shop/mail?limit=20&q=a%26limit%3D1%20%C3%A9%2F")
        );
        let MailCommand::List(l) = args(&["list", "shop", "-s", ""]) else {
            panic!("list");
        };
        assert_eq!(
            list_path(&l).expect("path"),
            format!("{API}/projects/shop/mail?limit=20")
        );
        assert!(inbox_path("../x").is_err());
        assert!(inbox_path("Shop").is_err());
    }

    #[test]
    fn terminal_output_carries_no_control_sequences() {
        let hostile = "a\x1b]52;c;ZXZpbA==\x07b\r\nc\u{9b}31m\u{202E}d\te\x00";
        let text = clean(hostile);
        assert_eq!(text, "a�]52;c;ZXZpbA==�b\nc�31m�d\te�");
        assert!(
            !text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        );
        assert_eq!(clean_line("x\r\ny\tz\x1b"), "x  y z�");
    }

    #[test]
    fn dates_and_cuts_read_well() {
        assert_eq!(utc(0), "1970-01-01 00:00");
        assert_eq!(utc(1_796_385_600), "2026-12-04 12:00");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00");
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(cut("abc", 4), "abc");
    }

    fn message() -> MailMessage {
        MailMessage {
            id: "1796385600000-3".into(),
            received_ms: 1_796_385_600_000,
            size: 2048,
            mail: ParsedMail {
                headline: Headline {
                    subject: "Password reset\x1b[2J".into(),
                    from: vec![mailbox(Some("My Company"), "noreply@example.com")],
                    to: vec![mailbox(None, "admin@example.com")],
                    cc: vec![],
                    envelope_to: vec!["ADMIN@example.com".into(), "audit@example.com".into()],
                    date: Some(1_796_385_540),
                    preview: String::new(),
                    attachments: 1,
                },
                reply_to: vec![],
                message_id: None,
                headers: vec![("Subject".into(), "Password reset\x1b[2J".into())],
                text: Some("Click\r\nhttp://localhost:8069/web/reset\n\n".into()),
                html: Some("<p>Click</p>".into()),
                attachment_list: vec![AttachmentInfo {
                    index: 0,
                    name: "invoice.pdf".into(),
                    content_type: "application/pdf".into(),
                    size: 1536,
                    content_id: None,
                }],
            },
        }
    }

    #[test]
    fn a_mail_shows_its_people_attachments_and_text() {
        let lines = render(&message(), false, false).expect("render");
        assert_eq!(
            lines,
            [
                "From:     My Company <noreply@example.com>",
                "To:       admin@example.com",
                "Bcc:      audit@example.com",
                "Date:     2026-12-04 11:59",
                "Subject:  Password reset�[2J",
                "Id:       1796385600000-3 (caught 2026-12-04 12:00 UTC, 2.0 KB)",
                "Attached: 0. invoice.pdf (application/pdf, 1.5 KB)",
                "",
                "Click\nhttp://localhost:8069/web/reset",
            ]
        );
        let lines = render(&message(), true, true).expect("render");
        assert_eq!(lines[0], "Subject: Password reset�[2J");
        assert_eq!(lines.last().map(String::as_str), Some("<p>Click</p>"));
        let mut plain = message();
        plain.mail.html = None;
        let err = render(&plain, true, false).expect_err("no html");
        assert!(err.to_string().contains("no HTML body"), "{err}");
    }

    #[test]
    fn list_rows_are_short_and_clean() {
        let m = message();
        let row = rows(&[StoredMail {
            id: m.id.clone(),
            received_ms: m.received_ms,
            size: m.size,
            headline: Headline {
                subject: "x".repeat(100),
                to: vec![],
                ..m.mail.headline.clone()
            },
        }])
        .remove(0);
        assert_eq!(row[0], "1796385600000-3");
        assert_eq!(row[1], "2026-12-04 12:00");
        assert_eq!(row[2], "noreply@example.com");
        assert_eq!(row[3], "ADMIN@example.com, audit@exampl…");
        assert_eq!(row[4].chars().count(), SUBJECT_WIDTH);
        assert!(row[4].ends_with('…'));
    }

    #[test]
    fn the_catcher_line_says_how_to_turn_it_on() {
        let page = |catching, port| MailList {
            mails: vec![],
            matched: 0,
            total: 0,
            total_bytes: 0,
            catching,
            port,
        };
        assert!(catcher_line("shop", &page(true, Some(2525))).ends_with("127.0.0.1:2525"));
        assert!(catcher_line("shop", &page(false, None)).contains("catch = true"));
    }
}
