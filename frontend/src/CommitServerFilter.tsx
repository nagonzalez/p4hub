import { Database } from 'lucide-react';

/**
 * Compact monospace badge showing which commit server an entity
 * (depot, stream, changelist, ...) belongs to.
 */
export function CommitServerBadge({ commitServer }: { commitServer: string }) {
  // Trim so a whitespace-only ID renders 'unknown', consistent with
  // `uniqueCommitServers` ignoring blank pills.
  const label = commitServer.trim() || 'unknown';
  return (
    <span
      className="inline-flex max-w-44 items-center gap-1.5 rounded-full bg-violet-500/10 px-2.5 py-0.5 text-xs font-medium text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/15 dark:text-violet-300 dark:ring-violet-500/40"
      title={`Commit server: ${label}`}
    >
      <Database className="h-3 w-3 shrink-0" aria-hidden="true" />
      <span className="truncate font-mono">{label}</span>
    </span>
  );
}

/**
 * Dynamic multi-commit-server selector rendered as toggleable pills
 * (`All` + every commit server discovered from the loaded data/topology).
 *
 * An empty `selected` list means `All`; toggling pills lets users show one,
 * several, or all commit servers at once, in sync with any search filter.
 */
export default function CommitServerFilter({
  servers,
  selected,
  onChange,
}: {
  /** Commit server IDs discovered from the data (e.g. via `uniqueCommitServers`). */
  servers: string[];
  /** Currently selected commit server IDs (empty = `All`). */
  selected: readonly string[];
  onChange: (selected: string[]) => void;
}) {
  if (servers.length === 0) return null;

  const isAll = selected.length === 0;
  const pillClass = (isActive: boolean) =>
    `rounded-full px-3 py-1 text-xs font-medium transition ${
      isActive
        ? 'bg-violet-500/15 text-violet-700 ring-1 ring-violet-500/30 dark:bg-violet-500/20 dark:text-violet-300 dark:ring-violet-500/40'
        : 'bg-slate-100 text-slate-500 hover:text-slate-900 dark:bg-slate-800/80 dark:text-slate-400 dark:hover:text-slate-200'
    }`;

  const toggle = (server: string) => {
    onChange(
      selected.includes(server)
        ? selected.filter((value) => value !== server)
        : [...selected, server],
    );
  };

  return (
    <div
      role="group"
      aria-label="Commit server filter"
      className="flex flex-wrap items-center gap-1.5"
    >
      <span className="mr-1 inline-flex items-center gap-1 text-xs font-medium uppercase tracking-wider text-slate-500 dark:text-slate-400">
        <Database className="h-3.5 w-3.5" aria-hidden="true" />
        commit server
      </span>
      <button
        type="button"
        onClick={() => onChange([])}
        aria-pressed={isAll}
        className={pillClass(isAll)}
      >
        All
      </button>
      {servers.map((server) => (
        <button
          key={server}
          type="button"
          onClick={() => toggle(server)}
          aria-pressed={selected.includes(server)}
          title={server}
          className={`${pillClass(selected.includes(server))} max-w-56 truncate font-mono`}
        >
          {server}
        </button>
      ))}
    </div>
  );
}