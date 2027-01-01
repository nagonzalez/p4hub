import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ChangeDetailPanel from './ChangeDetailPanel';
import type { ChangeDetail } from './types';

function makeDetail(
  overrides: Partial<ChangeDetail> & Pick<ChangeDetail, 'change' | 'commitServer'>,
): ChangeDetail {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    time: 1_740_086_400,
    user: 'alice',
    client: 'alice_game_ws',
    status: 'submitted',
    changeType: 'public',
    description: 'Added coastal biome terrain tiles.\n\nReviewed by: bob',
    affectedFileCount: 3,
    affectedFiles: [
      { action: 'add', depotFile: '//game/main/assets/asset_031.tif#1/none', rev: 'None' },
      { action: 'edit', depotFile: '//game/main/config/settings.json#2/none', rev: '2/none' },
      {
        action: 'integrate',
        depotFile: '//game/main/assets/asset_031.tif#1/release',
        rev: '1/release',
      },
    ],
    ...overrides,
  };
}

const FIXTURE_DETAILS: ChangeDetail[] = [
  makeDetail({ change: 48_231, commitServer: 'commit-us-west' }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

/** Minimal error `Response` stub carrying a human-readable body. */
function errorResponse(status: number, message: string): Response {
  return { ok: false, status, text: async () => message } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(detailResponse: Response = jsonResponse(FIXTURE_DETAILS)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/changes/')) {
      return detailResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/changes/:id` fetch call made so far. */
function detailFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/changes/'));
}

function renderPanel(
  selection = { change: 48_231, commitServer: 'commit-us-west' },
  selectedServers: readonly string[] = [],
  onClose = () => {},
) {
  return render(
    <ChangeDetailPanel
      selection={selection}
      selectedServers={selectedServers}
      onClose={onClose}
    />,
  );
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('ChangeDetailPanel', () => {
  it('fetches /api/v1/changes/:id and renders the full describe field set', async () => {
    const fetchMock = mockFetch();
    renderPanel();

    await waitFor(() =>
      expect(detailFetchUrls(fetchMock)).toContain('/api/v1/changes/48231'),
    );
    // Changelist metadata.
    expect(screen.getByText('alice')).toBeInTheDocument();
    expect(screen.getByText('alice_game_ws')).toBeInTheDocument();
    expect(screen.getByText('commit-us-west')).toBeInTheDocument();
    expect(screen.getByText('submitted')).toBeInTheDocument();
    expect(screen.getByText('public')).toBeInTheDocument();
    expect(screen.getByText(/3 affected files/)).toBeInTheDocument();
    // The multiline description survives verbatim.
    expect(screen.getByText(/Reviewed by: bob/)).toBeInTheDocument();
    expect(screen.getByText(/Added coastal biome terrain tiles/)).toBeInTheDocument();
    // The affected-file table mirrors the complete ztag field set.
    const table = screen.getByRole('table');
    expect(within(table).getByText('add')).toBeInTheDocument();
    expect(within(table).getByText('//game/main/assets/asset_031.tif#1/none')).toBeInTheDocument();
    expect(within(table).getByText('None')).toBeInTheDocument();
    expect(within(table).getByText('//game/main/config/settings.json#2/none')).toBeInTheDocument();
    expect(within(table).getByText('2/none')).toBeInTheDocument();
    expect(within(table).getByText('integrate')).toBeInTheDocument();
    expect(within(table).getByText('1/release')).toBeInTheDocument();
  });

  it('renders one card per reporting commit server for a shared change number', async () => {
    mockFetch(
      jsonResponse([
        makeDetail({ change: 48_220, commitServer: 'commit-us-west', user: 'alice' }),
        makeDetail({ change: 48_220, commitServer: 'commit-eu-central', user: 'franz' }),
      ]),
    );
    renderPanel({ change: 48_220, commitServer: 'commit-us-west' });

    await waitFor(() => expect(screen.getByText('franz')).toBeInTheDocument());
    // Both servers report CL 48220: one card each, each with its badge.
    expect(screen.getAllByText('48220')).toHaveLength(2);
    expect(screen.getByText('commit-us-west')).toBeInTheDocument();
    expect(screen.getByText('commit-eu-central')).toBeInTheDocument();
  });

  it('hides cards of commit servers outside the selection without refetching', async () => {
    const fetchMock = mockFetch(
      jsonResponse([
        makeDetail({ change: 48_220, commitServer: 'commit-us-west', user: 'alice' }),
        makeDetail({ change: 48_220, commitServer: 'commit-eu-central', user: 'franz' }),
      ]),
    );
    const { rerender } = renderPanel({ change: 48_220, commitServer: 'commit-us-west' });

    await waitFor(() => expect(screen.getByText('franz')).toBeInTheDocument());
    const callsBefore = detailFetchUrls(fetchMock).length;

    rerender(
      <ChangeDetailPanel
        selection={{ change: 48_220, commitServer: 'commit-us-west' }}
        selectedServers={['commit-eu-central']}
        onClose={() => {}}
      />,
    );

    await waitFor(() => expect(screen.queryByText('alice')).not.toBeInTheDocument());
    expect(screen.getByText('franz')).toBeInTheDocument();
    // Filtering is client-side: the selection change never re-fetches.
    expect(detailFetchUrls(fetchMock)).toHaveLength(callsBefore);
  });

  it('refetches when the selection changes to another changelist', async () => {
    const fetchMock = mockFetch();
    const { rerender } = renderPanel();

    await waitFor(() =>
      expect(detailFetchUrls(fetchMock)).toContain('/api/v1/changes/48231'),
    );

    rerender(
      <ChangeDetailPanel
        selection={{ change: 48_232, commitServer: 'commit-eu-central' }}
        selectedServers={[]}
        onClose={() => {}}
      />,
    );

    await waitFor(() =>
      expect(detailFetchUrls(fetchMock)).toContain('/api/v1/changes/48232'),
    );
  });

  it('filters affected-file rows via the compact search box', async () => {
    const user = userEvent.setup();
    mockFetch();
    renderPanel();

    await waitFor(() => expect(screen.getByRole('table')).toBeInTheDocument());

    const searchbox = screen.getByRole('searchbox', { name: /search affected files/i });
    await user.type(searchbox, 'integrate');
    const table = screen.getByRole('table');
    expect(within(table).getByText('integrate')).toBeInTheDocument();
    expect(within(table).queryByText('add')).not.toBeInTheDocument();
    expect(within(table).queryByText('edit')).not.toBeInTheDocument();

    // Depot-path and revision searches match too.
    await user.clear(searchbox);
    await user.type(searchbox, 'settings.json');
    expect(within(screen.getByRole('table')).getByText('edit')).toBeInTheDocument();

    // A query matching nothing renders the inline empty note, not a crash.
    await user.clear(searchbox);
    await user.type(searchbox, 'zzz');
    expect(screen.getByText('No affected files match the current search.')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('renders a permission notice when every commit server denies describe', async () => {
    mockFetch(
      errorResponse(403, 'p4 -ztag describe -s was denied by every selected commit server'),
    );
    renderPanel();

    const notice = await screen.findByText(/Permission required/);
    expect(notice).toHaveTextContent('denied by every selected commit server');
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('surfaces backend error messages for failed describe requests', async () => {
    mockFetch(errorResponse(502, 'p4 -ztag describe -s failed on commit server commit-a'));
    renderPanel();

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('Unable to load describe output for changelist 48231');
    expect(alert).toHaveTextContent('failed on commit server commit-a');
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('explains when no commit server reports the changelist', async () => {
    mockFetch(jsonResponse([]));
    renderPanel();

    expect(
      await screen.findByText(/Changelist 48231 was not reported by any commit server/),
    ).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('notes when the selected commit servers hide all describe output', async () => {
    mockFetch();
    renderPanel({ change: 48_231, commitServer: 'commit-us-west' }, ['commit-eu-central']);

    expect(
      await screen.findByText('No describe output from the selected commit servers.'),
    ).toBeInTheDocument();
  });

  it('renders sparse describe records with em-dash placeholders', async () => {
    mockFetch(
      jsonResponse([
        makeDetail({
          change: 48_229,
          commitServer: 'commit-eu-central',
          time: null,
          status: null,
          changeType: null,
          description: '',
          affectedFileCount: null,
          affectedFiles: [{ action: 'edit', depotFile: null, rev: null }],
        }),
      ]),
    );
    renderPanel({ change: 48_229, commitServer: 'commit-eu-central' });

    await waitFor(() => expect(screen.getByText('alice')).toBeInTheDocument());
    expect(screen.getByText('1 affected file')).toBeInTheDocument();
    // Depot file and revision are both omitted: two em-dash placeholders.
    const table = screen.getByRole('table');
    expect(within(table).getAllByText('—').length).toBeGreaterThanOrEqual(2);
    // The empty description renders the placeholder, not a blank block.
    expect(screen.getByText('No description')).toBeInTheDocument();
  });

  it('passes refresh=true when the panel Refresh button is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    renderPanel();

    await waitFor(() => expect(screen.getByText('alice_game_ws')).toBeInTheDocument());

    await user.click(
      screen.getByRole('button', { name: /refresh describe output for changelist 48231/i }),
    );

    await waitFor(() =>
      expect(detailFetchUrls(fetchMock)).toContain('/api/v1/changes/48231?refresh=true'),
    );
  });

  it('calls onClose from the close button', async () => {
    mockFetch();
    const onClose = vi.fn();
    const user = userEvent.setup();
    renderPanel({ change: 48_231, commitServer: 'commit-us-west' }, [], onClose);

    await waitFor(() => expect(screen.getByText('alice_game_ws')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: 'Close describe panel' }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});