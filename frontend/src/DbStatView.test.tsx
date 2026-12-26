import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import DbStatView from './DbStatView';
import type { DbStatRow, HealthStatus, ServerNode, TopologySnapshot } from './types';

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

function makeRow(
  overrides: Partial<DbStatRow> & Pick<DbStatRow, 'commitServer' | 'dbType'>,
): DbStatRow {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    numRows: 100,
    numObjects: 42,
    ...overrides,
  };
}

const FIXTURE_ROWS: DbStatRow[] = [
  makeRow({ commitServer: 'p4-commit-01', dbType: 'db.master', numRows: 4821, numObjects: 3120 }),
  makeRow({
    commitServer: 'p4-commit-02',
    dbType: 'db.have',
    numRows: 7215,
    numObjects: 7040,
  }),
  makeRow({ commitServer: 'p4-commit-02', dbType: 'db.locks', numRows: 0, numObjects: null }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(rowsResponse: Response = jsonResponse(FIXTURE_ROWS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/dbstat')) {
      return rowsResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/dbstat` fetch call made so far. */
function dbStatFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/dbstat'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('DbStatView', () => {
  it('loads dbstat rows from an unfiltered /api/v1/dbstat URL and renders them', async () => {
    const fetchMock = mockFetch();
    render(<DbStatView />);

    await waitFor(() => expect(screen.getByText('db.master')).toBeInTheDocument());
    expect(screen.getByText('db.have')).toBeInTheDocument();
    expect(dbStatFetchUrls(fetchMock)).toContain('/api/v1/dbstat');

    // The real `p4 -ztag dbstat` fields render: counts are localized and
    // every row carries its commit server badge.
    const table = screen.getByRole('table');
    expect(within(table).getByText('4,821')).toBeInTheDocument();
    expect(within(table).getByText('3,120')).toBeInTheDocument();
    expect(within(table).getAllByText('p4-commit-01').length).toBeGreaterThan(0);
    expect(within(table).getAllByText('p4-commit-02').length).toBeGreaterThan(0);
  });

  it('renders em-dashes for optional counts the server omitted', async () => {
    mockFetch();
    render(<DbStatView />);

    await waitFor(() => expect(screen.getByText('db.locks')).toBeInTheDocument());
    const table = screen.getByRole('table');
    const locksRow = within(table)
      .getByText('db.locks')
      .closest('tr') as HTMLElement;
    expect(within(locksRow).getAllByText('—').length).toBe(1);
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<DbStatView />);

    await waitFor(() => expect(screen.getByText('db.master')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(dbStatFetchUrls(fetchMock)).toContain(
        '/api/v1/dbstat?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of dbStatFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/dbstat&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<DbStatView />);

    await waitFor(() => expect(screen.getByText('db.master')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(dbStatFetchUrls(fetchMock)).toContain(
        '/api/v1/dbstat?commitGroup=p4-commit-01',
      );
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(dbStatFetchUrls(fetchMock)).toContain(
        '/api/v1/dbstat?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<DbStatView />);

    await waitFor(() => expect(screen.getByText('db.have')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search perforce database table statistics/i }),
      'master',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('db.master')).toBeInTheDocument();
    expect(within(table).queryByText('db.have')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('shows the empty state with the super/admin permission hint when no rows are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<DbStatView />);

    expect(
      await screen.findByText('No Perforce database table statistics found.'),
    ).toBeInTheDocument();
    expect(screen.getByText(/p4 dbstat/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows an error banner when the dbstat endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<DbStatView />);

    expect(
      await screen.findByText(/Unable to load Perforce database statistics from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/dbstat')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<DbStatView />);

    await waitFor(() => expect(screen.getByText('db.master')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(dbStatFetchUrls(fetchMock)).toContain('/api/v1/dbstat?refresh=true');
    });
  });
});