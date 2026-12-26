import { HardDrive, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { DiskSpace, TopologySnapshot } from './types';
import {
  commitServerMatches,
  diskspaceMatchesQuery,
  formatBytes,
  primaryCommitServerId,
  uniqueCommitServers,
} from './utils';
import type { CommitServerIdentity } from './utils';

/**
 * Commit-server identity projection of a disk space entry. Mount points are
 * not unique across commit servers (and may be absent), so filter helpers
 * only ever see the `(commitGroup, serverId, commitServer)` identity, and
 * row keys include the row index.
 */
function diskspaceIdentity(entry: DiskSpace): CommitServerIdentity {
  return {
    commitServer: entry.commitServer,
    commitGroup: entry.commitGroup,
    serverId: entry.serverId,
  };
}

/** Formats an optional byte count, falling back to an em dash. */
function BytesCell({ bytes }: { bytes: number | null }) {
  if (bytes === null) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return <>{formatBytes(bytes)}</>;
}

function DiskspaceRow({ entry }: { entry: DiskSpace }) {
  const filesystemType = entry.filesystemType.trim();
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <HardDrive className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          {entry.mountPoint ?? (
            <span className="text-slate-400 dark:text-slate-500">—</span>
          )}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-500 dark:text-slate-400">
        {filesystemType || '—'}
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-500 dark:text-slate-400">
        <BytesCell bytes={entry.size} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-500 dark:text-slate-400">
        <BytesCell bytes={entry.used} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 font-mono text-xs text-slate-500 dark:text-slate-400">
        <BytesCell bytes={entry.avail} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {entry.usedPct === null ? (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        ) : (
          <span className="inline-flex rounded-full bg-sky-500/10 px-2.5 py-0.5 font-mono text-xs font-medium text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300">
            {entry.usedPct}%
          </span>
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={entry.commitServer} />
      </td>
    </tr>
  );
}

export default function DiskspaceView() {
  const [entries, setEntries] = useState<DiskSpace[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded disk space entries.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so servers with no reported
  // disk space are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/diskspace` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownDiskspaceServers, setKnownDiskspaceServers] = useState<string[]>([]);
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

  // `refresh=true` bypasses the server-side cache read (the disk space list is
  // cached like every other slow-moving view), so the Refresh button forces
  // a fresh `p4 -ztag diskspace` fan-out instead of replaying the cache.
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
        const res = await fetch(`/api/v1/diskspace${query ? `?${query}` : ''}`, {
          signal: controller.signal,
        });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as DiskSpace[];
        if (requestId !== requestIdRef.current) return;
        setEntries(data);
        if (!isFiltered) {
          setKnownDiskspaceServers(uniqueCommitServers(data.map(diskspaceIdentity)));
        }
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        setError(err instanceof Error ? err.message : 'Failed to load disk space');
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [isFiltered, selectedServers],
  );

  // Topology is fetched independently of the diskspace request: a network or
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

  // Commit server pills discovered from topology, unfiltered disk space
  // loads, and currently loaded disk space entries.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...entries.map(diskspaceIdentity),
        ...knownDiskspaceServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [entries, knownDiskspaceServers, topologyServers],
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
          commitServerMatches(diskspaceIdentity(entry), selectedServers) &&
          diskspaceMatchesQuery(entry, query),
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
            placeholder="Search mount point, type…"
            aria-label="Search disk space"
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
          Unable to load disk space from <code className="font-mono">/api/v1/diskspace</code>:{' '}
          {error}. Servers that refuse <code className="font-mono">p4 diskspace</code> (e.g.
          without <code className="font-mono">super</code>/<code className="font-mono">admin</code>{' '}
          privileges) are reported individually; a refusing server never hides the results of
          the others.
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading disk space…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Server Filesystem Disk Space
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {entries.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[56rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Mount Point</th>
                    <th scope="col" className="px-4 py-3 font-medium">Type</th>
                    <th scope="col" className="px-4 py-3 font-medium">Size</th>
                    <th scope="col" className="px-4 py-3 font-medium">Used</th>
                    <th scope="col" className="px-4 py-3 font-medium">Available</th>
                    <th scope="col" className="px-4 py-3 font-medium">Used %</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((entry, index) => (
                    // Mount points are not unique across commit servers (and
                    // may be absent), so the row key includes the row index.
                    <DiskspaceRow
                      key={`${entry.commitServer}:${entry.mountPoint ?? entry.filesystemType}:${index}`}
                      entry={entry}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {entries.length === 0
                ? 'No disk space reported. p4 diskspace may require super access; servers that refuse it contribute nothing here.'
                : 'No disk space entries match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}