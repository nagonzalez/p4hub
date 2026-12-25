import { describe, expect, it } from 'vitest';
import { formatEpoch, formatLag, formatRole, formatUptime, streamKind } from './utils';
import type { Stream } from './types';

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

  it('formats p4 epoch timestamps as short dates', () => {
    // Assertions stay locale/timezone-agnostic by checking the year only.
    expect(formatEpoch(1_740_000_000)).toContain('2025');
    expect(formatEpoch(1_163_031_536)).toContain('2006');
  });

  it('formats server role labels', () => {
    expect(formatRole('commit-server')).toBe('Commit Server');
    expect(formatRole('edge-server')).toBe('Edge Server');
  });
});

describe('streamKind', () => {
  const stream = (path: string): Stream => ({
    stream: path,
    update: null,
    access: null,
    owner: 'team',
    name: path,
    depot: path.split('/')[2] ?? '',
    parent: null,
    streamType: 'unpublished',
    description: '',
    options: null,
    firmerThanParent: null,
    changeFlowsToParent: null,
    changeFlowsFromParent: null,
    baseParent: null,
    parentView: null,
  });

  it('classifies conventional mainline, development, and release streams', () => {
    expect(streamKind(stream('//game/main'))).toBe('mainline');
    expect(streamKind(stream('//game/dev'))).toBe('development');
    expect(streamKind(stream('//game/rel/r2025.2'))).toBe('release');
  });

  it('falls back to group for non-conventional stream names', () => {
    expect(streamKind(stream('//game/hotfix/cpu-perf'))).toBe('group');
    expect(streamKind(stream('//tools/automation'))).toBe('group');
  });
});
