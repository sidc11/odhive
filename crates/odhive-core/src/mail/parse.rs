//! Reading a caught message: headers, the text and HTML bodies and the
//! attachments, decoded from whatever MIME structure, transfer encoding and
//! charset Odoo (or anything else) used — with `mail-parser`.
//!
//! Nothing here renders anything: the HTML body is handed out as text for
//! the sandboxed view (14.6), attachments only as bytes to download.

use mail_parser::{Address, Message, MessageParser, MessagePart, MimeHeaders, PartType};
use serde::Serialize;

/// Longest subject kept in the index, in characters.
pub const MAX_SUBJECT_CHARS: usize = 300;
/// Addresses kept per field in the index.
pub const MAX_INDEX_ADDRESSES: usize = 20;
/// Characters of the text body kept as a preview in the index.
pub const PREVIEW_CHARS: usize = 160;

/// One mailbox: optional display name and address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Mailbox {
    /// Display name, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Address (`local@domain`); empty when the header had only a name.
    pub address: String,
}

/// What the index keeps of a message (read from its headers and first text
/// part).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Headline {
    /// `Subject`, decoded; empty when missing.
    pub subject: String,
    /// `From`.
    pub from: Vec<Mailbox>,
    /// `To`.
    pub to: Vec<Mailbox>,
    /// `Cc`.
    pub cc: Vec<Mailbox>,
    /// Envelope recipients (`Delivered-To`, Bcc included).
    pub envelope_to: Vec<String>,
    /// `Date` header as Unix seconds, when present and valid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<i64>,
    /// Start of the text body, whitespace collapsed.
    pub preview: String,
    /// Number of attachments.
    pub attachments: usize,
}

/// One attachment, without its bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct AttachmentInfo {
    /// Position among the message's attachments (what
    /// [`attachment`] takes).
    pub index: usize,
    /// File name from the message, or `attachment-<n>` when it has none.
    /// Only ever shown or offered as a download name, never used as a path.
    pub name: String,
    /// `type/subtype`, lowercase.
    pub content_type: String,
    /// Decoded size in bytes.
    pub size: usize,
    /// `Content-ID`, for inline images.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,
}

/// A whole message, decoded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ParsedMail {
    /// The headline fields.
    #[serde(flatten)]
    pub headline: Headline,
    /// `Reply-To`.
    pub reply_to: Vec<Mailbox>,
    /// `Message-ID`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Every header in order, raw values unfolded.
    pub headers: Vec<(String, String)>,
    /// Text body; made from the HTML body when the message has only HTML.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// HTML body as sent (never rendered here).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    /// The attachments.
    pub attachment_list: Vec<AttachmentInfo>,
}

/// An attachment with its decoded bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// What it is.
    pub info: AttachmentInfo,
    /// Decoded bytes.
    pub data: Vec<u8>,
}

fn parser() -> MessageParser {
    MessageParser::default()
}

/// Parses a stored message. Never fails: input that isn't a message at all
/// gives an empty [`ParsedMail`] with the raw bytes as its text.
#[must_use]
pub fn parse(raw: &[u8]) -> ParsedMail {
    let Some(msg) = parser().parse(raw) else {
        return ParsedMail {
            headline: Headline::default(),
            reply_to: Vec::new(),
            message_id: None,
            headers: Vec::new(),
            text: Some(String::from_utf8_lossy(raw).into_owned()),
            html: None,
            attachment_list: Vec::new(),
        };
    };
    let text = msg.body_text(0).map(|t| t.into_owned());
    let html =
        if msg.html_body_count() > 0 && msg.html_part(0).is_some_and(MessagePart::is_text_html) {
            msg.body_html(0).map(|t| t.into_owned())
        } else {
            None
        };
    ParsedMail {
        headline: headline_of(&msg, raw),
        reply_to: mailboxes(msg.reply_to(), usize::MAX),
        message_id: msg.message_id().map(clean),
        headers: msg
            .headers_raw()
            .map(|(k, v)| (clean(k), unfold(v)))
            .collect(),
        text,
        html,
        attachment_list: msg
            .attachments()
            .enumerate()
            .map(|(i, p)| info(i, p))
            .collect(),
    }
}

/// The headline of a stored message (for the index).
#[must_use]
pub fn headline(raw: &[u8]) -> Headline {
    parser()
        .parse(raw)
        .map(|msg| headline_of(&msg, raw))
        .unwrap_or_default()
}

/// Attachment `index` of a stored message, decoded.
#[must_use]
pub fn attachment(raw: &[u8], index: usize) -> Option<Attachment> {
    let msg = parser().parse(raw)?;
    let part = msg.attachments().nth(index)?;
    let data = match &part.body {
        PartType::Message(m) => m.raw_message().to_vec(),
        _ => part.contents().to_vec(),
    };
    Some(Attachment {
        info: info(index, part),
        data,
    })
}

fn headline_of(msg: &Message<'_>, raw: &[u8]) -> Headline {
    let preview = msg
        .body_text(0)
        .map(|t| {
            t.split_whitespace()
                .flat_map(|w| std::iter::once(' ').chain(w.chars()))
                .skip(1)
                .take(PREVIEW_CHARS)
                .collect()
        })
        .unwrap_or_default();
    Headline {
        subject: msg
            .subject()
            .map(|s| clean(s).chars().take(MAX_SUBJECT_CHARS).collect())
            .unwrap_or_default(),
        from: mailboxes(msg.from(), MAX_INDEX_ADDRESSES),
        to: mailboxes(msg.to(), MAX_INDEX_ADDRESSES),
        cc: mailboxes(msg.cc(), MAX_INDEX_ADDRESSES),
        envelope_to: envelope_recipients(raw),
        date: msg
            .date()
            .filter(|d| d.is_valid())
            .map(mail_parser::DateTime::to_timestamp),
        preview,
        attachments: msg.attachment_count(),
    }
}

/// The `Delivered-To` lines the store put in front of the message (only the
/// leading envelope block is read, never the message's own headers).
fn envelope_recipients(raw: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(b"Return-Path:") {
            continue;
        }
        let Some(to) = line.strip_prefix(b"Delivered-To:") else {
            break;
        };
        out.push(clean(String::from_utf8_lossy(to).trim()));
        if out.len() == crate::mail::MAX_RECIPIENTS {
            break;
        }
    }
    out
}

fn mailboxes(addr: Option<&Address<'_>>, max: usize) -> Vec<Mailbox> {
    addr.map(|a| {
        a.iter()
            .take(max)
            .map(|m| Mailbox {
                name: m.name().map(clean).filter(|n| !n.is_empty()),
                address: m.address().map(clean).unwrap_or_default(),
            })
            .collect()
    })
    .unwrap_or_default()
}

fn info(index: usize, part: &MessagePart<'_>) -> AttachmentInfo {
    let content_type = part
        .content_type()
        .map(|ct| match ct.subtype() {
            Some(sub) => format!("{}/{}", ct.ctype(), sub),
            None => ct.ctype().to_owned(),
        })
        .unwrap_or_else(|| "application/octet-stream".to_owned())
        .to_ascii_lowercase();
    let size = match &part.body {
        PartType::Message(m) => m.raw_message().len(),
        _ => part.contents().len(),
    };
    AttachmentInfo {
        index,
        name: part
            .attachment_name()
            .map(clean)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| format!("attachment-{}", index + 1)),
        content_type,
        size,
        content_id: part
            .content_id()
            .map(|c| clean(c.trim_matches(['<', '>'])))
            .filter(|c| !c.is_empty()),
    }
}

/// Drops control characters (a header can carry anything once decoded).
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// Joins folded header lines and drops control characters.
fn unfold(s: &str) -> String {
    s.split(['\r', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

#[cfg(test)]
mod tests;
