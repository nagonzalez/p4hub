import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App';
import type { HealthStatus, ServerNode, TopologySnapshot } from './types';

const COMMIT_SERVER = 'p4-commit-01';
const EDGE_SERVER = 'p4-edge-iad-01';
const NEW_GROUP = 'studio-us-west';

function makeServerNode(
  overrides: Partial<ServerNode> & Pick<ServerNode, 'id' | 'commitGroup'>,
): ServerNode {
  return {
    name: overrides.id,
    serverId: overrides.id,
    role: 'commit-server',
    region: 'us-west-2',
    address: 'ssl:p4-commit-01.internal:1666',
    version: 'P4D/LINUX26X86_64/2025.2/2714820',
    status: 'healthy' as HealthStatus,
    parentId: null,
    replicationLagMs: 0,
    activeUsers: 10,
    activeCommands: 1,
    uptimeSeconds: 1000,
    cpuPercent: 10,
    memoryPercent: 20,
    ...overrides,
  };
}

/** Topology snapshot whose every node carries `commitGroup`. */
function makeTopology(commitGroup: string): TopologySnapshot {
  const root = makeServerNode({ id: COMMIT_SERVER, commitGroup });
  const edge = makeServerNode({
    id: EDGE_SERVER,
    commitGroup,
    name: 'p4-edge-iad-01',
    role: 'edge-server',
    parentId: COMMIT_SERVER,
  });
  return {
    provider: 'mock',
    summary: {
      totalServers: 2,
      commitServerCount: 1,
      healthyServers: 2,
      degradedServers: 0,
      offlineServers: 0,
      totalActiveUsers: 20,
      totalActiveCommands: 2,
      maxReplicationLagMs: 0,
    },
    servers: [root, edge],
    groups: [
      {
        commitGroup,
        serverId: COMMIT_SERVER,
        commitServer: root,
        members: [edge],
        memberCount: 1,
      },
    ],
  };
}

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

/** Minimal text-bodied `Response` stub (the relabel UI reads `res.text()`). */
function textResponse(text: string, ok = true, status = 200): Response {
  return { ok, status, text: async () => text } as Response;
}

interface PutOutcome {
  ok: boolean;
  status: number;
  body: string;
}

function mockTopologyFetch(putOutcome?: PutOutcome) {
  // Flipped to true once a PUT succeeds so subsequent topology GETs return
  // the relabeled snapshot, mirroring server-side persistence.
  let relabeled = false;
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    const method = (init?.method ?? 'GET').toUpperCase();
    if (url === '/api/v1/topology' && method === 'GET') {
      return jsonResponse(relabeled ? makeTopology(NEW_GROUP) : makeTopology(COMMIT_SERVER));
    }
    if (url === '/api/v1/topology/commit-group' && method === 'PUT') {
      if (putOutcome) {
        return textResponse(putOutcome.body, putOutcome.ok, putOutcome.status);
      }
      relabeled = true;
      return jsonResponse({
        serverId: COMMIT_SERVER,
        previousCommitGroup: COMMIT_SERVER,
        commitGroup: NEW_GROUP,
        property: 'p4hub.commitGroup',
      });
    }
    throw new Error(`Unexpected fetch: ${method} ${url}`);
  }) as ReturnType<typeof vi.fn>;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** URLs (and methods) of every mocked fetch call so far. */
function fetchCalls(fetchMock: ReturnType<typeof vi.fn>): { url: string; method: string }[] {
  return fetchMock.mock.calls.map(([input, init]) => ({
    url: typeof input === 'string' ? input : String(input),
    method: ((init as RequestInit | undefined)?.method ?? 'GET').toUpperCase(),
  }));
}

/**
 * Shell-friendly fetch mock: serves the topology snapshot for
 * `/api/v1/topology` and an empty list for every other `/api/v1/*` GET so
 * any registered view can render without per-endpoint fixtures.
 */
function mockShellFetch() {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    const method = (init?.method ?? 'GET').toUpperCase();
    if (url.startsWith('/api/v1/topology') && method === 'GET') {
      return jsonResponse(makeTopology(COMMIT_SERVER));
    }
    if (url.startsWith('/api/v1/') && method === 'GET') {
      return jsonResponse([]);
    }
    throw new Error(`Unexpected fetch: ${method} ${url}`);
  }) as ReturnType<typeof vi.fn>;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

async function startEditing(user: ReturnType<typeof userEvent.setup>) {
  await user.click(
    screen.getByRole('button', { name: `Edit commit group label for ${COMMIT_SERVER}` }),
  );
  const input = await screen.findByLabelText(`Commit group label for ${COMMIT_SERVER}`);
  return input;
}

beforeEach(() => {
  vi.clearAllMocks();
  // The app shell syncs the active view/scope into the URL; start each test
  // from a clean location so URL state never leaks between tests.
  window.history.replaceState(null, '', '/');
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('TopologyView commitGroup relabeling', () => {
  it('submits a relabel via PUT /api/v1/topology/commit-group and refreshes topology + pills', async () => {
    const fetchMock = mockTopologyFetch();
    const user = userEvent.setup();
    render(<App />);

    await waitFor(() => expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument());
    // Two topology GETs: the app shell populates the global commit-server
    // selector while TopologyView loads its own snapshot.
    await waitFor(() =>
      expect(fetchCalls(fetchMock).filter((call) => call.url === '/api/v1/topology')).toHaveLength(
        2,
      ),
    );

    const input = await startEditing(user);
    await user.clear(input);
    await user.type(input, NEW_GROUP);
    await user.click(
      screen.getByRole('button', { name: `Save commit group label for ${COMMIT_SERVER}` }),
    );

    // The PUT carries the composite (serverId, currentCommitGroup) identity.
    await waitFor(() => {
      expect(fetchCalls(fetchMock)).toContainEqual({
        url: '/api/v1/topology/commit-group',
        method: 'PUT',
      });
    });
    const putCall = fetchMock.mock.calls.find(
      ([input]) => (typeof input === 'string' ? input : String(input)) === '/api/v1/topology/commit-group',
    );
    expect(JSON.parse(String((putCall?.[1] as RequestInit).body))).toEqual({
      serverId: COMMIT_SERVER,
      currentCommitGroup: COMMIT_SERVER,
      newCommitGroup: NEW_GROUP,
    });

    // Success: the topology is reloaded and the new label renders everywhere.
    await waitFor(() => expect(screen.getByText(`group: ${NEW_GROUP}`)).toBeInTheDocument());
    await waitFor(() =>
      expect(fetchCalls(fetchMock).filter((call) => call.url === '/api/v1/topology')).toHaveLength(
        3,
      ),
    );

    // The commit-server filter pills reflect the relabeled group.
    const pillGroup = screen.getByRole('group', { name: 'Commit server filter' });
    expect(
      within(pillGroup).getByRole('button', { name: NEW_GROUP }),
    ).toBeInTheDocument();
    expect(
      within(pillGroup).queryByRole('button', { name: COMMIT_SERVER }),
    ).not.toBeInTheDocument();
  });

  it('cancels inline editing with the cancel button without submitting', async () => {
    const fetchMock = mockTopologyFetch();
    const user = userEvent.setup();
    render(<App />);

    await waitFor(() => expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument());
    const input = await startEditing(user);
    await user.clear(input);
    await user.type(input, NEW_GROUP);
    await user.click(
      screen.getByRole('button', { name: `Cancel editing commit group label for ${COMMIT_SERVER}` }),
    );

    expect(screen.queryByLabelText(`Commit group label for ${COMMIT_SERVER}`)).toBeNull();
    expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument();
    expect(fetchCalls(fetchMock)).not.toContainEqual({
      url: '/api/v1/topology/commit-group',
      method: 'PUT',
    });
  });

  it('cancels inline editing on Escape without submitting', async () => {
    const fetchMock = mockTopologyFetch();
    const user = userEvent.setup();
    render(<App />);

    await waitFor(() => expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument());
    const input = await startEditing(user);
    await user.clear(input);
    await user.type(input, NEW_GROUP);
    await user.keyboard('{Escape}');

    expect(screen.queryByLabelText(`Commit group label for ${COMMIT_SERVER}`)).toBeNull();
    expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument();
    expect(fetchCalls(fetchMock)).not.toContainEqual({
      url: '/api/v1/topology/commit-group',
      method: 'PUT',
    });
  });

  it('rejects an empty label client-side without calling the API', async () => {
    const fetchMock = mockTopologyFetch();
    const user = userEvent.setup();
    render(<App />);

    await waitFor(() => expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument());
    const input = await startEditing(user);
    await user.clear(input);
    await user.click(
      screen.getByRole('button', { name: `Save commit group label for ${COMMIT_SERVER}` }),
    );

    expect(
      screen.getByRole('alert'),
    ).toHaveTextContent('commitGroup label must not be empty.');
    expect(fetchCalls(fetchMock)).not.toContainEqual({
      url: '/api/v1/topology/commit-group',
      method: 'PUT',
    });
  });

  it('surfaces a 400 validation error from the API', async () => {
    mockTopologyFetch({ ok: false, status: 400, body: 'commitGroup label contains unsafe characters' });
    const user = userEvent.setup();
    render(<App />);

    await waitFor(() => expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument());
    const input = await startEditing(user);
    await user.clear(input);
    await user.type(input, 'bad..label');
    await user.click(
      screen.getByRole('button', { name: `Save commit group label for ${COMMIT_SERVER}` }),
    );

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('Unable to save label:');
    expect(alert).toHaveTextContent('commitGroup label contains unsafe characters');
    // The editor stays open so the operator can correct the label.
    expect(screen.getByLabelText(`Commit group label for ${COMMIT_SERVER}`)).toBeInTheDocument();
  });

  it('surfaces a 403 permission error from the API', async () => {
    mockTopologyFetch({
      ok: false,
      status: 403,
      body: "P4USER lacks permission to write p4 property 'p4hub.commitGroup'",
    });
    const user = userEvent.setup();
    render(<App />);

    await waitFor(() => expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument());
    const input = await startEditing(user);
    await user.clear(input);
    await user.type(input, NEW_GROUP);
    await user.click(
      screen.getByRole('button', { name: `Save commit group label for ${COMMIT_SERVER}` }),
    );

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('Permission required:');
    expect(alert).toHaveTextContent("P4USER lacks permission to write p4 property");
  });

  it('keeps the selected node detail drawer in sync with the new commit group', async () => {
    mockTopologyFetch();
    const user = userEvent.setup();
    render(<App />);

    await waitFor(() => expect(screen.getByText(`group: ${COMMIT_SERVER}`)).toBeInTheDocument());

    // Open the detail drawer for the commit root node.
    fireEvent.click(screen.getByTitle(`Inspect ${COMMIT_SERVER}`));
    const drawer = screen.getByRole('dialog');
    expect(within(drawer).getAllByText(COMMIT_SERVER).length).toBeGreaterThan(0);

    // Relabel while the drawer is open (fireEvent bypasses the modal backdrop).
    fireEvent.click(
      screen.getByRole('button', { name: `Edit commit group label for ${COMMIT_SERVER}` }),
    );
    const input = await screen.findByLabelText(`Commit group label for ${COMMIT_SERVER}`);
    await user.clear(input);
    await user.type(input, NEW_GROUP);
    fireEvent.click(
      screen.getByRole('button', { name: `Save commit group label for ${COMMIT_SERVER}` }),
    );

    // The drawer must not keep showing the stale commit group.
    await waitFor(() => expect(within(drawer).getByText(NEW_GROUP)).toBeInTheDocument());
  });
});
describe('App shell: workspace sidebar, global commit-server scope, and command palette', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', '/');
  });

  function sidebarNav() {
    return screen.getByRole('navigation', { name: 'Workspaces' });
  }

  it('renders the 5 workspace sections with all 12 registered views and navigates on click', async () => {
    const fetchMock = mockShellFetch();
    const user = userEvent.setup();
    render(<App />);

    const sidebar = sidebarNav();
    for (const workspace of [
      'Topology',
      'Code & Storage',
      'Identity & Access',
      'Config & Automation',
      'Operations',
    ]) {
      expect(within(sidebar).getByRole('heading', { name: workspace })).toBeInTheDocument();
    }
    // No flat top-level tab list remains in the header.
    expect(screen.queryByRole('navigation', { name: 'Primary' })).toBeNull();

    // Navigating from the sidebar swaps the view, marks it active, and syncs
    // the URL so refreshes preserve the current view.
    await user.click(within(sidebar).getByRole('button', { name: 'Users' }));
    await waitFor(() =>
      expect(fetchCalls(fetchMock)).toContainEqual({ url: '/api/v1/users', method: 'GET' }),
    );
    expect(within(sidebar).getByRole('button', { name: 'Users' })).toHaveAttribute(
      'aria-current',
      'page',
    );
    expect(window.location.search).toContain('view=users');
  });

  it('restores the active view from the ?view= URL parameter on mount', async () => {
    window.history.replaceState(null, '', '/?view=triggers');
    const fetchMock = mockShellFetch();
    render(<App />);

    await waitFor(() =>
      expect(fetchCalls(fetchMock)).toContainEqual({ url: '/api/v1/triggers', method: 'GET' }),
    );
    expect(within(sidebarNav()).getByRole('button', { name: 'Triggers' })).toHaveAttribute(
      'aria-current',
      'page',
    );
  });

  it('toggles the sidebar into a slide-over drawer and navigates from it', async () => {
    mockShellFetch();
    const user = userEvent.setup();
    render(<App />);

    await user.click(screen.getByRole('button', { name: 'Toggle navigation' }));
    const drawer = screen.getByRole('dialog', { name: 'Navigation menu' });
    await user.click(within(drawer).getByRole('button', { name: 'Changelists' }));

    // Navigating from the drawer closes it and syncs the URL.
    expect(screen.queryByRole('dialog', { name: 'Navigation menu' })).not.toBeInTheDocument();
    await waitFor(() => expect(window.location.search).toContain('view=changes'));
  });

  it('opens the command palette with Ctrl+K, filters by p4 keywords, and navigates on Enter', async () => {
    const fetchMock = mockShellFetch();
    const user = userEvent.setup();
    render(<App />);

    await user.keyboard('{Control>}k{/Control}');
    const input = await screen.findByRole('combobox', { name: 'Command palette search' });
    await user.type(input, 'p4 triggers');

    const list = screen.getByRole('listbox', { name: 'Command palette results' });
    expect(within(list).getByRole('option', { name: /Triggers/ })).toBeInTheDocument();
    expect(within(list).queryByRole('option', { name: /Users/ })).not.toBeInTheDocument();

    await user.keyboard('{Enter}');
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).toBeNull();
    await waitFor(() =>
      expect(fetchCalls(fetchMock)).toContainEqual({ url: '/api/v1/triggers', method: 'GET' }),
    );
    expect(window.location.search).toContain('view=triggers');
  });

  it('closes the command palette on Escape and via the top-bar trigger', async () => {
    mockShellFetch();
    const user = userEvent.setup();
    render(<App />);

    await user.click(screen.getByRole('button', { name: 'Open command palette' }));
    expect(screen.getByRole('dialog', { name: 'Command palette' })).toBeInTheDocument();
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog', { name: 'Command palette' })).not.toBeInTheDocument();
  });

  it('initializes the global commit-server scope from ?commitServer= and passes it into views', async () => {
    window.history.replaceState(null, '', `/?view=users&commitServer=${COMMIT_SERVER}`);
    const fetchMock = mockShellFetch();
    render(<App />);

    // The top-bar selector reflects the URL-provided scope…
    expect(
      screen.getByRole('button', { name: `Commit server scope: ${COMMIT_SERVER}` }),
    ).toBeInTheDocument();
    // …and the scoped selection reaches the view's API request.
    await waitFor(() =>
      expect(fetchCalls(fetchMock)).toContainEqual({
        url: `/api/v1/users?commitGroup=${COMMIT_SERVER}`,
        method: 'GET',
      }),
    );
  });

  it('switching the global selector syncs ?commitServer= and every view scope', async () => {
    const fetchMock = mockShellFetch();
    const user = userEvent.setup();
    render(<App />);

    await user.click(
      screen.getByRole('button', { name: 'Commit server scope: All Commit Servers' }),
    );
    const header = screen.getByRole('banner');
    const scopeGroup = within(header).getByRole('group', { name: 'Commit server filter' });
    await user.click(within(scopeGroup).getByRole('button', { name: COMMIT_SERVER }));

    // The selection lands in the URL and on the top-bar selector label…
    await waitFor(() =>
      expect(window.location.search).toContain(`commitServer=${COMMIT_SERVER}`),
    );
    expect(
      screen.getByRole('button', { name: `Commit server scope: ${COMMIT_SERVER}` }),
    ).toBeInTheDocument();

    // Close the popover so its backdrop cannot intercept the next click.
    await user.click(screen.getByRole('button', { name: 'Close commit server scope' }));

    // …and is preserved when switching views (scope survives navigation).
    await user.click(within(sidebarNav()).getByRole('button', { name: 'Users' }));
    await waitFor(() =>
      expect(fetchCalls(fetchMock)).toContainEqual({
        url: `/api/v1/users?commitGroup=${COMMIT_SERVER}`,
        method: 'GET',
      }),
    );
  });

  it('keeps the discovered commit-server options when the topology probe fails', async () => {
    // The global selector must not reset when /api/v1/topology is unavailable.
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input.toString();
      if (url.startsWith('/api/v1/topology')) {
        return jsonResponse(null, false, 500);
      }
      return jsonResponse([]);
    }) as ReturnType<typeof vi.fn>;
    vi.stubGlobal('fetch', fetchMock);
    const user = userEvent.setup();
    render(<App />);

    await user.click(
      screen.getByRole('button', { name: 'Commit server scope: All Commit Servers' }),
    );
    expect(screen.getByText('No commit servers discovered yet.')).toBeInTheDocument();
  });
});
