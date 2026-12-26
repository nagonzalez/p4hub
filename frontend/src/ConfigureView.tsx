import { RefreshCw, Search, SlidersHorizontal } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { Configurable } from './types';
import {
  commitServerMatches,
  configurableMatchesQuery,
  uniqueCommitServers,
} from './utils';

function EmptyCell() {
  return <span className="text-slate-400 dark:text-slate-500">—</span>;
}

function ConfigurableRow({ configurable }: { configurable: Configurable }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <SlidersHorizontal className="h-3.5 w-3.5 shrink-0 text-indigo-500 dark:text-indigo-400" />
          <span className="max-w-64 truncate" title={configurable.configurable}>
            {configurable.configurable}
          </span>
        </span>
      </td>
      <td className="w-full max-w-0 px-4 py-3">
        {configurable.value ? (
          <p
            className="truncate font-mono text-xs text-slate-600 dark:text-slate-300"
            title={configurable.value}
          >
            {configurable.value}
          </p>
        ) : (
          <EmptyCell />
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={configurable.commitServer} />
      </td>
    </tr>
  );
}

export default function ConfigureView() {
  const [configurables, setConfigurables] = useState<Configurable[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from data.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered loads so a refresh that
  // narrows or empties the table never collapses the other filter pills.
  const [knownServers, setKnownServers] = useState<string[]>([]);
  // Guards against out-of-order responses when Refresh is clicked while a
  // slower request is still in flight.
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);

  // `refresh=true` bypasses the server-side cache TTL so an explicit Refresh
  // click always forces a fresh `p4 -ztag configure show allservers` query.
  const load = useCallback(async (refresh = false) => {
    controllerRef.current?.abort();
    const controller = new AbortController();
    controllerRef.current = controller;
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await fetch(
        refresh ? '/api/v1/configure?refresh=true' : '/api/v1/configure',
        { signal: controller.signal },
      );
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = (await res.json()) as Configurable[];
      if (requestId !== requestIdRef.current) return;
      setConfigurables(data);
      // Merge (never replace) so pills survive refreshes with empty or
      // narrowed tables.
      setKnownServers((current) => [
        ...new Set([...current, ...uniqueCommitServers(data)]),
      ]);
    } catch (err) {
      if (requestId !== requestIdRef.current) return;
      // `configure` is a privileged (super/admin-only) command on some
      // deployments: surface the failure without breaking the rest of the
      // dashboard, which keeps working against every reachable server.
      setError(err instanceof Error ? err.message : 'Failed to load configurables');
    } finally {
      if (requestId === requestIdRef.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
    return () => {
      // Abort in-flight requests and invalidate their results on unmount (or
      // when a newer load supersedes them), so a stale response can never
      // overwrite state or flash an abort error.
      controllerRef.current?.abort();
      requestIdRef.current += 1;
    };
  }, [load]);

  // Commit server pills discovered from the loaded configurables plus
  // previously seen servers, so filtering stays usable across refreshes.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...configurables,
        ...knownServers.map((commitServer) => ({ commitServer })),
      ]),
    [configurables, knownServers],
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
      configurables.filter(
        (configurable) =>
          commitServerMatches(configurable, selectedServers) &&
          configurableMatchesQuery(configurable, query),
      ),
    [configurables, selectedServers, query],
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
            placeholder="Search configurables, values, commit servers…"
            aria-label="Search configurables"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <button
          type="button"
          onClick={() => void load(true)}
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
        <div className="rounded-xl border border-amber-500/40 bg-amber-500/10 p-4 text-sm text-amber-700 dark:text-amber-200">
          Unable to load the Perforce configurables from{' '}
          <code className="font-mono">/api/v1/configure</code>: {error}. The configure
          command requires super/admin privileges on some commit servers; other views
          are unaffected.
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">
          Loading configurables…
        </p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Configurables
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {configurables.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[36rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Configurable</th>
                    <th scope="col" className="w-full min-w-48 px-4 py-3 font-medium">Value</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((configurable) => (
                    <ConfigurableRow
                      // The commit server plus the configurable name is unique
                      // per server: `p4 configure show` reports each setting
                      // exactly once per commit server.
                      key={`${configurable.commitServer}:${configurable.configurable}`}
                      configurable={configurable}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {configurables.length === 0
                ? 'No configurables found.'
                : 'No configurables match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}