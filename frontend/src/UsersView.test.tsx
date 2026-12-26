import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import UsersView from './UsersView';
import type { HealthStatus, P4User, ServerNode, TopologySnapshot } from './types';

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

function makeUser(overrides: Partial<P4User> & Pick<P4User, 'commitServer' | 'user'>): P4User {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    email: null,
    fullName: null,
    update: 1_700_000_000,
    access: 1_700_000_000,
    accessCount: 42,
    userType: 'regular',
    authMethod: 'perforce',
    ...overrides,
  };
}

const FIXTURE_USERS: P4User[] = [
  makeUser({
    commitServer: 'p4-commit-01',
    user: 'alice',
    email: 'alice@example.com',
    fullName: 'Alice Example',
  }),
  makeUser({
    commitServer: 'p4-commit-02',
    user: 'bob',
    email: 'bob@example.com',
    fullName: 'Bob Builder',
    userType: 'service',
    authMethod: 'ldap',
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(usersResponse: Response = jsonResponse(FIXTURE_USERS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/users')) {
      return usersResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/users` fetch call made so far. */
function usersFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/users'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('UsersView', () => {
  it('loads users from an unfiltered /api/v1/users URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<UsersView />);

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());
    expect(screen.getByText('bob')).toBeInTheDocument();
    expect(usersFetchUrls(fetchMock)).toContain('/api/v1/users');
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<UsersView />);

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(usersFetchUrls(fetchMock)).toContain('/api/v1/users?commitGroup=p4-commit-02');
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of usersFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/users&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<UsersView />);

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(usersFetchUrls(fetchMock)).toContain('/api/v1/users?commitGroup=p4-commit-01');
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(usersFetchUrls(fetchMock)).toContain(
        '/api/v1/users?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<UsersView />);

    await waitFor(() => expect(screen.getByText('bob')).toBeInTheDocument());

    await user.type(screen.getByRole('searchbox', { name: /search perforce users/i }), 'alice');

    const table = screen.getByRole('table');
    expect(within(table).getByText('alice')).toBeInTheDocument();
    expect(within(table).queryByText('bob')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('shows the empty state when no users are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<UsersView />);

    expect(await screen.findByText('No Perforce users found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 users/)).toBeInTheDocument();
  });

  it('shows an error banner when the users endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<UsersView />);

    expect(
      await screen.findByText(/Unable to load Perforce users from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/users')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<UsersView />);

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(usersFetchUrls(fetchMock)).toContain('/api/v1/users?refresh=true');
    });
  });
});
