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
//!   with `tokio-comp` + `connection-manager`) reading `VALKEY_URL`. When
//!   Valkey is unreachable at startup or fails at runtime, p4hub logs a clear
//!   warning and gracefully degrades to the in-process `moka` fallback
//!   instead of crashing.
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
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use serde::{de::DeserializeOwned, Serialize};
use tokio::sync::Mutex;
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

/// Treats empty or whitespace-only URLs as unset (e.g. `VALKEY_URL=` in
/// `.env.schema` must not select the Valkey backend).
fn normalized_url(url: Option<&str>) -> Option<&str> {
    url.map(str::trim).filter(|url| !url.is_empty())
}

/// Redacts any userinfo (credentials) from a Redis URL before it reaches logs
/// or error messages, e.g. `redis://:password@host:6379` becomes
/// `redis://<redacted>@host:6379`. Never log raw `VALKEY_URL` values.
fn redact_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let authority_start = scheme_end + 3;
    let authority_end = url[authority_start..]
        .find(['/', '?', '#'])
        .map(|offset| authority_start + offset)
        .unwrap_or(url.len());
    let authority = &url[authority_start..authority_end];
    match authority.rfind('@') {
        Some(at) => format!(
            "{}://<redacted>@{}{}",
            &url[..scheme_end],
            &authority[at + 1..],
            &url[authority_end..]
        ),
        None => url.to_string(),
    }
}

/// Replaces every occurrence of `url` inside `text` with its redacted form,
/// so error strings echoing the connection URL never leak credentials.
fn redact_urls_in(text: &str, url: &str) -> String {
    if url.is_empty() {
        return text.to_string();
    }
    text.replace(url, &redact_url(url))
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
    ///
    /// Empty or whitespace-only `VALKEY_URL` values count as unset.
    pub fn resolve(explicit: Option<&str>, valkey_url: Option<&str>) -> Self {
        let valkey_url = normalized_url(valkey_url);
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
    /// Stable backend identifier (`valkey` | `moka`). Implementations behind
    /// a graceful degradation fallback report the backend that is *actually
    /// serving* requests (see [`CacheStore::degraded`]).
    fn backend_name(&self) -> &'static str;

    /// `true` while the configured backend is failing and the in-process
    /// fallback is serving requests.
    fn degraded(&self) -> bool {
        false
    }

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

/// One moka cache instance per distinct TTL (moka applies its expiry policy
/// per cache). Keyed by the [`Duration`] itself so distinct TTLs never
/// collapse onto one another through integer truncation.
type MokaCaches = Mutex<HashMap<Duration, Arc<moka::future::Cache<String, Vec<u8>>>>>;

/// Upper bound on entries kept per TTL bucket. Query parameters are embedded
/// in cache keys, so this bound keeps in-process memory from growing without
/// limit over the TTL window (moka evicts least-recently-used entries first).
const MOKA_MAX_ENTRIES: u64 = 10_000;

/// In-process async TTL cache backed by [`moka`](https://docs.rs/moka).
///
/// Entries expire after the per-endpoint TTL. Concurrent `get_or_load` calls
/// for the same key coalesce into a single loader invocation via moka's
/// `try_get_with`, protecting expensive `p4 -ztag` fan-outs from thundering
/// herds. Each distinct TTL gets its own moka cache instance (moka applies
/// its expiry policy per cache).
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
        let mut caches = self.caches.lock().await;
        Arc::clone(caches.entry(ttl).or_insert_with(|| {
            Arc::new(
                moka::future::Cache::builder()
                    .time_to_live(ttl)
                    .max_capacity(MOKA_MAX_ENTRIES)
                    .build(),
            )
        }))
    }

    /// Reads a previously stored payload without invoking any loader.
    #[cfg(test)]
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
        // `try_get_with` coalesces concurrent initializations for the same
        // key: only one loader future runs, waiters reuse its value — and an
        // already-cached key never invokes the loader at all. Tracking
        // whether the loader actually ran lets coalesced waiters report
        // `Hit` instead of misreporting `Miss`.
        let mut loaded = false;
        let value = cache
            .try_get_with(key, async {
                loaded = true;
                load.as_mut().await
            })
            .await
            .map_err(|err| (*err).clone())?;
        Ok((
            if loaded {
                CacheOutcome::Miss
            } else {
                CacheOutcome::Hit
            },
            value,
        ))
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

/// Timeout applied when establishing the Valkey connection at startup, so an
/// unreachable Valkey never blocks p4hub boot.
const VALKEY_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Bound on a single runtime Valkey `GET`/`SET` round-trip, so a
/// blackholed/unresponsive server degrades to the moka fallback instead of
/// stalling requests indefinitely.
const VALKEY_COMMAND_TIMEOUT: Duration = Duration::from_secs(2);

/// Shared Valkey/Redis cache backend with graceful in-process degradation.
///
/// If Valkey is unreachable at startup, [`ValkeyStore::try_connect`] fails and
/// [`build_cache_store`] falls back to [`MokaStore`]. The connection uses
/// `redis::aio::ConnectionManager`, which is `Clone` (concurrent commands are
/// never serialized), lock-free, and reconnects automatically after TCP drops
/// or Valkey restarts — so [`ValkeyStore::degraded`] recovers by itself once
/// Valkey is reachable again. While commands fail, p4hub logs a warning once
/// per degradation transition and serves from an internal `moka` fallback
/// instead of crashing; [`ValkeyStore::backend_name`] then honestly reports
/// `moka` as the serving backend.
pub struct ValkeyStore {
    conn: ConnectionManager,
    fallback: MokaStore,
    /// True while Valkey commands are failing and the moka fallback serves.
    degraded: AtomicBool,
}

impl ValkeyStore {
    /// Establishes the Valkey connection, failing (with a clear warning at the
    /// call site) when the server is unreachable within
    /// [`VALKEY_CONNECT_TIMEOUT`]. Runtime commands are bounded by
    /// [`VALKEY_COMMAND_TIMEOUT`]; errors never embed raw credentials from
    /// `url`.
    pub async fn try_connect(url: &str) -> Result<Self, String> {
        let redacted = redact_url(url);
        let client = redis::Client::open(url).map_err(|err| {
            format!(
                "invalid VALKEY_URL ({redacted}): {}",
                redact_urls_in(&err.to_string(), url)
            )
        })?;
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(VALKEY_CONNECT_TIMEOUT))
            .set_response_timeout(Some(VALKEY_COMMAND_TIMEOUT));
        let conn = tokio::time::timeout(
            VALKEY_CONNECT_TIMEOUT + Duration::from_secs(1),
            ConnectionManager::new_with_config(client, config),
        )
        .await
        .map_err(|_| {
            format!(
                "connection to {redacted} timed out after {}s",
                (VALKEY_CONNECT_TIMEOUT + Duration::from_secs(1)).as_secs()
            )
        })?
        .map_err(|err| {
            format!(
                "connection to {redacted} failed: {}",
                redact_urls_in(&err.to_string(), url)
            )
        })?;
        Ok(Self {
            conn,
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
        // ConnectionManager is Clone and lock-free: clone it per command so
        // concurrent GETs/SETs never serialize (AGENTS.md Parallelize-First).
        let mut conn = self.conn.clone();
        match tokio::time::timeout(
            VALKEY_COMMAND_TIMEOUT,
            redis::cmd("GET")
                .arg(key)
                .query_async::<Option<Vec<u8>>>(&mut conn),
        )
        .await
        {
            Ok(Ok(value)) => ValkeyStatus::Ok(value),
            Ok(Err(err)) => {
                self.mark_degraded(&format!("valkey GET {key:?} failed: {err}"));
                ValkeyStatus::Down
            }
            Err(_) => {
                self.mark_degraded(&format!(
                    "valkey GET {key:?} timed out after {}s",
                    VALKEY_COMMAND_TIMEOUT.as_secs()
                ));
                ValkeyStatus::Down
            }
        }
    }

    async fn valkey_set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), String> {
        let mut conn = self.conn.clone();
        // Valkey requires EX >= 1; sub-second TTLs round up to one second.
        let expire_secs = ttl.as_secs().max(1);
        match tokio::time::timeout(
            VALKEY_COMMAND_TIMEOUT,
            redis::cmd("SET")
                .arg(key)
                .arg(value)
                .arg("EX")
                .arg(expire_secs)
                .query_async::<()>(&mut conn),
        )
        .await
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(err.to_string()),
            Err(_) => Err(format!(
                "valkey SET {key:?} timed out after {}s",
                VALKEY_COMMAND_TIMEOUT.as_secs()
            )),
        }
    }
}

#[async_trait]
impl CacheStore for ValkeyStore {
    /// Reports the backend that is *actually serving*: `valkey` while healthy,
    /// `moka` while degraded so `X-Cache-Backend` never misreports.
    fn backend_name(&self) -> &'static str {
        if self.degraded.load(Ordering::SeqCst) {
            CacheBackend::Moka.as_str()
        } else {
            CacheBackend::Valkey.as_str()
        }
    }

    fn degraded(&self) -> bool {
        self.degraded.load(Ordering::SeqCst)
    }

    async fn get_or_load(
        &self,
        key: String,
        ttl: Duration,
        load: CacheLoadFuture<'_>,
    ) -> Result<(CacheOutcome, Vec<u8>), P4Error> {
        match self.valkey_get(&key).await {
            ValkeyStatus::Ok(Some(value)) => {
                self.mark_healthy();
                return Ok((CacheOutcome::Hit, value));
            }
            ValkeyStatus::Ok(None) => {
                self.mark_healthy();
                // Coalesce concurrent misses through the in-process fallback
                // (thundering-herd protection on the default backend), then
                // persist the recomputed payload into Valkey.
                let (outcome, value) = self.fallback.get_or_load(key.clone(), ttl, load).await?;
                if outcome == CacheOutcome::Miss {
                    if let Err(err) = self.valkey_set(&key, &value, ttl).await {
                        // The value already lives in the moka fallback; just
                        // flag the degradation so health/headers reflect it.
                        self.mark_degraded(&err);
                    }
                }
                return Ok((outcome, value));
            }
            ValkeyStatus::Down => {
                // Graceful degradation: delegate to the moka fallback so
                // request coalescing is preserved while ConnectionManager
                // reconnects in the background.
                self.fallback.get_or_load(key, ttl, load).await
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
///
/// An empty or whitespace-only `VALKEY_URL` counts as unset and falls back to
/// [`MokaStore`] without panicking.
pub async fn build_cache_store(
    backend: CacheBackend,
    valkey_url: Option<&str>,
) -> Arc<dyn CacheStore> {
    let url = normalized_url(valkey_url);
    match backend {
        CacheBackend::Valkey => match url {
            Some(url) => match ValkeyStore::try_connect(url).await {
                Ok(store) => {
                    tracing::info!("cache backend: valkey ({})", redact_url(url));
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
            },
            None => {
                warn!(
                    "P4HUB_CACHE_BACKEND=valkey but VALKEY_URL is unset or empty; \
                     falling back to the in-process moka cache"
                );
                Arc::new(MokaStore::new())
            }
        },
        CacheBackend::Moka => {
            tracing::info!("cache backend: moka (in-process)");
            Arc::new(MokaStore::new())
        }
    }
}

/// Caching decorator around any [`P4Client`].
///
/// Every read is keyed by endpoint + JSON-encoded normalized filters (so no
/// parameter value — including `None` vs `Some("")` and values containing
/// delimiters — can collide) so different commit server / depot / limit
/// combinations never collide. `?refresh=true` bypass reads
/// (outcome [`CacheOutcome::Bypass`]) while still refreshing the stored
/// entry, and a zero TTL disables caching for that endpoint (reads *and*
/// writes).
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
    /// While a Valkey store is degraded this reports `moka`, the backend
    /// actually serving requests.
    pub fn cache_backend_name(&self) -> &'static str {
        self.store.backend_name()
    }

    /// `true` while the configured backend is degraded and the in-process
    /// fallback serves requests (surfaced via `/api/v1/health`).
    pub fn cache_degraded(&self) -> bool {
        self.store.degraded()
    }

    /// Configured per-endpoint TTLs.
    pub fn cache_ttls(&self) -> CacheTtls {
        self.ttls
    }

    fn cache_key(&self, endpoint: &str, params: &str) -> String {
        format!("p4hub:{}:{endpoint}:{params}", self.inner.provider_name())
    }

    /// JSON-encodes filter parameters into a cache-key fragment. JSON
    /// escaping guarantees distinct parameter tuples (including `None` vs
    /// `Some("")` and values containing `|` or `:`) never collide.
    fn json_params<T: Serialize>(params: &T) -> String {
        serde_json::to_string(params).unwrap_or_default()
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
        F: Fn() -> Fut + Clone + Send,
        Fut: Future<Output = Result<T, P4Error>> + Send,
    {
        if ttl.is_zero() {
            // Caching disabled for this endpoint: never read or write the
            // cache, not even for `?refresh=true`.
            let outcome = if refresh {
                CacheOutcome::Bypass
            } else {
                CacheOutcome::Miss
            };
            return Ok((load().await?, outcome));
        }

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

        let load_boxed: CacheLoadFuture<'_> = {
            let load = load.clone();
            Box::pin(async move {
                let value = load().await?;
                serde_json::to_vec(&value).map_err(|err| P4Error::ParseError(err.to_string()))
            })
        };
        let (outcome, bytes) = self.store.get_or_load(key.clone(), ttl, load_boxed).await?;
        match serde_json::from_slice::<T>(&bytes) {
            Ok(value) => Ok((value, outcome)),
            Err(err) => {
                // A cached payload written by an older p4hub version (schema
                // drift) must not 502 for the whole TTL: treat the corrupt
                // bytes as a cache miss, recompute, and overwrite the entry.
                tracing::warn!(
                    endpoint,
                    error = %err,
                    "cached payload failed to deserialize; recomputing and refreshing the entry"
                );
                let value = load().await?;
                let bytes = serde_json::to_vec(&value)
                    .map_err(|err| P4Error::ParseError(err.to_string()))?;
                self.store.set(key, bytes, ttl).await;
                Ok((value, CacheOutcome::Miss))
            }
        }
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
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&servers);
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
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&(depot, servers.as_deref()));
        let depot_owned = depot.map(str::to_owned);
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
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&(limit, depot, servers.as_deref()));
        let depot_owned = depot.map(str::to_owned);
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

    /// Builds a [`ValkeyStore`] whose connection points at a dead port, so
    /// every runtime command fails and the moka fallback must serve.
    async fn dead_valkey_store() -> ValkeyStore {
        let client = redis::Client::open("redis://127.0.0.1:1").unwrap();
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(Duration::from_millis(200)))
            .set_response_timeout(Some(Duration::from_millis(500)));
        let conn = ConnectionManager::new_lazy_with_config(client, config).unwrap();
        ValkeyStore {
            conn,
            fallback: MokaStore::new(),
            degraded: AtomicBool::new(false),
        }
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

        // Ten concurrent identical requests must trigger exactly one load,
        // with exactly one request reporting MISS and the coalesced waiters
        // reporting HIT.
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
        let mut misses = 0;
        for task in tasks {
            let (outcome, value) = task.await.unwrap().unwrap();
            if outcome == CacheOutcome::Miss {
                misses += 1;
            }
            values.push(value);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(misses, 1, "only the loader reports MISS");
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
        // Empty / whitespace-only VALKEY_URL (e.g. `VALKEY_URL=` from
        // .env.schema) counts as unset.
        assert_eq!(CacheBackend::resolve(None, Some("")), CacheBackend::Moka);
        assert_eq!(
            CacheBackend::resolve(Some("valkey"), Some("   ")),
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
    async fn redact_url_strips_credentials() {
        assert_eq!(
            redact_url("redis://:password@valkey:6379"),
            "redis://<redacted>@valkey:6379"
        );
        assert_eq!(
            redact_url("rediss://user:pass@valkey:6379/0"),
            "rediss://<redacted>@valkey:6379/0"
        );
        assert_eq!(redact_url("redis://valkey:6379"), "redis://valkey:6379");
        assert!(redact_urls_in(
            "connect redis://:pw@host:6379 failed",
            "redis://:pw@host:6379"
        )
        .contains("<redacted>"));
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

        // An empty/whitespace VALKEY_URL falls back to moka without panicking.
        let store = build_cache_store(CacheBackend::Valkey, Some("")).await;
        assert_eq!(store.backend_name(), "moka");
        let store = build_cache_store(CacheBackend::Valkey, Some("  ")).await;
        assert_eq!(store.backend_name(), "moka");
    }

    #[tokio::test]
    async fn valkey_store_degrades_to_moka_on_command_failure() {
        // A store whose Valkey endpoint is dead serves everything through
        // the internal moka fallback without panicking.
        let store = dead_valkey_store().await;
        assert_eq!(store.backend_name(), "valkey");
        assert!(!store.degraded());

        let ttl = Duration::from_secs(30);
        let (outcome, value) = store
            .get_or_load("k".into(), ttl, load_value(b"v".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"v");
        assert!(store.degraded());
        // A degraded store reports the backend that actually serves
        // requests, so headers/health never misreport `valkey`.
        assert_eq!(store.backend_name(), "moka");

        // The fallback cache serves the next identical request (with
        // coalescing preserved), and it is reported as a hit.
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
    async fn cached_client_distinguishes_absent_and_empty_depot_filters() {
        // `depot: None` and `depot: Some("")` are different cache keys (the
        // JSON-encoded key never conflates them, and values containing `|`
        // cannot collide across fields).
        let inner = Arc::new(CountingP4Client::new(Duration::ZERO));
        let client = CachedP4Client::new(
            inner.clone(),
            Arc::new(MokaStore::new()),
            CacheTtls::default(),
        );

        let (_, outcome) = client
            .list_streams_cached(Some(""), None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        let (_, outcome) = client.list_streams_cached(None, None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 2);

        // Each key is stable on repetition.
        let (_, outcome) = client
            .list_streams_cached(Some(""), None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        let (_, outcome) = client.list_streams_cached(None, None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 2);

        // A `|` inside a filter value cannot collide with another field.
        let (_, outcome) = client
            .list_changes_cached(1, Some("a|b"), None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        let (_, outcome) = client
            .list_changes_cached(1, None, Some(&["b".to_string()]), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 4);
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

    #[tokio::test]
    async fn cached_client_zero_ttl_refresh_does_not_write_cache() {
        // With caching disabled (TTL 0), `?refresh=true` must bypass reads
        // *and* never write to the backend (no `EX 1` round-trips).
        let inner = Arc::new(CountingP4Client::new(Duration::ZERO));
        let ttls = CacheTtls {
            topology: Duration::ZERO,
            ..CacheTtls::default()
        };
        let client = CachedP4Client::new(inner.clone(), Arc::new(MokaStore::new()), ttls);

        let (_, outcome) = client.get_topology_cached(true).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Bypass);
        assert_eq!(inner.calls(), 1);

        // Nothing was stored: a regular request still recomputes.
        let (_, outcome) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 2);
    }

    #[tokio::test]
    async fn cached_client_treats_corrupt_payload_as_miss() {
        // Simulate a payload written by an older p4hub version (schema
        // drift): corrupt cached bytes must not 502 for the whole TTL.
        let store = Arc::new(MokaStore::new());
        let inner = Arc::new(CountingP4Client::new(Duration::ZERO));
        let client = CachedP4Client::new(inner.clone(), store.clone(), CacheTtls::default());
        let key = client.cache_key("topology", "");
        store
            .set(
                key,
                b"{\"not\":\"the current schema\"}".to_vec(),
                Duration::from_secs(30),
            )
            .await;

        let (snapshot, outcome) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(snapshot.summary.total_servers, 0);
        assert_eq!(inner.calls(), 1);

        // The refreshed entry is now a valid hit.
        let (_, outcome) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 1);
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
