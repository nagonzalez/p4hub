import { Gauge, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { Counter, TopologySnapshot } from './types';
import {
  commitServerMatches,
  counterMatchesQuery,
  primaryCommitServerId,
  uniqueCommitServers,
} from './utils';

/** Renders an optional counter description, falling back to an em-dash. */
function OptionalCell({ value }: { value: string | null }) {
  if (!value) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return <span>{value}</span>;
}

/** Renders the numeric counter value, falling back to an em-dash. */
function NumericCell({ value }: { value: number | null }) {
  if (value === null) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return <span>{value.toLocaleString()}</span>;
}

function CounterRow({ counter }: { counter: Counter }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <Gauge className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          {counter.name}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={counter.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-right font-mono text-xs text-slate-700 dark:text-slate-300">
        <NumericCell value={counter.value} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        <OptionalCell value={counter.description} />
      </td>
    </tr>
  );
}

export default function CountersView() {
  const [counters, setCounters] = useState<Counter[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded counters.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so quieter servers with no
  // counters are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/counters` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownCounterServers, setKnownCounterServers] = useState<string[]>([]);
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

  // Builds the `/api/v1/counters` request URL with a proper `?`-delimited query
  // string (never a bare `&commitGroup=...` suffix) so filtered requests are
  // always valid paths. `refresh=true` bypasses the backend cache on explicit
  // user-triggered refreshes.
  const buildCountersUrl = useCallback(
    (refresh: boolean) => {
      const params = new URLSearchParams();
      if (isFiltered) {
        params.set('commitGroup', selectedServers.join(','));
      }
      if (refresh) {
        params.set('refresh', 'true');
      }
      const query = params.toString();
      return `/api/v1/counters${query ? `?${query}` : ''}`;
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
        const res = await fetch(buildCountersUrl(refresh), { signal: controller.signal });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as Counter[];
        if (requestId !== requestIdRef.current) return;
        setCounters(data);
        if (!isFiltered) {
          setKnownCounterServers(uniqueCommitServers(data));
        }
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        setError(err instanceof Error ? err.message : 'Failed to load counters');
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [buildCountersUrl, isFiltered],
  );

  // Topology is fetched independently of the counters request: a network or JSON
  // failure only shrinks the pill list, it can never replace the view with an
  // error banner. Previously discovered servers are kept on failure so pills
  // (and the current selection) survive a transient topology outage.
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

  // Commit server pills discovered from topology, unfiltered counter loads, and
  // currently loaded counters.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...counters,
        ...knownCounterServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [counters, knownCounterServers, topologyServers],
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
      counters.filter(
        (counter) =>
          commitServerMatches(counter, selectedServers) && counterMatchesQuery(counter, query),
      ),
    [counters, selectedServers, query],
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
            placeholder="Search counter, description…"
            aria-label="Search Perforce counters"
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
          Unable to load Perforce counters from <code className="font-mono">/api/v1/counters</code>:{' '}
          {error}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading counters…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Server Counters
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {counters.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[36rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Counter</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 text-right font-medium">Value</th>
                    <th scope="col" className="px-4 py-3 font-medium">Description</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((counter) => (
                    <CounterRow key={`${counter.commitServer}:${counter.name}`} counter={counter} />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="space-y-1">
              <p className="text-sm text-slate-500 dark:text-slate-400">
                {counters.length === 0
                  ? 'No Perforce counters reported.'
                  : 'No counters match the current search or commit server filter.'}
              </p>
              {counters.length === 0 && (
                <p className="text-xs text-slate-400 dark:text-slate-500">
                  Some commit servers may restrict <code className="font-mono">p4 counters</code> to
                  super/admin users; those servers are skipped without affecting the others.
                </p>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}