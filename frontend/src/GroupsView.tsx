import { Group as GroupIcon } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter from './CommitServerFilter';
import { useCommitServerScope } from './CommitServerScope';
import InspectorTable, { type InspectorColumn } from './InspectorTable';
import type { P4Group, TopologySnapshot } from './types';
import { commitServerMatches, primaryCommitServerId, uniqueCommitServers } from './utils';

/** Badge tone for a Perforce group role flag (`isSubGroup`, `isOwner`, `isUser`). */
const ROLE_BADGE: Record<'sub-group' | 'owner' | 'user', string> = {
  'sub-group':
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  owner:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  user:
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
};

/** Active role labels of a group, in column order. */
function activeRoles(group: P4Group): Array<'sub-group' | 'owner' | 'user'> {
  return (
    ['sub-group', 'owner', 'user'] as const
  ).filter((role) => {
    const active =
      role === 'sub-group' ? group.isSubGroup : role === 'owner' ? group.isOwner : group.isUser;
    return active === true;
  });
}

/** Renders the group role flags as compact badges, or an em dash when none. */
function RoleBadges({ group }: { group: P4Group }) {
  const roles = activeRoles(group);
  if (roles.length === 0) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return (
    <span className="inline-flex flex-wrap items-center gap-1">
      {roles.map((role) => (
        <span
          key={role}
          className={`inline-flex rounded-full px-2 py-0.5 text-[11px] font-medium ${ROLE_BADGE[role]}`}
        >
          {role}
        </span>
      ))}
    </span>
  );
}

/**
 * Declarative `p4 -ztag groups` columns rendered through the shared
 * `InspectorTable` (search, sorting, commit-server attribution, and export
 * come for free).
 *
 * Search intentionally mirrors the pre-InspectorTable `groupMatchesQuery`
 * semantics: only the group name and user columns are searchable. Numeric
 * limits/timeouts and role badges are marked `searchable: false` so searching
 * e.g. `100` or `owner` never matches rows the old matcher ignored.
 */
const GROUP_COLUMNS: InspectorColumn<P4Group>[] = [
  {
    key: 'group',
    label: 'Group',
    sortable: true,
    render: (group) => (
      <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
        <GroupIcon className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
        {group.group}
      </span>
    ),
  },
  {
    key: 'roles',
    label: 'Roles',
    searchable: false,
    value: (group) => activeRoles(group).join(', ') || null,
    render: (group) => <RoleBadges group={group} />,
  },
  {
    key: 'maxResults',
    label: 'Max Results',
    sortable: true,
    searchable: false,
    mono: true,
    render: (group) => <NumericCell value={group.maxResults} />,
  },
  {
    key: 'maxScanRows',
    label: 'Max Scan Rows',
    sortable: true,
    searchable: false,
    mono: true,
    render: (group) => <NumericCell value={group.maxScanRows} />,
  },
  {
    key: 'maxLockTime',
    label: 'Max Lock Time',
    sortable: true,
    searchable: false,
    mono: true,
    render: (group) => <NumericCell value={group.maxLockTime} />,
  },
  {
    key: 'maxOpenFiles',
    label: 'Max Open Files',
    sortable: true,
    searchable: false,
    mono: true,
    render: (group) => <NumericCell value={group.maxOpenFiles} />,
  },
  {
    key: 'timeout',
    label: 'Timeout',
    sortable: true,
    searchable: false,
    mono: true,
    render: (group) => <NumericCell value={group.timeout} />,
  },
  {
    key: 'passwordTimeout',
    label: 'Password Timeout',
    sortable: true,
    searchable: false,
    mono: true,
    render: (group) => <NumericCell value={group.passwordTimeout} />,
  },
  {
    key: 'maxMemory',
    label: 'Max Memory',
    sortable: true,
    searchable: false,
    mono: true,
    render: (group) => <NumericCell value={group.maxMemory} />,
  },
  {
    key: 'user',
    label: 'User',
    render: (group) => <OptionalCell value={group.user} />,
  },
];

/** Renders an optional string field, falling back to an em-dash like the other views. */
function OptionalCell({ value }: { value: string | null }) {
  if (!value) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return <span>{value}</span>;
}

/** Renders an optional numeric limit/timeout, falling back to an em-dash. */
function NumericCell({ value }: { value: number | null }) {
  if (value === null) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return <span>{value.toLocaleString()}</span>;
}

export default function GroupsView() {
  const [groups, setGroups] = useState<P4Group[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded groups.
  // Selection is owned by the global app-shell scope (top-bar selector +
  // `?commitServer=` URL sync); the per-page pills stay in sync with it.
  const { selected: selectedServers, setSelected: setSelectedServers } = useCommitServerScope();
  // Commit server IDs reported by the topology so quieter servers with no
  // groups are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/groups` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownGroupServers, setKnownGroupServers] = useState<string[]>([]);
  // Guards against out-of-order responses when Refresh is clicked while a
  // slower request is still in flight.
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);
  const topologyRequestIdRef = useRef(0);
  const topologyControllerRef = useRef<AbortController | null>(null);

  // Pills are unified commit-group identifiers (the commit root `ServerID`);
  // the backend also accepts the same values via `commitServer`, which
  // matches `commitGroup`, `serverId`, or the commit server name.
  const isFiltered = selectedServers.length > 0;

  // Builds the `/api/v1/groups` request URL with a proper `?`-delimited query
  // string (never a bare `&commitGroup=...` suffix) so filtered requests are
  // always valid paths. `refresh=true` bypasses the backend cache on explicit
  // user-triggered refreshes.
  const buildGroupsUrl = useCallback(
    (refresh: boolean) => {
      const params = new URLSearchParams();
      if (isFiltered) {
        params.set('commitGroup', selectedServers.join(','));
      }
      if (refresh) {
        params.set('refresh', 'true');
      }
      const query = params.toString();
      return `/api/v1/groups${query ? `?${query}` : ''}`;
    },
    [isFiltered, selectedServers],
  );

  const load = useCallback(
    async (refresh = false) => {
      controllerRef.current?.abort();
      const controller = new AbortController();
      controllerRef.current = controller;
      const requestId = ++requestIdRef.current;
      setLoading(true);
      setError(null);
      try {
        const res = await fetch(buildGroupsUrl(refresh), { signal: controller.signal });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as P4Group[];
        if (requestId !== requestIdRef.current) return;
        setGroups(data);
        if (!isFiltered) {
          setKnownGroupServers(uniqueCommitServers(data));
        }
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        setError(err instanceof Error ? err.message : 'Failed to load groups');
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [buildGroupsUrl, isFiltered],
  );

  // Topology is fetched independently of the groups request: a network or JSON
  // failure only shrinks the pill list, it can never replace the view with an
  // error banner. Previously discovered servers are kept on failure so pills
  // (and the current selection) survive a transient topology outage.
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

  // Commit server pills discovered from topology, unfiltered group loads, and
  // currently loaded groups.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...groups,
        ...knownGroupServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [groups, knownGroupServers, topologyServers],
  );

  // Server selection is applied client-side as well, so pills stay effective
  // while a filtered request is in flight.
  const visibleGroups = useMemo(
    () => groups.filter((group) => commitServerMatches(group, selectedServers)),
    [groups, selectedServers],
  );

  return (
    <InspectorTable
      rows={visibleGroups}
      // Unfiltered dataset size keeps the `X of N` count and empty-state
      // selection correct while the commit-server pills narrow the rows.
      totalRows={groups.length}
      columns={GROUP_COLUMNS}
      rowKey={(group) => `${group.commitServer}:${group.group}`}
      title="Perforce Groups"
      // Attribution is computed from the unfiltered/topology server union
      // (topology + unfiltered loads + current rows), so selecting a single
      // server pill narrows rows without hiding the attribution column even
      // when the topology spans multiple commit servers.
      showCommitServer={commitServerOptions.length > 1}
      loading={loading}
      error={error}
      resourceLabel="Perforce groups"
      endpoint="/api/v1/groups"
      searchPlaceholder="Search group, user…"
      searchLabel="Search Perforce groups"
      emptyTitle="No Perforce groups found."
      emptyHint={
        <>
          Some commit servers may restrict <code className="font-mono">p4 groups</code> to
          super/admin users; those servers are skipped without affecting the others.
        </>
      }
      filteredEmptyMessage="No groups match the current search or commit server filter."
      serverFilter={
        <CommitServerFilter
          servers={commitServerOptions}
          selected={selectedServers}
          onChange={setSelectedServers}
        />
      }
      onRefresh={() => {
        // Explicit user refresh must bypass the backend cache TTL.
        void load(true);
        void loadTopology();
      }}
      exportName="groups"
      minWidthClass="min-w-[62rem]"
    />
  );
}