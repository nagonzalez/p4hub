import type { Changelist, ServerRole, Stream } from './types';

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

/**
 * Collects the unique, sorted commit server IDs present in a list of entities
 * (depots, streams, changelists, ...), used to build dynamic commit-server
 * filter options from loaded data. Empty and whitespace-only IDs are ignored
 * so the selector never renders a blank, unlabeled pill.
 */
export function uniqueCommitServers<T extends { commitServer: string }>(
  items: readonly T[],
): string[] {
  return [
    ...new Set(
      items
        .map((item) => item.commitServer.trim())
        .filter((commitServer) => commitServer !== ''),
    ),
  ].sort((a, b) => a.localeCompare(b));
}

/**
 * Whether `commitServer` passes a multi-commit-server selection.
 *
 * An empty selection is the `All` pill and matches every commit server;
 * otherwise the entity must belong to one of the selected servers. The
 * entity ID is trimmed so it matches the normalized pills produced by
 * `uniqueCommitServers` even when it carries stray whitespace.
 */
export function commitServerMatches(
  commitServer: string,
  selected: readonly string[],
): boolean {
  return selected.length === 0 || selected.includes(commitServer.trim());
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
