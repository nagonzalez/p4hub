import { RefreshCw, Search, Wrench } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { Fix, TopologySnapshot } from './types';
import {
  commitServerMatches,
  fixMatchesQuery,
  formatTimestamp,
  primaryCommitServerId,
  uniqueCommitServers,
} from './utils';

/**
 * Badge tone for a fixing changelist status (`submitted`, `pending`, ...),
 * shared with the changelists view so fix rows read the same way.
 */
const STATUS_BADGE: Record<string, string> = {
  submitted:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  new: 'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  pending:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  suspended:
    'bg-rose-500/10 text-rose-700 ring-1 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300',
  deleted:
    'bg-rose-500/10 text-rose-700 ring-1 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300',
};

const STATUS_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

function statusBadge(status: string): string {
  return STATUS_BADGE[status.trim().toLowerCase()] ?? STATUS_BADGE_FALLBACK;
}

function FixRow({ fix }: { fix: Fix }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <Wrench className="h-3.5 w-3.5 shrink-0 text-teal-600 dark:text-teal-400" />
          {fix.fix}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span className="font-mono text-sm text-slate-700 dark:text-slate-300">
          {fix.change}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={fix.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {fix.status ? (
          <span
            className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${statusBadge(fix.status)}`}
          >
            {fix.status}
          </span>
        ) : (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        {fix.user || <span className="text-slate-400 dark:text-slate-500">—</span>}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className="inline-block max-w-40 truncate rounded-md bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-300"
          title={fix.client}
        >
          {fix.client || '—'}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-xs text-slate-500 dark:text-slate-400">
        {fix.time !== null ? (
          formatTimestamp(fix.time)
        ) : (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        )}
      </td>
      <td className="w-full max-w-0 px-4 py-3">
        <p
          className="truncate text-sm text-slate-700 dark:text-slate-300"
          title={fix.description}
        >
          {fix.description || (
            <span className="text-slate-400 dark:text-slate-500">No description</span>
          )}
        </p>
      </td>
    </tr>
  );
}

export default function FixesView() {
  const [fixes, setFixes] = useState<Fix[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded fixes.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so servers with no reported
  // fixes are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/fixes` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownFixServers, setKnownFixServers] = useState<string[]>([]);
  // Guards against out-of-order responses when the commit server selection
  // changes or Refresh is clicked while a slower request is still in flight.
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);
  const topologyRequestIdRef = useRef(0);
  const topologyControllerRef = useRef<AbortController | null>(null);

  // Filter on the commit group before rendering so each selected commit
  // server contributes its own fixes. Pills are unified commit-group
  // identifiers (the commit root `ServerID`); the backend also accepts the
  // same values via `commitServer`, which matches `commitGroup`, `serverId`,
  // or the commit server name.
  const isFiltered = selectedServers.length > 0;

  // `refresh=true` bypasses the server-side cache read (fixes are cached like
  // every other view), so the Refresh button forces a fresh `p4 -ztag fixes`
  // fan-out instead of replaying the cache.
  const load = useCallback(
    async (refresh = false) => {
      controllerRef.current?.abort();
      const controller = new AbortController();
      controllerRef.current = controller;
      const requestId = ++requestIdRef.current;
      setLoading(true);
      setError(null);
      try {
        const params = new URLSearchParams();
        if (isFiltered) {
          params.set('commitGroup', selectedServers.join(','));
        }
        if (refresh) {
          params.set('refresh', 'true');
        }
        const query = params.toString();
        const res = await fetch(`/api/v1/fixes${query ? `?${query}` : ''}`, {
          signal: controller.signal,
        });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as Fix[];
        if (requestId !== requestIdRef.current) return;
        setFixes(data);
        if (!isFiltered) {
          setKnownFixServers(uniqueCommitServers(data));
        }
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        setError(err instanceof Error ? err.message : 'Failed to load job fixes');
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [isFiltered, selectedServers],
  );

  // Topology is fetched independently of the fixes request: a network or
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

  // Commit server pills discovered from topology, unfiltered fix loads, and
  // currently loaded fixes.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...fixes,
        ...knownFixServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [fixes, knownFixServers, topologyServers],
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
      fixes.filter(
        (fix) =>
          commitServerMatches(fix, selectedServers) && fixMatchesQuery(fix, query),
      ),
    [fixes, selectedServers, query],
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
            placeholder="Search job, CL, user, description…"
            aria-label="Search job fixes"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <div className="flex items-center gap-3">
          <button
            type="button"
            onClick={() => {
              void load(true);
              void loadTopology();
            }}
            className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white transition hover:bg-indigo-500"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
            Refresh
          </button>
        </div>
      </div>

      <CommitServerFilter
        servers={commitServerOptions}
        selected={selectedServers}
        onChange={setSelectedServers}
      />

      {error && (
        <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-700 dark:text-rose-200">
          Unable to load job fixes from <code className="font-mono">/api/v1/fixes</code>:{' '}
          {error}. Servers that refuse <code className="font-mono">p4 fixes</code> are
          reported individually; a refusing server never hides the results of the
          others.
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading job fixes…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Job Fixes
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {fixes.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[56rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Job</th>
                    <th scope="col" className="px-4 py-3 font-medium">Fixing CL</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Status</th>
                    <th scope="col" className="px-4 py-3 font-medium">User</th>
                    <th scope="col" className="px-4 py-3 font-medium">Client</th>
                    <th scope="col" className="px-4 py-3 font-medium">Timestamp</th>
                    <th scope="col" className="w-full px-4 py-3 font-medium">Description</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((fix, index) => (
                    // Job IDs are not unique (the same job can be fixed on
                    // more than one commit server), so the row key includes
                    // the changelist number and the row index.
                    <FixRow
                      key={`${fix.commitServer}:${fix.fix}:${fix.change}:${index}`}
                      fix={fix}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {fixes.length === 0
                ? 'No job fixes reported. Servers with no tracked job fixes — or that refuse p4 fixes — contribute nothing here.'
                : 'No job fixes match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}