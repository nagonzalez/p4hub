use std::sync::Arc;

use axum::{extract::State, http::StatusCode, Json};
use serde::Serialize;

use crate::p4::{P4Client, TopologySnapshot};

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
