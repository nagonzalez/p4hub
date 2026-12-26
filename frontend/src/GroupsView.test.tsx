import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import GroupsView from './GroupsView';
import type { HealthStatus, P4Group, ServerNode, TopologySnapshot } from './types';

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

function makeGroup(
  overrides: Partial<P4Group> & Pick<P4Group, 'commitServer' | 'group'>,
): P4Group {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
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
    user: null,
    ...overrides,
  };
}

const FIXTURE_GROUPS: P4Group[] = [
  makeGroup({
    commitServer: 'p4-commit-01',
    group: 'gamedevs',
    user: 'gamedevs-owner',
  }),
  makeGroup({
    commitServer: 'p4-commit-02',
    group: 'eu-devops',
    maxResults: 25_000,
    isSubGroup: true,
    isOwner: false,
    user: 'franz',
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(groupsResponse: Response = jsonResponse(FIXTURE_GROUPS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/groups')) {
      return groupsResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/groups` fetch call made so far. */
function groupsFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/groups'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('GroupsView', () => {
  it('loads groups from an unfiltered /api/v1/groups URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<GroupsView />);

    await waitFor(() => expect(screen.getByText('gamedevs')).toBeInTheDocument());
    expect(screen.getByText('eu-devops')).toBeInTheDocument();
    expect(groupsFetchUrls(fetchMock)).toContain('/api/v1/groups');

    // The real `p4 -ztag groups` fields render: role badges and limits.
    const table = screen.getByRole('table');
    expect(within(table).getByText('owner')).toBeInTheDocument();
    expect(within(table).getByText('sub-group')).toBeInTheDocument();
    expect(within(table).getByText('50,000')).toBeInTheDocument();
    expect(within(table).getByText('25,000')).toBeInTheDocument();
    expect(within(table).getByText('gamedevs-owner')).toBeInTheDocument();
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<GroupsView />);

    await waitFor(() => expect(screen.getByText('gamedevs')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(groupsFetchUrls(fetchMock)).toContain('/api/v1/groups?commitGroup=p4-commit-02');
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of groupsFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/groups&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<GroupsView />);

    await waitFor(() => expect(screen.getByText('gamedevs')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(groupsFetchUrls(fetchMock)).toContain('/api/v1/groups?commitGroup=p4-commit-01');
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(groupsFetchUrls(fetchMock)).toContain(
        '/api/v1/groups?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<GroupsView />);

    await waitFor(() => expect(screen.getByText('eu-devops')).toBeInTheDocument());

    await user.type(screen.getByRole('searchbox', { name: /search perforce groups/i }), 'gamedevs');

    const table = screen.getByRole('table');
    expect(within(table).getByText('gamedevs')).toBeInTheDocument();
    expect(within(table).queryByText('eu-devops')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('keeps the legacy group/user search semantics: numeric limits and role badges are not searched', async () => {
    // The pre-InspectorTable matcher was group/user-oriented: searching a
    // numeric limit (`100`) or a role badge (`sub-group`) must never match a
    // row that only carries that value in a non-searchable column.
    const user = userEvent.setup();
    mockFetch();
    render(<GroupsView />);

    await waitFor(() => expect(screen.getByText('eu-devops')).toBeInTheDocument());

    await user.type(screen.getByRole('searchbox', { name: /search perforce groups/i }), '100');
    expect(
      await screen.findByText('No groups match the current search or commit server filter.'),
    ).toBeInTheDocument();

    await user.clear(screen.getByRole('searchbox', { name: /search perforce groups/i }));
    await user.type(screen.getByRole('searchbox', { name: /search perforce groups/i }), 'sub-group');
    expect(
      await screen.findByText('No groups match the current search or commit server filter.'),
    ).toBeInTheDocument();
  });

  it('keeps the commit-server attribution column visible while a single-server pill narrows rows', async () => {
    const user = userEvent.setup();
    // The filtered request only returns single-server rows: attribution must
    // not be derived from the (server-filtered) loaded rows.
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = typeof input === 'string' ? input : input.toString();
        if (url.startsWith('/api/v1/topology')) {
          return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
        }
        if (url.startsWith('/api/v1/groups')) {
          return url.includes('commitGroup=p4-commit-02')
            ? jsonResponse([
                FIXTURE_GROUPS.find((group) => group.commitServer === 'p4-commit-02'),
              ])
            : jsonResponse(FIXTURE_GROUPS);
        }
        throw new Error(`Unexpected fetch URL: ${url}`);
      }) as FetchMock,
    );
    render(<GroupsView />);

    await waitFor(() => expect(screen.getByText('gamedevs')).toBeInTheDocument());
    const table = screen.getByRole('table');
    expect(within(table).getByText('Commit Server')).toBeInTheDocument();

    // The topology exposes two servers; narrowing to one via the pill must
    // not hide attribution just because the loaded rows are single-server.
    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));

    // The filtered request only carries one server, so the denominator is 1,
    // yet attribution stays because the unfiltered/topology union spans two.
    await waitFor(() => expect(screen.getByText('1 of 1')).toBeInTheDocument());
    expect(screen.getByRole('table')).toBeInTheDocument();
    expect(screen.getByText('Commit Server')).toBeInTheDocument();
  });

  it('shows the empty state with the super/admin permission hint when no groups are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<GroupsView />);

    expect(await screen.findByText('No Perforce groups found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 groups/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows the filtered empty state when a commit server pill excludes every row', async () => {
    // The loaded dataset has a row (totalRows > 0), but the selected pill
    // matches none of them client-side: the filtered message must render
    // instead of the super/admin empty state, and the `0 of 1` denominator
    // must stay intact.
    mockFetch(
      jsonResponse([makeGroup({ commitServer: 'p4-commit-01', group: 'gamedevs' })]),
    );
    const user = userEvent.setup();
    render(<GroupsView />);

    await waitFor(() => expect(screen.getByText('gamedevs')).toBeInTheDocument());
    expect(screen.getByText('1 of 1')).toBeInTheDocument();

    // The topology exposes p4-commit-02 as a selectable pill even though no
    // loaded group belongs to it; selecting it excludes every visible row.
    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));

    expect(
      await screen.findByText('No groups match the current search or commit server filter.'),
    ).toBeInTheDocument();
    expect(screen.queryByText('No Perforce groups found.')).not.toBeInTheDocument();
    expect(screen.getByText('0 of 1')).toBeInTheDocument();
  });

  it('shows an error banner when the groups endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<GroupsView />);

    expect(
      await screen.findByText(/Unable to load Perforce groups from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/groups')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<GroupsView />);

    await waitFor(() => expect(screen.getByText('gamedevs')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(groupsFetchUrls(fetchMock)).toContain('/api/v1/groups?refresh=true');
    });
  });
});