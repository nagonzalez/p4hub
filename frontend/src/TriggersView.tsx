import { RefreshCw, Search, Zap } from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { Trigger } from './types';
import {
  commitServerMatches,
  triggerMatchesQuery,
  uniqueCommitServers,
} from './utils';

/** Badge tone for a trigger type (`change-submit`, `form-in`, ...). */
const TYPE_BADGE: Record<string, string> = {
  'change-commit':
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  'change-submit':
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  'change-content':
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  'change-spec':
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  'form-in':
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  'form-out':
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  'spec-init':
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
  'spec-sync':
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
};

const TYPE_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

function typeBadge(triggerType: string): string {
  return TYPE_BADGE[triggerType.trim().toLowerCase()] ?? TYPE_BADGE_FALLBACK;
}

function EmptyCell() {
  return <span className="text-slate-400 dark:text-slate-500">—</span>;
}

function TriggerRow({ trigger }: { trigger: Trigger }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100"
          title={trigger.raw}
        >
          <Zap className="h-3.5 w-3.5 shrink-0 text-amber-500 dark:text-amber-400" />
          <span className="max-w-56 truncate">{trigger.name}</span>
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 font-mono text-xs font-medium ${typeBadge(trigger.triggerType)}`}
          title="Trigger type"
        >
          {trigger.triggerType || 'unknown'}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={trigger.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className="inline-block max-w-44 truncate rounded-md bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-300"
          title={`Path: ${trigger.path}`}
        >
          {trigger.path || <EmptyCell />}
        </span>
      </td>
      <td className="w-full max-w-0 px-4 py-3">
        {trigger.command ? (
          <p
            className="truncate font-mono text-xs text-slate-600 dark:text-slate-300"
            title={trigger.command}
          >
            {trigger.command}
          </p>
        ) : (
          <EmptyCell />
        )}
      </td>
    </tr>
  );
}

export default function TriggersView() {
  const [triggers, setTriggers] = useState<Trigger[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from data.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered loads so a refresh that
  // narrows or empties the table never collapses the other filter pills.
  const [knownServers, setKnownServers] = useState<string[]>([]);

  // `refresh=true` bypasses the server-side cache TTL so an explicit Refresh
  // click always forces a fresh `p4 -ztag triggers -o` query.
  const load = useCallback(async (refresh = false) => {
    setLoading(true);
    setError(null);
    try {
      const res = await fetch(
        refresh ? '/api/v1/triggers?refresh=true' : '/api/v1/triggers',
      );
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = (await res.json()) as Trigger[];
      setTriggers(data);
      // Merge (never replace) so pills survive refreshes with empty or
      // narrowed tables.
      setKnownServers((current) => [
        ...new Set([...current, ...uniqueCommitServers(data)]),
      ]);
    } catch (err) {
      // `triggers` is a privileged (super/admin-only) command on some
      // deployments: surface the failure without breaking the rest of the
      // dashboard, which keeps working against every reachable server.
      setError(err instanceof Error ? err.message : 'Failed to load triggers');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // Commit server pills discovered from the loaded triggers plus previously
  // seen servers, so filtering stays usable across refreshes.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...triggers,
        ...knownServers.map((commitServer) => ({ commitServer })),
      ]),
    [triggers, knownServers],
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
      triggers.filter(
        (trigger) =>
          commitServerMatches(trigger, selectedServers) &&
          triggerMatchesQuery(trigger, query),
      ),
    [triggers, selectedServers, query],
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
            placeholder="Search triggers, type, path, command…"
            aria-label="Search triggers"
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
          Unable to load the Perforce triggers table from{' '}
          <code className="font-mono">/api/v1/triggers</code>: {error}. The triggers
          command requires super/admin privileges on some commit servers; other
          views are unaffected.
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading triggers…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Triggers
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {triggers.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[48rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Trigger</th>
                    <th scope="col" className="px-4 py-3 font-medium">Type</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Path</th>
                    <th scope="col" className="w-full min-w-48 px-4 py-3 font-medium">Command</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((trigger) => (
                    <TriggerRow
                      // The commit server plus the `TriggersN` table index is
                      // unique even when one trigger name repeats across
                      // multiple path mappings.
                      key={`${trigger.commitServer}:${trigger.index}`}
                      trigger={trigger}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {triggers.length === 0
                ? 'No triggers found.'
                : 'No triggers match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}
