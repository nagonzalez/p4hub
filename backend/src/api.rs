use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};

use crate::p4::{
    normalize_commit_server_filters, Changelist, Depot, P4Client, P4Error, PathSize, Stream,
    TopologySnapshot,
};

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
pub struct CommitServerQuery {
    /// Optional commit server filter, e.g. `?commitServer=commit-a` or the
    /// comma-separated `?commitServer=commit-a,commit-b`.
    #[serde(rename = "commitServer")]
    pub commit_server: Option<String>,
    /// Optional commit group filter, e.g. `?commitGroup=p4-commit-01`. Both
    /// parameters match an entity's `commitGroup`, `serverId`, or
    /// `commitServer`, and may be combined.
    #[serde(rename = "commitGroup")]
    pub commit_group: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct StreamQuery {
    /// Optional depot filter, e.g. `?depot=game` or `?depot=//game`.
    pub depot: Option<String>,
    /// Optional commit server filter, e.g. `?commitServer=commit-a` or the
    /// comma-separated `?commitServer=commit-a,commit-b`.
    #[serde(rename = "commitServer")]
    pub commit_server: Option<String>,
    /// Optional commit group filter, e.g. `?commitGroup=p4-commit-01`. Both
    /// parameters match an entity's `commitGroup`, `serverId`, or
    /// `commitServer`, and may be combined.
    #[serde(rename = "commitGroup")]
    pub commit_group: Option<String>,
}

pub async fn depots(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<Json<Vec<Depot>>, (StatusCode, String)> {
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    state
        .p4
        .list_depots(commit_servers.as_deref())
        .await
        .map(Json)
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))
}

pub async fn streams(
    State(state): State<AppState>,
    Query(query): Query<StreamQuery>,
) -> Result<Json<Vec<Stream>>, (StatusCode, String)> {
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    state
        .p4
        .list_streams(query.depot.as_deref(), commit_servers.as_deref())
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
    /// Optional commit server filter, e.g. `?commitServer=commit-a` or the
    /// comma-separated `?commitServer=commit-a,commit-b`.
    #[serde(rename = "commitServer")]
    pub commit_server: Option<String>,
    /// Optional commit group filter, e.g. `?commitGroup=p4-commit-01`. Both
    /// parameters match an entity's `commitGroup`, `serverId`, or
    /// `commitServer`, and may be combined.
    #[serde(rename = "commitGroup")]
    pub commit_group: Option<String>,
}

pub async fn changes(
    State(state): State<AppState>,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<Vec<Changelist>>, (StatusCode, String)> {
    // `p4 changes -m` requires a positive integer; reject 0 instead of letting
    // it surface as a 502 from the p4 CLI, and clamp oversized limits.
    let limit = match query.limit {
        Some(0) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "limit must be a positive integer (>= 1)".to_string(),
            ))
        }
        Some(limit) => limit.min(MAX_CHANGES_LIMIT),
        None => DEFAULT_CHANGES_LIMIT,
    };
    state
        .p4
        .list_changes(
            limit,
            query.depot.as_deref(),
            normalize_commit_server_filters(
                query.commit_server.as_deref(),
                query.commit_group.as_deref(),
            )
            .as_deref(),
        )
        .await
        .map(Json)
        .map_err(|err| match err {
            // Invalid depot filters / limits are client errors, not p4 faults.
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })
}

#[derive(Debug, Deserialize)]
pub struct SizesQuery {
    /// Optional depot/path spec (defaults to `//...`).
    pub path: Option<String>,
    /// Optional commit server filter, e.g. `?commitServer=commit-a` or the
    /// comma-separated `?commitServer=commit-a,commit-b`.
    #[serde(rename = "commitServer")]
    pub commit_server: Option<String>,
    /// Optional commit group filter, e.g. `?commitGroup=p4-commit-01`. Both
    /// parameters match an entity's `commitGroup`, `serverId`, or
    /// `commitServer`, and may be combined.
    #[serde(rename = "commitGroup")]
    pub commit_group: Option<String>,
}

pub async fn sizes(
    State(state): State<AppState>,
    Query(query): Query<SizesQuery>,
) -> Result<Json<Vec<PathSize>>, (StatusCode, String)> {
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    state
        .p4
        .list_sizes(query.path.as_deref(), commit_servers.as_deref())
        .await
        .map(Json)
        .map_err(|err| match err {
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })
}
