import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import StreamLogView from './StreamLogView';
import type {
  HealthStatus,
  ServerNode,
  StreamLogBranch,
  StreamLogEntry,
  StreamLogRevision,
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

function makeBranch(overrides: Partial<StreamLogBranch> = {}): StreamLogBranch {
  return {
    how: 'branch into',
    stream: '//game/main',
    field: 'Paths',
    startFromChange: 'default',
    endFromChange: '45199',
    ...overrides,
  };
}

function makeRevision(overrides: Partial<StreamLogRevision> = {}): StreamLogRevision {
  return {
    revision: 0,
    change: 48_100,
    action: 'edit',
    time: 1_740_000_000,
    user: 'gamedevs',
    client: 'alice_game_ws',
    associatedChange: 48_100,
    description: 'Locked Options after the 2025.2 milestone freeze.',
    branches: [],
    ...overrides,
  };
}

function makeEntry(
  overrides: Partial<StreamLogEntry> & Pick<StreamLogEntry, 'commitServer' | 'stream'>,
): StreamLogEntry {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    revisions: [makeRevision()],
    ...overrides,
  };
}

const FIXTURE_ENTRIES: StreamLogEntry[] = [
  makeEntry({
    commitServer: 'p4-commit-01',
    stream: '//game/main',
    revisions: [
      makeRevision(),
      // The `add` revision omits the optional client, like service-created
      // streams do on real servers.
      makeRevision({
        revision: 1,
        change: 46_000,
        action: 'add',
        time: 1_700_000_000,
        user: 'init',
        client: null,
        associatedChange: 46_000,
        description: 'Stream //game/main saved.',
      }),
    ],
  }),
  makeEntry({
    commitServer: 'p4-commit-01',
    stream: '//game/dev',
    revisions: [
      makeRevision({
        change: 48_020,
        user: 'erin',
        client: 'erin_game_ws',
        associatedChange: 48_020,
        description: 'Relaxed lockdesc for daytime integration work.',
      }),
      // Unsubmitted spec edit: no change number at all.
      makeRevision({
        revision: 1,
        change: null,
        action: 'edit',
        time: 1_735_000_000,
        user: 'erin',
        client: null,
        associatedChange: null,
        description: 'Unsubmitted lockdesc tweak.',
        branches: [makeBranch()],
      }),
    ],
  }),
  makeEntry({
    commitServer: 'p4-commit-02',
    stream: '//tools/main',
    revisions: [
      makeRevision({
        change: 47_300,
        time: 1_733_888_000,
        user: 'franz',
        client: 'franz_tools_ws',
        associatedChange: 47_300,
        description: 'Enabled lockdesc on the tools mainline.',
      }),
    ],
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(entriesResponse: Response = jsonResponse(FIXTURE_ENTRIES)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/streamlog')) {
      return entriesResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/streamlog` fetch call made so far. */
function streamLogFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/streamlog'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('StreamLogView', () => {
  it('loads stream spec histories from an unfiltered /api/v1/streamlog URL and renders one row per revision', async () => {
    const fetchMock = mockFetch();
    render(<StreamLogView />);

    // `//tools/main` is unique across the fixture; `//game/main` and
    // `//game/dev` render one row per revision.
    await waitFor(() => expect(screen.getByText('//tools/main')).toBeInTheDocument());
    expect(screen.getAllByText('//game/main').length).toBe(2);
    expect(screen.getAllByText('//game/dev').length).toBe(2);
    expect(streamLogFetchUrls(fetchMock)).toContain('/api/v1/streamlog');
    // 2 + 2 + 1 revisions render as 5 compact rows.
    expect(screen.getByText('5 of 5')).toBeInTheDocument();
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<StreamLogView />);

    await waitFor(() => expect(screen.getByText('//tools/main')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(streamLogFetchUrls(fetchMock)).toContain(
        '/api/v1/streamlog?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of streamLogFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/streamlog&/);
    }
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<StreamLogView />);

    await waitFor(() => expect(screen.getByText('//tools/main')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search stream spec histories/i }),
      'franz',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('//tools/main')).toBeInTheDocument();
    expect(within(table).queryByText('//game/main')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 5')).toBeInTheDocument();
  });

  it('matches searches against branch provenance and description text', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<StreamLogView />);

    await waitFor(() => expect(screen.getAllByText('//game/dev').length).toBe(2));

    // The branch provenance summary is visible under the description so
    // provenance-only searches always have visible, explaining text.
    const table = screen.getByRole('table');
    expect(within(table).getByText('branch into · //game/main · Paths · changes default-45199')).toBeInTheDocument();

    // "lockdesc tweak" exists solely in the unsubmitted revision's
    // description: the search still surfaces that row only.
    await user.type(
      screen.getByRole('searchbox', { name: /search stream spec histories/i }),
      'lockdesc tweak',
    );
    expect(within(table).getByText('Unsubmitted lockdesc tweak.')).toBeInTheDocument();
    expect(screen.getByText('1 of 5')).toBeInTheDocument();
  });

  it('renders optional fields of sparse revisions as em-dashes without breaking rows', async () => {
    mockFetch();
    render(<StreamLogView />);

    await waitFor(() => expect(screen.getAllByText('//game/main').length).toBe(2));

    // The `add` revision of //game/main omits the client: the row renders an
    // em-dash placeholder instead of crashing the table.
    const rows = screen.getAllByText('//game/main');
    const row = rows[rows.length - 1].closest('tr');
    expect(row).not.toBeNull();
    expect(within(row as HTMLElement).getAllByText('—').length).toBeGreaterThanOrEqual(1);
  });

  it('shows the empty state when no stream spec histories are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<StreamLogView />);

    expect(await screen.findByText('No stream spec histories found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 streamlog/)).toBeInTheDocument();
  });

  it('shows an error banner when the streamlog endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<StreamLogView />);

    expect(
      await screen.findByText(/Unable to load stream spec histories from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/streamlog')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<StreamLogView />);

    await waitFor(() => expect(screen.getByText('//tools/main')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(streamLogFetchUrls(fetchMock)).toContain('/api/v1/streamlog?refresh=true');
    });
  });
});