import { GitBranch, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { StreamLogEntry, StreamLogRow, TopologySnapshot } from './types';
import {
  commitServerMatches,
  formatTimestamp,
  primaryCommitServerId,
  streamLogMatchesQuery,
  uniqueCommitServers,
} from './utils';

/** Badge tone for a stream spec revision action (`add`, `edit`, `branch`, ...). */
const ACTION_BADGE: Record<string, string> = {
  add: 'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  edit: 'bg-indigo-500/10 text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/15 dark:text-indigo-300',
  branch:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  integrate:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  delete:
    'bg-rose-500/10 text-rose-700 ring-1 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300',
};

const ACTION_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

function actionBadge(action: string): string {
  return ACTION_BADGE[action.trim().toLowerCase()] ?? ACTION_BADGE_FALLBACK;
}

/** Renders an optional field, falling back to an em-dash like the other views. */
function OptionalCell({ value, mono = true }: { value: string | null; mono?: boolean }) {
  if (!value) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return (
    <span className={mono ? 'font-mono text-xs text-slate-600 dark:text-slate-300' : undefined}>
      {value}
    </span>
  );
}

/** One-line provenance summary for a revision's branch/merge entries. */
function branchSummary(branch: StreamLogRow['revision']['branches'][number]): string {
  const parts: string[] = [];
  if (branch.how) parts.push(branch.how);
  if (branch.stream) parts.push(branch.stream);
  if (branch.field) parts.push(branch.field);
  if (branch.startFromChange !== null) {
    parts.push(
      branch.endFromChange !== null
        ? `changes ${branch.startFromChange}-${branch.endFromChange}`
        : `from ${branch.startFromChange}`,
    );
  }
  return parts.join(' · ');
}

function StreamLogRowView({ row }: { row: StreamLogRow }) {
  const { entry, revision } = row;
  const changeLabel =
    revision.change !== null
      ? String(revision.change)
      : revision.associatedChange !== null
        ? `CL ${revision.associatedChange}`
        : null;
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <GitBranch className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          {entry.stream}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={entry.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${actionBadge(revision.action)}`}
        >
          {revision.action || 'unknown'}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span className="font-mono text-sm text-slate-700 dark:text-slate-300">
          {changeLabel ?? <span className="text-slate-400 dark:text-slate-500">—</span>}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        <OptionalCell value={revision.user} mono={false} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <OptionalCell value={revision.client} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-xs text-slate-500 dark:text-slate-400">
        {revision.time !== null ? (
          formatTimestamp(revision.time)
        ) : (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        )}
      </td>
      <td className="w-full max-w-0 px-4 py-3">
        {revision.branches.map((branch, index) => {
          const summary = branchSummary(branch);
          return summary ? (
            <p
              key={index}
              className="mb-0.5 truncate font-mono text-[11px] text-slate-400 dark:text-slate-500"
              title={summary}
            >
              {summary}
            </p>
          ) : null;
        })}
        <p
          className="truncate text-sm text-slate-700 dark:text-slate-300"
          title={revision.description}
        >
          {revision.description || (
            <span className="text-slate-400 dark:text-slate-500">No description</span>
          )}
        </p>
      </td>
    </tr>
  );
}

/**
 * Read-only view of Perforce stream spec histories (`p4 streamlog`).
 *
 * One compact row per stream spec revision, matching the Changelists/Clients
 * styling: dynamic commit-server filter pills, case-insensitive search, and
 * explicit Refresh that bypasses the backend cache. Streams a commit server
 * does not host, and servers that deny `p4 streamlog` with insufficient
 * permissions, are skipped by the backend without affecting the others.
 */
export default function StreamLogView() {
  const [entries, setEntries] = useState<StreamLogEntry[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded stream spec histories.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so quieter servers with no
  // stream spec histories are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/streamlog` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownStreamLogServers, setKnownStreamLogServers] = useState<string[]>([]);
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

  // Builds the `/api/v1/streamlog` request URL with a proper `?`-delimited
  // query string (never a bare `&commitGroup=...` suffix) so filtered requests
  // are always valid paths. `refresh=true` bypasses the backend cache on
  // explicit user-triggered refreshes.
  const buildStreamLogUrl = useCallback(
    (refresh: boolean) => {
      const params = new URLSearchParams();
      if (isFiltered) {
        params.set('commitGroup', selectedServers.join(','));
      }
      if (refresh) {
        params.set('refresh', 'true');
      }
      const query = params.toString();
      return `/api/v1/streamlog${query ? `?${query}` : ''}`;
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
        const res = await fetch(buildStreamLogUrl(refresh), { signal: controller.signal });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as StreamLogEntry[];
        if (requestId !== requestIdRef.current) return;
        setEntries(data);
        if (!isFiltered) {
          setKnownStreamLogServers(uniqueCommitServers(data));
        }
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        // AbortErrors are expected when the selection changes or the view
        // unmounts mid-flight; they are never user-facing errors.
        if (err instanceof DOMException && err.name === 'AbortError') return;
        setError(
          err instanceof Error ? err.message : 'Failed to load stream spec histories',
        );
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [buildStreamLogUrl, isFiltered],
  );

  // Topology is fetched independently of the streamlog request: a network or
  // JSON failure only shrinks the pill list, it can never replace the view
  // with an error banner. Previously discovered servers are kept on failure so
  // pills (and the current selection) survive a transient topology outage.
  const loadTopology = useCallback(async () => {
    topologyControllerRef.current?.abort();
    const controller = new AbortController();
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

  // Commit server pills discovered from topology, unfiltered streamlog loads,
  // and currently loaded stream spec histories.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...entries,
        ...knownStreamLogServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [entries, knownStreamLogServers, topologyServers],
  );
  // Prune stale selections (a server that dropped out after a refresh) from
  // state so a stale choice cannot silently reactivate when it reappears.
  useEffect(() => {
    setSelectedServers((current) => {
      const pruned = current.filter((server) => commitServerOptions.includes(server));
      return pruned.length === current.length ? current : pruned;
    });
  }, [commitServerOptions]);

  // Flatten entries into one compact row per stream spec revision, sorted by
  // stream, commit server, then revision index (newest-first, the p4 order).
  const rows = useMemo<StreamLogRow[]>(
    () =>
      entries
        .flatMap((entry) => entry.revisions.map((revision) => ({ entry, revision })))
        .sort(
          (a, b) =>
            a.entry.stream.localeCompare(b.entry.stream) ||
            a.entry.commitServer.localeCompare(b.entry.commitServer) ||
            a.revision.revision - b.revision.revision,
        ),
    [entries],
  );

  const query = search.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      rows.filter(
        (row) =>
          commitServerMatches(row.entry, selectedServers) && streamLogMatchesQuery(row, query),
      ),
    [rows, selectedServers, query],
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
            placeholder="Search stream, action, user, client, description…"
            aria-label="Search stream spec histories"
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
          Unable to load stream spec histories from{' '}
          <code className="font-mono">/api/v1/streamlog</code>: {error}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">
          Loading stream spec histories…
        </p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Stream Spec History
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {rows.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[64rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Stream</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Action</th>
                    <th scope="col" className="px-4 py-3 font-medium">Change</th>
                    <th scope="col" className="px-4 py-3 font-medium">User</th>
                    <th scope="col" className="px-4 py-3 font-medium">Client</th>
                    <th scope="col" className="px-4 py-3 font-medium">Timestamp</th>
                    <th scope="col" className="w-full px-4 py-3 font-medium">Description</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((row) => (
                    <StreamLogRowView
                      key={`${row.entry.commitServer}:${row.entry.stream}:${row.revision.revision}`}
                      row={row}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="space-y-1">
              <p className="text-sm text-slate-500 dark:text-slate-400">
                {rows.length === 0
                  ? 'No stream spec histories found.'
                  : 'No stream spec history rows match the current search or commit server filter.'}
              </p>
              {rows.length === 0 && (
                <p className="text-xs text-slate-400 dark:text-slate-500">
                  Some commit servers may restrict <code className="font-mono">p4 streamlog</code>{' '}
                  to super/admin users; those servers are skipped without affecting the others.
                </p>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}