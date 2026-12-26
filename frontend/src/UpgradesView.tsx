import { ChevronsUp, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { TopologySnapshot, UpgradeStep } from './types';
import {
  commitServerMatches,
  formatTimestamp,
  primaryCommitServerId,
  uniqueCommitServers,
  upgradeMatchesQuery,
} from './utils';
import type { CommitServerIdentity } from './utils';

/**
 * Commit-server identity projection of an upgrade step. `UpgradeStep.upgrade`
 * is the step name (not unique — deprecated placeholder steps repeat), so
 * filter helpers only ever see the `(commitGroup, serverId, commitServer)`
 * identity, and row keys include the row index.
 */
function upgradeIdentity(step: UpgradeStep): CommitServerIdentity {
  return {
    commitServer: step.commitServer,
    commitGroup: step.commitGroup,
    serverId: step.serverId,
  };
}

/**
 * Badge tone per `p4 upgrades` state (`needed`, `pending`, `running`,
 * `completed`, `isolated`, `failed`). Unknown states fall back to a neutral
 * tone so a future server state never breaks the view.
 */
const STATE_BADGE: Record<string, string> = {
  needed: 'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300',
  pending: 'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  running: 'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  completed:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  isolated:
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
  failed: 'bg-rose-500/10 text-rose-700 ring-1 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300',
};

const STATE_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

function stateBadge(state: string): string {
  return STATE_BADGE[state.trim().toLowerCase()] ?? STATE_BADGE_FALLBACK;
}

/** Formats an optional unix epoch timestamp, falling back to an em dash. */
function TimestampCell({ seconds }: { seconds: number | null }) {
  if (seconds === null) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return <>{formatTimestamp(seconds)}</>;
}

function UpgradeRow({ step }: { step: UpgradeStep }) {
  const state = step.state.trim();
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <ChevronsUp className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
          {step.upgrade}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={step.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 font-mono text-xs font-medium ${stateBadge(step.state)}`}
        >
          {state || '—'}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-500 dark:text-slate-400">
        <TimestampCell seconds={step.began} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-500 dark:text-slate-400">
        <TimestampCell seconds={step.finished} />
      </td>
    </tr>
  );
}

export default function UpgradesView() {
  const [steps, setSteps] = useState<UpgradeStep[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded upgrade steps.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so servers with no reported
  // upgrade steps are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/upgrades` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownUpgradeServers, setKnownUpgradeServers] = useState<string[]>([]);
  // Guards against out-of-order responses when the commit server selection
  // changes or Refresh is clicked while a slower request is still in flight.
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);
  const topologyRequestIdRef = useRef(0);
  const topologyControllerRef = useRef<AbortController | null>(null);

  // Pills are unified commit-group identifiers (the commit root `ServerID`);
  // the backend also accepts the same values via `commitServer`, which
  // matches `commitGroup`, `serverId`, or the commit server name.
  const isFiltered = selectedServers.length > 0;

  // `refresh=true` bypasses the server-side cache read (the upgrades list is
  // cached like every other slow-moving view), so the Refresh button forces
  // a fresh `p4 -ztag upgrades` fan-out instead of replaying the cache.
  const load = useCallback(
    async (refresh = false) => {
      controllerRef.current?.abort();
      const controller = new AbortController();
      controllerRef.current = controller;
      const requestId = ++requestIdRef.current;
      setLoading(true);
      setError(null);
      try {
        const params = new URLSearchParams();
        if (isFiltered) {
          params.set('commitGroup', selectedServers.join(','));
        }
        if (refresh) {
          params.set('refresh', 'true');
        }
        const query = params.toString();
        const res = await fetch(`/api/v1/upgrades${query ? `?${query}` : ''}`, {
          signal: controller.signal,
        });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as UpgradeStep[];
        if (requestId !== requestIdRef.current) return;
        setSteps(data);
        if (!isFiltered) {
          setKnownUpgradeServers(uniqueCommitServers(data.map(upgradeIdentity)));
        }
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        setError(err instanceof Error ? err.message : 'Failed to load upgrade steps');
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [isFiltered, selectedServers],
  );

  // Topology is fetched independently of the upgrades request: a network or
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

  // Commit server pills discovered from topology, unfiltered upgrade loads,
  // and currently loaded upgrade steps.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...steps.map(upgradeIdentity),
        ...knownUpgradeServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [steps, knownUpgradeServers, topologyServers],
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
      steps.filter(
        (step) =>
          commitServerMatches(upgradeIdentity(step), selectedServers) &&
          upgradeMatchesQuery(step, query),
      ),
    [steps, selectedServers, query],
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
            placeholder="Search upgrade step, state…"
            aria-label="Search upgrade steps"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <div className="flex items-center gap-3">
          <button
            type="button"
            onClick={() => {
              void load(true);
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
          Unable to load upgrade steps from <code className="font-mono">/api/v1/upgrades</code>:{' '}
          {error}. Servers that refuse <code className="font-mono">p4 upgrades</code> (e.g.
          without <code className="font-mono">super</code> privileges) are reported
          individually; a refusing server never hides the results of the others.
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading upgrade steps…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Server Upgrade Steps
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {steps.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[48rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Upgrade Step</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">State</th>
                    <th scope="col" className="px-4 py-3 font-medium">Began</th>
                    <th scope="col" className="px-4 py-3 font-medium">Finished</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((step, index) => (
                    // Step names are not unique (deprecated placeholder steps
                    // repeat), so the row key includes the row index.
                    <UpgradeRow
                      key={`${step.commitServer}:${step.upgrade}:${index}`}
                      step={step}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {steps.length === 0
                ? 'No upgrade steps reported. p4 upgrades requires super access; servers that refuse it contribute nothing here.'
                : 'No upgrade steps match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}