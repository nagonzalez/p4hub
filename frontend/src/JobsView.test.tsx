import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import JobsView from './JobsView';
import type { HealthStatus, P4Job, ServerNode, TopologySnapshot } from './types';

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

function makeJob(overrides: Partial<P4Job> & Pick<P4Job, 'commitServer' | 'job'>): P4Job {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    status: 'Open',
    jobType: 'Bug',
    priority: 2,
    description: 'No description.',
    modifyTime: 1_738_150_000,
    modifyUser: 'alice',
    modifyHost: 'alice_ws',
    opened: 1_738_063_600,
    openedBy: 'alice',
    openedHost: 'alice_ws',
    platform: 'all',
    fixedInCL: null,
    ...overrides,
  };
}

const FIXTURE_JOBS: P4Job[] = [
  makeJob({
    commitServer: 'p4-commit-01',
    job: '4722',
    jobType: 'Bug',
    description: 'Crash on loading save slot 3:\nindex out of bounds in SaveGame::Load.',
    openedBy: 'alice',
    modifyUser: 'alice',
  }),
  makeJob({
    commitServer: 'p4-commit-02',
    job: '915',
    status: 'Open',
    jobType: 'Defect',
    priority: 1,
    description: '//tools build fails after the 2025.2 upgrade.',
    openedBy: 'franz',
    modifyUser: 'franz',
    fixedInCL: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(jobsResponse: Response = jsonResponse(FIXTURE_JOBS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/jobs')) {
      return jobsResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/jobs` fetch call made so far. */
function jobsFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/jobs'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('JobsView', () => {
  it('loads jobs from an unfiltered /api/v1/jobs URL and renders compact rows', async () => {
    const fetchMock = mockFetch();
    render(<JobsView />);

    await waitFor(() => expect(screen.getByText('4722')).toBeInTheDocument());
    expect(screen.getByText('915')).toBeInTheDocument();
    expect(jobsFetchUrls(fetchMock)).toContain('/api/v1/jobs');

    // The real `p4 -ztag jobs` fields render: status badges, type, priority.
    const table = screen.getByRole('table');
    expect(within(table).getAllByText('Open')).toHaveLength(2);
    expect(within(table).getByText('Bug')).toBeInTheDocument();
    expect(within(table).getByText('Defect')).toBeInTheDocument();
    // `alice` opened and modified job 4722, so she appears in both columns.
    expect(within(table).getAllByText('alice')).toHaveLength(2);
    expect(within(table).getAllByText('franz')).toHaveLength(2);
    // The multiline description shows its first line in the compact row.
    expect(within(table).getByText('Crash on loading save slot 3:')).toBeInTheDocument();
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<JobsView />);

    await waitFor(() => expect(screen.getByText('4722')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(jobsFetchUrls(fetchMock)).toContain('/api/v1/jobs?commitGroup=p4-commit-02');
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of jobsFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/jobs&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<JobsView />);

    await waitFor(() => expect(screen.getByText('4722')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(jobsFetchUrls(fetchMock)).toContain('/api/v1/jobs?commitGroup=p4-commit-01');
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(jobsFetchUrls(fetchMock)).toContain(
        '/api/v1/jobs?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<JobsView />);

    await waitFor(() => expect(screen.getByText('915')).toBeInTheDocument());

    await user.type(screen.getByRole('searchbox', { name: /search perforce jobs/i }), '915');

    const table = screen.getByRole('table');
    expect(within(table).getByText('915')).toBeInTheDocument();
    expect(within(table).queryByText('4722')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('searches across job type, description, and user tags', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<JobsView />);

    await waitFor(() => expect(screen.getByText('4722')).toBeInTheDocument());

    // `defect` matches the job type of the second row.
    await user.type(screen.getByRole('searchbox', { name: /search perforce jobs/i }), 'defect');
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
    expect(screen.queryByText('4722')).not.toBeInTheDocument();

    await user.clear(screen.getByRole('searchbox', { name: /search perforce jobs/i }));
    // The description text also matches.
    await user.type(screen.getByRole('searchbox', { name: /search perforce jobs/i }), 'save slot');
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('shows the empty state with the super/admin permission hint when no jobs are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<JobsView />);

    expect(await screen.findByText('No Perforce jobs found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 jobs/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows an error banner when the jobs endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<JobsView />);

    expect(
      await screen.findByText(/Unable to load Perforce jobs from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/jobs')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<JobsView />);

    await waitFor(() => expect(screen.getByText('4722')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(jobsFetchUrls(fetchMock)).toContain('/api/v1/jobs?refresh=true');
    });
  });
});