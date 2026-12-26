import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import LockStatView from './LockStatView';
import type { HealthStatus, P4LockStat, ServerNode, TopologySnapshot } from './types';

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

function makeLockStat(
  overrides: Partial<P4LockStat> & Pick<P4LockStat, 'commitServer' | 'table'>,
): P4LockStat {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    lockType: 'read',
    ...overrides,
  };
}

// Real `p4 lockstat` shape: one entry per locked table, naming the lock
// operation the table is held for. The two `db.working` entries mirror a
// real capture in which the same table is read- and write-locked at the
// same time, so both entries must render.
const FIXTURE_LOCKSTAT: P4LockStat[] = [
  makeLockStat({ commitServer: 'p4-commit-01', table: 'db.user', lockType: 'read' }),
  makeLockStat({ commitServer: 'p4-commit-01', table: 'db.working', lockType: 'write' }),
  makeLockStat({ commitServer: 'p4-commit-01', table: 'db.working', lockType: 'read' }),
  makeLockStat({ commitServer: 'p4-commit-02', table: 'db.change', lockType: 'read' }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(
  data: unknown,
  ok = true,
  status = 200,
  headers: Record<string, string> = {},
): Response {
  return { ok, status, json: async () => data, headers: new Headers(headers) } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(lockstatResponse: Response = jsonResponse(FIXTURE_LOCKSTAT)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/lockstat')) {
      return lockstatResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/lockstat` fetch call made so far. */
function lockstatFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/lockstat'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('LockStatView', () => {
  it('loads database locks from an unfiltered /api/v1/lockstat URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<LockStatView />);

    await waitFor(() => expect(screen.getByText('db.user')).toBeInTheDocument());
    expect(screen.getByText('db.change')).toBeInTheDocument();
    expect(lockstatFetchUrls(fetchMock)).toContain('/api/v1/lockstat');
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<LockStatView />);

    await waitFor(() => expect(screen.getByText('db.user')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(lockstatFetchUrls(fetchMock)).toContain(
        '/api/v1/lockstat?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of lockstatFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/lockstat&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<LockStatView />);

    await waitFor(() => expect(screen.getByText('db.user')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(lockstatFetchUrls(fetchMock)).toContain(
        '/api/v1/lockstat?commitGroup=p4-commit-01',
      );
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(lockstatFetchUrls(fetchMock)).toContain(
        '/api/v1/lockstat?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<LockStatView />);

    await waitFor(() => expect(screen.getByText('db.change')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search perforce database locks/i }),
      'working',
    );

    const table = screen.getByRole('table');
    // Both `db.working` entries (read- and write-locked) survive the search.
    expect(within(table).getAllByText('db.working')).toHaveLength(2);
    expect(within(table).queryByText('db.user')).not.toBeInTheDocument();
    expect(screen.getByText('2 of 4')).toBeInTheDocument();
  });

  it('renders a lock-type badge per entry, keeping same-table entries distinct', async () => {
    mockFetch();
    render(<LockStatView />);

    await waitFor(() => expect(screen.getByText('db.user')).toBeInTheDocument());
    // The same table can appear twice with different lock types (real
    // `p4 lockstat` reports read- and write-locks simultaneously).
    const workingRows = screen.getAllByText('db.working');
    expect(workingRows).toHaveLength(2);
    const writeRow = workingRows[0].closest('tr') as HTMLElement;
    const readRow = workingRows[1].closest('tr') as HTMLElement;
    expect(within(writeRow).getByText('write')).toBeInTheDocument();
    expect(within(readRow).getByText('read')).toBeInTheDocument();
    // A quiet read lock renders its own badge.
    const userRow = screen.getByText('db.user').closest('tr') as HTMLElement;
    expect(within(userRow).getByText('read')).toBeInTheDocument();
  });

  it('shows the empty state when no tables are locked', async () => {
    mockFetch(jsonResponse([]));
    render(<LockStatView />);

    expect(
      await screen.findByText('No tables are currently locked on the selected commit servers.'),
    ).toBeInTheDocument();
    expect(screen.getByText(/p4 lockstat/)).toBeInTheDocument();
  });

  it('surfaces commit servers that denied p4 lockstat via the response header', async () => {
    mockFetch(
      jsonResponse(FIXTURE_LOCKSTAT, true, 200, {
        'x-p4hub-skipped-servers': 'p4-commit-03',
      }),
    );
    render(<LockStatView />);

    // Rows still render, but the partial result is announced.
    expect(await screen.findByText(/Partial results/)).toHaveTextContent('p4-commit-03');
    expect(screen.getByText('db.user')).toBeInTheDocument();
  });

  it('shows an error banner when the lockstat endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<LockStatView />);

    expect(
      await screen.findByText(/Unable to load database locks from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/lockstat')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<LockStatView />);

    await waitFor(() => expect(screen.getByText('db.user')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(lockstatFetchUrls(fetchMock)).toContain('/api/v1/lockstat?refresh=true');
    });
  });
});
