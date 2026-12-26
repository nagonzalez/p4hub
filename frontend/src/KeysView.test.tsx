import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import KeysView from './KeysView';
import type { HealthStatus, P4Key, ServerNode, TopologySnapshot } from './types';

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

function makeKey(overrides: Partial<P4Key> & Pick<P4Key, 'commitServer' | 'key'>): P4Key {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    keyType: 'gssapi',
    ...overrides,
  };
}

const FIXTURE_KEYS: P4Key[] = [
  makeKey({
    commitServer: 'p4-commit-01',
    key: 'commit-key',
  }),
  makeKey({
    commitServer: 'p4-commit-02',
    key: 'tools-key',
    keyType: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(keysResponse: Response = jsonResponse(FIXTURE_KEYS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/keys')) {
      return keysResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/keys` fetch call made so far. */
function keysFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/keys'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('KeysView', () => {
  it('loads keys from an unfiltered /api/v1/keys URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<KeysView />);

    await waitFor(() => expect(screen.getByText('commit-key')).toBeInTheDocument());
    expect(screen.getByText('tools-key')).toBeInTheDocument();
    expect(keysFetchUrls(fetchMock)).toContain('/api/v1/keys');

    // The real `p4 -ztag keys` fields render, including the optional type
    // (em-dash when a server omits it) and commit server attribution.
    const table = screen.getByRole('table');
    expect(within(table).getByText('gssapi')).toBeInTheDocument();
    expect(within(table).getAllByText('—').length).toBeGreaterThan(0);
    expect(within(table).getByText('p4-commit-01')).toBeInTheDocument();
    expect(within(table).getByText('p4-commit-02')).toBeInTheDocument();
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<KeysView />);

    await waitFor(() => expect(screen.getByText('commit-key')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(keysFetchUrls(fetchMock)).toContain('/api/v1/keys?commitGroup=p4-commit-02');
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of keysFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/keys&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<KeysView />);

    await waitFor(() => expect(screen.getByText('commit-key')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(keysFetchUrls(fetchMock)).toContain('/api/v1/keys?commitGroup=p4-commit-01');
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(keysFetchUrls(fetchMock)).toContain(
        '/api/v1/keys?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<KeysView />);

    await waitFor(() => expect(screen.getByText('tools-key')).toBeInTheDocument());

    await user.type(screen.getByRole('searchbox', { name: /search perforce keys/i }), 'commit');

    const table = screen.getByRole('table');
    expect(within(table).getByText('commit-key')).toBeInTheDocument();
    expect(within(table).queryByText('tools-key')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });

  it('keeps the discovered commit server pills when the filtered response is empty', async () => {
    // A filtered load that returns zero keys must not collapse the pills.
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input.toString();
      if (url.startsWith('/api/v1/topology')) {
        return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
      }
      if (url.startsWith('/api/v1/keys')) {
        if (url.includes('commitGroup=')) return jsonResponse([]);
        return jsonResponse(FIXTURE_KEYS);
      }
      throw new Error(`Unexpected fetch URL: ${url}`);
    }) as FetchMock;
    vi.stubGlobal('fetch', fetchMock);
    const user = userEvent.setup();
    render(<KeysView />);

    await waitFor(() => expect(screen.getByText('commit-key')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));

    // The empty filtered response renders, but every discovered pill survives.
    expect(await screen.findByText('No Perforce keys found.')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'p4-commit-01' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'p4-commit-02' })).toBeInTheDocument();
  });

  it('shows the empty state with the super/admin permission hint when no keys are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<KeysView />);

    expect(await screen.findByText('No Perforce keys found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 keys/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows an error banner when the keys endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<KeysView />);

    expect(
      await screen.findByText(/Unable to load Perforce keys from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/keys')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<KeysView />);

    await waitFor(() => expect(screen.getByText('commit-key')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(keysFetchUrls(fetchMock)).toContain('/api/v1/keys?refresh=true');
    });
  });
});