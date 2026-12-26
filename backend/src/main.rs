mod api;
mod mcp;
mod p4;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    routing::{get, post, put},
    Router,
};
use tower_http::{cors::CorsLayer, services::ServeDir, trace::TraceLayer};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    api::AppState,
    p4::{
        cache::{build_cache_store, CacheBackend, CachedP4Client},
        cli::CliP4Client,
        mock::MockP4Client,
        P4Client,
    },
};

fn build_router(state: AppState, static_dir: Option<String>) -> Router {
    let mut app = Router::new()
        .route("/api/v1/health", get(api::health))
        .route("/api/v1/topology", get(api::topology))
        .route("/api/v1/topology/commit-group", put(api::set_commit_group))
        .route("/api/v1/depots", get(api::depots))
        .route("/api/v1/streams", get(api::streams))
        .route("/api/v1/changes", get(api::changes))
        .route("/api/v1/triggers", get(api::triggers))
        .route("/api/v1/protect", get(api::protect))
        .route("/api/v1/license", get(api::license))
        .route("/api/v1/monitor", get(api::monitor))
        .route("/api/v1/upgrades", get(api::upgrades))
        .route("/api/v1/users", get(api::users))
        .route("/api/v1/clients", get(api::clients))
        .route("/api/v1/streamlog", get(api::streamlog))
        .route("/api/v1/sizes", get(api::sizes))
        .route("/api/v1/groups", get(api::groups))
        .route("/mcp", post(mcp::handle_mcp))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    if let Some(dir) = static_dir {
        app = app.fallback_service(ServeDir::new(dir));
    }

    app
}

/// Builds the configured `P4Client` (CLI or mock) wrapped in the caching
/// decorator with the selected cache backend (Valkey default when
/// `VALKEY_URL` is configured, in-process moka otherwise).
async fn build_p4_client() -> Arc<CachedP4Client> {
    let inner: Arc<dyn P4Client> = match std::env::var("P4HUB_PROVIDER").as_deref() {
        Ok("cli") => Arc::new(CliP4Client::from_env()),
        _ => Arc::new(MockP4Client::default()),
    };
    let backend = CacheBackend::resolve(
        std::env::var("P4HUB_CACHE_BACKEND").ok().as_deref(),
        std::env::var("VALKEY_URL").ok().as_deref(),
    );
    let store = build_cache_store(backend, std::env::var("VALKEY_URL").ok().as_deref()).await;
    Arc::new(CachedP4Client::new(
        inner,
        store,
        crate::p4::cache::CacheTtls::from_env(),
    ))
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
        p4: build_p4_client().await,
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

    use crate::p4::cache::{CacheTtls, MokaStore};

    fn test_app() -> Router {
        let state = AppState {
            p4: Arc::new(CachedP4Client::new(
                Arc::new(MockP4Client::default()),
                Arc::new(MokaStore::new()),
                CacheTtls::default(),
            )),
        };
        build_router(state, None)
    }

    async fn get(app: Router, uri: &str) -> axum::response::Response {
        app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap()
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
        // Health exposes the active cache backend, degraded state, and
        // per-endpoint TTLs.
        assert_eq!(json["cache"]["backend"], "moka");
        assert_eq!(json["cache"]["degraded"], false);
        assert_eq!(json["cache"]["ttls"]["topologySecs"], 30);
        assert_eq!(json["cache"]["ttls"]["depotsSecs"], 60);
        assert_eq!(json["cache"]["ttls"]["streamsSecs"], 30);
        assert_eq!(json["cache"]["ttls"]["changesSecs"], 10);
        assert_eq!(json["cache"]["ttls"]["triggersSecs"], 30);
        assert_eq!(json["cache"]["ttls"]["usersSecs"], 300);
        assert_eq!(json["cache"]["ttls"]["clientsSecs"], 300);
        assert_eq!(json["cache"]["ttls"]["streamlogSecs"], 30);
        assert_eq!(json["cache"]["ttls"]["groupsSecs"], 300);
        assert_eq!(json["cache"]["ttls"]["upgradesSecs"], 300);
    }

    #[tokio::test]
    async fn cached_endpoints_expose_cache_headers_and_refresh_bypass() {
        let app = test_app();

        // First query populates the cache: MISS.
        let res = get(app.clone(), "/api/v1/topology").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["x-cache"], "MISS");
        assert_eq!(res.headers()["x-cache-backend"], "moka");

        // Repeated query is served from the cache: HIT.
        let res = get(app.clone(), "/api/v1/topology").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["x-cache"], "HIT");
        assert_eq!(res.headers()["x-cache-backend"], "moka");

        // `?refresh=true` bypasses the cache read: BYPASS ...
        let res = get(app.clone(), "/api/v1/topology?refresh=true").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["x-cache"], "BYPASS");

        // ... and refreshes the stored entry for the next regular request.
        let res = get(app.clone(), "/api/v1/topology").await;
        assert_eq!(res.headers()["x-cache"], "HIT");

        // Different query parameters are distinct cache keys.
        let res = get(app.clone(), "/api/v1/depots?commitServer=commit-eu-central").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/depots?commitServer=commit-eu-central").await;
        assert_eq!(res.headers()["x-cache"], "HIT");
        let res = get(app.clone(), "/api/v1/depots").await;
        assert_eq!(res.headers()["x-cache"], "MISS");

        // Streams, changes, and triggers carry the same cache semantics.
        let res = get(app.clone(), "/api/v1/streams?depot=game").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/streams?depot=game&refresh=1").await;
        assert_eq!(res.headers()["x-cache"], "BYPASS");
        let res = get(app.clone(), "/api/v1/changes?limit=5").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/changes?limit=5").await;
        assert_eq!(res.headers()["x-cache"], "HIT");
        let res = get(app.clone(), "/api/v1/triggers").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/triggers?refresh=true").await;
        assert_eq!(res.headers()["x-cache"], "BYPASS");
        let res = get(app.clone(), "/api/v1/triggers").await;
        assert_eq!(res.headers()["x-cache"], "HIT");

        // Users carry the same cache semantics, including ?refresh=true.
        let res = get(app.clone(), "/api/v1/users").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/users").await;
        assert_eq!(res.headers()["x-cache"], "HIT");
        let res = get(app.clone(), "/api/v1/users?refresh=true").await;
        assert_eq!(res.headers()["x-cache"], "BYPASS");
        // Filtered and unfiltered user queries are distinct cache keys.
        let res = get(app.clone(), "/api/v1/users?commitServer=commit-us-west").await;
        assert_eq!(res.headers()["x-cache"], "MISS");

        // Clients carry the same cache semantics, including ?refresh=true.
        let res = get(app.clone(), "/api/v1/clients").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/clients").await;
        assert_eq!(res.headers()["x-cache"], "HIT");
        let res = get(app.clone(), "/api/v1/clients?refresh=true").await;
        assert_eq!(res.headers()["x-cache"], "BYPASS");
        // Filtered and unfiltered client queries are distinct cache keys.
        let res = get(app.clone(), "/api/v1/clients?commitServer=commit-us-west").await;
        assert_eq!(res.headers()["x-cache"], "MISS");

        // Stream logs carry the same cache semantics, including ?refresh=true.
        let res = get(app.clone(), "/api/v1/streamlog").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/streamlog").await;
        assert_eq!(res.headers()["x-cache"], "HIT");
        let res = get(app.clone(), "/api/v1/streamlog?refresh=true").await;
        assert_eq!(res.headers()["x-cache"], "BYPASS");
        // The stream filter and commit server filters are distinct cache keys.
        let res = get(app.clone(), "/api/v1/streamlog?stream=//game/main").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/streamlog?stream=//game/main").await;
        assert_eq!(res.headers()["x-cache"], "HIT");
        let res = get(app.clone(), "/api/v1/streamlog?commitServer=commit-us-west").await;
        assert_eq!(res.headers()["x-cache"], "MISS");

        // Groups carry the same cache semantics, including ?refresh=true.
        let res = get(app.clone(), "/api/v1/groups").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/groups").await;
        assert_eq!(res.headers()["x-cache"], "HIT");
        let res = get(app.clone(), "/api/v1/groups?refresh=true").await;
        assert_eq!(res.headers()["x-cache"], "BYPASS");
        // Filtered and unfiltered group queries are distinct cache keys.
        let res = get(app.clone(), "/api/v1/groups?commitServer=commit-us-west").await;
        assert_eq!(res.headers()["x-cache"], "MISS");

        // Upgrade steps carry the same cache semantics, including
        // ?refresh=true.
        let res = get(app.clone(), "/api/v1/upgrades").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
        let res = get(app.clone(), "/api/v1/upgrades").await;
        assert_eq!(res.headers()["x-cache"], "HIT");
        let res = get(app.clone(), "/api/v1/upgrades?refresh=true").await;
        assert_eq!(res.headers()["x-cache"], "BYPASS");
        // Filtered and unfiltered upgrade queries are distinct cache keys.
        let res = get(app.clone(), "/api/v1/upgrades?commitServer=commit-us-west").await;
        assert_eq!(res.headers()["x-cache"], "MISS");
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

    /// Every topology server and group exposes the composite
    /// `(commitGroup, serverId)` identity next to the back-compatible
    /// `commitServer`/`id` fields.
    #[tokio::test]
    async fn topology_endpoint_exposes_composite_commit_group_identity() {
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
        let mut group_ids: Vec<(String, String)> = groups
            .iter()
            .map(|group| {
                (
                    group["commitGroup"].as_str().unwrap().to_string(),
                    group["serverId"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        group_ids.sort();
        assert_eq!(
            group_ids,
            vec![
                (
                    "commit-eu-central".to_string(),
                    "commit-eu-central".to_string()
                ),
                ("commit-us-west".to_string(), "commit-us-west".to_string()),
            ]
        );

        // Every server carries commitGroup + serverId; downstream members of
        // each group resolve to their commit root's ServerID.
        let servers = json["servers"].as_array().unwrap();
        assert_eq!(servers.len(), 11);
        for server in servers {
            let id = server["id"].as_str().unwrap();
            assert_eq!(server["serverId"].as_str().unwrap(), id);
            assert!(
                !server["commitGroup"].as_str().unwrap().is_empty(),
                "server {id} missing commitGroup"
            );
        }
        let group_of = |id: &str| {
            servers
                .iter()
                .find(|server| server["id"].as_str().unwrap() == id)
                .unwrap_or_else(|| panic!("missing server {id}"))["commitGroup"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(group_of("edge-us-east"), "commit-us-west");
        assert_eq!(group_of("forwarding-ap-south"), "commit-eu-central");
    }

    /// `?commitGroup=` filters list endpoints exactly like `?commitServer=`,
    /// and the two parameters combine.
    #[tokio::test]
    async fn list_endpoints_support_commit_group_filter() {
        async fn get_json(uri: &str) -> Value {
            let res = test_app()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }

        let depots = get_json("/api/v1/depots?commitGroup=commit-eu-central").await;
        let names: Vec<&str> = depots
            .as_array()
            .unwrap()
            .iter()
            .map(|depot| depot["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["//tools", "//spec", "//partner"]);
        assert!(depots
            .as_array()
            .unwrap()
            .iter()
            .all(|depot| depot["commitGroup"] == "commit-eu-central"
                && depot["serverId"] == "commit-eu-central"));

        let streams = get_json("/api/v1/streams?commitGroup=p4-commit-02").await;
        assert_eq!(streams.as_array().unwrap().len(), 2);

        let changes = get_json("/api/v1/changes?commitGroup=commit-us-west&limit=100").await;
        let changes = changes.as_array().unwrap();
        assert!(!changes.is_empty());
        assert!(changes
            .iter()
            .all(|change| change["commitGroup"] == "commit-us-west"));

        let triggers = get_json("/api/v1/triggers?commitGroup=commit-us-west").await;
        let triggers = triggers.as_array().unwrap();
        assert!(!triggers.is_empty());
        assert!(triggers
            .iter()
            .all(|trigger| trigger["commitGroup"] == "commit-us-west"
                && trigger["serverId"] == "commit-us-west"));

        // Combining commitServer and commitGroup keeps the union semantics.
        let combined =
            get_json("/api/v1/depots?commitServer=commit-eu-central&commitGroup=commit-us-west")
                .await;
        assert_eq!(combined.as_array().unwrap().len(), 5);

        let unknown = get_json("/api/v1/depots?commitGroup=commit-nowhere").await;
        assert_eq!(unknown.as_array().unwrap().len(), 0);

        // The users, clients, and groups endpoints filter identically.
        let users = get_json("/api/v1/users?commitGroup=p4-commit-01").await;
        let users = users.as_array().unwrap();
        assert!(!users.is_empty());
        assert!(users
            .iter()
            .all(|user| user["commitGroup"] == "commit-us-west"));

        let clients = get_json("/api/v1/clients?commitGroup=commit-eu-central").await;
        let clients = clients.as_array().unwrap();
        assert!(!clients.is_empty());
        assert!(clients.iter().all(|client| {
            client["commitGroup"] == "commit-eu-central"
                && client["serverId"] == "commit-eu-central"
        }));

        // The streamlog endpoint filters identically.
        let stream_logs = get_json("/api/v1/streamlog?commitGroup=p4-commit-02").await;
        let stream_logs = stream_logs.as_array().unwrap();
        assert_eq!(stream_logs.len(), 2);
        assert!(stream_logs.iter().all(|entry| {
            entry["commitGroup"] == "commit-eu-central" && entry["serverId"] == "commit-eu-central"
        }));

        let groups = get_json("/api/v1/groups?commitGroup=p4-commit-01").await;
        let groups = groups.as_array().unwrap();
        assert!(!groups.is_empty());
        assert!(groups
            .iter()
            .all(|group| group["commitGroup"] == "commit-us-west"));
    }

    #[tokio::test]
    async fn sizes_endpoint_returns_mock_sizes_and_filters() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sizes")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let rows = json.as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|row| row["commitServer"].is_string()));
        assert!(rows.iter().all(|row| row["commitGroup"].is_string()));
        assert!(rows.iter().all(|row| row["serverId"].is_string()));

        let filtered = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sizes?path=//game/...&commitServer=commit-us-west")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(filtered.status(), StatusCode::OK);
        let body = to_bytes(filtered.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let rows = json.as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["path"], "//game/...");
        assert_eq!(rows[0]["commitServer"], "commit-us-west");

        let invalid = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sizes?path=-a")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn mcp_p4_get_sizes_tool_works_and_validates_args() {
        let call_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_get_sizes",
                        "arguments": { "path": "//tools/...", "commitServer": "commit-eu-central" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let call_res = test_app().oneshot(call_req).await.unwrap();
        assert_eq!(call_res.status(), StatusCode::OK);
        let call_body = to_bytes(call_res.into_body(), usize::MAX).await.unwrap();
        let call_json: Value = serde_json::from_slice(&call_body).unwrap();
        let text = call_json["result"]["content"][0]["text"].as_str().unwrap();
        let rows: Value = serde_json::from_str(text).unwrap();
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["path"], "//tools/...");

        let bad_path_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_get_sizes",
                        "arguments": { "path": "//game#have" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let bad_res = test_app().oneshot(bad_path_req).await.unwrap();
        let bad_body = to_bytes(bad_res.into_body(), usize::MAX).await.unwrap();
        let bad_json: Value = serde_json::from_slice(&bad_body).unwrap();
        assert_eq!(bad_json["error"]["code"], -32602);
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
        let tool_names: Vec<String> = list_json["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(tool_names.len(), 16);
        assert!(tool_names.contains(&"p4_get_sizes".to_string()));
        assert!(tool_names.contains(&"p4_get_triggers".to_string()));
        assert!(tool_names.contains(&"p4_list_upgrades".to_string()));
        assert!(tool_names.contains(&"p4_get_streamlog".to_string()));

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

    /// `p4_get_triggers` returns the mock triggers table with commit server
    /// attribution, and its `commitServer` argument narrows the result.
    #[tokio::test]
    async fn mcp_p4_get_triggers_tool_works() {
        async fn call_triggers(arguments: Value) -> Value {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": { "name": "p4_get_triggers", "arguments": arguments }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }

        let json = call_triggers(json!({})).await;
        assert!(json["error"].is_null(), "unexpected error: {json}");
        let text = json["result"]["content"][0]["text"].as_str().unwrap();
        let triggers: Value = serde_json::from_str(text).unwrap();
        let triggers = triggers.as_array().unwrap();
        assert_eq!(triggers.len(), 6);
        assert!(triggers.iter().all(|trigger| {
            trigger["commitServer"]
                .as_str()
                .is_some_and(|server| server == "commit-us-west" || server == "commit-eu-central")
        }));
        assert!(text.contains("change-submit-notify"));

        // The commitServer argument narrows the table to one commit server.
        let json = call_triggers(json!({ "commitServer": "p4-commit-02" })).await;
        let text = json["result"]["content"][0]["text"].as_str().unwrap();
        let triggers: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = triggers
            .as_array()
            .unwrap()
            .iter()
            .map(|trigger| trigger["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "change-submit-audit",
                "change-submit-audit",
                "spec-form-check"
            ]
        );

        // A non-string commitServer argument is rejected with -32602.
        let json = call_triggers(json!({ "commitServer": 42 })).await;
        assert_eq!(json["error"]["code"], -32602);
    }

    /// `GET /api/v1/triggers` returns the mock triggers table with camelCase
    /// fields, commit server attribution, and `?commitServer=` filtering.
    #[tokio::test]
    async fn triggers_endpoint_returns_mock_triggers() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/triggers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let triggers = json.as_array().unwrap();
        assert_eq!(triggers.len(), 6);
        let first = &triggers[0];
        assert_eq!(first["name"], "change-submit-notify");
        assert_eq!(first["triggerType"], "change-submit");
        assert_eq!(first["path"], "//game/...");
        assert_eq!(first["command"], "/usr/local/bin/notify-submit %a %g %p");
        assert_eq!(first["index"], 0);
        assert_eq!(first["commitServer"], "commit-us-west");
        assert_eq!(first["commitGroup"], "commit-us-west");
        assert_eq!(first["serverId"], "commit-us-west");

        // `?commitServer=` narrows the table and accepts server names.
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/triggers?commitServer=p4-commit-02")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let names: Vec<&str> = json
            .as_array()
            .unwrap()
            .iter()
            .map(|trigger| trigger["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "change-submit-audit",
                "change-submit-audit",
                "spec-form-check"
            ]
        );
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
        // 2 depots on `commit-us-west` and 3 on `commit-eu-central`.
        assert_eq!(depots.len(), 5);

        let game = depots
            .iter()
            .find(|d| d["name"] == "//game")
            .expect("game depot");
        assert_eq!(game["depotType"], "stream");
        assert_eq!(game["map"], "//game/...");
        assert_eq!(game["streamDepth"], 2);
        // Every depot carries the commit server it lives on.
        assert_eq!(game["commitServer"], "commit-us-west");
        let spec = depots
            .iter()
            .find(|d| d["name"] == "//spec")
            .expect("spec depot");
        assert_eq!(spec["depotType"], "spec");
        assert!(spec["streamDepth"].is_null());
        assert_eq!(spec["commitServer"], "commit-eu-central");
    }

    #[tokio::test]
    async fn depots_endpoint_supports_commit_server_filter() {
        let single = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/depots?commitServer=commit-eu-central")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(single.status(), StatusCode::OK);
        let body = to_bytes(single.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let depots = json.as_array().unwrap();
        let names: Vec<&str> = depots.iter().map(|d| d["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["//tools", "//spec", "//partner"]);
        assert!(depots
            .iter()
            .all(|depot| depot["commitServer"] == "commit-eu-central"));

        // Comma-separated ids combine several commit servers; the mock also
        // accepts each server's `p4` name.
        let multiple = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/depots?commitServer=p4-commit-01,commit-eu-central")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(multiple.status(), StatusCode::OK);
        let body = to_bytes(multiple.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 5);

        // An unknown commit server simply matches nothing.
        let unknown = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/depots?commitServer=commit-nowhere")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::OK);
        let body = to_bytes(unknown.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 0);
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
        // 5 streams in us-west and 2 in eu-central.
        assert_eq!(json.as_array().unwrap().len(), 7);
        assert!(json
            .as_array()
            .unwrap()
            .iter()
            .all(|stream| stream["commitServer"].is_string()));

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
    async fn streams_endpoint_supports_commit_server_filter() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/streams?commitServer=commit-eu-central")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let streams = json.as_array().unwrap();
        let names: Vec<&str> = streams
            .iter()
            .map(|stream| stream["stream"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["//tools/main", "//tools/integration"]);

        // The depot and commit server filters combine: `//tools` lives only in
        // eu-central, so asking for it on us-west yields nothing.
        let combined = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/streams?depot=tools&commitServer=commit-us-west")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(combined.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 0);

        let combined = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/streams?depot=tools&commitServer=commit-eu-central")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(combined.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 2);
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
        // Default limit is 25; the mock dataset has 10 changelists across both
        // commit servers.
        assert_eq!(changes.len(), 10);

        let newest = &changes[0];
        assert_eq!(newest["change"], 48_232);
        assert_eq!(newest["time"], 1_740_172_800);
        assert_eq!(newest["user"], "franz");
        assert_eq!(newest["client"], "franz_tools_ws");
        assert_eq!(newest["status"], "submitted");
        assert_eq!(newest["changeType"], "public");
        assert_eq!(newest["path"], "//tools/integration/...");
        // Merged cross-server ordering: the newest us-west changelist follows.
        assert_eq!(changes[1]["change"], 48_231);
        assert_eq!(changes[1]["commitServer"], "commit-us-west");
        // Multiline descriptions survive the merge untouched.
        assert!(changes[1]["description"].as_str().unwrap().contains('\n'));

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
        // limit is capped at MAX_CHANGES_LIMIT (200); the mock has 10 entries.
        assert_eq!(json.as_array().unwrap().len(), 10);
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

    #[tokio::test]
    async fn changes_endpoint_supports_commit_server_filter() {
        let us_west = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/changes?commitServer=p4-commit-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(us_west.status(), StatusCode::OK);
        let body = to_bytes(us_west.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let changes = json.as_array().unwrap();
        // 6 changelists were submitted to the us-west commit server.
        assert_eq!(changes.len(), 6);
        assert!(changes
            .iter()
            .all(|change| change["commitServer"] == "commit-us-west"));
        // Merged newest-first ordering still holds within one server.
        assert_eq!(changes[0]["change"], 48_231);

        // Several commit servers at once, combined with the depot filter.
        let combined = test_app()
            .oneshot(
                Request::builder()
                    .uri(
                        "/api/v1/changes?depot=tools&commitServer=commit-us-west,commit-eu-central",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(combined.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let changes = json.as_array().unwrap();
        // //tools changelists exist only on the eu-central commit server.
        assert_eq!(changes.len(), 2);
        assert!(changes
            .iter()
            .all(|change| change["path"].as_str().unwrap().starts_with("//tools/")));

        // A limit applies after the cross-server merge.
        let limited = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/changes?limit=3&commitServer=commit-eu-central")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(limited.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let numbers: Vec<u64> = json
            .as_array()
            .unwrap()
            .iter()
            .map(|change| change["change"].as_u64().unwrap())
            .collect();
        assert_eq!(numbers, vec![48_232, 48_229, 48_226]);
    }

    #[tokio::test]
    async fn mcp_list_tools_support_commit_server_filter() {
        async fn call(arguments: Value) -> Value {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": { "name": "p4_list_depots", "arguments": arguments }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice(&body).unwrap()
        }

        let filtered = call(json!({ "commitServer": "commit-eu-central" })).await;
        assert!(filtered["error"].is_null(), "{filtered:?}");
        let text = filtered["result"]["content"][0]["text"].as_str().unwrap();
        let depots: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = depots
            .as_array()
            .unwrap()
            .iter()
            .map(|depot| depot["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["//tools", "//spec", "//partner"]);

        // A comma-separated list of commit servers aggregates both.
        let combined = call(json!({ "commitServer": " commit-us-west , p4-commit-02 " })).await;
        let text = combined["result"]["content"][0]["text"].as_str().unwrap();
        let depots: Value = serde_json::from_str(text).unwrap();
        assert_eq!(depots.as_array().unwrap().len(), 5);

        let unknown = call(json!({ "commitServer": "commit-nowhere" })).await;
        let text = unknown["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            0
        );

        // The `commitGroup` argument filters exactly like `commitServer`, and
        // the two arguments combine.
        let by_group = call(json!({ "commitGroup": "commit-eu-central" })).await;
        assert!(by_group["error"].is_null(), "{by_group:?}");
        let text = by_group["result"]["content"][0]["text"].as_str().unwrap();
        let depots: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = depots
            .as_array()
            .unwrap()
            .iter()
            .map(|depot| depot["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["//tools", "//spec", "//partner"]);

        let combined = call(json!({
            "commitServer": "commit-eu-central",
            "commitGroup": "commit-us-west"
        }))
        .await;
        let text = combined["result"]["content"][0]["text"].as_str().unwrap();
        let depots: Value = serde_json::from_str(text).unwrap();
        assert_eq!(depots.as_array().unwrap().len(), 5);
    }

    #[tokio::test]
    async fn mcp_list_tools_validate_commit_server_and_depot_arguments() {
        for (tool, arguments) in [
            ("p4_list_depots", json!({ "commitServer": 123 })),
            ("p4_list_depots", json!({ "commitServer": ["commit-a"] })),
            ("p4_list_depots", json!({ "commitServer": null })),
            (
                "p4_list_streams",
                json!({ "depot": "game", "commitServer": true }),
            ),
            ("p4_list_changes", json!({ "limit": 5, "commitServer": 42 })),
            (
                "p4_list_changes",
                json!({ "depot": "game", "commitServer": null }),
            ),
            ("p4_list_depots", json!({ "commitGroup": 123 })),
            (
                "p4_list_streams",
                json!({ "depot": "game", "commitGroup": ["commit-a"] }),
            ),
            (
                "p4_list_changes",
                json!({ "limit": 5, "commitGroup": true }),
            ),
            ("p4_list_monitor", json!({ "commitServer": 123 })),
            ("p4_list_monitor", json!({ "commitGroup": ["commit-a"] })),
            ("p4_list_upgrades", json!({ "commitServer": 123 })),
            ("p4_list_upgrades", json!({ "commitGroup": ["commit-a"] })),
            ("p4_list_users", json!({ "commitServer": 123 })),
            ("p4_list_users", json!({ "commitGroup": ["commit-a"] })),
            ("p4_list_users", json!({ "commitServer": null })),
            ("p4_list_clients", json!({ "commitServer": 123 })),
            ("p4_list_clients", json!({ "commitGroup": ["commit-a"] })),
            ("p4_list_clients", json!({ "commitServer": null })),
            ("p4_list_groups", json!({ "commitServer": 123 })),
            ("p4_list_groups", json!({ "commitGroup": ["commit-a"] })),
            ("p4_list_groups", json!({ "commitServer": null })),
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
                        "params": { "name": tool, "arguments": arguments }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            let body_json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body_json["error"]["code"], -32602, "{tool} {arguments:?}");
            assert!(body_json["result"].is_null());
        }
    }

    #[tokio::test]
    async fn mcp_stream_and_change_tools_forward_commit_server_filter() {
        let streams_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_list_streams",
                        "arguments": { "depot": "tools", "commitServer": "commit-eu-central" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(streams_req).await.unwrap();
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let text = body_json["result"]["content"][0]["text"].as_str().unwrap();
        let streams: Value = serde_json::from_str(text).unwrap();
        assert_eq!(streams.as_array().unwrap().len(), 2);

        let changes_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_list_changes",
                        "arguments": { "limit": 2, "commitServer": "p4-commit-02" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(changes_req).await.unwrap();
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let text = body_json["result"]["content"][0]["text"].as_str().unwrap();
        let changes: Value = serde_json::from_str(text).unwrap();
        let numbers: Vec<u64> = changes
            .as_array()
            .unwrap()
            .iter()
            .map(|change| change["change"].as_u64().unwrap())
            .collect();
        assert_eq!(numbers, vec![48_232, 48_229]);
        assert!(text.contains("franz"));
    }

    #[tokio::test]
    async fn mcp_tools_list_advertises_commit_server_filter() {
        let req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(req).await.unwrap();
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let tools = body_json["result"]["tools"].as_array().unwrap();
        for name in [
            "p4_list_depots",
            "p4_list_streams",
            "p4_list_changes",
            "p4_get_protect",
            "p4_get_license",
            "p4_list_monitor",
            "p4_list_upgrades",
            "p4_list_users",
            "p4_list_clients",
            "p4_get_streamlog",
            "p4_list_groups",
        ] {
            let tool = tools
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap_or_else(|| panic!("missing tool {name}"));
            assert!(
                tool["inputSchema"]["properties"]["commitServer"].is_object(),
                "{name} must advertise the commitServer filter"
            );
            assert!(
                tool["inputSchema"]["properties"]["commitGroup"].is_object(),
                "{name} must advertise the commitGroup filter"
            );
        }
        assert!(
            tools
                .iter()
                .any(|tool| tool["name"] == "p4_set_commit_group"),
            "tools/list must advertise p4_set_commit_group"
        );
    }

    #[tokio::test]
    async fn set_commit_group_endpoint_updates_and_invalidates_cache() {
        let app = test_app();

        // Warm topology cache before relabeling.
        let warm = get(app.clone(), "/api/v1/topology").await;
        assert_eq!(warm.status(), StatusCode::OK);
        assert_eq!(warm.headers().get("x-cache").unwrap(), "MISS");

        let hit = get(app.clone(), "/api/v1/topology").await;
        assert_eq!(hit.headers().get("x-cache").unwrap(), "HIT");

        // Relabel via PUT /api/v1/topology/commit-group.
        let req = Request::builder()
            .method("PUT")
            .uri("/api/v1/topology/commit-group")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "serverId": "commit-us-west",
                    "currentCommitGroup": "commit-us-west",
                    "newCommitGroup": "studio-us-west"
                })
                .to_string(),
            ))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let payload: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(payload["serverId"], "commit-us-west");
        assert_eq!(payload["previousCommitGroup"], "commit-us-west");
        assert_eq!(payload["commitGroup"], "studio-us-west");
        assert_eq!(payload["property"], "p4hub.commitGroup");

        // Topology cache was invalidated immediately and shows the new label.
        let after = get(app, "/api/v1/topology").await;
        assert_eq!(after.headers().get("x-cache").unwrap(), "MISS");
        let body = to_bytes(after.into_body(), usize::MAX).await.unwrap();
        let snapshot: Value = serde_json::from_slice(&body).unwrap();
        let group = snapshot["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["serverId"] == "commit-us-west")
            .expect("us-west group");
        assert_eq!(group["commitGroup"], "studio-us-west");
    }

    #[tokio::test]
    async fn set_commit_group_endpoint_rejects_invalid_labels() {
        let req = Request::builder()
            .method("PUT")
            .uri("/api/v1/topology/commit-group")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "serverId": "commit-us-west",
                    "currentCommitGroup": "commit-us-west",
                    "newCommitGroup": "bad/label"
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn mcp_set_commit_group_updates_label() {
        let req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 7,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_set_commit_group",
                        "arguments": {
                            "serverId": "commit-eu-central",
                            "currentCommitGroup": "commit-eu-central",
                            "newCommitGroup": "studio-eu"
                        }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let text = body_json["result"]["content"][0]["text"].as_str().unwrap();
        let result: Value = serde_json::from_str(text).unwrap();
        assert_eq!(result["commitGroup"], "studio-eu");
        assert_eq!(result["property"], "p4hub.commitGroup");
    }

    /// `GET /api/v1/users` exposes every mock user with the complete
    /// `p4 -ztag users` field set and commit server attribution.
    #[tokio::test]
    async fn users_endpoint_returns_mock_users_with_full_field_set() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/users")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let users = json.as_array().unwrap();
        // The mock dataset has 10 users across both commit servers.
        assert_eq!(users.len(), 10);

        let alice = users
            .iter()
            .find(|user| user["user"] == "alice")
            .expect("alice");
        assert_eq!(alice["email"], "alice@example.com");
        assert_eq!(alice["fullName"], "Alice Anderson");
        assert_eq!(alice["update"], 1_738_150_000);
        assert_eq!(alice["access"], 1_740_086_400);
        assert_eq!(alice["accessCount"], 4_521);
        assert_eq!(alice["userType"], "regular");
        assert_eq!(alice["authMethod"], "perforce");
        assert_eq!(alice["commitServer"], "commit-us-west");
        assert_eq!(alice["commitGroup"], "commit-us-west");
        assert_eq!(alice["serverId"], "commit-us-west");

        // Service accounts omit the optional email/full name fields without
        // breaking the record.
        let service = users
            .iter()
            .find(|user| user["user"] == "build-service")
            .expect("build-service");
        assert!(service["email"].is_null());
        assert!(service["fullName"].is_null());
        assert_eq!(service["userType"], "service");
    }

    /// `?commitServer=` / `?commitGroup=` narrow the user list to the
    /// requested commit servers; unknown identifiers match nothing.
    #[tokio::test]
    async fn users_endpoint_supports_commit_server_filter() {
        async fn get_json(uri: &str) -> Value {
            let res = test_app()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }

        // Either spelling of the commit server identifier is accepted.
        let by_id = get_json("/api/v1/users?commitServer=commit-eu-central").await;
        let by_name = get_json("/api/v1/users?commitServer=p4-commit-02").await;
        assert_eq!(by_id, by_name);
        let names: Vec<&str> = by_id
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["user"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["carol", "ci-runner", "franz", "lena"]);

        // Comma-separated filters aggregate both commit servers.
        let combined =
            get_json("/api/v1/users?commitServer=commit-us-west,commit-eu-central").await;
        assert_eq!(combined.as_array().unwrap().len(), 10);

        let unknown = get_json("/api/v1/users?commitServer=commit-nowhere").await;
        assert_eq!(unknown.as_array().unwrap().len(), 0);
    }

    /// The `p4_list_users` MCP tool returns the full user field set and
    /// honors the shared `commitServer` / `commitGroup` filters.
    #[tokio::test]
    async fn mcp_p4_list_users_tool_works() {
        async fn call(arguments: Value) -> Value {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": { "name": "p4_list_users", "arguments": arguments }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice(&body).unwrap()
        }

        let all = call(json!({})).await;
        assert!(all["error"].is_null(), "{all:?}");
        let text = all["result"]["content"][0]["text"].as_str().unwrap();
        let users: Value = serde_json::from_str(text).unwrap();
        assert_eq!(users.as_array().unwrap().len(), 10);
        assert!(text.contains("alice"));
        assert!(text.contains("build-service"));

        let filtered = call(json!({ "commitServer": "commit-us-west" })).await;
        assert!(filtered["error"].is_null(), "{filtered:?}");
        let text = filtered["result"]["content"][0]["text"].as_str().unwrap();
        let users: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = users
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["user"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["alice", "bob", "build-service", "dave", "erin", "p4monitor"]
        );

        let unknown = call(json!({ "commitServer": "commit-nowhere" })).await;
        let text = unknown["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    #[tokio::test]
    async fn protect_endpoint_returns_tables_and_filters_by_commit_server() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/protect")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let tables: Value = serde_json::from_slice(&body).unwrap();
        let arr = tables.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["commitServer"], "commit-us-west");
        assert_eq!(arr[0]["commitGroup"], "commit-us-west");
        assert_eq!(arr[0]["serverId"], "commit-us-west");
        assert!(!arr[0]["protections"].as_array().unwrap().is_empty());

        let filtered_res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/protect?commitServer=p4-commit-02")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(filtered_res.status(), StatusCode::OK);
        let body = to_bytes(filtered_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let filtered: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(filtered.as_array().unwrap().len(), 1);
        assert_eq!(filtered[0]["commitServer"], "commit-eu-central");
    }

    #[tokio::test]
    async fn license_endpoint_returns_mock_licenses_with_full_field_set() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/license")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let licenses = json.as_array().unwrap();
        // One merged license entry per commit server across both mock servers.
        assert_eq!(licenses.len(), 2);

        // Licensed server: the merged `p4 -ztag license -o` spec fields and
        // `p4 -ztag license -u` usage fields both come through.
        let licensed = licenses
            .iter()
            .find(|license| license["commitServer"] == "commit-us-west")
            .expect("licensed server entry");
        assert_eq!(licensed["license"], "osdc");
        assert_eq!(licensed["licenseExpires"], "2027-06-30");
        assert_eq!(licensed["customer"], "Acme Game Studios");
        assert!(!licensed["capabilities"].as_array().unwrap().is_empty());
        assert_eq!(licensed["isLicensed"], true);
        assert!(licensed["userCount"].is_number());
        assert!(licensed["userLimit"].is_number());
        assert_eq!(licensed["commitServer"], "commit-us-west");
        assert_eq!(licensed["commitGroup"], "commit-us-west");
        assert_eq!(licensed["serverId"], "commit-us-west");

        // Unlicensed server: `license -o` failed, so the spec fields are
        // null, but the `license -u` usage fields still report the limits.
        let unlicensed = licenses
            .iter()
            .find(|license| license["commitServer"] == "commit-eu-central")
            .expect("unlicensed server entry");
        assert_eq!(unlicensed["isLicensed"], false);
        assert!(unlicensed["license"].is_null());
        assert!(unlicensed["licenseExpires"].is_null());
        assert_eq!(unlicensed["userLimit"], 5);
        assert!(unlicensed["capabilities"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn license_endpoint_supports_commit_server_filter() {
        let single = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/license?commitServer=commit-eu-central")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(single.status(), StatusCode::OK);
        let body = to_bytes(single.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let licenses = json.as_array().unwrap();
        assert_eq!(licenses.len(), 1);
        assert!(licenses
            .iter()
            .all(|license| license["commitServer"] == "commit-eu-central"));

        // The `commitGroup` parameter filters exactly like `commitServer`.
        let by_group = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/license?commitGroup=commit-us-west")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(by_group.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let licenses = json.as_array().unwrap();
        assert_eq!(licenses.len(), 1);

        // An unknown commit server simply matches nothing.
        let unknown = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/license?commitServer=commit-nowhere")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::OK);
        let body = to_bytes(unknown.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 0);
    }

    /// `GET /api/v1/monitor` exposes the read-only `p4 monitor show` view:
    /// every mock commit server is represented, processes are merged
    /// newest-first, and each carries full commit server attribution.
    #[tokio::test]
    async fn monitor_endpoint_returns_mock_monitor_processes() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/monitor")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let monitors = json.as_array().unwrap();
        assert_eq!(monitors.len(), 6);

        // Merged newest first across commit servers.
        let top = &monitors[0];
        assert_eq!(top["id"], 22652);
        assert_eq!(top["status"], "R");
        assert_eq!(top["user"], "alice");
        assert_eq!(top["time"], "0:02:41");
        assert_eq!(top["prog"], "p4");
        assert_eq!(top["args"], "submit -c 48233 //game/main/...");
        // Multi-commit-server first: full attribution on every entity.
        for process in monitors {
            assert_eq!(process["commitGroup"], process["commitServer"]);
            assert_eq!(process["serverId"], process["commitServer"]);
        }
        // Optional fields serialize as null when the server omits them.
        let bare = monitors
            .iter()
            .find(|process| process["user"] == "erin")
            .expect("bare process");
        assert!(bare["time"].is_null());
        assert!(bare["args"].is_null());
    }

    #[tokio::test]
    async fn monitor_endpoint_supports_commit_server_filter() {
        let filtered = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/monitor?commitServer=commit-eu-central")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(filtered.status(), StatusCode::OK);
        let body = to_bytes(filtered.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let monitors = json.as_array().unwrap();
        assert_eq!(monitors.len(), 3);
        assert!(monitors
            .iter()
            .all(|process| { process["commitServer"] == "commit-eu-central" }));

        // `commitGroup` filters exactly like `commitServer`.
        let by_group = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/monitor?commitGroup=p4-commit-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(by_group.status(), StatusCode::OK);
        let body = to_bytes(by_group.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let monitors = json.as_array().unwrap();
        assert_eq!(monitors.len(), 3);
        assert!(monitors
            .iter()
            .all(|process| process["commitServer"] == "commit-us-west"));

        let unknown = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/monitor?commitServer=commit-nowhere")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::OK);
        let body = to_bytes(unknown.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 0);
    }

    /// `GET /api/v1/upgrades` exposes every mock upgrade step with the
    /// complete real `p4 -ztag upgrades` field set (including the optional
    /// `began`/`finished` timestamps some steps omit) and commit server
    /// attribution.
    #[tokio::test]
    async fn upgrades_endpoint_returns_mock_upgrade_steps() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/upgrades")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let upgrades = json.as_array().unwrap();
        // 7 steps on commit-us-west plus 5 on commit-eu-central.
        assert_eq!(upgrades.len(), 12);

        let split_integ = upgrades
            .iter()
            .find(|step| {
                step["upgrade"] == "SplitInteg" && step["commitServer"] == "commit-us-west"
            })
            .expect("SplitInteg step");
        assert_eq!(split_integ["state"], "completed");
        assert!(split_integ["began"].is_i64());
        assert!(split_integ["finished"].is_i64());
        assert_eq!(split_integ["commitGroup"], "commit-us-west");
        assert_eq!(split_integ["serverId"], "commit-us-west");

        // Deprecated placeholder steps report only `state`; the timestamps
        // serialize as null instead of failing the record.
        let deprecated = upgrades
            .iter()
            .find(|step| step["upgrade"] == "DeprecatedUpgradeStep")
            .expect("DeprecatedUpgradeStep");
        assert!(deprecated["began"].is_null());
        assert!(deprecated["finished"].is_null());

        // A running step reports `began` but no `finished` yet.
        let running = upgrades
            .iter()
            .find(|step| step["state"] == "running")
            .expect("running step");
        assert!(running["began"].is_i64());
        assert!(running["finished"].is_null());
    }

    #[tokio::test]
    async fn upgrades_endpoint_supports_commit_server_filter() {
        let filtered = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/upgrades?commitServer=commit-eu-central")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(filtered.status(), StatusCode::OK);
        let body = to_bytes(filtered.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let upgrades = json.as_array().unwrap();
        assert_eq!(upgrades.len(), 5);
        assert!(upgrades
            .iter()
            .all(|step| { step["commitServer"] == "commit-eu-central" }));

        // `commitGroup` filters exactly like `commitServer`.
        let by_group = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/upgrades?commitGroup=p4-commit-01")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(by_group.status(), StatusCode::OK);
        let body = to_bytes(by_group.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let upgrades = json.as_array().unwrap();
        assert_eq!(upgrades.len(), 7);
        assert!(upgrades
            .iter()
            .all(|step| step["commitServer"] == "commit-us-west"));

        let unknown = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/upgrades?commitServer=commit-nowhere")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::OK);
        let body = to_bytes(unknown.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn mcp_p4_get_license_tool_works() {
        let req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": "p4_get_license", "arguments": {} }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let text = body_json["result"]["content"][0]["text"].as_str().unwrap();
        let licenses: Value = serde_json::from_str(text).unwrap();
        let licenses = licenses.as_array().unwrap();
        assert_eq!(licenses.len(), 2);
        assert!(text.contains("osdc"));
        assert!(text.contains("Acme Game Studios"));

        // A comma-separated commitServer filter aggregates both servers.
        let filtered_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_get_license",
                        "arguments": { "commitServer": "commit-eu-central" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(filtered_req).await.unwrap();
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let text = body_json["result"]["content"][0]["text"].as_str().unwrap();
        let licenses: Value = serde_json::from_str(text).unwrap();
        assert_eq!(licenses.as_array().unwrap().len(), 1);

        // A non-string commitServer must be rejected, not silently dropped.
        let invalid_req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_get_license",
                        "arguments": { "commitServer": 123 }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(invalid_req).await.unwrap();
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body_json["error"]["code"], -32602);
        assert!(body_json["result"].is_null());
    }

    /// The `p4_list_monitor` MCP tool returns the read-only monitor view and
    /// forwards its commit server filter.
    #[tokio::test]
    async fn mcp_p4_list_monitor_tool_works() {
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
                        "name": "p4_list_monitor",
                        "arguments": { "commitServer": "commit-eu-central" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let text = body_json["result"]["content"][0]["text"].as_str().unwrap();
        let monitors: Value = serde_json::from_str(text).unwrap();
        let ids: Vec<u64> = monitors
            .as_array()
            .unwrap()
            .iter()
            .map(|process| process["id"].as_u64().unwrap())
            .collect();
        // EU monitor processes, merged newest-first.
        assert_eq!(ids, vec![8_831, 8_802, 8_755]);
        assert!(text.contains("franz"));
        assert!(text.contains("commit-eu-central"));
    }

    /// The `p4_list_upgrades` MCP tool returns the read-only upgrade-step
    /// view and forwards its commit server filter.
    #[tokio::test]
    async fn mcp_p4_list_upgrades_tool_works() {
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
                        "name": "p4_list_upgrades",
                        "arguments": { "commitServer": "commit-eu-central" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let text = body_json["result"]["content"][0]["text"].as_str().unwrap();
        let upgrades: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = upgrades
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["upgrade"].as_str().unwrap())
            .collect();
        // EU upgrade steps in reported order.
        assert_eq!(
            names,
            vec![
                "SplitInteg",
                "SplitHave",
                "DeprecatedUpgradeStep",
                "BuildShelfStorageIndex",
                "CleanServerLocks",
            ]
        );
        assert!(text.contains("commit-eu-central"));
    }

    /// The `p4_get_protect` MCP tool returns the protections table view and
    /// forwards its commit server filter.
    #[tokio::test]
    async fn mcp_get_protect_returns_filtered_tables() {
        let req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 7,
                    "method": "tools/call",
                    "params": {
                        "name": "p4_get_protect",
                        "arguments": { "commitServer": "commit-us-west" }
                    }
                })
                .to_string(),
            ))
            .unwrap();
        let res = test_app().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body_json: Value = serde_json::from_slice(&body).unwrap();
        let text = body_json["result"]["content"][0]["text"].as_str().unwrap();
        let tables: Value = serde_json::from_str(text).unwrap();
        assert_eq!(tables.as_array().unwrap().len(), 1);
        assert_eq!(tables[0]["commitServer"], "commit-us-west");
    }

    /// `GET /api/v1/clients` exposes every mock client workspace with the
    /// complete `p4 -ztag clients` field set and commit server attribution.
    #[tokio::test]
    async fn clients_endpoint_returns_mock_clients_with_full_field_set() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/clients")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let clients = json.as_array().unwrap();
        // The mock dataset has 9 client workspaces across both commit servers.
        assert_eq!(clients.len(), 9);

        let alice = clients
            .iter()
            .find(|client| client["client"] == "alice_game_ws")
            .expect("alice_game_ws");
        assert_eq!(alice["owner"], "alice");
        assert_eq!(alice["host"], "alice-workstation");
        assert_eq!(alice["root"], "/Users/alice/depot/game");
        assert_eq!(alice["stream"], "//game/main");
        assert_eq!(alice["description"], "Alice's main game workspace.");
        assert_eq!(
            alice["options"],
            "noallwrite noclobber nocompress unlocked nomodtime normdir"
        );
        assert_eq!(alice["submitOptions"], "submitunchanged");
        assert_eq!(alice["lineEnd"], "local");
        assert_eq!(alice["clientType"], "writeable");
        assert_eq!(alice["streamAtChange"], 48_100);
        assert_eq!(alice["backup"], "enable");
        assert_eq!(alice["clientServerId"], "commit-us-west");
        assert_eq!(alice["update"], 1_738_150_000);
        assert_eq!(alice["access"], 1_740_086_400);
        assert!(alice.get("accessCount").is_none());
        assert_eq!(alice["commitServer"], "commit-us-west");
        assert_eq!(alice["commitGroup"], "commit-us-west");
        assert_eq!(alice["serverId"], "commit-us-west");

        // CI/service clients omit the optional host/root/stream fields
        // without breaking the record.
        let ci = clients
            .iter()
            .find(|client| client["client"] == "build-service")
            .expect("build-service");
        assert!(ci["host"].is_null());
        assert!(ci["root"].is_null());
        assert!(ci["stream"].is_null());
        assert_eq!(ci["description"], "");
        // Optional conditional fields stay `null` for CI/service clients.
        assert!(ci["clientType"].is_null());
        assert!(ci["streamAtChange"].is_null());
        assert!(ci["backup"].is_null());
        assert!(ci["clientServerId"].is_null());
    }

    /// `?commitServer=` / `?commitGroup=` narrow the client workspace list to
    /// the requested commit servers; unknown identifiers match nothing.
    #[tokio::test]
    async fn clients_endpoint_supports_commit_server_filter() {
        async fn get_json(uri: &str) -> Value {
            let res = test_app()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }

        // Either spelling of the commit server identifier is accepted.
        let by_id = get_json("/api/v1/clients?commitServer=commit-eu-central").await;
        let by_name = get_json("/api/v1/clients?commitServer=p4-commit-02").await;
        assert_eq!(by_id, by_name);
        let names: Vec<&str> = by_id
            .as_array()
            .unwrap()
            .iter()
            .map(|client| client["client"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "franz_tools_ws",
                "carol_tools_ws",
                "lena_spec_ws",
                "ci-runner"
            ]
        );
        let eu = by_id.as_array().unwrap();
        assert!(eu
            .iter()
            .all(|client| client["commitGroup"] == "commit-eu-central"
                && client["serverId"] == "commit-eu-central"));

        // Comma-separated filters aggregate both commit servers.
        let combined =
            get_json("/api/v1/clients?commitServer=commit-us-west,commit-eu-central").await;
        assert_eq!(combined.as_array().unwrap().len(), 9);

        let unknown = get_json("/api/v1/clients?commitServer=commit-nowhere").await;
        assert_eq!(unknown.as_array().unwrap().len(), 0);
    }

    /// The `p4_list_clients` MCP tool returns the full workspace field set
    /// and honors the shared `commitServer` / `commitGroup` filters.
    #[tokio::test]
    async fn mcp_p4_list_clients_tool_works() {
        async fn call(arguments: Value) -> Value {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": { "name": "p4_list_clients", "arguments": arguments }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice(&body).unwrap()
        }

        let all = call(json!({})).await;
        assert!(all["error"].is_null(), "{all:?}");
        let text = all["result"]["content"][0]["text"].as_str().unwrap();
        let clients: Value = serde_json::from_str(text).unwrap();
        assert_eq!(clients.as_array().unwrap().len(), 9);
        assert!(text.contains("alice_game_ws"));
        assert!(text.contains("build-service"));

        let filtered = call(json!({ "commitServer": "commit-us-west" })).await;
        assert!(filtered["error"].is_null(), "{filtered:?}");
        let text = filtered["result"]["content"][0]["text"].as_str().unwrap();
        let clients: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = clients
            .as_array()
            .unwrap()
            .iter()
            .map(|client| client["client"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "alice_game_ws",
                "bob_engine_ws",
                "dave_engine_ws",
                "erin_game_ws",
                "build-service"
            ]
        );

        let unknown = call(json!({ "commitServer": "commit-nowhere" })).await;
        let text = unknown["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    /// `GET /api/v1/streamlog` returns the mock stream spec histories with
    /// the complete `p4 -ztag streamlog` field set and commit server
    /// attribution.
    #[tokio::test]
    async fn streamlog_endpoint_returns_mock_stream_logs_with_full_field_set() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/streamlog")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let entries = json.as_array().unwrap();
        // The mock dataset has 7 streams across both commit servers.
        assert_eq!(entries.len(), 7);

        let main = entries
            .iter()
            .find(|entry| entry["stream"] == "//game/main")
            .expect("//game/main");
        assert_eq!(main["commitServer"], "commit-us-west");
        assert_eq!(main["commitGroup"], "commit-us-west");
        assert_eq!(main["serverId"], "commit-us-west");
        let revisions = main["revisions"].as_array().unwrap();
        assert_eq!(revisions.len(), 3);

        // Newest revision first (p4 order), with the full indexed field set.
        let newest = &revisions[0];
        assert_eq!(newest["revision"], 0);
        assert_eq!(newest["change"], 48_100);
        assert_eq!(newest["action"], "edit");
        assert_eq!(newest["time"], 1_740_000_000);
        assert_eq!(newest["user"], "gamedevs");
        assert_eq!(newest["client"], "alice_game_ws");
        assert_eq!(newest["associatedChange"], 48_100);
        // Multiline descriptions survive intact.
        assert_eq!(
            newest["description"],
            "Locked Options after the 2025.2 milestone freeze.\nReviewed-by: release-eng."
        );
        assert_eq!(newest["branches"].as_array().unwrap().len(), 0);

        // Service-created revisions omit the optional client field.
        let oldest = &revisions[2];
        assert_eq!(oldest["action"], "add");
        assert!(oldest["client"].is_null());

        // Branched streams report the branch provenance sub-fields.
        let dev = entries
            .iter()
            .find(|entry| entry["stream"] == "//game/dev")
            .expect("//game/dev");
        let dev_revisions = dev["revisions"].as_array().unwrap();
        // Unsubmitted spec edits report no change number.
        let unsubmitted = &dev_revisions[1];
        assert!(unsubmitted["change"].is_null());
        assert!(unsubmitted["associatedChange"].is_null());
        let added = &dev_revisions[2];
        let branches = added["branches"].as_array().unwrap();
        assert_eq!(branches.len(), 1);
        assert_eq!(branches[0]["how"], "branch into");
        assert_eq!(branches[0]["stream"], "//game/main");
        assert_eq!(branches[0]["field"], "Paths");
        assert_eq!(branches[0]["startFromChange"], "default");
        assert_eq!(branches[0]["endFromChange"], "45199");

        // Multiple provenance sub-fields of one revision are all reported.
        let integration = entries
            .iter()
            .find(|entry| entry["stream"] == "//tools/integration")
            .expect("//tools/integration");
        assert_eq!(integration["commitServer"], "commit-eu-central");
        let integration_added = &integration["revisions"].as_array().unwrap()[1];
        assert_eq!(integration_added["branches"].as_array().unwrap().len(), 2);
    }

    /// `?stream=` narrows the history to one stream spec (short names are
    /// canonicalized); `?commitServer=` / `?commitGroup=` narrow to commit
    /// servers; unknown identifiers match nothing; invalid specs are 400s.
    #[tokio::test]
    async fn streamlog_endpoint_supports_stream_and_commit_server_filters() {
        async fn get(uri: &str) -> (StatusCode, Value) {
            let res = test_app()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = res.status();
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            match serde_json::from_slice::<Value>(&body) {
                Ok(json) => (status, json),
                Err(_) => (
                    status,
                    Value::String(String::from_utf8_lossy(&body).to_string()),
                ),
            }
        }

        // The stream filter accepts the full spec path ... and the shortened
        // form, both canonicalized to `//game/main`.
        let (status, by_path) = get("/api/v1/streamlog?stream=//game/main").await;
        assert_eq!(status, StatusCode::OK);
        let (status, by_short) = get("/api/v1/streamlog?stream=game/main").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(by_path, by_short);
        assert_eq!(by_path.as_array().unwrap().len(), 1);
        assert_eq!(by_path[0]["stream"], "//game/main");

        // Either spelling of the commit server identifier is accepted.
        let (status, by_id) = get("/api/v1/streamlog?commitServer=commit-eu-central").await;
        assert_eq!(status, StatusCode::OK);
        let (status, by_name) = get("/api/v1/streamlog?commitServer=p4-commit-02").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(by_id, by_name);
        let streams: Vec<&str> = by_id
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["stream"].as_str().unwrap())
            .collect();
        assert_eq!(streams, vec!["//tools/main", "//tools/integration"]);
        assert!(by_id.as_array().unwrap().iter().all(|entry| {
            entry["commitGroup"] == "commit-eu-central" && entry["serverId"] == "commit-eu-central"
        }));

        // Comma-separated filters aggregate both commit servers.
        let (status, combined) =
            get("/api/v1/streamlog?commitServer=commit-us-west,commit-eu-central").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(combined.as_array().unwrap().len(), 7);

        // Unknown commit servers and unknown streams match nothing (200, []).
        let (status, unknown_server) = get("/api/v1/streamlog?commitServer=commit-nowhere").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(unknown_server.as_array().unwrap().len(), 0);
        let (status, unknown_stream) = get("/api/v1/streamlog?stream=//game/nonexistent").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(unknown_stream.as_array().unwrap().len(), 0);

        // Wildcards, revisions, and flag lookalikes are client errors, never
        // passed through to the p4 CLI.
        for invalid in [
            "/api/v1/streamlog?stream=//game/...",
            "/api/v1/streamlog?stream=//game/*",
            "/api/v1/streamlog?stream=//game/main%23have",
            "/api/v1/streamlog?stream=-l",
        ] {
            let (status, body) = get(invalid).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid} -> {body:?}");
        }
    }

    /// The `p4_get_streamlog` MCP tool returns the full stream spec history
    /// field set and honors the `stream` / `commitServer` / `commitGroup`
    /// arguments.
    #[tokio::test]
    async fn mcp_p4_get_streamlog_tool_works() {
        async fn call(arguments: Value) -> Value {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": { "name": "p4_get_streamlog", "arguments": arguments }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice(&body).unwrap()
        }

        let all = call(json!({})).await;
        assert!(all["error"].is_null(), "{all:?}");
        let text = all["result"]["content"][0]["text"].as_str().unwrap();
        let entries: Value = serde_json::from_str(text).unwrap();
        assert_eq!(entries.as_array().unwrap().len(), 7);
        assert!(text.contains("//game/main"));
        assert!(text.contains("//tools/integration"));

        // The stream argument narrows to one stream spec history.
        let filtered = call(json!({ "stream": "//game/dev" })).await;
        assert!(filtered["error"].is_null(), "{filtered:?}");
        let text = filtered["result"]["content"][0]["text"].as_str().unwrap();
        let entries: Value = serde_json::from_str(text).unwrap();
        let entries = entries.as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["stream"], "//game/dev");
        assert_eq!(entries[0]["revisions"].as_array().unwrap().len(), 3);

        // The commit server argument narrows to one commit server.
        let filtered = call(json!({ "commitServer": "commit-us-west" })).await;
        assert!(filtered["error"].is_null(), "{filtered:?}");
        let text = filtered["result"]["content"][0]["text"].as_str().unwrap();
        let entries: Value = serde_json::from_str(text).unwrap();
        let streams: Vec<&str> = entries
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["stream"].as_str().unwrap())
            .collect();
        assert_eq!(
            streams,
            vec![
                "//game/main",
                "//game/dev",
                "//game/rel/r2025.2",
                "//engine/main",
                "//engine/dev"
            ]
        );

        // Invalid stream specs are client errors (-32602), not p4 faults.
        let invalid = call(json!({ "stream": "//game/..." })).await;
        assert_eq!(invalid["error"]["code"], -32602, "{invalid:?}");

        // Non-string arguments are rejected instead of silently coerced.
        let wrong_type = call(json!({ "stream": 42 })).await;
        assert_eq!(wrong_type["error"]["code"], -32602, "{wrong_type:?}");
        let wrong_server = call(json!({ "commitServer": 42 })).await;
        assert_eq!(wrong_server["error"]["code"], -32602, "{wrong_server:?}");
    }

    /// `GET /api/v1/groups` exposes every mock group with the complete
    /// `p4 -ztag groups` field set and commit server attribution.
    #[tokio::test]
    async fn groups_endpoint_returns_mock_groups_with_full_field_set() {
        let res = test_app()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/groups")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        let groups = json.as_array().unwrap();
        // The mock dataset has 5 groups across both commit servers.
        assert_eq!(groups.len(), 5);

        let gamedevs = groups
            .iter()
            .find(|group| group["group"] == "gamedevs")
            .expect("gamedevs");
        assert_eq!(gamedevs["maxResults"], 50_000);
        assert_eq!(gamedevs["maxScanRows"], 1_000);
        assert_eq!(gamedevs["maxLockTime"], 120);
        assert_eq!(gamedevs["maxOpenFiles"], 100);
        assert_eq!(gamedevs["timeout"], 300);
        assert_eq!(gamedevs["passwordTimeout"], 0);
        assert_eq!(gamedevs["isSubGroup"], false);
        assert_eq!(gamedevs["isOwner"], true);
        assert_eq!(gamedevs["isUser"], false);
        assert_eq!(gamedevs["maxMemory"], 0);
        assert_eq!(gamedevs["user"], "gamedevs-owner");
        assert_eq!(gamedevs["commitServer"], "commit-us-west");
        assert_eq!(gamedevs["commitGroup"], "commit-us-west");
        assert_eq!(gamedevs["serverId"], "commit-us-west");

        // Groups without the optional tags serialize them as null without
        // breaking the record.
        let runners = groups
            .iter()
            .find(|group| group["group"] == "ci-runners")
            .expect("ci-runners");
        assert!(runners["maxMemory"].is_null());
        assert!(runners["user"].is_null());
        assert_eq!(runners["isOwner"], false);
    }

    /// `?commitServer=` / `?commitGroup=` narrow the group list to the
    /// requested commit servers; unknown identifiers match nothing.
    #[tokio::test]
    async fn groups_endpoint_supports_commit_server_filter() {
        async fn get_json(uri: &str) -> Value {
            let res = test_app()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }

        // Either spelling of the commit server identifier is accepted.
        let by_id = get_json("/api/v1/groups?commitServer=commit-eu-central").await;
        let by_name = get_json("/api/v1/groups?commitServer=p4-commit-02").await;
        assert_eq!(by_id, by_name);
        let names: Vec<&str> = by_id
            .as_array()
            .unwrap()
            .iter()
            .map(|group| group["group"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["eu-devops", "tools-team"]);

        // Comma-separated filters aggregate both commit servers.
        let combined =
            get_json("/api/v1/groups?commitServer=commit-us-west,commit-eu-central").await;
        assert_eq!(combined.as_array().unwrap().len(), 5);

        let unknown = get_json("/api/v1/groups?commitServer=commit-nowhere").await;
        assert_eq!(unknown.as_array().unwrap().len(), 0);
    }

    /// The `p4_list_groups` MCP tool returns the full group field set and
    /// honors the shared `commitServer` / `commitGroup` filters.
    #[tokio::test]
    async fn mcp_p4_list_groups_tool_works() {
        async fn call(arguments: Value) -> Value {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": { "name": "p4_list_groups", "arguments": arguments }
                    })
                    .to_string(),
                ))
                .unwrap();
            let res = test_app().oneshot(req).await.unwrap();
            let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice(&body).unwrap()
        }

        let all = call(json!({})).await;
        assert!(all["error"].is_null(), "{all:?}");
        let text = all["result"]["content"][0]["text"].as_str().unwrap();
        let groups: Value = serde_json::from_str(text).unwrap();
        assert_eq!(groups.as_array().unwrap().len(), 5);
        assert!(text.contains("gamedevs"));
        assert!(text.contains("eu-devops"));

        let filtered = call(json!({ "commitServer": "commit-us-west" })).await;
        assert!(filtered["error"].is_null(), "{filtered:?}");
        let text = filtered["result"]["content"][0]["text"].as_str().unwrap();
        let groups: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = groups
            .as_array()
            .unwrap()
            .iter()
            .map(|group| group["group"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["gamedevs", "release-managers", "ci-runners"]);

        let unknown = call(json!({ "commitServer": "commit-nowhere" })).await;
        let text = unknown["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }
}
