import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import PropertiesView from './PropertiesView';
import type { HealthStatus, P4Property, ServerNode, TopologySnapshot } from './types';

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

function makeProperty(
  overrides: Partial<P4Property> & Pick<P4Property, 'commitServer' | 'name'>,
): P4Property {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    value: '',
    sequence: null,
    time: null,
    modified: null,
    modifiedBy: null,
    scope: null,
    scopeName: null,
    ...overrides,
  };
}

const FIXTURE_PROPERTIES: P4Property[] = [
  makeProperty({
    commitServer: 'p4-commit-01',
    name: 'p4.ldap.server',
    value: 'ldaps://ldap-us-west.example.com:636',
    sequence: 7,
    time: 1_735_689_600,
    modified: 1_740_000_000,
    modifiedBy: 'super',
  }),
  makeProperty({
    commitServer: 'p4-commit-02',
    name: 'p4.ldap.configuration',
    value: 'ldaps://ldap-eu-central.example.com:636',
    sequence: 5,
    time: 1_736_208_000,
    modifiedBy: 'franz',
  }),
  makeProperty({
    commitServer: 'p4-commit-02',
    name: 'p4.ldap.server',
    value: 'ldaps://ldap-eu-central.example.com:636',
    sequence: 4,
    scope: 'service',
    scopeName: 'build-service',
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(propertiesResponse: Response = jsonResponse(FIXTURE_PROPERTIES)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/topology')) {
      return jsonResponse(makeTopology(['p4-commit-01', 'p4-commit-02']));
    }
    if (url.startsWith('/api/v1/properties')) {
      return propertiesResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/properties` fetch call made so far. */
function propertiesFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/properties'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('PropertiesView', () => {
  it('loads properties from an unfiltered /api/v1/properties URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<PropertiesView />);

    await waitFor(() => expect(screen.getAllByText('p4.ldap.server').length).toBeGreaterThan(0));
    expect(screen.getByText('p4.ldap.configuration')).toBeInTheDocument();
    expect(propertiesFetchUrls(fetchMock)).toContain('/api/v1/properties');

    // The real `p4 -ztag property -l` fields render: values, sequence,
    // modification metadata, and the scoped-property badge.
    const table = screen.getByRole('table');
    expect(
      within(table).getAllByText('ldaps://ldap-us-west.example.com:636').length,
    ).toBeGreaterThan(0);
    expect(within(table).getByText('7')).toBeInTheDocument();
    expect(within(table).getByText('5')).toBeInTheDocument();
    expect(within(table).getByText('super')).toBeInTheDocument();
    expect(within(table).getByText('franz')).toBeInTheDocument();
    expect(within(table).getByText('service')).toBeInTheDocument();
    expect(within(table).getByText('build-service')).toBeInTheDocument();

    // A property without modification tags renders em-dashes instead of
    // breaking the record.
    expect(within(table).getAllByText('—').length).toBeGreaterThan(0);
  });

  it('builds a valid ?commitGroup= URL when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<PropertiesView />);

    await waitFor(() => expect(screen.getByText('p4.ldap.configuration')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'p4-commit-02' });
    await user.click(pill);

    await waitFor(() => {
      expect(propertiesFetchUrls(fetchMock)).toContain(
        '/api/v1/properties?commitGroup=p4-commit-02',
      );
    });
    // Guard against the malformed `&`-suffixed path regression outright.
    for (const url of propertiesFetchUrls(fetchMock)) {
      expect(url).not.toMatch(/\/api\/v1\/properties&/);
    }
  });

  it('joins multiple selected commit servers with a comma in one query param', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<PropertiesView />);

    await waitFor(() => expect(screen.getByText('p4.ldap.configuration')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'p4-commit-01' }));
    await waitFor(() => {
      expect(propertiesFetchUrls(fetchMock)).toContain(
        '/api/v1/properties?commitGroup=p4-commit-01',
      );
    });

    await user.click(screen.getByRole('button', { name: 'p4-commit-02' }));
    await waitFor(() => {
      expect(propertiesFetchUrls(fetchMock)).toContain(
        '/api/v1/properties?commitGroup=p4-commit-01%2Cp4-commit-02',
      );
    });
  });

  it('filters rows client-side via the search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<PropertiesView />);

    await waitFor(() => expect(screen.getByText('p4.ldap.configuration')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search perforce properties/i }),
      'configuration',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('p4.ldap.configuration')).toBeInTheDocument();
    expect(within(table).queryByText('p4.ldap.server')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('shows the empty state with the super/admin permission hint when no properties are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<PropertiesView />);

    expect(await screen.findByText('No Perforce properties found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 property/)).toBeInTheDocument();
    expect(screen.getByText(/super\/admin/)).toBeInTheDocument();
  });

  it('shows an error banner when the properties endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<PropertiesView />);

    expect(
      await screen.findByText(/Unable to load Perforce properties from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/properties')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<PropertiesView />);

    await waitFor(() => expect(screen.getByText('p4.ldap.configuration')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(propertiesFetchUrls(fetchMock)).toContain('/api/v1/properties?refresh=true');
    });
  });
});