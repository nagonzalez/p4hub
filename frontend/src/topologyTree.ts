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
 * Builds a Commit -> Edge -> Replica forest from a flat server list linked via
 * `parentId`.
 *
 * Roots are commit servers (nodes whose parent is absent from the list, e.g.
 * `parentId === null` or pointing at an unknown server). Children keep their
 * input order. Cycles and self-references are broken defensively so a malformed
 * API payload can never hang or crash the view.
 */
export function buildTopologyForest(servers: ServerNode[]): TopologyTreeNode[] {
  const byId = new Map<string, ServerNode>();
  for (const server of servers) byId.set(server.id, server);

  const childrenOf = new Map<string, TopologyTreeNode[]>();
  const nodesById = new Map<string, TopologyTreeNode>();
  for (const server of servers) {
    nodesById.set(server.id, { node: server, children: [] });
  }

  const roots: TopologyTreeNode[] = [];
  for (const server of servers) {
    const treeNode = nodesById.get(server.id)!;
    const parent =
      server.parentId !== null ? nodesById.get(server.parentId) : undefined;
    // Root the node when it has no parent in this list, or when the parent is
    // itself (self-reference). Real cycles are broken in the second pass below.
    if (!parent || parent.node.id === server.id) {
      roots.push(treeNode);
    } else {
      const siblings = childrenOf.get(parent.node.id) ?? [];
      siblings.push(treeNode);
      childrenOf.set(parent.node.id, siblings);
    }
  }

  // Second pass: wire children depth-first. Any child that is already on the
  // current path (a back-edge) or already visited is dropped, breaking parent
  // cycles; unvisited cycle members are promoted to roots so they stay visible
  // instead of vanishing.
  const visited = new Set<string>();
  const attach = (treeNode: TopologyTreeNode, path: Set<string>): void => {
    path.add(treeNode.node.id);
    treeNode.children = (childrenOf.get(treeNode.node.id) ?? []).filter(
      (child) => !path.has(child.node.id),
    );
    for (const child of treeNode.children) {
      attach(child, path);
    }
    path.delete(treeNode.node.id);
    visited.add(treeNode.node.id);
  };
  for (const root of roots) {
    attach(root, new Set());
  }

  for (const server of servers) {
    if (visited.has(server.id)) continue;
    const treeNode = nodesById.get(server.id)!;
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
 * Stops safely at missing parents and at cycles.
 */
export function getParentChain(
  servers: ServerNode[],
  node: ServerNode,
): ServerNode[] {
  const byId = new Map<string, ServerNode>();
  for (const server of servers) byId.set(server.id, server);

  const chain: ServerNode[] = [];
  const seen = new Set<string>([node.id]);
  let currentId = node.parentId;
  while (currentId !== null && !seen.has(currentId)) {
    const parent = byId.get(currentId);
    if (!parent) break;
    chain.unshift(parent);
    seen.add(parent.id);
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