import { Lock, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { LockType, P4LockStat, TopologySnapshot } from './types';
import {
  commitServerMatches,
  lockStatMatchesQuery,
  primaryCommitServerId,
  uniqueCommitServers,
} from './utils';

/** Colored badge showing which lock operation currently holds a table. */
function LockTypeBadge({ lockType }: { lockType: LockType }) {
  const isWrite = lockType === 'write';
  return (
    <span
      className={`inline-flex items-center rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ${
        isWrite
          ? 'bg-rose-500/10 text-rose-700 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300 dark:ring-rose-500/40'
          : 'bg-sky-500/10 text-sky-700 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300 dark:ring-sky-500/40'
      }`}
      title={`Table locked for a ${lockType} operation`}
    >
      {lockType}
    </span>
  );
}

function LockStatRow({ stat }: { stat: P4LockStat }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <Lock className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          {stat.table}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={stat.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <LockTypeBadge lockType={stat.lockType} />
      </td>
    </tr>
  );
}

export default function LockStatView() {
  const [stats, setStats] = useState<P4LockStat[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Commit server IDs that denied read-only `p4 lockstat` on the latest load
  // (advertised by the `X-P4Hub-Skipped-Servers` response header), so
  // partial results are never mistaken for complete ones.
  const [skippedServers, setSkippedServers] = useState<string[]>([]);
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded locks.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so quieter servers with no
  // database locks are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/lockstat` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownStatServers, setKnownStatServers] = useState<string[]>([]);
  // Guards against out-of-order responses when Refresh is clicked while a
  // slower request is still in flight.
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);
  const topologyRequestIdRef = useRef(0);
  const topologyControllerRef = useRef<AbortController | null>(null);

  // Pills are unified commit-group identifiers (the commit root `ServerID`);
  // the backend also accepts the same values via `commitServer`, which
  // matches `commitGroup`, `serverId`, or the commit server name.
  const isFiltered = selectedServers.length > 0;

  // Builds the `/api/v1/lockstat` request URL with a proper `?`-delimited
  // query string (never a bare `&commitGroup=...` suffix) so filtered
  // requests are always valid paths. `refresh=true` bypasses the backend
  // cache on explicit user-triggered refreshes.
  const buildLockStatUrl = useCallback(
    (refresh: boolean) => {
      const params = new URLSearchParams();
      if (isFiltered) {
        params.set('commitGroup', selectedServers.join(','));
      }
      if (refresh) {
        params.set('refresh', 'true');
      }
      const query = params.toString();
      return `/api/v1/lockstat${query ? `?${query}` : ''}`;
    },
    [isFiltered, selectedServers],
  );

  const load = useCallback(
    async (refresh = false) => {
      controllerRef.current?.abort();
      const controller = new AbortController();
      controllerRef.current = controller;
      const requestId = ++requestIdRef.current;
      setLoading(true);
      setError(null);
      try {
        const res = await fetch(buildLockStatUrl(refresh), { signal: controller.signal });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as P4LockStat[];
        if (requestId !== requestIdRef.current) return;
        // Surface the commit servers that denied `p4 lockstat` (when the
        // backend advertises any) so a partial fan-out is never mistaken
        // for a complete answer.
        const skipped = res.headers.get('x-p4hub-skipped-servers');
        setSkippedServers(
          skipped
            ? skipped
                .split(',')
                .map((server) => server.trim())
                .filter(Boolean)
            : [],
        );
        setStats(data);
        if (!isFiltered) {
          setKnownStatServers(uniqueCommitServers(data));
        }
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        setError(err instanceof Error ? err.message : 'Failed to load database locks');
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [buildLockStatUrl, isFiltered],
  );

  // Topology is fetched independently of the lockstat request: a network or
  // JSON failure only shrinks the pill list, it can never replace the view
  // with an error banner. Previously discovered servers are kept on failure
  // so pills (and the current selection) survive a transient topology outage.
  const loadTopology = useCallback(async () => {
    topologyControllerRef.current?.abort();
    const controller = new AbortController();
    topologyControllerRef.current = controller;
    const requestId = ++topologyRequestIdRef.current;
    try {
      const res = await fetch('/api/v1/topology', { signal: controller.signal });
      if (!res.ok) return;
      const topology = (await res.json()) as TopologySnapshot;
      if (requestId !== topologyRequestIdRef.current) return;
      setTopologyServers(
        topology.groups.map((group) =>
          primaryCommitServerId({
            commitServer: group.commitServer.id,
            commitGroup: group.commitGroup,
            serverId: group.serverId,
          }),
        ),
      );
    } catch {
      // Keep any previously discovered commit servers.
    }
  }, []);

  useEffect(() => {
    void load();
    return () => {
      // Abort in-flight requests and invalidate their results when the commit
      // server selection changes or on unmount, so a stale response can never
      // overwrite state.
      controllerRef.current?.abort();
      requestIdRef.current += 1;
    };
  }, [load]);

  // Topology is loaded once on mount (and on explicit Refresh); changing the
  // commit server selection never re-fetches it.
  useEffect(() => {
    void loadTopology();
    return () => {
      topologyControllerRef.current?.abort();
      topologyRequestIdRef.current += 1;
    };
  }, [loadTopology]);

  // Commit server pills discovered from topology, unfiltered loads, and
  // currently loaded locks.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...stats,
        ...knownStatServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [stats, knownStatServers, topologyServers],
  );
  // Prune stale selections (a server that dropped out after a refresh) from
  // state so a stale choice cannot silently reactivate when it reappears.
  useEffect(() => {
    setSelectedServers((current) => {
      const pruned = current.filter((server) => commitServerOptions.includes(server));
      return pruned.length === current.length ? current : pruned;
    });
  }, [commitServerOptions]);

  const query = search.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      stats.filter(
        (stat) => commitServerMatches(stat, selectedServers) && lockStatMatchesQuery(stat, query),
      ),
    [stats, selectedServers, query],
  );

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="relative w-full sm:max-w-xs">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-slate-500" />
          <input
            type="search"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            placeholder="Search table, lock type…"
            aria-label="Search Perforce database locks"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <button
          type="button"
          onClick={() => {
            // Explicit user refresh must bypass the backend cache TTL.
            void load(true);
            void loadTopology();
          }}
          className="inline-flex items-center gap-1.5 self-start rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white transition hover:bg-indigo-500"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
          Refresh
        </button>
      </div>

      <CommitServerFilter
        servers={commitServerOptions}
        selected={selectedServers}
        onChange={setSelectedServers}
      />

      {error && (
        <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-700 dark:text-rose-200">
          Unable to load database locks from{' '}
          <code className="font-mono">/api/v1/lockstat</code>: {error}
        </div>
      )}

      {skippedServers.length > 0 && !loading && !error && (
        <div className="rounded-xl border border-amber-500/40 bg-amber-500/10 p-4 text-sm text-amber-700 dark:text-amber-200">
          Partial results: commit server(s){' '}
          <span className="font-mono">{skippedServers.join(', ')}</span> denied read-only{' '}
          <code className="font-mono">p4 lockstat</code> (super/admin rights required) and were
          skipped. The locks below are complete for the remaining commit servers only.
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading database locks…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Database Locks
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {stats.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[40rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Table</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Lock Type</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((stat, index) => (
                    // The index disambiguates legitimately identical rows:
                    // the same table can be reported more than once (e.g.
                    // read- and write-locked at the same time).
                    <LockStatRow
                      key={`${stat.commitServer}:${stat.lockType}:${stat.table}:${index}`}
                      stat={stat}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="space-y-1">
              <p className="text-sm text-slate-500 dark:text-slate-400">
                {stats.length === 0
                  ? 'No tables are currently locked on the selected commit servers.'
                  : 'No locks match the current search or commit server filter.'}
              </p>
              {stats.length === 0 && skippedServers.length === 0 && (
                <p className="text-xs text-slate-400 dark:text-slate-500">
                  Some commit servers may restrict the read-only{' '}
                  <code className="font-mono">p4 lockstat</code> command to super/admin users;
                  when the backend reports skipped servers they are listed above.
                </p>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
