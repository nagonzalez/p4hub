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
  healthyServers: number;
  degradedServers: number;
  offlineServers: number;
  totalActiveUsers: number;
  totalActiveCommands: number;
  maxReplicationLagMs: number;
}

export interface TopologySnapshot {
  provider: string;
  summary: TopologySummary;
  servers: ServerNode[];
}
