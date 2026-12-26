import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import LabelsView from './LabelsView';
import type { HealthStatus, Label, ServerNode, TopologySnapshot } from './types';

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

function makeLabel(overrides: Partial<Label> & Pick<Label, 'commitServer' | 'name'>): Label {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    owner: 'bruno',
    description: null,
    labelType: 'global',
    update: 1_700_000_000,
    access: 1_700_000_000,
    accessCount: 42,
    options: null,
    ...overrides,
  };
}

const FIXTURE_LABELS: Label[] = [
  makeLabel({
    commitServer: 'p4-commit-01',
    name: 'R2026_1_golden',
    owner: 'alice',
    description: 'Golden build labels for the R2026_1 milestone.',
    options: 'ui unlocked',
  }),
  makeLabel({
    commitServer: 'p4-commit-02',
    name: 'EU_HOTFIX',
    owner: 'franz',
    description: null,
    access: null,
    accessCount: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(labelsResponse: Response = jsonResponse(FIXTURE_LABELS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/labels')) {
      return labelsResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/labels` fetch call made so far. */
function labelsFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/labels'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('LabelsView', () => {
  it('loads labels from an unfiltered /api/v1/labels URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<LabelsView />);

    await waitFor(() => expect(screen.getByText('R2026_1_golden')).toBeInTheDocument());
    expect(screen.getByText('EU_HOTFIX')).toBeInTheDocument();
    expect(labelsFetchUrls(fetchMock)).toContain('/api/v1/labels');
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<LabelsView />);

    await waitFor(() => expect(screen.getByText('R2026_1_golden')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(labelsFetchUrls(fetchMock)).toContain('/api/v1/labels?commitGroup=p4-commit-02');
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of labelsFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/labels&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<LabelsView />);

    await waitFor(() => expect(screen.getByText('R2026_1_golden')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(labelsFetchUrls(fetchMock)).toContain('/api/v1/labels?commitGroup=p4-commit-01');
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(labelsFetchUrls(fetchMock)).toContain(
        '/api/v1/labels?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<LabelsView />);

    await waitFor(() => expect(screen.getByText('EU_HOTFIX')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search perforce labels/i }),
      'golden',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('R2026_1_golden')).toBeInTheDocument();
    expect(within(table).queryByText('EU_HOTFIX')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('shows the empty state when no labels are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<LabelsView />);

    expect(await screen.findByText('No Perforce labels found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 labels/)).toBeInTheDocument();
  });

  it('shows an error banner when the labels endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<LabelsView />);

    expect(
      await screen.findByText(/Unable to load Perforce labels from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/labels')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<LabelsView />);

    await waitFor(() => expect(screen.getByText('R2026_1_golden')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(labelsFetchUrls(fetchMock)).toContain('/api/v1/labels?refresh=true');
    });
  });
});