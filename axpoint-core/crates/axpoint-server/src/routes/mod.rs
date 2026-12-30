//! `/api/*` router aggregation and JSON `404 ROUTE_NOT_FOUND` fallback.

pub(crate) mod analytics;
pub(crate) mod auth;
mod axagent;
mod axflow;
mod axflow_rules;
mod axguard;
mod axhub;
mod axhub_uploads;
mod axops;
pub(crate) mod axsim;
mod data_api;
pub(crate) mod documents;
mod mcp;
pub(crate) mod published;
mod system;
pub(crate) mod xblue;
mod xblueview;

pub(crate) use axhub::{
    open_secret_map, sanitize_dataset_prefix, to_six_field_cron, verify_extension_feed_enabled,
};
pub(crate) use documents::ingest_text_with_deps;

use axpoint_domain::AppError;
use axum::Router;

use crate::state::{AppState, HttpError};

pub(crate) fn api_router(state: AppState) -> Router {
    let api = Router::new()
        .merge(system::router())
        .merge(auth::router())
        .merge(axguard::router())
        .merge(documents::router())
        .merge(axhub::router())
        .merge(analytics::router())
        .merge(data_api::router())
        .merge(xblue::router())
        .merge(axflow::router())
        .merge(axagent::router())
        .merge(published::router())
        .merge(mcp::router())
        .merge(axsim::router())
        .merge(xblueview::router())
        .merge(axops::router())
        .fallback(|| async { HttpError(AppError::NotFound("ROUTE_NOT_FOUND")) });
    Router::new()
        .route(
            "/.well-known/oauth-authorization-server",
            axum::routing::get(mcp::oauth_metadata_handler),
        )
        .nest("/api", api)
        .with_state(state)
}
