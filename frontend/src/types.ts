/** Every official Helix Core server/service role (kebab-case JSON identifiers). */
export type ServerRole =
  | 'standard'
  | 'commit-server'
  | 'edge-server'
  | 'forwarding-replica'
  | 'replica'
  | 'build-server'
  | 'standby'
  | 'forwarding-standby'
  | 'depot-master'
  | 'depot-standby'
  | 'workspace-server'
  | 'p4auth'
  | 'p4change'
  | 'proxy'
  | 'broker';

export type HealthStatus = 'healthy' | 'degraded' | 'offline';

export interface ServerNode {
  id: string;
  name: string;
  /**
   * Commit group this server belongs to: the commit root's `ServerID`
   * (e.g. `p4-commit-01`). For a commit root itself this equals its own
   * `serverId`. Together with `serverId` it forms the composite
   * `(commitGroup, serverId)` identity so identical `serverId`s in different
   * commit groups never collide.
   */
  commitGroup: string;
  /** The server's own `ServerID` reported by `p4 -ztag info` / `p4 -ztag servers`. */
  serverId: string;
  role: ServerRole;
  region: string;
  address: string;
  version: string;
  status: HealthStatus;
  parentId: string | null;
  replicationLagMs: number;
  activeUsers: number;
  activeCommands: number;
  uptimeSeconds: number;
  cpuPercent: number;
  memoryPercent: number;
}

export interface TopologySummary {
  totalServers: number;
  commitServerCount: number;
  healthyServers: number;
  degradedServers: number;
  offlineServers: number;
  totalActiveUsers: number;
  totalActiveCommands: number;
  maxReplicationLagMs: number;
}

export interface CommitServerGroup {
  /** Commit group identifier (the commit root's `ServerID`). */
  commitGroup: string;
  /** The commit root's own `ServerID`. */
  serverId: string;
  commitServer: ServerNode;
  members: ServerNode[];
  memberCount: number;
}

export interface TopologySnapshot {
  provider: string;
  summary: TopologySummary;
  servers: ServerNode[];
  groups: CommitServerGroup[];
}

export interface Depot {
  /** Identifier of the commit server this depot lives on (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this depot's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this depot lives on. */
  serverId: string;
  name: string;
  /** Last modification time (unix epoch seconds) reported by `p4 -ztag depots`. */
  time: number | null;
  depotType: string;
  /** Remote server reference (e.g. `public.perforce.com:1666`) for remote depots. */
  extra: string | null;
  map: string;
  description: string;
  streamDepth: number | null;
  /** Spec mapping for spec-type depots. */
  specMap: string | null;
}

export interface Stream {
  /** Identifier of the commit server this stream lives on (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this stream's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this stream lives on. */
  serverId: string;
  stream: string;
  /** Last update time (unix epoch seconds) reported by `p4 -ztag streams`. */
  update: number | null;
  /** Last access time (unix epoch seconds) reported by `p4 -ztag streams`. */
  access: number | null;
  owner: string;
  name: string;
  depot: string;
  parent: string | null;
  streamType: string;
  description: string;
  /** Space-separated stream options (e.g. `allsubmit unlocked`). */
  options: string | null;
  /** Raw `firmerThanParent` flag as reported by p4 (`true`/`false`). */
  firmerThanParent: string | null;
  changeFlowsToParent: boolean | null;
  changeFlowsFromParent: boolean | null;
  baseParent: string | null;
  parentView: string | null;
}

export interface Changelist {
  /** Identifier of the commit server this changelist was submitted to (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this changelist's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server this changelist was submitted to. */
  serverId: string;
  /** Changelist number reported by `p4 -ztag changes`. */
  change: number;
  /** Create time (unix epoch seconds); numbered pending changelists report their creation time here (`null` only when `p4` omits it). */
  time: number | null;
  user: string;
  client: string;
  /** Raw status as reported by `p4 changes` (`submitted`, `pending`, ...). */
  status: string;
  /** Change type as reported by p4 (`public`, `restricted`, ...). */
  changeType: string | null;
  /** Depot path associated with the changelist, when reported. */
  path: string | null;
  /** Multiline-safe changelist description. */
  description: string;
}

/**
 * One license entry reported by `p4 -ztag license -o` (licensed feature
 * detail) or `p4 -ztag license -u` (per-user/client seat usage) on a commit
 * server via `GET /api/v1/license`.
 */
export interface License {
  /** Identifier of the commit server reporting this license entry (`ServerID`). */
  commitServer: string;
  /** Commit group (commit root `ServerID`) this license entry's commit server belongs to. */
  commitGroup: string;
  /** `ServerID` of the commit server reporting this license entry. */
  serverId: string;
  /** License feature name (e.g. `osdc`, `stream`, `swarm`). */
  feature: string;
  /** License type as reported by p4 (`fixed`, `floating`, ...); `null` when not reported. */
  featureType: string | null;
  /** Raw expiration string as reported by p4; `null` for permanent licenses or when omitted. */
  expiration: string | null;
  /** Licensed seat count; `null` when not reported. */
  seats: number | null;
  /** User consuming a license seat (`p4 -ztag license -u`); `null` on feature-detail entries. */
  user: string | null;
  /** Client workspace of the consuming user; `null` on feature-detail entries. */
  client: string | null;
}
