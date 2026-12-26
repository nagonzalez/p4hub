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
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use serde::{de::DeserializeOwned, Serialize};
use tokio::sync::{watch, Mutex};
use tracing::warn;

use super::{
    ChangeDetail, Changelist, ClientWorkspace, Depot, License, MonitorProcess, P4Client, P4Error,
    P4Group, P4User, PathSize, ProtectTable, SetCommitGroupResult, Stream, TopologySnapshot,
    Trigger, UpgradeStep,
};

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
    pub change_detail: Duration,
    pub triggers: Duration,
    pub users: Duration,
    pub clients: Duration,
    pub groups: Duration,
    pub upgrades: Duration,
}

impl Default for CacheTtls {
    fn default() -> Self {
        Self {
            topology: Duration::from_secs(30),
            depots: Duration::from_secs(60),
            streams: Duration::from_secs(30),
            changes: Duration::from_secs(10),
            // Changelist details are read far less often than the changelist
            // list and are immutable once submitted, so they get a generous
            // default TTL.
            change_detail: Duration::from_secs(30),
            triggers: Duration::from_secs(30),
            // User accounts change far less frequently than changelists or
            // streams, so they get the longest default TTL. Client workspaces
            // and groups are similarly slow-moving data and share the TTL.
            users: Duration::from_secs(300),
            clients: Duration::from_secs(300),
            groups: Duration::from_secs(300),
            // Server upgrade steps change only around server upgrades, so
            // they are slow-moving data like users/clients/groups.
            upgrades: Duration::from_secs(300),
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
            change_detail: env_duration("P4HUB_CACHE_TTL_CHANGE_DETAIL_SECS", 30),
            triggers: env_duration("P4HUB_CACHE_TTL_TRIGGERS_SECS", 30),
            users: env_duration("P4HUB_CACHE_TTL_USERS_SECS", 300),
            clients: env_duration("P4HUB_CACHE_TTL_CLIENTS_SECS", 300),
            groups: env_duration("P4HUB_CACHE_TTL_GROUPS_SECS", 300),
            upgrades: env_duration("P4HUB_CACHE_TTL_UPGRADES_SECS", 300),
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
    ///
    /// The third tuple element names the backend that *actually served* the
    /// request, so response headers can never disagree with the serving
    /// backend during a degradation/recovery transition.
    async fn get_or_load(
        &self,
        key: String,
        ttl: Duration,
        load: CacheLoadFuture<'_>,
    ) -> Result<(CacheOutcome, Vec<u8>, &'static str), P4Error>;

    /// Stores `value` under `key`, refreshing any existing entry, and returns
    /// the backend that accepted the write (the one that will serve the next
    /// read).
    async fn set(&self, key: String, value: Vec<u8>, ttl: Duration) -> &'static str;

    /// Invalidates cached entries whose key starts with `prefix`.
    async fn invalidate_prefix(&self, prefix: &str);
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
    ) -> Result<(CacheOutcome, Vec<u8>, &'static str), P4Error> {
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
            CacheBackend::Moka.as_str(),
        ))
    }

    async fn set(&self, key: String, value: Vec<u8>, ttl: Duration) -> &'static str {
        self.cache_for(ttl).await.insert(key, value).await;
        CacheBackend::Moka.as_str()
    }

    async fn invalidate_prefix(&self, _prefix: &str) {
        let caches: Vec<Arc<moka::future::Cache<String, Vec<u8>>>> =
            self.caches.lock().await.values().cloned().collect();
        for cache in caches {
            cache.invalidate_all();
            cache.run_pending_tasks().await;
        }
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

/// Circuit-breaker cooldown. While Valkey is degraded, requests are served
/// directly from the in-process fallback and Valkey is probed at most once
/// per cooldown window, so a failing (or hung) backend never stalls API and
/// MCP requests with per-request timeouts.
const VALKEY_PROBE_COOLDOWN: Duration = Duration::from_secs(5);

/// Connection manager config shared by the eager and lazy paths. Retries are
/// disabled: the circuit breaker owns recovery probing, and manager-internal
/// retries would multiply the per-request stall when Valkey is down.
fn manager_config(connect_timeout: Duration, command_timeout: Duration) -> ConnectionManagerConfig {
    ConnectionManagerConfig::new()
        .set_connection_timeout(Some(connect_timeout))
        .set_response_timeout(Some(command_timeout))
        .set_number_of_retries(0)
}

/// Shared state for one in-flight singleflight load.
///
/// The leader owns the `watch::Sender`; waiters clone `rx` while holding
/// `ValkeyStore::inflight`. Because the channel starts as `None`, waiters can
/// never run ahead of the leader. If the leader is cancelled before producing
/// a result, its [`LeaderGuard`] removes the entry and drops the sender so
/// waiters wake up and elect a new leader.
type InFlightResult = Option<Result<Vec<u8>, P4Error>>;

struct InFlightLoad {
    rx: watch::Receiver<InFlightResult>,
}

type InFlightMap = std::sync::Mutex<HashMap<String, Arc<InFlightLoad>>>;

/// RAII guard for the active singleflight leader.
///
/// Guarantees that `key` is removed from `inflight` *before* the `watch::Sender`
/// is dropped — even if the leader future is cancelled mid-flight — so waiters
/// never observe an orphaned entry and cancelled keys never leak.
struct LeaderGuard<'a> {
    inflight: &'a InFlightMap,
    key: String,
    entry: Arc<InFlightLoad>,
    tx: Option<watch::Sender<InFlightResult>>,
}

impl LeaderGuard<'_> {
    fn remove_entry(&self) {
        let mut inflight = self
            .inflight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if inflight
            .get(&self.key)
            .is_some_and(|existing| Arc::ptr_eq(existing, &self.entry))
        {
            inflight.remove(&self.key);
        }
    }

    /// Publishes `result` to all waiters and removes the entry from `inflight`.
    fn finish(mut self, result: Result<Vec<u8>, P4Error>) {
        self.remove_entry();
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result));
        }
    }
}

impl Drop for LeaderGuard<'_> {
    fn drop(&mut self) {
        // Remove our entry first so waiters woken by dropping `tx` immediately
        // below cannot re-attach to this dead slot.
        self.remove_entry();
        let _ = self.tx.take();
    }
}

enum SingleflightRole<'a> {
    Leader(LeaderGuard<'a>),
    Waiter(watch::Receiver<InFlightResult>),
}

/// RAII guard that releases [`ValkeyStore::probing`] on drop, ensuring a
/// cancelled recovery probe never traps the store in degraded mode and that
/// non-probing callers never clear an active probe.
struct ProbeGuard<'a> {
    probing: &'a AtomicBool,
}

impl Drop for ProbeGuard<'_> {
    fn drop(&mut self) {
        self.probing.store(false, Ordering::Release);
    }
}

enum CircuitGate<'a> {
    /// Circuit is open: serve/write via the fallback without touching Valkey.
    Open,
    /// Caller may touch Valkey. Holds `Some(ProbeGuard)` iff this caller
    /// claimed the single degraded-mode recovery probe.
    Proceed(Option<ProbeGuard<'a>>),
}

/// Shared Valkey/Redis cache backend with graceful in-process degradation.
///
/// If Valkey is unreachable at startup (while `VALKEY_URL` still parses), the
/// store starts in degraded mode with a lazy connection: `/api/v1/health`
/// reports `degraded: true` and the store probes Valkey again automatically
/// once it is reachable. The connection uses `redis::aio::ConnectionManager`,
/// which is `Clone` (concurrent commands are never serialized), lock-free,
/// and reconnects automatically after TCP drops or Valkey restarts.
///
/// While Valkey commands fail, a circuit breaker opens: requests are served
/// directly from the internal `moka` fallback without network round-trips,
/// and only a single probe per [`VALKEY_PROBE_COOLDOWN`] window touches the
/// network to detect recovery. `backend_name` then honestly reports `moka`
/// as the serving backend.
pub struct ValkeyStore {
    conn: ConnectionManager,
    /// Degraded-mode cache only: serves requests (with coalescing) while the
    /// circuit breaker is open. Never consulted while Valkey is healthy, and
    /// kept write-through consistent with Valkey so outages never serve
    /// stale entries over fresh ones.
    fallback: MokaStore,
    /// In-flight singleflight coalescing for healthy Valkey misses. Uses a
    /// synchronous mutex (never held across `.await`) so [`LeaderGuard::drop`]
    /// can always clean up cancelled loads synchronously.
    inflight: InFlightMap,
    /// True while Valkey commands are failing and the moka fallback serves.
    degraded: AtomicBool,
    /// Guards the single recovery probe allowed per cooldown window.
    probing: AtomicBool,
    /// Monotonic origin for `next_probe_ms`, immune to wall-clock adjustments.
    started_at: Instant,
    /// Milliseconds since `started_at` until the next Valkey probe is allowed
    /// while degraded.
    next_probe_ms: AtomicU64,
}

impl ValkeyStore {
    /// Establishes the Valkey connection. Fails only when `url` is invalid;
    /// when the URL parses but the server is unreachable at startup, the
    /// store starts in degraded mode with a lazy connection instead (p4hub
    /// never crashes and auto-recovers once Valkey comes up). Runtime
    /// commands are bounded by [`VALKEY_COMMAND_TIMEOUT`]; errors never
    /// embed raw credentials from `url`.
    pub async fn try_connect(url: &str) -> Result<Self, String> {
        let redacted = redact_url(url);
        let client = redis::Client::open(url).map_err(|err| {
            format!(
                "invalid VALKEY_URL ({redacted}): {}",
                redact_urls_in(&err.to_string(), url)
            )
        })?;
        let attempt = tokio::time::timeout(
            VALKEY_CONNECT_TIMEOUT + Duration::from_secs(1),
            ConnectionManager::new_with_config(
                client.clone(),
                manager_config(VALKEY_CONNECT_TIMEOUT, VALKEY_COMMAND_TIMEOUT),
            ),
        );
        let degraded = |err: String| -> Result<Self, String> {
            warn!(
                error = %err,
                "valkey cache unreachable at startup; \
                 starting in degraded mode with the in-process moka fallback"
            );
            let conn = ConnectionManager::new_lazy_with_config(
                client.clone(),
                manager_config(VALKEY_COMMAND_TIMEOUT, VALKEY_COMMAND_TIMEOUT),
            )
            .map_err(|err| redact_urls_in(&err.to_string(), url))?;
            Ok(Self::with_connection(conn, true))
        };
        match attempt.await {
            Ok(Ok(conn)) => Ok(Self::with_connection(conn, false)),
            Ok(Err(err)) => degraded(format!(
                "connection to {redacted} failed: {}",
                redact_urls_in(&err.to_string(), url)
            )),
            Err(_) => degraded(format!(
                "connection to {redacted} timed out after {}s",
                (VALKEY_CONNECT_TIMEOUT + Duration::from_secs(1)).as_secs()
            )),
        }
    }

    fn with_connection(conn: ConnectionManager, degraded: bool) -> Self {
        Self {
            conn,
            fallback: MokaStore::new(),
            inflight: std::sync::Mutex::new(HashMap::new()),
            degraded: AtomicBool::new(degraded),
            probing: AtomicBool::new(false),
            started_at: Instant::now(),
            // A store starting degraded probes Valkey on its first request.
            next_probe_ms: AtomicU64::new(0),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn serving_backend(&self) -> &'static str {
        if self.degraded.load(Ordering::Acquire) {
            CacheBackend::Moka.as_str()
        } else {
            CacheBackend::Valkey.as_str()
        }
    }

    fn mark_degraded(&self, err: &str) {
        // Log once per degradation transition instead of per failing command.
        if !self.degraded.swap(true, Ordering::AcqRel) {
            warn!(
                error = %err,
                "valkey cache unreachable; degrading to the in-process moka fallback"
            );
        }
        // Open (or extend) the circuit-breaker window: subsequent requests
        // are served from the fallback without Valkey round-trips until the
        // cooldown expires and one probe succeeds.
        let cooldown_ms = u64::try_from(VALKEY_PROBE_COOLDOWN.as_millis()).unwrap_or(u64::MAX);
        self.next_probe_ms.store(
            self.elapsed_ms().saturating_add(cooldown_ms),
            Ordering::Release,
        );
    }

    fn mark_healthy(&self) {
        if self.degraded.swap(false, Ordering::AcqRel) {
            tracing::info!("valkey cache is reachable again; leaving moka fallback");
        }
    }

    /// Checks whether this request may touch Valkey.
    ///
    /// - When healthy, returns [`CircuitGate::Proceed(None)`] (does not touch
    ///   `self.probing`).
    /// - While degraded and within cooldown, returns [`CircuitGate::Open`].
    /// - Once the cooldown expires, exactly one caller claims `self.probing`
    ///   and receives [`CircuitGate::Proceed(Some(ProbeGuard))`]; dropping the
    ///   guard releases `self.probing` even if the probing request is cancelled.
    ///   All other concurrent callers receive [`CircuitGate::Open`].
    fn acquire_valkey_gate(&self) -> CircuitGate<'_> {
        if !self.degraded.load(Ordering::Acquire) {
            return CircuitGate::Proceed(None);
        }
        if self.elapsed_ms() < self.next_probe_ms.load(Ordering::Acquire) {
            return CircuitGate::Open;
        }
        // Cooldown expired: claim the single recovery probe for this window.
        if self
            .probing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            CircuitGate::Proceed(Some(ProbeGuard {
                probing: &self.probing,
            }))
        } else {
            CircuitGate::Open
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

    /// Serves a request from the degraded-mode fallback cache (with its own
    /// coalescing), never touching the network.
    async fn serve_from_fallback(
        &self,
        key: String,
        ttl: Duration,
        load: CacheLoadFuture<'_>,
    ) -> Result<(CacheOutcome, Vec<u8>, &'static str), P4Error> {
        let (outcome, value, _) = self.fallback.get_or_load(key, ttl, load).await?;
        Ok((outcome, value, CacheBackend::Moka.as_str()))
    }

    /// Coalesces concurrent loads for the same key (thundering-herd
    /// protection) *without* consulting the degraded-mode fallback cache:
    /// the leader loads, persists the fresh payload into Valkey, and keeps
    /// the fallback as a consistent write-through warm copy; waiters reuse
    /// the leader's fresh value. A Valkey miss therefore always recomputes
    /// and always repopulates Valkey — never a stale fallback hit.
    ///
    /// Cancellation-safe: if the leader future is dropped mid-flight, its
    /// [`LeaderGuard`] removes the slot and closes the watch channel so any
    /// waiting callers loop and elect a new leader.
    async fn singleflight_load(
        &self,
        key: String,
        ttl: Duration,
        mut load: CacheLoadFuture<'_>,
    ) -> Result<(CacheOutcome, Vec<u8>, &'static str), P4Error> {
        loop {
            let role = {
                let mut inflight = self
                    .inflight
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(entry) = inflight.get(&key) {
                    SingleflightRole::Waiter(entry.rx.clone())
                } else {
                    let (tx, rx) = watch::channel(None);
                    let entry = Arc::new(InFlightLoad { rx });
                    inflight.insert(key.clone(), Arc::clone(&entry));
                    SingleflightRole::Leader(LeaderGuard {
                        inflight: &self.inflight,
                        key: key.clone(),
                        entry,
                        tx: Some(tx),
                    })
                }
            };

            match role {
                SingleflightRole::Leader(guard) => {
                    let loaded = load.as_mut().await;
                    if let Ok(bytes) = &loaded {
                        // Persist into Valkey and keep the degraded-mode fallback as
                        // a consistent warm copy, so a later outage or Valkey restart
                        // can never serve a stale entry over a fresh one.
                        if let Err(err) = self.valkey_set(&key, bytes, ttl).await {
                            self.mark_degraded(&err);
                        }
                        self.fallback.set(key.clone(), bytes.clone(), ttl).await;
                    }
                    guard.finish(loaded.clone());
                    let bytes = loaded?;
                    return Ok((CacheOutcome::Miss, bytes, self.serving_backend()));
                }
                SingleflightRole::Waiter(mut rx) => {
                    let waited = rx
                        .wait_for(|value| value.is_some())
                        .await
                        .ok()
                        .and_then(|value| value.clone());
                    let result = waited.or_else(|| rx.borrow().clone());
                    if let Some(loaded) = result {
                        let bytes = loaded?;
                        return Ok((CacheOutcome::Hit, bytes, self.serving_backend()));
                    }
                    // The leader was cancelled before producing a result and
                    // its Drop guard removed the dead slot; loop to elect a
                    // new leader or join the next in-flight load.
                }
            }
        }
    }
}

#[async_trait]
impl CacheStore for ValkeyStore {
    /// Reports the backend that is *actually serving*: `valkey` while healthy,
    /// `moka` while degraded so `X-Cache-Backend` never misreports.
    fn backend_name(&self) -> &'static str {
        self.serving_backend()
    }

    fn degraded(&self) -> bool {
        self.degraded.load(Ordering::Acquire)
    }

    async fn get_or_load(
        &self,
        key: String,
        ttl: Duration,
        load: CacheLoadFuture<'_>,
    ) -> Result<(CacheOutcome, Vec<u8>, &'static str), P4Error> {
        // Circuit breaker: while degraded, serve from the in-process fallback
        // without Valkey round-trips; only the single request that claims the
        // probe guard touches the network per cooldown window.
        let probe_guard = match self.acquire_valkey_gate() {
            CircuitGate::Open => return self.serve_from_fallback(key, ttl, load).await,
            CircuitGate::Proceed(guard) => guard,
        };
        match self.valkey_get(&key).await {
            ValkeyStatus::Ok(Some(value)) => {
                self.mark_healthy();
                drop(probe_guard);
                Ok((CacheOutcome::Hit, value, CacheBackend::Valkey.as_str()))
            }
            ValkeyStatus::Ok(None) => {
                self.mark_healthy();
                drop(probe_guard);
                // Healthy miss: recompute via singleflight and always
                // repopulate Valkey (never serve the fallback stale entry).
                self.singleflight_load(key, ttl, load).await
            }
            ValkeyStatus::Down => {
                drop(probe_guard);
                // Graceful degradation: the fallback keeps coalescing while
                // the circuit breaker probes Valkey periodically.
                self.serve_from_fallback(key, ttl, load).await
            }
        }
    }

    async fn set(&self, key: String, value: Vec<u8>, ttl: Duration) -> &'static str {
        // While the circuit breaker is open (or another caller already holds
        // the recovery probe), do not stall the write on a failing Valkey:
        // keep the fallback consistent and let the active probe detect recovery.
        let probe_guard = match self.acquire_valkey_gate() {
            CircuitGate::Open => {
                self.fallback.set(key, value, ttl).await;
                return CacheBackend::Moka.as_str();
            }
            CircuitGate::Proceed(guard) => guard,
        };
        match self.valkey_set(&key, &value, ttl).await {
            Ok(()) => {
                // A successful write proves Valkey is back: leave degraded
                // mode and keep the fallback write-through consistent.
                self.mark_healthy();
                drop(probe_guard);
                self.fallback.set(key, value, ttl).await;
                CacheBackend::Valkey.as_str()
            }
            Err(err) => {
                self.mark_degraded(&err);
                drop(probe_guard);
                self.fallback.set(key, value, ttl).await;
                CacheBackend::Moka.as_str()
            }
        }
    }

    async fn invalidate_prefix(&self, prefix: &str) {
        self.fallback.invalidate_prefix(prefix).await;
        let _probe_guard = match self.acquire_valkey_gate() {
            CircuitGate::Open => return,
            CircuitGate::Proceed(guard) => guard,
        };
        let mut conn = self.conn.clone();
        let pattern = format!("{prefix}*");
        let mut cursor: u64 = 0;
        loop {
            let scan_res = tokio::time::timeout(
                VALKEY_COMMAND_TIMEOUT,
                redis::cmd("SCAN")
                    .arg(cursor)
                    .arg("MATCH")
                    .arg(&pattern)
                    .arg("COUNT")
                    .arg(100)
                    .query_async::<(u64, Vec<String>)>(&mut conn),
            )
            .await;
            let (next_cursor, keys) = match scan_res {
                Ok(Ok(pair)) => {
                    self.mark_healthy();
                    pair
                }
                Ok(Err(err)) => {
                    self.mark_degraded(&format!("valkey SCAN {pattern:?} failed: {err}"));
                    return;
                }
                Err(_) => {
                    self.mark_degraded(&format!(
                        "valkey SCAN {pattern:?} timed out after {}s",
                        VALKEY_COMMAND_TIMEOUT.as_secs()
                    ));
                    return;
                }
            };
            if !keys.is_empty() {
                let del_res = tokio::time::timeout(
                    VALKEY_COMMAND_TIMEOUT,
                    redis::cmd("DEL").arg(&keys).query_async::<()>(&mut conn),
                )
                .await;
                if let Ok(Err(err)) = del_res {
                    self.mark_degraded(&format!("valkey DEL failed: {err}"));
                    return;
                } else if del_res.is_err() {
                    self.mark_degraded(&format!(
                        "valkey DEL timed out after {}s",
                        VALKEY_COMMAND_TIMEOUT.as_secs()
                    ));
                    return;
                }
            }
            if next_cursor == 0 {
                break;
            }
            cursor = next_cursor;
        }
    }
}

/// Builds the cache backend selected by configuration.
///
/// Resolution order:
/// 1. `P4HUB_CACHE_BACKEND=moka` (or auto-selection without `VALKEY_URL`) →
///    [`MokaStore`].
/// 2. Valkey selected → [`ValkeyStore::try_connect`]: an invalid URL logs a
///    clear warning and falls back to [`MokaStore`]; a valid but currently
///    unreachable server starts a *degraded* [`ValkeyStore`] (health reports
///    `degraded: true`) that auto-recovers once Valkey is reachable. p4hub
///    never crashes and never sticks on plain moka until restart.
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
                    if store.degraded() {
                        warn!(
                            "valkey cache unreachable at startup ({}); \
                             serving from the in-process moka fallback until Valkey recovers",
                            redact_url(url)
                        );
                    } else {
                        tracing::info!("cache backend: valkey ({})", redact_url(url));
                    }
                    Arc::new(store)
                }
                Err(err) => {
                    warn!(
                        error = %err,
                        "invalid VALKEY_URL; falling back to the in-process moka cache"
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

    /// Runs `load` through the cache, deserializing the typed result. The
    /// third tuple element is the backend that *actually served* the request
    /// (so `X-Cache-Backend` always matches the outcome even while a
    /// degradation/recovery transition is in flight).
    async fn cached<T, F, Fut>(
        &self,
        endpoint: &str,
        params: &str,
        ttl: Duration,
        refresh: bool,
        load: F,
    ) -> Result<(T, CacheOutcome, &'static str), P4Error>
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
            return Ok((load().await?, outcome, self.store.backend_name()));
        }

        let key = self.cache_key(endpoint, params);

        if refresh {
            // Bypass the cache read but keep the entry fresh for the next
            // regular request.
            let value = load().await?;
            let bytes =
                serde_json::to_vec(&value).map_err(|err| P4Error::ParseError(err.to_string()))?;
            let backend = self.store.set(key, bytes, ttl).await;
            return Ok((value, CacheOutcome::Bypass, backend));
        }

        let load_boxed: CacheLoadFuture<'_> = {
            let load = load.clone();
            Box::pin(async move {
                let value = load().await?;
                serde_json::to_vec(&value).map_err(|err| P4Error::ParseError(err.to_string()))
            })
        };
        let (outcome, bytes, backend) =
            self.store.get_or_load(key.clone(), ttl, load_boxed).await?;
        match serde_json::from_slice::<T>(&bytes) {
            Ok(value) => Ok((value, outcome, backend)),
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
                let backend = self.store.set(key, bytes, ttl).await;
                Ok((value, CacheOutcome::Miss, backend))
            }
        }
    }

    pub async fn get_topology_cached(
        &self,
        refresh: bool,
    ) -> Result<(TopologySnapshot, CacheOutcome, &'static str), P4Error> {
        self.cached("topology", "", self.ttls.topology, refresh, || {
            self.inner.get_topology()
        })
        .await
    }

    pub async fn list_depots_cached(
        &self,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<Depot>, CacheOutcome, &'static str), P4Error> {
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
    ) -> Result<(Vec<Stream>, CacheOutcome, &'static str), P4Error> {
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
    ) -> Result<(Vec<Changelist>, CacheOutcome, &'static str), P4Error> {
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

    /// Cached `p4 -ztag describe -s <change>` fan-out, keyed by changelist
    /// number and commit server filter.
    pub async fn describe_change_cached(
        &self,
        change: u64,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<ChangeDetail>, CacheOutcome, &'static str), P4Error> {
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&(change, servers.as_deref()));
        self.cached(
            "change-detail",
            &params,
            self.ttls.change_detail,
            refresh,
            move || {
                let servers = servers.clone();
                async move { self.inner.describe_change(change, servers.as_deref()).await }
            },
        )
        .await
    }

    pub async fn list_triggers_cached(
        &self,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<Trigger>, CacheOutcome, &'static str), P4Error> {
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&servers);
        self.cached(
            "triggers",
            &params,
            self.ttls.triggers,
            refresh,
            move || {
                let servers = servers.clone();
                async move { self.inner.list_triggers(servers.as_deref()).await }
            },
        )
        .await
    }

    pub async fn list_users_cached(
        &self,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<P4User>, CacheOutcome, &'static str), P4Error> {
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&servers);
        self.cached("users", &params, self.ttls.users, refresh, move || {
            let servers = servers.clone();
            async move { self.inner.list_users(servers.as_deref()).await }
        })
        .await
    }

    pub async fn list_clients_cached(
        &self,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<ClientWorkspace>, CacheOutcome, &'static str), P4Error> {
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&servers);
        self.cached("clients", &params, self.ttls.clients, refresh, move || {
            let servers = servers.clone();
            async move { self.inner.list_clients(servers.as_deref()).await }
        })
        .await
    }

    pub async fn list_groups_cached(
        &self,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<P4Group>, CacheOutcome, &'static str), P4Error> {
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&servers);
        self.cached("groups", &params, self.ttls.groups, refresh, move || {
            let servers = servers.clone();
            async move { self.inner.list_groups(servers.as_deref()).await }
        })
        .await
    }

    /// Cached `p4 -ztag upgrades` fan-out across every configured commit
    /// server. Upgrade steps change only around server upgrades, so this is
    /// slow-moving data keyed by the optional commit server filter.
    pub async fn list_upgrades_cached(
        &self,
        commit_servers: Option<&[String]>,
        refresh: bool,
    ) -> Result<(Vec<UpgradeStep>, CacheOutcome, &'static str), P4Error> {
        let servers: Option<Vec<String>> = commit_servers.map(<[String]>::to_vec);
        let params = Self::json_params(&servers);
        self.cached(
            "upgrades",
            &params,
            self.ttls.upgrades,
            refresh,
            move || {
                let servers = servers.clone();
                async move { self.inner.list_upgrades(servers.as_deref()).await }
            },
        )
        .await
    }

    /// Invalidates every cached entry belonging to this provider (topology,
    /// depots, streams, changes, and users).
    pub async fn invalidate_all(&self) {
        let prefix = format!("p4hub:{}:", self.inner.provider_name());
        self.store.invalidate_prefix(&prefix).await;
    }

    /// Persists a new `commitGroup` label and immediately invalidates cached
    /// views so the updated label appears right away.
    pub async fn set_commit_group_and_invalidate(
        &self,
        server_id: &str,
        current_commit_group: Option<&str>,
        new_commit_group: &str,
    ) -> Result<SetCommitGroupResult, P4Error> {
        let result = self
            .inner
            .set_commit_group(server_id, current_commit_group, new_commit_group)
            .await?;
        self.invalidate_all().await;
        Ok(result)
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
            .map(|(value, ..)| value)
    }

    async fn list_depots(&self, commit_servers: Option<&[String]>) -> Result<Vec<Depot>, P4Error> {
        self.list_depots_cached(commit_servers, false)
            .await
            .map(|(value, ..)| value)
    }

    async fn list_streams(
        &self,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Stream>, P4Error> {
        self.list_streams_cached(depot, commit_servers, false)
            .await
            .map(|(value, ..)| value)
    }

    async fn list_changes(
        &self,
        limit: usize,
        depot: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Changelist>, P4Error> {
        self.list_changes_cached(limit, depot, commit_servers, false)
            .await
            .map(|(value, ..)| value)
    }

    async fn describe_change(
        &self,
        change: u64,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ChangeDetail>, P4Error> {
        self.describe_change_cached(change, commit_servers, false)
            .await
            .map(|(value, ..)| value)
    }

    async fn list_triggers(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<Trigger>, P4Error> {
        self.list_triggers_cached(commit_servers, false)
            .await
            .map(|(value, ..)| value)
    }

    async fn list_users(&self, commit_servers: Option<&[String]>) -> Result<Vec<P4User>, P4Error> {
        self.list_users_cached(commit_servers, false)
            .await
            .map(|(value, ..)| value)
    }

    async fn list_sizes(
        &self,
        path: Option<&str>,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<PathSize>, P4Error> {
        // Sizes are queried live: no cache tier (the endpoint is read-only
        // diagnostics and always reflects current server state).
        self.inner.list_sizes(path, commit_servers).await
    }

    async fn get_protect(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ProtectTable>, P4Error> {
        self.inner.get_protect(commit_servers).await
    }

    async fn list_licenses(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<License>, P4Error> {
        self.inner.list_licenses(commit_servers).await
    }

    async fn list_clients(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<ClientWorkspace>, P4Error> {
        self.list_clients_cached(commit_servers, false)
            .await
            .map(|(value, ..)| value)
    }

    async fn list_groups(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<P4Group>, P4Error> {
        self.list_groups_cached(commit_servers, false)
            .await
            .map(|(value, ..)| value)
    }

    async fn set_commit_group(
        &self,
        server_id: &str,
        current_commit_group: Option<&str>,
        new_commit_group: &str,
    ) -> Result<SetCommitGroupResult, P4Error> {
        self.set_commit_group_and_invalidate(server_id, current_commit_group, new_commit_group)
            .await
    }

    async fn list_monitor(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<MonitorProcess>, P4Error> {
        // Strictly read-only monitor views are never cached: fan out directly
        // to the inner provider on every request.
        self.inner.list_monitor(commit_servers).await
    }

    async fn list_upgrades(
        &self,
        commit_servers: Option<&[String]>,
    ) -> Result<Vec<UpgradeStep>, P4Error> {
        self.list_upgrades_cached(commit_servers, false)
            .await
            .map(|(value, ..)| value)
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

        async fn describe_change(
            &self,
            _change: u64,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<ChangeDetail>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn list_triggers(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<Trigger>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn list_users(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<P4User>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn list_sizes(
            &self,
            _path: Option<&str>,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<PathSize>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn get_protect(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<ProtectTable>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn list_licenses(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<License>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn list_clients(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<ClientWorkspace>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn list_groups(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<P4Group>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.latency).await;
            Ok(vec![])
        }

        async fn set_commit_group(
            &self,
            server_id: &str,
            current_commit_group: Option<&str>,
            new_commit_group: &str,
        ) -> Result<SetCommitGroupResult, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(SetCommitGroupResult {
                server_id: server_id.to_string(),
                previous_commit_group: current_commit_group.unwrap_or(server_id).to_string(),
                commit_group: new_commit_group.to_string(),
                property: crate::p4::COMMIT_GROUP_PROPERTY.to_string(),
            })
        }

        async fn list_monitor(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<MonitorProcess>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![])
        }

        async fn list_upgrades(
            &self,
            _commit_servers: Option<&[String]>,
        ) -> Result<Vec<UpgradeStep>, P4Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![])
        }
    }

    fn load_value(value: Vec<u8>) -> CacheLoadFuture<'static> {
        Box::pin(async move { Ok(value) })
    }

    /// Builds a [`ValkeyStore`] whose connection points at a dead port, so
    /// every runtime command fails and the moka fallback must serve.
    fn dead_valkey_store() -> ValkeyStore {
        let client = redis::Client::open("redis://127.0.0.1:1").unwrap();
        let conn = ConnectionManager::new_lazy_with_config(
            client,
            manager_config(Duration::from_millis(200), Duration::from_millis(500)),
        )
        .unwrap();
        ValkeyStore::with_connection(conn, false)
    }

    /// Minimal in-process RESP stub server (PING / GET / SET ... EX /
    /// FLUSHALL) so the Valkey happy path, restart/flush behavior, and
    /// degradation/recovery can be exercised end to end without a real
    /// server.
    struct RespStub {
        storage: Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
        /// When true, connections are accepted and closed immediately and
        /// in-flight sessions stop answering (simulating an outage/restart).
        down: Arc<AtomicBool>,
        /// When true, commands are read but never answered (blackhole), so
        /// client commands burn their timeout.
        hang: Arc<AtomicBool>,
    }

    impl RespStub {
        async fn spawn() -> (Self, u16) {
            let stub = Self {
                storage: Arc::new(std::sync::Mutex::new(HashMap::new())),
                down: Arc::new(AtomicBool::new(false)),
                hang: Arc::new(AtomicBool::new(false)),
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let storage = Arc::clone(&stub.storage);
            let down = Arc::clone(&stub.down);
            let hang = Arc::clone(&stub.hang);
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    if down.load(Ordering::Acquire) {
                        // Refuse connections like a stopped server.
                        drop(stream);
                        continue;
                    }
                    let storage = Arc::clone(&storage);
                    let down = Arc::clone(&down);
                    let hang = Arc::clone(&hang);
                    tokio::spawn(async move {
                        serve_stub_connection(stream, storage, down, hang).await;
                    });
                }
            });
            (stub, port)
        }

        fn url(&self, port: u16) -> String {
            format!("redis://127.0.0.1:{port}")
        }

        /// Simulates a Valkey restart with an empty dataset (`--save ""`).
        async fn clear(&self) {
            self.storage.lock().unwrap().clear();
        }
    }

    async fn serve_stub_connection(
        stream: tokio::net::TcpStream,
        storage: Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
        down: Arc<AtomicBool>,
        hang: Arc<AtomicBool>,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        loop {
            // Read one RESP array command: `*N`, then N bulk strings.
            let mut header = String::new();
            if reader.read_line(&mut header).await.unwrap_or(0) == 0 {
                break; // Client disconnected.
            }
            let Some(arg_count) = header
                .trim()
                .strip_prefix('*')
                .and_then(|count| count.parse::<usize>().ok())
            else {
                break;
            };
            let mut args = Vec::with_capacity(arg_count);
            let mut complete = true;
            for _ in 0..arg_count {
                let mut len_line = String::new();
                if reader.read_line(&mut len_line).await.unwrap_or(0) == 0 {
                    complete = false;
                    break;
                }
                let Ok(len) = len_line
                    .trim()
                    .strip_prefix('$')
                    .unwrap_or_default()
                    .parse::<usize>()
                else {
                    complete = false;
                    break;
                };
                let mut buf = vec![0; len];
                if reader.read_exact(&mut buf).await.is_err() {
                    complete = false;
                    break;
                }
                let mut crlf = [0; 2];
                if reader.read_exact(&mut crlf).await.is_err() {
                    complete = false;
                    break;
                }
                args.push(buf);
            }
            if !complete {
                break;
            }
            // Stop answering like a downed server before replying.
            if down.load(Ordering::Acquire) {
                break;
            }
            while hang.load(Ordering::Acquire) {
                // Stall while hung so client commands time out or can be
                // cancelled mid-flight; resume once `hang` is cleared.
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let command = args
                .first()
                .map(|arg| String::from_utf8_lossy(arg).to_ascii_uppercase());
            let response = match command.as_deref() {
                Some("PING") => b"+PONG\r\n".to_vec(),
                Some("GET") if args.len() == 2 => {
                    let key = String::from_utf8_lossy(&args[1]);
                    match storage.lock().unwrap().get(key.as_ref()) {
                        Some(value) => {
                            let mut resp = format!("${}\r\n", value.len()).into_bytes();
                            resp.extend_from_slice(value);
                            resp.extend_from_slice(b"\r\n");
                            resp
                        }
                        None => b"$-1\r\n".to_vec(),
                    }
                }
                Some("SET") if args.len() >= 3 => {
                    let key = String::from_utf8_lossy(&args[1]).into_owned();
                    storage.lock().unwrap().insert(key, args[2].clone());
                    b"+OK\r\n".to_vec()
                }
                Some("FLUSHALL") => {
                    storage.lock().unwrap().clear();
                    b"+OK\r\n".to_vec()
                }
                _ => b"+OK\r\n".to_vec(),
            };
            if writer.write_all(&response).await.is_err() {
                break;
            }
        }
    }

    #[tokio::test]
    async fn moka_store_serves_hits_after_miss() {
        let store = MokaStore::new();
        let ttl = Duration::from_secs(30);

        let (outcome, value, _) = store
            .get_or_load("k1".into(), ttl, load_value(b"payload".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"payload");

        let (outcome, value, _) = store
            .get_or_load("k1".into(), ttl, load_value(b"other".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        // The loader is never consulted again on a hit.
        assert_eq!(value, b"payload");

        // Distinct keys are independent.
        let (outcome, _, _) = store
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

        let (outcome, value, _) = store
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
            let (outcome, value, _) = task.await.unwrap().unwrap();
            if outcome == CacheOutcome::Miss {
                misses += 1;
            }
            values.push(value);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(misses, 1, "only the loader reports MISS");
        assert!(values.iter().all(|value| value == b"coalesced"));

        // Subsequent requests are served from the cache.
        let (outcome, _, _) = store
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
    async fn valkey_store_starts_degraded_when_unreachable_at_startup() {
        // Port 1 on localhost is reserved and refuses connections instantly.
        let url = "redis://127.0.0.1:1";
        // A parseable URL with an unreachable server starts in degraded mode
        // (lazy connection) instead of failing or sticking on plain moka:
        // health must report degraded and the store must auto-recover.
        let store = ValkeyStore::try_connect(url).await.unwrap();
        assert!(store.degraded());
        assert_eq!(store.backend_name(), "moka");

        // build_cache_store must never fail and must keep the degraded
        // ValkeyStore (not a plain MokaStore) so recovery is automatic.
        let store = build_cache_store(CacheBackend::Valkey, Some(url)).await;
        assert_eq!(store.backend_name(), "moka");
        assert!(store.degraded());

        // An invalid URL still falls back to plain moka (no recovery possible).
        let store = build_cache_store(CacheBackend::Valkey, Some("invalid://localhost")).await;
        assert_eq!(store.backend_name(), "moka");
        assert!(!store.degraded());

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
        let store = dead_valkey_store();
        assert_eq!(store.backend_name(), "valkey");
        assert!(!store.degraded());

        let ttl = Duration::from_secs(30);
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"v".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"v");
        assert_eq!(backend, "moka");
        assert!(store.degraded());
        // A degraded store reports the backend that actually serves
        // requests, so headers/health never misreport `valkey`.
        assert_eq!(store.backend_name(), "moka");

        // The fallback cache serves the next identical request (with
        // coalescing preserved), and it is reported as a hit.
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"ignored".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(value, b"v");
        assert_eq!(backend, "moka");
    }

    #[tokio::test]
    async fn valkey_store_serves_hits_misses_and_refresh_against_live_valkey() {
        let (stub, port) = RespStub::spawn().await;
        let store = ValkeyStore::try_connect(&stub.url(port)).await.unwrap();
        assert!(!store.degraded());
        assert_eq!(store.backend_name(), "valkey");

        let ttl = Duration::from_secs(30);
        // Miss: the loader runs and the payload lands in Valkey.
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"v1".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"v1");
        assert_eq!(backend, "valkey");
        assert_eq!(
            stub.storage.lock().unwrap().get("k").map(Vec::as_slice),
            Some(&b"v1"[..])
        );

        // Hit: served from Valkey; the loader is never consulted again.
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"stale".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(value, b"v1");
        assert_eq!(backend, "valkey");

        // `?refresh=true` write path: Valkey and the fallback stay consistent.
        assert_eq!(store.set("k".into(), b"v2".to_vec(), ttl).await, "valkey");
        let (outcome, value, _) = store
            .get_or_load("k".into(), ttl, load_value(b"stale".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(value, b"v2");
        assert!(!store.degraded());
    }

    #[tokio::test]
    async fn valkey_store_repopulates_valkey_after_restart_or_eviction() {
        // Regression: a Valkey miss (restart, eviction, flush) must never be
        // papered over by a stale fallback entry, and must repopulate Valkey.
        let (stub, port) = RespStub::spawn().await;
        let store = ValkeyStore::try_connect(&stub.url(port)).await.unwrap();
        let ttl = Duration::from_secs(30);
        store
            .get_or_load("k".into(), ttl, load_value(b"v1".to_vec()))
            .await
            .unwrap();
        // Simulate a Valkey restart with an empty dataset (`--save ""`).
        stub.clear().await;

        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"v2".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss, "a Valkey miss must recompute");
        assert_eq!(value, b"v2");
        assert_eq!(backend, "valkey");
        assert!(!store.degraded());
        // Valkey is repopulated with the fresh value.
        assert_eq!(
            stub.storage.lock().unwrap().get("k").map(Vec::as_slice),
            Some(&b"v2"[..])
        );
    }

    #[tokio::test]
    async fn valkey_store_refresh_survives_outage_without_stale_fallback_reads() {
        // Regression: after `?refresh=true` updates Valkey, a later outage
        // must not serve the pre-refresh stale value from the fallback.
        let (stub, port) = RespStub::spawn().await;
        let store = ValkeyStore::try_connect(&stub.url(port)).await.unwrap();
        let ttl = Duration::from_secs(30);
        store
            .get_or_load("k".into(), ttl, load_value(b"v1".to_vec()))
            .await
            .unwrap();
        assert_eq!(store.set("k".into(), b"v2".to_vec(), ttl).await, "valkey");

        // Valkey goes away: the next request degrades and serves from the
        // write-through fallback, which must hold the refreshed value.
        stub.down.store(true, Ordering::SeqCst);
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"v3".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(value, b"v2");
        assert_eq!(backend, "moka");
        assert!(store.degraded());
    }

    #[tokio::test]
    async fn valkey_store_degrades_and_recovers_with_circuit_breaker() {
        let (stub, port) = RespStub::spawn().await;
        let store = ValkeyStore::try_connect(&stub.url(port)).await.unwrap();
        let ttl = Duration::from_secs(30);
        store
            .get_or_load("k".into(), ttl, load_value(b"v1".to_vec()))
            .await
            .unwrap();

        // Outage: the command fails fast and the store degrades to the
        // fallback, which still holds the write-through entry.
        stub.down.store(true, Ordering::SeqCst);
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"v2".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(value, b"v1");
        assert_eq!(backend, "moka");
        assert!(store.degraded());

        // While the circuit breaker is open, requests are served from the
        // fallback without any Valkey round-trip (fast, no probe stall).
        let start = std::time::Instant::now();
        let (outcome, _, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"ignored".to_vec()))
            .await
            .unwrap();
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "degraded requests must not wait on Valkey"
        );
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(backend, "moka");

        // Valkey comes back; once the probe cooldown expires, the next
        // request probes, recovers, and serves from Valkey again.
        stub.down.store(false, Ordering::SeqCst);
        store.next_probe_ms.store(0, Ordering::Release);
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"stale".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(value, b"v1", "recovered hits must come from Valkey");
        assert_eq!(backend, "valkey");
        assert!(!store.degraded());
    }

    #[tokio::test]
    async fn valkey_store_circuit_breaker_bounds_stalls_on_hanging_valkey() {
        let (stub, port) = RespStub::spawn().await;
        let store = ValkeyStore::try_connect(&stub.url(port)).await.unwrap();
        let ttl = Duration::from_secs(30);

        // Blackholed Valkey: the first probe burns the command timeout ...
        stub.hang.store(true, Ordering::SeqCst);
        let start = std::time::Instant::now();
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"v1".to_vec()))
            .await
            .unwrap();
        assert!(start.elapsed() >= VALKEY_COMMAND_TIMEOUT);
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"v1");
        assert_eq!(backend, "moka");
        assert!(store.degraded());

        // ... but subsequent requests within the cooldown window are served
        // from the fallback immediately, without waiting on the hang.
        stub.hang.store(false, Ordering::SeqCst);
        let start = std::time::Instant::now();
        let (outcome, value, backend) = store
            .get_or_load("k".into(), ttl, load_value(b"ignored".to_vec()))
            .await
            .unwrap();
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "degraded requests must not wait on a hanging Valkey"
        );
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(value, b"v1");
        assert_eq!(backend, "moka");
    }

    #[tokio::test]
    async fn valkey_store_coalesces_concurrent_misses() {
        let (stub, port) = RespStub::spawn().await;
        let store = Arc::new(ValkeyStore::try_connect(&stub.url(port)).await.unwrap());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ttl = Duration::from_secs(30);

        let tasks: Vec<_> = (0..16)
            .map(|_| {
                let store = Arc::clone(&store);
                let calls = Arc::clone(&calls);
                tokio::spawn(async move {
                    let load: CacheLoadFuture<'_> = Box::pin(async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        Ok(b"coalesced-valkey".to_vec())
                    });
                    store.get_or_load("hot-valkey".into(), ttl, load).await
                })
            })
            .collect();

        let mut misses = 0;
        let mut hits = 0;
        for task in tasks {
            let (outcome, value, backend) = task.await.unwrap().unwrap();
            assert_eq!(value, b"coalesced-valkey");
            assert_eq!(backend, "valkey");
            match outcome {
                CacheOutcome::Miss => misses += 1,
                CacheOutcome::Hit => hits += 1,
                CacheOutcome::Bypass => panic!("unexpected bypass"),
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(misses, 1);
        assert_eq!(hits, 15);
        assert!(store.inflight.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn valkey_store_singleflight_recovers_from_leader_cancellation() {
        let (stub, port) = RespStub::spawn().await;
        let store = Arc::new(ValkeyStore::try_connect(&stub.url(port)).await.unwrap());
        let ttl = Duration::from_secs(30);

        let leader_entered = Arc::new(tokio::sync::Notify::new());
        let leader_task = {
            let store = Arc::clone(&store);
            let entered = Arc::clone(&leader_entered);
            tokio::spawn(async move {
                let load: CacheLoadFuture<'_> = Box::pin(async move {
                    entered.notify_one();
                    std::future::pending::<Result<Vec<u8>, P4Error>>().await
                });
                store.get_or_load("cancel-key".into(), ttl, load).await
            })
        };

        // Ensure the leader owns the singleflight slot before waiters arrive.
        leader_entered.notified().await;

        let waiter_loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let waiters: Vec<_> = (0..3)
            .map(|_| {
                let store = Arc::clone(&store);
                let waiter_loads = Arc::clone(&waiter_loads);
                tokio::spawn(async move {
                    let load: CacheLoadFuture<'_> = Box::pin(async move {
                        waiter_loads.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        Ok(b"recovered".to_vec())
                    });
                    store.get_or_load("cancel-key".into(), ttl, load).await
                })
            })
            .collect();

        // Give waiters time to attach to the leader's watch channel.
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            waiter_loads.load(Ordering::SeqCst),
            0,
            "waiters must wait on the leader while it is active"
        );

        // Cancel the leader mid-flight; its Drop guard must remove the slot
        // and wake waiters so one of them becomes the new leader.
        leader_task.abort();
        let _ = leader_task.await;

        let mut misses = 0;
        for waiter in waiters {
            let (outcome, value, backend) = waiter.await.unwrap().unwrap();
            assert_eq!(value, b"recovered");
            assert_eq!(backend, "valkey");
            if outcome == CacheOutcome::Miss {
                misses += 1;
            }
        }
        assert_eq!(
            waiter_loads.load(Ordering::SeqCst),
            1,
            "waiters must coalesce onto the newly elected leader"
        );
        assert_eq!(misses, 1);
        assert!(store.inflight.lock().unwrap().is_empty());

        // Cancelling a lone leader for another key must not leak in `inflight`.
        let lone_entered = Arc::new(tokio::sync::Notify::new());
        let lone = {
            let store = Arc::clone(&store);
            let entered = Arc::clone(&lone_entered);
            tokio::spawn(async move {
                let load: CacheLoadFuture<'_> = Box::pin(async move {
                    entered.notify_one();
                    std::future::pending::<Result<Vec<u8>, P4Error>>().await
                });
                store.get_or_load("orphan-key".into(), ttl, load).await
            })
        };
        lone_entered.notified().await;
        lone.abort();
        let _ = lone.await;
        assert!(store.inflight.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn valkey_store_probe_guard_releases_on_cancellation() {
        let (stub, port) = RespStub::spawn().await;
        let store = Arc::new(ValkeyStore::try_connect(&stub.url(port)).await.unwrap());
        let ttl = Duration::from_secs(30);

        // Put the store into degraded mode with cooldown expired and a
        // hanging server so the recovery probe stalls in `valkey_get`.
        store.mark_degraded("simulated outage");
        store.next_probe_ms.store(0, Ordering::Release);
        stub.hang.store(true, Ordering::SeqCst);

        let probe_task = {
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                store
                    .get_or_load("probe-key".into(), ttl, load_value(b"v1".to_vec()))
                    .await
            })
        };

        // Wait until the probing task has claimed `probing`.
        let mut claimed = false;
        for _ in 0..50 {
            if store.probing.load(Ordering::Acquire) {
                claimed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(claimed, "expected probing request to claim probe slot");

        // Cancel the probing request mid-flight; ProbeGuard must release
        // `probing` so the store is never permanently trapped in degraded mode.
        probe_task.abort();
        let _ = probe_task.await;
        assert!(
            !store.probing.load(Ordering::Acquire),
            "cancelled probe must release probing flag"
        );

        // Once Valkey responds again, the next request probes and recovers.
        stub.hang.store(false, Ordering::SeqCst);
        let (outcome, value, backend) = store
            .get_or_load("probe-key".into(), ttl, load_value(b"v2".to_vec()))
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(value, b"v2");
        assert_eq!(backend, "valkey");
        assert!(!store.degraded());
    }

    #[tokio::test]
    async fn valkey_store_set_respects_single_probe_gate() {
        let (stub, port) = RespStub::spawn().await;
        let store = Arc::new(ValkeyStore::try_connect(&stub.url(port)).await.unwrap());
        let ttl = Duration::from_secs(30);

        store.mark_degraded("simulated outage");
        store.next_probe_ms.store(0, Ordering::Release);
        stub.hang.store(true, Ordering::SeqCst);

        // One request claims the single recovery probe while Valkey is hung.
        let probe_task = {
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                store
                    .get_or_load("probe-key".into(), ttl, load_value(b"v1".to_vec()))
                    .await
            })
        };
        for _ in 0..50 {
            if store.probing.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(store.probing.load(Ordering::Acquire));

        // A concurrent `?refresh=true` write (`set`) must respect the active
        // probe guard and fall back to moka immediately instead of stalling.
        let start = Instant::now();
        let backend = store.set("k".into(), b"fresh".to_vec(), ttl).await;
        assert_eq!(backend, "moka");
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "set() must not bypass the single-probe gate"
        );

        probe_task.abort();
        let _ = probe_task.await;
        assert!(!store.probing.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn cached_client_reports_serving_backend_alongside_outcome() {
        // The X-Cache-Backend header must always name the backend that
        // actually served the request, even across a degradation transition.
        let (stub, port) = RespStub::spawn().await;
        let store = Arc::new(ValkeyStore::try_connect(&stub.url(port)).await.unwrap());
        let inner = Arc::new(CountingP4Client::new(Duration::ZERO));
        let client = CachedP4Client::new(inner.clone(), store.clone(), CacheTtls::default());

        let (_, outcome, backend) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(backend, "valkey");

        let (_, outcome, backend) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(backend, "valkey");

        // Outage: the request degrades mid-flight and reports moka.
        stub.down.store(true, Ordering::SeqCst);
        let (_, outcome, backend) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(backend, "moka");

        // `?refresh=true` while degraded reports the serving backend too.
        let (_, outcome, backend) = client.get_topology_cached(true).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Bypass);
        assert_eq!(backend, "moka");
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

        let (snapshot, outcome, _) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(snapshot.summary.total_servers, 0);

        let (_, outcome, _) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 1);

        // `refresh=true` bypasses the read but refreshes the entry.
        let (_, outcome, _) = client.get_topology_cached(true).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Bypass);
        assert_eq!(inner.calls(), 2);

        let (_, outcome, _) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 2);
    }

    /// `describe_change_cached` keys by changelist number and commit server
    /// filter, reports hit/miss/bypass outcomes, and `refresh=true` bypasses
    /// the read while keeping the entry fresh for the next regular request.
    #[tokio::test]
    async fn describe_change_cached_reports_hit_miss_bypass_and_keys() {
        let inner = Arc::new(CountingP4Client::new(Duration::ZERO));
        let client = CachedP4Client::new(
            inner.clone(),
            Arc::new(MokaStore::new()),
            CacheTtls::default(),
        );

        let (_, outcome, _) = client
            .describe_change_cached(48_231, None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 1);

        // Same changelist and filter: cache hit without touching the inner
        // client.
        let (_, outcome, _) = client
            .describe_change_cached(48_231, None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 1);

        // A different changelist number is a different cache key.
        let (_, outcome, _) = client
            .describe_change_cached(48_220, None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 2);

        // A different commit server filter is a different cache key too.
        let servers = vec!["commit-us-west".to_string()];
        let (_, outcome, _) = client
            .describe_change_cached(48_231, Some(&servers), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 3);

        // `refresh=true` bypasses the read but refreshes the entry.
        let (_, outcome, _) = client
            .describe_change_cached(48_231, None, true)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Bypass);
        assert_eq!(inner.calls(), 4);

        let (_, outcome, _) = client
            .describe_change_cached(48_231, None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 4);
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
        let (_, outcome, _) = client
            .list_depots_cached(Some(&servers), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);

        // Same filter set: cache hit.
        let (_, outcome, _) = client
            .list_depots_cached(Some(&servers), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);

        // A different commit server filter is a different cache key.
        let other = vec!["commit-b".to_string()];
        let (_, outcome, _) = client
            .list_depots_cached(Some(&other), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);

        // A different endpoint is a different cache key too.
        let (_, outcome, _) = client.list_streams_cached(None, None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        let (_, outcome, _) = client.list_users_cached(None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 4);

        // Users are keyed by their own endpoint name: repeating the same
        // filter set is a hit without touching the inner client.
        let (_, outcome, _) = client.list_users_cached(None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 4);

        // Clients are keyed by their own endpoint name too.
        let (_, outcome, _) = client.list_clients_cached(None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 5);
        let (_, outcome, _) = client.list_clients_cached(None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 5);

        // Upgrade steps are keyed by their own endpoint name as well: the
        // first load misses, an identical filter set hits, and a different
        // `commitServer` filter is a different cache key.
        let (_, outcome, _) = client.list_upgrades_cached(None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 6);
        let (_, outcome, _) = client.list_upgrades_cached(None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 6);
        let filtered = vec!["commit-a".to_string()];
        let (_, outcome, _) = client
            .list_upgrades_cached(Some(&filtered), false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 7);

        // `?refresh=true` bypasses the cached read (BYPASS) while still
        // refreshing the entry for subsequent normal loads.
        let (_, outcome, _) = client.list_upgrades_cached(None, true).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Bypass);
        assert_eq!(inner.calls(), 8);
        let (_, outcome, _) = client.list_upgrades_cached(None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 8);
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

        let (_, outcome, _) = client
            .list_streams_cached(Some(""), None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        let (_, outcome, _) = client.list_streams_cached(None, None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(inner.calls(), 2);

        // Each key is stable on repetition.
        let (_, outcome, _) = client
            .list_streams_cached(Some(""), None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        let (_, outcome, _) = client.list_streams_cached(None, None, false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Hit);
        assert_eq!(inner.calls(), 2);

        // A `|` inside a filter value cannot collide with another field.
        let (_, outcome, _) = client
            .list_changes_cached(1, Some("a|b"), None, false)
            .await
            .unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        let (_, outcome, _) = client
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
            let (_, outcome, _) = client.get_topology_cached(false).await.unwrap();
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

        let (_, outcome, _) = client.get_topology_cached(true).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Bypass);
        assert_eq!(inner.calls(), 1);

        // Nothing was stored: a regular request still recomputes.
        let (_, outcome, _) = client.get_topology_cached(false).await.unwrap();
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

        let (snapshot, outcome, _) = client.get_topology_cached(false).await.unwrap();
        assert_eq!(outcome, CacheOutcome::Miss);
        assert_eq!(snapshot.summary.total_servers, 0);
        assert_eq!(inner.calls(), 1);

        // The refreshed entry is now a valid hit.
        let (_, outcome, _) = client.get_topology_cached(false).await.unwrap();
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
        assert_eq!(ttls.change_detail, Duration::from_secs(30));
        assert_eq!(ttls.triggers, Duration::from_secs(30));
        assert_eq!(ttls.users, Duration::from_secs(300));
        assert_eq!(ttls.clients, Duration::from_secs(300));
        assert_eq!(ttls.groups, Duration::from_secs(300));
    }
}
