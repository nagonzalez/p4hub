import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import DiskspaceView from './DiskspaceView';
import type { DiskSpace, HealthStatus, ServerNode, TopologySnapshot } from './types';
import { formatBytes } from './utils';

function makeServerNode(id: string): ServerNode {
  return {
    id,
    name: id,
    commitGroup: id,
    serverId: id,
    role: 'commit-server',
    region: 'us-east-1',
    address: 'ssl:p4hub.internal:1666',
    version: 'P4SERVER/p4hub 1',
    status: 'healthy' as HealthStatus,
    parentId: null,
    replicationLagMs: 0,
    activeUsers: 0,
    activeCommands: 0,
    uptimeSeconds: 0,
    cpuPercent: 0,
    memoryPercent: 0,
  };
}

function makeTopology(commitGroups: string[]): TopologySnapshot {
  return {
    provider: 'mock',
    summary: {
      totalServers: commitGroups.length,
      commitServerCount: commitGroups.length,
      healthyServers: commitGroups.length,
      degradedServers: 0,
      offlineServers: 0,
      totalActiveUsers: 0,
      totalActiveCommands: 0,
      maxReplicationLagMs: 0,
    },
    servers: commitGroups.map(makeServerNode),
    groups: commitGroups.map((commitGroup) => ({
      commitGroup,
      serverId: commitGroup,
      commitServer: makeServerNode(commitGroup),
      members: [],
      memberCount: 1,
    })),
  };
}

function makeDiskSpace(
  overrides: Partial<DiskSpace> & Pick<DiskSpace, 'commitServer' | 'filesystemType'>,
): DiskSpace {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    size: 916_109_312,
    used: 87_539_712,
    avail: 828_569_600,
    usedPct: '9.56',
    mountPoint: `/opt/perforce/servers/${overrides.commitServer}`,
    ...overrides,
  };
}

const FIXTURE_DISKSPACE: DiskSpace[] = [
  makeDiskSpace({ commitServer: 'p4-commit-01', filesystemType: 'external' }),
  makeDiskSpace({
    commitServer: 'p4-commit-01',
    filesystemType: 'ext4',
    size: 462_755_328,
    used: 5_242_880,
    avail: 457_512_448,
    usedPct: '1.12',
    mountPoint: '/var/opt/perforce/journal',
  }),
  makeDiskSpace({
    commitServer: 'p4-commit-02',
    filesystemType: 'external',
    size: 1_073_741_824,
    used: 214_748_364,
    avail: 858_993_460,
    usedPct: '20.00',
    mountPoint: '/opt/perforce/servers/p4-commit-02',
  }),
  // Servers may omit optional fields; they render as em dashes instead of
  // breaking the row.
  makeDiskSpace({
    commitServer: 'p4-commit-02',
    filesystemType: 'xfs',
    size: null,
    used: null,
    avail: null,
    usedPct: null,
    mountPoint: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(diskspaceResponse: Response = jsonResponse(FIXTURE_DISKSPACE)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/diskspace')) {
      return diskspaceResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/diskspace` fetch call made so far. */
function diskspaceFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/diskspace'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('DiskspaceView', () => {
  it('loads disk space entries from an unfiltered /api/v1/diskspace URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<DiskspaceView />);

    await waitFor(() =>
      expect(screen.getByText('/var/opt/perforce/journal')).toBeInTheDocument(),
    );
    expect(screen.getByText('/opt/perforce/servers/p4-commit-01')).toBeInTheDocument();
    expect(diskspaceFetchUrls(fetchMock)).toContain('/api/v1/diskspace');

    const table = screen.getByRole('table');
    // Byte counts render through the shared formatter; commit server
    // attribution is visible.
    expect(within(table).getAllByText(formatBytes(916_109_312)).length).toBeGreaterThan(0);
    expect(within(table).getAllByText(formatBytes(462_755_328)).length).toBeGreaterThan(0);
    // Two commit servers report an `external` root filesystem.
    expect(within(table).getAllByText('external')).toHaveLength(2);
    expect(within(table).getByText('ext4')).toBeInTheDocument();
    expect(within(table).getByText('xfs')).toBeInTheDocument();
    expect(within(table).getAllByText('p4-commit-01').length).toBeGreaterThan(0);
    expect(within(table).getAllByText('p4-commit-02').length).toBeGreaterThan(0);
    // The raw used percentage renders with a percent suffix.
    expect(within(table).getByText('9.56%')).toBeInTheDocument();
    expect(within(table).getByText('1.12%')).toBeInTheDocument();
    expect(within(table).getByText('20.00%')).toBeInTheDocument();

    // Optional fields omitted by a server fall back to em dashes (the
    // minimal record omits mount point, size, used, available, and used %).
    expect(within(table).getAllByText('—').length).toBeGreaterThanOrEqual(4);
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<DiskspaceView />);

    await waitFor(() =>
      expect(screen.getByText('/var/opt/perforce/journal')).toBeInTheDocument(),
    );

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(diskspaceFetchUrls(fetchMock)).toContain(
        '/api/v1/diskspace?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of diskspaceFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/diskspace&/);
    }
  });

  it('filters rows client-side via the search box across mount points and types', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<DiskspaceView />);

    await waitFor(() =>
      expect(screen.getByText('/var/opt/perforce/journal')).toBeInTheDocument(),
    );

    await user.type(
      screen.getByRole('searchbox', { name: /search disk space/i }),
      'journal',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('/var/opt/perforce/journal')).toBeInTheDocument();
    expect(within(table).queryByText('/opt/perforce/servers/p4-commit-01')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 4')).toBeInTheDocument();
  });

  it('shows the empty state with the super permission hint when no entries are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<DiskspaceView />);

    expect(
      await screen.findByText(/No disk space reported\./),
    ).toBeInTheDocument();
    expect(screen.getByText(/p4 diskspace/)).toBeInTheDocument();
    expect(screen.getByText(/super access/)).toBeInTheDocument();
  });

  it('shows an error banner when the diskspace endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<DiskspaceView />);

    expect(
      await screen.findByText(/Unable to load disk space from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/diskspace')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<DiskspaceView />);

    await waitFor(() =>
      expect(screen.getByText('/var/opt/perforce/journal')).toBeInTheDocument(),
    );

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(diskspaceFetchUrls(fetchMock)).toContain('/api/v1/diskspace?refresh=true');
    });
  });
});