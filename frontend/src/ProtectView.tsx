import { AlertTriangle, RefreshCw, Search, Shield } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { ProtectEntry, ProtectTable, TopologySnapshot } from './types';
import {
  commitServerMatches,
  primaryCommitServerId,
  protectEntryMatchesQuery,
  uniqueCommitServers,
} from './utils';

interface FlattenedProtectRow {
  table: ProtectTable;
  entry: ProtectEntry;
}

const ACCESS_BADGE: Record<string, string> = {
  super:
    'bg-rose-500/10 text-rose-700 ring-1 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300',
  admin:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  write:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  open:
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  read:
    'bg-indigo-500/10 text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/15 dark:text-indigo-300',
  list:
    'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300',
};

const ACCESS_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

function accessBadge(access: string): string {
  const normalized = access.trim().toLowerCase().replace(/^=/, '');
  return ACCESS_BADGE[normalized] ?? ACCESS_BADGE_FALLBACK;
}

function ProtectRow({ row }: { row: FlattenedProtectRow }) {
  const { table, entry } = row;
  const isExclusion = entry.path.startsWith('-');
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-2.5 font-mono text-xs text-slate-500 dark:text-slate-400">
        {entry.index}
      </td>
      <td className="whitespace-nowrap px-4 py-2.5">
        <CommitServerBadge commitServer={table.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-2.5">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 font-mono text-xs font-medium ${accessBadge(entry.access)}`}
        >
          {entry.access || 'unknown'}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-2.5 text-xs font-medium uppercase tracking-wider text-slate-500 dark:text-slate-400">
        {entry.kind || '—'}
      </td>
      <td className="whitespace-nowrap px-4 py-2.5 font-mono text-xs text-slate-800 dark:text-slate-200">
        {entry.name || '—'}
      </td>
      <td className="whitespace-nowrap px-4 py-2.5 font-mono text-xs text-slate-600 dark:text-slate-400">
        {entry.host || '—'}
      </td>
      <td className="w-full max-w-0 px-4 py-2.5">
        <span
          className={`block truncate font-mono text-xs ${
            isExclusion
              ? 'text-rose-700 dark:text-rose-300'
              : 'text-slate-700 dark:text-slate-300'
          }`}
          title={entry.raw}
        >
          {entry.path || '—'}
        </span>
      </td>
    </tr>
  );
}

export default function ProtectView() {
  const [tables, setTables] = useState<ProtectTable[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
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
    ? `?commitServer=${encodeURIComponent(selectedServers.join(','))}`
    : '';

  const load = useCallback(async () => {
    controllerRef.current?.abort();
    const controller = new AbortController();
    controllerRef.current = controller;
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await fetch(`/api/v1/protect${serverParam}`, {
        signal: controller.signal,
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = (await res.json()) as ProtectTable[];
      if (requestId !== requestIdRef.current) return;
      setTables(data);
      if (!isFiltered) {
        setKnownServers(uniqueCommitServers(data));
      }
    } catch (err) {
      if (requestId !== requestIdRef.current) return;
      setError(err instanceof Error ? err.message : 'Failed to load protections');
    } finally {
      if (requestId === requestIdRef.current) setLoading(false);
    }
  }, [serverParam, isFiltered]);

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
      // Keep previously discovered commit servers.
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
        ...tables,
        ...knownServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [tables, knownServers, topologyServers],
  );

  useEffect(() => {
    setSelectedServers((current) => {
      const pruned = current.filter((server) => commitServerOptions.includes(server));
      return pruned.length === current.length ? current : pruned;
    });
  }, [commitServerOptions]);

  const query = search.trim().toLowerCase();

  const visibleTables = useMemo(
    () => tables.filter((table) => commitServerMatches(table, selectedServers)),
    [tables, selectedServers],
  );

  const serverErrors = useMemo(
    () => visibleTables.filter((table) => table.error !== null && table.error !== ''),
    [visibleTables],
  );

  const allRows = useMemo<FlattenedProtectRow[]>(
    () =>
      visibleTables.flatMap((table) =>
        table.protections.map((entry) => ({ table, entry })),
      ),
    [visibleTables],
  );

  const filteredRows = useMemo(
    () => allRows.filter((row) => protectEntryMatchesQuery(row.entry, query)),
    [allRows, query],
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
            placeholder="Search access, user/group, host, path…"
            aria-label="Search protections"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <div className="flex items-center gap-3">
          <span className="inline-flex items-center gap-1.5 rounded-md bg-slate-100 px-2.5 py-1 font-mono text-xs text-slate-600 ring-1 ring-slate-200 dark:bg-slate-800 dark:text-slate-300 dark:ring-slate-700/60">
            <Shield className="h-3.5 w-3.5" aria-hidden="true" />
            read-only · p4 protect -o
          </span>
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
          Unable to load protections from <code className="font-mono">/api/v1/protect</code>:{' '}
          {error}
        </div>
      )}

      {!loading &&
        !error &&
        serverErrors.map((table) => (
          <div
            key={`err-${table.commitServer}`}
            role="alert"
            className="flex items-start gap-2.5 rounded-xl border border-amber-500/40 bg-amber-500/10 p-3.5 text-sm text-amber-800 dark:text-amber-200"
          >
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
            <div className="min-w-0">
              <span className="font-mono font-semibold">{table.commitServer}</span>:{' '}
              {table.error}
            </div>
          </div>
        ))}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading protections…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Protections Table
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filteredRows.length} of {allRows.length}
            </span>
          </div>

          {filteredRows.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[52rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">#</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Access</th>
                    <th scope="col" className="px-4 py-3 font-medium">Kind</th>
                    <th scope="col" className="px-4 py-3 font-medium">Name</th>
                    <th scope="col" className="px-4 py-3 font-medium">Host</th>
                    <th scope="col" className="w-full px-4 py-3 font-medium">Path</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredRows.map((row) => (
                    <ProtectRow
                      key={`${row.table.commitServer}:${row.entry.index}`}
                      row={row}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {allRows.length === 0
                ? serverErrors.length > 0
                  ? 'No protections entries available due to server permission or query errors above.'
                  : 'No protections entries found.'
                : 'No protections entries match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}
