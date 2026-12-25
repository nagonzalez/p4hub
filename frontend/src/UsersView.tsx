import { RefreshCw, Search, Users } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { P4User, TopologySnapshot } from './types';
import {
  commitServerMatches,
  formatTimestamp,
  primaryCommitServerId,
  uniqueCommitServers,
  userMatchesQuery,
} from './utils';

/** Badge tone for a Perforce user type (`regular`, `service`, `monitor`, ...). */
const USER_TYPE_BADGE: Record<string, string> = {
  regular:
    'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300',
  service:
    'bg-indigo-500/10 text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/15 dark:text-indigo-300',
  monitor:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  labeled:
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  ldapproject:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  project:
    'bg-teal-500/10 text-teal-700 ring-1 ring-teal-500/30 dark:bg-teal-500/15 dark:text-teal-300',
};

const USER_TYPE_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

/** Badge tone for a Perforce authentication method (`perforce`, `ldap`, ...). */
const AUTH_BADGE: Record<string, string> = {
  perforce:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  ldap: 'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  winid:
    'bg-violet-500/10 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300',
  sso: 'bg-indigo-500/10 text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/15 dark:text-indigo-300',
  none: 'bg-rose-500/10 text-rose-700 ring-1 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300',
};

const AUTH_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

function userTone(badge: Record<string, string>, fallback: string, value: string | null): string {
  const key = value?.trim().toLowerCase() ?? '';
  return badge[key] ?? fallback;
}

/** Renders an optional field, falling back to an em-dash like the other views. */
function OptionalCell({ value, mono = false }: { value: string | null; mono?: boolean }) {
  if (!value) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  return (
    <span className={mono ? 'font-mono text-xs text-slate-600 dark:text-slate-300' : undefined}>
      {value}
    </span>
  );
}

function UserRow({ user }: { user: P4User }) {
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
          <Users className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          {user.user}
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={user.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {user.userType ? (
          <span
            className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${userTone(USER_TYPE_BADGE, USER_TYPE_BADGE_FALLBACK, user.userType)}`}
          >
            {user.userType}
          </span>
        ) : (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {user.authMethod ? (
          <span
            className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium ${userTone(AUTH_BADGE, AUTH_BADGE_FALLBACK, user.authMethod)}`}
          >
            {user.authMethod}
          </span>
        ) : (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        <OptionalCell value={user.email} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        <OptionalCell value={user.fullName} />
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-xs text-slate-500 dark:text-slate-400">
        {user.access !== null ? (
          formatTimestamp(user.access)
        ) : (
          <span className="text-slate-400 dark:text-slate-500">—</span>
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-right font-mono text-xs text-slate-500 dark:text-slate-400">
        {user.accessCount !== null ? user.accessCount.toLocaleString() : '—'}
      </td>
    </tr>
  );
}

export default function UsersView() {
  const [users, setUsers] = useState<P4User[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from the
  // topology plus the loaded users.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);
  // Commit server IDs reported by the topology so quieter servers with no
  // users are still selectable.
  const [topologyServers, setTopologyServers] = useState<string[]>([]);
  // Commit server IDs discovered from unfiltered `/api/v1/users` loads so
  // selecting a single pill never collapses the other options if
  // `/api/v1/topology` fails or resolves slowly.
  const [knownUserServers, setKnownUserServers] = useState<string[]>([]);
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

  // Builds the `/api/v1/users` request URL with a proper `?`-delimited query
  // string (never a bare `&commitGroup=...` suffix) so filtered requests are
  // always valid paths. `refresh=true` bypasses the backend cache on explicit
  // user-triggered refreshes.
  const buildUsersUrl = useCallback(
    (refresh: boolean) => {
      const params = new URLSearchParams();
      if (isFiltered) {
        params.set('commitGroup', selectedServers.join(','));
      }
      if (refresh) {
        params.set('refresh', 'true');
      }
      const query = params.toString();
      return `/api/v1/users${query ? `?${query}` : ''}`;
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
        const res = await fetch(buildUsersUrl(refresh), { signal: controller.signal });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = (await res.json()) as P4User[];
        if (requestId !== requestIdRef.current) return;
        setUsers(data);
        if (!isFiltered) {
          setKnownUserServers(uniqueCommitServers(data));
        }
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        setError(err instanceof Error ? err.message : 'Failed to load users');
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [buildUsersUrl, isFiltered],
  );

  // Topology is fetched independently of the users request: a network or JSON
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

  // Commit server pills discovered from topology, unfiltered user loads, and
  // currently loaded users.
  const commitServerOptions = useMemo(
    () =>
      uniqueCommitServers([
        ...users,
        ...knownUserServers.map((commitServer) => ({ commitServer })),
        ...topologyServers.map((commitServer) => ({ commitServer })),
      ]),
    [users, knownUserServers, topologyServers],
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
      users.filter(
        (user) => commitServerMatches(user, selectedServers) && userMatchesQuery(user, query),
      ),
    [users, selectedServers, query],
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
            placeholder="Search user, email, name, type…"
            aria-label="Search Perforce users"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <button
          type="button"
          onClick={() => {
            // Explicit user refresh must bypass the backend cache TTL.
            void load(true);
            void loadTopology();
          }}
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
        <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-700 dark:text-rose-200">
          Unable to load Perforce users from <code className="font-mono">/api/v1/users</code>:{' '}
          {error}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading users…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Perforce Users
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {users.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[56rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">User</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Type</th>
                    <th scope="col" className="px-4 py-3 font-medium">Auth</th>
                    <th scope="col" className="px-4 py-3 font-medium">Email</th>
                    <th scope="col" className="px-4 py-3 font-medium">Full Name</th>
                    <th scope="col" className="px-4 py-3 font-medium">Last Access</th>
                    <th scope="col" className="px-4 py-3 text-right font-medium">Access Count</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((user) => (
                    <UserRow key={`${user.commitServer}:${user.user}`} user={user} />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="space-y-1">
              <p className="text-sm text-slate-500 dark:text-slate-400">
                {users.length === 0
                  ? 'No Perforce users found.'
                  : 'No users match the current search or commit server filter.'}
              </p>
              {users.length === 0 && (
                <p className="text-xs text-slate-400 dark:text-slate-500">
                  Some commit servers may restrict <code className="font-mono">p4 users</code> to
                  super/admin users; those servers are skipped without affecting the others.
                </p>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}