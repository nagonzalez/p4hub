use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};

use crate::p4::{Changelist, Depot, P4Client, Stream, TopologySnapshot};

/// Default number of changelists returned by `GET /api/v1/changes`.
pub const DEFAULT_CHANGES_LIMIT: usize = 25;
/// Maximum number of changelists accepted by `GET /api/v1/changes`.
pub const MAX_CHANGES_LIMIT: usize = 200;

#[derive(Clone)]
pub struct AppState {
    pub p4: Arc<dyn P4Client>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub status: &'static str,
    pub version: &'static str,
    pub provider: &'static str,
}

pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        provider: state.p4.provider_name(),
    })
}

pub async fn topology(
    State(state): State<AppState>,
) -> Result<Json<TopologySnapshot>, (StatusCode, String)> {
    state
        .p4
        .get_topology()
        .await
        .map(Json)
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))
}

#[derive(Debug, Deserialize)]
pub struct StreamQuery {
    /// Optional depot filter, e.g. `?depot=game` or `?depot=//game`.
    pub depot: Option<String>,
}

pub async fn depots(
    State(state): State<AppState>,
) -> Result<Json<Vec<Depot>>, (StatusCode, String)> {
    state
        .p4
        .list_depots()
        .await
        .map(Json)
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))
}

pub async fn streams(
    State(state): State<AppState>,
    Query(query): Query<StreamQuery>,
) -> Result<Json<Vec<Stream>>, (StatusCode, String)> {
    state
        .p4
        .list_streams(query.depot.as_deref())
        .await
        .map(Json)
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))
}

#[derive(Debug, Deserialize)]
pub struct ChangesQuery {
    /// Maximum number of changelists to return (default 25, capped at 200).
    pub limit: Option<usize>,
    /// Optional depot filter, e.g. `?depot=game` or `?depot=//game`.
    pub depot: Option<String>,
}

pub async fn changes(
    State(state): State<AppState>,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<Vec<Changelist>>, (StatusCode, String)> {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_CHANGES_LIMIT)
        .min(MAX_CHANGES_LIMIT);
    state
        .p4
        .list_changes(limit, query.depot.as_deref())
        .await
        .map(Json)
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))
}
