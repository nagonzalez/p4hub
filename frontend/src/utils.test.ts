import { describe, expect, it } from 'vitest';
import { formatLag, formatRole, formatUptime } from './utils';

describe('formatters', () => {
  it('formats uptime across minutes, hours, and days', () => {
    expect(formatUptime(0)).toBe('0m');
    expect(formatUptime(1800)).toBe('30m');
    expect(formatUptime(7260)).toBe('2h 1m');
    expect(formatUptime(4_838_400)).toBe('56d 0h');
  });

  it('formats replication lag cleanly', () => {
    expect(formatLag(0)).toBe('0 ms');
    expect(formatLag(85)).toBe('85 ms');
    expect(formatLag(2450)).toBe('2.45 s');
  });

  it('formats server role labels', () => {
    expect(formatRole('commit-server')).toBe('Commit Server');
    expect(formatRole('edge-server')).toBe('Edge Server');
  });
});
