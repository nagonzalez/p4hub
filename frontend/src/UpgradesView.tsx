import { ChevronsUp } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter from './CommitServerFilter';
import { useCommitServerScope } from './CommitServerScope';
import InspectorTable, { type InspectorColumn } from './InspectorTable';
import type { TopologySnapshot, UpgradeStep } from './types';
import {
  commitServerMatches,
  formatTimestamp,
  primaryCommitServerId,
  uniqueCommitServers,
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

/**
 * Declarative `p4 -ztag upgrades` columns rendered through the shared
 * `InspectorTable` (search, sorting, commit-server attribution, and export
 * come for free).
 *
 * Search intentionally mirrors the pre-InspectorTable `upgradeMatchesQuery`
 * semantics: only the upgrade step name and state are searchable. The
 * `began`/`finished` epoch timestamps are marked `searchable: false` so a
 * year or numeric fragment never matches a timestamp column unexpectedly.
 */
const UPGRADE_COLUMNS: InspectorColumn<UpgradeStep>[] = [
  {
    key: 'upgrade',
    label: 'Upgrade Step',
    sortable: true,
    render: (step) => (
      <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
        <ChevronsUp className="h-3.5 w-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
        {step.upgrade}
      </span>
    ),
  },
  {
    key: 'state',
    label: 'State',
    sortable: true,
    render: (step) => {
      const state = step.state.trim();
      return (
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 font-mono text-xs font-medium ${stateBadge(step.state)}`}
        >
          {state || '—'}
        </span>
      );
    },
  },
  {
    key: 'began',
    label: 'Began',
    sortable: true,
    searchable: false,
    mono: true,
    render: (step) => <TimestampCell seconds={step.began} />,
  },
  {
    key: 'finished',
    label: 'Finished',
    sortable: true,
    searchable: false,
    mono: true,
    render: (step) => <TimestampCell seconds={step.finished} />,
  },
];

export default function UpgradesView() {
  const [steps, setSteps] = useState<UpgradeStep[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded upgrade steps.
  // Selection is owned by the global app-shell scope (top-bar selector +
  // `?commitServer=` URL sync); the per-page pills stay in sync with it.
  const { selected: selectedServers, setSelected: setSelectedServers } = useCommitServerScope();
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

  // Server selection is applied client-side as well, so pills stay effective
  // while a filtered request is in flight.
  const visibleSteps = useMemo(
    () => steps.filter((step) => commitServerMatches(upgradeIdentity(step), selectedServers)),
    [steps, selectedServers],
  );

  return (
    <InspectorTable
      rows={visibleSteps}
      // Unfiltered dataset size keeps the `X of N` count and empty-state
      // selection correct while the commit-server pills narrow the rows.
      totalRows={steps.length}
      columns={UPGRADE_COLUMNS}
      // Step names are not unique (deprecated placeholder steps repeat), so
      // the row key includes the row index.
      rowKey={(step, index) => `${step.commitServer}:${step.upgrade}:${index}`}
      title="Server Upgrade Steps"
      // Attribution is computed from the unfiltered/topology server union
      // (topology + unfiltered loads + current rows), so selecting a single
      // server pill narrows rows without hiding the attribution column even
      // when the topology spans multiple commit servers.
      showCommitServer={commitServerOptions.length > 1}
      loading={loading}
      error={error}
      resourceLabel="upgrade steps"
      endpoint="/api/v1/upgrades"
      errorHint={
        <>
          Servers that refuse <code className="font-mono">p4 upgrades</code> (e.g. without super
          privileges) are reported individually; a refusing server never hides the results of the
          others.
        </>
      }
      searchPlaceholder="Search upgrade step, state…"
      searchLabel="Search upgrade steps"
      emptyTitle="No upgrade steps reported. p4 upgrades requires super access; servers that refuse it contribute nothing here."
      filteredEmptyMessage="No upgrade steps match the current search or commit server filter."
      serverFilter={
        <CommitServerFilter
          servers={commitServerOptions}
          selected={selectedServers}
          onChange={setSelectedServers}
        />
      }
      onRefresh={() => {
        void load(true);
        void loadTopology();
      }}
      exportName="upgrades"
      minWidthClass="min-w-[48rem]"
    />
  );
}