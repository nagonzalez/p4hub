import { GitPullRequestArrow, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import ChangeDetailPanel, { type ChangeDetailSelection } from './ChangeDetailPanel';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { Changelist, TopologySnapshot } from './types';
import {
  changeMatchesQuery,
  commitServerMatches,
  formatTimestamp,
  primaryCommitServerId,
  statusBadge,
  uniqueCommitServers,
} from './utils';

const LIMIT_OPTIONS = [10, 25, 50, 100, 200];

function ChangeRow({
  change,
  selected,
  onSelect,
}: {
  change: Changelist;
  /** Whether this row is the currently selected describe target. */
  selected: boolean;
  onSelect: (selection: ChangeDetailSelection) => void;
}) {
  return (
    <tr
      onClick={() => onSelect({ change: change.change, commitServer: change.commitServer })}
      title={`Describe changelist ${change.change} (p4 describe -s)`}
      className={`cursor-pointer border-b border-slate-200 last:border-b-0 dark:border-slate-800/80 ${
        selected
          ? 'bg-indigo-500/10 hover:bg-indigo-500/15 dark:bg-indigo-500/10'
          : 'hover:bg-slate-50 dark:hover:bg-slate-800/40'
      }`}
    >
      <td className="whitespace-nowrap px-4 py-3">
        <button
          type="button"
          onClick={(event) => {
            // The row already handles the click; stop the double toggle.
            event.stopPropagation();
            onSelect({ change: change.change, commitServer: change.commitServer });
          }}
          aria-pressed={selected}
          aria-label={`Describe changelist ${change.change} on ${change.commitServer}`}
          className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 hover:text-indigo-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500/50 dark:text-slate-100 dark:hover:text-indigo-400"
        >
          <GitPullRequestArrow className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          {change.change}
        </button>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={change.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${statusBadge(change.status)}`}
        >
          {change.status || 'unknown'}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        {change.user || <span className="text-slate-400 dark:text-slate-500">—</span>}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className="inline-block max-w-40 truncate rounded-md bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-300"
          title={change.client}
        >
          {change.client || '—'}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-xs text-slate-500 dark:text-slate-400">
        {change.time !== null ? (
          formatTimestamp(change.time)
        ) : (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        )}
      </td>
      <td className="w-full max-w-0 px-4 py-3">
        {change.path && (
          <p
            className="mb-0.5 truncate font-mono text-[11px] text-slate-400 dark:text-slate-500"
            title={change.path}
          >
            {change.path}
          </p>
        )}
        <p
          className="truncate text-sm text-slate-700 dark:text-slate-300"
          title={change.description}
        >
          {change.description || <span className="text-slate-400 dark:text-slate-500">No description</span>}
        </p>
      </td>
    </tr>
  );
}

export default function ChangesView() {
  const [changes, setChanges] = useState<Changelist[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  const [limit, setLimit] = useState(25);
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded changelists.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so quieter servers with no
  // entries in the latest `limit` changelists are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Selected changelist row for the read-only `p4 describe -s` panel
  // (composite `(commitServer, change)` identity); `null` closes the panel.
  const [selectedChange, setSelectedChange] = useState<ChangeDetailSelection | null>(null);
  // Commit server IDs discovered from unfiltered `/api/v1/changes` loads so
  // selecting a single pill never collapses the other options if `/api/v1/topology`
  // fails or resolves slowly.
  const [knownChangeServers, setKnownChangeServers] = useState<string[]>([]);
  // Guards against out-of-order responses when `limit` changes or Refresh is
  // clicked while a slower request is still in flight.
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);
  const topologyRequestIdRef = useRef(0);
  const topologyControllerRef = useRef<AbortController | null>(null);

  // Filter on the commit group before the `limit` is applied so each selected
  // commit server contributes up to `limit` rows, not a shared slice of All.
  // Pills are unified commit-group identifiers (the commit root `ServerID`);
  // the backend also accepts the same values via `commitServer`, which matches
  // `commitGroup`, `serverId`, or the commit server name.
  const isFiltered = selectedServers.length > 0;
  const serverParam = isFiltered
    ? `&commitGroup=${encodeURIComponent(selectedServers.join(','))}`
    : '';

  const load = useCallback(async () => {
    controllerRef.current?.abort();
    const controller = new AbortController();
    controllerRef.current = controller;
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await fetch(`/api/v1/changes?limit=${limit}${serverParam}`, {
        signal: controller.signal,
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = (await res.json()) as Changelist[];
      if (requestId !== requestIdRef.current) return;
      setChanges(data);
      if (!isFiltered) {
        setKnownChangeServers(uniqueCommitServers(data));
      }
    } catch (err) {
      if (requestId !== requestIdRef.current) return;
      setError(err instanceof Error ? err.message : 'Failed to load changelists');
    } finally {
      if (requestId === requestIdRef.current) setLoading(false);
    }
  }, [limit, serverParam, isFiltered]);

  // Topology is fetched independently of the changelist request: a network or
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
      // Abort in-flight requests and invalidate their results when `limit` or
      // the commit server selection changes or on unmount, so a stale
      // response can never overwrite state.
      controllerRef.current?.abort();
      requestIdRef.current += 1;
    };
  }, [load]);

  // Topology is loaded once on mount (and on explicit Refresh); changing the
  // `limit` or commit server selection never re-fetches it.
  useEffect(() => {
    void loadTopology();
    return () => {
      topologyControllerRef.current?.abort();
      topologyRequestIdRef.current += 1;
    };
  }, [loadTopology]);

  // Commit server pills discovered from topology, unfiltered changelist loads,
  // and currently loaded changelists.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...changes,
        ...knownChangeServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [changes, knownChangeServers, topologyServers],
  );
  // Prune stale selections (a server that dropped out after a refresh or
  // limit change) from state so a stale choice cannot silently reactivate
  // when it reappears.
  useEffect(() => {
    setSelectedServers((current) => {
      const pruned = current.filter((server) => commitServerOptions.includes(server));
      return pruned.length === current.length ? current : pruned;
    });
  }, [commitServerOptions]);

  const query = search.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      changes.filter(
        (change) =>
          commitServerMatches(change, selectedServers) && changeMatchesQuery(change, query),
      ),
    [changes, selectedServers, query],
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
            placeholder="Search CL, user, client, description…"
            aria-label="Search changelists"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <div className="flex items-center gap-3">
          <label className="flex items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
            Limit
            <select
              value={limit}
              onChange={(event) => setLimit(Number(event.target.value))}
              aria-label="Maximum changelists to load"
              className="rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-900 focus:border-indigo-500/50 focus:outline-none dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100"
            >
              {LIMIT_OPTIONS.map((option) => (
                <option key={option} value={option}>
                  {option}
                </option>
              ))}
            </select>
          </label>
          <button
            type="button"
            onClick={() => {
              void load();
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
          Unable to load recent changelists from <code className="font-mono">/api/v1/changes</code>:{' '}
          {error}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading changelists…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Recent Changelists
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {changes.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[56rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">CL</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Status</th>
                    <th scope="col" className="px-4 py-3 font-medium">User</th>
                    <th scope="col" className="px-4 py-3 font-medium">Client</th>
                    <th scope="col" className="px-4 py-3 font-medium">Timestamp</th>
                    <th scope="col" className="w-full px-4 py-3 font-medium">Description</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((change) => (
                    <ChangeRow
                      key={`${change.commitServer}:${change.change}`}
                      change={change}
                      selected={
                        selectedChange !== null &&
                        selectedChange.change === change.change &&
                        selectedChange.commitServer === change.commitServer
                      }
                      onSelect={(selection) => {
                        // Clicking the selected row again closes the panel.
                        setSelectedChange((current) =>
                          current !== null &&
                          current.change === selection.change &&
                          current.commitServer === selection.commitServer
                            ? null
                            : selection,
                        );
                      }}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {changes.length === 0
                ? 'No recent changelists found.'
                : 'No changelists match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}

      {selectedChange !== null && (
        <ChangeDetailPanel
          selection={selectedChange}
          selectedServers={selectedServers}
          onClose={() => setSelectedChange(null)}
        />
      )}
    </div>
  );
}