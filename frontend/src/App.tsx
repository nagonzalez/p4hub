import {
  Activity,
  ArrowLeftRight,
  Boxes,
  Check,
  Copy,
  Cpu,
  Database,
  FileDiff,
  Globe,
  Hammer,
  KeyRound,
  MapPin,
  Monitor,
  Moon,
  Network,
  Pencil,
  Power,
  RefreshCcw,
  RefreshCw,
  Server,
  ServerCog,
  Sun,
  Terminal,
  Users,
  Warehouse,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import ChangesView from './ChangesView';
import ClientsView from './ClientsView';
import CommitServerFilter from './CommitServerFilter';
import DepotsStreamsView from './DepotsStreamsView';
import SizesView from './SizesView';
import GroupsView from './GroupsView';
import LicenseView from './LicenseView';
import MonitorView from './MonitorView';
import PropertiesView from './PropertiesView';
import ProtectView from './ProtectView';
import TriggersView from './TriggersView';
import UpgradesView from './UpgradesView';
import UsersView from './UsersView';
import { useTheme, type ThemeMode } from './theme';
import type {
  HealthStatus,
  ServerNode,
  ServerRole,
  SetCommitGroupResult,
  TopologySnapshot,
} from './types';
import {
  formatLag,
  formatRole,
  formatUptime,
  uniqueCommitServers,
} from './utils';
import {
  commitGroupOf,
  countDescendants,
  filterTopologyForest,
  getParentChain,
  serverKey,
  uniqueRegions,
  uniqueRoles,
  effectiveRoleFilter,
  type TopologyTreeNode,
} from './topologyTree';

const STATUS_BADGE: Record<HealthStatus, string> = {
  healthy:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  degraded:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  offline:
    'bg-rose-500/10 text-rose-700 ring-1 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300',
};

type Tab =
  | 'topology'
  | 'depots'
  | 'changes'
  | 'triggers'
  | 'protect'
  | 'license'
  | 'monitor'
  | 'upgrades'
  | 'clients'
  | 'users'
  | 'sizes'
  | 'groups'
  | 'properties';

const TABS: { id: Tab; label: string }[] = [
  { id: 'topology', label: 'Topology' },
  { id: 'depots', label: 'Depots & Streams' },
  { id: 'changes', label: 'Changelists' },
  { id: 'triggers', label: 'Triggers' },
  { id: 'protect', label: 'Protections' },
  { id: 'license', label: 'License' },
  { id: 'monitor', label: 'Monitor' },
  { id: 'upgrades', label: 'Upgrades' },
  { id: 'clients', label: 'Clients' },
  { id: 'users', label: 'Users' },
  { id: 'sizes', label: 'Sizes' },
  { id: 'groups', label: 'Groups' },
  { id: 'properties', label: 'Properties' },
];

const ROLE_ICON: Record<ServerRole, typeof Server> = {
  standard: ServerCog,
  'commit-server': Database,
  'edge-server': Server,
  'forwarding-replica': ArrowLeftRight,
  replica: Copy,
  'build-server': Hammer,
  standby: Power,
  'forwarding-standby': RefreshCcw,
  'depot-master': Warehouse,
  'depot-standby': Boxes,
  'workspace-server': Monitor,
  p4auth: KeyRound,
  p4change: FileDiff,
  proxy: Globe,
  broker: Network,
};

const ROLE_TONE: Record<ServerRole, string> = {
  standard: 'text-teal-600 dark:text-teal-400',
  'commit-server': 'text-violet-600 dark:text-violet-400',
  'edge-server': 'text-indigo-600 dark:text-indigo-400',
  'forwarding-replica': 'text-sky-600 dark:text-sky-400',
  replica: 'text-cyan-600 dark:text-cyan-400',
  'build-server': 'text-amber-600 dark:text-amber-400',
  standby: 'text-slate-500 dark:text-slate-400',
  'forwarding-standby': 'text-fuchsia-600 dark:text-fuchsia-400',
  'depot-master': 'text-emerald-600 dark:text-emerald-400',
  'depot-standby': 'text-green-600 dark:text-green-400',
  'workspace-server': 'text-blue-600 dark:text-blue-400',
  p4auth: 'text-rose-600 dark:text-rose-400',
  p4change: 'text-orange-600 dark:text-orange-400',
  proxy: 'text-lime-600 dark:text-lime-400',
  broker: 'text-pink-600 dark:text-pink-400',
};

const STATUS_DOT: Record<HealthStatus, string> = {
  healthy: 'bg-emerald-500 dark:bg-emerald-400',
  degraded: 'bg-amber-500 dark:bg-amber-400',
  offline: 'bg-rose-500 dark:bg-rose-400',
};

const THEME_OPTIONS: { mode: ThemeMode; label: string; Icon: typeof Monitor }[] = [
  { mode: 'system', label: 'System', Icon: Monitor },
  { mode: 'light', label: 'Light', Icon: Sun },
  { mode: 'dark', label: 'Dark', Icon: Moon },
];

function ThemeToggle({
  mode,
  onChange,
}: {
  mode: ThemeMode;
  onChange: (mode: ThemeMode) => void;
}) {
  return (
    <div
      role="group"
      aria-label="Color theme"
      className="inline-flex shrink-0 items-center gap-0.5 rounded-lg border border-slate-200 bg-slate-100 p-0.5 dark:border-slate-700/60 dark:bg-slate-800/60"
    >
      {THEME_OPTIONS.map(({ mode: option, label, Icon }) => {
        const selected = option === mode;
        return (
          <button
            key={option}
            type="button"
            onClick={() => onChange(option)}
            aria-pressed={selected}
            aria-label={`${label} theme`}
            title={`${label} theme`}
            className={`inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium transition ${
              selected
                ? 'bg-white text-slate-900 shadow-sm ring-1 ring-slate-200 dark:bg-slate-950/70 dark:text-slate-100 dark:ring-slate-700'
                : 'text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-100'
            }`}
          >
            <Icon className="h-3.5 w-3.5" />
            <span className="hidden lg:inline">{label}</span>
          </button>
        );
      })}
    </div>
  );
}

function TreeConnector({ children }: { children: React.ReactNode }) {
  return (
    <li className="relative before:pointer-events-none before:absolute before:-left-5 before:top-[1.1rem] before:w-5 before:bg-slate-300 before:h-px dark:before:bg-slate-700/60">
      {children}
    </li>
  );
}

function TreeNodeView({
  treeNode,
  selectedKey,
  onSelect,
  isChild = false,
}: {
  treeNode: TopologyTreeNode;
  /** Composite `(commitGroup, serverId)` key of the selected node, if any. */
  selectedKey: string | null;
  onSelect: (node: ServerNode) => void;
  isChild?: boolean;
}) {
  const { node, children } = treeNode;
  const Icon = ROLE_ICON[node.role];
  const isSelected = selectedKey === serverKey(node);

  const button = (
    <button
      type="button"
      onClick={() => onSelect(node)}
      aria-pressed={isSelected}
      title={`Inspect ${node.name}`}
      className={`group flex w-full items-center gap-3 rounded-lg border px-3.5 py-2.5 text-left transition ${
        isSelected
          ? 'border-indigo-500/50 bg-indigo-500/10 ring-1 ring-indigo-500/30'
          : 'border-slate-200 bg-white hover:border-slate-300 dark:border-slate-800 dark:bg-slate-900/70 dark:hover:border-slate-600'
      }`}
    >
      <Icon className={`h-4 w-4 shrink-0 ${ROLE_TONE[node.role]}`} />
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-2">
          <span className="truncate font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
            {node.name}
          </span>
          <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${STATUS_DOT[node.status]}`} />
        </span>
        <span className="mt-0.5 block truncate text-xs text-slate-500 dark:text-slate-400">
          {formatRole(node.role)} · <span className="font-mono">{node.region}</span> ·{' '}
          <span className="font-mono" title="Server ID">
            {node.serverId || node.id}
          </span>
        </span>
      </span>
      <span className="shrink-0 font-mono text-[11px] text-slate-500">
        {formatLag(node.replicationLagMs)}
      </span>
    </button>
  );

  if (!isChild) return button;

  return (
    <TreeConnector>
      {button}
      {children.length > 0 && (
        <ul className="ml-4 space-y-2 border-l border-slate-200 pl-5 dark:border-slate-700/60">
          {children.map((child) => (
            <TreeNodeView
              key={serverKey(child.node)}
              treeNode={child}
              selectedKey={selectedKey}
              onSelect={onSelect}
              isChild
            />
          ))}
        </ul>
      )}
    </TreeConnector>
  );
}

function CommitGroupTree({
  root,
  selectedKey,
  onSelect,
  onRelabeled,
}: {
  root: TopologyTreeNode;
  selectedKey: string | null;
  onSelect: (node: ServerNode) => void;
  onRelabeled: (previousGroup: string, nextGroup: string) => Promise<void>;
}) {
  const descendantCount = countDescendants(root);
  const currentGroup = commitGroupOf(root.node);
  const rootServerId = root.node.serverId || root.node.id;

  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(currentGroup);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<{ status?: number; message: string } | null>(null);

  useEffect(() => {
    if (!editing) {
      setDraft(currentGroup);
    }
  }, [currentGroup, editing]);

  const startEditing = () => {
    setDraft(currentGroup);
    setSaveError(null);
    setEditing(true);
  };

  const cancelEditing = () => {
    setDraft(currentGroup);
    setSaveError(null);
    setEditing(false);
  };

  const submitLabel = async (event: React.FormEvent) => {
    event.preventDefault();
    const nextGroup = draft.trim();
    if (!nextGroup) {
      setSaveError({ status: 400, message: 'commitGroup label must not be empty.' });
      return;
    }
    if (nextGroup === currentGroup) {
      cancelEditing();
      return;
    }

    setSaving(true);
    setSaveError(null);
    try {
      const res = await fetch('/api/v1/topology/commit-group', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          serverId: rootServerId,
          currentCommitGroup: currentGroup,
          newCommitGroup: nextGroup,
        }),
      });
      if (!res.ok) {
        const message = (await res.text()).trim() || `HTTP ${res.status}`;
        setSaveError({ status: res.status, message });
        return;
      }
      const result: SetCommitGroupResult = await res.json();
      // Keep the edit form open (showing the new label) until the topology
      // refresh has landed, so the old label never flashes while reloading.
      await onRelabeled(currentGroup, result.commitGroup);
      setEditing(false);
    } catch (err) {
      setSaveError({
        message: err instanceof Error ? err.message : 'Failed to update commitGroup label',
      });
    } finally {
      setSaving(false);
    }
  };

  return (
    <section className="rounded-xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900/40 dark:shadow-none">
      <div className="mb-4 space-y-2">
        <div className="flex flex-wrap items-center gap-2">
          <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
            Commit Group · {root.node.name}
          </h2>
          {editing ? (
            <form
              onSubmit={(event) => void submitLabel(event)}
              className="inline-flex flex-wrap items-center gap-1.5"
            >
              <label className="sr-only" htmlFor={`commit-group-${rootServerId}`}>
                Commit group label for {root.node.name}
              </label>
              <input
                id={`commit-group-${rootServerId}`}
                type="text"
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Escape') {
                    event.preventDefault();
                    cancelEditing();
                  }
                }}
                disabled={saving}
                maxLength={64}
                autoFocus
                placeholder="e.g. studio-us-west"
                className="w-44 rounded-md border border-violet-500/50 bg-white px-2 py-0.5 font-mono text-xs text-slate-900 shadow-sm focus:border-violet-500 focus:outline-none focus:ring-2 focus:ring-violet-500/30 disabled:opacity-60 dark:bg-slate-950 dark:text-slate-100"
              />
              <button
                type="submit"
                disabled={saving}
                aria-label={`Save commit group label for ${root.node.name}`}
                title="Save label"
                className="inline-flex items-center justify-center rounded-md bg-violet-600 p-1 text-white transition hover:bg-violet-500 disabled:opacity-60"
              >
                <Check className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={cancelEditing}
                disabled={saving}
                aria-label={`Cancel editing commit group label for ${root.node.name}`}
                title="Cancel"
                className="inline-flex items-center justify-center rounded-md border border-slate-200 bg-slate-100 p-1 text-slate-600 transition hover:bg-slate-200 hover:text-slate-900 disabled:opacity-60 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300 dark:hover:bg-slate-700"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </form>
          ) : (
            <span className="inline-flex items-center gap-1">
              <span
                className="rounded-full bg-violet-500/10 px-2.5 py-0.5 font-mono text-[11px] font-medium text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300"
                title="Commit group label (persisted via p4 property p4hub.commitGroup)"
              >
                group: {currentGroup}
              </span>
              <button
                type="button"
                onClick={startEditing}
                aria-label={`Edit commit group label for ${root.node.name}`}
                title="Edit commitGroup label (saved to p4 property p4hub.commitGroup)"
                className="rounded-md p-1 text-slate-400 transition hover:bg-slate-100 hover:text-violet-600 dark:hover:bg-slate-800 dark:hover:text-violet-300"
              >
                <Pencil className="h-3.5 w-3.5" />
              </button>
            </span>
          )}
          <span
            className="rounded-full bg-slate-100 px-2.5 py-0.5 font-mono text-[11px] text-slate-600 ring-1 ring-slate-200 dark:bg-slate-800 dark:text-slate-400 dark:ring-slate-700/60"
            title="Server ID (p4 -ztag info)"
          >
            id: {rootServerId}
          </span>
          <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
            {descendantCount} downstream {descendantCount === 1 ? 'server' : 'servers'}
          </span>
        </div>

        {saveError && (
          <div
            role="alert"
            className={`rounded-lg border px-3 py-2 text-xs ${
              saveError.status === 403
                ? 'border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-200'
                : 'border-rose-500/40 bg-rose-500/10 text-rose-700 dark:text-rose-200'
            }`}
          >
            {saveError.status === 403 ? 'Permission required: ' : 'Unable to save label: '}
            {saveError.message}
          </div>
        )}
      </div>
      <ul className="space-y-2">
        <TreeNodeView treeNode={root} selectedKey={selectedKey} onSelect={onSelect} />
      </ul>
    </section>
  );
}

function FilterPills({
  label,
  options,
  value,
  onChange,
}: {
  label: string;
  options: string[];
  value: string;
  onChange: (value: string) => void;
}) {
  const pill = (option: string, selected: boolean) => (
    <button
      key={option}
      type="button"
      onClick={() => onChange(option)}
      aria-pressed={selected}
      className={`rounded-full px-3 py-1 text-xs font-medium transition ${
        selected
          ? 'bg-indigo-500/15 text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/20 dark:text-indigo-300 dark:ring-indigo-500/40'
          : 'bg-slate-100 text-slate-500 hover:text-slate-900 dark:bg-slate-800/80 dark:text-slate-400 dark:hover:text-slate-200'
      }`}
    >
      {option === 'all' ? `All ${label}` : formatRole(option as ServerRole)}
    </button>
  );

  return (
    <div className="flex flex-wrap items-center gap-1.5">
      <span className="mr-1 text-xs font-medium uppercase tracking-wider text-slate-500">
        {label}
      </span>
      {pill('all', value === 'all')}
      {options.map((option) => pill(option, value === option))}
    </div>
  );
}

function DetailRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-4 border-b border-slate-200 py-2.5 last:border-b-0 dark:border-slate-800/80">
      <dt className="shrink-0 text-xs font-medium uppercase tracking-wider text-slate-500">
        {label}
      </dt>
      <dd className="min-w-0 text-right text-sm text-slate-800 dark:text-slate-200">{children}</dd>
    </div>
  );
}

function NodeDetailDrawer({
  node,
  servers,
  onClose,
  onSelect,
}: {
  node: ServerNode;
  servers: ServerNode[];
  onClose: () => void;
  onSelect: (node: ServerNode) => void;
}) {
  const chain = getParentChain(servers, node);
  const Icon = ROLE_ICON[node.role];

  return (
    <div className="fixed inset-0 z-50" role="dialog" aria-modal="true" aria-label={`${node.name} details`}>
      <div
        className="absolute inset-0 bg-slate-950/60 backdrop-blur-sm"
        onClick={onClose}
        aria-hidden="true"
      />
      <aside className="absolute right-0 top-0 flex h-full w-full max-w-md flex-col overflow-y-auto border-l border-slate-200 bg-white shadow-2xl dark:border-slate-800 dark:bg-slate-900">
        <div className="flex items-start justify-between gap-3 border-b border-slate-200 p-5 dark:border-slate-800">
          <div className="flex items-center gap-3">
            <div
              className={`flex h-10 w-10 items-center justify-center rounded-lg bg-slate-100 ring-1 ring-slate-200 dark:bg-slate-800 dark:ring-slate-700 ${ROLE_TONE[node.role]}`}
            >
              <Icon className="h-5 w-5" />
            </div>
            <div>
              <h2 className="font-mono text-base font-bold text-slate-900 dark:text-slate-100">
                {node.name}
              </h2>
              <p className="text-xs text-slate-500 dark:text-slate-400">{formatRole(node.role)}</p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close details"
            className="rounded-lg p-1.5 text-slate-500 transition hover:bg-slate-100 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <dl className="flex-1 px-5 py-2">
          <DetailRow label="Status">
            <span
              className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${STATUS_BADGE[node.status]}`}
            >
              <span className={`h-1.5 w-1.5 rounded-full ${STATUS_DOT[node.status]}`} />
              {node.status}
            </span>
          </DetailRow>
          <DetailRow label="Region">
            <span className="inline-flex items-center gap-1.5">
              <MapPin className="h-3.5 w-3.5 text-slate-500" />
              <span className="font-mono">{node.region}</span>
            </span>
          </DetailRow>
          <DetailRow label="Commit group">
            <span className="font-mono text-xs" title="Commit group (commit root ServerID)">
              {commitGroupOf(node)}
            </span>
          </DetailRow>
          <DetailRow label="Server ID">
            <span className="font-mono text-xs" title="Server ID (p4 -ztag info)">
              {node.serverId || node.id}
            </span>
          </DetailRow>
          <DetailRow label="Address">
            <span className="break-all font-mono text-xs">{node.address}</span>
          </DetailRow>
          <DetailRow label="Helix version">
            <span className="font-mono text-xs">{node.version}</span>
          </DetailRow>
          <DetailRow label="Parent chain">
            {chain.length === 0 ? (
              <span className="text-xs text-slate-500">Root (no parent)</span>
            ) : (
              <span className="flex flex-wrap justify-end gap-1">
                {chain.map((parent, index) => (
                  <span key={serverKey(parent)} className="inline-flex items-center gap-1">
                    {index > 0 && <span className="text-slate-400 dark:text-slate-600">→</span>}
                    <button
                      type="button"
                      onClick={() => onSelect(parent)}
                      className="rounded-md bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 transition hover:bg-slate-200 hover:text-slate-900 dark:bg-slate-800 dark:text-slate-300 dark:hover:bg-slate-700 dark:hover:text-slate-100"
                    >
                      {parent.name}
                    </button>
                  </span>
                ))}
              </span>
            )}
          </DetailRow>
          <DetailRow label="Replication lag">
            <span className="font-mono text-xs">{formatLag(node.replicationLagMs)}</span>
          </DetailRow>
          <DetailRow label="Active users">
            <span className="font-mono text-xs">{node.activeUsers}</span>
          </DetailRow>
          <DetailRow label="Uptime">
            <span className="font-mono text-xs">{formatUptime(node.uptimeSeconds)}</span>
          </DetailRow>
        </dl>
      </aside>
    </div>
  );
}

function KpiCard({
  label,
  value,
  detail,
  icon: Icon,
  iconTone,
}: {
  label: string;
  value: string;
  detail: string;
  icon: typeof Activity;
  iconTone: string;
}) {
  return (
    <div className="rounded-xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900/60 dark:shadow-none">
      <div className="flex items-center justify-between text-xs text-slate-500 dark:text-slate-400">
        <span>{label}</span>
        <Icon className={`h-4 w-4 ${iconTone}`} />
      </div>
      <div className="mt-2 text-2xl font-bold">{value}</div>
      <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">{detail}</p>
    </div>
  );
}

function TopologyView() {
  const [snapshot, setSnapshot] = useState<TopologySnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [regionFilter, setRegionFilter] = useState('all');
  const [roleFilter, setRoleFilter] = useState<ServerRole | 'all'>('all');
  // Selected commit groups (commit root `ServerID`s); empty = All groups.
  const [selectedGroups, setSelectedGroups] = useState<string[]>([]);
  const [selectedNode, setSelectedNode] = useState<ServerNode | null>(null);

  const loadTopology = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const res = await fetch('/api/v1/topology');
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const data: TopologySnapshot = await res.json();
      setSnapshot(data);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load topology');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadTopology();
  }, [loadTopology]);

  const regions = useMemo(
    () => (snapshot ? uniqueRegions(snapshot.servers) : []),
    [snapshot],
  );
  // Only render role filter pills for roles actually present in the topology.
  const roles = useMemo(
    () => (snapshot ? uniqueRoles(snapshot.servers) : []),
    [snapshot],
  );
  // Commit group pills (commit root `ServerID`s) discovered from the topology,
  // unified with the identifiers used by the Depots & Streams and Changelists
  // filter pills.
  const commitGroups = useMemo(
    () => (snapshot ? uniqueCommitServers(snapshot.servers) : []),
    [snapshot],
  );
  // Prune stale selections (a commit group that dropped out after a refresh)
  // from state so a stale choice cannot silently reactivate when it reappears.
  useEffect(() => {
    setSelectedGroups((current) => {
      const pruned = current.filter((group) => commitGroups.includes(group));
      return pruned.length === current.length ? current : pruned;
    });
  }, [commitGroups]);
  // A selected role that no longer exists after a refresh falls back to 'all'
  // so the topology never renders empty with no active pill visible.
  const activeRoleFilter = effectiveRoleFilter(roleFilter, roles);
  // Focus the forest on the selected commit groups before applying the
  // region/role filters, so identical server IDs in different groups never
  // bleed into each other's trees. Matching is strictly by the node's commit
  // group: a downstream server whose `serverId` happens to equal another
  // group's name must never pull that group's node into the view.
  const visibleServers = useMemo(
    () =>
      snapshot
        ? snapshot.servers.filter(
            (server) =>
              selectedGroups.length === 0 || selectedGroups.includes(commitGroupOf(server)),
          )
        : [],
    [snapshot, selectedGroups],
  );
  const forest = useMemo(
    () =>
      filterTopologyForest(visibleServers, {
        region: regionFilter,
        role: activeRoleFilter,
      }),
    [visibleServers, regionFilter, activeRoleFilter],
  );

  const handleRelabeled = useCallback(
    async (previousGroup: string, nextGroup: string) => {
      setSelectedGroups((current) =>
        current.map((group) => (group === previousGroup ? nextGroup : group)),
      );
      // Refresh the selected node's commit group too, so an open detail
      // drawer (or tree selection) never displays a stale label while the
      // topology reload is in flight.
      setSelectedNode((node) =>
        node && commitGroupOf(node) === previousGroup
          ? { ...node, commitGroup: nextGroup }
          : node,
      );
      await loadTopology();
    },
    [loadTopology],
  );

  return (
    <div className="space-y-8">
      <div className="flex items-center justify-between gap-3">
        {snapshot ? (
          <span className="rounded-md bg-slate-100 px-2.5 py-1 font-mono text-xs text-slate-600 ring-1 ring-slate-200 dark:bg-slate-800 dark:text-slate-300 dark:ring-slate-700/60">
            provider: {snapshot.provider} · MCP /mcp
          </span>
        ) : (
          <span />
        )}
        <button
          type="button"
          onClick={() => void loadTopology()}
          className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white transition hover:bg-indigo-500"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
          Refresh
        </button>
      </div>

      {error && (
        <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-700 dark:text-rose-200">
          Unable to load Perforce topology from{' '}
          <code className="font-mono">/api/v1/topology</code>: {error}
        </div>
      )}

      {snapshot && (
        <>
          <section className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-5">
            <KpiCard
              label="Cluster Health"
              value={`${snapshot.summary.healthyServers} / ${snapshot.summary.totalServers}`}
              detail={`${snapshot.summary.degradedServers} degraded · ${snapshot.summary.offlineServers} offline`}
              icon={Activity}
              iconTone="text-emerald-500 dark:text-emerald-400"
            />
            <KpiCard
              label="Commit Servers"
              value={String(snapshot.summary.commitServerCount)}
              detail={`${snapshot.groups.length} commit ${snapshot.groups.length === 1 ? 'environment' : 'environments'} detected`}
              icon={Database}
              iconTone="text-violet-500 dark:text-violet-400"
            />
            <KpiCard
              label="Active Users"
              value={snapshot.summary.totalActiveUsers.toLocaleString()}
              detail="Across all commit & edge nodes"
              icon={Users}
              iconTone="text-indigo-500 dark:text-indigo-400"
            />
            <KpiCard
              label="Active Commands"
              value={String(snapshot.summary.totalActiveCommands)}
              detail="In-flight p4 monitor tasks"
              icon={Terminal}
              iconTone="text-sky-500 dark:text-sky-400"
            />
            <KpiCard
              label="Peak Replication Lag"
              value={formatLag(snapshot.summary.maxReplicationLagMs)}
              detail="Highest commit → edge delta"
              icon={Cpu}
              iconTone="text-amber-500 dark:text-amber-400"
            />
          </section>

          <div className="flex flex-col gap-2">
            <FilterPills
              label="region"
              options={regions}
              value={regionFilter}
              onChange={setRegionFilter}
            />
            <FilterPills
              label="role"
              options={roles}
              value={activeRoleFilter}
              onChange={(value) => setRoleFilter(value as ServerRole | 'all')}
            />
            <CommitServerFilter
              servers={commitGroups}
              selected={selectedGroups}
              onChange={setSelectedGroups}
            />
          </div>

          {forest.length > 0 ? (
            forest.map((root) => (
              <CommitGroupTree
                key={serverKey(root.node)}
                root={root}
                selectedKey={selectedNode ? serverKey(selectedNode) : null}
                onSelect={setSelectedNode}
                onRelabeled={handleRelabeled}
              />
            ))
          ) : (
            <p className="text-sm text-slate-500">No servers match the current filters.</p>
          )}
        </>
      )}

      {selectedNode && (
        <NodeDetailDrawer
          node={selectedNode}
          servers={snapshot?.servers ?? []}
          onClose={() => setSelectedNode(null)}
          onSelect={setSelectedNode}
        />
      )}
    </div>
  );
}

export default function App() {
  const [tab, setTab] = useState<Tab>('topology');
  const { mode, setMode } = useTheme();

  return (
    <div className="min-h-screen bg-slate-50 text-slate-900 dark:bg-slate-950 dark:text-slate-100">
      <header className="border-b border-slate-200 bg-white/80 backdrop-blur dark:border-slate-800/80 dark:bg-slate-900/50">
        <div className="mx-auto max-w-7xl px-6 pt-4">
          <div className="flex items-center justify-between gap-3">
            <div className="flex min-w-0 items-center gap-3">
              <img
                src="/logo.svg"
                alt="p4hub logo"
                className="h-9 w-9 shrink-0 rounded-[14%] shadow-[0_0_16px_rgba(99,102,241,0.35)] ring-1 ring-indigo-500/30"
              />
              <div className="min-w-0">
                <h1 className="text-lg font-bold tracking-tight">p4hub</h1>
                <p className="truncate text-xs text-slate-500 dark:text-slate-400">
                  Perforce Topology & Health Control Plane
                </p>
              </div>
            </div>
            <ThemeToggle mode={mode} onChange={setMode} />
          </div>

          <nav aria-label="Primary" className="mt-4 flex gap-1">
            {TABS.map((item) => (
              <button
                key={item.id}
                type="button"
                onClick={() => setTab(item.id)}
                aria-current={tab === item.id ? 'page' : undefined}
                className={`rounded-t-lg px-4 py-2 text-sm font-medium transition ${
                  tab === item.id
                    ? 'border-b-2 border-indigo-500 bg-indigo-500/10 text-indigo-600 dark:text-indigo-300'
                    : 'border-b-2 border-transparent text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-200'
                }`}
              >
                {item.label}
              </button>
            ))}
          </nav>
        </div>
      </header>

      <main className="mx-auto max-w-7xl px-6 py-8">
        {tab === 'topology' && <TopologyView />}
        {tab === 'depots' && <DepotsStreamsView />}
        {tab === 'changes' && <ChangesView />}
        {tab === 'triggers' && <TriggersView />}
        {tab === 'protect' && <ProtectView />}
        {tab === 'license' && <LicenseView />}
        {tab === 'monitor' && <MonitorView />}
        {tab === 'upgrades' && <UpgradesView />}
        {tab === 'clients' && <ClientsView />}
        {tab === 'users' && <UsersView />}
        {tab === 'sizes' && <SizesView />}
        {tab === 'groups' && <GroupsView />}
        {tab === 'properties' && <PropertiesView />}
      </main>
    </div>
  );
}