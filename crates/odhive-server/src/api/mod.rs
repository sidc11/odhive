//! The REST API under `/api/v1`, described by an OpenAPI document
//! ([`openapi`]) from which the web UI's TypeScript types are generated.
//!
//! Every request must be signed in (session cookie or bearer token, see
//! [`crate::auth`]). Every mutation (any method but `GET`/`HEAD`) must also
//! carry `X-OdHive: 1`: browsers cannot add that header to a cross-site
//! request without a CORS preflight, which OdHive never answers. The `Origin`
//! check, body and time limits are applied app-wide ([`crate::security`]).

pub mod bundle;
pub mod containers;
pub mod databases;
pub mod editor;
pub mod environment;
pub mod error;
pub mod features;
pub mod instances;
mod jobs;
pub mod mail;
pub mod mcp;
pub mod modules;
pub mod odoo_containers;
pub mod options;
pub mod postgres_log;
pub mod presets;
pub mod projects;
pub mod pythons;
pub mod settings;
pub mod sources;
pub mod test_runs;
pub mod test_watch;
pub mod ws;

use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::service::Service;
use error::ApiError;

/// Where the API is mounted.
pub const PREFIX: &str = "/api/v1";

/// Header every mutating request must carry, with value `1`.
pub const MUTATION_HEADER: &str = "x-odhive";

#[derive(OpenApi)]
#[openapi(
    info(
        title = "OdHive API",
        description = "Local API of OdHive, used by its web UI and CLI. Every request needs the session cookie `odhive_session` (set by `/login`) or `Authorization: Bearer <token>`, else 401. Every request other than GET/HEAD must also carry the header `X-OdHive: 1` and, from a browser, OdHive's own `Origin` (403 `forbidden_origin`; a request without `Origin` needs the bearer token). Bodies over 1 MiB get 413 `body_too_large` (uploads: over 32 GiB); a request not answered within 60 s gets 503 `timeout` (uploads: 408 `upload_timeout` after 60 s without data). No CORS headers are ever sent.",
        license(name = "Apache-2.0", identifier = "Apache-2.0")
    ),
    tags(
        (name = "sources", description = "Registered Odoo source trees"),
        (name = "projects", description = "Projects and their instances"),
        (name = "instances", description = "Running Odoo instances"),
        (name = "databases", description = "Odoo databases and the PostgreSQL server they live on"),
        (name = "mail", description = "Mail caught by the projects' mail catchers"),
        (name = "containers", description = "PostgreSQL servers and projects' Odoo OdHive runs in Docker / Podman (off by default)"),
        (name = "features", description = "Feature branches: a git branch of the project's addons with its own database"),
        (name = "presets", description = "Project presets: a project's setup as one shareable file, without secrets or paths"),
        (name = "tests", description = "Running projects' Odoo tests on throwaway databases"),
        (name = "jobs", description = "Background work: source clones and project setups"),
        (name = "mcp", description = "AI tools (MCP): confirmations waiting for the developer, the activity log and Disconnect all"),
        (name = "service", description = "The OdHive service itself"),
    ),
    components(schemas(ws::ClientMessage, ws::ServerMessage))
)]
struct ApiDoc;

fn api_router() -> OpenApiRouter<Service> {
    OpenApiRouter::new()
        .routes(routes!(health))
        .routes(routes!(quit))
        .routes(routes!(crate::auth::create_code))
        .routes(routes!(crate::auth::sign_out))
        .routes(routes!(crate::auth::rotate))
        .routes(routes!(sources::list, sources::add))
        .routes(routes!(sources::clone))
        .routes(routes!(sources::remove))
        .routes(routes!(sources::schema))
        .routes(routes!(projects::list, projects::create))
        .routes(routes!(projects::get, projects::remove))
        .routes(routes!(projects::schema))
        .routes(routes!(projects::add_instance))
        .routes(routes!(projects::odoo_runtime))
        .routes(routes!(options::get, options::put))
        .routes(routes!(options::preview))
        .routes(routes!(options::conf))
        .routes(routes!(options::import))
        .routes(routes!(options::reveal))
        .routes(routes!(projects::setup))
        .routes(routes!(editor::open))
        .routes(routes!(pythons::list))
        .routes(routes!(environment::check))
        .routes(routes!(containers::list, containers::create))
        .routes(routes!(containers::switch))
        .routes(routes!(containers::start))
        .routes(routes!(containers::stop))
        .routes(routes!(containers::remove))
        .routes(routes!(odoo_containers::list))
        .routes(routes!(odoo_containers::remove))
        .routes(routes!(odoo_containers::rebuild))
        .routes(routes!(databases::health))
        .routes(routes!(databases::activity))
        .routes(routes!(databases::list, databases::create))
        .routes(routes!(databases::restore))
        .routes(routes!(databases::delete))
        .routes(routes!(databases::duplicate))
        .routes(routes!(databases::safety))
        .routes(routes!(databases::make_safe))
        .routes(routes!(databases::backup))
        .routes(routes!(databases::list_backups))
        .routes(routes!(
            databases::get_backup_settings,
            databases::put_backup_settings
        ))
        .routes(routes!(
            databases::download_backup,
            databases::delete_backup
        ))
        .routes(routes!(databases::snapshot))
        .routes(routes!(databases::list_snapshots))
        .routes(routes!(databases::restore_snapshot))
        .routes(routes!(databases::delete_snapshot))
        .routes(routes!(postgres_log::get, postgres_log::put))
        .routes(routes!(mail::list, mail::clear))
        .routes(routes!(mail::get, mail::delete))
        .routes(routes!(mail::download))
        .routes(routes!(mail::html))
        .routes(routes!(mail::get_settings, mail::put_settings))
        .routes(routes!(mail::attachment))
        .routes(routes!(bundle::download))
        .routes(routes!(presets::export))
        .routes(routes!(presets::repo_presets))
        .routes(routes!(presets::review))
        .routes(routes!(presets::import))
        .routes(routes!(features::list))
        .routes(routes!(features::preview))
        .routes(routes!(features::switch))
        .routes(routes!(features::create))
        .routes(routes!(features::finish))
        .routes(routes!(test_runs::list, test_runs::start))
        .routes(routes!(test_runs::get))
        .routes(routes!(test_runs::log))
        .routes(routes!(test_runs::results))
        .routes(routes!(test_watch::get, test_watch::put))
        .routes(routes!(jobs::list))
        .routes(routes!(jobs::get))
        .routes(routes!(jobs::cancel))
        .routes(routes!(instances::list))
        .routes(routes!(instances::usage))
        .routes(routes!(instances::start))
        .routes(routes!(instances::stop))
        .routes(routes!(instances::restart))
        .routes(routes!(instances::production_check))
        .routes(routes!(instances::update))
        .routes(routes!(instances::install))
        .routes(routes!(instances::apply_modules))
        .routes(routes!(instances::modules))
        .routes(routes!(modules::list))
        .routes(routes!(modules::get))
        .routes(routes!(instances::confirm_fix))
        .routes(routes!(instances::decline_fix))
        .routes(routes!(instances::logs))
        .routes(routes!(instances::tracebacks))
        .routes(routes!(settings::get, settings::put))
        .routes(routes!(mcp::list, mcp::open))
        .routes(routes!(mcp::get, mcp::withdraw))
        .routes(routes!(mcp::answer))
        .routes(routes!(mcp::activity, mcp::record, mcp::clear_activity))
        .routes(routes!(mcp::access))
        .routes(routes!(mcp::disconnect))
        .routes(routes!(mcp::connect))
        .routes(routes!(mcp::setups))
        .routes(routes!(ws::upgrade))
}

/// The OpenAPI document of the API.
#[must_use]
pub fn openapi() -> utoipa::openapi::OpenApi {
    let (_, doc) = OpenApiRouter::<Service>::with_openapi(ApiDoc::openapi())
        .nest(PREFIX, api_router())
        .split_for_parts();
    doc
}

/// The API routes, mounted at [`PREFIX`]; unknown paths below `/api` get a
/// JSON 404 instead of the web UI.
pub(crate) fn router(service: Service) -> Router {
    let (api, _) = api_router().split_for_parts();
    let auth = service.auth().clone();
    let api = api.fallback(not_found).with_state(service);
    Router::new()
        .nest(PREFIX, api)
        .route("/api", axum::routing::any(not_found))
        .route("/api/{*rest}", axum::routing::any(not_found))
        .layer(middleware::from_fn(require_mutation_header))
        // Outermost: nothing below /api answers before the caller is known.
        .layer(middleware::from_fn_with_state(
            auth,
            crate::auth::require_auth,
        ))
}

async fn not_found() -> ApiError {
    ApiError::not_found("not_found", "no such API route")
}

/// Rejects mutations without `X-OdHive: 1` with `403`.
async fn require_mutation_header(req: Request, next: Next) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD);
    let marked = req
        .headers()
        .get(MUTATION_HEADER)
        .is_some_and(|v| v.as_bytes() == b"1");
    if safe || marked {
        next.run(req).await
    } else {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "missing_header",
            "mutating requests need the header X-OdHive: 1",
        )
        .into_response()
    }
}

/// A JSON body whose rejection is an [`ApiError`].
#[derive(Debug, FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub(crate) struct Body<T>(pub T);

/// Path parameters whose rejection is an [`ApiError`].
#[derive(Debug, FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub(crate) struct Params<T>(pub T);

/// Query parameters whose rejection is an [`ApiError`].
#[derive(Debug, FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(ApiError))]
pub(crate) struct QueryArgs<T>(pub T);

/// Service status.
#[derive(Debug, Clone, Serialize, serde::Deserialize, ToSchema)]
pub struct Health {
    /// OdHive version.
    #[schema(example = "0.1.0")]
    pub version: String,
}

/// Whether the service is up, and its version.
#[utoipa::path(operation_id = "health", get, path = "/health", tag = "service",
    responses((status = OK, description = "Success", body = Health)))]
async fn health() -> Json<Health> {
    Json(Health {
        version: env!("CARGO_PKG_VERSION").to_owned(),
    })
}

/// Ends the service: running jobs are cancelled and the instances it runs
/// are stopped, then it exits. Answers before it begins.
#[utoipa::path(operation_id = "quit", post, path = "/service/quit", tag = "service",
    responses((status = ACCEPTED, description = "The service is shutting down")))]
async fn quit(axum::extract::State(svc): axum::extract::State<Service>) -> StatusCode {
    svc.request_quit();
    StatusCode::ACCEPTED
}
