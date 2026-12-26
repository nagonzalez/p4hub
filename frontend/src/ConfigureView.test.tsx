import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ConfigureView from './ConfigureView';
import type { Configurable } from './types';

function makeConfigurable(
  overrides: Partial<Configurable> & Pick<Configurable, 'commitServer' | 'configurable'>,
): Configurable {
  return {
    commitGroup: overrides.commitServer,
    serverId: overrides.commitServer,
    value: '1',
    ...overrides,
  };
}

const FIXTURE_CONFIGURABLES: Configurable[] = [
  makeConfigurable({ commitServer: 'p4-commit-01', configurable: 'commit-cache', value: '1' }),
  makeConfigurable({ commitServer: 'p4-commit-01', configurable: 'commit-check', value: '0' }),
  makeConfigurable({
    commitServer: 'p4-commit-02',
    configurable: 'commit-cache',
    value: '0',
  }),
  // A configurable the server reports without a value renders an empty cell.
  makeConfigurable({
    commitServer: 'p4-commit-02',
    configurable: 'journalprefix',
    value: null,
  }),
];

/** Minimal `Response`-shaped stub for the mocked `fetch`. */
function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => data } as Response;
}

function mockFetch(configureResponse: Response = jsonResponse(FIXTURE_CONFIGURABLES)) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    void init;
    if (url.startsWith('/api/v1/configure')) {
      return configureResponse;
    }
    throw new Error(`Unexpected fetch: ${url}`);
  }) as ReturnType<typeof vi.fn>;
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

describe('ConfigureView', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it('renders configurable rows with values and commit server attribution', async () => {
    mockFetch();
    render(<ConfigureView />);

    expect(await screen.findByText('Configurables')).toBeTruthy();
    await waitFor(() => expect(screen.getAllByText('commit-cache').length).toBe(2));
    expect(screen.getByText('commit-check')).toBeTruthy();
    expect(screen.getByText('journalprefix')).toBeTruthy();

    // Every row shows which commit server the configurable lives on.
    const badges = screen.getAllByTitle(/^Commit server: /);
    expect(badges.length).toBe(4);

    // The value-less configurable renders an empty cell instead of breaking.
    const valuelessRow = screen
      .getAllByText('journalprefix')
      .map((cell) => cell.closest('tr'))
      .find(Boolean)!;
    expect(within(valuelessRow).getByText('—')).toBeTruthy();
  });

  it('filters rows by the search query across names and values', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<ConfigureView />);

    await screen.findByText('journalprefix');
    await user.type(screen.getByLabelText('Search configurables'), 'journal');

    expect(screen.getByText('journalprefix')).toBeTruthy();
    expect(screen.queryByText('commit-cache')).toBeNull();
    expect(screen.getByText('1 of 4')).toBeTruthy();
  });

  it('narrows rows with the dynamic commit server filter pills', async () => {
    const user = userEvent.setup();
    mockFetch();
    render(<ConfigureView />);

    await screen.findByText('journalprefix');
    // Pills are discovered from the loaded data.
    const filter = screen.getByRole('group', { name: 'Commit server filter' });
    await user.click(within(filter).getByRole('button', { name: 'p4-commit-02' }));

    expect(screen.getByText('journalprefix')).toBeTruthy();
    expect(screen.queryByText('commit-check')).toBeNull();
    // Both surviving rows belong to the selected commit server.
    const badges = screen.getAllByTitle(/^Commit server: /);
    expect(badges.length).toBe(2);
    expect(badges.every((badge) => badge.title === 'Commit server: p4-commit-02')).toBe(true);

    // Toggling the pill back to `All` restores every row.
    await user.click(within(filter).getByRole('button', { name: 'All' }));
    await waitFor(() => expect(screen.getAllByText('commit-cache').length).toBe(2));
  });

  it('refreshes with ?refresh=true to bypass the server-side cache', async () => {
    const user = userEvent.setup();
    const fetchMock = mockFetch();
    render(<ConfigureView />);

    await screen.findByText('journalprefix');
    await user.click(screen.getByRole('button', { name: 'Refresh' }));

    await waitFor(() => {
      const urls = fetchMock.mock.calls.map(([input]) => String(input));
      expect(urls).toContain('/api/v1/configure?refresh=true');
    });
  });

  it('shows an empty state when no configurables are reported', async () => {
    mockFetch(jsonResponse([]));
    render(<ConfigureView />);

    expect(await screen.findByText('No configurables found.')).toBeTruthy();
    // No filter pills render when the table is empty.
    expect(screen.queryByRole('group', { name: 'Commit server filter' })).toBeNull();
  });

  it('surfaces permission failures without breaking the view', async () => {
    mockFetch(jsonResponse({ error: 'forbidden' }, false, 403));
    render(<ConfigureView />);

    const banner = await screen.findByText(/Unable to load the Perforce configurables/);
    expect(banner.textContent).toContain('HTTP 403');
    // The banner explains the super/admin privilege requirement and the
    // table is not rendered as an empty success state.
    expect(banner.textContent).toContain('super/admin privileges');
    expect(screen.queryByText('No configurables found.')).toBeNull();
  });
});