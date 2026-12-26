import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import RemotesView from './RemotesView';
import type { HealthStatus, P4Remote, ServerNode, TopologySnapshot } from './types';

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

function makeRemote(
  overrides: Partial<P4Remote> & Pick<P4Remote, 'commitServer' | 'remote'>,
): P4Remote {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    service: 'p4web',
    address: 'http://p4webs.internal.example.com:1667/',
    update: 1_738_150_000,
    access: 1_740_086_400,
    description: 'Web access to depot browsing',
    ...overrides,
  };
}

const FIXTURE_REMOTES: P4Remote[] = [
  makeRemote({
    commitServer: 'p4-commit-01',
    remote: 'p4webs',
  }),
  makeRemote({
    commitServer: 'p4-commit-02',
    remote: 'p4p-proxy',
    service: null,
    address: null,
    update: null,
    access: null,
    description: '',
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(remotesResponse: Response = jsonResponse(FIXTURE_REMOTES)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/remotes')) {
      return remotesResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/remotes` fetch call made so far. */
function remotesFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/remotes'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('RemotesView', () => {
  it('loads remotes from an unfiltered /api/v1/remotes URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<RemotesView />);

    await waitFor(() => expect(screen.getByText('p4webs')).toBeInTheDocument());
    expect(screen.getByText('p4p-proxy')).toBeInTheDocument();
    expect(remotesFetchUrls(fetchMock)).toContain('/api/v1/remotes');

    // The real `p4 -ztag remotes` fields render: service, address, description.
    const table = screen.getByRole('table');
    expect(within(table).getByText('p4web')).toBeInTheDocument();
    expect(
      within(table).getByText('http://p4webs.internal.example.com:1667/'),
    ).toBeInTheDocument();
    expect(within(table).getByText('Web access to depot browsing')).toBeInTheDocument();
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<RemotesView />);

    await waitFor(() => expect(screen.getByText('p4webs')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(remotesFetchUrls(fetchMock)).toContain('/api/v1/remotes?commitGroup=p4-commit-02');
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of remotesFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/remotes&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<RemotesView />);

    await waitFor(() => expect(screen.getByText('p4webs')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(remotesFetchUrls(fetchMock)).toContain('/api/v1/remotes?commitGroup=p4-commit-01');
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(remotesFetchUrls(fetchMock)).toContain(
        '/api/v1/remotes?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<RemotesView />);

    await waitFor(() => expect(screen.getByText('p4p-proxy')).toBeInTheDocument());

    await user.type(screen.getByRole('searchbox', { name: /search perforce remotes/i }), 'p4webs');

    const table = screen.getByRole('table');
    expect(within(table).getByText('p4webs')).toBeInTheDocument();
    expect(within(table).queryByText('p4p-proxy')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('shows em-dashes for optional fields some servers omit', async () => {
    mockFetch();
    render(<RemotesView />);

    await waitFor(() => expect(screen.getByText('p4p-proxy')).toBeInTheDocument());

    // Bare remotes render em-dashes for service/address/timestamps.
    const table = screen.getByRole('table');
    const dashes = within(table).getAllByText('—');
    expect(dashes.length).toBeGreaterThanOrEqual(4);
  });

  it('shows the empty state with the super/admin permission hint when no remotes are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<RemotesView />);

    expect(await screen.findByText('No Perforce remotes found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 remotes/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows an error banner when the remotes endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<RemotesView />);

    expect(
      await screen.findByText(/Unable to load Perforce remotes from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/remotes')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<RemotesView />);

    await waitFor(() => expect(screen.getByText('p4webs')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(remotesFetchUrls(fetchMock)).toContain('/api/v1/remotes?refresh=true');
    });
  });
});