import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ReviewsView from './ReviewsView';
import type {
  HealthStatus,
  ReviewSubscription,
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

function makeReview(
  overrides: Partial<ReviewSubscription> & Pick<ReviewSubscription, 'commitServer' | 'user'>,
): ReviewSubscription {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    email: null,
    fullName: null,
    update: null,
    access: null,
    reviewPaths: [],
    ...overrides,
  };
}

const FIXTURE_REVIEWS: ReviewSubscription[] = [
  makeReview({
    commitServer: 'p4-commit-01',
    user: 'alice',
    email: 'alice@example.com',
    fullName: 'Alice Anderson',
    update: 1_738_150_000,
    access: 1_740_086_400,
    reviewPaths: ['//game/main/...', '-//game/main/private/...'],
  }),
  makeReview({
    commitServer: 'p4-commit-02',
    user: 'franz',
    email: 'franz@example.com',
    fullName: 'Franz Huber',
    update: 1_739_500_000,
    access: 1_740_000_000,
    reviewPaths: ['//tools/main/...'],
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(reviewsResponse: Response = jsonResponse(FIXTURE_REVIEWS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/reviews')) {
      return reviewsResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/reviews` fetch call made so far. */
function reviewsFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/reviews'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('ReviewsView', () => {
  it('loads reviews from an unfiltered /api/v1/reviews URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<ReviewsView />);

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());
    expect(screen.getByText('franz')).toBeInTheDocument();
    expect(reviewsFetchUrls(fetchMock)).toContain('/api/v1/reviews');

    // The real `p4 -ztag reviews` fields render: paths, contact details, and
    // exclusionary mappings.
    const table = screen.getByRole('table');
    expect(within(table).getByText('//game/main/...')).toBeInTheDocument();
    expect(within(table).getByText('-//game/main/private/...')).toBeInTheDocument();
    expect(within(table).getByText('//tools/main/...')).toBeInTheDocument();
    expect(within(table).getByText('alice@example.com')).toBeInTheDocument();
    expect(within(table).getByText('Alice Anderson')).toBeInTheDocument();
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ReviewsView />);

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(reviewsFetchUrls(fetchMock)).toContain(
        '/api/v1/reviews?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of reviewsFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/reviews&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ReviewsView />);

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(reviewsFetchUrls(fetchMock)).toContain(
        '/api/v1/reviews?commitGroup=p4-commit-01',
      );
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(reviewsFetchUrls(fetchMock)).toContain(
        '/api/v1/reviews?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box (user, email, and paths)', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<ReviewsView />);

    await waitFor(() => expect(screen.getByText('franz')).toBeInTheDocument());

    const searchbox = screen.getByRole('searchbox', { name: /search perforce review subscriptions/i });
    await user.type(searchbox, '//tools');

    const table = screen.getByRole('table');
    expect(within(table).getByText('franz')).toBeInTheDocument();
    expect(within(table).queryByText('alice')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('shows the empty state with the Reviews-field and permission hints when no subscriptions are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<ReviewsView />);

    expect(await screen.findByText('No Perforce review subscriptions found.')).toBeInTheDocument();
    // Hint mentions the user-spec field and the per-server permission note.
    expect(screen.getByText('Reviews')).toBeInTheDocument();
    expect(screen.getByText('p4 reviews')).toBeInTheDocument();
  });

  it('shows an error banner when the reviews endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<ReviewsView />);

    expect(
      await screen.findByText(/Unable to load Perforce review subscriptions from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/reviews')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ReviewsView />);

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(reviewsFetchUrls(fetchMock)).toContain('/api/v1/reviews?refresh=true');
    });
  });
});