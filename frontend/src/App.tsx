import { Activity, Cpu, Database, RefreshCw, Server, Terminal, Users } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import DepotsStreamsView from './DepotsStreamsView';
import type {
  CommitServerGroup,
  HealthStatus,
  ServerNode,
  TopologySnapshot,
} from './types';
import { formatLag, formatRole, formatUptime } from './utils';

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

function MetricBar({ label, value }: { label: string; value: number }) {
  const tone =
    value >= 80 ? 'bg-amber-400' : value >= 65 ? 'bg-sky-400' : 'bg-emerald-400';
  return (
    <div className="space-y-1">
      <div className="flex justify-between text-xs text-slate-400">
        <span>{label}</span>
        <span className="font-mono text-slate-200">{value.toFixed(1)}%</span>
      </div>
      <div className="h-1.5 w-full overflow-hidden rounded-full bg-slate-800">
        <div className={`h-full rounded-full ${tone}`} style={{ width: `${Math.min(value, 100)}%` }} />
      </div>
    </div>
  );
}

function ServerCard({ node, highlight = false }: { node: ServerNode; highlight?: boolean }) {
  return (
    <div
      className={`rounded-xl border bg-slate-900/70 p-5 shadow-lg transition hover:border-slate-700 ${
        highlight ? 'border-indigo-500/40 ring-1 ring-indigo-500/20' : 'border-slate-800'
      }`}
    >
      <div className="flex items-start justify-between gap-3">
        <div>
          <div className="flex items-center gap-2">
            <Server className="h-4 w-4 text-indigo-400" />
            <h3 className="font-semibold text-slate-100">{node.name}</h3>
          </div>
          <p className="mt-1 text-xs text-slate-400">
            {formatRole(node.role)} · <span className="font-mono">{node.region}</span>
          </p>
        </div>
        <span className={`rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${STATUS_BADGE[node.status]}`}>
          {node.status}
        </span>
      </div>

      <p className="mt-3 truncate font-mono text-xs text-slate-500" title={node.address}>
        {node.address}
      </p>

      <div className="mt-4 grid grid-cols-3 gap-2 rounded-lg bg-slate-950/60 p-3 text-center">
        <div>
          <div className="text-[11px] text-slate-400">Lag</div>
          <div className={`font-mono text-sm font-semibold ${node.replicationLagMs >= 1000 ? 'text-amber-300' : 'text-slate-100'}`}>
            {formatLag(node.replicationLagMs)}
          </div>
        </div>
        <div>
          <div className="text-[11px] text-slate-400">Users</div>
          <div className="font-mono text-sm font-semibold text-slate-100">{node.activeUsers}</div>
        </div>
        <div>
          <div className="text-[11px] text-slate-400">Uptime</div>
          <div className="font-mono text-sm font-semibold text-slate-100">{formatUptime(node.uptimeSeconds)}</div>
        </div>
      </div>

      <div className="mt-4 space-y-2.5">
        <MetricBar label="CPU" value={node.cpuPercent} />
        <MetricBar label="Memory" value={node.memoryPercent} />
      </div>
    </div>
  );
}

function CommitGroupSection({ group }: { group: CommitServerGroup }) {
  return (
    <section className="space-y-4">
      <div className="flex items-center gap-3">
        <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-400">
          Commit Group · {group.commitServer.name}
        </h2>
        <span className="rounded-full bg-slate-800 px-2.5 py-0.5 text-xs text-slate-400">
          {group.memberCount} downstream {group.memberCount === 1 ? 'server' : 'servers'}
        </span>
      </div>
      <div className="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
        <ServerCard node={group.commitServer} highlight />
        {group.members.map((member) => (
          <ServerCard key={member.id} node={member} />
        ))}
      </div>
    </section>
  );
}

function TopologyView() {
  const [snapshot, setSnapshot] = useState<TopologySnapshot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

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

          {snapshot.groups.length > 0 ? (
            snapshot.groups.map((group) => (
              <CommitGroupSection key={group.commitServer.id} group={group} />
            ))
          ) : (
            <section className="space-y-4">
              <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-400">
                Servers
              </h2>
              <div className="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
                {snapshot.servers.map((node) => (
                  <ServerCard key={node.id} node={node} />
                ))}
              </div>
            </section>
          )}
        </>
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
            <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-indigo-500/20 text-indigo-400 ring-1 ring-indigo-500/30">
              <Database className="h-5 w-5" />
            </div>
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