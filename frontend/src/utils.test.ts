import { describe, expect, it } from 'vitest';
import {
  affectedFileMatchesQuery,
  changeMatchesQuery,
  clientMatchesQuery,
  commitServerIdentities,
  commitServerMatches,
  formatBytes,
  formatEpoch,
  formatLag,
  formatRole,
  formatTimestamp,
  formatUptime,
  groupMatchesQuery,
  licenseMatchesQuery,
  monitorMatchesQuery,
  protectEntryMatchesQuery,
  sizeMatchesQuery,
  statusBadge,
  streamKind,
  triggerMatchesQuery,
  uniqueCommitServers,
  upgradeMatchesQuery,
  userMatchesQuery,
} from './utils';
import type {
  ChangeAffectedFile,
  Changelist,
  ClientWorkspace,
  License,
  MonitorProcess,
  P4Group,
  P4User,
  PathSize,
  ProtectEntry,
  Stream,
  Trigger,
  UpgradeStep,
} from './types';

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
    // 1_739_000_000 => 2025-02-08 (UTC); assert via the same locale the app uses.
    const formatted = formatEpoch(1_739_000_000);
    expect(formatted).toContain('2025');
    expect(formatted).toContain('Feb');
  });

  it('formats compact timestamps for changelist tables', () => {
    const formatted = formatTimestamp(1_739_000_000);
    expect(formatted).toContain('2025');
    expect(formatted).toContain(':');
  });

  it('labels every official server role', () => {
    expect(formatRole('commit-server')).toBe('Commit Server');
    expect(formatRole('edge-server')).toBe('Edge Server');
    expect(formatRole('forwarding-replica')).toBe('Forwarding Replica');
    expect(formatRole('forwarding-standby')).toBe('Forwarding Standby');
    expect(formatRole('depot-master')).toBe('Depot Master');
    expect(formatRole('workspace-server')).toBe('Workspace Server');
    expect(formatRole('p4auth')).toBe('P4AUTH Server');
    expect(formatRole('p4change')).toBe('P4CHANGE Server');
  });
});

describe('streamKind', () => {
  const stream = (path: string): Stream => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    stream: path,
    update: null,
    access: null,
    owner: 'alice',
    name: path.split('/').slice(2).join('/'),
    depot: path.split('/').slice(0, 2).join('/'),
    parent: null,
    streamType: 'shared',
    description: '',
    options: null,
    firmerThanParent: null,
    changeFlowsToParent: null,
    changeFlowsFromParent: null,
    baseParent: null,
    parentView: null,
  });

  it('classifies mainline, development, release, and group streams', () => {
    expect(streamKind(stream('//game/main'))).toBe('mainline');
    expect(streamKind(stream('//game/dev'))).toBe('development');
    expect(streamKind(stream('//game/devtools'))).toBe('development');
    expect(streamKind(stream('//game/rel/r2025.2'))).toBe('release');
    expect(streamKind(stream('//game/branch/experiment'))).toBe('group');
    expect(streamKind(stream('//tools/misc'))).toBe('group');
  });
});

describe('changeMatchesQuery', () => {
  const change = (overrides: Partial<Changelist> = {}): Changelist => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    change: 48231,
    time: 1_739_000_000,
    user: 'alice',
    client: 'alice_game_ws',
    status: 'submitted',
    changeType: 'public',
    path: '//game/...',
    description: 'Ship the level streaming update',
    ...overrides,
  });

  it('matches every changelist when the query is empty or blank', () => {
    expect(changeMatchesQuery(change(), '')).toBe(true);
    expect(changeMatchesQuery(change(), '   ')).toBe(true);
  });

  it('matches CL number, user, client, status, path, and description case-insensitively', () => {
    const entry = change();
    expect(changeMatchesQuery(entry, '48231')).toBe(true);
    expect(changeMatchesQuery(entry, 'ALICE')).toBe(true);
    expect(changeMatchesQuery(entry, 'GAME_WS')).toBe(true);
    expect(changeMatchesQuery(entry, 'submitted')).toBe(true);
    expect(changeMatchesQuery(entry, '//game')).toBe(true);
    expect(changeMatchesQuery(entry, 'level streaming')).toBe(true);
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

describe('triggerMatchesQuery', () => {
  const trigger = (overrides: Partial<Trigger> = {}): Trigger => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    index: 0,
    name: 'change-submit-notify',
    triggerType: 'change-submit',
    path: '//game/...',
    command: '/usr/local/bin/notify-submit %a %g %p',
    raw: 'change-submit-notify change-submit //game/... /usr/local/bin/notify-submit %a %g %p',
    ...overrides,
  });

  it('matches every trigger when the query is empty or blank', () => {
    expect(triggerMatchesQuery(trigger(), '')).toBe(true);
    expect(triggerMatchesQuery(trigger(), '   ')).toBe(true);
  });

  it('matches name, type, path, command, and raw spec line case-insensitively', () => {
    const entry = trigger();
    expect(triggerMatchesQuery(entry, 'CHANGE-SUBMIT-NOTIFY')).toBe(true);
    expect(triggerMatchesQuery(entry, 'change-submit')).toBe(true);
    expect(triggerMatchesQuery(entry, 'NOTIFY-SUBMIT')).toBe(true);
    expect(triggerMatchesQuery(entry, '%g')).toBe(true);
    expect(triggerMatchesQuery(entry, '//game/')).toBe(true);
    expect(triggerMatchesQuery(entry, 'notify-submit %a')).toBe(true);
  });

  it('returns false for non-matching queries', () => {
    expect(triggerMatchesQuery(trigger(), 'zzz')).toBe(false);
  });

  it('tolerates triggers with an empty command', () => {
    const sparse = trigger({ command: '', raw: 'form-in-guard form-in *' });
    expect(triggerMatchesQuery(sparse, 'form-in')).toBe(true);
    expect(triggerMatchesQuery(sparse, 'buildmaster')).toBe(false);
  });
});

describe('licenseMatchesQuery', () => {
  const license = (overrides: Partial<License> = {}): License => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    license: 'osdc',
    licenseExpires: '2027/06/30',
    supportExpires: '2027/06/30',
    customer: 'Acme Game Studios',
    application: 'p4d',
    ipAddress: 'any',
    platform: 'linux-x64 2023/2',
    users: '100',
    clients: '200',
    files: '500000',
    capabilities: ['Perforce', 'PerforceApplication'],
    isLicensed: true,
    userCount: 4,
    userLimit: 100,
    clientCount: 12,
    clientLimit: 200,
    fileCount: 35000,
    fileLimit: 500000,
    repoCount: 2,
    repoLimit: 10,
    licenseTimeRemaining: '2027/06/30',
    ...overrides,
  });

  it('matches every license when the query is empty or blank', () => {
    expect(licenseMatchesQuery(license(), '')).toBe(true);
    expect(licenseMatchesQuery(license(), '   ')).toBe(true);
  });

  it('matches spec, usage, and capability fields case-insensitively', () => {
    const entry = license();
    expect(licenseMatchesQuery(entry, 'osdc')).toBe(true);
    expect(licenseMatchesQuery(entry, 'ACME')).toBe(true);
    expect(licenseMatchesQuery(entry, '2027')).toBe(true);
    expect(licenseMatchesQuery(entry, 'LINUX-X64')).toBe(true);
    expect(licenseMatchesQuery(entry, 'perforceapplication')).toBe(true);
    expect(licenseMatchesQuery(entry, '500000')).toBe(true);
    expect(licenseMatchesQuery(entry, 'true')).toBe(true);
  });

  it('returns false for non-matching queries', () => {
    expect(licenseMatchesQuery(license(), 'zzz')).toBe(false);
  });

  it('tolerates unlicensed entries whose spec fields are null', () => {
    // An unlicensed server fails `p4 -ztag license -o`, so its spec fields
    // are null and only the `license -u` usage fields are populated.
    const unlicensed = license({
      license: null,
      licenseExpires: null,
      supportExpires: null,
      customer: null,
      application: null,
      ipAddress: null,
      platform: null,
      users: null,
      clients: null,
      files: null,
      capabilities: [],
      isLicensed: false,
      licenseTimeRemaining: null,
    });
    expect(licenseMatchesQuery(unlicensed, 'osdc')).toBe(false);
    expect(licenseMatchesQuery(unlicensed, 'false')).toBe(true);
    expect(licenseMatchesQuery(unlicensed, '5')).toBe(true);
  });
});

describe('monitorMatchesQuery', () => {
  const monitor = (overrides: Partial<MonitorProcess> = {}): MonitorProcess => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    id: 22652,
    status: 'R',
    user: 'alice',
    time: '0:02:41',
    prog: 'p4',
    args: 'submit -c 48233 //game/main/...',
    ...overrides,
  });

  it('matches an empty or whitespace-only query', () => {
    expect(monitorMatchesQuery(monitor(), '')).toBe(true);
    expect(monitorMatchesQuery(monitor(), '   ')).toBe(true);
  });

  it('matches PID, status, user, elapsed time, program, and args case-insensitively', () => {
    expect(monitorMatchesQuery(monitor(), '22652')).toBe(true);
    expect(monitorMatchesQuery(monitor(), 'r')).toBe(true);
    expect(monitorMatchesQuery(monitor(), 'ALICE')).toBe(true);
    expect(monitorMatchesQuery(monitor(), '0:02:41')).toBe(true);
    expect(monitorMatchesQuery(monitor(), 'P4')).toBe(true);
    expect(monitorMatchesQuery(monitor(), 'SUBMIT')).toBe(true);
    expect(monitorMatchesQuery(monitor(), 'changelist')).toBe(false);
  });

  it('returns false for non-matching queries', () => {
    expect(monitorMatchesQuery(monitor(), 'zzz')).toBe(false);
  });

  it('tolerates monitor processes with missing optional fields', () => {
    const sparse = monitor({ time: null, args: null });
    expect(monitorMatchesQuery(sparse, '22652')).toBe(true);
    expect(monitorMatchesQuery(sparse, 'submit')).toBe(false);
  });
});

describe('upgradeMatchesQuery', () => {
  const step = (overrides: Partial<UpgradeStep> = {}): UpgradeStep => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    upgrade: 'SplitInteg',
    state: 'completed',
    began: 1_798_248_565,
    finished: 1_798_248_566,
    ...overrides,
  });

  it('matches an empty or whitespace-only query', () => {
    expect(upgradeMatchesQuery(step(), '')).toBe(true);
    expect(upgradeMatchesQuery(step(), '   ')).toBe(true);
  });

  it('matches step name and state case-insensitively', () => {
    expect(upgradeMatchesQuery(step(), 'split')).toBe(true);
    expect(upgradeMatchesQuery(step(), 'INTEG')).toBe(true);
    expect(upgradeMatchesQuery(step(), 'COMPLETED')).toBe(true);
    expect(upgradeMatchesQuery(step(), 'running')).toBe(false);
  });

  it('returns false for non-matching queries', () => {
    expect(upgradeMatchesQuery(step(), 'zzz')).toBe(false);
  });

  it('tolerates steps whose optional timestamps were never reported', () => {
    const sparse = step({ began: null, finished: null, state: 'needed' });
    expect(upgradeMatchesQuery(sparse, 'split')).toBe(true);
    expect(upgradeMatchesQuery(sparse, 'needed')).toBe(true);
    expect(upgradeMatchesQuery(sparse, 'completed')).toBe(false);
  });
});

describe('userMatchesQuery', () => {
  const user = (overrides: Partial<P4User> = {}): P4User => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    user: 'alice',
    email: 'alice@example.com',
    fullName: 'Alice Nguyen',
    update: 1_738_150_000,
    access: 1_740_086_400,
    accessCount: 4_521,
    userType: 'regular',
    authMethod: 'ldap',
    ...overrides,
  });

  it('matches every user when the query is empty or blank', () => {
    expect(userMatchesQuery(user(), '')).toBe(true);
    expect(userMatchesQuery(user(), '   ')).toBe(true);
  });

  it('matches user name, email, full name, type, and auth method case-insensitively', () => {
    const entry = user();
    expect(userMatchesQuery(entry, 'ALICE')).toBe(true);
    expect(userMatchesQuery(entry, 'example.com')).toBe(true);
    expect(userMatchesQuery(entry, 'alice nguyen')).toBe(true);
    expect(userMatchesQuery(entry, 'REGULAR')).toBe(true);
    expect(userMatchesQuery(entry, 'LDAP')).toBe(true);
  });

  it('returns false for non-matching queries', () => {
    expect(userMatchesQuery(user(), 'zzz')).toBe(false);
  });

  it('tolerates users with missing optional fields', () => {
    const sparse = user({ email: null, fullName: null, userType: null, authMethod: null });
    expect(userMatchesQuery(sparse, 'alice')).toBe(true);
    expect(userMatchesQuery(sparse, 'example.com')).toBe(false);
  });
});

describe('clientMatchesQuery', () => {
  const client = (overrides: Partial<ClientWorkspace> = {}): ClientWorkspace => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    client: 'alice_game_ws',
    owner: 'alice',
    host: 'alice-workstation',
    root: '/Users/alice/depot/game',
    stream: '//game/main',
    description: "Alice's main game workspace.",
    options: 'noallwrite noclobber nocompress unlocked nomodtime normdir',
    submitOptions: 'submitunchanged',
    lineEnd: 'local',
    clientType: 'writeable',
    streamAtChange: 48_100,
    backup: 'enable',
    clientServerId: null,
    update: 1_738_150_000,
    access: 1_740_086_400,
    ...overrides,
  });

  it('matches every client when the query is empty or blank', () => {
    expect(clientMatchesQuery(client(), '')).toBe(true);
    expect(clientMatchesQuery(client(), '   ')).toBe(true);
  });

  it('matches client name, owner, host, root, stream, and description case-insensitively', () => {
    const entry = client();
    expect(clientMatchesQuery(entry, 'ALICE_GAME')).toBe(true);
    expect(clientMatchesQuery(entry, 'ALICE')).toBe(true);
    expect(clientMatchesQuery(entry, 'WORKSTATION')).toBe(true);
    expect(clientMatchesQuery(entry, '/USERS/ALICE')).toBe(true);
    expect(clientMatchesQuery(entry, '//GAME/MAIN')).toBe(true);
    expect(clientMatchesQuery(entry, 'game workspace')).toBe(true);
  });

  it('returns false for non-matching queries', () => {
    expect(clientMatchesQuery(client(), 'zzz')).toBe(false);
  });

  it('tolerates clients with missing optional fields', () => {
    const sparse = client({ host: null, root: null, stream: null, description: '' });
    expect(clientMatchesQuery(sparse, 'alice_game_ws')).toBe(true);
    expect(clientMatchesQuery(sparse, 'alice')).toBe(true);
    expect(clientMatchesQuery(sparse, '//game')).toBe(false);
  });
});

describe('groupMatchesQuery', () => {
  const group = (overrides: Partial<P4Group> = {}): P4Group => ({
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    group: 'gamedevs',
    maxResults: 50_000,
    maxScanRows: 1_000,
    maxLockTime: 120,
    maxOpenFiles: 100,
    timeout: 300,
    passwordTimeout: 0,
    isSubGroup: false,
    isOwner: true,
    isUser: false,
    maxMemory: 0,
    user: 'gamedevs-owner',
    ...overrides,
  });

  it('matches every group when the query is empty or blank', () => {
    expect(groupMatchesQuery(group(), '')).toBe(true);
    expect(groupMatchesQuery(group(), '   ')).toBe(true);
  });

  it('matches group name and user tag case-insensitively', () => {
    const entry = group();
    expect(groupMatchesQuery(entry, 'GAMEDEVS')).toBe(true);
    expect(groupMatchesQuery(entry, 'gamedevs-owner')).toBe(true);
    expect(groupMatchesQuery(entry, 'OWNER')).toBe(true);
  });

  it('returns false for non-matching queries', () => {
    expect(groupMatchesQuery(group(), 'zzz')).toBe(false);
  });

  it('tolerates groups with missing optional fields', () => {
    const sparse = group({ user: null, maxMemory: null, isOwner: null });
    expect(groupMatchesQuery(sparse, 'gamedevs')).toBe(true);
    expect(groupMatchesQuery(sparse, 'gamedevs-owner')).toBe(false);
  });
});

describe('affectedFileMatchesQuery', () => {
  const file = (overrides: Partial<ChangeAffectedFile> = {}): ChangeAffectedFile => ({
    action: 'integrate',
    depotFile: '//game/main/assets/asset_031.tif#1/release',
    rev: '1/release',
    ...overrides,
  });

  it('matches every affected file when the query is empty or blank', () => {
    expect(affectedFileMatchesQuery(file(), '')).toBe(true);
    expect(affectedFileMatchesQuery(file(), '   ')).toBe(true);
  });

  it('matches action, depot path, and revision case-insensitively', () => {
    const entry = file();
    expect(affectedFileMatchesQuery(entry, 'INTEGRATE')).toBe(true);
    expect(affectedFileMatchesQuery(entry, 'asset_031')).toBe(true);
    expect(affectedFileMatchesQuery(entry, 'release')).toBe(true);
    expect(affectedFileMatchesQuery(entry, '//game/')).toBe(true);
  });

  it('returns false for non-matching queries', () => {
    expect(affectedFileMatchesQuery(file(), 'zzz')).toBe(false);
  });

  it('tolerates files with missing optional fields', () => {
    const sparse = file({ depotFile: null, rev: null });
    expect(affectedFileMatchesQuery(sparse, 'integrate')).toBe(true);
    expect(affectedFileMatchesQuery(sparse, 'asset')).toBe(false);
  });
});

describe('statusBadge', () => {
  it('resolves known changelist statuses to their badge tones', () => {
    expect(statusBadge('submitted')).toContain('emerald');
    expect(statusBadge('pending')).toContain('amber');
    expect(statusBadge('new')).toContain('amber');
    expect(statusBadge('suspended')).toContain('rose');
    expect(statusBadge('deleted')).toContain('rose');
  });

  it('is case- and whitespace-tolerant', () => {
    expect(statusBadge('  SUBMITTED ')).toBe(statusBadge('submitted'));
  });

  it('falls back to a neutral tone for unknown or empty statuses', () => {
    expect(statusBadge('shelved')).toContain('slate');
    expect(statusBadge('')).toContain('slate');
  });
});

describe('commit server filtering helpers', () => {
  it('collects unique, sorted commit server IDs from entities', () => {
    const entities = [
      { commitServer: 'commit-eu-central' },
      { commitServer: 'p4-commit-01' },
      { commitServer: 'commit-eu-central' },
      { commitServer: 'commit-us-west' },
    ];
    expect(uniqueCommitServers(entities)).toEqual([
      'commit-eu-central',
      'commit-us-west',
      'p4-commit-01',
    ]);
  });

  it('prefers the commit group as the primary filter pill identifier', () => {
    const entities = [
      { commitServer: 'p4-commit-01', commitGroup: 'commit-us-west', serverId: 'p4-commit-01' },
      { commitServer: 'p4-commit-02', commitGroup: 'commit-eu-central', serverId: 'p4-commit-02' },
      // Legacy entity without group/server identity falls back to commitServer.
      { commitServer: 'p4-commit-03' },
    ];
    expect(uniqueCommitServers(entities)).toEqual([
      'commit-eu-central',
      'commit-us-west',
      'p4-commit-03',
    ]);
  });

  it('returns an empty option list for empty data', () => {
    expect(uniqueCommitServers([])).toEqual([]);
  });

  it('ignores empty and whitespace-only commit server IDs', () => {
    const entities = [
      { commitServer: 'commit-us-west' },
      { commitServer: '' },
      { commitServer: '   ' },
      { commitServer: 'p4-commit-01' },
      { commitServer: 'commit-us-west' },
    ];
    expect(uniqueCommitServers(entities)).toEqual(['commit-us-west', 'p4-commit-01']);
    expect(uniqueCommitServers([{ commitServer: '' }, { commitServer: '  ' }])).toEqual([]);
  });

  it('collects every distinct identity of an entity', () => {
    expect(
      commitServerIdentities({
        commitServer: 'p4-commit-01',
        commitGroup: 'commit-us-west',
        serverId: 'p4-commit-01',
      }),
    ).toEqual(['commit-us-west', 'p4-commit-01']);
    expect(commitServerIdentities({ commitServer: '' })).toEqual([]);
    expect(commitServerIdentities({ commitServer: '  ', commitGroup: ' g1 ' })).toEqual(['g1']);
  });

  it('treats the empty selection as the All pill matching every server', () => {
    expect(commitServerMatches({ commitServer: 'commit-us-west' }, [])).toBe(true);
    expect(commitServerMatches({ commitServer: 'commit-eu-central' }, [])).toBe(true);
  });

  it('matches only the selected commit servers', () => {
    const selected = ['commit-us-west', 'commit-eu-central'];
    expect(commitServerMatches({ commitServer: 'commit-us-west' }, selected)).toBe(true);
    expect(commitServerMatches({ commitServer: 'commit-eu-central' }, selected)).toBe(true);
    expect(commitServerMatches({ commitServer: 'p4-commit-01' }, selected)).toBe(false);
  });

  it('matches entities by any of their commit-server identities', () => {
    // Pills are built from commit groups, but rows may still match by server
    // ID or commit server name when the group identity is absent.
    const depot = {
      commitServer: 'p4-commit-01',
      commitGroup: 'commit-us-west',
      serverId: 'p4-commit-01',
    };
    expect(commitServerMatches(depot, ['commit-us-west'])).toBe(true);
    expect(commitServerMatches(depot, ['p4-commit-01'])).toBe(true);
    expect(commitServerMatches(depot, ['commit-eu-central'])).toBe(false);
  });

  it('matches selected servers even when the entity ID has stray whitespace', () => {
    // `uniqueCommitServers` trims IDs when building pills; matching must
    // tolerate the same whitespace on the entity side.
    const selected = ['commit-us-west'];
    expect(commitServerMatches({ commitServer: 'commit-us-west' }, selected)).toBe(true);
    expect(commitServerMatches({ commitServer: '  commit-us-west  ' }, selected)).toBe(true);
    expect(commitServerMatches({ commitServer: '\tcommit-eu-central' }, selected)).toBe(false);
  });

  it('matches selected servers even when the selection has stray whitespace', () => {
    // Selected pill values are trimmed on both sides, as documented.
    const selected = ['  commit-us-west  '];
    expect(commitServerMatches({ commitServer: 'commit-us-west' }, selected)).toBe(true);
    expect(commitServerMatches({ commitServer: 'commit-eu-central' }, selected)).toBe(false);
  });

  it('narrows a multi-server dataset the way the views combine filters', () => {
    const rows = [
      { commitServer: 'p4-commit-01', commitGroup: 'commit-us-west', name: 'game' },
      { commitServer: 'p4-commit-02', commitGroup: 'commit-eu-central', name: 'tools' },
      { commitServer: 'p4-commit-03', commitGroup: 'commit-us-west', name: 'docs' },
    ];
    // Pills carry commit-group identifiers; rows from two different commit
    // servers in the same group both stay visible.
    const visible = rows.filter((row) =>
      commitServerMatches(row, ['commit-us-west', 'commit-eu-central']),
    );
    expect(visible.map((row) => row.name)).toEqual(['game', 'tools', 'docs']);
    const usOnly = rows.filter((row) => commitServerMatches(row, ['commit-us-west']));
    expect(usOnly.map((row) => row.name)).toEqual(['game', 'docs']);
    // With All selected everything stays visible again.
    expect(rows.filter((row) => commitServerMatches(row, []))).toHaveLength(3);
  });
});

describe('sizes helpers', () => {
  it('formats byte counts cleanly', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(-10)).toBe('0 B');
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(1024)).toBe('1.0 KiB');
    expect(formatBytes(1024 ** 2 * 2.5)).toBe('2.5 MiB');
    expect(formatBytes(1024 ** 3 * 3.25)).toBe('3.3 GiB');
  });

  it('matches sizes by path, commit server, commit group, and error', () => {
    const entry: PathSize = {
      commitServer: 'commit-us-west',
      commitGroup: 'commit-us-west',
      serverId: 'commit-us-west',
      path: '//game/...',
      fileCount: 100,
      fileSize: 2048,
      blockCount: 4,
      error: null,
    };
    expect(sizeMatchesQuery(entry, '')).toBe(true);
    expect(sizeMatchesQuery(entry, 'game')).toBe(true);
    expect(sizeMatchesQuery(entry, 'US-WEST')).toBe(true);
    expect(sizeMatchesQuery(entry, 'tools')).toBe(false);

    const errored: PathSize = {
      ...entry,
      error: "You don't have permission for this operation.",
    };
    expect(sizeMatchesQuery(errored, 'permission')).toBe(true);
  });
});

describe('protectEntryMatchesQuery', () => {
  const entry: ProtectEntry = {
    index: 3,
    access: 'read',
    kind: 'group',
    name: 'contractors',
    host: '10.0.0.0/8',
    path: '-//engine/security/...',
    raw: 'read group contractors 10.0.0.0/8 -//engine/security/...',
  };

  it('matches empty queries', () => {
    expect(protectEntryMatchesQuery(entry, '')).toBe(true);
    expect(protectEntryMatchesQuery(entry, '   ')).toBe(true);
  });

  it('matches index, access, kind, name, host, and path case-insensitively', () => {
    expect(protectEntryMatchesQuery(entry, '3')).toBe(true);
    expect(protectEntryMatchesQuery(entry, 'READ')).toBe(true);
    expect(protectEntryMatchesQuery(entry, 'group')).toBe(true);
    expect(protectEntryMatchesQuery(entry, 'CONTRACT')).toBe(true);
    expect(protectEntryMatchesQuery(entry, '10.0.0')).toBe(true);
    expect(protectEntryMatchesQuery(entry, 'security')).toBe(true);
  });

  it('rejects non-matching queries', () => {
    expect(protectEntryMatchesQuery(entry, 'super')).toBe(false);
    expect(protectEntryMatchesQuery(entry, '//tools')).toBe(false);
  });
});
