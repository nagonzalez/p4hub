//! Pluggable caching layer for `p4` CLI queries.
//!
//! [`CachedP4Client`] wraps any [`P4Client`] (CLI or mock) as a caching
//! decorator so the underlying clients stay clean and orthogonal. Two cache
//! backends are supported, selected via `P4HUB_CACHE_BACKEND`:
//!
//! - **`moka`** — zero-dependency in-process async TTL cache
//!   ([`MokaStore`]) with request coalescing: concurrent identical requests
//!   trigger only one `p4` command (thundering-herd protection).
//! - **`valkey`** — async Valkey/Redis backend ([`ValkeyStore`], `redis` crate
//!   with `tokio-comp`) reading `VALKEY_URL`. When Valkey is unreachable at
//!   startup or fails at runtime, p4hub logs a clear warning and gracefully
//!   degrades to the in-process `moka` fallback instead of crashing.
//!
//! Per-endpoint TTLs are configurable via `P4HUB_CACHE_TTL_*_SECS` env vars
//! (see [`CacheTtls`]). A TTL of `0` disables caching for that endpoint.

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use redis::aio::MultiplexedConnection;
use serde::{de::DeserializeOwned, Serialize};
use tokio::sync::{Mutex, OnceCell};
use tracing::warn;

use super::{Changelist, Depot, P4Client, P4Error, Stream, TopologySnapshot};

/// Whether a cached value was served, recomputed, or bypassed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheOutcome {
    /// Served from the cache backend.
    Hit,
    /// Recomputed from the inner `P4Client` and stored.
    Miss,
    /// Cache read skipped (`?refresh=true`); the fresh value still refreshes
    /// the cache entry.
    Bypass,
}

impl CacheOutcome {
    /// Wire representation used by the `X-Cache` response header.
    pub fn as_str(self) -> &'static str {
        match self {
            CacheOutcome::Hit => "HIT",
            CacheOutcome::Miss => "MISS",
            CacheOutcome::Bypass => "BYPASS",
        }
    }
}

/// Per-endpoint cache TTLs, in seconds, with sensible defaults.
///
/// A TTL of `0` disables caching for that endpoint (every request recomputes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheTtls {
    pub topology: Duration,
    pub depots: Duration,
    pub streams: Duration,
    pub changes: Duration,
}

impl Default for CacheTtls {
    fn default() -> Self {
        Self {
            topology: Duration::from_secs(30),
            depots: Duration::from_secs(60),
            streams: Duration::from_secs(30),
            changes: Duration::from_secs(10),
        }
    }
}

impl CacheTtls {
    /// Reads `P4HUB_CACHE_TTL_*_SECS` overrides, falling back to
    /// [`CacheTtls::default`] for unset, unparsable, or negative values.
    pub fn from_env() -> Self {
        Self {
            topology: env_duration("P4HUB_CACHE_TTL_TOPOLOGY_SECS", 30),
            depots: env_duration("P4HUB_CACHE_TTL_DEPOTS_SECS", 60),
            streams: env_duration("P4HUB_CACHE_TTL_STREAMS_SECS", 30),
            changes: env_duration("P4HUB_CACHE_TTL_CHANGES_SECS", 10),
        }
    }
}

fn env_duration(var: &str, default_secs: u64) -> Duration {
    std::env::var(var)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(default_secs))
}

/// Cache backend selection, resolved from `P4HUB_CACHE_BACKEND` + `VALKEY_URL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheBackend {
    /// Shared Valkey/Redis backend (`VALKEY_URL`).
    Valkey,
    /// Zero-dependency in-process backend.
    Moka,
}

impl CacheBackend {
    /// Stable identifier surfaced via `X-Cache-Backend` and `/api/v1/health`.
    pub fn as_str(self) -> &'static str {
        match self {
            CacheBackend::Valkey => "valkey",
            CacheBackend::Moka => "moka",
        }
    }

    /// Resolves the backend from the explicit `P4HUB_CACHE_BACKEND` value and
    /// the configured `VALKEY_URL`.
    ///
    /// Rules:
    /// - `P4HUB_CACHE_BACKEND=moka` always selects the in-process backend.
    /// - `P4HUB_CACHE_BACKEND=valkey` selects Valkey, but falls back to moka
    ///   (with a warning) when `VALKEY_URL` is not configured.
    /// - Unset or unrecognized values auto-select: Valkey when `VALKEY_URL` is
    ///   configured, otherwise moka.
    pub fn resolve(explicit: Option<&str>, valkey_url: Option<&str>) -> Self {
        match explicit
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("") => {
                if valkey_url.is_some() {
                    CacheBackend::Valkey
                } else {
                    CacheBackend::Moka
                }
            }
            Some("moka") => CacheBackend::Moka,
            Some("valkey") => {
                if valkey_url.is_some() {
                    CacheBackend::Valkey
                } else {
                    warn!(
                        "P4HUB_CACHE_BACKEND=valkey but VALKEY_URL is not set; \
                         falling back to the in-process moka cache"
                    );
                    CacheBackend::Moka
                }
            }
            Some(other) => {
                warn!(
                    "unknown P4HUB_CACHE_BACKEND {other:?}; \
                     falling back to automatic backend selection"
                );
                if valkey_url.is_some() {
                    CacheBackend::Valkey
                } else {
                    CacheBackend::Moka
                }
            }
        }
    }
}

/// Boxed loader future used by [`CacheStore::get_or_load`]: computes the
/// serialized cache payload for a cache miss.
pub type CacheLoadFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, P4Error>> + Send + 'a>>;

/// A cache backend keyed by string with per-entry TTLs.
#[async_trait]
pub trait CacheStore: Send + Sync {
    /// Stable backend identifier (`valkey` | `moka`).
    fn backend_name(&self) -> &'static str;

    /// Returns the cached payload for `key`, or computes it with `load` on a
    /// miss (storing the result under `key` with TTL `ttl`). Implementations
    /// should coalesce concurrent identical loads so only one `p4` command
    /// runs per key (thundering-herd protection).
    async fn get_or_load(
        &self,
        key: String,
        ttl: Duration,
        load: CacheLoadFuture<'_>,
    ) -> Result<(CacheOutcome, Vec<u8>), P4Error>;

    /// Stores `value` under `key`, refreshing any existing entry.
    async fn set(&self, key: String, value: Vec<u8>, ttl: Duration);
}

/// In-process async TTL cache backed by [`moka`](https://docs.rs/moka).
///
/// Entries expire after the per-endpoint TTL. Concurrent `get_or_load` calls
/// for the same key coalesce into a single loader invocation via moka's
/// `try_get_with`, protecting expensive `p4 -ztag` fan-outs from thundering
/// herds. Each distinct TTL gets its own moka cache instance (moka applies
/// its expiry policy per cache).
/// One moka cache instance per distinct TTL (moka applies its expiry policy
/// per cache), keyed by TTL in milliseconds.
type MokaCaches = Mutex<HashMap<u64, Arc<moka::future::Cache<String, Vec<u8>>>>>;

#[derive(Debug)]
pub struct MokaStore {
    caches: MokaCaches,
}

impl MokaStore {
    pub fn new() -> Self {
        Self {
            caches: Mutex::new(HashMap::new()),
        }
    }

    async fn cache_for(&self, ttl: Duration) -> Arc<moka::future::Cache<String, Vec<u8>>> {
        let millis = ttl.as_millis() as u64;
        let mut caches = self.caches.lock().await;
        Arc::clone(
            caches.entry(millis).or_insert_with(|| {
                Arc::new(moka::future::Cache::builder().time_to_live(ttl).build())
            }),
        )
    }

    /// Reads a previously stored payload without invoking any loader.
    pub async fn get(&self, key: &str, ttl: Duration) -> Option<Vec<u8>> {
        self.cache_for(ttl).await.get(key).await
    }
}

impl Default for MokaStore {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl CacheStore for MokaStore {
    fn backend_name(&self) -> &'static str {
        CacheBackend::Moka.as_str()
    }

    async fn get_or_load(
        &self,
        key: String,
        ttl: Duration,
        mut load: CacheLoadFuture<'_>,
    ) -> Result<(CacheOutcome, Vec<u8>), P4Error> {
        let cache = self.cache_for(ttl).await;
        if let Some(value) = cache.get(&key).await {
            return Ok((CacheOutcome::Hit, value));
        }
        // `try_get_with` coalesces concurrent initializations for the same
        // key: only one loader future runs, waiters reuse its value.
        let value = cache
            .try_get_with(key, async { load.as_mut().await })
            .await
            .map_err(|err| (*err).clone())?;
        Ok((CacheOutcome::Miss, value))
    }

    async fn set(&self, key: String, value: Vec<u8>, ttl: Duration) {
        self.cache_for(ttl).await.insert(key, value).await;
    }
}

/// Outcome of a single Valkey round-trip: either the command succeeded (with
/// an optional payload) or Valkey is currently unreachable and the caller
/// should degrade to the in-process fallback.
enum ValkeyStatus<T> {
    Ok(Option<T>),
    Down,
}

/// Connection timeout applied when establishing the Valkey connection at
/// startup, so an unreachable Valkey never blocks p4hub boot.
const VALKEY_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Shared Valkey/Redis cache backend with graceful in-process degradation.
///
/// If Valkey is unreachable at startup, [`ValkeyStore::try_connect`] fails and
/// [`build_cache_store`] falls back to [`MokaStore`]. If Valkey fails at
/// runtime (connection drop, command error), p4hub logs a warning once per
/// degradation transition and serves from an internal `moka` fallback instead
/// of crashing; healthy Valkey responses clear the degraded state again.
pub struct ValkeyStore {
    conn: OnceCell<Mutex<MultiplexedConnection>>,
    fallback: MokaStore,
    /// True while Valkey commands are failing and the moka fallback serves.
    degraded: AtomicBool,
}

impl ValkeyStore {
    /// Establishes the Valkey connection, failing (with a clear warning at the
    /// call site) when the server is unreachable within
    /// [`VALKEY_CONNECT_TIMEOUT`].
    pub async fn try_connect(url: &str) -> Result<Self, String> {
        let client = redis::Client::open(url).map_err(|err| err.to_string())?;
        let conn = tokio::time::timeout(
            VALKEY_CONNECT_TIMEOUT,
            client.get_multiplexed_async_connection(),
        )
        .await
        .map_err(|_| {
            format!(
                "connection to {url} timed out after {}s",
                VALKEY_CONNECT_TIMEOUT.as_secs()
            )
        })?
        .map_err(|err| err.to_string())?;
        Ok(Self {
            conn: OnceCell::from(Mutex::new(conn)),
            fallback: MokaStore::new(),
            degraded: AtomicBool::new(false),
        })
    }

    fn mark_degraded(&self, err: &str) {
        // Log once per degradation transition instead of per failing command.
        if !self.degraded.swap(true, Ordering::AcqRel) {
            warn!(
                error = %err,
                "valkey cache unreachable; degrading to the in-process moka fallback"
            );
        }
    }

    fn mark_healthy(&self) {
        if self.degraded.swap(false, Ordering::AcqRel) {
            tracing::info!("valkey cache is reachable again; leaving moka fallback");
        }
    }

    async fn valkey_get(&self, key: &str) -> ValkeyStatus<Vec<u8>> {
        let Some(conn) = self.conn.get() else {
            self.mark_degraded("valkey connection unavailable");
            return ValkeyStatus::Down;
        };
        let mut conn = conn.lock().await;
        match redis::cmd("GET")
            .arg(key)
            .query_async::<Option<Vec<u8>>>(&mut *conn)
            .await
        {
            Ok(value) => ValkeyStatus::Ok(value),
            Err(err) => {
                self.mark_degraded(&format!("valkey GET {key:?} failed: {err}"));
                ValkeyStatus::Down
            }
        }
    }

    async fn valkey_set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), String> {
        let Some(conn) = self.conn.get() else {
            return Err("valkey connection unavailable".to_string());
        };
        let mut conn = conn.lock().await;
        // Valkey requires EX >= 1; sub-second TTLs round up to one second.
        let expire_secs = ttl.as_secs().max(1);
        redis::cmd("SET")
            .arg(key)
            .arg(value)
            .arg("EX")
            .arg(expire_secs)
            .query_async::<()>(&mut *conn)
            .await
            .map_err(|err| err.to_string())
    }
}

#[async_trait]
impl CacheStore for ValkeyStore {
    fn backend_name(&self) -> &'static str {
        CacheBackend::Valkey.as_str()
    }

    async fn get_or_load(
        &self,
        key: String,
        ttl: Duration,
        mut load: CacheLoadFuture<'_>,
    ) -> Result<(CacheOutcome, Vec<u8>), P4Error> {
        match self.valkey_get(&key).await {
            ValkeyStatus::Ok(Some(value)) => {
                self.mark_healthy();
                return Ok((CacheOutcome::Hit, value));
            }
            ValkeyStatus::Ok(None) => {
                self.mark_healthy();
                let value = load.as_mut().await?;
                if let Err(err) = self.valkey_set(&key, &value, ttl).await {
                    warn!(error = %err, "failed to store {key:?} in valkey");
                }
                return Ok((CacheOutcome::Miss, value));
            }
            ValkeyStatus::Down => {
                // Graceful degradation: serve from the in-process moka
                // fallback so p4hub keeps caching without Valkey.
                if let Some(value) = self.fallback.get(&key, ttl).await {
                    return Ok((CacheOutcome::Hit, value));
                }
                let value = load.as_mut().await?;
                self.fallback.set(key, value.clone(), ttl).await;
                return Ok((CacheOutcome::Miss, value));
            }
        }
    }

    async fn set(&self, key: String, value: Vec<u8>, ttl: Duration) {
        if let Err(err) = self.valkey_set(&key, &value, ttl).await {
            self.mark_degraded(&err);
            self.fallback.set(key, value, ttl).await;
        }
    }
}

/// Builds the cache backend selected by configuration.
///
/// Resolution order:
/// 1. `P4HUB_CACHE_BACKEND=moka` (or auto-selection without `VALKEY_URL`) →
///    [`MokaStore`].
/// 2. Valkey selected → attempt [`ValkeyStore::try_connect`]; on failure log a
///    clear warning and fall back to [`MokaStore`] (never crash p4hub).
pub async fn build_cache_store(
    backend: CacheBackend,
    valkey_url: Option<&str>,
) -> Arc<dyn CacheStore> {
    match backend {
        CacheBackend::Valkey => {
            let url = valkey_url.expect("valkey backend requires VALKEY_URL");
            match ValkeyStore::try_connect(url).await {
                Ok(store) => {
                    tracing::info!("cache backend: valkey ({url})");
                    Arc::new(store)
                }
                Err(err) => {
                    warn!(
                        error = %err,
                        "valkey cache unreachable at startup; \
                         falling back to the in-process moka cache"
                    );
                    Arc::new(MokaStore::new())
                }
            }
        }
        CacheBackend::Moka => {
            tracing::info!("cache backend: moka (in-process)");
            Arc::new(MokaStore::new())
        }
    }
}

/// Caching decorator around any [`P4Client`].
///
/// Every read is keyed by endpoint + normalized filters so different commit
/// server / depot / limit combinations never collide. `?refresh=true` bypass
/// reads (outcome [`CacheOutcome::Bypass`]) while still refreshing the stored
/// entry, and a zero TTL disables caching for that endpoint.
pub struct CachedP4Client {
    inner: Arc<dyn P4Client>,
    store: Arc<dyn CacheStore>,
    ttls: CacheTtls,
}

impl CachedP4Client {
    pub fn new(inner: Arc<dyn P4Client>, store: Arc<dyn CacheStore>, ttls: CacheTtls) -> Self {
        Self { inner, store, ttls }
    }

    /// Stable backend identifier (`valkey` | `moka`) for headers and health.
    pub fn cache_backend_name(&self) -> &'static str {
        self.store.backend_name()
    }

    /// Configured per-endpoint TTLs.
    pub fn cache_ttls(&self) -> CacheTtls {
        self.ttls
    }

    fn cache_key(&self, endpoint: &str, params: &str) -> String {
        format!("p4hub:{}:{endpoint}:{params}", self.inner.provider_name())
    }

    /// Runs `load` through the cache, deserializing the typed result.
    async fn cached<T, F, Fut>(
        &self,
        endpoint: &str,
        params: &str,
        ttl: Duration,
        refresh: bool,
        load: F,
    ) -> Result<(T, CacheOutcome), P4Error>
    where
        T: Serialize + DeserializeOwned + Send,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<T, P4Error>> + Send,
    {
        let key = self.cache_key(endpoint, params);

        if refresh {
            // Bypass the cache read but keep the entry fresh for the next
            // regular request.
            let value = load().await?;
            let bytes =
                serde_json::to_vec(&value).map_err(|err| P4Error::ParseError(err.to_string()))?;
            self.store.set(key, bytes, ttl).await;
            return Ok((value, CacheOutcome::Bypass));
        }

        if ttl.is_zero() {
            // Caching disabled for this endpoint.
            return Ok((load().await?, CacheOutcome::Miss));
        }

        let load_boxed: CacheLoadFuture<'_> = Box::pin(async move {
            let value = load().await?;
            serde_json::to_vec(&value).map_err(|err| P4Error::ParseError(err.to_string()))
        });
        let (outcome, bytes) = self.store.get_or_load(key, ttl, load_boxed).await?;
        let value: T =
            serde_json::from_slice(&bytes).map_err(|err| P4Error::ParseError(err.to_string()))?;
        Ok((value, outcome))
    }

    fn join_servers(servers: Option<&[String]>) -> String {
        servers.map(|servers| servers.join(",")).unwrap_or_default()
    }

    pub async fn get_topology_cached(
        &self,
        refresh: bool,
    ) -> Result<(TopologySnapshot, CacheOutcome), P4Error> {
        self.cached("topology", "", self.ttls.topology, refresh, || {
            self.inner.get_topology()
        })
        .await
    }

    pub async fn list_depots_cached(
        &self,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<Depot>, CacheOutcome), P4Error> {
        let params = Self::join_servers(commit_servers);
        let servers = commit_servers.map(<[String]>::to_vec);
        self.cached("depots", &params, self.ttls.depots, refresh, move || {
            let servers = servers.clone();
            async move { self.inner.list_depots(servers.as_deref()).await }
        })
        .await
    }

    pub async fn list_streams_cached(
        &self,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<Stream>, CacheOutcome), P4Error> {
        let params = format!(
            "{}|{}",
            depot.unwrap_or(""),
            Self::join_servers(commit_servers)
        );
        let depot_owned = depot.map(str::to_owned);
        let servers = commit_servers.map(<[String]>::to_vec);
        self.cached("streams", &params, self.ttls.streams, refresh, move || {
            let depot = depot_owned.clone();
            let servers = servers.clone();
            async move {
                self.inner
                    .list_streams(depot.as_deref(), servers.as_deref())
                    .await
            }
        })
        .await
    }

    pub async fn list_changes_cached(
        &self,
        limit: usize,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<Changelist>, CacheOutcome), P4Error> {
        let params = format!(
            "{limit}|{}|{}",
            depot.unwrap_or(""),
            Self::join_servers(commit_servers)
        );
        let depot_owned = depot.map(str::to_owned);
        let servers = commit_servers.map(<[String]>::to_vec);
        self.cached("changes", &params, self.ttls.changes, refresh, move || {
            let depot = depot_owned.clone();
            let servers = servers.clone();
            async move {
                self.inner
                    .list_changes(limit, depot.as_deref(), servers.as_deref())
                    .await
            }
        })
        .await
    }
}

#[async_trait]
impl P4Client for CachedP4Client {
    fn provider_name(&self) -> &'static str {
        self.inner.provider_name()
    }

    async fn get_topology(&self) -> Result<TopologySnapshot, P4Error> {
        self.get_topology_cached(false)
            .await
            .map(|(value, _)| value)
    }

    async fn list_depots(&self, commit_servers: Option<&[String]>) -> Result<Vec<Depot>, P4Error> {
        self.list_depots_cached(commit_servers, false)
            .await
            .map(|(value, _)| value)
    }

    async fn list_streams(
        &self,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Stream>, P4Error> {
        self.list_streams_cached(depot, commit_servers, false)
            .await
            .map(|(value, _)| value)
    }

    async fn list_changes(
        &self,
        limit: usize,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Changelist>, P4Error> {
        self.list_changes_cached(limit, depot, commit_servers, false)
            .await
            .map(|(value, _)| value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic fake client counting how often each endpoint was hit.
    struct CountingP4Client {
        calls: std::sync::atomic::AtomicUsize,
        latency: Duration,
    }

    impl CountingP4Client {
        fn new(latency: Duration) -> Self {
            Self {
                calls: std::sync::atomic::AtomicUsize::new(0),
                latency,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl P4Client for CountingP4Client {
        fn provider_name(&self) -> &'static str {
            "counting"
        }

        async fn get_topology(&self) -> Result<TopologySnapshot, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(serde_json::from_value(serde_json::json!({
                "provider": "counting",
                "summary": {
                    "totalServers": 0, "commitServerCount": 0, "healthyServers": 0,
                    "degradedServers": 0, "offlineServers": 0, "totalActiveUsers": 0,
                    "totalActiveCommands": 0, "maxReplicationLagMs": 0
                },
                "servers": [],
                "groups": []
            }))
            .unwrap())
        }

        async fn list_depots(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<Depot>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn list_streams(
            &self,
            _depot: Option<&str>,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<Stream>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn list_changes(
            &self,
            _limit: usize,
            _depot: Option<&str>,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<Changelist>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }
    }

    fn load_value(value: Vec<u8>) -> CacheLoadFuture<'static> {
        Box::pin(async move { Ok(value) })
    }

    #[tokio::test]
    async fn moka_store_serves_hits_after_miss() {
        let store = MokaStore::new();
        let ttl = Duration::from_secs(30);

        let (outcome, value) = store
            .get_or_load("k1".into(), ttl, load_value(b"payload".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"payload");

        let (outcome, value) = store
            .get_or_load("k1".into(), ttl, load_value(b"other".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        // The loader is never consulted again on a hit.
        assert_eq!(value, b"payload");

        // Distinct keys are independent.
        let (outcome, _) = store
            .get_or_load("k2".into(), ttl, load_value(b"two".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
    }

    #[tokio::test]
    async fn moka_store_entries_expire_after_ttl() {
        let store = MokaStore::new();
        let ttl = Duration::from_millis(50);

        store
            .get_or_load("k".into(), ttl, load_value(b"v1".to_vec()))
            .await
            .unwrap();
        assert!(store.get("k", ttl).await.is_some());

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(store.get("k", ttl).await.is_none());

        let (outcome, value) = store
            .get_or_load("k".into(), ttl, load_value(b"v2".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"v2");
    }

    #[tokio::test]
    async fn moka_store_coalesces_concurrent_identical_requests() {
        let store = Arc::new(MokaStore::new());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ttl = Duration::from_secs(30);

        // Ten concurrent identical requests must trigger exactly one load.
        let tasks: Vec<_> = (0..10)
            .map(|_| {
                let store = Arc::clone(&store);
                let calls = Arc::clone(&calls);
                tokio::spawn(async move {
                    let load: CacheLoadFuture<'_> = Box::pin(async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        // Hold the load open so every task piles onto it.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Ok(b"coalesced".to_vec())
                    });
                    store.get_or_load("hot".into(), ttl, load).await
                })
            })
            .collect();

        let mut values = Vec::new();
        for task in tasks {
            let (outcome, value) = task.await.unwrap().unwrap();
            assert!(matches!(outcome, CacheOutcome::Hit | CacheOutcome::Miss));
            values.push(value);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(values.iter().all(|value| value == b"coalesced"));

        // Subsequent requests are served from the cache.
        let (outcome, _) = store
            .get_or_load("hot".into(), ttl, load_value(b"ignored".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn valkey_backend_is_selected_only_with_url() {
        assert_eq!(
            CacheBackend::resolve(Some("valkey"), Some("redis://valkey:6379")),
            CacheBackend::Valkey
        );
        assert_eq!(
            CacheBackend::resolve(Some("moka"), Some("redis://valkey:6379")),
            CacheBackend::Moka
        );
        // Auto-selection: valkey only when VALKEY_URL is configured.
        assert_eq!(
            CacheBackend::resolve(None, Some("redis://valkey:6379")),
            CacheBackend::Valkey
        );
        assert_eq!(CacheBackend::resolve(None, None), CacheBackend::Moka);
        // Explicit valkey without a URL degrades to moka.
        assert_eq!(
            CacheBackend::resolve(Some("valkey"), None),
            CacheBackend::Moka
        );
        // Unknown values fall back to auto-selection.
        assert_eq!(
            CacheBackend::resolve(Some("memcached"), None),
            CacheBackend::Moka
        );
        assert_eq!(
            CacheBackend::resolve(Some("VALKEY"), Some("redis://x")),
            CacheBackend::Valkey
        );
    }

    #[tokio::test]
    async fn valkey_store_falls_back_to_moka_when_unreachable() {
        // Port 1 on localhost is reserved and refuses connections instantly.
        let url = "redis://127.0.0.1:1";
        assert!(ValkeyStore::try_connect(url).await.is_err());

        // build_cache_store must never fail: it degrades to moka instead.
        let store = build_cache_store(CacheBackend::Valkey, Some(url)).await;
        assert_eq!(store.backend_name(), "moka");

        // The moka-only path is selected without any URL.
        let store = build_cache_store(CacheBackend::Moka, None).await;
        assert_eq!(store.backend_name(), "moka");
    }

    #[tokio::test]
    async fn valkey_store_degrades_to_moka_on_command_failure() {
        // A store whose connection was never established serves everything
        // through the internal moka fallback without panicking.
        let store = ValkeyStore {
            conn: OnceCell::new(),
            fallback: MokaStore::new(),
            degraded: AtomicBool::new(false),
        };
        assert_eq!(store.backend_name(), "valkey");

        let ttl = Duration::from_secs(30);
        let (outcome, value) = store
            .get_or_load("k".into(), ttl, load_value(b"v".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"v");
        assert!(store.degraded.load(Ordering::SeqCst));

        // The fallback cache serves the next identical request.
        let (outcome, value) = store
            .get_or_load("k".into(), ttl, load_value(b"ignored".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(value, b"v");
    }

    #[tokio::test]
    async fn cached_client_reports_hit_miss_and_bypass() {
        let inner = Arc::new(CountingP4Client::new(Duration::ZERO));
        let client = CachedP4Client::new(
            inner.clone(),
            Arc::new(MokaStore::new()),
            CacheTtls::default(),
        );
        assert_eq!(client.cache_backend_name(), "moka");

        let (snapshot, outcome) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(snapshot.summary.total_servers, 0);

        let (_, outcome) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 1);

        // `refresh=true` bypasses the read but refreshes the entry.
        let (_, outcome) = client.get_topology_cached(true).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Bypass);
        assert_eq!(inner.calls(), 2);

        let (_, outcome) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 2);
    }

    #[tokio::test]
    async fn cached_client_keys_by_filters_and_endpoint() {
        let inner = Arc::new(CountingP4Client::new(Duration::ZERO));
        let client = CachedP4Client::new(
            inner.clone(),
            Arc::new(MokaStore::new()),
            CacheTtls::default(),
        );

        let servers = vec!["commit-a".to_string()];
        let (_, outcome) = client
            .list_depots_cached(Some(&servers), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);

        // Same filter set: cache hit.
        let (_, outcome) = client
            .list_depots_cached(Some(&servers), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);

        // A different commit server filter is a different cache key.
        let other = vec!["commit-b".to_string()];
        let (_, outcome) = client
            .list_depots_cached(Some(&other), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);

        // A different endpoint is a different cache key too.
        let (_, outcome) = client.list_streams_cached(None, None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 3);
    }

    #[tokio::test]
    async fn cached_client_zero_ttl_disables_caching() {
        let inner = Arc::new(CountingP4Client::new(Duration::ZERO));
        let ttls = CacheTtls {
            topology: Duration::ZERO,
            ..CacheTtls::default()
        };
        let client = CachedP4Client::new(inner.clone(), Arc::new(MokaStore::new()), ttls);

        for _ in 0..3 {
            let (_, outcome) = client.get_topology_cached(false).await.unwrap();
            assert_eq!(outcome, CacheOutcome::Miss);
        }
        assert_eq!(inner.calls(), 3);
    }

    #[test]
    fn cache_ttls_default_to_issue_values() {
        let ttls = CacheTtls::default();
        assert_eq!(ttls.topology, Duration::from_secs(30));
        assert_eq!(ttls.depots, Duration::from_secs(60));
        assert_eq!(ttls.streams, Duration::from_secs(30));
        assert_eq!(ttls.changes, Duration::from_secs(10));
    }
}
