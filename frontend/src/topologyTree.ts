import type { ServerNode, ServerRole } from './types';

export interface TopologyTreeNode {
  node: ServerNode;
  children: TopologyTreeNode[];
}

export interface TopologyFilters {
  /** `'all'` or a specific region string. */
  region: string;
  /** `'all'` or a specific server role. */
  role: ServerRole | 'all';
}

export const NO_FILTERS: TopologyFilters = { region: 'all', role: 'all' };

/** Canonical display order for role filter pills. */
export const ROLE_ORDER: ServerRole[] = [
  'standard',
  'commit-server',
  'depot-master',
  'edge-server',
  'forwarding-replica',
  'replica',
  'build-server',
  'standby',
  'forwarding-standby',
  'depot-standby',
  'workspace-server',
  'p4auth',
  'p4change',
  'proxy',
  'broker',
];

/** Returns true when a node passes the region/role filters. */
export function nodeMatchesFilters(node: ServerNode, filters: TopologyFilters): boolean {
  if (filters.region !== 'all' && node.region !== filters.region) return false;
  if (filters.role !== 'all' && node.role !== filters.role) return false;
  return true;
}

/**
 * Effective commit group of a node: the reported `commitGroup`, falling back
 * to the node's own `id` for payloads that omit it.
 */
export function commitGroupOf(node: ServerNode): string {
  return node.commitGroup?.trim() || node.id;
}

/**
 * Composite `(commitGroup, serverId)` identity key of a node. Identical
 * `serverId`s in different commit groups produce distinct keys, so duplicate
 * server IDs never collide in maps, React keys, or selections.
 *
 * The delimiter is `\0` rather than a bare `:` because fallback
 * `P4PORT`-derived IDs like `ssl:host:1666` contain colons, which would make
 * `:`-joined keys ambiguous across group/id boundaries.
 */
export function serverKey(node: ServerNode): string {
  const serverId = node.serverId?.trim() || node.id;
  return `${commitGroupOf(node)}\u0000${serverId}`;
}

/**
 * Builds lookup maps keyed by the composite `(commitGroup, serverId)`
 * identity, a group-scoped id map, and a global id map used only as a
 * fallback for legacy payloads that carry no commit-group context. Nodes
 * with an explicit `commitGroup` must never be resolved through the global
 * fallback, so cross-group wiring is impossible.
 */
function indexServers(servers: ServerNode[]): {
  byKey: Map<string, ServerNode>;
  byId: Map<string, ServerNode>;
  /**
   * Resolves a parent by `(commitGroup, serverId)`, falling back to the
   * parent's `id` **within the same commit group** (a child may reference a
   * parent whose reported `serverId` differs from its `id`). The global id
   * fallback is only consulted when `legacy` is true (the looking-up node has
   * no `commitGroup`); grouped nodes resolve strictly within their own group.
   */
  find: (commitGroup: string, serverId: string, legacy: boolean) => ServerNode | undefined;
} {
  const byKey = new Map<string, ServerNode>();
  const byId = new Map<string, ServerNode>();
  // Group-scoped index keyed by `(commitGroup, id)` so a grouped parent whose
  // `serverId` differs from its `id` still resolves when a child's `parentId`
  // references the parent's `id`.
  const byGroupId = new Map<string, ServerNode>();
  for (const server of servers) {
    byKey.set(serverKey(server), server);
    const groupKey = `${commitGroupOf(server)}\u0000${server.id}`;
    if (!byGroupId.has(groupKey)) byGroupId.set(groupKey, server);
    if (!byId.has(server.id)) byId.set(server.id, server);
  }
  const find = (commitGroup: string, serverId: string, legacy: boolean): ServerNode | undefined => {
    const scoped = byKey.get(`${commitGroup}\u0000${serverId}`);
    if (scoped) return scoped;
    // Same-group lookup by `id`: parents may be referenced by their `id`
    // even when the provider reported a distinct `serverId`.
    const sameGroupById = byGroupId.get(`${commitGroup}\u0000${serverId}`);
    if (sameGroupById) return sameGroupById;
    if (!legacy) return undefined;
    // Fallback for legacy payloads without `commitGroup` context: resolve the
    // parent by id globally (first occurrence wins).
    const fallback = byId.get(serverId);
    return fallback ? byKey.get(serverKey(fallback)) : undefined;
  };
  return { byKey, byId, find };
}

/** True when a node carries no explicit `commitGroup` (a legacy payload). */
function isLegacyNode(node: ServerNode): boolean {
  return (node.commitGroup ?? '').trim() === '';
}

/**
 * Builds a Commit -> Edge -> Replica forest from a flat server list linked via
 * `parentId`.
 *
 * Roots are commit servers (nodes whose parent is absent from the list, e.g.
 * `parentId === null` or pointing at an unknown server). Children keep their
 * input order. Nodes are keyed by their composite `(commitGroup, serverId)`
 * identity, so identical `serverId`s under different commit groups stay
 * distinct. Cycles and self-references are broken defensively so a malformed
 * API payload can never hang or crash the view.
 */
export function buildTopologyForest(servers: ServerNode[]): TopologyTreeNode[] {
  const { find } = indexServers(servers);

  const childrenOf = new Map<string, TopologyTreeNode[]>();
  const nodesByKey = new Map<string, TopologyTreeNode>();
  for (const server of servers) {
    nodesByKey.set(serverKey(server), { node: server, children: [] });
  }

  const roots: TopologyTreeNode[] = [];
  for (const server of servers) {
    const treeNode = nodesByKey.get(serverKey(server))!;
    const legacy = isLegacyNode(server);
    const parent =
      server.parentId !== null ? find(commitGroupOf(server), server.parentId, legacy) : undefined;
    // Root the node when it has no parent in this list, or when the parent is
    // itself (self-reference, compared by the composite identity so a
    // cross-group duplicate can never masquerade as a self-reference).
    // Real cycles are broken in the second pass below.
    if (!parent || serverKey(parent) === serverKey(server)) {
      roots.push(treeNode);
    } else {
      const parentKey = serverKey(parent);
      const siblings = childrenOf.get(parentKey) ?? [];
      siblings.push(treeNode);
      childrenOf.set(parentKey, siblings);
    }
  }

  // Second pass: wire children depth-first. Any child that is already on the
  // current path (a back-edge) or already visited is dropped, breaking parent
  // cycles; unvisited cycle members are promoted to roots so they stay visible
  // instead of vanishing. Both the path and the visited set are keyed by the
  // composite identity, so duplicate server IDs in different commit groups
  // never break each other's traversal.
  const visited = new Set<string>();
  const attach = (treeNode: TopologyTreeNode, path: Set<string>): void => {
    const key = serverKey(treeNode.node);
    path.add(key);
    treeNode.children = (childrenOf.get(key) ?? []).filter(
      (child) => !path.has(serverKey(child.node)),
    );
    for (const child of treeNode.children) {
      attach(child, path);
    }
    path.delete(key);
    visited.add(key);
  };
  for (const root of roots) {
    attach(root, new Set());
  }

  for (const server of servers) {
    const key = serverKey(server);
    if (visited.has(key)) continue;
    const treeNode = nodesByKey.get(key)!;
    roots.push(treeNode);
    attach(treeNode, new Set());
  }

  return roots;
}

/**
 * Counts descendants (edges + replicas at any depth) beneath a tree root.
 */
export function countDescendants(root: TopologyTreeNode): number {
  let count = 0;
  const walk = (treeNode: TopologyTreeNode): void => {
    for (const child of treeNode.children) {
      count += 1;
      walk(child);
    }
  };
  walk(root);
  return count;
}

/**
 * Walks `parentId` links upward and returns ancestors ordered from the top of
 * the chain (e.g. the commit server) down to the node's immediate parent.
 *
 * Parent lookups are resolved within the node's commit group first (composite
 * `(commitGroup, serverId)` identity); the global id fallback applies only to
 * legacy nodes whose `commitGroup` is empty/absent, so grouped nodes can never
 * cross-wire into another group's tree. Stops safely at missing parents and
 * at cycles.
 */
export function getParentChain(
  servers: ServerNode[],
  node: ServerNode,
): ServerNode[] {
  const { find } = indexServers(servers);

  const chain: ServerNode[] = [];
  const seen = new Set<string>([serverKey(node)]);
  let currentGroup = commitGroupOf(node);
  let legacy = isLegacyNode(node);
  let currentId = node.parentId;
  while (currentId !== null) {
    const parent = find(currentGroup, currentId, legacy);
    if (!parent) break;
    // Guard against cycles with the resolved parent's composite
    // `(commitGroup, serverId)` identity: the raw lookup key
    // (`currentGroup:currentId`) never matches a stored node key when a
    // cycle alternates commit-group-scoped identities, so checking the
    // lookup key up front would spin forever.
    const parentKey = serverKey(parent);
    if (seen.has(parentKey)) break;
    chain.unshift(parent);
    seen.add(parentKey);
    currentGroup = commitGroupOf(parent);
    legacy = isLegacyNode(parent);
    currentId = parent.parentId;
  }
  return chain;
}

/**
 * Applies region/role filters to a flat server list and rebuilds the forest.
 *
 * Filtered-out servers are simply removed; if their children survive the
 * filter, those children are re-rooted at the top of the view so nothing
 * disappears silently.
 */
export function filterTopologyForest(
  servers: ServerNode[],
  filters: TopologyFilters,
): TopologyTreeNode[] {
  if (filters.region === 'all' && filters.role === 'all') {
    return buildTopologyForest(servers);
  }
  return buildTopologyForest(servers.filter((node) => nodeMatchesFilters(node, filters)));
}

/** Collects the distinct regions present in a server list, sorted for display. */
export function uniqueRegions(servers: ServerNode[]): string[] {
  return [...new Set(servers.map((server) => server.region))].sort();
}

/**
 * Collects the roles actually present in a server list in canonical display
 * order, so the role filter bar only shows pills for live role types and stays
 * uncluttered for smaller topologies.
 */
export function uniqueRoles(servers: ServerNode[]): ServerRole[] {
  const present = new Set(servers.map((server) => server.role));
  return ROLE_ORDER.filter((role) => present.has(role));
}

/**
 * Resolves the effective role filter for the current topology.
 *
 * A previously selected role may vanish after a refresh (e.g. a `proxy`
 * filter selected against a snapshot that no longer contains a proxy). In
 * that case the filter falls back to `'all'` so the topology never renders
 * empty with no active pill visible.
 */
export function effectiveRoleFilter(
  roleFilter: ServerRole | 'all',
  roles: ServerRole[],
): ServerRole | 'all' {
  return roleFilter === 'all' || roles.includes(roleFilter) ? roleFilter : 'all';
}