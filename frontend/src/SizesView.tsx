import { AlertTriangle, HardDrive, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { PathSize, TopologySnapshot } from './types';
import {
  commitServerMatches,
  formatBytes,
  primaryCommitServerId,
  sizeMatchesQuery,
  uniqueCommitServers,
} from './utils';

function SizeRow({ entry }: { entry: PathSize }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="px-4 py-2.5">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <HardDrive className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          <span className="truncate" title={entry.path}>
            {entry.path}
          </span>
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-2.5">
        <CommitServerBadge commitServer={entry.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm text-slate-700 dark:text-slate-300">
        {entry.error ? '—' : entry.fileCount.toLocaleString()}
      </td>
      <td
        className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm font-medium text-slate-900 dark:text-slate-100"
        title={entry.error ? undefined : `${entry.fileSize.toLocaleString()} bytes`}
      >
        {entry.error ? '—' : formatBytes(entry.fileSize)}
      </td>
      <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-xs text-slate-500 dark:text-slate-400">
        {entry.error || entry.blockCount === null ? '—' : entry.blockCount.toLocaleString()}
      </td>
      <td className="px-4 py-2.5">
        {entry.error ? (
          <span
            className="inline-flex max-w-sm items-center gap-1.5 rounded-md bg-amber-500/10 px-2 py-0.5 text-xs text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300"
            title={entry.error}
          >
            <AlertTriangle className="h-3 w-3 shrink-0" aria-hidden="true" />
            <span className="truncate">{entry.error}</span>
          </span>
        ) : (
          <span className="inline-flex rounded-full bg-emerald-500/10 px-2.5 py-0.5 text-xs font-medium text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300">
            ok
          </span>
        )}
      </td>
    </tr>
  );
}

export default function SizesView() {
  const [rows, setRows] = useState<PathSize[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [pathInput, setPathInput] = useState('//...');
  const [activePath, setActivePath] = useState('//...');
  const [search, setSearch] = useState('');
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  const [knownServers, setKnownServers] = useState<string[]>([]);
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);
  const topologyRequestIdRef = useRef(0);
  const topologyControllerRef = useRef<AbortController | null>(null);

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
      const encodedPath = encodeURIComponent(activePath.trim() || '//...');
      const res = await fetch(`/api/v1/sizes?path=${encodedPath}${serverParam}`, {
        signal: controller.signal,
      });
      if (!res.ok) {
        const body = await res.text();
        throw new Error(body || `HTTP ${res.status}`);
      }
      const data = (await res.json()) as PathSize[];
      if (requestId !== requestIdRef.current) return;
      setRows(data);
      if (!isFiltered) {
        setKnownServers(uniqueCommitServers(data));
      }
    } catch (err) {
      if (requestId !== requestIdRef.current) return;
      if (err instanceof DOMException && err.name === 'AbortError') return;
      setError(err instanceof Error ? err.message : 'Failed to load depot sizes');
    } finally {
      if (requestId === requestIdRef.current) setLoading(false);
    }
  }, [activePath, serverParam, isFiltered]);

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
      controllerRef.current?.abort();
      requestIdRef.current += 1;
    };
  }, [load]);

  useEffect(() => {
    void loadTopology();
    return () => {
      topologyControllerRef.current?.abort();
      topologyRequestIdRef.current += 1;
    };
  }, [loadTopology]);

  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...rows,
        ...knownServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [rows, knownServers, topologyServers],
  );

  useEffect(() => {
    setSelectedServers((current) => {
      const pruned = current.filter((server) => commitServerOptions.includes(server));
      return pruned.length === current.length ? current : pruned;
    });
  }, [commitServerOptions]);

  const query = search.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      rows.filter(
        (entry) => commitServerMatches(entry, selectedServers) && sizeMatchesQuery(entry, query),
      ),
    [rows, selectedServers, query],
  );

  const totals = useMemo(() => {
    let files = 0;
    let bytes = 0;
    let errors = 0;
    for (const entry of filtered) {
      if (entry.error) {
        errors += 1;
      } else {
        files += entry.fileCount;
        bytes += entry.fileSize;
      }
    }
    return { files, bytes, errors };
  }, [filtered]);

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
        <div className="flex flex-1 flex-col gap-3 sm:flex-row sm:items-center">
          <form
            className="flex w-full gap-2 sm:max-w-sm"
            onSubmit={(event) => {
              event.preventDefault();
              setActivePath(pathInput.trim() || '//...');
            }}
          >
            <input
              type="text"
              value={pathInput}
              onChange={(event) => setPathInput(event.target.value)}
              placeholder="//..."
              aria-label="Depot path spec"
              className="w-full rounded-lg border border-slate-200 bg-white px-3 py-2 font-mono text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
            />
            <button
              type="submit"
              className="shrink-0 rounded-lg border border-slate-200 bg-white px-3 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
            >
              Inspect
            </button>
          </form>
          <div className="relative w-full sm:max-w-xs">
            <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-slate-500" />
            <input
              type="search"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              placeholder="Filter path, server, error…"
              aria-label="Filter sizes"
              className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
            />
          </div>
        </div>

        <button
          type="button"
          onClick={() => {
            void load();
            void loadTopology();
          }}
          className="inline-flex items-center justify-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white transition hover:bg-indigo-500"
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
          Unable to load sizes from <code className="font-mono">/api/v1/sizes</code>: {error}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading depot sizes…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex flex-wrap items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Depot & Path Sizes
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {rows.length}
            </span>
            {filtered.length > 0 && (
              <span className="rounded-full bg-indigo-500/10 px-2.5 py-0.5 font-mono text-xs text-indigo-700 dark:bg-indigo-500/15 dark:text-indigo-300">
                {totals.files.toLocaleString()} files · {formatBytes(totals.bytes)}
              </span>
            )}
            {totals.errors > 0 && (
              <span className="rounded-full bg-amber-500/10 px-2.5 py-0.5 text-xs text-amber-700 dark:bg-amber-500/15 dark:text-amber-300">
                {totals.errors} server {totals.errors === 1 ? 'error' : 'errors'}
              </span>
            )}
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[48rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-2.5 font-medium">Path</th>
                    <th scope="col" className="px-4 py-2.5 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-2.5 text-right font-medium">Files</th>
                    <th scope="col" className="px-4 py-2.5 text-right font-medium">Size</th>
                    <th scope="col" className="px-4 py-2.5 text-right font-medium">Blocks</th>
                    <th scope="col" className="px-4 py-2.5 font-medium">Status</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((entry) => (
                    <SizeRow
                      key={`${entry.commitServer}:${entry.path}:${entry.error ?? 'ok'}`}
                      entry={entry}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {rows.length === 0
                ? 'No size entries returned for this path.'
                : 'No size entries match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}
