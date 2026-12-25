import { Boxes, FolderGit2, Globe, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { Depot, Stream } from './types';
import { formatEpoch, streamKind, type StreamKind } from './utils';

const STREAM_KIND_BADGE: Record<StreamKind, string> = {
  mainline:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  development:
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  release:
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
  group: 'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300',
};

function DepotCard({ depot }: { depot: Depot }) {
  return (
    <div className="rounded-xl border border-slate-200 bg-white p-5 shadow-sm transition hover:border-slate-300 dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-lg dark:hover:border-slate-700">
      <div className="flex items-start justify-between gap-3">
        <div className="flex items-center gap-2">
          <Boxes className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
          <h3 className="font-mono font-semibold text-slate-900 dark:text-slate-100">{depot.name}</h3>
        </div>
        <span className="rounded-full bg-indigo-500/10 px-2.5 py-0.5 text-xs font-medium capitalize text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/15 dark:text-indigo-300">
          {depot.depotType}
        </span>
      </div>

      <p className="mt-2 truncate font-mono text-xs text-slate-500" title={depot.map}>
        {depot.map}
      </p>

      {depot.specMap && (
        <p className="mt-1 truncate font-mono text-xs text-slate-500" title={depot.specMap}>
          spec: {depot.specMap}
        </p>
      )}

      {depot.extra && (
        <p
          className="mt-2 inline-flex items-center gap-1.5 rounded-lg bg-slate-100 px-2.5 py-1 text-xs text-slate-500 dark:bg-slate-950/60 dark:text-slate-400"
          title="Remote depot server"
        >
          <Globe className="h-3 w-3" />
          <span className="font-mono">{depot.extra}</span>
        </p>
      )}

      {depot.description && (
        <p className="mt-3 text-sm text-slate-600 dark:text-slate-400">{depot.description}</p>
      )}

      {(depot.streamDepth !== null || depot.time !== null) && (
        <div className="mt-4 flex flex-wrap items-center gap-2">
          {depot.streamDepth !== null && (
            <div className="inline-flex items-center gap-1.5 rounded-lg bg-slate-100 px-3 py-1.5 text-xs text-slate-500 dark:bg-slate-950/60 dark:text-slate-400">
              Stream depth
              <span className="font-mono font-semibold text-slate-900 dark:text-slate-100">{depot.streamDepth}</span>
            </div>
          )}
          {depot.time !== null && (
            <span className="text-xs text-slate-400 dark:text-slate-500" title="Last modification time">
              Updated {formatEpoch(depot.time)}
            </span>
          )}
        </div>
      )}
    </div>
  );
}

function StreamRow({ stream }: { stream: Stream }) {
  const kind = streamKind(stream);
  return (
    <div className="flex flex-col gap-2 rounded-xl border border-slate-200 bg-white p-4 shadow-sm transition hover:border-slate-300 dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none dark:hover:border-slate-700 sm:flex-row sm:items-center sm:justify-between">
      <div className="min-w-0">
        <div className="flex items-center gap-2">
          <FolderGit2 className="h-4 w-4 shrink-0 text-violet-600 dark:text-violet-400" />
          <span className="truncate font-mono text-sm font-semibold text-slate-900 dark:text-slate-100" title={stream.stream}>
            {stream.stream}
          </span>
        </div>
        <p className="mt-1 truncate text-xs text-slate-500 dark:text-slate-400" title={stream.description}>
          {stream.description || 'No description'}
        </p>
      </div>
      <div className="flex shrink-0 items-center gap-2 text-xs">
        {stream.update !== null && (
          <span
            className="hidden text-slate-400 dark:text-slate-500 md:inline"
            title={`Updated ${formatEpoch(stream.update)}`}
          >
            updated {formatEpoch(stream.update)}
          </span>
        )}
        {stream.parent && (
          <span className="rounded-md bg-slate-100 px-2 py-0.5 font-mono text-slate-500 dark:bg-slate-800 dark:text-slate-400" title={`Parent: ${stream.parent}`}>
            parent: {stream.parent}
          </span>
        )}
        <span className="rounded-md bg-slate-100 px-2 py-0.5 text-slate-600 dark:bg-slate-800 dark:text-slate-300" title="Owner">
          {stream.owner || 'unowned'}
        </span>
        <span className={`rounded-full px-2.5 py-0.5 font-medium capitalize ${STREAM_KIND_BADGE[kind]}`}>
          {kind}
        </span>
      </div>
    </div>
  );
}

export default function DepotsStreamsView() {
  const [depots, setDepots] = useState<Depot[]>([]);
  const [streams, setStreams] = useState<Stream[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [depotFilter, setDepotFilter] = useState('all');
  const [search, setSearch] = useState('');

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

  const query = search.trim().toLowerCase();

  const filteredDepots = useMemo(
    () =>
      depots.filter(
        (depot) =>
          !query ||
          depot.name.toLowerCase().includes(query) ||
          depot.map.toLowerCase().includes(query) ||
          depot.description.toLowerCase().includes(query),
      ),
    [depots, query],
  );

  const filteredStreams = useMemo(() => {
    const filterDepot = depotFilter === 'all' ? null : depotFilter.replace(/^\/\//, '');
    return streams.filter((stream) => {
      if (filterDepot !== null && stream.depot !== filterDepot) return false;
      if (!query) return true;
      return (
        stream.stream.toLowerCase().includes(query) ||
        stream.name.toLowerCase().includes(query) ||
        stream.owner.toLowerCase().includes(query) ||
        stream.description.toLowerCase().includes(query)
      );
    });
  }, [streams, depotFilter, query]);

  return (
    <div className="space-y-8">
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
              {depots.map((depot) => (
                <option key={depot.name} value={depot.name}>
                  {depot.name}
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
          <section className="space-y-4">
            <div className="flex items-center gap-3">
              <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
                Depots
              </h2>
              <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
                {filteredDepots.length} of {depots.length}
              </span>
            </div>
            {filteredDepots.length > 0 ? (
              <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
                {filteredDepots.map((depot) => (
                  <DepotCard key={depot.name} depot={depot} />
                ))}
              </div>
            ) : (
              <p className="text-sm text-slate-500">No depots match the current filters.</p>
            )}
          </section>

          <section className="space-y-4">
            <div className="flex items-center gap-3">
              <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
                Streams
              </h2>
              <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
                {filteredStreams.length} of {streams.length}
              </span>
            </div>
            {filteredStreams.length > 0 ? (
              <div className="space-y-2.5">
                {filteredStreams.map((stream) => (
                  <StreamRow key={stream.stream} stream={stream} />
                ))}
              </div>
            ) : (
              <p className="text-sm text-slate-500">No streams match the current filters.</p>
            )}
          </section>
        </>
      )}
    </div>
  );
}