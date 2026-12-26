import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import TypemapView from './TypemapView';
import type { TypemapEntry } from './types';

function makeTypemap(
  overrides: Partial<TypemapEntry> & Pick<TypemapEntry, 'commitServer' | 'index' | 'fileType' | 'path'>,
): TypemapEntry {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    raw: `${overrides.fileType} ${overrides.path}`,
    ...overrides,
  };
}

// Mirrors the realistic mock/CLI fixtures: one entry per `TypeMapN` row with
// official filetypes and a double-quoted depot pattern containing spaces.
const FIXTURE_ENTRIES: TypemapEntry[] = [
  makeTypemap({ commitServer: 'commit-us-west', index: 0, fileType: 'text', path: '*.c' }),
  makeTypemap({ commitServer: 'commit-us-west', index: 1, fileType: 'text', path: '*.h' }),
  makeTypemap({
    commitServer: 'commit-us-west',
    index: 2,
    fileType: 'binary',
    path: '*.zip',
  }),
  makeTypemap({
    commitServer: 'commit-us-west',
    index: 3,
    fileType: 'ltext',
    path: '//depot/docs/My Project/*.pdf',
    raw: 'ltext "//depot/docs/My Project/*.pdf"',
  }),
  makeTypemap({ commitServer: 'commit-eu-central', index: 0, fileType: 'text+x', path: '*.py' }),
  makeTypemap({ commitServer: 'commit-eu-central', index: 1, fileType: 'utf16', path: '*.txt' }),
  makeTypemap({ commitServer: 'commit-eu-central', index: 2, fileType: 'binary+S', path: '*.gz' }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

type FetchMock = ReturnType<typeof vi.fn>;

function mockFetch(entriesResponse: Response = jsonResponse(FIXTURE_ENTRIES)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
    const url = typeof input === 'string' ? input : input.toString();
    if (url.startsWith('/api/v1/typemap')) {
      return entriesResponse;
    }
    throw new Error(`Unexpected fetch URL: ${url}`);
  }) as FetchMock;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** Returns the URL of every `/api/v1/typemap` fetch call made so far. */
function typemapFetchUrls(fetchMock: FetchMock): string[] {
  return fetchMock.mock.calls
    .map(([input]) => (typeof input === 'string' ? input : String(input)))
    .filter((url) => url.startsWith('/api/v1/typemap'));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('TypemapView', () => {
  it('loads typemap entries from an unfiltered /api/v1/typemap URL and renders rows', async () => {
    const fetchMock = mockFetch();
    render(<TypemapView />);

    await waitFor(() => expect(screen.getByText('*.c')).toBeInTheDocument());
    expect(screen.getByText('//depot/docs/My Project/*.pdf')).toBeInTheDocument();
    expect(typemapFetchUrls(fetchMock)).toContain('/api/v1/typemap');

    const table = screen.getByRole('table');
    // Filetypes render as badges; commit server attribution is visible.
    expect(within(table).getAllByText('text')).toHaveLength(2);
    expect(within(table).getByText('binary+S')).toBeInTheDocument();
    expect(within(table).getByText('utf16')).toBeInTheDocument();
    expect(within(table).getAllByText('commit-us-west').length).toBeGreaterThan(0);
    expect(within(table).getAllByText('commit-eu-central').length).toBeGreaterThan(0);
    // The `TypeMapN` table index is shown per row (0-based, restarting per
    // commit server, so `#0` appears once per server).
    expect(within(table).getAllByText('#0')).toHaveLength(2);
    expect(within(table).getByText('#3')).toBeInTheDocument();
    expect(screen.getByText('7 of 7')).toBeInTheDocument();
  });

  it('filters rows client-side via the search box across filetypes and patterns', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<TypemapView />);

    await waitFor(() => expect(screen.getByText('*.py')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search typemap/i }),
      'binary',
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('*.zip')).toBeInTheDocument();
    expect(within(table).getByText('*.gz')).toBeInTheDocument();
    expect(within(table).queryByText('*.c')).not.toBeInTheDocument();
    expect(screen.getByText('2 of 7')).toBeInTheDocument();
    // Search is client-side: no extra endpoint call is made.
    expect(typemapFetchUrls(fetchMock)).toHaveLength(1);
  });

  it('filters rows client-side when a commit server pill is clicked', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<TypemapView />);

    await waitFor(() => expect(screen.getByText('*.c')).toBeInTheDocument());

    const pill = screen.getByRole('button', { name: 'commit-eu-central' });
    await user.click(pill);

    const table = screen.getByRole('table');
    expect(within(table).getByText('*.py')).toBeInTheDocument();
    expect(within(table).getByText('*.txt')).toBeInTheDocument();
    expect(within(table).getByText('*.gz')).toBeInTheDocument();
    expect(within(table).queryByText('*.c')).not.toBeInTheDocument();
    expect(screen.getByText('3 of 7')).toBeInTheDocument();
    // Commit server filtering is client-side on this view: no refetch.
    expect(typemapFetchUrls(fetchMock)).toHaveLength(1);
    // The other pill survives the narrowed table (options are retained).
    expect(screen.getByRole('button', { name: 'commit-us-west' })).toBeInTheDocument();
  });

  it('shows the empty state when no entries are returned', async () => {
    mockFetch(jsonResponse([]));
    render(<TypemapView />);

    expect(await screen.findByText(/No typemap entries found\./)).toBeInTheDocument();
  });

  it('shows a search-filter empty state distinct from the truly-empty state', async () => {
    mockFetch();
    const user = userEvent.setup();
    render(<TypemapView />);

    await waitFor(() => expect(screen.getByText('*.c')).toBeInTheDocument());

    await user.type(
      screen.getByRole('searchbox', { name: /search typemap/i }),
      'zzz',
    );

    expect(
      screen.getByText(/No typemap entries match the current search or commit server filter\./),
    ).toBeInTheDocument();
  });

  it('shows an error banner when the typemap endpoint fails', async () => {
    mockFetch(jsonResponse({ error: 'boom' }, false, 500));
    render(<TypemapView />);

    expect(
      await screen.findByText(/Unable to load the Perforce typemap table from/),
    ).toHaveTextContent('HTTP 500');
    expect(screen.getByText('/api/v1/typemap')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
    // The banner explains the admin-privilege requirement without breaking
    // the rest of the dashboard.
    expect(screen.getByText(/requires admin privileges/)).toBeInTheDocument();
  });

  it('passes refresh=true when the Refresh button is clicked to bypass the backend cache', async () => {
    const fetchMock = mockFetch();
    const user = userEvent.setup();
    render(<TypemapView />);

    await waitFor(() => expect(screen.getByText('*.c')).toBeInTheDocument());

    await user.click(screen.getByRole('button', { name: /refresh/i }));

    await waitFor(() => {
      expect(typemapFetchUrls(fetchMock)).toContain('/api/v1/typemap?refresh=true');
    });
  });
});