import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ProtectsView from './ProtectsView';
import type { HealthStatus, ProtectMatch, ServerNode, TopologySnapshot } from './types';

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

function makeProtectMatch(
  overrides: Partial<ProtectMatch> & Pick<ProtectMatch, 'commitServer'>,
): ProtectMatch {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    access: 'read',
    entity: 'group',
    name: 'contractors',
    host: '*',
    path: '//game/assets/...',
    raw: 'read group contractors * //game/assets/...',
    error: null,
    ...overrides,
  };
}

/** Effective matches shaped like verbatim `p4 -ztag protects` output. */
const FIXTURE_PROTECTS: ProtectMatch[] = [
  makeProtectMatch({
    commitServer: 'p4-commit-01',
    access: 'super',
    entity: 'user',
    name: 'p4admin',
    host: '10.0.0.0/8',
    path: '//...',
    raw: 'super user p4admin 10.0.0.0/8 //...',
  }),
  makeProtectMatch({
    commitServer: 'p4-commit-01',
    access: '=open',
    entity: 'group',
    name: 'contractors',
    host: '*',
    path: '-//engine/security/...',
    raw: '=open group contractors * -//engine/security/...',
  }),
  makeProtectMatch({
    commitServer: 'p4-commit-02',
    access: 'write',
    entity: 'user',
    name: '*',
    host: '*',
    path: '//...',
    raw: 'write user * * //...',
  }),
];

/** A fixture where one commit server refuses `p4 protects` (no super/admin). */
const ERROR_PROTECTS: ProtectMatch[] = [
  makeProtectMatch({ commitServer: 'p4-commit-01' }),
  makeProtectMatch({
    commitServer: 'p4-commit-02',
    access: '',
    entity: '',
    name: '',
    host: '',
    path: '',
    raw: '',
    error: 'User does not have super/admin permission on this commit server',
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. The error path
 *  surfaces the raw body when present, falling back to `HTTP <status>`, so
 *  `text()` stays empty to exercise that fallback. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return {
    ok,
    status,
    json: async () => data,
    text: async () => '',
  } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(protectsResponse: Response = jsonResponse(FIXTURE_PROTECTS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/protects')) {
      return protectsResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/protects` fetch call made so far. */
function protectsFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/protects'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('ProtectsView', () => {
  it('loads effective matches from an unfiltered /api/v1/protects URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<ProtectsView />);

    await waitFor(() => expect(screen.getByText('p4admin')).toBeInTheDocument());
    expect(screen.getByText('contractors')).toBeInTheDocument();

    // The real `p4 -ztag protects` fields render: access badge (including
    // the `=open` spelling), entity kind, host, and `-` exclusion path.
    const table = screen.getByRole('table');
    expect(within(table).getByText('super')).toBeInTheDocument();
    expect(within(table).getByText('=open')).toBeInTheDocument();
    expect(within(table).getAllByText('user')).toHaveLength(2);
    expect(within(table).getByText('group')).toBeInTheDocument();
    expect(within(table).getByText('10.0.0.0/8')).toBeInTheDocument();
    expect(within(table).getByText('-//engine/security/...')).toBeInTheDocument();
    expect(protectsFetchUrls(fetchMock)).toContain('/api/v1/protects');
  });

  it('builds a valid ?commitServer= URL when commit server pills are clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ProtectsView />);

    await waitFor(() => expect(screen.getByText('p4admin')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(protectsFetchUrls(fetchMock)).toContain('/api/v1/protects?commitServer=p4-commit-02');
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of protectsFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/protects&/);
    }

    // A second pill joins with a comma in one query param (toggle order).
    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(protectsFetchUrls(fetchMock)).toContain(
        '/api/v1/protects?commitServer=p4-commit-02%2Cp4-commit-01',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<ProtectsView />);

    await waitFor(() => expect(screen.getByText('p4admin')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search effective protections/i }),
      'contractors',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('contractors')).toBeInTheDocument();
    expect(within(table).queryByText('p4admin')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('degrades gracefully when a commit server refuses protects, keeping the other servers', async () => {
    mockFetch(jsonResponse(ERROR_PROTECTS));
    render(<ProtectsView />);

    // The healthy server's row still renders next to the error row.
    expect(await screen.findByText('contractors')).toBeInTheDocument();
    expect(
      screen.getByText('User does not have super/admin permission on this commit server'),
    ).toBeInTheDocument();
    expect(screen.getByText('1 commit server error')).toBeInTheDocument();
  });

  it('shows the empty state when no effective matches are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<ProtectsView />);

    expect(await screen.findByText('No effective protection matches returned.')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('shows an error banner when the protects endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<ProtectsView />);

    expect(
      await screen.findByText(/Unable to load effective protections from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/protects')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('refetches /api/v1/protects when the Refresh button is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<ProtectsView />);

    await waitFor(() => expect(screen.getByText('p4admin')).toBeInTheDocument());
    const initial = protectsFetchUrls(fetchMock).length;

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(protectsFetchUrls(fetchMock).length).toBeGreaterThan(initial);
    });
  });
});