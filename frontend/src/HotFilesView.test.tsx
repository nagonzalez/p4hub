import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import HotFilesView from './HotFilesView';
import type { HotFile } from './types';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function makeHotFile(overrides: Partial<HotFile> = {}): HotFile {
  return {
    commitServer: 'commit-us-west',
    commitGroup: 'commit-us-west',
    serverId: 'commit-us-west',
    file: '//game/main/Source/Engine/TerrainRenderer.cpp',
    user: 'alice',
    client: 'alice_game_ws',
    count: 1_284,
    ...overrides,
  };
}

const HOT_FILES: HotFile[] = [
  makeHotFile(),
  makeHotFile({
    file: '//game/main/Content/Shared/terrain_atlas.vdb',
    user: null,
    client: null,
    count: 4_210,
  }),
  makeHotFile({
    commitServer: 'commit-eu-central',
    commitGroup: 'commit-eu-central',
    serverId: 'commit-eu-central',
    file: '//tools/main/Build/Scripts/package_build.py',
    user: 'build-service',
    client: null,
    count: 772,
  }),
];

function jsonResponse(data: unknown, ok = true, status = 200): Response {
  return {
    ok,
    status,
    json: async () => data,
  } as Response;
}

describe('HotFilesView', () => {
  it('loads hot files from the API and renders every field with commit-server attribution', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith('/api/v1/topology')) return jsonResponse({ groups: [] });
      expect(url).toBe('/api/v1/hotfiles');
      return jsonResponse(HOT_FILES);
    });
    vi.stubGlobal('fetch', fetchMock);

    render(<HotFilesView />);

    // Wait until the data has rendered.
    expect(await screen.findByText('//game/main/Source/Engine/TerrainRenderer.cpp')).toBeInTheDocument();

    expect(screen.getByText('//game/main/Source/Engine/TerrainRenderer.cpp')).toBeInTheDocument();
    expect(screen.getByText('alice')).toBeInTheDocument();
    expect(screen.getByText('alice_game_ws')).toBeInTheDocument();
    expect(screen.getByText('1,284')).toBeInTheDocument();
    expect(screen.getByText('//tools/main/Build/Scripts/package_build.py')).toBeInTheDocument();
    expect(screen.getByText('build-service')).toBeInTheDocument();
    // The access counter is rendered with locale-aware thousands separators.
    expect(screen.getByText('4,210')).toBeInTheDocument();
    // Every row shows the commit server it was reported by.
    const badges = screen.getAllByTitle(/^Commit server: /);
    expect(badges).toHaveLength(3);
    expect(within(badges[0] as HTMLElement).getByText('commit-us-west')).toBeInTheDocument();
    expect(
      within(badges[2] as HTMLElement).getByText('commit-eu-central'),
    ).toBeInTheDocument();
    // Server-aggregated rows render em-dashes for the missing user/client.
    const emDashCells = screen.getAllByText('—');
    expect(emDashCells.length).toBeGreaterThanOrEqual(3);
  });

  it('filters hot files by search query across file, user, and client', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        if (String(input).startsWith('/api/v1/topology')) return jsonResponse({ groups: [] });
        return jsonResponse(HOT_FILES);
      }),
    );
    const user = userEvent.setup();

    render(<HotFilesView />);
    expect(await screen.findByText('//game/main/Source/Engine/TerrainRenderer.cpp')).toBeInTheDocument();

    const search = screen.getByRole('searchbox', { name: 'Search Perforce hot files' });
    await user.type(search, 'terrain');

    // Both terrain files remain; the tools build script does not.
    expect(screen.getByText('//game/main/Source/Engine/TerrainRenderer.cpp')).toBeInTheDocument();
    expect(screen.getByText('//game/main/Content/Shared/terrain_atlas.vdb')).toBeInTheDocument();
    expect(
      screen.queryByText('//tools/main/Build/Scripts/package_build.py'),
    ).not.toBeInTheDocument();
    expect(screen.getByText('2 of 3')).toBeInTheDocument();

    await user.clear(search);
    await user.type(search, 'build-service');
    expect(screen.getByText('//tools/main/Build/Scripts/package_build.py')).toBeInTheDocument();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('discovers commit-server pills and refetches with a commitGroup filter', async () => {
    const urls: string[] = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        urls.push(url);
        if (url.startsWith('/api/v1/topology')) {
          return jsonResponse({
            groups: [
              {
                commitGroup: 'commit-us-west',
                serverId: 'commit-us-west',
                commitServer: { id: 'commit-us-west' },
                members: [],
                memberCount: 0,
              },
              {
                commitGroup: 'commit-eu-central',
                serverId: 'commit-eu-central',
                commitServer: { id: 'commit-eu-central' },
                members: [],
                memberCount: 0,
              },
            ],
          });
        }
        return jsonResponse(HOT_FILES);
      }),
    );
    const user = userEvent.setup();

    render(<HotFilesView />);
    expect(await screen.findByText('//game/main/Source/Engine/TerrainRenderer.cpp')).toBeInTheDocument();

    // Pills are discovered from the topology groups.
    const group = await screen.findByRole('group');
    expect(within(group).getByRole('button', { name: 'All' })).toBeInTheDocument();
    expect(
      within(group).getByRole('button', { name: 'commit-us-west' }),
    ).toBeInTheDocument();
    expect(
      within(group).getByRole('button', { name: 'commit-eu-central' }),
    ).toBeInTheDocument();

    // Selecting a single pill keeps every discovered option visible and
    // refetches with the commitGroup query parameter.
    await user.click(within(group).getByRole('button', { name: 'commit-eu-central' }));

    const filteredRequest = await vi.waitFor(() => {
      const filtered = urls.find((url) => url.includes('/api/v1/hotfiles?'));
      expect(filtered).toBeDefined();
      return filtered;
    });
    expect(filteredRequest).toContain('commitGroup=commit-eu-central');
    // All pills (plus the All pill) remain selectable after filtering.
    expect(within(group).getByRole('button', { name: 'All' })).toBeInTheDocument();
    expect(
      within(group).getByRole('button', { name: 'commit-us-west' }),
    ).toBeInTheDocument();
    expect(
      within(group).getByRole('button', { name: 'commit-eu-central' }),
    ).toBeInTheDocument();
  });

  it('explains super/admin restrictions when every commit server returns no hot files', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        if (String(input).startsWith('/api/v1/topology')) return jsonResponse({ groups: [] });
        return jsonResponse([]);
      }),
    );

    render(<HotFilesView />);

    expect(await screen.findByText('No hot files found.')).toBeInTheDocument();
    expect(screen.getByText(/restricted to super\/admin users/)).toBeInTheDocument();
  });

  it('shows an error banner when the API request fails', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        if (String(input).startsWith('/api/v1/topology')) return jsonResponse({ groups: [] });
        return jsonResponse({ error: 'boom' }, false, 502);
      }),
    );

    render(<HotFilesView />);

    expect(await screen.findByText(/Unable to load Perforce hot files/)).toBeInTheDocument();
    expect(screen.getByText(/HTTP 502/)).toBeInTheDocument();
  });

  it('refresh button refetches with refresh=true', async () => {
    const urls: string[] = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        urls.push(url);
        if (url.startsWith('/api/v1/topology')) return jsonResponse({ groups: [] });
        return jsonResponse(HOT_FILES);
      }),
    );

    render(<HotFilesView />);
    expect(await screen.findByText('//game/main/Source/Engine/TerrainRenderer.cpp')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Refresh/i }));

    await vi.waitFor(() => {
      expect(urls.some((url) => url.includes('/api/v1/hotfiles') && url.includes('refresh=true'))).toBe(true);
    });
  });
});