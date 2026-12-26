import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import OpenedView from './OpenedView';
import type { HealthStatus, OpenedFile, ServerNode, TopologySnapshot } from './types';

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

function makeOpened(
  overrides: Partial<OpenedFile> & Pick<OpenedFile, 'commitServer' | 'depotFile'>,
): OpenedFile {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    change: 'default',
    client: 'alice_game_ws',
    user: 'alice',
    host: 'alice-workstation',
    action: 'edit',
    description: null,
    headRev: 12,
    headAction: 'edit',
    headTime: 1_740_000_000,
    ...overrides,
  };
}

const FIXTURE_OPENED: OpenedFile[] = [
  makeOpened({
    commitServer: 'p4-commit-01',
    depotFile: '//game/main/Source/Player.cpp',
    action: 'edit',
  }),
  makeOpened({
    commitServer: 'p4-commit-01',
    depotFile: '//game/main/Config/Player.ini',
    change: '48233',
    action: 'add',
    description: 'Add player tuning values.',
    headRev: null,
    headAction: null,
    headTime: null,
  }),
  makeOpened({
    commitServer: 'p4-commit-02',
    depotFile: '//tools/build/Makefile',
    client: 'franz_tools_ws',
    user: 'franz',
    host: null,
    headRev: null,
    headAction: null,
    headTime: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(openedResponse: Response = jsonResponse(FIXTURE_OPENED)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/opened')) {
      return openedResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/opened` fetch call made so far. */
function openedFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/opened'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('OpenedView', () => {
  it('loads opened files from an unfiltered /api/v1/opened URL and renders compact rows', async () => {
    const fetchMock = mockFetch();
    render(<OpenedView />);

    await waitFor(() =>
      expect(screen.getByText('//game/main/Source/Player.cpp')).toBeInTheDocument(),
    );
    expect(screen.getByText('//game/main/Config/Player.ini')).toBeInTheDocument();
    expect(screen.getByText('//tools/build/Makefile')).toBeInTheDocument();
    expect(openedFetchUrls(fetchMock)).toContain('/api/v1/opened');

    // The real `p4 -ztag opened -a` fields render: action badges, changelist,
    // client, user, and head revision; optional fields fall back to em-dash.
    const table = screen.getByRole('table');
    expect(within(table).getAllByText('edit')).toHaveLength(2);
    expect(within(table).getByText('add')).toBeInTheDocument();
    expect(within(table).getByText('48233')).toBeInTheDocument();
    expect(within(table).getAllByText('alice_game_ws')).toHaveLength(2);
    expect(within(table).getByText('franz_tools_ws')).toBeInTheDocument();
    expect(within(table).getByText('#12 edit')).toBeInTheDocument();
    // The never-submitted add and the head-less open render em-dashes.
    expect(within(table).getAllByText('—').length).toBeGreaterThanOrEqual(2);
    // Commit-server attribution is visible on every row.
    expect(within(table).getAllByText('p4-commit-01')).toHaveLength(2);
    expect(within(table).getByText('p4-commit-02')).toBeInTheDocument();
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<OpenedView />);

    await waitFor(() =>
      expect(screen.getByText('//game/main/Source/Player.cpp')).toBeInTheDocument(),
    );

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(openedFetchUrls(fetchMock)).toContain('/api/v1/opened?commitGroup=p4-commit-02');
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of openedFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/opened&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<OpenedView />);

    await waitFor(() =>
      expect(screen.getByText('//game/main/Source/Player.cpp')).toBeInTheDocument(),
    );

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(openedFetchUrls(fetchMock)).toContain('/api/v1/opened?commitGroup=p4-commit-01');
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(openedFetchUrls(fetchMock)).toContain(
        '/api/v1/opened?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<OpenedView />);

    await waitFor(() => expect(screen.getByText('//tools/build/Makefile')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search opened files/i }),
      'Player.cpp',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('//game/main/Source/Player.cpp')).toBeInTheDocument();
    expect(within(table).queryByText('//tools/build/Makefile')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('shows the empty state with the super/admin permission hint when no opens are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<OpenedView />);

    expect(await screen.findByText('No files are currently opened.')).toBeInTheDocument();
    expect(screen.getByText(/p4 opened -a/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows an error banner when the opened endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<OpenedView />);

    expect(
      await screen.findByText(/Unable to load opened files from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/opened')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<OpenedView />);

    await waitFor(() =>
      expect(screen.getByText('//game/main/Source/Player.cpp')).toBeInTheDocument(),
    );

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(openedFetchUrls(fetchMock)).toContain('/api/v1/opened?refresh=true');
    });
  });
});