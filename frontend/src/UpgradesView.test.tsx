import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import UpgradesView from './UpgradesView';
import type { HealthStatus, ServerNode, TopologySnapshot, UpgradeStep } from './types';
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

function makeUpgrade(
  overrides: Partial<UpgradeStep> & Pick<UpgradeStep, 'commitServer' | 'upgrade'>,
): UpgradeStep {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    state: 'completed',
    began: 1_798_248_565,
    finished: 1_798_248_566,
    ...overrides,
  };
}

const BEGAN = 1_798_248_565;
const FINISHED = 1_798_248_566;

const FIXTURE_UPGRADES: UpgradeStep[] = [
  makeUpgrade({ commitServer: 'p4-commit-01', upgrade: 'SplitInteg' }),
  makeUpgrade({ commitServer: 'p4-commit-01', upgrade: 'SplitHave' }),
  // Deprecated placeholder steps report only `state`.
  makeUpgrade({
    commitServer: 'p4-commit-01',
    upgrade: 'DeprecatedUpgradeStep',
    began: null,
    finished: null,
  }),
  makeUpgrade({
    commitServer: 'p4-commit-02',
    upgrade: 'BuildShelfStorageIndex',
    state: 'running',
    began: BEGAN + 10,
    finished: null,
  }),
  makeUpgrade({
    commitServer: 'p4-commit-02',
    upgrade: 'CleanServerLocks',
    state: 'needed',
    began: null,
    finished: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(upgradesResponse: Response = jsonResponse(FIXTURE_UPGRADES)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/upgrades')) {
      return upgradesResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/upgrades` fetch call made so far. */
function upgradesFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/upgrades'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('UpgradesView', () => {
  it('loads upgrade steps from an unfiltered /api/v1/upgrades URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<UpgradesView />);

    await waitFor(() => expect(screen.getByText('SplitInteg')).toBeInTheDocument());
    expect(screen.getByText('BuildShelfStorageIndex')).toBeInTheDocument();
    expect(upgradesFetchUrls(fetchMock)).toContain('/api/v1/upgrades');

    const table = screen.getByRole('table');
    // States render as badges; commit server attribution is visible.
    expect(within(table).getAllByText('completed')).toHaveLength(3);
    expect(within(table).getByText('running')).toBeInTheDocument();
    expect(within(table).getByText('needed')).toBeInTheDocument();
    expect(within(table).getAllByText('p4-commit-01').length).toBeGreaterThan(0);
    expect(within(table).getAllByText('p4-commit-02').length).toBeGreaterThan(0);

    // Optional `began`/`finished` timestamps fall back to an em dash.
    expect(within(table).getAllByText('—').length).toBeGreaterThanOrEqual(3);
    // Populated timestamps render through the shared formatter (several
    // steps share the same began/finished epoch, so expect multiple).
    expect(within(table).getAllByText(formatTimestamp(BEGAN)).length).toBeGreaterThan(0);
    expect(within(table).getAllByText(formatTimestamp(FINISHED)).length).toBeGreaterThan(0);
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<UpgradesView />);

    await waitFor(() => expect(screen.getByText('SplitInteg')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(upgradesFetchUrls(fetchMock)).toContain(
        '/api/v1/upgrades?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of upgradesFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/upgrades&/);
    }
  });

  it('filters rows client-side via the search box across step names and states', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<UpgradesView />);

    await waitFor(() => expect(screen.getByText('CleanServerLocks')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search upgrade steps/i }),
      'running',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('BuildShelfStorageIndex')).toBeInTheDocument();
    expect(within(table).queryByText('SplitInteg')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 5')).toBeInTheDocument();
  });

  it('keeps the legacy upgrade/state search semantics: epoch timestamps are not searched', async () => {
    // The pre-InspectorTable matcher was upgrade/state-oriented: searching a
    // year fragment of the `began`/`finished` epoch timestamps must never
    // match a row that only carries that fragment in a timestamp column.
    const user = userEvent.setup();
    mockFetch();
    render(<UpgradesView />);

    await waitFor(() => expect(screen.getByText('CleanServerLocks')).toBeInTheDocument());

    // `1798` is a substring of the raw `began` epoch values (1_798_248_5xx).
    await user.type(
      screen.getByRole('searchbox', { name: /search upgrade steps/i }),
      '1798',
    );
    expect(
      await screen.findByText(
        'No upgrade steps match the current search or commit server filter.',
      ),
    ).toBeInTheDocument();
  });

  it('shows the empty state with the super permission hint when no steps are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<UpgradesView />);

    expect(
      await screen.findByText(/No upgrade steps reported\./),
    ).toBeInTheDocument();
    expect(screen.getByText(/p4 upgrades/)).toBeInTheDocument();
    expect(screen.getByText(/super access/)).toBeInTheDocument();
  });

  it('shows an error banner when the upgrades endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<UpgradesView />);

    expect(
      await screen.findByText(/Unable to load upgrade steps from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/upgrades')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<UpgradesView />);

    await waitFor(() => expect(screen.getByText('SplitInteg')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(upgradesFetchUrls(fetchMock)).toContain('/api/v1/upgrades?refresh=true');
    });
  });
});