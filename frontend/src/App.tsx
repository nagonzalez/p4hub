import {
  Activity,
  ArrowLeftRight,
  Cpu,
  Database,
  Hammer,
  MapPin,
  RefreshCw,
  Server,
  Terminal,
  Users,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import DepotsStreamsView from './DepotsStreamsView';
import type { HealthStatus, ServerNode, ServerRole, TopologySnapshot } from './types';
import { formatLag, formatRole, formatUptime } from './utils';
import {
  countDescendants,
  filterTopologyForest,
  getParentChain,
  uniqueRegions,
  type TopologyTreeNode,
} from './topologyTree';

const STATUS_BADGE: Record<HealthStatus, string> = {
  healthy: 'bg-emerald-500/15 text-emerald-300 ring-1 ring-emerald-500/30',
  degraded: 'bg-amber-500/15 text-amber-300 ring-1 ring-amber-500/30',
  offline: 'bg-rose-500/15 text-rose-300 ring-1 ring-rose-500/30',
};

type Tab = 'topology' | 'depots';

const TABS: { id: Tab; label: string }[] = [
  { id: 'topology', label: 'Topology' },
  { id: 'depots', label: 'Depots & Streams' },
];

const ROLES: ServerRole[] = [
  'commit-server',
  'edge-server',
  'forwarding-replica',
  'build-replica',
];

const ROLE_ICON: Record<ServerRole, typeof Server> = {
  'commit-server': Database,
  'edge-server': Server,
  'forwarding-replica': ArrowLeftRight,
  'build-replica': Hammer,
};

const ROLE_TONE: Record<ServerRole, string> = {
  'commit-server': 'text-violet-400',
  'edge-server': 'text-indigo-400',
  'forwarding-replica': 'text-sky-400',
  'build-replica': 'text-amber-400',
};

const STATUS_DOT: Record<HealthStatus, string> = {
  healthy: 'bg-emerald-400',
  degraded: 'bg-amber-400',
  offline: 'bg-rose-400',
};

function TreeConnector({ children }: { children: React.ReactNode }) {
  return (
    <li className="relative before:pointer-events-none before:absolute before:-left-5 before:top-[1.1rem] before:w-5 before:bg-slate-700/60 before:h-px">
      {children}
    </li>
  );
}

function TreeNodeView({
  treeNode,
  selectedId,
  onSelect,
  isChild = false,
}: {
  treeNode: TopologyTreeNode;
  selectedId: string | null;
  onSelect: (node: ServerNode) => void;
  isChild?: boolean;
}) {
  const { node, children } = treeNode;
  const Icon = ROLE_ICON[node.role];
  const isSelected = selectedId === node.id;

  const button = (
    <button
      type="button"
      onClick={() => onSelect(node)}
      aria-pressed={isSelected}
      title={`Inspect ${node.name}`}
      className={`group flex w-full items-center gap-3 rounded-lg border px-3.5 py-2.5 text-left transition ${
        isSelected
          ? 'border-indigo-500/50 bg-indigo-500/10 ring-1 ring-indigo-500/30'
          : 'border-slate-800 bg-slate-900/70 hover:border-slate-600'
      }`}
    >
      <Icon className={`h-4 w-4 shrink-0 ${ROLE_TONE[node.role]}`} />
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-2">
          <span className="truncate font-mono text-sm font-semibold text-slate-100">{node.name}</span>
          <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${STATUS_DOT[node.status]}`} />
        </span>
        <span className="mt-0.5 block truncate text-xs text-slate-400">
          {formatRole(node.role)} · <span className="font-mono">{node.region}</span>
        </span>
      </span>
      <span className="shrink-0 font-mono text-[11px] text-slate-500">{formatLag(node.replicationLagMs)}</span>
    </button>
  );

  if (!isChild) return button;

  return (
    <TreeConnector>
      {button}
      {children.length > 0 && (
        <ul className="ml-4 space-y-2 border-l border-slate-700/60 pl-5">
          {children.map((child) => (
            <TreeNodeView
              key={child.node.id}
              treeNode={child}
              selectedId={selectedId}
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
  selectedId,
  onSelect,
}: {
  root: TopologyTreeNode;
  selectedId: string | null;
  onSelect: (node: ServerNode) => void;
}) {
  const descendantCount = countDescendants(root);
  return (
    <section className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
      <div className="mb-4 flex flex-wrap items-center gap-3">
        <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-400">
          Commit Group · {root.node.name}
        </h2>
        <span className="rounded-full bg-slate-800 px-2.5 py-0.5 text-xs text-slate-400">
          {descendantCount} downstream {descendantCount === 1 ? 'server' : 'servers'}
        </span>
      </div>
      <ul className="space-y-2">
        <TreeNodeView treeNode={root} selectedId={selectedId} onSelect={onSelect} />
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
          ? 'bg-indigo-500/20 text-indigo-300 ring-1 ring-indigo-500/40'
          : 'bg-slate-800/80 text-slate-400 hover:text-slate-200'
      }`}
    >
      {option === 'all' ? `All ${label}` : formatRole(option as ServerRole)}
    </button>
  );

  return (
    <div className="flex flex-wrap items-center gap-1.5">
      <span className="mr-1 text-xs font-medium uppercase tracking-wider text-slate-500">{label}</span>
      {pill('all', value === 'all')}
      {options.map((option) => pill(option, value === option))}
    </div>
  );
}

function DetailRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-4 border-b border-slate-800/80 py-2.5 last:border-b-0">
      <dt className="shrink-0 text-xs font-medium uppercase tracking-wider text-slate-500">{label}</dt>
      <dd className="min-w-0 text-right text-sm text-slate-200">{children}</dd>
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
      <div className="absolute inset-0 bg-slate-950/60 backdrop-blur-sm" onClick={onClose} aria-hidden="true" />
      <aside className="absolute right-0 top-0 flex h-full w-full max-w-md flex-col overflow-y-auto border-l border-slate-800 bg-slate-900 shadow-2xl">
        <div className="flex items-start justify-between gap-3 border-b border-slate-800 p-5">
          <div className="flex items-center gap-3">
            <div className={`flex h-10 w-10 items-center justify-center rounded-lg bg-slate-800 ring-1 ring-slate-700 ${ROLE_TONE[node.role]}`}>
              <Icon className="h-5 w-5" />
            </div>
            <div>
              <h2 className="font-mono text-base font-bold text-slate-100">{node.name}</h2>
              <p className="text-xs text-slate-400">{formatRole(node.role)}</p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close details"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-800 hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <dl className="flex-1 px-5 py-2">
          <DetailRow label="Status">
            <span className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${STATUS_BADGE[node.status]}`}>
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
                  <span key={parent.id} className="inline-flex items-center gap-1">
                    {index > 0 && <span className="text-slate-600">→</span>}
                    <button
                      type="button"
                      onClick={() => onSelect(parent)}
                      className="rounded-md bg-slate-800 px-2 py-0.5 font-mono text-xs text-slate-300 transition hover:bg-slate-700 hover:text-slate-100"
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

function TopologyView() {
  const [snapshot, setSnapshot] = useState<TopologySnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [regionFilter, setRegionFilter] = useState('all');
  const [roleFilter, setRoleFilter] = useState<ServerRole | 'all'>('all');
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
  const forest = useMemo(
    () =>
      snapshot
        ? filterTopologyForest(snapshot.servers, { region: regionFilter, role: roleFilter })
        : [],
    [snapshot, regionFilter, roleFilter],
  );

  return (
    <div className="space-y-8">
      <div className="flex items-center justify-between gap-3">
        {snapshot ? (
          <span className="rounded-md bg-slate-800 px-2.5 py-1 font-mono text-xs text-slate-300">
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
        <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-200">
          Unable to load Perforce topology from <code className="font-mono">/api/v1/topology</code>: {error}
        </div>
      )}

      {snapshot && (
        <>
          <section className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-5">
            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-5">
              <div className="flex items-center justify-between text-xs text-slate-400">
                <span>Cluster Health</span>
                <Activity className="h-4 w-4 text-emerald-400" />
              </div>
              <div className="mt-2 text-2xl font-bold">
                {snapshot.summary.healthyServers} / {snapshot.summary.totalServers}
              </div>
              <p className="mt-1 text-xs text-slate-400">
                {snapshot.summary.degradedServers} degraded · {snapshot.summary.offlineServers} offline
              </p>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-5">
              <div className="flex items-center justify-between text-xs text-slate-400">
                <span>Commit Servers</span>
                <Database className="h-4 w-4 text-violet-400" />
              </div>
              <div className="mt-2 text-2xl font-bold">
                {snapshot.summary.commitServerCount}
              </div>
              <p className="mt-1 text-xs text-slate-400">
                {snapshot.groups.length} commit {snapshot.groups.length === 1 ? 'environment' : 'environments'} detected
              </p>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-5">
              <div className="flex items-center justify-between text-xs text-slate-400">
                <span>Active Users</span>
                <Users className="h-4 w-4 text-indigo-400" />
              </div>
              <div className="mt-2 text-2xl font-bold">{snapshot.summary.totalActiveUsers.toLocaleString()}</div>
              <p className="mt-1 text-xs text-slate-400">Across all commit & edge nodes</p>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-5">
              <div className="flex items-center justify-between text-xs text-slate-400">
                <span>Active Commands</span>
                <Terminal className="h-4 w-4 text-sky-400" />
              </div>
              <div className="mt-2 text-2xl font-bold">{snapshot.summary.totalActiveCommands}</div>
              <p className="mt-1 text-xs text-slate-400">In-flight p4 monitor tasks</p>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-5">
              <div className="flex items-center justify-between text-xs text-slate-400">
                <span>Peak Replication Lag</span>
                <Cpu className="h-4 w-4 text-amber-400" />
              </div>
              <div className="mt-2 text-2xl font-bold">{formatLag(snapshot.summary.maxReplicationLagMs)}</div>
              <p className="mt-1 text-xs text-slate-400">Highest commit → edge delta</p>
            </div>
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
              options={ROLES}
              value={roleFilter}
              onChange={(value) => setRoleFilter(value as ServerRole | 'all')}
            />
          </div>

          {forest.length > 0 ? (
            forest.map((root) => (
              <CommitGroupTree
                key={root.node.id}
                root={root}
                selectedId={selectedNode?.id ?? null}
                onSelect={setSelectedNode}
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

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      <header className="border-b border-slate-800/80 bg-slate-900/50 backdrop-blur">
        <div className="mx-auto max-w-7xl px-6 pt-4">
          <div className="flex items-center gap-3">
            <img
              src="/logo.svg"
              alt="p4hub logo"
              className="h-9 w-9 rounded-[14%] shadow-[0_0_16px_rgba(99,102,241,0.35)] ring-1 ring-indigo-500/30"
            />
            <div>
              <h1 className="text-lg font-bold tracking-tight">p4hub</h1>
              <p className="text-xs text-slate-400">Perforce Topology & Health Control Plane</p>
            </div>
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
                    ? 'border-b-2 border-indigo-500 bg-indigo-500/10 text-indigo-300'
                    : 'border-b-2 border-transparent text-slate-400 hover:text-slate-200'
                }`}
              >
                {item.label}
              </button>
            ))}
          </nav>
        </div>
      </header>

      <main className="mx-auto max-w-7xl px-6 py-8">
        {tab === 'topology' ? <TopologyView /> : <DepotsStreamsView />}
      </main>
    </div>
  );
}