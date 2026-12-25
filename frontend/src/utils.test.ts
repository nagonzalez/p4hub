import { describe, expect, it } from 'vitest';
import {
  changeMatchesQuery,
  formatEpoch,
  formatLag,
  formatRole,
  formatTimestamp,
  formatUptime,
  streamKind,
} from './utils';
import type { Changelist, Stream } from './types';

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

  it('formats p4 epoch timestamps as date and time', () => {
    // Assertions stay locale/timezone-agnostic by checking the year only.
    expect(formatTimestamp(1_740_086_400)).toContain('2025');
    // Includes a time component (HH:MM) in addition to the date.
    expect(formatTimestamp(1_740_086_400)).toMatch(/\d{1,2}:\d{2}/);
  });

  it('formats server role labels for every official Helix Core role', () => {
    expect(formatRole('standard')).toBe('Standard Server');
    expect(formatRole('commit-server')).toBe('Commit Server');
    expect(formatRole('edge-server')).toBe('Edge Server');
    expect(formatRole('forwarding-replica')).toBe('Forwarding Replica');
    expect(formatRole('replica')).toBe('Replica');
    expect(formatRole('build-server')).toBe('Build Server');
    expect(formatRole('standby')).toBe('Standby');
    expect(formatRole('forwarding-standby')).toBe('Forwarding Standby');
    expect(formatRole('depot-master')).toBe('Depot Master');
    expect(formatRole('depot-standby')).toBe('Depot Standby');
    expect(formatRole('workspace-server')).toBe('Workspace Server');
    expect(formatRole('p4auth')).toBe('P4AUTH Server');
    expect(formatRole('p4change')).toBe('P4CHANGE Server');
    expect(formatRole('proxy')).toBe('Proxy');
    expect(formatRole('broker')).toBe('Broker');
  });
});

describe('streamKind', () => {
  const stream = (path: string): Stream => ({
    commitServer: 'commit-us-west',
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

describe('changeMatchesQuery', () => {
  const change = (overrides: Partial<Changelist> = {}): Changelist => ({
    commitServer: 'commit-us-west',
    change: 48_231,
    time: 1_740_086_400,
    user: 'alice',
    client: 'alice_game_ws',
    status: 'submitted',
    changeType: 'public',
    path: '//game/main/...',
    description: 'Added coastal biome terrain tiles.',
    ...overrides,
  });

  it('matches every changelist when the query is empty or blank', () => {
    expect(changeMatchesQuery(change(), '')).toBe(true);
    expect(changeMatchesQuery(change(), '   ')).toBe(true);
  });

  it('matches CL number, user, client, path, and description case-insensitively', () => {
    const entry = change();
    expect(changeMatchesQuery(entry, '48231')).toBe(true);
    expect(changeMatchesQuery(entry, 'ALICE')).toBe(true);
    expect(changeMatchesQuery(entry, 'game_ws')).toBe(true);
    expect(changeMatchesQuery(entry, '//game/')).toBe(true);
    expect(changeMatchesQuery(entry, 'coastal')).toBe(true);
  });

  it('returns false for non-matching queries', () => {
    expect(changeMatchesQuery(change(), 'zzz')).toBe(false);
  });

  it('tolerates changelists with missing optional fields', () => {
    const sparse = change({ path: null, changeType: null, description: '' });
    expect(changeMatchesQuery(sparse, '48231')).toBe(true);
    expect(changeMatchesQuery(sparse, '//game')).toBe(false);
  });
});
