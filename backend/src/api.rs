use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::{header::HeaderName, StatusCode},
    Json,
};
use serde::{Deserialize, Serialize};

use crate::p4::{
    cache::{CacheOutcome, CachedP4Client},
    normalize_commit_server_filters, validate_opened_file_filter, Changelist, ClientWorkspace,
    Depot, License, MonitorProcess, OpenedFile, P4Client, P4Error, P4Group, P4User, PathSize,
    ProtectTable, SetCommitGroupResult, Stream, TopologySnapshot, Trigger, UpgradeStep,
};

/// Default number of changelists returned by `GET /api/v1/changes`.
pub const DEFAULT_CHANGES_LIMIT: usize = 25;
/// Maximum number of changelists accepted by `GET /api/v1/changes`.
pub const MAX_CHANGES_LIMIT: usize = 200;
/// Maximum number of opened files accepted by `GET /api/v1/opened`.
pub const MAX_OPENED_LIMIT: usize = 1000;

#[derive(Clone)]
pub struct AppState {
    /// Caching decorator over the configured `P4Client` (Valkey or in-process
    /// moka backend, see [`crate::p4::cache`]).
    pub p4: Arc<CachedP4Client>,
}

/// `X-Cache` response header advertising HIT / MISS / BYPASS.
const X_CACHE: HeaderName = HeaderName::from_static("x-cache");
/// `X-Cache-Backend` response header advertising `valkey` or `moka`.
const X_CACHE_BACKEND: HeaderName = HeaderName::from_static("x-cache-backend");

/// Builds the cache status headers shared by every cached GET endpoint. The
/// backend is the one that *actually served* the request (returned alongside
/// the outcome), so `X-Cache-Backend` can never disagree with the request's
/// own outcome during a degradation/recovery transition.
fn cache_headers(outcome: CacheOutcome, backend: &'static str) -> [(HeaderName, &'static str); 2] {
    [(X_CACHE, outcome.as_str()), (X_CACHE_BACKEND, backend)]
}

/// Parses a `?refresh=` query value as a cache-bypass request.
///
/// Accepts `true`/`1`/`yes` (case-insensitive); anything else (including an
/// absent parameter) means "serve from cache".
fn parse_refresh(raw: Option<&String>) -> bool {
    matches!(
        raw.map(|raw| raw.trim().to_ascii_lowercase()).as_deref(),
        Some("true") | Some("1") | Some("yes")
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStatusResponse {
    /// Backend that is actually serving requests: `valkey` or `moka`.
    /// While the Valkey backend is degraded this reports `moka`.
    pub backend: &'static str,
    /// `true` while the configured backend is failing and the in-process
    /// moka fallback serves requests.
    pub degraded: bool,
    /// Per-endpoint TTLs in seconds (0 disables caching for that endpoint).
    pub ttls: CacheTtlResponse,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheTtlResponse {
    pub topology_secs: u64,
    pub depots_secs: u64,
    pub streams_secs: u64,
    pub changes_secs: u64,
    pub triggers_secs: u64,
    pub users_secs: u64,
    pub clients_secs: u64,
    pub groups_secs: u64,
    pub opened_secs: u64,
    pub upgrades_secs: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub status: &'static str,
    pub version: &'static str,
    pub provider: &'static str,
    pub cache: CacheStatusResponse,
}

fn cache_status(client: &CachedP4Client) -> CacheStatusResponse {
    let ttls = client.cache_ttls();
    CacheStatusResponse {
        backend: client.cache_backend_name(),
        degraded: client.cache_degraded(),
        ttls: CacheTtlResponse {
            topology_secs: ttls.topology.as_secs(),
            depots_secs: ttls.depots.as_secs(),
            streams_secs: ttls.streams.as_secs(),
            changes_secs: ttls.changes.as_secs(),
            triggers_secs: ttls.triggers.as_secs(),
            users_secs: ttls.users.as_secs(),
            clients_secs: ttls.clients.as_secs(),
            groups_secs: ttls.groups.as_secs(),
            opened_secs: ttls.opened.as_secs(),
            upgrades_secs: ttls.upgrades.as_secs(),
        },
    }
}

pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        provider: state.p4.provider_name(),
        cache: cache_status(&state.p4),
    })
}

pub async fn topology(
    State(state): State<AppState>,
    Query(query): Query<RefreshQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<TopologySnapshot>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    let (snapshot, outcome, backend) = state
        .p4
        .get_topology_cached(refresh)
        .await
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))?;
    Ok((cache_headers(outcome, backend), Json(snapshot)))
}

#[derive(Debug, Deserialize)]
pub struct RefreshQuery {
    /// Bypasses the cache read and refreshes the entry (`?refresh=true`).
    pub refresh: Option<String>,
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
    /// Bypasses the cache read and refreshes the entry (`?refresh=true`).
    pub refresh: Option<String>,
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
    /// Bypasses the cache read and refreshes the entry (`?refresh=true`).
    pub refresh: Option<String>,
}

pub async fn depots(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<Depot>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (depots, outcome, backend) = state
        .p4
        .list_depots_cached(commit_servers.as_deref(), refresh)
        .await
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))?;
    Ok((cache_headers(outcome, backend), Json(depots)))
}

pub async fn protect(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<Json<Vec<ProtectTable>>, (StatusCode, String)> {
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    state
        .p4
        .get_protect(commit_servers.as_deref())
        .await
        .map(Json)
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))
}

pub async fn streams(
    State(state): State<AppState>,
    Query(query): Query<StreamQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<Stream>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (streams, outcome, backend) = state
        .p4
        .list_streams_cached(query.depot.as_deref(), commit_servers.as_deref(), refresh)
        .await
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))?;
    Ok((cache_headers(outcome, backend), Json(streams)))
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
    /// Bypasses the cache read and refreshes the entry (`?refresh=true`).
    pub refresh: Option<String>,
}

pub async fn changes(
    State(state): State<AppState>,
    Query(query): Query<ChangesQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<Changelist>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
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
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (changes, outcome, backend) = state
        .p4
        .list_changes_cached(
            limit,
            query.depot.as_deref(),
            commit_servers.as_deref(),
            refresh,
        )
        .await
        .map_err(|err| match err {
            // Invalid depot filters / limits are client errors, not p4 faults.
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })?;
    Ok((cache_headers(outcome, backend), Json(changes)))
}

pub async fn triggers(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<Trigger>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (triggers, outcome, backend) = state
        .p4
        .list_triggers_cached(commit_servers.as_deref(), refresh)
        .await
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))?;
    Ok((cache_headers(outcome, backend), Json(triggers)))
}

/// Lists Perforce users across every configured commit server.
///
/// Supports the shared `?commitServer=` / `?commitGroup=` filters and
/// `?refresh=true` cache bypass like every other cached GET endpoint. A
/// commit server that denies `p4 users` (insufficient permissions) is
/// skipped by the provider instead of failing the whole request.
pub async fn users(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<P4User>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (users, outcome, backend) = state
        .p4
        .list_users_cached(commit_servers.as_deref(), refresh)
        .await
        .map_err(|err| match err {
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })?;
    Ok((cache_headers(outcome, backend), Json(users)))
}

/// Lists Perforce client workspaces across every configured commit server.
///
/// Strictly read-only (`p4 -ztag clients`): never invokes interactive or
/// mutating flags. Supports the shared `?commitServer=` / `?commitGroup=`
/// filters and `?refresh=true` cache bypass like every other cached GET
/// endpoint. A commit server that denies `p4 clients` with a permission
/// error (insufficient permissions, e.g. a `super`/`admin`-only installation)
/// is skipped by the provider while other commit servers succeed; genuine
/// failures (unreachable server, auth error) propagate as 502 instead of
/// being masked as an empty list.
pub async fn clients(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<ClientWorkspace>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (clients, outcome, backend) = state
        .p4
        .list_clients_cached(commit_servers.as_deref(), refresh)
        .await
        .map_err(|err| match err {
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })?;
    Ok((cache_headers(outcome, backend), Json(clients)))
}

/// Lists Perforce groups across every configured commit server.
///
/// Supports the shared `?commitServer=` / `?commitGroup=` filters and
/// `?refresh=true` cache bypass like every other cached GET endpoint. A
/// commit server that denies `p4 groups` (insufficient permissions, e.g. a
/// non-super/admin connection) is skipped by the provider instead of failing
/// the whole request.
pub async fn groups(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<P4Group>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (groups, outcome, backend) = state
        .p4
        .list_groups_cached(commit_servers.as_deref(), refresh)
        .await
        .map_err(|err| match err {
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })?;
    Ok((cache_headers(outcome, backend), Json(groups)))
}

/// Lists files currently opened in client workspaces across every configured
/// commit server.
///
/// Backed by the strictly read-only `p4 -ztag opened -a` command: it never
/// invokes interactive or mutating flags. Supports the optional `?path=` file
/// spec and `?user=` filters plus the shared `?commitServer=` / `?commitGroup=`
/// filters and `?refresh=true` cache bypass like every other cached GET
/// endpoint. A commit server that fails (e.g. one that restricts
/// `p4 opened -a` to `super`/`admin` users) is skipped by the provider instead
/// of failing the whole request, so one server never hides the other commit
/// servers' opens.
#[derive(Debug, Deserialize)]
pub struct OpenedQuery {
    /// Optional Perforce file spec filter, e.g. `?path=//game/main/...`.
    pub path: Option<String>,
    /// Optional user filter (case-insensitive), e.g. `?user=alice`.
    pub user: Option<String>,
    /// Maximum number of opened files to return after the cross-server merge
    /// (capped at [`MAX_OPENED_LIMIT`]); unbounded when omitted.
    pub max: Option<usize>,
    /// Optional commit server filter, e.g. `?commitServer=commit-a` or the
    /// comma-separated `?commitServer=commit-a,commit-b`.
    #[serde(rename = "commitServer")]
    pub commit_server: Option<String>,
    /// Optional commit group filter, e.g. `?commitGroup=p4-commit-01`. Both
    /// parameters match an entity's `commitGroup`, `serverId`, or
    /// `commitServer`, and may be combined.
    #[serde(rename = "commitGroup")]
    pub commit_group: Option<String>,
    /// Bypasses the cache read and refreshes the entry (`?refresh=true`).
    pub refresh: Option<String>,
}

pub async fn opened(
    State(state): State<AppState>,
    Query(query): Query<OpenedQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<OpenedFile>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    // `p4 opened` file specs must be safe and valid; reject 0 instead of
    // letting it surface as a 502, and clamp oversized maxima.
    let path = match query.path.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(
            validate_opened_file_filter(raw)
                .map_err(|err| (StatusCode::BAD_REQUEST, err.to_string()))?,
        ),
        _ => None,
    };
    let user = query
        .user
        .as_deref()
        .map(str::trim)
        .filter(|user| !user.is_empty());
    let max = match query.max {
        Some(0) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "max must be a positive integer (>= 1)".to_string(),
            ))
        }
        Some(max) => Some(max.min(MAX_OPENED_LIMIT)),
        None => None,
    };
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (opened_files, outcome, backend) = state
        .p4
        .list_opened_cached(
            path.as_deref(),
            user,
            max,
            commit_servers.as_deref(),
            refresh,
        )
        .await
        .map_err(|err| match err {
            // Invalid path/user filters are client errors, not p4 faults.
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })?;
    Ok((cache_headers(outcome, backend), Json(opened_files)))
}

/// Lists Perforce server upgrade steps across every configured commit server.
///
/// Backed by the strictly read-only `p4 -ztag upgrades` command: it never
/// triggers or mutates an upgrade, it only reports upgrade step status. Each
/// step carries its originating `commitServer` / `commitGroup` / `serverId`
/// identity.
///
/// Supports the shared `?commitServer=` / `?commitGroup=` filters and
/// `?refresh=true` cache bypass like every other cached GET endpoint. `p4
/// upgrades` requires `super` access: a commit server that refuses it is
/// logged and skipped by the provider instead of failing the whole request;
/// only when every configured commit server failed does the request fail.
pub async fn upgrades(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<([(HeaderName, &'static str); 2], Json<Vec<UpgradeStep>>), (StatusCode, String)> {
    let refresh = parse_refresh(query.refresh.as_ref());
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    let (upgrades, outcome, backend) = state
        .p4
        .list_upgrades_cached(commit_servers.as_deref(), refresh)
        .await
        .map_err(|err| match err {
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })?;
    Ok((cache_headers(outcome, backend), Json(upgrades)))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCommitGroupRequest {
    pub server_id: String,
    #[serde(default)]
    pub current_commit_group: Option<String>,
    pub new_commit_group: String,
}

/// Updates a commit server's `p4hub.commitGroup` label via `p4 property` and
/// invalidates cached topology, depots, streams, changes, and users views.
pub async fn set_commit_group(
    State(state): State<AppState>,
    Json(body): Json<SetCommitGroupRequest>,
) -> Result<Json<SetCommitGroupResult>, (StatusCode, String)> {
    let result = state
        .p4
        .set_commit_group_and_invalidate(
            body.server_id.trim(),
            body.current_commit_group.as_deref(),
            &body.new_commit_group,
        )
        .await
        .map_err(|err| match err {
            P4Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message),
            P4Error::PermissionDenied(message) => (StatusCode::FORBIDDEN, message),
            other => (StatusCode::BAD_GATEWAY, other.to_string()),
        })?;
    Ok(Json(result))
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

pub async fn license(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<Json<Vec<License>>, (StatusCode, String)> {
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    state
        .p4
        .list_licenses(commit_servers.as_deref())
        .await
        .map(Json)
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))
}

pub async fn monitor(
    State(state): State<AppState>,
    Query(query): Query<CommitServerQuery>,
) -> Result<Json<Vec<MonitorProcess>>, (StatusCode, String)> {
    // Strictly read-only `p4 monitor show` across every configured commit
    // server; no cache exists for `?refresh=`, so the commit server filters
    // are the only query parameters.
    let commit_servers = normalize_commit_server_filters(
        query.commit_server.as_deref(),
        query.commit_group.as_deref(),
    );
    state
        .p4
        .list_monitor(commit_servers.as_deref())
        .await
        .map(Json)
        .map_err(|err| (StatusCode::BAD_GATEWAY, err.to_string()))
}
