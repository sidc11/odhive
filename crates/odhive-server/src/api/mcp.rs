//! AI tools (MCP) in the service: confirmations that wait for the developer
//! (M22, task 22.2), the activity log and **Disconnect all** (task 22.5).
//!
//! Confirmations are the route for AI tools that can't ask the person
//! themselves (no MCP elicitation). See [`odhive_core::mcp::ask`].
//!
//! `odhive mcp` opens an ask (`POST /mcp/confirmations`) with the tool and
//! the arguments it was given, reads it until it is decided (`GET
//! /mcp/confirmations/{id}`) and withdraws it when it stops waiting
//! (`DELETE`). The OdHive UI lists the waiting asks and sends the
//! developer's answer (`POST /mcp/confirmations/{id}/answer`). The service
//! only keeps them in memory; it runs nothing itself: after a yes,
//! `odhive mcp` makes the tool's own API call.
//!
//! `odhive mcp` reports every tool call, resource read and prompt it
//! handled (`POST /mcp/activity`); the service cleans and masks each report
//! ([`odhive_core::mcp::audit`]) and keeps the newest 500 in memory for the
//! AI activity page (`GET /mcp/activity`). **Disconnect all** (`POST
//! /mcp/access/disconnect`) sets `[mcp] enabled = false` in `config.toml`,
//! which `odhive mcp` reads again on every call, and denies every waiting
//! confirmation; `POST /mcp/access/connect` turns AI access back on with the
//! level unchanged. No MCP tool reaches `/mcp`, so an AI tool can't turn
//! itself back on or rewrite its own record through MCP.
//!
//! `GET /mcp/setup` gives the setup steps per AI tool for the UI's copy
//! buttons ([`odhive_core::mcp::setup`]).

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use odhive_core::mcp::McpSettings;
use odhive_core::mcp::ask::{Ask, AskError, is_ask_id};
use odhive_core::mcp::audit::{MAX_ENTRIES, McpActivity, McpActivityReport};
use odhive_core::mcp::setup::{self, McpSetup};
use serde::Deserialize;
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Body, Params, QueryArgs, Service};

/// A confirmation `odhive mcp` asks the developer for.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenAsk {
    /// The AI tool's name (`clientInfo.name`); cleaned and cut to 64
    /// characters.
    pub client: String,
    /// The MCP tool to be run (one that is not read-only).
    pub tool: String,
    /// Its arguments, checked like the tool call's own.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub arguments: Option<Value>,
}

/// The developer's answer.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AskAnswer {
    /// `true` runs the call once; `false` refuses it.
    pub allow: bool,
}

fn api_error(e: &AskError) -> ApiError {
    match e {
        AskError::UnknownTool => ApiError::invalid("unknown_tool", e.to_string()),
        AskError::Arguments(_) => ApiError::invalid("invalid_arguments", e.to_string()),
        AskError::TooMany => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_asks",
            e.to_string(),
        ),
        AskError::NotFound => ApiError::not_found("ask_not_found", e.to_string()),
        AskError::NotWaiting(_) => ApiError::conflict("ask_not_waiting", e.to_string()),
        AskError::Random(_) => ApiError::internal(e.to_string()),
    }
}

/// `id` when it can be an ask's id; else the ask doesn't exist.
fn ask_id(id: &str) -> ApiResult<&str> {
    if is_ask_id(id) {
        Ok(id)
    } else {
        Err(api_error(&AskError::NotFound))
    }
}

/// MCP confirmations waiting for the developer, oldest first.
#[utoipa::path(operation_id = "list_mcp_asks", get, path = "/mcp/confirmations", tag = "mcp",
    responses((status = OK, description = "Success", body = Vec<Ask>)))]
pub(super) async fn list(State(svc): State<Service>) -> Json<Vec<Ask>> {
    Json(svc.mcp_asks().waiting(Instant::now()))
}

/// Asks the developer before an MCP tool runs (for AI tools that can't
/// show a form). Expires unanswered after 120 s.
#[utoipa::path(operation_id = "open_mcp_ask", post, path = "/mcp/confirmations", tag = "mcp",
    request_body = OpenAsk,
    responses(
        (status = CREATED, description = "Waiting for the developer", body = Ask),
        (status = UNPROCESSABLE_ENTITY, description = "Unknown tool or arguments the tool doesn't take", body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too many confirmations are waiting", body = ErrorBody),
    ))]
pub(super) async fn open(
    State(svc): State<Service>,
    Body(body): Body<OpenAsk>,
) -> ApiResult<(StatusCode, Json<Ask>)> {
    let ask = svc
        .mcp_asks()
        .open(
            Instant::now(),
            &body.client,
            &body.tool,
            body.arguments.as_ref(),
        )
        .map_err(|e| api_error(&e))?;
    tracing::info!(client = %ask.client, tool = %ask.tool, "MCP confirmation waiting for the developer");
    Ok((StatusCode::CREATED, Json(ask)))
}

/// One MCP confirmation; kept 60 s after it stops waiting.
#[utoipa::path(operation_id = "get_mcp_ask", get, path = "/mcp/confirmations/{id}", tag = "mcp",
    params(("id" = String, Path, description = "Confirmation id")),
    responses(
        (status = OK, description = "Success", body = Ask),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
    ))]
pub(super) async fn get(
    State(svc): State<Service>,
    Params(id): Params<String>,
) -> ApiResult<Json<Ask>> {
    let id = ask_id(&id)?;
    svc.mcp_asks()
        .get(Instant::now(), id)
        .map(Json)
        .ok_or_else(|| api_error(&AskError::NotFound))
}

/// Withdraws a waiting MCP confirmation: the AI tool stopped waiting.
#[utoipa::path(operation_id = "withdraw_mcp_ask", delete, path = "/mcp/confirmations/{id}", tag = "mcp",
    params(("id" = String, Path, description = "Confirmation id")),
    responses(
        (status = OK, description = "Withdrawn", body = Ask),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "No longer waiting", body = ErrorBody),
    ))]
pub(super) async fn withdraw(
    State(svc): State<Service>,
    Params(id): Params<String>,
) -> ApiResult<Json<Ask>> {
    let id = ask_id(&id)?;
    let ask = svc
        .mcp_asks()
        .withdraw(Instant::now(), id)
        .map_err(|e| api_error(&e))?;
    Ok(Json(ask))
}

/// The developer allows or refuses a waiting MCP confirmation. An answer
/// can't be changed, and none is taken after it expired.
#[utoipa::path(operation_id = "answer_mcp_ask", post, path = "/mcp/confirmations/{id}/answer", tag = "mcp",
    params(("id" = String, Path, description = "Confirmation id")),
    request_body = AskAnswer,
    responses(
        (status = OK, description = "Answered", body = Ask),
        (status = NOT_FOUND, description = "Not found", body = ErrorBody),
        (status = CONFLICT, description = "No longer waiting", body = ErrorBody),
    ))]
pub(super) async fn answer(
    State(svc): State<Service>,
    Params(id): Params<String>,
    Body(body): Body<AskAnswer>,
) -> ApiResult<Json<Ask>> {
    let id = ask_id(&id)?;
    let ask = svc
        .mcp_asks()
        .answer(Instant::now(), id, body.allow)
        .map_err(|e| api_error(&e))?;
    tracing::info!(
        client = %ask.client,
        tool = %ask.tool,
        answer = ask.state.as_str(),
        "MCP confirmation answered"
    );
    Ok(Json(ask))
}

/// Which activity entries to read.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ActivityQuery {
    /// Entries to return, 1–500 (default 100).
    pub limit: Option<usize>,
    /// Only entries with a larger `seq` (default: all).
    pub after: Option<u64>,
}

/// Entries returned when no limit is given.
pub const DEFAULT_ACTIVITY_LIMIT: usize = 100;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The AI tool calls `odhive mcp` handled, newest first: tool, resource or
/// prompt, client, arguments with secrets masked, and how each ended. Kept
/// in memory only (the newest 500).
#[utoipa::path(operation_id = "list_mcp_activity", get, path = "/mcp/activity", tag = "mcp",
    params(ActivityQuery),
    responses(
        (status = OK, description = "Success", body = Vec<McpActivity>),
        (status = BAD_REQUEST, description = "Invalid request", body = ErrorBody),
    ))]
pub(super) async fn activity(
    State(svc): State<Service>,
    QueryArgs(q): QueryArgs<ActivityQuery>,
) -> ApiResult<Json<Vec<McpActivity>>> {
    let limit = q.limit.unwrap_or(DEFAULT_ACTIVITY_LIMIT);
    if !(1..=MAX_ENTRIES).contains(&limit) {
        return Err(ApiError::bad_request(
            "bad_query",
            format!("limit must be 1–{MAX_ENTRIES}"),
        ));
    }
    Ok(Json(svc.mcp_activity().list(limit, q.after.unwrap_or(0))))
}

/// Records one call `odhive mcp` handled. The report is cleaned and every
/// secret-looking value masked before it is kept.
#[utoipa::path(operation_id = "record_mcp_activity", post, path = "/mcp/activity", tag = "mcp",
    request_body = McpActivityReport,
    responses((status = CREATED, description = "Recorded", body = McpActivity)))]
pub(super) async fn record(
    State(svc): State<Service>,
    Body(report): Body<McpActivityReport>,
) -> (StatusCode, Json<McpActivity>) {
    let entry = svc.mcp_activity().record(now_secs(), &report);
    tracing::info!(
        client = %entry.client,
        kind = ?entry.kind,
        name = %entry.name,
        outcome = entry.outcome.as_str(),
        asked = entry.asked,
        "MCP activity"
    );
    (StatusCode::CREATED, Json(entry))
}

/// Forgets the recorded AI activity.
#[utoipa::path(operation_id = "clear_mcp_activity", delete, path = "/mcp/activity", tag = "mcp",
    responses((status = NO_CONTENT, description = "Cleared")))]
pub(super) async fn clear_activity(State(svc): State<Service>) -> StatusCode {
    svc.mcp_activity().clear();
    tracing::info!("MCP activity cleared");
    StatusCode::NO_CONTENT
}

/// What AI tools may do: `[mcp]` in `config.toml`.
#[utoipa::path(operation_id = "get_mcp_access", get, path = "/mcp/access", tag = "mcp",
    responses((status = OK, description = "Success", body = McpSettings)))]
pub(super) async fn access(State(svc): State<Service>) -> ApiResult<Json<McpSettings>> {
    Ok(Json(svc.config()?.mcp))
}

/// **Disconnect all**: turns AI access off at once (`[mcp] enabled =
/// false`; every MCP call is refused from the next one on) and denies every
/// confirmation still waiting.
#[utoipa::path(operation_id = "disconnect_mcp", post, path = "/mcp/access/disconnect", tag = "mcp",
    responses((status = OK, description = "AI access is off", body = McpSettings)))]
pub(super) async fn disconnect(State(svc): State<Service>) -> ApiResult<Json<McpSettings>> {
    let settings = svc
        .edit_config(|c| {
            c.mcp.enabled = false;
            Ok(c.mcp.clone())
        })
        .await?;
    let denied = svc.mcp_asks().deny_all(Instant::now());
    tracing::info!(denied, "MCP disconnected: AI access is off");
    Ok(Json(settings))
}

/// Turns AI access back on, with the level it had.
#[utoipa::path(operation_id = "connect_mcp", post, path = "/mcp/access/connect", tag = "mcp",
    responses((status = OK, description = "AI access is on", body = McpSettings)))]
pub(super) async fn connect(State(svc): State<Service>) -> ApiResult<Json<McpSettings>> {
    let settings = svc
        .edit_config(|c| {
            c.mcp.enabled = true;
            Ok(c.mcp.clone())
        })
        .await?;
    tracing::info!(level = %settings.level, "MCP connected: AI access is on");
    Ok(Json(settings))
}

/// How to connect each AI tool OdHive knows to `odhive mcp`: the command
/// to run and the config snippet to paste (task 22.6). Only text: OdHive
/// never writes another tool's config.
#[utoipa::path(operation_id = "list_mcp_setups", get, path = "/mcp/setup", tag = "mcp",
    responses((status = OK, description = "Success", body = Vec<McpSetup>)))]
pub(super) async fn setups() -> Json<Vec<McpSetup>> {
    Json(setup::all(&setup::current_program()))
}
