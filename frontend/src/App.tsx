import {
  ChevronDown,
  Database,
  Monitor,
  Moon,
  PanelLeft,
  RefreshCw,
  Search,
  Sun,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState, type ComponentType } from 'react';
import ChangesView from './ChangesView';
import ClientsView from './ClientsView';
import CommandPalette from './CommandPalette';
import CommitServerFilter from './CommitServerFilter';
import {
  CommitServerScopeProvider,
  type CommitServerScope,
} from './CommitServerScope';
import DepotsStreamsView from './DepotsStreamsView';
import GroupsView from './GroupsView';
import LicenseView from './LicenseView';
import MonitorView from './MonitorView';
import ProtectView from './ProtectView';
import SizesView from './SizesView';
import TriggersView from './TriggersView';
import UpgradesView from './UpgradesView';
import UsersView from './UsersView';
import {
  DEFAULT_VIEW,
  parseViewState,
  serializeViewState,
  viewsInWorkspace,
  WORKSPACES,
  type ViewId,
} from './navigation';
import TopologyView from './TopologyView';
import { useTheme, type ThemeMode } from './theme';
import type { TopologySnapshot } from './types';
import { uniqueCommitServers } from './utils';

/** Every registered view rendered by the app shell, keyed by its registry id. */
const VIEW_COMPONENTS: Record<ViewId, ComponentType> = {
  topology: TopologyView,
  depots: DepotsStreamsView,
  changes: ChangesView,
  sizes: SizesView,
  users: UsersView,
  groups: GroupsView,
  clients: ClientsView,
  protect: ProtectView,
  triggers: TriggersView,
  monitor: MonitorView,
  license: LicenseView,
  upgrades: UpgradesView,
};

const THEME_OPTIONS: { mode: ThemeMode; label: string; Icon: typeof Monitor }[] = [
  { mode: 'system', label: 'System', Icon: Monitor },
  { mode: 'light', label: 'Light', Icon: Sun },
  { mode: 'dark', label: 'Dark', Icon: Moon },
];

function ThemeToggle({
  mode,
  onChange,
}: {
  mode: ThemeMode;
  onChange: (mode: ThemeMode) => void;
}) {
  return (
    <div
      role="group"
      aria-label="Color theme"
      className="inline-flex shrink-0 items-center gap-0.5 rounded-lg border border-slate-200 bg-slate-100 p-0.5 dark:border-slate-700/60 dark:bg-slate-800/60"
    >
      {THEME_OPTIONS.map(({ mode: option, label, Icon }) => {
        const selected = option === mode;
        return (
          <button
            key={option}
            type="button"
            onClick={() => onChange(option)}
            aria-pressed={selected}
            aria-label={`${label} theme`}
            title={`${label} theme`}
            className={`inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium transition ${
              selected
                ? 'bg-white text-slate-900 shadow-sm ring-1 ring-slate-200 dark:bg-slate-950/70 dark:text-slate-100 dark:ring-slate-700'
                : 'text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-100'
            }`}
          >
            <Icon className="h-3.5 w-3.5" />
            <span className="hidden lg:inline">{label}</span>
          </button>
        );
      })}
    </div>
  );
}

/**
 * Collapsible left sidebar: the five domain workspace sections from the
 * navigation registry with their child views. Renders as an icon rail when
 * `collapsed` and as a full labeled list otherwise; the mobile drawer and
 * desktop sidebar share this component.
 */
function SidebarNav({
  activeView,
  collapsed,
  onNavigate,
}: {
  activeView: ViewId;
  collapsed: boolean;
  onNavigate: (viewId: ViewId) => void;
}) {
  return (
    <nav aria-label="Workspaces" className="flex-1 space-y-4 overflow-y-auto px-2 py-3">
      {WORKSPACES.map((workspace) => {
        const views = viewsInWorkspace(workspace.id);
        const WorkspaceIcon = workspace.icon;
        return (
          <section key={workspace.id} aria-label={workspace.label}>
            {collapsed ? (
              // Collapsed rail: the workspace icon is a non-interactive section
              // chip (badge), never a button, so section separators are clearly
              // distinguishable from the clickable view buttons below (issue #183).
              <div
                className="mb-1.5 flex justify-center"
                title={`${workspace.label} (section separator)`}
              >
                <span
                  aria-hidden="true"
                  className="flex h-7 w-7 items-center justify-center rounded-md border border-slate-200/80 bg-slate-100 text-slate-400 dark:border-slate-700/80 dark:bg-slate-800/70 dark:text-slate-500"
                >
                  <WorkspaceIcon className="h-3.5 w-3.5" />
                </span>
              </div>
            ) : (
              <h2 className="px-2 pb-1 text-[11px] font-semibold uppercase tracking-wider text-slate-400 dark:text-slate-500">
                {workspace.label}
              </h2>
            )}
            <ul className="space-y-0.5">
              {views.map((view) => {
                const active = view.id === activeView;
                const ViewIcon = view.icon;
                return (
                  <li key={view.id}>
                    <button
                      type="button"
                      onClick={() => onNavigate(view.id)}
                      aria-current={active ? 'page' : undefined}
                      title={view.label}
                      aria-label={collapsed ? view.label : undefined}
                      className={`flex w-full items-center gap-2.5 rounded-lg px-2 py-1.5 text-sm font-medium transition ${
                        collapsed ? 'justify-center' : ''
                      } ${
                        active
                          ? 'bg-indigo-500/10 text-indigo-600 ring-1 ring-indigo-500/30 dark:text-indigo-300'
                          : 'text-slate-500 hover:bg-slate-100 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800/70 dark:hover:text-slate-100'
                      }`}
                    >
                      <ViewIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                      {!collapsed && <span className="truncate">{view.label}</span>}
                    </button>
                  </li>
                );
              })}
            </ul>
          </section>
        );
      })}
    </nav>
  );
}

/**
 * Global commit-server / group selector in the top bar. Populated from
 * `/api/v1/topology` via the shared scope, defaults to All Commit Servers,
 * and stays in sync with every view's per-page commit-server pills.
 */
function GlobalCommitServerSelect({ scope }: { scope: CommitServerScope }) {
  const [open, setOpen] = useState(false);
  const label =
    scope.selected.length === 0 ? 'All Commit Servers' : scope.selected.join(', ');

  return (
    <div
      className="relative"
      onKeyDown={(event) => {
        if (event.key === 'Escape' && open) {
          event.stopPropagation();
          setOpen(false);
        }
      }}
    >
      <button
        type="button"
        onClick={() => setOpen((current) => !current)}
        aria-haspopup="true"
        aria-expanded={open}
        aria-label={`Commit server scope: ${label}`}
        title="Global commit server scope"
        className="inline-flex max-w-56 items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:border-slate-300 hover:text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:border-slate-600 dark:hover:text-slate-100"
      >
        <Database className="h-3.5 w-3.5 shrink-0 text-violet-500 dark:text-violet-400" aria-hidden="true" />
        <span className="truncate font-mono">{label}</span>
        <ChevronDown className="h-3.5 w-3.5 shrink-0 text-slate-400" aria-hidden="true" />
      </button>
      {open && (
        <>
          <div
            className="fixed inset-0 z-30"
            onClick={() => setOpen(false)}
            aria-hidden="true"
          />
          <div className="absolute right-0 z-40 mt-2 w-96 max-w-[90vw] rounded-xl border border-slate-200 bg-white p-4 shadow-2xl dark:border-slate-700 dark:bg-slate-900">
            <div className="mb-2 flex items-center justify-between gap-2">
              <p className="text-xs font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
                Commit server scope
              </p>
              <button
                type="button"
                onClick={() => setOpen(false)}
                aria-label="Close commit server scope"
                className="rounded-md p-1 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-800 dark:hover:text-slate-200"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
            {scope.servers.length === 0 ? (
              <p className="text-xs text-slate-500 dark:text-slate-400">
                No commit servers discovered yet.
              </p>
            ) : (
              <CommitServerFilter
                servers={scope.servers}
                selected={scope.selected}
                onChange={scope.setSelected}
              />
            )}
            <p className="mt-3 text-[11px] text-slate-400 dark:text-slate-500">
              Applies to every view and syncs with the <code className="font-mono">?commitServer=</code>{' '}
              URL parameter.
            </p>
          </div>
        </>
      )}
    </div>
  );
}

export default function App() {
  const { mode, setMode } = useTheme();

  // Active view + global commit-server scope initialize from the URL so
  // refreshes preserve the current view and scope.
  const [activeView, setActiveView] = useState<ViewId>(() => parseViewState(window.location.search).view);
  const [selectedServers, setSelectedServers] = useState<string[]>(
    () => parseViewState(window.location.search).commitServers,
  );
  // Commit server options discovered from `/api/v1/topology` for the top-bar
  // selector; previously discovered options survive transient topology outages.
  const [scopeServers, setScopeServers] = useState<string[]>([]);
  const scopeControllerRef = useRef<AbortController | null>(null);
  const [topologyNonce, setTopologyNonce] = useState(0);

  // Sidebar: icon-rail collapse on desktop, slide-over drawer on mobile.
  const [collapsed, setCollapsed] = useState(false);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  // Bumped by the top-bar Refresh button to remount the active view.
  const [refreshTick, setRefreshTick] = useState(0);

  // Discover the global commit-server options from the topology.
  const loadScopeServers = useCallback(async () => {
    scopeControllerRef.current?.abort();
    const controller = new AbortController();
    scopeControllerRef.current = controller;
    try {
      const res = await fetch('/api/v1/topology', { signal: controller.signal });
      if (!res.ok) return;
      const snapshot = (await res.json()) as TopologySnapshot;
      setScopeServers(uniqueCommitServers(snapshot.servers));
    } catch {
      // Keep any previously discovered commit servers on failure.
    }
  }, []);

  useEffect(() => {
    void loadScopeServers();
    return () => scopeControllerRef.current?.abort();
  }, [loadScopeServers, topologyNonce]);

  // Prune the selection only once real topology options have loaded, so a
  // URL-provided scope survives a slow/failed first topology response and a
  // legitimately empty filtered response never resets the global control.
  useEffect(() => {
    if (scopeServers.length === 0) return;
    setSelectedServers((current) => {
      const pruned = current.filter((server) => scopeServers.includes(server));
      return pruned.length === current.length ? current : pruned;
    });
  }, [scopeServers]);

  // Keep the URL in sync so refreshes (and shared links) restore the view
  // and the global commit-server scope.
  useEffect(() => {
    const query = serializeViewState(activeView, selectedServers);
    const url = `${window.location.pathname}${query ? `?${query}` : ''}`;
    window.history.replaceState(null, '', url);
  }, [activeView, selectedServers]);

  // Global ⌘K / Ctrl+K shortcut toggles the Command Palette.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault();
        setPaletteOpen((open) => !open);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  const navigate = useCallback((viewId: ViewId) => {
    setActiveView(viewId);
    setDrawerOpen(false);
    setPaletteOpen(false);
  }, []);

  const scope = useMemo<CommitServerScope>(
    () => ({
      servers: scopeServers,
      selected: selectedServers,
      setSelected: setSelectedServers,
    }),
    [scopeServers, selectedServers],
  );

  const ActiveView = VIEW_COMPONENTS[activeView] ?? VIEW_COMPONENTS[DEFAULT_VIEW];
  const toggleSidebar = () => {
    setCollapsed((current) => !current);
    setDrawerOpen((current) => !current);
  };

  return (
    <CommitServerScopeProvider value={scope}>
      <div className="flex h-screen overflow-hidden bg-slate-50 text-slate-900 dark:bg-slate-950 dark:text-slate-100">
        {/* Desktop sidebar: full workspace list or icon rail. */}
        <aside
          className={`hidden shrink-0 flex-col border-r border-slate-200 bg-white transition-[width] dark:border-slate-800/80 dark:bg-slate-900/50 md:flex ${
            collapsed ? 'md:w-16' : 'md:w-60'
          }`}
        >
          <SidebarNav activeView={activeView} collapsed={collapsed} onNavigate={navigate} />
        </aside>

        <div className="flex min-w-0 flex-1 flex-col">
          <header className="sticky top-0 z-30 border-b border-slate-200 bg-white/80 backdrop-blur dark:border-slate-800/80 dark:bg-slate-900/50">
            <div className="flex items-center gap-3 px-4 py-3">
              <button
                type="button"
                onClick={toggleSidebar}
                aria-label="Toggle navigation"
                title="Toggle navigation sidebar"
                className="rounded-lg p-1.5 text-slate-500 transition hover:bg-slate-100 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-200"
              >
                <PanelLeft className="h-4.5 w-4.5" />
              </button>
              <div className="flex min-w-0 items-center gap-2.5">
                <img
                  src="/logo.svg"
                  alt="p4hub logo"
                  className="h-8 w-8 shrink-0 rounded-[14%] shadow-[0_0_16px_rgba(99,102,241,0.35)] ring-1 ring-indigo-500/30"
                />
                <div className="min-w-0">
                  <h1 className="text-base font-bold tracking-tight">p4hub</h1>
                  <p className="hidden truncate text-xs text-slate-500 sm:block dark:text-slate-400">
                    Perforce Topology & Health Control Plane
                  </p>
                </div>
              </div>
              <div className="ml-auto flex min-w-0 items-center gap-2">
                <GlobalCommitServerSelect scope={scope} />
                <button
                  type="button"
                  onClick={() => setPaletteOpen(true)}
                  aria-label="Open command palette"
                  title="Open command palette (⌘K)"
                  className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-500 transition hover:border-slate-300 hover:text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-400 dark:hover:border-slate-600 dark:hover:text-slate-100"
                >
                  <Search className="h-3.5 w-3.5" aria-hidden="true" />
                  <kbd className="hidden rounded border border-slate-200 bg-slate-100 px-1.5 py-0.5 font-mono text-[10px] sm:inline dark:border-slate-700 dark:bg-slate-800">
                    ⌘K
                  </kbd>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setRefreshTick((tick) => tick + 1);
                    setTopologyNonce((nonce) => nonce + 1);
                  }}
                  aria-label="Refresh"
                  title="Refresh current view"
                  className="rounded-lg border border-slate-200 bg-white p-1.5 text-slate-500 transition hover:border-slate-300 hover:text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-400 dark:hover:border-slate-600 dark:hover:text-slate-100"
                >
                  <RefreshCw className="h-4 w-4" />
                </button>
                <ThemeToggle mode={mode} onChange={setMode} />
              </div>
            </div>
          </header>

          <main className="flex-1 overflow-y-auto">
            <div className="mx-auto max-w-7xl px-6 py-8">
              <ActiveView key={`${activeView}:${refreshTick}`} />
            </div>
          </main>
        </div>
      </div>

      {/* Mobile / narrow-viewport slide-over drawer. */}
      {drawerOpen && (
        <div
          className="fixed inset-0 z-40 md:hidden"
          role="dialog"
          aria-modal="true"
          aria-label="Navigation menu"
        >
          <div
            className="absolute inset-0 bg-slate-950/60 backdrop-blur-sm"
            onClick={() => setDrawerOpen(false)}
            aria-hidden="true"
          />
          <div className="absolute inset-y-0 left-0 flex w-64 flex-col border-r border-slate-200 bg-white shadow-2xl dark:border-slate-800 dark:bg-slate-900">
            <div className="flex items-center justify-between gap-2 border-b border-slate-200 px-4 py-3 dark:border-slate-800">
              <span className="text-sm font-bold tracking-tight">p4hub</span>
              <button
                type="button"
                onClick={() => setDrawerOpen(false)}
                aria-label="Close navigation menu"
                className="rounded-lg p-1.5 text-slate-500 transition hover:bg-slate-100 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-200"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <SidebarNav activeView={activeView} collapsed={false} onNavigate={navigate} />
          </div>
        </div>
      )}

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        onNavigate={navigate}
        commitServers={scope.servers}
        selectedCommitServers={scope.selected}
        onSelectCommitServers={setSelectedServers}
      />
    </CommitServerScopeProvider>
  );
}