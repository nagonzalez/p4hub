import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import CountersView from './CountersView';
import type { Counter, HealthStatus, ServerNode, TopologySnapshot } from './types';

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

function makeCounter(
  overrides: Partial<Counter> & Pick<Counter, 'commitServer' | 'name'>,
): Counter {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    value: 0,
    description: null,
    ...overrides,
  };
}

const FIXTURE_COUNTERS: Counter[] = [
  makeCounter({
    commitServer: 'p4-commit-01',
    name: 'db.stat.commit',
    value: 2_481_930,
    description: 'Number of commits made',
  }),
  makeCounter({
    commitServer: 'p4-commit-01',
    name: 'counters.users',
    value: 412,
    description: 'Current users connected to the server',
  }),
  makeCounter({
    commitServer: 'p4-commit-02',
    name: 'db.stat.reopen',
    value: 1_042_558,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(countersResponse: Response = jsonResponse(FIXTURE_COUNTERS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/counters')) {
      return countersResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/counters` fetch call made so far. */
function countersFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/counters'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('CountersView', () => {
  it('loads counters from an unfiltered /api/v1/counters URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<CountersView />);

    await waitFor(() => expect(screen.getByText('db.stat.commit')).toBeInTheDocument());
    expect(screen.getByText('counters.users')).toBeInTheDocument();
    expect(screen.getByText('db.stat.reopen')).toBeInTheDocument();
    expect(countersFetchUrls(fetchMock)).toContain('/api/v1/counters');

    // The real `p4 -ztag counters` fields render: values, descriptions, and
    // the em-dash fallback for counters without a description.
    const table = screen.getByRole('table');
    expect(within(table).getByText('2,481,930')).toBeInTheDocument();
    expect(within(table).getByText('1,042,558')).toBeInTheDocument();
    expect(within(table).getByText('Number of commits made')).toBeInTheDocument();
    expect(within(table).getAllByText('—').length).toBeGreaterThan(0);
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<CountersView />);

    await waitFor(() => expect(screen.getByText('db.stat.commit')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(countersFetchUrls(fetchMock)).toContain(
        '/api/v1/counters?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of countersFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/counters&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<CountersView />);

    await waitFor(() => expect(screen.getByText('db.stat.commit')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(countersFetchUrls(fetchMock)).toContain(
        '/api/v1/counters?commitGroup=p4-commit-01',
      );
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(countersFetchUrls(fetchMock)).toContain(
        '/api/v1/counters?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<CountersView />);

    await waitFor(() => expect(screen.getByText('db.stat.reopen')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search perforce counters/i }),
      'commits made',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('db.stat.commit')).toBeInTheDocument();
    expect(within(table).queryByText('db.stat.reopen')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('shows the empty state with the super/admin permission hint when no counters are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<CountersView />);

    expect(await screen.findByText('No Perforce counters reported.')).toBeInTheDocument();
    expect(screen.getByText(/p4 counters/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows an error banner when the counters endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<CountersView />);

    expect(
      await screen.findByText(/Unable to load Perforce counters from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/counters')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<CountersView />);

    await waitFor(() => expect(screen.getByText('db.stat.commit')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(countersFetchUrls(fetchMock)).toContain('/api/v1/counters?refresh=true');
    });
  });
});