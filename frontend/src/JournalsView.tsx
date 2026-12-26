import { BookOpen, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { JournalEntry, TopologySnapshot } from './types';
import {
  commitServerMatches,
  formatTimestamp,
  journalMatchesQuery,
  primaryCommitServerId,
  uniqueCommitServers,
} from './utils';

/** Badge tone for a raw journal state tag reported by `p4 journals`. */
const STATE_BADGE: Record<string, string> = {
  current:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  pending: 'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  partial:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  deleted: 'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300',
};

/** Renders an optional string field, falling back to an em-dash like the other views. */
function OptionalCell({ value }: { value: string | null }) {
  if (!value) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return <span>{value}</span>;
}

/** Renders an optional numeric field, falling back to an em-dash. */
function NumericCell({ value }: { value: number | null }) {
  if (value === null) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return <span>{value.toLocaleString()}</span>;
}

/** Renders the optional `firstChange`-`lastChange` range, em-dash when absent. */
function ChangeRangeCell({ entry }: { entry: JournalEntry }) {
  if (entry.firstChange === null || entry.lastChange === null) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return (
    <span>
      {entry.firstChange.toLocaleString()} – {entry.lastChange.toLocaleString()}
    </span>
  );
}

function JournalRow({ entry }: { entry: JournalEntry }) {
  const state = entry.state?.toLowerCase() ?? '';
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="max-w-96 whitespace-nowrap px-4 py-3">
        <span className="inline-flex max-w-full items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <BookOpen className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          <span className="truncate" title={entry.journal}>
            {entry.journal}
          </span>
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={entry.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-700 dark:text-slate-300">
        <NumericCell value={entry.checkpoint} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {entry.state ? (
          <span
            className={`inline-flex rounded-full px-2 py-0.5 text-[11px] font-medium ${
              STATE_BADGE[state] ??
              'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300'
            }`}
          >
            {entry.state}
          </span>
        ) : (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-700 dark:text-slate-300">
        <OptionalCell value={entry.time !== null ? formatTimestamp(entry.time) : null} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-700 dark:text-slate-300">
        <ChangeRangeCell entry={entry} />
      </td>
    </tr>
  );
}

export default function JournalsView() {
  const [journals, setJournals] = useState<JournalEntry[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded journals.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so quieter servers with no
  // journals are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/journals` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownJournalServers, setKnownJournalServers] = useState<string[]>([]);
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

  // Builds the `/api/v1/journals` request URL with a proper `?`-delimited
  // query string (never a bare `&commitGroup=...` suffix) so filtered
  // requests are always valid paths. `refresh=true` bypasses the backend
  // cache on explicit user-triggered refreshes.
  const buildJournalsUrl = useCallback(
    (refresh: boolean) => {
      const params = new URLSearchParams();
      if (isFiltered) {
        params.set('commitGroup', selectedServers.join(','));
      }
      if (refresh) {
        params.set('refresh', 'true');
      }
      const query = params.toString();
      return `/api/v1/journals${query ? `?${query}` : ''}`;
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
        const res = await fetch(buildJournalsUrl(refresh), { signal: controller.signal });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as JournalEntry[];
        if (requestId !== requestIdRef.current) return;
        setJournals(data);
        if (!isFiltered) {
          setKnownJournalServers(uniqueCommitServers(data));
        }
      } catch (err) {
        // Aborted requests are superseded by a newer one; not an error.
        if (requestId !== requestIdRef.current) return;
        setError(err instanceof Error ? err.message : 'Failed to load journals');
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [buildJournalsUrl, isFiltered],
  );

  // Topology is fetched independently of the journals request: a network or
  // JSON failure only shrinks the pill list, it can never replace the view
  // with an error banner. Previously discovered servers are kept on failure
  // so pills (and the current selection) survive a transient topology outage.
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

  // Commit server pills discovered from topology, unfiltered journal loads,
  // and currently loaded journals.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...journals,
        ...knownJournalServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [journals, knownJournalServers, topologyServers],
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
      journals.filter(
        (entry) =>
          commitServerMatches(entry, selectedServers) && journalMatchesQuery(entry, query),
      ),
    [journals, selectedServers, query],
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
            placeholder="Search journal, state…"
            aria-label="Search Perforce journals"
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
          Unable to load Perforce journals from <code className="font-mono">/api/v1/journals</code>:{' '}
          {error}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading journals…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Perforce Journals
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {journals.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[48rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Journal</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Checkpoint</th>
                    <th scope="col" className="px-4 py-3 font-medium">State</th>
                    <th scope="col" className="px-4 py-3 font-medium">Time</th>
                    <th scope="col" className="px-4 py-3 font-medium">Change Range</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((entry) => (
                    <JournalRow
                      key={`${entry.commitServer}:${entry.journal}`}
                      entry={entry}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="space-y-1">
              <p className="text-sm text-slate-500 dark:text-slate-400">
                {journals.length === 0
                  ? 'No Perforce journals found.'
                  : 'No journals match the current search or commit server filter.'}
              </p>
              {journals.length === 0 && (
                <p className="text-xs text-slate-400 dark:text-slate-500">
                  Some commit servers may restrict <code className="font-mono">p4 journals</code> to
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