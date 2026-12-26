import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import JournalsView from './JournalsView';
import type { HealthStatus, JournalEntry, ServerNode, TopologySnapshot } from './types';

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

function makeJournal(
  overrides: Partial<JournalEntry> & Pick<JournalEntry, 'commitServer' | 'journal'>,
): JournalEntry {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    checkpoint: 3,
    state: 'current',
    time: 1_740_172_800,
    firstChange: 48_232,
    lastChange: 48_905,
    ...overrides,
  };
}

const FIXTURE_JOURNALS: JournalEntry[] = [
  makeJournal({
    commitServer: 'p4-commit-01',
    journal: 'journal-journal-p4-commit-01-0049',
  }),
  makeJournal({
    commitServer: 'p4-commit-02',
    journal: 'journal-journal-p4-commit-02-0048',
    checkpoint: 2,
    state: 'partial',
    time: null,
    firstChange: null,
    lastChange: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(journalsResponse: Response = jsonResponse(FIXTURE_JOURNALS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/journals')) {
      return journalsResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/journals` fetch call made so far. */
function journalsFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/journals'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('JournalsView', () => {
  it('loads journals from an unfiltered /api/v1/journals URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<JournalsView />);

    await waitFor(() =>
      expect(screen.getByText('journal-journal-p4-commit-01-0049')).toBeInTheDocument(),
    );
    expect(screen.getByText('journal-journal-p4-commit-02-0048')).toBeInTheDocument();
    expect(journalsFetchUrls(fetchMock)).toContain('/api/v1/journals');

    // The real `p4 -ztag journals` fields render: checkpoint, state badges,
    // and the change range; unreported tags fall back to em-dashes.
    const table = screen.getByRole('table');
    expect(within(table).getByText('current')).toBeInTheDocument();
    expect(within(table).getByText('partial')).toBeInTheDocument();
    expect(within(table).getByText('48,232 – 48,905')).toBeInTheDocument();
    expect(within(table).getAllByText('—').length).toBeGreaterThan(0);
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<JournalsView />);

    await waitFor(() =>
      expect(screen.getByText('journal-journal-p4-commit-01-0049')).toBeInTheDocument(),
    );

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(journalsFetchUrls(fetchMock)).toContain(
        '/api/v1/journals?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of journalsFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/journals&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<JournalsView />);

    await waitFor(() =>
      expect(screen.getByText('journal-journal-p4-commit-01-0049')).toBeInTheDocument(),
    );

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(journalsFetchUrls(fetchMock)).toContain(
        '/api/v1/journals?commitGroup=p4-commit-01',
      );
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(journalsFetchUrls(fetchMock)).toContain(
        '/api/v1/journals?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<JournalsView />);

    await waitFor(() =>
      expect(screen.getByText('journal-journal-p4-commit-02-0048')).toBeInTheDocument(),
    );

    await user.type(
      screen.getByRole('searchbox', { name: /search perforce journals/i }),
      'p4-commit-01',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('journal-journal-p4-commit-01-0049')).toBeInTheDocument();
    expect(within(table).queryByText('journal-journal-p4-commit-02-0048')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('shows the empty state with the super/admin permission hint when no journals are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<JournalsView />);

    expect(await screen.findByText('No Perforce journals found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 journals/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows an error banner when the journals endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<JournalsView />);

    expect(
      await screen.findByText(/Unable to load Perforce journals from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/journals')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<JournalsView />);

    await waitFor(() =>
      expect(screen.getByText('journal-journal-p4-commit-01-0049')).toBeInTheDocument(),
    );

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(journalsFetchUrls(fetchMock)).toContain('/api/v1/journals?refresh=true');
    });
  });
});