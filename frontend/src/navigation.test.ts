import { createElement, isValidElement } from 'react';
import { describe, expect, it } from 'vitest';
import {
  COMMIT_SERVER_PARAM,
  DEFAULT_VIEW,
  getNavView,
  getWorkspace,
  isViewId,
  matchesNavView,
  NAV_VIEWS,
  parseViewState,
  serializeViewState,
  viewsInWorkspace,
  VIEW_PARAM,
  workspaceOf,
  WORKSPACES,
  type ViewId,
  type WorkspaceId,
} from './navigation';

const EXPECTED_VIEWS: { id: ViewId; label: string; workspace: WorkspaceId }[] = [
  { id: 'topology', label: 'Topology', workspace: 'topology' },
  { id: 'depots', label: 'Depots & Streams', workspace: 'code-storage' },
  { id: 'changes', label: 'Changelists', workspace: 'code-storage' },
  { id: 'sizes', label: 'Sizes', workspace: 'code-storage' },
  { id: 'users', label: 'Users', workspace: 'identity-access' },
  { id: 'groups', label: 'Groups', workspace: 'identity-access' },
  { id: 'clients', label: 'Clients', workspace: 'identity-access' },
  { id: 'protect', label: 'Protections', workspace: 'identity-access' },
  { id: 'triggers', label: 'Triggers', workspace: 'config-automation' },
  { id: 'monitor', label: 'Monitor', workspace: 'operations' },
  { id: 'license', label: 'License', workspace: 'operations' },
  { id: 'upgrades', label: 'Upgrades', workspace: 'operations' },
];

describe('navigation registry', () => {
  it('registers all 12 views with unique ids, labels, descriptions, icons, and keywords', () => {
    expect(NAV_VIEWS).toHaveLength(12);
    const ids = new Set(NAV_VIEWS.map((view) => view.id));
    expect(ids.size).toBe(12);
    for (const view of NAV_VIEWS) {
      expect(view.label).toBeTruthy();
      expect(view.description).toBeTruthy();
      // Icons are renderable components (lucide-react exports forwardRef
      // objects, not plain functions, so validate renderability instead).
      expect(isValidElement(createElement(view.icon))).toBe(true);
      expect(view.keywords.length).toBeGreaterThan(0);
      expect(getNavView(view.id)).toBe(view);
    }
  });

  it('migrates every legacy view id and label without losing functionality', () => {
    expect(NAV_VIEWS.map((view) => view.id).sort()).toEqual(
      EXPECTED_VIEWS.map((view) => view.id).sort(),
    );
    for (const expected of EXPECTED_VIEWS) {
      const view = getNavView(expected.id);
      expect(view?.label).toBe(expected.label);
      expect(view?.workspace).toBe(expected.workspace);
    }
  });

  it('defines exactly the 5 domain workspaces in order', () => {
    expect(WORKSPACES.map((workspace) => workspace.id)).toEqual([
      'topology',
      'code-storage',
      'identity-access',
      'config-automation',
      'operations',
    ]);
    for (const workspace of WORKSPACES) {
      expect(workspace.label).toBeTruthy();
      expect(workspace.description).toBeTruthy();
      expect(isValidElement(createElement(workspace.icon))).toBe(true);
      expect(getWorkspace(workspace.id)).toBe(workspace);
    }
  });

  it('groups every view into one of the 5 workspaces with the expected membership', () => {
    const expectedMembership: Record<WorkspaceId, ViewId[]> = {
      topology: ['topology'],
      'code-storage': ['depots', 'changes', 'sizes'],
      'identity-access': ['users', 'groups', 'clients', 'protect'],
      'config-automation': ['triggers'],
      operations: ['monitor', 'license', 'upgrades'],
    };
    for (const workspace of WORKSPACES) {
      expect(viewsInWorkspace(workspace.id).map((view) => view.id)).toEqual(
        expectedMembership[workspace.id],
      );
    }
    // Every registered view belongs to a known workspace.
    for (const view of NAV_VIEWS) {
      expect(getWorkspace(view.workspace)).toBeDefined();
      expect(workspaceOf(view.id)?.id).toBe(view.workspace);
    }
  });

  it('uses globally unique icons so workspace separators never duplicate view icons', () => {
    // Issue #183: in the collapsed icon rail, section separators must never
    // show the same icon as one of their clickable sub-items (or any other
    // workspace/view), so operators can tell separators from links at a glance.
    const all = [...WORKSPACES, ...NAV_VIEWS].map((entry) => entry.icon);
    expect(new Set(all).size).toBe(all.length);
  });

  it('validates view ids with the isViewId guard', () => {
    expect(isViewId('users')).toBe(true);
    expect(isViewId('topology')).toBe(true);
    expect(isViewId('not-a-view')).toBe(false);
    expect(isViewId('')).toBe(false);
  });
});

describe('Command Palette search', () => {
  it('matches every view for an empty query', () => {
    expect(NAV_VIEWS.every((view) => matchesNavView(view, ''))).toBe(true);
  });

  it('matches views by label (case-insensitive)', () => {
    const matches = NAV_VIEWS.filter((view) => matchesNavView(view, 'clients'));
    expect(matches.map((view) => view.id)).toEqual(['clients']);
    expect(matchesNavView(getNavView('changes')!, 'CHANGELISTS')).toBe(true);
  });

  it('matches views by p4 command keywords like "p4 triggers", "p4 users", and "p4 monitor"', () => {
    expect(NAV_VIEWS.filter((view) => matchesNavView(view, 'p4 triggers')).map((v) => v.id)).toEqual(
      ['triggers'],
    );
    expect(NAV_VIEWS.filter((view) => matchesNavView(view, 'p4 users')).map((v) => v.id)).toEqual([
      'users',
    ]);
    expect(NAV_VIEWS.filter((view) => matchesNavView(view, 'p4 monitor')).map((v) => v.id)).toEqual(
      ['monitor'],
    );
    expect(NAV_VIEWS.filter((view) => matchesNavView(view, 'p4 protect')).map((v) => v.id)).toEqual(
      ['protect'],
    );
  });

  it('matches views by workspace label', () => {
    expect(
      NAV_VIEWS.filter((view) => matchesNavView(view, 'identity & access')).map((view) => view.id),
    ).toEqual(['users', 'groups', 'clients', 'protect']);
    expect(NAV_VIEWS.filter((view) => matchesNavView(view, 'code & storage')).map((v) => v.id)).toEqual(
      ['depots', 'changes', 'sizes'],
    );
  });

  it('returns nothing for a query that matches no view', () => {
    expect(NAV_VIEWS.filter((view) => matchesNavView(view, 'zzz-no-such-view'))).toEqual([]);
  });
});

describe('URL / commit-server scope helpers', () => {
  it('parses the view and comma-separated commit servers from a search string', () => {
    expect(parseViewState(`?${VIEW_PARAM}=users&${COMMIT_SERVER_PARAM}=p4-commit-01,p4-edge-02`)).toEqual({
      view: 'users',
      commitServers: ['p4-commit-01', 'p4-edge-02'],
    });
  });

  it('falls back to the default view for missing or unknown ?view= values', () => {
    expect(parseViewState('')).toEqual({ view: DEFAULT_VIEW, commitServers: [] });
    expect(parseViewState('?')).toEqual({ view: DEFAULT_VIEW, commitServers: [] });
    expect(parseViewState('?view=not-a-view')).toEqual({
      view: DEFAULT_VIEW,
      commitServers: [],
    });
    expect(DEFAULT_VIEW).toBe('topology');
  });

  it('trims, de-duplicates, and drops blank commit-server entries', () => {
    expect(parseViewState('?commitServer=%20p4-commit-01%20,,p4-commit-01,')).toEqual({
      view: DEFAULT_VIEW,
      commitServers: ['p4-commit-01'],
    });
    expect(parseViewState('?commitServer=')).toEqual({
      view: DEFAULT_VIEW,
      commitServers: [],
    });
  });

  it('omits the default view and an empty (All) scope from the serialized query', () => {
    expect(serializeViewState(DEFAULT_VIEW, [])).toBe('');
    expect(serializeViewState('users', [])).toBe('view=users');
    expect(serializeViewState(DEFAULT_VIEW, ['p4-commit-01'])).toBe(
      'commitServer=p4-commit-01',
    );
  });

  it('round-trips view + scope through serialize/parse', () => {
    const query = serializeViewState('protect', ['p4-commit-01', 'p4-commit-02']);
    expect(query).toBe('view=protect&commitServer=p4-commit-01%2Cp4-commit-02');
    expect(parseViewState(`?${query}`)).toEqual({
      view: 'protect',
      commitServers: ['p4-commit-01', 'p4-commit-02'],
    });
  });

  it('trims and de-duplicates commit servers when serializing', () => {
    expect(serializeViewState(DEFAULT_VIEW, [' p4-commit-01 ', 'p4-commit-01', ''])).toBe(
      'commitServer=p4-commit-01',
    );
  });
});