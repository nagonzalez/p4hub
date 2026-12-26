import { Database, Search } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { matchesNavView, NAV_VIEWS, workspaceOf, type ViewId } from './navigation';

interface PaletteItem {
  id: string;
  label: string;
  hint: string;
  icon: typeof Database;
  onActivate: () => void;
}

/**
 * Lightweight ⌘K / Ctrl+K command palette: fuzzy-jump to any registered
 * view (matching label, workspace, or `p4` command keywords) or switch the
 * active global commit-server scope. Fully keyboard accessible:
 * ArrowUp/ArrowDown move the active option, Enter activates it, and Esc
 * closes the palette.
 */
export default function CommandPalette({
  open,
  onClose,
  onNavigate,
  commitServers,
  selectedCommitServers,
  onSelectCommitServers,
}: {
  open: boolean;
  onClose: () => void;
  onNavigate: (viewId: ViewId) => void;
  /** Commit server IDs discovered from the topology (scope options). */
  commitServers: string[];
  /** Currently selected scope IDs (empty = All); marks the active option. */
  selectedCommitServers: string[];
  onSelectCommitServers: (servers: string[]) => void;
}) {
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);

  // Reset the query and highlight whenever the palette is (re)opened.
  useEffect(() => {
    if (open) {
      setQuery('');
      setActiveIndex(0);
    }
  }, [open]);

  const items = useMemo<PaletteItem[]>(() => {
    const needle = query.trim().toLowerCase();
    const scopeMatches = (label: string) => !needle || label.toLowerCase().includes(needle);

    const viewItems: PaletteItem[] = NAV_VIEWS.filter((view) =>
      matchesNavView(view, query),
    ).map((view) => ({
      id: `view:${view.id}`,
      label: view.label,
      hint: workspaceOf(view.id)?.label ?? view.workspace,
      icon: view.icon,
      onActivate: () => onNavigate(view.id),
    }));

    const scopeItems: PaletteItem[] = [];
    const isActiveScope = (servers: string[]) =>
      servers.length === selectedCommitServers.length &&
      servers.every((server) => selectedCommitServers.includes(server));
    if (scopeMatches('All Commit Servers')) {
      scopeItems.push({
        id: 'scope:all',
        label: 'All Commit Servers',
        hint: isActiveScope([]) ? 'Commit server scope · active' : 'Commit server scope',
        icon: Database,
        onActivate: () => onSelectCommitServers([]),
      });
    }
    for (const server of commitServers) {
      if (scopeMatches(server)) {
        scopeItems.push({
          id: `scope:${server}`,
          label: server,
          hint: isActiveScope([server])
            ? 'Commit server scope · active'
            : 'Commit server scope',
          icon: Database,
          onActivate: () => onSelectCommitServers([server]),
        });
      }
    }
    return [...viewItems, ...scopeItems];
  }, [query, commitServers, selectedCommitServers, onNavigate, onSelectCommitServers]);

  if (!open) return null;

  const lastIndex = items.length - 1;
  const safeIndex = Math.min(Math.max(activeIndex, 0), Math.max(lastIndex, 0));

  const activate = (item: PaletteItem) => {
    item.onActivate();
    onClose();
  };

  const onKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      setActiveIndex(lastIndex < 0 ? 0 : (safeIndex + 1) % items.length);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      setActiveIndex(lastIndex < 0 ? 0 : (safeIndex - 1 + items.length) % items.length);
    } else if (event.key === 'Enter') {
      event.preventDefault();
      const item = items[safeIndex];
      if (item) activate(item);
    } else if (event.key === 'Escape') {
      event.preventDefault();
      onClose();
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center px-4 pt-[12vh]"
      role="dialog"
      aria-modal="true"
      aria-label="Command palette"
    >
      <div
        className="absolute inset-0 bg-slate-950/60 backdrop-blur-sm"
        onClick={onClose}
        aria-hidden="true"
      />
      <div className="relative w-full max-w-lg overflow-hidden rounded-xl border border-slate-200 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900">
        <div className="flex items-center gap-2.5 border-b border-slate-200 px-4 py-3 dark:border-slate-700/60">
          <Search className="h-4 w-4 shrink-0 text-slate-400" aria-hidden="true" />
          <input
            type="text"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setActiveIndex(0);
            }}
            onKeyDown={onKeyDown}
            placeholder="Search views, p4 commands, commit servers…"
            aria-label="Command palette search"
            role="combobox"
            aria-expanded="true"
            aria-controls="command-palette-list"
            aria-activedescendant={items.length > 0 ? `command-palette-item-${safeIndex}` : undefined}
            autoComplete="off"
            autoFocus
            className="w-full bg-transparent text-sm text-slate-900 placeholder:text-slate-400 focus:outline-none dark:text-slate-100 dark:placeholder:text-slate-500"
          />
          <kbd className="shrink-0 rounded border border-slate-200 bg-slate-100 px-1.5 py-0.5 text-[10px] font-medium text-slate-500 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-400">
            Esc
          </kbd>
        </div>
        <ul
          id="command-palette-list"
          role="listbox"
          aria-label="Command palette results"
          className="max-h-80 overflow-y-auto p-2"
        >
          {items.length === 0 && (
            <li className="px-3 py-6 text-center text-sm text-slate-500 dark:text-slate-400">
              No matching views or commit servers.
            </li>
          )}
          {items.map((item, index) => {
            const selected = index === safeIndex;
            const Icon = item.icon;
            return (
              <li key={item.id}>
                <button
                  type="button"
                  id={`command-palette-item-${index}`}
                  role="option"
                  aria-selected={selected}
                  onClick={() => activate(item)}
                  onMouseEnter={() => setActiveIndex(index)}
                  className={`flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-left text-sm transition ${
                    selected
                      ? 'bg-indigo-500/10 text-indigo-700 ring-1 ring-indigo-500/30 dark:text-indigo-300'
                      : 'text-slate-700 dark:text-slate-300'
                  }`}
                >
                  <Icon className="h-4 w-4 shrink-0 text-slate-400 dark:text-slate-500" aria-hidden="true" />
                  <span className="truncate font-medium">{item.label}</span>
                  <span className="ml-auto shrink-0 truncate text-xs text-slate-400 dark:text-slate-500">
                    {item.hint}
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      </div>
    </div>
  );
}