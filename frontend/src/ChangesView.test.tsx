import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ChangesView from './ChangesView';
import type {
  ChangeDetail,
  Changelist,
  HealthStatus,
  ServerNode,
  TopologySnapshot,
} from './types';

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

function makeChange(
  overrides: Partial<Changelist> & Pick<Changelist, 'change' | 'commitServer'>,
): Changelist {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    time: 1_740_086_400,
    user: 'alice',
    client: 'alice_game_ws',
    status: 'submitted',
    changeType: 'public',
    path: '//game/main/...',
    description: 'Added coastal biome terrain tiles.',
    ...overrides,
  };
}

const FIXTURE_CHANGES: Changelist[] = [
  makeChange({ change: 48_231, commitServer: 'p4-commit-01' }),
  makeChange({
    change: 48_230,
    commitServer: 'p4-commit-02',
    user: 'bob',
    client: 'bob_tools_ws',
    description: 'Fixed renderer crash on level load.',
  }),
];

function makeDetail(
  overrides: Partial<ChangeDetail> & Pick<ChangeDetail, 'change' | 'commitServer'>,
): ChangeDetail {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    time: 1_740_086_400,
    user: 'alice',
    client: 'alice_game_ws',
    status: 'submitted',
    changeType: 'public',
    description: 'Added coastal biome terrain tiles.',
    affectedFileCount: 1,
    affectedFiles: [
      { action: 'add', depotFile: '//game/main/assets/asset_031.tif#1/none', rev: 'None' },
    ],
    ...overrides,
  };
}

const FIXTURE_DETAILS: ChangeDetail[] = [
  makeDetail({ change: 48_231, commitServer: 'p4-commit-01' }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(
  changesResponse: Response = jsonResponse(FIXTURE_CHANGES),
  detailResponse: Response = jsonResponse(FIXTURE_DETAILS),
) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    // `GET /api/v1/changes/:id` (describe) must be matched before the list.
    if (/^\/api\/v1\/changes\/\d+/.test(url)) {
      return detailResponse;
    }
    if (url.startsWith('/api/v1/changes')) {
      return changesResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/changes/:id` (describe) fetch so far. */
function detailFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => /^\/api\/v1\/changes\/\d+/.test(url));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('ChangesView describe integration', () => {
  it('fetches /api/v1/changes/:id and renders the describe panel when a row is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ChangesView />);

    await waitFor(() => expect(screen.getByText('48231')).toBeInTheDocument());
    // No describe request fires until a row is selected.
    expect(detailFetchUrls(fetchMock)).toHaveLength(0);

    await user.click(
      screen.getByRole('button', { name: 'Describe changelist 48231 on p4-commit-01' }),
    );

    await waitFor(() =>
      expect(detailFetchUrls(fetchMock)).toContain('/api/v1/changes/48231'),
    );
    // The panel header and the affected-file row from the describe payload.
    expect(screen.getByRole('heading', { name: /Describe · CL 48231/ })).toBeInTheDocument();
    expect(
      screen.getByText('//game/main/assets/asset_031.tif#1/none'),
    ).toBeInTheDocument();
  });

  it('closes the describe panel when the selected row is clicked again', async () => {
    mockFetch();
    const user = userEvent.setup();
    render(<ChangesView />);

    await waitFor(() => expect(screen.getByText('48231')).toBeInTheDocument());

    const rowButton = screen.getByRole('button', {
      name: 'Describe changelist 48231 on p4-commit-01',
    });
    await user.click(rowButton);
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: /Describe · CL 48231/ })).toBeInTheDocument(),
    );

    await user.click(rowButton);
    await waitFor(() =>
      expect(
        screen.queryByRole('heading', { name: /Describe · CL 48231/ }),
      ).not.toBeInTheDocument(),
    );
  });

  it('keeps the describe panel in sync with the commit server selection', async () => {
    mockFetch();
    const user = userEvent.setup();
    render(<ChangesView />);

    await waitFor(() => expect(screen.getByText('48231')).toBeInTheDocument());

    await user.click(
      screen.getByRole('button', { name: 'Describe changelist 48231 on p4-commit-01' }),
    );
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: /Describe · CL 48231/ })).toBeInTheDocument(),
    );

    // Selecting a commit server that does not report the change hides the
    // panel content without breaking the surrounding view.
    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));

    expect(
      await screen.findByText('No describe output from the selected commit servers.'),
    ).toBeInTheDocument();
    // The changelist table stays usable while the panel is filtered out.
    const table = screen.getByRole('table');
    expect(within(table).queryByText('48231')).not.toBeInTheDocument();
    expect(within(table).getByText('48230')).toBeInTheDocument();
  });

  it('renders the describe panel from the row click on the CL button only once', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ChangesView />);

    await waitFor(() => expect(screen.getByText('48231')).toBeInTheDocument());

    // The CL cell button and the row handler must not double-fetch: the row
    // click stops propagation, so exactly one describe request is issued.
    await user.click(
      screen.getByRole('button', { name: 'Describe changelist 48231 on p4-commit-01' }),
    );
    await waitFor(() =>
      expect(detailFetchUrls(fetchMock)).toContain('/api/v1/changes/48231'),
    );
    expect(detailFetchUrls(fetchMock)).toHaveLength(1);
  });
});