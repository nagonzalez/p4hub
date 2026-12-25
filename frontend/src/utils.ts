import type { ServerRole } from './types';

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

export function formatRole(role: ServerRole): string {
  switch (role) {
    case 'commit-server':
      return 'Commit Server';
    case 'edge-server':
      return 'Edge Server';
    case 'forwarding-replica':
      return 'Forwarding Replica';
    case 'build-replica':
      return 'Build Replica';
  }
}
