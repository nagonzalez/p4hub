import type {
  Changelist,
  ClientWorkspace,
  License,
  MonitorProcess,
  P4Group,
  P4User,
  PathSize,
  ProtectEntry,
  ProtectMatch,
  ServerRole,
  Stream,
  Trigger,
  UpgradeStep,
} from './types';

export function formatUptime(seconds: number): string {
  if (seconds <= 0) return '0m';
  const days = Math.floor(seconds / 86_400);
  const hours = Math.floor((seconds % 86_400) / 3_600);
  if (days > 0) return `${days}d ${hours}h`;
  const mins = Math.floor((seconds % 3_600) / 60);
  return hours > 0 ? `${hours}h ${mins}m` : `${mins}m`;
}

export function formatLag(ms: number): string {
  if (ms === 0) return '0 ms';
  if (ms >= 1000) return `${(ms / 1000).toFixed(2)} s`;
  return `${ms} ms`;
}

/** Formats unix epoch seconds (as reported by `p4 -ztag` timestamps) as a short date. */
export function formatEpoch(seconds: number): string {
  return new Date(seconds * 1000).toLocaleDateString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
  });
}

/** Formats unix epoch seconds as a compact date + time for changelist tables. */
export function formatTimestamp(seconds: number): string {
  return new Date(seconds * 1000).toLocaleString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

/** Formats a byte count into a compact human-readable size (B, KiB, MiB, GiB, TiB). */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return unit === 0 ? `${Math.round(value)} B` : `${value.toFixed(1)} ${units[unit]}`;
}

/** Case-insensitive search across path size rows (path, commit server, error). */
export function sizeMatchesQuery(entry: PathSize, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    entry.path.toLowerCase().includes(needle) ||
    entry.commitServer.toLowerCase().includes(needle) ||
    entry.commitGroup.toLowerCase().includes(needle) ||
    (entry.error?.toLowerCase().includes(needle) ?? false)
  );
}

/** Case-insensitive changelist search across CL number, user, client, path, and description. */
export function changeMatchesQuery(change: Changelist, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    String(change.change).includes(needle) ||
    change.status.toLowerCase().includes(needle) ||
    change.user.toLowerCase().includes(needle) ||
    change.client.toLowerCase().includes(needle) ||
    (change.path?.toLowerCase().includes(needle) ?? false) ||
    change.description.toLowerCase().includes(needle)
  );
}

/** Case-insensitive trigger search across name, type, path, command, and the raw spec line. */
export function triggerMatchesQuery(trigger: Trigger, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    trigger.name.toLowerCase().includes(needle) ||
    trigger.triggerType.toLowerCase().includes(needle) ||
    trigger.path.toLowerCase().includes(needle) ||
    trigger.command.toLowerCase().includes(needle) ||
    trigger.raw.toLowerCase().includes(needle)
  );
}

/** Case-insensitive search across a `p4 protect -o` entry's fields. */
export function protectEntryMatchesQuery(entry: ProtectEntry, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    String(entry.index).includes(needle) ||
    entry.access.toLowerCase().includes(needle) ||
    entry.kind.toLowerCase().includes(needle) ||
    entry.name.toLowerCase().includes(needle) ||
    entry.host.toLowerCase().includes(needle) ||
    entry.path.toLowerCase().includes(needle) ||
    entry.raw.toLowerCase().includes(needle)
  );
}

const PROTECT_ACCESS_BADGE: Record<string, string> = {
  super:
    'bg-rose-500/10 text-rose-700 ring-1 ring-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300',
  admin:
    'bg-amber-500/10 text-amber-700 ring-1 ring-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300',
  write:
    'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300',
  open:
    'bg-sky-500/10 text-sky-700 ring-1 ring-sky-500/30 dark:bg-sky-500/15 dark:text-sky-300',
  read:
    'bg-indigo-500/10 text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/15 dark:text-indigo-300',
  list:
    'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300',
};

const PROTECT_ACCESS_BADGE_FALLBACK =
  'bg-slate-500/10 text-slate-600 ring-1 ring-slate-500/30 dark:bg-slate-500/15 dark:text-slate-300';

/**
 * Badge classes for a `p4 protects` / `p4 protect -o` access token. A
 * leading `=` is stripped so `=open` reuses the `open` palette; unknown
 * tokens fall back to the neutral palette.
 */
export function protectAccessBadge(access: string): string {
  const normalized = access.trim().toLowerCase().replace(/^=/, '');
  return PROTECT_ACCESS_BADGE[normalized] ?? PROTECT_ACCESS_BADGE_FALLBACK;
}

/** Case-insensitive search across an effective `p4 -ztag protects` match. */
export function protectMatchMatchesQuery(entry: ProtectMatch, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    entry.access.toLowerCase().includes(needle) ||
    entry.entity.toLowerCase().includes(needle) ||
    entry.name.toLowerCase().includes(needle) ||
    entry.host.toLowerCase().includes(needle) ||
    entry.path.toLowerCase().includes(needle) ||
    entry.commitServer.toLowerCase().includes(needle) ||
    entry.commitGroup.toLowerCase().includes(needle) ||
    (entry.error?.toLowerCase().includes(needle) ?? false)
  );
}

/** Case-insensitive license search across the merged `license -o` spec and
 * `license -u` usage fields (license name, customer, application, platform,
 * IP address, expirations, capabilities, and usage/limit counts). */
export function licenseMatchesQuery(license: License, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  const text = [
    license.license,
    license.customer,
    license.application,
    license.platform,
    license.ipAddress,
    license.licenseExpires,
    license.supportExpires,
    license.licenseTimeRemaining,
    license.users,
    license.clients,
    license.files,
    license.isLicensed === null ? null : String(license.isLicensed),
    license.userCount === null ? null : String(license.userCount),
    license.userLimit === null ? null : String(license.userLimit),
    license.clientCount === null ? null : String(license.clientCount),
    license.clientLimit === null ? null : String(license.clientLimit),
    license.fileCount === null ? null : String(license.fileCount),
    license.fileLimit === null ? null : String(license.fileLimit),
    license.repoCount === null ? null : String(license.repoCount),
    license.repoLimit === null ? null : String(license.repoLimit),
    ...license.capabilities,
  ]
    .filter((value): value is string => value !== null && value !== '')
    .join('\u0000')
    .toLowerCase();
  return text.includes(needle);
}

/** Case-insensitive monitor search across PID, status, user, elapsed time, program, and args. */
export function monitorMatchesQuery(monitor: MonitorProcess, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    String(monitor.id).includes(needle) ||
    monitor.status.toLowerCase().includes(needle) ||
    monitor.user.toLowerCase().includes(needle) ||
    (monitor.time?.toLowerCase().includes(needle) ?? false) ||
    monitor.prog.toLowerCase().includes(needle) ||
    (monitor.args?.toLowerCase().includes(needle) ?? false)
  );
}

/** Case-insensitive upgrade step search across step name and state. */
export function upgradeMatchesQuery(step: UpgradeStep, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    step.upgrade.toLowerCase().includes(needle) ||
    step.state.toLowerCase().includes(needle)
  );
}

/** Case-insensitive user search across name, email, full name, type, and auth method. */
export function userMatchesQuery(user: P4User, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    user.user.toLowerCase().includes(needle) ||
    (user.email?.toLowerCase().includes(needle) ?? false) ||
    (user.fullName?.toLowerCase().includes(needle) ?? false) ||
    (user.userType?.toLowerCase().includes(needle) ?? false) ||
    (user.authMethod?.toLowerCase().includes(needle) ?? false)
  );
}

/** Case-insensitive client workspace search across name, owner, host, root, stream, and description. */
export function clientMatchesQuery(client: ClientWorkspace, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    client.client.toLowerCase().includes(needle) ||
    client.owner.toLowerCase().includes(needle) ||
    (client.host?.toLowerCase().includes(needle) ?? false) ||
    (client.root?.toLowerCase().includes(needle) ?? false) ||
    (client.stream?.toLowerCase().includes(needle) ?? false) ||
    client.description.toLowerCase().includes(needle)
  );
}

/** Case-insensitive group search across the group name and the optional user tag. */
export function groupMatchesQuery(group: P4Group, query: string): boolean {
  if (!query) return true;
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  return (
    group.group.toLowerCase().includes(needle) ||
    (group.user?.toLowerCase().includes(needle) ?? false)
  );
}

/**
 * A p4 entity or server that carries commit-server identity fields. All
 * fields are optional so topology `ServerNode`s (which identify themselves via
 * `id`/`commitGroup`/`serverId`) and API entities (which carry `commitServer`)
 * can share the same filter helpers.
 */
export interface CommitServerIdentity {
  /** `ServerID` of the commit server the entity lives on. */
  commitServer?: string;
  /** Commit group (commit root `ServerID`) the entity belongs to. */
  commitGroup?: string;
  /** `ServerID` of the commit server the entity belongs to. */
  serverId?: string;
  /** Node identifier used by topology `ServerNode`s as a last-resort identity. */
  id?: string;
}

/**
 * Every distinct commit-server identity of an entity (commit group, server
 * ID, commit server), trimmed and de-duplicated. Empty and whitespace-only
 * values are ignored.
 */
export function commitServerIdentities(item: CommitServerIdentity): string[] {
  const seen = new Set<string>();
  for (const value of [item.commitGroup, item.serverId, item.commitServer, item.id]) {
    const trimmed = (value ?? '').trim();
    if (trimmed !== '') seen.add(trimmed);
  }
  return [...seen];
}

/**
 * Primary display identifier for commit-server filter pills: the commit group
 * (commit root `ServerID`, e.g. `p4-commit-01`), falling back to the server
 * ID and then the commit server. Using one identifier everywhere keeps the
 * Topology, Depots & Streams, and Changelists filter pills unified.
 */
export function primaryCommitServerId(item: CommitServerIdentity): string {
  for (const value of [item.commitGroup, item.serverId, item.commitServer, item.id]) {
    const trimmed = (value ?? '').trim();
    if (trimmed !== '') return trimmed;
  }
  return '';
}

/**
 * Collects the unique, sorted primary commit-server identifiers present in a
 * list of entities (depots, streams, changelists, ...), used to build dynamic
 * commit-server filter options from loaded data. Empty and whitespace-only
 * IDs are ignored so the selector never renders a blank, unlabeled pill.
 */
export function uniqueCommitServers<T extends CommitServerIdentity>(
  items: readonly T[],
): string[] {
  return [
    ...new Set(
      items
        .map(primaryCommitServerId)
        .filter((commitServer) => commitServer !== ''),
    ),
  ].sort((a, b) => a.localeCompare(b));
}

/**
 * Whether an entity passes a multi-commit-server selection.
 *
 * An empty selection is the `All` pill and matches every entity; otherwise
 * the entity must belong to one of the selected servers. Matching considers
 * every identity of the entity (commit group, server ID, commit server) and
 * trims values on both sides, so pills built from commit groups also match
 * rows keyed by server ID even with stray whitespace.
 */
export function commitServerMatches(
  item: CommitServerIdentity,
  selected: readonly string[],
): boolean {
  if (selected.length === 0) return true;
  // Trim the selected entries too, so pills carrying stray whitespace still
  // match the trimmed entity identities.
  const selectedTrimmed = selected.map((entry) => entry.trim());
  return commitServerIdentities(item).some((identity) => selectedTrimmed.includes(identity));
}

/** Human-readable label for every official Helix Core server/service role. */
export function formatRole(role: ServerRole): string {
  switch (role) {
    case 'standard':
      return 'Standard Server';
    case 'commit-server':
      return 'Commit Server';
    case 'edge-server':
      return 'Edge Server';
    case 'forwarding-replica':
      return 'Forwarding Replica';
    case 'replica':
      return 'Replica';
    case 'build-server':
      return 'Build Server';
    case 'standby':
      return 'Standby';
    case 'forwarding-standby':
      return 'Forwarding Standby';
    case 'depot-master':
      return 'Depot Master';
    case 'depot-standby':
      return 'Depot Standby';
    case 'workspace-server':
      return 'Workspace Server';
    case 'p4auth':
      return 'P4AUTH Server';
    case 'p4change':
      return 'P4CHANGE Server';
    case 'proxy':
      return 'Proxy';
    case 'broker':
      return 'Broker';
  }
}

export type StreamKind = 'mainline' | 'development' | 'release' | 'group';

/**
 * Classifies a stream into a hierarchy badge from its path segments.
 *
 * Conventional Helix Core naming puts the stream role right below the depot
 * (e.g. `//game/main`, `//game/dev`, `//game/rel/r2025.2`); anything else is a
 * group/unclassified stream.
 */
export function streamKind(stream: Stream): StreamKind {
  const segments = stream.stream.toLowerCase().split('/').filter(Boolean).slice(1);
  const role = segments[0] ?? '';
  if (role === 'main') return 'mainline';
  if (role.startsWith('dev')) return 'development';
  if (role.startsWith('rel')) return 'release';
  return 'group';
}
