//! `/projects/{name}/mail`: the project's caught mail (the inbox of its
//! mail catcher).
//!
//! The inbox stays readable while the catcher is off. Nothing here renders
//! a message in OdHive's pages: the HTML body is handed out as text, or as
//! its own sandboxed document (`…/html`, see
//! [`crate::security::MAIL_HTML_POLICY`]) for an `<iframe sandbox>`; the
//! raw message and the attachments only as downloads (`application/octet-stream` /
//! `message/rfc822` with `Content-Disposition: attachment`). Message ids
//! from the URL must have the exact form the store writes
//! (`<unix-ms>-<seq>`), so they can never name anything but a message file.
//! New mail, deletes and clears are announced on the WebSocket
//! (`subscribe_mail`).

use std::fmt::Write as _;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use odhive_core::mail::MailSettings;
use odhive_core::mail::catcher::MailEvent;
use odhive_core::mail::parse::{self, Mailbox, ParsedMail};
use odhive_core::mail::store::{self, EmlStore, StoredMail};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Body, Params, QueryArgs};
use crate::security::SandboxedDocument;
use crate::service::Service;

/// Messages per page by default.
pub const DEFAULT_MAIL_LIMIT: usize = 50;
/// Most messages per page.
pub const MAX_MAIL_LIMIT: usize = 500;
/// Longest search text, in characters.
pub const MAX_QUERY_CHARS: usize = 200;

/// Which messages to list.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct MailQuery {
    /// Search text: messages whose subject, sender or recipients (To, Cc
    /// and envelope recipients, names and addresses) contain it, case
    /// ignored. At most 200 characters.
    pub q: Option<String>,
    /// Matching messages to skip (newest first).
    pub offset: Option<usize>,
    /// Messages per page, 1–500 (default 50).
    pub limit: Option<usize>,
}

/// One page of a project's inbox.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MailList {
    /// Messages of this page, newest first.
    pub mails: Vec<StoredMail>,
    /// Messages matching the search (all of them without `q`).
    pub matched: usize,
    /// Messages in the inbox.
    pub total: usize,
    /// Size of the inbox in bytes.
    pub total_bytes: u64,
    /// The catcher is on in the project's settings.
    pub catching: bool,
    /// Port the catcher listens on, while it runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// One message, decoded.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MailMessage {
    /// Message id.
    pub id: String,
    /// When it was caught, Unix milliseconds.
    pub received_ms: u64,
    /// Size of the stored message in bytes.
    pub size: u64,
    /// Headers, bodies and attachments.
    #[serde(flatten)]
    pub mail: ParsedMail,
}

/// How many messages a clear removed.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MailCleared {
    /// Messages deleted.
    pub deleted: usize,
}

/// The project's inbox and a checked message id.
async fn inbox(svc: &Service, name: &str) -> ApiResult<Arc<EmlStore>> {
    let (_, project) = svc.project(name)?;
    svc.mail_store(&project).await
}

fn check_id(id: &str) -> ApiResult<()> {
    store::parse_id(id)
        .map(drop)
        .ok_or_else(|| ApiError::bad_request("bad_mail_id", "not a message id"))
}

fn no_mail(id: &str) -> ApiError {
    ApiError::not_found("mail_not_found", format!("no message {id}"))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))
}

/// The stored bytes of message `id`.
async fn raw(store: Arc<EmlStore>, id: String) -> ApiResult<Vec<u8>> {
    let read_id = id.clone();
    blocking(move || store.raw(&read_id))
        .await?
        .map_err(|e| ApiError::internal(format!("cannot read message {id}: {e}")))?
        .ok_or_else(|| no_mail(&id))
}

/// Whether `mail` matches the lowercase search text `q`.
fn matches(mail: &StoredMail, q: &str) -> bool {
    let h = &mail.headline;
    let has = |s: &str| s.to_lowercase().contains(q);
    let boxes = |list: &[Mailbox]| {
        list.iter()
            .any(|m| has(&m.address) || m.name.as_deref().is_some_and(has))
    };
    has(&h.subject)
        || boxes(&h.from)
        || boxes(&h.to)
        || boxes(&h.cc)
        || h.envelope_to.iter().any(|a| has(a))
}

/// Lists the project's caught mail, newest first, optionally searched.
#[utoipa::path(operation_id = "list_project_mail", get, path = "/projects/{name}/mail", tag = "mail",
    params(("name" = String, Path, description = "Project name"), MailQuery),
    responses(
        (status = OK, description = "Success", body = MailList),
        (status = BAD_REQUEST, description = "Invalid query", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn list(
    State(svc): State<Service>,
    Params(name): Params<String>,
    QueryArgs(q): QueryArgs<MailQuery>,
) -> ApiResult<Json<MailList>> {
    let limit = q.limit.unwrap_or(DEFAULT_MAIL_LIMIT);
    if !(1..=MAX_MAIL_LIMIT).contains(&limit) {
        return Err(ApiError::bad_request(
            "bad_query",
            format!("limit must be 1–{MAX_MAIL_LIMIT}"),
        ));
    }
    let search = q.q.as_deref().map(str::trim).unwrap_or_default();
    if search.chars().count() > MAX_QUERY_CHARS {
        return Err(ApiError::bad_request(
            "bad_query",
            format!("q must be at most {MAX_QUERY_CHARS} characters"),
        ));
    }
    let search = search.to_lowercase();
    let (_, project) = svc.project(&name)?;
    let store = svc.mail_store(&project).await?;
    let (total, total_bytes) = store.usage();
    let all = store.list();
    let found: Vec<StoredMail> = if search.is_empty() {
        all
    } else {
        all.into_iter().filter(|m| matches(m, &search)).collect()
    };
    let matched = found.len();
    let mails = found
        .into_iter()
        .skip(q.offset.unwrap_or(0))
        .take(limit)
        .collect();
    Ok(Json(MailList {
        mails,
        matched,
        total,
        total_bytes,
        catching: project.config.mail.catch,
        port: svc.mail().port(&name).await,
    }))
}

/// One caught message, decoded: headers, text and HTML bodies (as text,
/// never rendered here) and the list of attachments.
#[utoipa::path(operation_id = "get_project_mail", get, path = "/projects/{name}/mail/{id}", tag = "mail",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = OK, description = "Success", body = MailMessage),
        (status = BAD_REQUEST, description = "Not a message id", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or message", body = ErrorBody),
    ))]
pub(super) async fn get(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
) -> ApiResult<Json<MailMessage>> {
    check_id(&id)?;
    let store = inbox(&svc, &name).await?;
    let entry = store.get(&id).ok_or_else(|| no_mail(&id))?;
    let bytes = raw(store, id).await?;
    let mail = blocking(move || parse::parse(&bytes)).await?;
    Ok(Json(MailMessage {
        id: entry.id,
        received_ms: entry.received_ms,
        size: entry.size,
        mail,
    }))
}

/// The HTML body of a caught message as its own document, for an
/// `<iframe sandbox>` in OdHive's pages: `Content-Security-Policy:
/// sandbox; default-src 'none'; img-src data:; …` (no scripts, forms,
/// refreshes or remote content; inline styles only), framed by OdHive's own
/// pages only, never cached.
#[utoipa::path(operation_id = "get_project_mail_html", get, path = "/projects/{name}/mail/{id}/html", tag = "mail",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = OK, description = "The HTML body", content_type = "text/html", body = String),
        (status = BAD_REQUEST, description = "Not a message id", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or message, or the message has no HTML body", body = ErrorBody),
    ))]
pub(super) async fn html(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
) -> ApiResult<Response> {
    check_id(&id)?;
    let store = inbox(&svc, &name).await?;
    let bytes = raw(store, id.clone()).await?;
    let body = blocking(move || parse::parse(&bytes).html)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "mail_html_not_found",
                format!("message {id} has no HTML body"),
            )
        })?;
    let mut resp = (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response();
    resp.extensions_mut().insert(SandboxedDocument);
    Ok(resp)
}

/// The project's mail catcher settings (`[mail]` in its `odhive.toml`).
#[utoipa::path(operation_id = "get_mail_settings", get, path = "/projects/{name}/mail-settings", tag = "mail",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Success", body = MailSettings),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn get_settings(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<MailSettings>> {
    let (_, project) = svc.project(&name)?;
    Ok(Json(project.config.mail))
}

/// Saves the project's mail catcher settings as `[mail]` in its
/// `odhive.toml` and starts, restarts or stops its catcher to match. When
/// the catcher cannot listen (a pinned port is taken) nothing is saved
/// (`409 mail_catcher_unavailable`). Running instances keep sending where
/// they did until their next start, which writes the new `odoo.conf`.
#[utoipa::path(operation_id = "put_mail_settings", put, path = "/projects/{name}/mail-settings", tag = "mail",
    request_body = MailSettings,
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Saved", body = MailSettings),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "A setup of the project runs, the port is pinned elsewhere, or the catcher cannot listen", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "A value is out of range", body = ErrorBody),
    ))]
pub(super) async fn put_settings(
    State(svc): State<Service>,
    Params(name): Params<String>,
    Body(req): Body<MailSettings>,
) -> ApiResult<Json<MailSettings>> {
    req.validate()
        .map_err(|e| ApiError::invalid("invalid_mail_settings", e))?;
    let (cfg, _) = svc.project(&name)?;
    super::projects::ensure_ports_free(&cfg, &name, "mail", [req.port])?;
    let old = svc
        .edit_project(&name, move |c| Ok(std::mem::replace(&mut c.mail, req)))
        .await?;
    let (_, project) = svc.project(&name)?;
    if let Err(e) = svc.mail_port(&project).await {
        // Back to what worked: the catcher as it was.
        svc.edit_project(&name, move |c| {
            c.mail = old;
            Ok(())
        })
        .await?;
        if let Ok((_, project)) = svc.project(&name)
            && let Err(e) = svc.mail_port(&project).await
        {
            tracing::warn!(project = %name, "{}", e.message);
        }
        return Err(e);
    }
    Ok(Json(req))
}

/// Downloads a caught message as it was stored (`.eml`, the envelope kept
/// as `Return-Path` and `Delivered-To` headers in front).
#[utoipa::path(operation_id = "download_project_mail", get, path = "/projects/{name}/mail/{id}/raw", tag = "mail",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = OK, description = "The message", content_type = "message/rfc822", body = Vec<u8>),
        (status = BAD_REQUEST, description = "Not a message id", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or message", body = ErrorBody),
    ))]
pub(super) async fn download(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
) -> ApiResult<Response> {
    check_id(&id)?;
    let store = inbox(&svc, &name).await?;
    // The id passed `check_id` (digits and one `-`): nothing to escape.
    let file = format!("{id}.eml");
    let bytes = raw(store, id).await?;
    Ok(download_response("message/rfc822", &file, bytes))
}

/// Downloads one attachment of a caught message, decoded. Always sent as
/// `application/octet-stream` for download, whatever type the message
/// gave it.
#[utoipa::path(operation_id = "download_project_mail_attachment", get, path = "/projects/{name}/mail/{id}/attachments/{index}", tag = "mail",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Message id"),
        ("index" = usize, Path, description = "Position among the message's attachments"),
    ),
    responses(
        (status = OK, description = "The attachment", content_type = "application/octet-stream", body = Vec<u8>),
        (status = BAD_REQUEST, description = "Not a message id or index", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, message or attachment", body = ErrorBody),
    ))]
pub(super) async fn attachment(
    State(svc): State<Service>,
    Params((name, id, index)): Params<(String, String, usize)>,
) -> ApiResult<Response> {
    check_id(&id)?;
    let store = inbox(&svc, &name).await?;
    let bytes = raw(store, id.clone()).await?;
    let att = blocking(move || parse::attachment(&bytes, index))
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "attachment_not_found",
                format!("message {id} has no attachment {index}"),
            )
        })?;
    Ok(download_response(
        "application/octet-stream",
        &att.info.name,
        att.data,
    ))
}

/// Deletes one caught message.
#[utoipa::path(operation_id = "delete_project_mail", delete, path = "/projects/{name}/mail/{id}", tag = "mail",
    params(
        ("name" = String, Path, description = "Project name"),
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = NO_CONTENT, description = "Deleted"),
        (status = BAD_REQUEST, description = "Not a message id", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or message", body = ErrorBody),
    ))]
pub(super) async fn delete(
    State(svc): State<Service>,
    Params((name, id)): Params<(String, String)>,
) -> ApiResult<StatusCode> {
    check_id(&id)?;
    let store = inbox(&svc, &name).await?;
    let del_id = id.clone();
    let found = blocking(move || store.delete(&del_id))
        .await?
        .map_err(|e| ApiError::internal(format!("cannot delete message {id}: {e}")))?;
    if !found {
        return Err(no_mail(&id));
    }
    svc.mail().publish(MailEvent::Deleted { project: name, id });
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes every caught message of the project.
#[utoipa::path(operation_id = "clear_project_mail", delete, path = "/projects/{name}/mail", tag = "mail",
    params(("name" = String, Path, description = "Project name")),
    responses(
        (status = OK, description = "Cleared", body = MailCleared),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ))]
pub(super) async fn clear(
    State(svc): State<Service>,
    Params(name): Params<String>,
) -> ApiResult<Json<MailCleared>> {
    let store = inbox(&svc, &name).await?;
    let deleted = blocking(move || store.clear())
        .await?
        .map_err(|e| ApiError::internal(format!("cannot clear the inbox: {e}")))?;
    svc.mail().publish(MailEvent::Cleared { project: name });
    Ok(Json(MailCleared { deleted }))
}

/// A download that the browser never shows in place.
fn download_response(content_type: &'static str, file: &str, bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_DISPOSITION, content_disposition(file)),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        bytes,
    )
        .into_response()
}

/// `attachment; filename="…"; filename*=UTF-8''…` (RFC 6266) for a name
/// taken from a message: the plain form keeps only safe ASCII, the encoded
/// form the whole name; path separators and control characters never
/// survive either.
fn content_disposition(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' => '_',
            c => c,
        })
        .filter(|c| !c.is_control())
        .collect();
    let clean = clean.trim().trim_start_matches('.');
    let clean = if clean.is_empty() {
        "attachment"
    } else {
        clean
    };
    let ascii: String = clean
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " ._-()+,@".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::new();
    for b in clean.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_names_are_safe_in_the_header() {
        assert_eq!(
            content_disposition("report.pdf"),
            "attachment; filename=\"report.pdf\"; filename*=UTF-8''report.pdf"
        );
        assert_eq!(
            content_disposition("Rechnung Mai €.pdf"),
            "attachment; filename=\"Rechnung Mai _.pdf\"; filename*=UTF-8''Rechnung%20Mai%20%E2%82%AC.pdf"
        );
        let evil = content_disposition("../../etc/\"passwd\"\r\nX-Evil: 1");
        assert!(!evil.contains(['\r', '\n']), "{evil}");
        assert!(!evil.contains('/'), "{evil}");
        assert_eq!(evil.matches('"').count(), 2, "{evil}");
        assert!(
            evil.starts_with("attachment; filename=\"_.._etc__passwd_X-Evil_ 1\""),
            "{evil}"
        );
        assert_eq!(
            content_disposition("..."),
            "attachment; filename=\"attachment\"; filename*=UTF-8''attachment"
        );
    }

    #[test]
    fn search_looks_at_subject_senders_and_recipients() {
        let mail = StoredMail {
            id: "1-0".into(),
            received_ms: 1,
            size: 1,
            headline: parse::Headline {
                subject: "Password Reset".into(),
                from: vec![Mailbox {
                    name: Some("My Company".into()),
                    address: "noreply@shop.test".into(),
                }],
                to: vec![Mailbox {
                    name: None,
                    address: "admin@shop.test".into(),
                }],
                envelope_to: vec!["hidden@bcc.test".into()],
                ..parse::Headline::default()
            },
        };
        for q in [
            "password",
            "my company",
            "noreply@",
            "admin@shop",
            "bcc.test",
        ] {
            assert!(matches(&mail, q), "{q}");
        }
        assert!(!matches(&mail, "invoice"));
    }
}
