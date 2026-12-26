import { FileType, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { TypemapEntry } from './types';
import {
  commitServerMatches,
  typemapMatchesQuery,
  uniqueCommitServers,
} from './utils';

/** Badge tone for a filetype (`text`, `binary+S`, `utf16`, ...). */
const FILETYPE_BADGE: Record<string, string> = {
  text: 'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  binary:
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  utf16:
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
  ltext:
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
  archive:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
};

const FILETYPE_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

function filetypeBadge(fileType: string): string {
  // `binary+S` and friends share their base filetype's tone; strip the
  // `+`/modifier suffix before the lookup so exotic types still get a
  // sensible badge.
  const base = fileType.split(/[+]/, 1)[0].trim().toLowerCase();
  return FILETYPE_BADGE[base] ?? FILETYPE_BADGE_FALLBACK;
}

function TypemapRow({ entry }: { entry: TypemapEntry }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-2.5 font-mono text-xs text-slate-400 dark:text-slate-500">
        #{entry.index}
      </td>
      <td className="whitespace-nowrap px-4 py-2.5">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 font-mono text-xs font-medium ${filetypeBadge(entry.fileType)}`}
          title="Filetype"
        >
          {entry.fileType || 'unknown'}
        </span>
      </td>
      <td className="w-full max-w-0 px-4 py-2.5">
        <span
          className="inline-flex w-full items-center gap-1.5 font-mono text-xs text-slate-700 dark:text-slate-200"
          title={entry.raw}
        >
          <FileType
            className="h-3.5 w-3.5 shrink-0 text-indigo-500 dark:text-indigo-400"
            aria-hidden="true"
          />
          <span className="min-w-0 flex-1 truncate">{entry.path}</span>
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-2.5">
        <CommitServerBadge commitServer={entry.commitServer} />
      </td>
    </tr>
  );
}

export default function TypemapView() {
  const [entries, setEntries] = useState<TypemapEntry[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from data.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered loads so a refresh that
  // narrows or empties the table never collapses the other filter pills.
  const [knownServers, setKnownServers] = useState<string[]>([]);
  // Guard against out-of-order responses and abort in-flight fetches so a
  // remount/refresh can never race stale state into the table.
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);

  // `refresh=true` bypasses the server-side cache TTL so an explicit Refresh
  // click always forces a fresh `p4 -ztag typemap -o` query.
  const load = useCallback(async (refresh = false) => {
    controllerRef.current?.abort();
    const controller = new AbortController();
    controllerRef.current = controller;
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await fetch(
        refresh ? '/api/v1/typemap?refresh=true' : '/api/v1/typemap',
        { signal: controller.signal },
      );
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = (await res.json()) as TypemapEntry[];
      if (requestId !== requestIdRef.current) return;
      setEntries(data);
      // Merge (never replace) so pills survive refreshes with empty or
      // narrowed tables.
      setKnownServers((current) => [
        ...new Set([...current, ...uniqueCommitServers(data)]),
      ]);
    } catch (err) {
      if (requestId !== requestIdRef.current) return;
      if (err instanceof DOMException && err.name === 'AbortError') return;
      // `typemap` is an admin-only command on some deployments: surface the
      // failure without breaking the rest of the dashboard, which keeps
      // working against every reachable commit server.
      setError(err instanceof Error ? err.message : 'Failed to load typemap');
    } finally {
      if (requestId === requestIdRef.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // Abort the in-flight fetch when the view unmounts.
  useEffect(
    () => () => {
      controllerRef.current?.abort();
    },
    [],
  );

  // Commit server pills discovered from the loaded entries plus previously
  // seen servers, so filtering stays usable across refreshes.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...entries,
        ...knownServers.map((commitServer) => ({ commitServer })),
      ]),
    [entries, knownServers],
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
      entries.filter(
        (entry) =>
          commitServerMatches(entry, selectedServers) &&
          typemapMatchesQuery(entry, query),
      ),
    [entries, selectedServers, query],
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
            placeholder="Search filetype, pattern…"
            aria-label="Search typemap"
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
          Unable to load the Perforce typemap table from{' '}
          <code className="font-mono">/api/v1/typemap</code>: {error}. The typemap
          command requires admin privileges on some commit servers; other views
          are unaffected.
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading typemap…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Typemap
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {entries.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[40rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">#</th>
                    <th scope="col" className="px-4 py-3 font-medium">Filetype</th>
                    <th scope="col" className="w-full min-w-48 px-4 py-3 font-medium">Pattern</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((entry) => (
                    <TypemapRow
                      // The commit server plus the `TypeMapN` table index is
                      // unique even when one filetype repeats across multiple
                      // patterns (later entries override earlier ones).
                      key={`${entry.commitServer}:${entry.index}`}
                      entry={entry}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {entries.length === 0
                ? 'No typemap entries found.'
                : 'No typemap entries match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}