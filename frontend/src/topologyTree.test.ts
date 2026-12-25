import { describe, expect, it } from 'vitest';
import {
  buildTopologyForest,
  countDescendants,
  filterTopologyForest,
  getParentChain,
  nodeMatchesFilters,
  serverKey,
  uniqueRegions,
  uniqueRoles,
  effectiveRoleFilter,
} from './topologyTree';
import type { ServerNode, ServerRole } from './types';

function server(
  id: string,
  overrides: Partial<ServerNode> & { role: ServerRole; parentId: string | null },
): ServerNode {
  return {
    id,
    name: id,
    // Default to a legacy payload (no `commitGroup`) so parent resolution
    // uses the global id fallback exactly like pre-composite-identity
    // payloads; identity-specific tests pass explicit `commitGroup` /
    // `serverId` overrides, which win over these defaults.
    commitGroup: '',
    serverId: id,
    region: 'us-west',
    address: `${id}:1666`,
    version: 'P4D 2025.1',
    status: 'healthy',
    replicationLagMs: 0,
    activeUsers: 0,
    activeCommands: 0,
    uptimeSeconds: 3600,
    cpuPercent: 10,
    memoryPercent: 20,
    ...overrides,
  };
}

const commit = server('commit-us', { role: 'commit-server', parentId: null, region: 'us-west' });
const edge = server('edge-ap', {
  role: 'edge-server',
  parentId: 'commit-us',
  region: 'ap-southeast',
});
const replica1 = server('replica-a', {
  role: 'forwarding-replica',
  parentId: 'edge-ap',
  region: 'ap-southeast',
});
const replica2 = server('replica-b', {
  role: 'build-server',
  parentId: 'replica-a',
});
const lone = server('commit-eu', { role: 'commit-server', parentId: null, region: 'eu-central' });

describe('buildTopologyForest', () => {
  it('roots the forest at commit servers with nested descendants', () => {
    const roots = buildTopologyForest([commit, edge, replica1, replica2, lone]);
    expect(roots.map((root) => root.node.id)).toEqual(['commit-us', 'commit-eu']);

    const us = roots[0]!;
    expect(us.children.map((child) => child.node.id)).toEqual(['edge-ap']);
    expect(us.children[0]!.children.map((child) => child.node.id)).toEqual(['replica-a']);
    expect(us.children[0]!.children[0]!.children.map((child) => child.node.id)).toEqual([
      'replica-b',
    ]);
  });

  it('preserves sibling order under each parent', () => {
    const edge2 = server('edge-eu', { role: 'edge-server', parentId: 'commit-us' });
    const roots = buildTopologyForest([commit, edge, edge2]);
    expect(roots[0]!.children.map((child) => child.node.id)).toEqual(['edge-ap', 'edge-eu']);
  });

  it('treats nodes with unknown parents as roots', () => {
    const orphan = server('edge-orphan', { role: 'edge-server', parentId: 'ghost' });
    const roots = buildTopologyForest([orphan]);
    expect(roots.map((root) => root.node.id)).toEqual(['edge-orphan']);
  });

  it('breaks parent cycles by promoting cycle members to roots', () => {
    const a = server('cycle-a', { role: 'edge-server', parentId: 'cycle-b' });
    const b = server('cycle-b', { role: 'edge-server', parentId: 'cycle-a' });
    const roots = buildTopologyForest([a, b]);
    // Every node must remain visible exactly once.
    const flat = (function walk(nodes: typeof roots): string[] {
      return nodes.flatMap((node) => [node.node.id, ...walk(node.children)]);
    })(roots);
    expect(flat.sort()).toEqual(['cycle-a', 'cycle-b']);
  });

  it('ignores self-referencing parents', () => {
    const selfish = server('self', { role: 'edge-server', parentId: 'self' });
    const roots = buildTopologyForest([selfish]);
    expect(roots.map((root) => root.node.id)).toEqual(['self']);
    expect(roots[0]!.children).toHaveLength(0);
  });

  it('returns an empty forest for an empty server list', () => {
    expect(buildTopologyForest([])).toEqual([]);
  });
});

describe('composite (commitGroup, serverId) identity', () => {
  it('keeps duplicate serverIds in different commit groups as distinct trees', () => {
    const commitA = server('p4-commit-01', { role: 'commit-server', parentId: null });
    const commitB = server('p4-commit-02', { role: 'commit-server', parentId: null });
    const edgeA = server('shared-edge', {
      role: 'edge-server',
      parentId: 'p4-commit-01',
      commitGroup: 'p4-commit-01',
    });
    const edgeB = server('shared-edge', {
      role: 'edge-server',
      parentId: 'p4-commit-02',
      commitGroup: 'p4-commit-02',
    });

    const roots = buildTopologyForest([commitA, edgeA, commitB, edgeB]);
    expect(roots.map((root) => root.node.id)).toEqual(['p4-commit-01', 'p4-commit-02']);
    // Both roots keep their own `shared-edge` child; neither tree bleeds into
    // the other even though the server IDs are identical.
    expect(roots[0]!.children.map((child) => child.node.id)).toEqual(['shared-edge']);
    expect(roots[1]!.children.map((child) => child.node.id)).toEqual(['shared-edge']);
    expect(roots[0]!.children[0]!.node.commitGroup).toBe('p4-commit-01');
    expect(roots[1]!.children[0]!.node.commitGroup).toBe('p4-commit-02');
  });

  it('resolves parents within the node commit group and falls back to ids', () => {
    const commitA = server('p4-commit-01', { role: 'commit-server', parentId: null });
    const edgeA = server('shared-edge', {
      role: 'edge-server',
      parentId: 'p4-commit-01',
      commitGroup: 'p4-commit-01',
    });
    // Legacy payload without commit-group context: resolves via the id fallback.
    const legacy = server('legacy-edge', {
      role: 'edge-server',
      parentId: 'p4-commit-01',
      commitGroup: '',
    });

    const roots = buildTopologyForest([commitA, edgeA, legacy]);
    expect(roots.map((root) => root.node.id)).toEqual(['p4-commit-01']);
    expect(roots[0]!.children.map((child) => child.node.id)).toEqual([
      'shared-edge',
      'legacy-edge',
    ]);
  });

  it('walks parent chains within the node commit group', () => {
    const commitA = server('p4-commit-01', { role: 'commit-server', parentId: null });
    const commitB = server('p4-commit-02', { role: 'commit-server', parentId: null });
    const edgeA = server('shared-edge', {
      role: 'edge-server',
      parentId: 'p4-commit-01',
      commitGroup: 'p4-commit-01',
    });
    const edgeB = server('shared-edge', {
      role: 'edge-server',
      parentId: 'p4-commit-02',
      commitGroup: 'p4-commit-02',
    });
    const replica = server('replica-x', {
      role: 'forwarding-replica',
      parentId: 'shared-edge',
      commitGroup: 'p4-commit-02',
    });

    // The replica under group B must walk up to group B's edge/commit server,
    // never to the identically named node in group A.
    const servers = [commitA, edgeA, commitB, edgeB, replica];
    expect(getParentChain(servers, replica).map((node) => node.id)).toEqual([
      'p4-commit-02',
      'shared-edge',
    ]);
    expect(getParentChain(servers, edgeA).map((node) => node.id)).toEqual(['p4-commit-01']);
  });

  it('never cross-wires grouped nodes through the global id fallback', () => {
    // Group B's parent `shared-edge` is missing/offline from the list while
    // group A has an identically named edge. The group-B node must stay a
    // root instead of being wired under group A's identically named tree.
    const commitA = server('p4-commit-01', { role: 'commit-server', parentId: null });
    const edgeA = server('shared-edge', {
      role: 'edge-server',
      parentId: 'p4-commit-01',
      commitGroup: 'p4-commit-01',
    });
    const commitB = server('p4-commit-02', { role: 'commit-server', parentId: null });
    const orphanB = server('replica-b', {
      role: 'forwarding-replica',
      parentId: 'shared-edge',
      commitGroup: 'p4-commit-02',
    });

    const roots = buildTopologyForest([commitA, edgeA, commitB, orphanB]);
    expect(roots.map((root) => root.node.id)).toEqual([
      'p4-commit-01',
      'p4-commit-02',
      'replica-b',
    ]);
    // Group A's tree keeps only its own edge; the group-B replica never
    // attaches under it.
    expect(roots[0]!.children.map((child) => child.node.id)).toEqual(['shared-edge']);
    // The parent chain of the grouped orphan stops at the missing parent.
    expect(getParentChain([commitA, edgeA, commitB, orphanB], orphanB)).toEqual([]);
  });

  it('resolves a grouped parent referenced by its id when its serverId differs', () => {
    // Mirrors `stamps_composite_identity_defaulting_to_the_commit_root_server_id`
    // in the backend: the parent reports a provider `serverId` distinct from
    // its `id`, while the child's `parentId` references the parent's `id`.
    // The child must attach under the parent (not be detached into a
    // top-level root) for both the forest and the parent chain.
    const commit = server('p4-commit-01', { role: 'commit-server', parentId: null });
    const edgeA = server('edge-a', {
      role: 'edge-server',
      parentId: 'p4-commit-01',
      commitGroup: 'p4-commit-01',
      serverId: 'edge-a-id',
    });
    const fwdA = server('fwd-a', {
      role: 'forwarding-replica',
      parentId: 'edge-a',
      commitGroup: 'p4-commit-01',
    });

    const servers = [commit, edgeA, fwdA];
    const roots = buildTopologyForest(servers);
    expect(roots.map((root) => root.node.id)).toEqual(['p4-commit-01']);
    expect(roots[0]!.children.map((child) => child.node.id)).toEqual(['edge-a']);
    expect(roots[0]!.children[0]!.children.map((child) => child.node.id)).toEqual(['fwd-a']);

    // The parent chain resolves through the id-referenced parent too.
    expect(getParentChain(servers, fwdA).map((node) => node.id)).toEqual([
      'p4-commit-01',
      'edge-a',
    ]);

    // A grouped node in another group referencing the same id still never
    // cross-wires: it stays a root instead of attaching under group A.
    const foreignReplica = server('fwd-b', {
      role: 'forwarding-replica',
      parentId: 'edge-a',
      commitGroup: 'p4-commit-02',
    });
    const rootsWithForeign = buildTopologyForest([...servers, foreignReplica]);
    expect(rootsWithForeign.map((root) => root.node.id)).toEqual([
      'p4-commit-01',
      'fwd-b',
    ]);
    expect(rootsWithForeign[1]!.children).toHaveLength(0);
  });

  it('keys composite identities unambiguously for colon-containing ids', () => {
    // Fallback `P4PORT`-derived ids like `ssl:host:1666` contain colons; a
    // bare `:` delimiter would make these two distinct identities collide.
    const first = server('node-a', {
      role: 'edge-server',
      parentId: null,
      serverId: 'x:y',
      commitGroup: 'g',
    });
    const second = server('node-b', {
      role: 'edge-server',
      parentId: null,
      serverId: 'y',
      commitGroup: 'g:x',
    });
    expect(serverKey(first)).not.toBe(serverKey(second));

    const roots = buildTopologyForest([first, second]);
    // Both nodes stay distinct roots instead of collapsing into one key.
    expect(roots.map((root) => root.node.id)).toEqual(['node-a', 'node-b']);
  });
});

describe('countDescendants', () => {
  it('counts nested replicas at any depth', () => {
    const roots = buildTopologyForest([commit, edge, replica1, replica2]);
    expect(countDescendants(roots[0]!)).toBe(3);
  });

  it('returns zero for childless roots', () => {
    const roots = buildTopologyForest([lone]);
    expect(countDescendants(roots[0]!)).toBe(0);
  });
});

describe('getParentChain', () => {
  it('returns ancestors ordered from the top of the chain down', () => {
    const servers = [commit, edge, replica1, replica2];
    expect(getParentChain(servers, replica2).map((node) => node.id)).toEqual([
      'commit-us',
      'edge-ap',
      'replica-a',
    ]);
  });

  it('returns an empty chain for root commit servers', () => {
    expect(getParentChain([commit], commit)).toEqual([]);
  });

  it('stops safely at missing parents and cycles', () => {
    const servers = [commit, edge, replica1];
    expect(getParentChain(servers, edge).map((node) => node.id)).toEqual(['commit-us']);

    const a = server('cycle-a', { role: 'edge-server', parentId: 'cycle-b' });
    const b = server('cycle-b', { role: 'edge-server', parentId: 'cycle-a' });
    expect(getParentChain([a, b], b).map((node) => node.id)).toEqual(['cycle-a']);
  });
});

describe('filterTopologyForest', () => {
  const servers = [commit, edge, replica1, replica2, lone];

  it('returns the full forest when no filters are active', () => {
    const roots = filterTopologyForest(servers, { region: 'all', role: 'all' });
    expect(roots.map((root) => root.node.id)).toEqual(['commit-us', 'commit-eu']);
  });

  it('filters by region and re-roots surviving children', () => {
    // Only the ap-southeast edge survives; its parent commit server is dropped,
    // so the edge (with its nested replica) becomes a root.
    const roots = filterTopologyForest(servers, { region: 'ap-southeast', role: 'all' });
    expect(roots.map((root) => root.node.id)).toEqual(['edge-ap']);
    expect(roots[0]!.children.map((child) => child.node.id)).toEqual(['replica-a']);
  });

  it('filters by role', () => {
    const roots = filterTopologyForest(servers, { region: 'all', role: 'build-server' });
    expect(roots.map((root) => root.node.id)).toEqual(['replica-b']);
  });

  it('combines region and role filters', () => {
    const roots = filterTopologyForest(servers, {
      region: 'ap-southeast',
      role: 'forwarding-replica',
    });
    expect(roots.map((root) => root.node.id)).toEqual(['replica-a']);
  });

  it('matches nodes against filters', () => {
    expect(nodeMatchesFilters(commit, { region: 'all', role: 'all' })).toBe(true);
    expect(nodeMatchesFilters(edge, { region: 'ap-southeast', role: 'all' })).toBe(true);
    expect(nodeMatchesFilters(edge, { region: 'eu-central', role: 'all' })).toBe(false);
    expect(nodeMatchesFilters(edge, { region: 'all', role: 'commit-server' })).toBe(false);
  });
});

describe('uniqueRegions', () => {
  it('returns distinct sorted regions', () => {
    expect(uniqueRegions([commit, edge, lone])).toEqual(['ap-southeast', 'eu-central', 'us-west']);
  });
});

describe('proxy, broker, and standby role trees', () => {
  it('groups proxy, broker, and standby nodes under their parents', () => {
    const proxy = server('proxy-us', { role: 'proxy', parentId: 'commit-us' });
    const broker = server('broker-eu', { role: 'broker', parentId: 'commit-eu' });
    const standby = server('standby-us', { role: 'standby', parentId: 'commit-us' });
    const fwdStandby = server('fwd-standby', {
      role: 'forwarding-standby',
      parentId: 'edge-ap',
    });

    const roots = buildTopologyForest([commit, edge, proxy, standby, broker, fwdStandby, lone]);
    expect(roots.map((root) => root.node.id)).toEqual(['commit-us', 'commit-eu']);

    const us = roots[0]!;
    expect(us.children.map((child) => child.node.id)).toEqual(['edge-ap', 'proxy-us', 'standby-us']);
    expect(us.children[0]!.children.map((child) => child.node.id)).toEqual(['fwd-standby']);
    expect(countDescendants(us)).toBe(4);
    expect(roots[1]!.children.map((child) => child.node.id)).toEqual(['broker-eu']);
  });

  it('filters the forest down to a single new role', () => {
    const proxy = server('proxy-us', { role: 'proxy', parentId: 'commit-us' });
    const roots = filterTopologyForest([commit, edge, proxy], {
      region: 'all',
      role: 'proxy',
    });
    expect(roots.map((root) => root.node.id)).toEqual(['proxy-us']);
  });
});

describe('uniqueRoles', () => {
  it('returns only present roles in canonical order', () => {
    const proxy = server('proxy-us', { role: 'proxy', parentId: 'commit-us' });
    const standby = server('standby-us', { role: 'standby', parentId: 'commit-us' });
    const roles = uniqueRoles([commit, edge, replica1, proxy, standby]);
    expect(roles).toEqual([
      'commit-server',
      'edge-server',
      'forwarding-replica',
      'standby',
      'proxy',
    ]);
  });

  it('returns an empty list for an empty server list', () => {
    expect(uniqueRoles([])).toEqual([]);
  });
});

describe('effectiveRoleFilter', () => {
  const roles: ServerRole[] = ['commit-server', 'edge-server', 'replica'];

  it('keeps a selected role that is still present in the topology', () => {
    expect(effectiveRoleFilter('replica', roles)).toBe('replica');
  });

  it('passes through the all filter unchanged', () => {
    expect(effectiveRoleFilter('all', roles)).toBe('all');
    expect(effectiveRoleFilter('all', [])).toBe('all');
  });

  it('falls back to all when the selected role disappears after a refresh', () => {
    expect(effectiveRoleFilter('proxy', roles)).toBe('all');
    expect(effectiveRoleFilter('broker', [])).toBe('all');
  });
});