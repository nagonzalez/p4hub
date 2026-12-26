import {
  Activity,
  BellRing,
  Boxes,
  Fingerprint,
  FolderGit2,
  GitPullRequestArrow,
  HardDrive,
  Laptop,
  Monitor,
  Network,
  Rocket,
  ScrollText,
  Shield,
  UserCog,
  Users,
  Waypoints,
  Workflow,
  type LucideIcon,
} from 'lucide-react';

/**
 * Single source of truth for p4hub UI navigation.
 *
 * API & MCP target 100% `p4` CLI coverage; the UI intentionally surfaces only
 * curated operator workflows. Every UI view MUST register here into one of
 * the five domain workspaces — never as a new flat top-level tab (see the
 * UI Information Architecture rules in AGENTS.md).
 */

/** The five collapsible domain workspaces shown in the left sidebar. */
export type WorkspaceId =
  | 'topology'
  | 'code-storage'
  | 'identity-access'
  | 'config-automation'
  | 'operations';

/** Stable identifier of a registered view; also the `?view=` URL value. */
export type ViewId =
  | 'topology'
  | 'depots'
  | 'changes'
  | 'sizes'
  | 'users'
  | 'groups'
  | 'clients'
  | 'protect'
  | 'triggers'
  | 'monitor'
  | 'license'
  | 'upgrades';

export interface Workspace {
  id: WorkspaceId;
  label: string;
  description: string;
  icon: LucideIcon;
}

export interface NavView {
  id: ViewId;
  label: string;
  workspace: WorkspaceId;
  description: string;
  /** Search terms for the Command Palette (labels, `p4` CLI commands, aliases). */
  keywords: string[];
  icon: LucideIcon;
}

export const WORKSPACES: readonly Workspace[] = [
  {
    id: 'topology',
    label: 'Topology',
    description: 'Commit & edge server topology and health',
    // Deliberately distinct from the `topology` view icon (`Network`) so the
    // collapsed sidebar icon rail never shows the same icon twice (issue #183).
    icon: Waypoints,
  },
  {
    id: 'code-storage',
    label: 'Code & Storage',
    description: 'Depots, streams, changelists, and sizes',
    icon: Boxes,
  },
  {
    id: 'identity-access',
    label: 'Identity & Access',
    description: 'Users, groups, clients, and protections',
    // Distinct from every child view icon (incl. `Shield` on Protections) so
    // the collapsed sidebar icon rail never confuses sections with items.
    icon: Fingerprint,
  },
  {
    id: 'config-automation',
    label: 'Config & Automation',
    description: 'Triggers and automation',
    icon: Workflow,
  },
  {
    id: 'operations',
    label: 'Operations',
    description: 'Monitor, license, and upgrades',
    icon: Activity,
  },
];

export const NAV_VIEWS: readonly NavView[] = [
  {
    id: 'topology',
    label: 'Topology',
    workspace: 'topology',
    description: 'Commit & edge topology, health, and replication',
    keywords: ['topology', 'servers', 'p4 info', 'p4 servers', 'health', 'replication', 'dashboard'],
    icon: Network,
  },
  {
    id: 'depots',
    label: 'Depots & Streams',
    workspace: 'code-storage',
    description: 'Depots, streams, and storage maps',
    keywords: ['depots', 'depot', 'streams', 'stream', 'p4 depots', 'p4 streams', 'storage'],
    icon: FolderGit2,
  },
  {
    id: 'changes',
    label: 'Changelists',
    workspace: 'code-storage',
    description: 'Recent submitted and pending changelists',
    keywords: ['changelists', 'changelist', 'cl', 'submitted', 'p4 changes', 'p4 change'],
    icon: GitPullRequestArrow,
  },
  {
    id: 'sizes',
    label: 'Sizes',
    workspace: 'code-storage',
    description: 'Depot and path disk usage',
    keywords: ['sizes', 'disk', 'usage', 'p4 sizes', 'storage'],
    icon: HardDrive,
  },
  {
    id: 'users',
    label: 'Users',
    workspace: 'identity-access',
    description: 'User accounts and authentication',
    keywords: ['users', 'user', 'accounts', 'p4 users', 'p4 user'],
    icon: Users,
  },
  {
    id: 'groups',
    label: 'Groups',
    workspace: 'identity-access',
    description: 'Group membership and listings',
    keywords: ['groups', 'group', 'membership', 'p4 groups', 'p4 group'],
    icon: UserCog,
  },
  {
    id: 'clients',
    label: 'Clients',
    workspace: 'identity-access',
    description: 'Client workspaces and hosts',
    keywords: ['clients', 'client', 'workspaces', 'workspace', 'p4 clients', 'p4 client'],
    icon: Laptop,
  },
  {
    id: 'protect',
    label: 'Protections',
    workspace: 'identity-access',
    description: 'Protection tables and permissions',
    keywords: ['protections', 'protect', 'permissions', 'auth', 'p4 protect', 'p4 protect -o'],
    icon: Shield,
  },
  {
    id: 'triggers',
    label: 'Triggers',
    workspace: 'config-automation',
    description: 'Form triggers and automation',
    keywords: ['triggers', 'trigger', 'automation', 'p4 triggers', 'p4 trigger'],
    icon: BellRing,
  },
  {
    id: 'monitor',
    label: 'Monitor',
    workspace: 'operations',
    description: 'Running and queued p4 monitor processes',
    keywords: ['monitor', 'processes', 'running', 'p4 monitor', 'p4 monitors'],
    icon: Monitor,
  },
  {
    id: 'license',
    label: 'License',
    workspace: 'operations',
    description: 'Helix Core license and usage counts',
    keywords: ['license', 'licensing', 'usage', 'p4 license'],
    icon: ScrollText,
  },
  {
    id: 'upgrades',
    label: 'Upgrades',
    workspace: 'operations',
    description: 'Upgrade steps and migration state',
    keywords: ['upgrades', 'upgrade', 'migration', 'p4 upgrades', 'p4 upgrade'],
    icon: Rocket,
  },
];

/** View shown when the URL carries no `?view=` parameter. */
export const DEFAULT_VIEW: ViewId = 'topology';

/** Query-string parameter carrying the active view. */
export const VIEW_PARAM = 'view';
/** Query-string parameter carrying the global commit-server scope (comma-separated). */
export const COMMIT_SERVER_PARAM = 'commitServer';

const VIEW_IDS: readonly string[] = NAV_VIEWS.map((view) => view.id);

/** Type guard for `?view=` values sourced from the URL. */
export function isViewId(value: string): value is ViewId {
  return VIEW_IDS.includes(value);
}

/** Registry entry for a view id, if registered. */
export function getNavView(id: ViewId): NavView | undefined {
  return NAV_VIEWS.find((view) => view.id === id);
}

/** Workspace definition for a workspace id, if registered. */
export function getWorkspace(id: WorkspaceId): Workspace | undefined {
  return WORKSPACES.find((workspace) => workspace.id === id);
}

/** Workspace a view belongs to. */
export function workspaceOf(viewId: ViewId): Workspace | undefined {
  const view = getNavView(viewId);
  return view ? getWorkspace(view.workspace) : undefined;
}

/** Registered views inside one workspace, in registry order. */
export function viewsInWorkspace(workspaceId: WorkspaceId): NavView[] {
  return NAV_VIEWS.filter((view) => view.workspace === workspaceId);
}

/**
 * Case-insensitive Command Palette match for a view against its label, id,
 * workspace label, description, and `p4` command keywords (e.g. `p4 users`).
 * An empty query matches every view.
 */
export function matchesNavView(view: NavView, query: string): boolean {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  const workspace = getWorkspace(view.workspace);
  const haystack = [
    view.id,
    view.label,
    view.description,
    workspace?.label ?? '',
    ...view.keywords,
  ];
  return haystack.some((entry) => entry.toLowerCase().includes(needle));
}

/** Registered views matching a Command Palette query, in registry order. */
export function searchNavViews(query: string): NavView[] {
  return NAV_VIEWS.filter((view) => matchesNavView(view, query));
}

/**
 * Parses the active view and global commit-server scope from a location
 * search string (`?view=users&commitServer=a,b`). Invalid or unknown view
 * ids fall back to {@link DEFAULT_VIEW}; blank commit-server entries and
 * duplicates are dropped.
 */
export function parseViewState(search: string): { view: ViewId; commitServers: string[] } {
  const params = new URLSearchParams(search);
  const rawView = params.get(VIEW_PARAM);
  const view = rawView !== null && isViewId(rawView) ? rawView : DEFAULT_VIEW;
  const commitServers = [
    ...new Set(
      (params.get(COMMIT_SERVER_PARAM) ?? '')
        .split(',')
        .map((entry) => entry.trim())
        .filter((entry) => entry !== ''),
    ),
  ];
  return { view, commitServers };
}

/**
 * Serializes the active view and commit-server scope into a query string
 * (without the leading `?`). The default view and an empty (All) scope are
 * omitted so clean URLs stay clean.
 */
export function serializeViewState(view: ViewId, commitServers: readonly string[]): string {
  const params = new URLSearchParams();
  if (view !== DEFAULT_VIEW) {
    params.set(VIEW_PARAM, view);
  }
  const servers = [
    ...new Set(commitServers.map((entry) => entry.trim()).filter((entry) => entry !== '')),
  ];
  if (servers.length > 0) {
    params.set(COMMIT_SERVER_PARAM, servers.join(','));
  }
  return params.toString();
}