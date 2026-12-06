//! MCP confirmations that wait for the developer in OdHive (M22, task 22.2):
//! the route for AI tools that can't ask the person themselves (no MCP
//! elicitation). See [`odhive_core::mcp::ask`].
//!
//! `odhive mcp` opens an ask (`POST /mcp/confirmations`) with the tool and
//! the arguments it was given, reads it until it is decided (`GET
//! /mcp/confirmations/{id}`) and withdraws it when it stops waiting
//! (`DELETE`). The OdHive UI lists the waiting asks and sends the
//! developer's answer (`POST /mcp/confirmations/{id}/answer`). The service
//! only keeps them in memory; it runs nothing itself: after a yes,
//! `odhive mcp` makes the tool's own API call.

use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use odhive_core::mcp::ask::{Ask, AskError, is_ask_id};
use serde::Deserialize;
use serde_json::Value;
use utoipa::ToSchema;

use super::error::{ApiError, ApiResult, ErrorBody};
use super::{Body, Params, Service};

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
