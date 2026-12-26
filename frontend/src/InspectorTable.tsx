import { ArrowDown, ArrowUp, ChevronsUpDown, Download, RefreshCw, Search } from 'lucide-react';
import { useMemo, useState, type ReactNode } from 'react';
import { CommitServerBadge } from './CommitServerFilter';
import { primaryCommitServerId, uniqueCommitServers, type CommitServerIdentity } from './utils';

/**
 * One declarative column of an `InspectorTable`.
 *
 * - `render` customizes the cell (badges, icons, formatted timestamps); the
 *   default cell renders the raw value with an em-dash fallback.
 * - `value` extracts the comparable/exportable value used for sorting, the
 *   CSV export, and (unless `searchable: false`) the search filter. Defaults
 *   to the raw `row[key]` field.
 */
export interface InspectorColumn<T> {
  /** Row field key (also the default sort/CSV/search value source). */
  key: string;
  /** Human-readable column header. */
  label: string;
  /** Whether clicking the header sorts this column (asc, then desc). */
  sortable?: boolean;
  /** Text alignment of the cell and header. Defaults to `left`. */
  align?: 'left' | 'right' | 'center';
  /** Render the cell in compact monospace (typical for IDs, counters, sizes). */
  mono?: boolean;
  /** Custom cell renderer; defaults to the formatted raw value. */
  render?: (row: T) => ReactNode;
  /** Value used for sorting, CSV export, and search. Defaults to `row[key]`. */
  value?: (row: T) => string | number | boolean | null | undefined;
  /** Exclude this column from the search filter. Defaults to `true`. */
  searchable?: boolean;
}

/** Sort direction of a single column (`asc` first click, then `desc`). */
export type SortDirection = 'asc' | 'desc';

interface SortState {
  key: string;
  dir: SortDirection;
}

/** A cell value in its comparable/exportable form. */
type CellValue = string | number | boolean | null | undefined;

export interface InspectorTableProps<T> {
  /** All loaded rows (before client-side search/sorting). */
  rows: readonly T[];
  /**
   * Size of the unfiltered dataset, used for the `X of N` count and to decide
   * between the true-empty state (`emptyTitle`/`emptyHint`) and the filtered
   * empty state (`filteredEmptyMessage`). Defaults to `rows.length`; views
   * that filter rows before passing them (e.g. by commit-server pill) must
   * pass the pre-filter length here.
   */
  totalRows?: number;
  /** Declarative column definitions rendered left-to-right. */
  columns: readonly InspectorColumn<T>[];
  /** Stable React row key; defaults to the row index. */
  rowKey?: (row: T, index: number) => string;
  /** Section heading above the table (e.g. `Perforce Groups`). */
  title: string;
  /** Renders the loading skeleton instead of the table. */
  loading?: boolean;
  /** Renders the permission-error banner instead of the table. */
  error?: string | null;
  /** Entity noun for the error banner, e.g. `Perforce groups`. */
  resourceLabel?: string;
  /** API endpoint shown as `<code>` in the error banner, e.g. `/api/v1/groups`. */
  endpoint?: string;
  /** Extra guidance appended to the error banner (e.g. per-server `super` notes). */
  errorHint?: ReactNode;
  /** Placeholder of the built-in search box. */
  searchPlaceholder?: string;
  /** Accessible name of the built-in search box. */
  searchLabel?: string;
  /** Message shown when zero rows were loaded at all. */
  emptyTitle?: string;
  /** Optional hint under `emptyTitle` (e.g. a super/admin permission note). */
  emptyHint?: ReactNode;
  /** Message shown when rows exist but none survive the search filter. */
  filteredEmptyMessage?: string;
  /** Commit-server pill selector rendered between the toolbar and the table. */
  serverFilter?: ReactNode;
  /**
   * Force the auto commit-server attribution column on/off. `undefined`
   * (default) shows it only when the rows span multiple commit servers.
   */
  showCommitServer?: boolean;
  /** Enables the Refresh button in the toolbar. */
  onRefresh?: () => void;
  /** Spin the refresh icon while loading. */
  refreshing?: boolean;
  /** Export file base name (`<name>.json` / `<name>.csv`). Defaults to `inspector`. */
  exportName?: string;
  /** Static Tailwind min-width class for the table (e.g. `min-w-[62rem]`). */
  minWidthClass?: string;
  /** Extra toolbar controls rendered before the export buttons. */
  actions?: ReactNode;
}

/** Extracts the sortable/exportable/searchable value of one cell. */
function cellValue<T>(column: InspectorColumn<T>, row: T): CellValue {
  if (column.value) return column.value(row);
  const raw = (row as Record<string, unknown>)[column.key];
  if (typeof raw === 'string' || typeof raw === 'number' || typeof raw === 'boolean') {
    return raw;
  }
  return raw === null || raw === undefined ? null : String(raw);
}

/** Formats a cell value for display: `null`/`undefined` becomes an em dash. */
function formatCellValue(value: CellValue): ReactNode {
  if (value === null || value === undefined) {
    return <span className="text-slate-400 dark:text-slate-500">—</span>;
  }
  if (typeof value === 'number') return value.toLocaleString();
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  return value;
}

/**
 * Compares two non-null cell values: numbers numerically, everything else by
 * locale. Null/undefined handling lives in the sort comparator so it can stay
 * direction-independent (missing values always sort last).
 */
function compareCellValues(a: CellValue, b: CellValue): number {
  if (typeof a === 'number' && typeof b === 'number') return a - b;
  return String(a).localeCompare(String(b), undefined, { numeric: true });
}

/**
 * Escapes and serializes CSV rows: quotes are doubled and any field
 * containing commas, quotes, or line breaks is wrapped in double quotes.
 * String fields starting with `=`, `+`, `-`, or `@` are prefixed with a
 * single quote to neutralize spreadsheet formula injection (numeric values
 * are exempt, so legitimate negative numbers stay intact).
 */
export function toCsv(headers: readonly string[], rows: readonly (readonly CellValue[])[]): string {
  const escape = (value: CellValue): string => {
    if (value === null || value === undefined) return '';
    const text = String(value);
    const safe =
      typeof value === 'number' || !/^[=+\-@]/.test(text) ? text : `'${text}`;
    return /[",\n\r]/.test(safe) ? `"${safe.replaceAll('"', '""')}"` : safe;
  };
  const lines = [headers.map(escape).join(',')];
  for (const row of rows) {
    lines.push(row.map(escape).join(','));
  }
  return lines.join('\r\n');
}

/** Pretty-prints rows for the JSON export. */
export function toJson(rows: readonly unknown[]): string {
  return JSON.stringify(rows, null, 2);
}

/**
 * Triggers a browser download of `text` as `filename`. Shared by the JSON and
 * CSV export actions of `InspectorTable`.
 */
export function downloadTextFile(filename: string, mime: string, text: string): void {
  const blob = new Blob([text], { type: mime });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = filename;
  anchor.click();
  URL.revokeObjectURL(url);
}

const ALIGN_CLASS: Record<'left' | 'right' | 'center', string> = {
  left: 'text-left',
  right: 'text-right',
  center: 'text-center',
};

/** Internal key of the automatic commit-server attribution column. */
const COMMIT_SERVER_KEY = '__commitServer';

/**
 * Schema-driven, read-only inspector table shared by every long-tail `p4`
 * view (`groups`, `upgrades`, and future `counters`/`keys`/`dbstat`/...).
 *
 * Bundles the boilerplate every list view used to duplicate: a client-side
 * search box, asc/desc column sorting, compact-row density matching
 * Changelists and Depots & Streams, an automatic commit-server attribution
 * pill column (shown when rows span multiple commit servers), a loading
 * skeleton, an empty state, a permission-error banner, and one-click JSON /
 * CSV exports of the currently filtered rows.
 */
export default function InspectorTable<T>({
  rows,
  totalRows: totalRowsProp,
  columns,
  rowKey,
  title,
  loading = false,
  error = null,
  resourceLabel = 'data',
  endpoint,
  errorHint,
  searchPlaceholder = 'Search…',
  searchLabel = 'Search rows',
  emptyTitle = 'No rows found.',
  emptyHint,
  filteredEmptyMessage = 'No rows match the current search or commit server filter.',
  serverFilter,
  showCommitServer,
  onRefresh,
  refreshing,
  exportName = 'inspector',
  minWidthClass,
  actions,
}: InspectorTableProps<T>) {
  const [search, setSearch] = useState('');
  const [sort, setSort] = useState<SortState | null>(null);

  // The commit-server attribution column is automatic: shown whenever the
  // loaded rows span more than one commit server (unless overridden).
  const multiServer = uniqueCommitServers(
    rows as readonly CommitServerIdentity[],
  ).length > 1;
  const withCommitServer = showCommitServer ?? multiServer;
  // The unfiltered dataset size drives the `X of N` count and the empty-state
  // decision, so views pre-filtering rows (e.g. by commit server) stay correct.
  const totalRows = totalRowsProp ?? rows.length;

  const allColumns: readonly InspectorColumn<T>[] = useMemo(() => {
    if (!withCommitServer) return columns;
    const commitServerColumn: InspectorColumn<T> = {
      key: COMMIT_SERVER_KEY,
      label: 'Commit Server',
      sortable: true,
      searchable: false,
      value: (row) => primaryCommitServerId(row as CommitServerIdentity),
      render: (row) => (
        <CommitServerBadge commitServer={primaryCommitServerId(row as CommitServerIdentity)} />
      ),
    };
    // Attribution sits right after the primary column, matching every view.
    // Guard against an empty column list so no `undefined` cell is inserted.
    return columns.length === 0
      ? [commitServerColumn]
      : [columns[0], commitServerColumn, ...columns.slice(1)];
  }, [columns, withCommitServer]);

  const query = search.trim().toLowerCase();
  const searchableColumns = useMemo(
    () => allColumns.filter((column) => column.searchable !== false),
    [allColumns],
  );

  const filtered = useMemo(() => {
    if (!query) return [...rows];
    return rows.filter((row) =>
      searchableColumns.some((column) => {
        const value = cellValue(column, row);
        return value !== null && value !== undefined && String(value).toLowerCase().includes(query);
      }),
    );
  }, [rows, query, searchableColumns]);

  const sorted = useMemo(() => {
    if (!sort) return filtered;
    const column = allColumns.find((candidate) => candidate.key === sort.key);
    if (!column || column.sortable !== true) return filtered;
    const direction = sort.dir === 'asc' ? 1 : -1;
    // Array.prototype.sort is stable, so ties keep their original order.
    // Missing values are placed last in *either* direction, so null/undefined
    // is resolved before the sort direction is applied to real values.
    return [...filtered].sort((a, b) => {
      const aValue = cellValue(column, a);
      const bValue = cellValue(column, b);
      if (aValue === null || aValue === undefined) {
        return bValue === null || bValue === undefined ? 0 : 1;
      }
      if (bValue === null || bValue === undefined) return -1;
      return direction * compareCellValues(aValue, bValue);
    });
  }, [filtered, sort, allColumns]);

  const toggleSort = (key: string) => {
    setSort((current) =>
      current?.key === key
        ? current.dir === 'asc'
          ? { key, dir: 'desc' }
          : null
        : { key, dir: 'asc' },
    );
  };

  const exportRows = (format: 'json' | 'csv') => {
    if (format === 'json') {
      downloadTextFile(`${exportName}.json`, 'application/json', toJson(sorted));
      return;
    }
    const csv = toCsv(
      allColumns.map((column) => column.label),
      sorted.map((row) => allColumns.map((column) => cellValue(column, row))),
    );
    downloadTextFile(`${exportName}.csv`, 'text/csv;charset=utf-8', csv);
  };

  const headerCell = (column: InspectorColumn<T>) => {
    const align = ALIGN_CLASS[column.align ?? 'left'];
    if (column.sortable !== true) {
      return (
        <th key={column.key} scope="col" className={`px-4 py-3 font-medium ${align}`}>
          {column.label}
        </th>
      );
    }
    const isSorted = sort?.key === column.key;
    const ariaSort = isSorted ? (sort?.dir === 'asc' ? 'ascending' : 'descending') : undefined;
    return (
      <th
        key={column.key}
        scope="col"
        aria-sort={ariaSort}
        className={`px-4 py-3 font-medium ${align}`}
      >
        <button
          type="button"
          onClick={() => toggleSort(column.key)}
          title={`Sort by ${column.label}`}
          className={`inline-flex items-center gap-1 uppercase tracking-wider transition hover:text-slate-900 dark:hover:text-slate-200 ${
            isSorted ? 'text-slate-900 dark:text-slate-100' : ''
          }`}
        >
          {column.label}
          {isSorted ? (
            sort?.dir === 'asc' ? (
              <ArrowUp className="h-3 w-3" aria-hidden="true" />
            ) : (
              <ArrowDown className="h-3 w-3" aria-hidden="true" />
            )
          ) : (
            <ChevronsUpDown className="h-3 w-3 opacity-40" aria-hidden="true" />
          )}
        </button>
      </th>
    );
  };

  return (
    <div className="space-y-4">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="relative w-full sm:max-w-xs">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-slate-500" />
          <input
            type="search"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            placeholder={searchPlaceholder}
            aria-label={searchLabel}
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {actions}
          {onRefresh && (
            <button
              type="button"
              onClick={onRefresh}
              className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white transition hover:bg-indigo-500"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${loading || refreshing ? 'animate-spin' : ''}`} />
              Refresh
            </button>
          )}
          <button
            type="button"
            onClick={() => exportRows('json')}
            title="Export the currently filtered rows as JSON"
            className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-200 dark:hover:bg-slate-800"
          >
            <Download className="h-3.5 w-3.5" aria-hidden="true" />
            Export JSON
          </button>
          <button
            type="button"
            onClick={() => exportRows('csv')}
            title="Export the currently filtered rows as CSV"
            className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-200 dark:hover:bg-slate-800"
          >
            <Download className="h-3.5 w-3.5" aria-hidden="true" />
            Export CSV
          </button>
        </div>
      </div>

      {serverFilter}

      {error && (
        <div
          role="alert"
          className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-700 dark:text-rose-200"
        >
          Unable to load {resourceLabel}
          {endpoint ? (
            <> from <code className="font-mono">{endpoint}</code>: </>
          ) : (
            ': '
          )}
          {error}
          {errorHint ? <span> {errorHint}</span> : null}
        </div>
      )}

      {loading && !error && (
        <div
          aria-busy="true"
          aria-label={`Loading ${title.toLowerCase()}`}
          className="overflow-hidden rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none"
        >
          <div className="space-y-2 p-4">
            {Array.from({ length: 5 }, (_, index) => (
              <div
                key={index}
                className="h-8 animate-pulse rounded-md bg-slate-100 dark:bg-slate-800/80"
              />
            ))}
          </div>
        </div>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              {title}
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {sorted.length} of {totalRows}
            </span>
          </div>

          {sorted.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table
                className={`w-full border-collapse text-left ${minWidthClass ?? 'min-w-full'}`}
              >
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    {allColumns.map((column) => headerCell(column))}
                  </tr>
                </thead>
                <tbody>
                  {sorted.map((row, index) => (
                    <tr
                      key={rowKey ? rowKey(row, index) : index}
                      className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80"
                    >
                      {allColumns.map((column) => {
                        const align = ALIGN_CLASS[column.align ?? 'left'];
                        return (
                          <td
                            key={column.key}
                            className={`whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300 ${align} ${
                              column.mono
                                ? 'font-mono text-xs text-slate-700 dark:text-slate-300'
                                : ''
                            }`}
                          >
                            {column.render
                              ? column.render(row)
                              : formatCellValue(cellValue(column, row))}
                          </td>
                        );
                      })}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="space-y-1">
              <p className="text-sm text-slate-500 dark:text-slate-400">
                {totalRows === 0 ? emptyTitle : filteredEmptyMessage}
              </p>
              {totalRows === 0 && emptyHint && (
                <p className="text-xs text-slate-400 dark:text-slate-500">{emptyHint}</p>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}