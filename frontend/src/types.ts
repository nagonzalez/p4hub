export type ServerRole =
  | 'commit-server'
  | 'edge-server'
  | 'forwarding-replica'
  | 'build-replica';

export type HealthStatus = 'healthy' | 'degraded' | 'offline';

export interface ServerNode {
  id: string;
  name: string;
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
  name: string;
  depotType: string;
  map: string;
  description: string;
  streamDepth: number | null;
}

export interface Stream {
  stream: string;
  name: string;
  depot: string;
  streamType: string;
  parent: string | null;
  owner: string;
  description: string;
}
