import { Activity, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { MonitorProcess, TopologySnapshot } from './types';
import {
  commitServerMatches,
  monitorMatchesQuery,
  primaryCommitServerId,
  uniqueCommitServers,
} from './utils';
import type { CommitServerIdentity } from './utils';

/**
 * Commit-server identity projection of a monitor process. `MonitorProcess.id`
 * is the process PID (a number), so filter helpers never receive it directly
 * — they only ever see the `(commitGroup, serverId, commitServer)` identity.
 */
function monitorIdentity(process: MonitorProcess): CommitServerIdentity {
  return {
    commitServer: process.commitServer,
    commitGroup: process.commitGroup,
    serverId: process.serverId,
  };
}

/** Human-readable label for a `p4 monitor show` status character (`R`, `I`, ...). */
const STATUS_LABELS: Record<string, string> = {
  R: 'Running',
  I: 'Idle',
  B: 'Blocked',
  T: 'Waiting',
  P: 'Pending',
};

/** Badge tone for a `p4 monitor show` status character. */
const STATUS_BADGE: Record<string, string> = {
  R: 'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  I: 'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300',
  B: 'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  T: 'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  P: 'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
};

const STATUS_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

function statusBadge(status: string): string {
  return STATUS_BADGE[status.trim().toUpperCase()] ?? STATUS_BADGE_FALLBACK;
}

function MonitorRow({ process }: { process: MonitorProcess }) {
  const status = process.status.trim().toUpperCase();
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <Activity className="h-3.5 w-3.5 shrink-0 text-sky-600 dark:text-sky-400" />
          {process.id}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={process.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 font-mono text-xs font-medium ${statusBadge(process.status)}`}
          title={STATUS_LABELS[status] ?? undefined}
        >
          {status || '—'}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        {process.user || <span className="text-slate-400 dark:text-slate-500">—</span>}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-block max-w-24 truncate rounded-md bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-300">
          {process.prog || '—'}
        </span>
      </td>
      <td className="w-full max-w-0 px-4 py-3">
        <p
          className="truncate font-mono text-sm text-slate-700 dark:text-slate-300"
          title={process.args ?? undefined}
        >
          {process.args || (
            <span className="font-sans text-slate-400 dark:text-slate-500">No arguments</span>
          )}
        </p>
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-500 dark:text-slate-400">
        {process.time || <span className="text-slate-400 dark:text-slate-500">—</span>}
      </td>
    </tr>
  );
}

export default function MonitorView() {
  const [processes, setProcesses] = useState<MonitorProcess[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded monitor processes.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so servers with no monitored
  // commands are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/monitor` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownMonitorServers, setKnownMonitorServers] = useState<string[]>([]);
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
  const serverParam = isFiltered
    ? `?commitGroup=${encodeURIComponent(selectedServers.join(','))}`
    : '';

  const load = useCallback(async () => {
    controllerRef.current?.abort();
    const controller = new AbortController();
    controllerRef.current = controller;
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await fetch(`/api/v1/monitor${serverParam}`, {
        signal: controller.signal,
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data = (await res.json()) as MonitorProcess[];
      if (requestId !== requestIdRef.current) return;
      setProcesses(data);
      if (!isFiltered) {
        setKnownMonitorServers(uniqueCommitServers(data.map(monitorIdentity)));
      }
    } catch (err) {
      if (requestId !== requestIdRef.current) return;
      setError(err instanceof Error ? err.message : 'Failed to load monitor processes');
    } finally {
      if (requestId === requestIdRef.current) setLoading(false);
    }
  }, [serverParam, isFiltered]);

  // Topology is fetched independently of the monitor request: a network or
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

  // Commit server pills discovered from topology, unfiltered monitor loads,
  // and currently loaded monitor processes.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...processes.map(monitorIdentity),
        ...knownMonitorServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [processes, knownMonitorServers, topologyServers],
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
      processes.filter(
        (process) =>
          commitServerMatches(monitorIdentity(process), selectedServers) &&
          monitorMatchesQuery(process, query),
      ),
    [processes, selectedServers, query],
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
            placeholder="Search PID, user, program, args…"
            aria-label="Search monitored processes"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <div className="flex items-center gap-3">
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
          Unable to load monitored processes from{' '}
          <code className="font-mono">/api/v1/monitor</code>: {error}. Servers that refuse{' '}
          <code className="font-mono">p4 monitor show</code> (e.g. without{' '}
          <code className="font-mono">super</code> or <code className="font-mono">admin</code>{' '}
          privileges) are reported individually; a failing server never hides the results of
          the others.
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">
          Loading monitored processes…
        </p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Monitored Processes
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {processes.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[60rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">PID</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Status</th>
                    <th scope="col" className="px-4 py-3 font-medium">User</th>
                    <th scope="col" className="px-4 py-3 font-medium">Program</th>
                    <th scope="col" className="w-full px-4 py-3 font-medium">Arguments</th>
                    <th scope="col" className="px-4 py-3 font-medium">Elapsed</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((process) => (
                    <MonitorRow
                      key={`${process.commitServer}:${process.id}`}
                      process={process}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {processes.length === 0
                ? 'No monitored processes reported. Servers without p4 monitor permissions (super/admin) contribute nothing here.'
                : 'No monitored processes match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}