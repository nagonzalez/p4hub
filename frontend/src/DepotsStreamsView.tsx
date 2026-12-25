import { Boxes, FolderGit2, Globe, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { Depot, Stream } from './types';
import {
  commitServerMatches,
  formatEpoch,
  streamKind,
  uniqueCommitServers,
  type StreamKind,
} from './utils';

const STREAM_KIND_BADGE: Record<StreamKind, string> = {
  mainline:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  development:
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  release:
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
  group: 'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300',
};

const DEPOT_TYPE_BADGE =
  'bg-indigo-500/10 text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/15 dark:text-indigo-300';

function EmptyCell() {
  return <span className="text-slate-400 dark:text-slate-500">—</span>;
}

function DepotRow({ depot }: { depot: Depot }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100"
          title={depot.name}
        >
          <Boxes className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          <span className="max-w-48 truncate">{depot.name}</span>
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${DEPOT_TYPE_BADGE}`}
        >
          {depot.depotType}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={depot.commitServer} />
      </td>
      <td className="w-full max-w-0 px-4 py-3">
        <p
          className="mb-0.5 truncate font-mono text-xs text-slate-500 dark:text-slate-400"
          title={depot.map}
        >
          {depot.map}
        </p>
        {depot.extra && (
          <p
            className="inline-flex max-w-full items-center gap-1 truncate text-[11px] text-slate-500 dark:text-slate-400"
            title={`Remote depot server: ${depot.extra}`}
          >
            <Globe className="h-3 w-3 shrink-0" aria-hidden="true" />
            <span className="truncate font-mono">{depot.extra}</span>
          </p>
        )}
        {depot.specMap && (
          <p
            className="mb-0.5 truncate font-mono text-[11px] text-slate-500 dark:text-slate-400"
            title={`Spec: ${depot.specMap}`}
          >
            spec: {depot.specMap}
          </p>
        )}
      </td>
      <td className="px-4 py-3">
        <p
          className="max-w-64 truncate text-sm text-slate-700 dark:text-slate-300"
          title={depot.description}
        >
          {depot.description || <EmptyCell />}
        </p>
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-xs text-slate-500 dark:text-slate-400">
        {depot.time !== null ? (
          formatEpoch(depot.time)
        ) : (
          <EmptyCell />
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-xs text-slate-500 dark:text-slate-400">
        {depot.streamDepth !== null ? (
          <span title="Stream depth">
            <span className="font-mono font-semibold text-slate-900 dark:text-slate-100">
              {depot.streamDepth}
            </span>{' '}
            depth
          </span>
        ) : (
          <EmptyCell />
        )}
      </td>
    </tr>
  );
}

function StreamRow({ stream }: { stream: Stream }) {
  const kind = streamKind(stream);
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="px-4 py-3">
        <span
          className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100"
          title={stream.stream}
        >
          <FolderGit2 className="h-3.5 w-3.5 shrink-0 text-violet-600 dark:text-violet-400" />
          <span className="max-w-56 truncate">{stream.stream}</span>
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${STREAM_KIND_BADGE[kind]}`}
        >
          {kind}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={stream.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {stream.parent ? (
          <span
            className="inline-block max-w-40 truncate rounded-md bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-300"
            title={`Parent: ${stream.parent}`}
          >
            {stream.parent}
          </span>
        ) : (
          <EmptyCell />
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        {stream.owner || <EmptyCell />}
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-xs text-slate-500 dark:text-slate-400">
        {stream.update !== null ? (
          formatEpoch(stream.update)
        ) : (
          <EmptyCell />
        )}
      </td>
      <td className="w-full max-w-0 px-4 py-3">
        <p
          className="truncate text-sm text-slate-700 dark:text-slate-300"
          title={stream.description}
        >
          {stream.description || (
            <span className="text-slate-400 dark:text-slate-500">No description</span>
          )}
        </p>
      </td>
    </tr>
  );
}

export default function DepotsStreamsView() {
  const [depots, setDepots] = useState<Depot[]>([]);
  const [streams, setStreams] = useState<Stream[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [depotFilter, setDepotFilter] = useState('all');
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from data.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [depotsRes, streamsRes] = await Promise.all([
        fetch('/api/v1/depots'),
        fetch('/api/v1/streams'),
      ]);
      if (!depotsRes.ok) throw new Error(`HTTP ${depotsRes.status}`);
      if (!streamsRes.ok) throw new Error(`HTTP ${streamsRes.status}`);
      setDepots((await depotsRes.json()) as Depot[]);
      setStreams((await streamsRes.json()) as Stream[]);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load depots and streams');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // Commit server pills discovered across both depots and streams. Pills use
  // the unified primary identifier (commit group = commit root `ServerID`),
  // falling back to the server ID / commit server when no group is reported.
  const commitServerOptions = useMemo(
    () => uniqueCommitServers([...depots, ...streams]),
    [depots, streams],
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

  const filteredDepots = useMemo(
    () =>
      depots.filter(
        (depot) =>
          commitServerMatches(depot, selectedServers) &&
          (!query ||
            depot.name.toLowerCase().includes(query) ||
            depot.map.toLowerCase().includes(query) ||
            depot.description.toLowerCase().includes(query)),
      ),
    [depots, selectedServers, query],
  );

  const filteredStreams = useMemo(() => {
    const filterDepot = depotFilter === 'all' ? null : depotFilter.replace(/^\/\//, '');
    return streams.filter((stream) => {
      if (!commitServerMatches(stream, selectedServers)) return false;
      if (filterDepot !== null && stream.depot !== filterDepot) return false;
      if (!query) return true;
      return (
        stream.stream.toLowerCase().includes(query) ||
        stream.name.toLowerCase().includes(query) ||
        stream.owner.toLowerCase().includes(query) ||
        stream.description.toLowerCase().includes(query)
      );
    });
  }, [streams, selectedServers, depotFilter, query]);

  // Distinct depot names across commit servers for the depot filter dropdown.
  const depotOptions = useMemo(
    () => [...new Set(depots.map((depot) => depot.name))].sort((a, b) => a.localeCompare(b)),
    [depots],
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
            placeholder="Search depots, streams, owners…"
            aria-label="Search depots and streams"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <div className="flex items-center gap-3">
          <label className="flex items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
            Depot
            <select
              value={depotFilter}
              onChange={(event) => setDepotFilter(event.target.value)}
              aria-label="Filter streams by depot"
              className="rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-900 focus:border-indigo-500/50 focus:outline-none dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100"
            >
              <option value="all">All depots</option>
              {depotOptions.map((depot) => (
                <option key={depot} value={depot}>
                  {depot}
                </option>
              ))}
            </select>
          </label>
          <button
            type="button"
            onClick={() => void load()}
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
          Unable to load Perforce depots & streams:{' '}
          <code className="font-mono">/api/v1/depots</code>,{' '}
          <code className="font-mono">/api/v1/streams</code>: {error}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading depots and streams…</p>
      )}

      {!loading && !error && (
        <>
          <section className="space-y-3">
            <div className="flex items-center gap-3">
              <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
                Depots
              </h2>
              <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
                {filteredDepots.length} of {depots.length}
              </span>
            </div>
            {filteredDepots.length > 0 ? (
              <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
                <table className="w-full min-w-[64rem] border-collapse text-left">
                  <thead>
                    <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                      <th scope="col" className="px-4 py-3 font-medium">Depot</th>
                      <th scope="col" className="px-4 py-3 font-medium">Type</th>
                      <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                      <th scope="col" className="w-full min-w-48 px-4 py-3 font-medium">Map</th>
                      <th scope="col" className="px-4 py-3 font-medium">Description</th>
                      <th scope="col" className="px-4 py-3 font-medium">Updated</th>
                      <th scope="col" className="px-4 py-3 font-medium">Depth</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredDepots.map((depot) => (
                      <DepotRow key={`${depot.commitServer}:${depot.name}`} depot={depot} />
                    ))}
                  </tbody>
                </table>
              </div>
            ) : (
              <p className="text-sm text-slate-500 dark:text-slate-400">
                {depots.length === 0
                  ? 'No depots found.'
                  : 'No depots match the current search or commit server filter.'}
              </p>
            )}
          </section>

          <section className="space-y-3">
            <div className="flex items-center gap-3">
              <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
                Streams
              </h2>
              <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
                {filteredStreams.length} of {streams.length}
              </span>
            </div>
            {filteredStreams.length > 0 ? (
              <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
                <table className="w-full min-w-[60rem] border-collapse text-left">
                  <thead>
                    <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                      <th scope="col" className="px-4 py-3 font-medium">Stream</th>
                      <th scope="col" className="px-4 py-3 font-medium">Kind</th>
                      <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                      <th scope="col" className="px-4 py-3 font-medium">Parent</th>
                      <th scope="col" className="px-4 py-3 font-medium">Owner</th>
                      <th scope="col" className="px-4 py-3 font-medium">Updated</th>
                      <th scope="col" className="w-full px-4 py-3 font-medium">Description</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredStreams.map((stream) => (
                      <StreamRow
                        key={`${stream.commitServer}:${stream.stream}`}
                        stream={stream}
                      />
                    ))}
                  </tbody>
                </table>
              </div>
            ) : (
              <p className="text-sm text-slate-500 dark:text-slate-400">
                {streams.length === 0
                  ? 'No streams found.'
                  : 'No streams match the current filters.'}
              </p>
            )}
          </section>
        </>
      )}
    </div>
  );
}