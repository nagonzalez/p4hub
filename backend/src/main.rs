mod api;
mod mcp;
mod p4;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    routing::{get, post},
    Router,
};
use tower_http::{cors::CorsLayer, services::ServeDir, trace::TraceLayer};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    api::AppState,
    p4::{cli::CliP4Client, mock::MockP4Client, P4Client},
};

fn build_router(state: AppState, static_dir: Option<String>) -> Router {
    let mut app = Router::new()
        .route("/api/v1/health", get(api::health))
        .route("/api/v1/topology", get(api::topology))
        .route("/api/v1/depots", get(api::depots))
        .route("/api/v1/streams", get(api::streams))
        .route("/api/v1/changes", get(api::changes))
        .route("/mcp", post(mcp::handle_mcp))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    if let Some(dir) = static_dir {
        app = app.fallback_service(ServeDir::new(dir));
    }

    app
}

fn build_p4_client() -> Arc<dyn P4Client> {
    match std::env::var("P4HUB_PROVIDER").as_deref() {
        Ok("cli") => Arc::new(CliP4Client::from_env()),
        _ => Arc::new(MockP4Client),
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "p4hub_server=info,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let state = AppState {
        p4: build_p4_client(),
    };
    let static_dir = std::env::var("P4HUB_STATIC_DIR").ok();
    let app = build_router(state, static_dir);

    let port: u16 = std::env::var("P4HUB_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3001);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    tracing::info!("p4hub server listening on http://{addr}");

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("failed to bind TCP listener");
    axum::serve(listener, app)
        .await
        .expect("server exited unexpectedly");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
    };
    use serde_json::{json, Value};
    use tower::ServiceExt;

    fn test_app() -> Router {
        let state = AppState {
            p4: Arc::new(MockP4Client),
        };
        build_router(state, None)
    }

    #[tokio::test]
    async fn health_endpoint_returns_ok() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["status"], "ok");
        assert_eq!(json["provider"], "mock");
    }

    #[tokio::test]
    async fn topology_endpoint_returns_mock_cluster() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/topology")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["summary"]["totalServers"], 11);
        assert_eq!(json["summary"]["commitServerCount"], 2);
        assert_eq!(json["summary"]["degradedServers"], 1);
        assert_eq!(json["groups"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn topology_groups_servers_under_multiple_commit_roots() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/topology")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();

        let groups = json["groups"].as_array().unwrap();
        let eu_group = groups
            .iter()
            .find(|g| g["commitServer"]["id"] == "commit-eu-central")
            .expect("second commit server group");
        let member_ids: Vec<&str> = eu_group["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        // Includes a forwarding replica two hops below the edge (multi-hop parent chain)
        // plus the downstream proxy and broker nodes.
        assert_eq!(
            member_ids,
            vec![
                "edge-ap-southeast",
                "broker-eu-central",
                "forwarding-ap-south"
            ]
        );
        assert_eq!(eu_group["memberCount"], 3);
    }

    #[tokio::test]
    async fn mcp_tools_list_and_call_work() {
        let list_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string(),
            ))
            .unwrap();
        let list_res = test_app().oneshot(list_req).await.unwrap();
        assert_eq!(list_res.status(), StatusCode::OK);
        let list_body = to_bytes(list_res.into_body(), usize::MAX).await.unwrap();
        let list_json: Value = serde_json::from_slice(&list_body).unwrap();
        assert_eq!(list_json["result"]["tools"].as_array().unwrap().len(), 5);

        let call_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": { "name": "p4_get_topology", "arguments": {} }
                })
                .to_string(),
            ))
            .unwrap();
        let call_res = test_app().oneshot(call_req).await.unwrap();
        assert_eq!(call_res.status(), StatusCode::OK);
        let call_body = to_bytes(call_res.into_body(), usize::MAX).await.unwrap();
        let call_json: Value = serde_json::from_slice(&call_body).unwrap();
        let text = call_json["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("p4-commit-01"));
    }

    #[tokio::test]
    async fn depots_endpoint_returns_mock_depots() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/depots")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let depots = json.as_array().unwrap();
        assert_eq!(depots.len(), 4);

        let game = depots
            .iter()
            .find(|d| d["name"] == "//game")
            .expect("game depot");
        assert_eq!(game["depotType"], "stream");
        assert_eq!(game["map"], "//game/...");
        assert_eq!(game["streamDepth"], 2);
        let spec = depots
            .iter()
            .find(|d| d["name"] == "//spec")
            .expect("spec depot");
        assert_eq!(spec["depotType"], "spec");
        assert!(spec["streamDepth"].is_null());
    }

    #[tokio::test]
    async fn streams_endpoint_returns_mock_streams_and_supports_depot_filter() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/streams")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 6);

        let filtered = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/streams?depot=//engine")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(filtered.status(), StatusCode::OK);
        let body = to_bytes(filtered.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let streams = json.as_array().unwrap();
        assert_eq!(streams.len(), 2);
        assert!(streams.iter().all(|s| s["depot"] == "engine"));
    }

    #[tokio::test]
    async fn mcp_depots_and_streams_tools_work() {
        let list_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": "p4_list_depots", "arguments": {} }
                })
                .to_string(),
            ))
            .unwrap();
        let list_res = test_app().oneshot(list_req).await.unwrap();
        assert_eq!(list_res.status(), StatusCode::OK);
        let list_body = to_bytes(list_res.into_body(), usize::MAX).await.unwrap();
        let list_json: Value = serde_json::from_slice(&list_body).unwrap();
        let text = list_json["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("//game"));
        assert!(text.contains("//engine"));

        let call_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": { "name": "p4_list_streams", "arguments": { "depot": "game" } }
                })
                .to_string(),
            ))
            .unwrap();
        let call_res = test_app().oneshot(call_req).await.unwrap();
        assert_eq!(call_res.status(), StatusCode::OK);
        let call_body = to_bytes(call_res.into_body(), usize::MAX).await.unwrap();
        let call_json: Value = serde_json::from_slice(&call_body).unwrap();
        let text = call_json["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("//game/main"));
        assert!(!text.contains("//engine"));
    }

    #[tokio::test]
    async fn changes_endpoint_returns_mock_changelists_with_full_field_set() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/changes")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let changes = json.as_array().unwrap();
        // Default limit is 25; the mock dataset has 8 changelists.
        assert_eq!(changes.len(), 8);

        let newest = &changes[0];
        assert_eq!(newest["change"], 48_231);
        assert_eq!(newest["time"], 1_740_086_400);
        assert_eq!(newest["user"], "alice");
        assert_eq!(newest["client"], "alice_game_ws");
        assert_eq!(newest["status"], "submitted");
        assert_eq!(newest["changeType"], "public");
        assert_eq!(newest["path"], "//game/main/...");
        assert!(newest["description"].as_str().unwrap().contains('\n'));

        // Numbered pending changelists surface with real `status: pending`
        // plus a creation time and change type, matching `p4 -ztag changes -l`.
        let pending = changes
            .iter()
            .find(|change| change["status"] == "pending")
            .expect("pending changelist");
        assert!(pending["time"].is_number());
        assert_eq!(pending["changeType"], "public");
    }

    #[tokio::test]
    async fn changes_endpoint_rejects_zero_limit_and_caps_oversized_limits() {
        let zero = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/changes?limit=0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(zero.status(), StatusCode::BAD_REQUEST);

        let capped = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/changes?limit=1000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(capped.status(), StatusCode::OK);
        let body = to_bytes(capped.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        // limit is capped at MAX_CHANGES_LIMIT (200); the mock has 8 entries.
        assert_eq!(json.as_array().unwrap().len(), 8);
    }

    #[tokio::test]
    async fn changes_endpoint_rejects_invalid_depot_filter() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/changes?depot=game%23have")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn changes_endpoint_supports_limit_and_depot_filter() {
        let limited = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/changes?limit=2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(limited.status(), StatusCode::OK);
        let body = to_bytes(limited.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 2);

        let filtered = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/changes?depot=//engine")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(filtered.status(), StatusCode::OK);
        let body = to_bytes(filtered.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let changes = json.as_array().unwrap();
        assert_eq!(changes.len(), 3);
        assert!(changes
            .iter()
            .all(|change| change["path"].as_str().unwrap().starts_with("//engine/")));
    }

    #[tokio::test]
    async fn mcp_p4_list_changes_tool_works() {
        let list_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_list_changes",
                        "arguments": { "limit": 2, "depot": "game" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let list_res = test_app().oneshot(list_req).await.unwrap();
        assert_eq!(list_res.status(), StatusCode::OK);
        let list_body = to_bytes(list_res.into_body(), usize::MAX).await.unwrap();
        let list_json: Value = serde_json::from_slice(&list_body).unwrap();
        let text = list_json["result"]["content"][0]["text"].as_str().unwrap();
        let changes: Value = serde_json::from_str(text).unwrap();
        let changes = changes.as_array().unwrap();
        assert_eq!(changes.len(), 2);
        assert!(changes
            .iter()
            .all(|change| change["path"].as_str().unwrap().starts_with("//game/")));
        assert!(text.contains("alice"));
    }

    #[tokio::test]
    async fn mcp_p4_list_changes_tool_validates_limit() {
        // `limit: 0`, negative, and non-integer values must fail with
        // -32602 instead of reaching `p4 changes -m`.
        for limit in [json!(0), json!(-1), json!("10")] {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "name": "p4_list_changes",
                            "arguments": { "limit": limit }
                        }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            let body_json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body_json["error"]["code"], -32602, "limit {limit:?}");
            assert!(body_json["result"].is_null());
        }
    }

    #[tokio::test]
    async fn mcp_p4_list_changes_tool_validates_depot() {
        // Invalid depot names (e.g. containing `#` spec syntax) and non-string
        // `depot` values must fail with -32602 instead of silently passing.
        for depot in [
            json!("game#have"),
            json!(123),
            json!(true),
            json!(["game"]),
            json!(null),
        ] {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "name": "p4_list_changes",
                            "arguments": { "depot": depot }
                        }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            let body_json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body_json["error"]["code"], -32602, "depot {depot:?}");
            assert!(body_json["result"].is_null());
        }
    }
}
