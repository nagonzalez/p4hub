import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import FixesView from './FixesView';
import type { Fix, HealthStatus, ServerNode, TopologySnapshot } from './types';
import { formatTimestamp } from './utils';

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

function makeFix(
  overrides: Partial<Fix> & Pick<Fix, 'commitServer' | 'fix' | 'change'>,
): Fix {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    time: 1_740_086_400,
    user: 'alice',
    client: 'alice_game_ws',
    status: 'submitted',
    description: 'Fix the thing.',
    ...overrides,
  };
}

const FIX_TIME = 1_740_086_400;

const FIXTURE_FIXES: Fix[] = [
  makeFix({
    commitServer: 'p4-commit-01',
    fix: '1042',
    change: 48_231,
    time: FIX_TIME,
    description: 'Fix terrain seam crash on coastal biome load.',
  }),
  makeFix({
    commitServer: 'p4-commit-01',
    fix: 'JIRA-4711',
    change: 48_230,
    time: FIX_TIME - 86_400,
    user: 'bob',
    client: 'bob_engine_ws',
    description: 'Fix platform crash on renderer shutdown.',
  }),
  makeFix({
    commitServer: 'p4-commit-02',
    fix: '2087',
    change: 48_229,
    time: FIX_TIME - 172_800,
    user: 'carol',
    client: 'carol_tools_ws',
    description: 'Fix CI image digest drift.',
  }),
  // The same job fixed on a second commit server: rows are never keyed by
  // job ID alone.
  makeFix({
    commitServer: 'p4-commit-02',
    fix: '1042',
    change: 48_226,
    time: FIX_TIME - 345_600,
    user: 'carol',
    client: 'carol_tools_ws',
    description: 'Fix terrain seam crash (EU integration backport).',
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(fixesResponse: Response = jsonResponse(FIXTURE_FIXES)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/fixes')) {
      return fixesResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/fixes` fetch call made so far. */
function fixesFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/fixes'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('FixesView', () => {
  it('loads job fixes from an unfiltered /api/v1/fixes URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<FixesView />);

    await waitFor(() => expect(screen.getAllByText('1042').length).toBeGreaterThan(0));
    expect(screen.getByText('JIRA-4711')).toBeInTheDocument();
    expect(fixesFetchUrls(fetchMock)).toContain('/api/v1/fixes');

    const table = screen.getByRole('table');
    // The fixing changelist number is visible alongside the job ID.
    expect(within(table).getByText('48231')).toBeInTheDocument();
    expect(within(table).getByText('48226')).toBeInTheDocument();
    // Commit server attribution is visible on every row.
    expect(within(table).getAllByText('p4-commit-01').length).toBeGreaterThan(0);
    expect(within(table).getAllByText('p4-commit-02').length).toBeGreaterThan(0);
    // Populated timestamps render through the shared formatter.
    expect(within(table).getByText(formatTimestamp(FIX_TIME))).toBeInTheDocument();
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<FixesView />);

    await waitFor(() => expect(screen.getAllByText('1042').length).toBeGreaterThan(0));

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(fixesFetchUrls(fetchMock)).toContain(
        '/api/v1/fixes?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of fixesFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/fixes&/);
    }
  });

  it('filters rows client-side via the search box across job IDs and descriptions', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<FixesView />);

    await waitFor(() => expect(screen.getAllByText('1042').length).toBeGreaterThan(0));

    await user.type(
      screen.getByRole('searchbox', { name: /search job fixes/i }),
      'terrain',
    );

    const table = screen.getByRole('table');
    // Both servers' backports of job 1042 match; the CI image fix does not.
    expect(within(table).getByText('48231')).toBeInTheDocument();
    expect(within(table).getByText('48226')).toBeInTheDocument();
    expect(within(table).queryByText('48229')).not.toBeInTheDocument();
    expect(screen.getByText('2 of 4')).toBeInTheDocument();
  });

  it('shows the empty state when no fixes are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<FixesView />);

    expect(await screen.findByText(/No job fixes reported\./)).toBeInTheDocument();
    expect(screen.getByText(/p4 fixes/)).toBeInTheDocument();
  });

  it('shows an error banner when the fixes endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<FixesView />);

    expect(
      await screen.findByText(/Unable to load job fixes from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/fixes')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<FixesView />);

    await waitFor(() => expect(screen.getAllByText('1042').length).toBeGreaterThan(0));

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(fixesFetchUrls(fetchMock)).toContain('/api/v1/fixes?refresh=true');
    });
  });
});