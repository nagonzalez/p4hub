import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ClientsView from './ClientsView';
import type { ClientWorkspace, HealthStatus, ServerNode, TopologySnapshot } from './types';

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

function makeClient(
  overrides: Partial<ClientWorkspace> & Pick<ClientWorkspace, 'commitServer' | 'client'>,
): ClientWorkspace {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    owner: 'alice',
    host: 'alice-workstation',
    root: '/Users/alice/depot/game',
    stream: '//game/main',
    description: "Alice's main game workspace for daily terrain work.",
    options: 'noallwrite noclobber nocompress unlocked nomodtime normdir',
    submitOptions: 'submitunchanged',
    lineEnd: 'local',
    clientType: 'stream',
    streamAtChange: 48_100,
    backup: 1_739_900_000,
    clientServerId: null,
    update: 1_738_150_000,
    access: 1_740_086_400,
    ...overrides,
  };
}

const FIXTURE_CLIENTS: ClientWorkspace[] = [
  makeClient({ commitServer: 'p4-commit-01', client: 'alice_game_ws' }),
  makeClient({
    commitServer: 'p4-commit-02',
    client: 'franz_tools_ws',
    owner: 'franz',
    host: 'franz-workstation',
    root: '/Users/franz/depot/tools',
    stream: '//tools/main',
    description: "Franz's tools workspace.",
    update: 1_737_900_000,
    access: 1_740_172_800,
  }),
  // A CI/service client omitting the optional host/root/stream fields.
  makeClient({
    commitServer: 'p4-commit-01',
    client: 'build-service',
    owner: 'build-service',
    host: null,
    root: null,
    stream: null,
    description: '',
    clientType: null,
    streamAtChange: null,
    backup: null,
    clientServerId: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(clientsResponse: Response = jsonResponse(FIXTURE_CLIENTS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/clients')) {
      return clientsResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/clients` fetch call made so far. */
function clientsFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/clients'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('ClientsView', () => {
  it('loads clients from an unfiltered /api/v1/clients URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<ClientsView />);

    await waitFor(() => expect(screen.getByText('alice_game_ws')).toBeInTheDocument());
    expect(screen.getByText('franz_tools_ws')).toBeInTheDocument();
    // `build-service` renders in both the client and owner cells.
    expect(screen.getAllByText('build-service').length).toBeGreaterThan(0);
    expect(clientsFetchUrls(fetchMock)).toContain('/api/v1/clients');
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ClientsView />);

    await waitFor(() => expect(screen.getByText('alice_game_ws')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(clientsFetchUrls(fetchMock)).toContain(
        '/api/v1/clients?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of clientsFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/clients&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ClientsView />);

    await waitFor(() => expect(screen.getByText('alice_game_ws')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(clientsFetchUrls(fetchMock)).toContain(
        '/api/v1/clients?commitGroup=p4-commit-01',
      );
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(clientsFetchUrls(fetchMock)).toContain(
        '/api/v1/clients?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<ClientsView />);

    await waitFor(() => expect(screen.getByText('franz_tools_ws')).toBeInTheDocument());

    await user.type(screen.getByRole('searchbox', { name: /search perforce clients/i }), 'franz');

    const table = screen.getByRole('table');
    expect(within(table).getByText('franz_tools_ws')).toBeInTheDocument();
    expect(within(table).queryByText('alice_game_ws')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('renders optional fields of CI/service clients as em-dashes without breaking rows', async () => {
    mockFetch();
    render(<ClientsView />);

    await waitFor(() =>
      expect(screen.getAllByText('build-service').length).toBeGreaterThan(0),
    );

    // The workspace name and owner both render `build-service`; the row is
    // the first match.
    const row = screen.getAllByText('build-service')[0].closest('tr');
    expect(row).not.toBeNull();
    // Host, root, and stream are all omitted for this client: three em-dash
    // placeholders render instead of crashing the table.
    expect(within(row as HTMLElement).getAllByText('—').length).toBeGreaterThanOrEqual(3);
  });

  it('renders the workspace description and matches description-only searches', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<ClientsView />);

    await waitFor(() => expect(screen.getByText('alice_game_ws')).toBeInTheDocument());

    // The description is visible under the workspace name so description
    // search matches always have visible, explaining text.
    const table = screen.getByRole('table');
    expect(
      within(table).getByText("Alice's main game workspace for daily terrain work."),
    ).toBeInTheDocument();

    // "terrain" exists solely in alice's description: the search still
    // surfaces her row, and the matched text is visible in it.
    await user.type(screen.getByRole('searchbox', { name: /search perforce clients/i }), 'terrain');
    expect(within(table).getByText('alice_game_ws')).toBeInTheDocument();
    expect(within(table).queryByText('franz_tools_ws')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('shows the empty state when no clients are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<ClientsView />);

    expect(await screen.findByText('No Perforce client workspaces found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 clients/)).toBeInTheDocument();
  });

  it('shows an error banner when the clients endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<ClientsView />);

    expect(
      await screen.findByText(/Unable to load Perforce clients from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/clients')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ClientsView />);

    await waitFor(() => expect(screen.getByText('alice_game_ws')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(clientsFetchUrls(fetchMock)).toContain('/api/v1/clients?refresh=true');
    });
  });
});