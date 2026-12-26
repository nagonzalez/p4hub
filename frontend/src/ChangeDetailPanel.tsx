import { FileDiff, GitPullRequestArrow, RefreshCw, Search, X } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CommitServerBadge } from './CommitServerFilter';
import type { ChangeDetail } from './types';
import {
  affectedFileMatchesQuery,
  commitServerMatches,
  formatTimestamp,
  statusBadge,
} from './utils';

/** Composite identity of the changelist row selected in the parent view. */
export interface ChangeDetailSelection {
  change: number;
  commitServer: string;
}

interface StatusError extends Error {
  status?: number;
}

/** Tailwind tone for an affected-file action (`add`, `delete`, `integrate`, ...). */
const ACTION_TONE: Record<string, string> = {
  add: 'text-emerald-700 dark:text-emerald-300',
  edit: 'text-amber-700 dark:text-amber-300',
  delete: 'text-rose-700 dark:text-rose-300',
  integrate: 'text-sky-700 dark:text-sky-300',
  branch: 'text-sky-700 dark:text-sky-300',
  move: 'text-fuchsia-700 dark:text-fuchsia-300',
  purge: 'text-fuchsia-700 dark:text-fuchsia-300',
};

function actionTone(action: string): string {
  return ACTION_TONE[action.trim().toLowerCase()] ?? 'text-slate-600 dark:text-slate-300';
}

function DetailMeta({ detail }: { detail: ChangeDetail }) {
  return (
    <div className="flex flex-wrap items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
      <CommitServerBadge commitServer={detail.commitServer} />
      {detail.status !== null && detail.status !== '' && (
        <span
          className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${statusBadge(detail.status)}`}
        >
          {detail.status}
        </span>
      )}
      <span>
        by <span className="font-medium text-slate-700 dark:text-slate-300">{detail.user}</span>
      </span>
      {detail.client !== '' && (
        <span
          className="inline-block max-w-40 truncate rounded-md bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-300"
          title={detail.client}
        >
          {detail.client}
        </span>
      )}
      {detail.time !== null && (
        <span className="font-mono">{formatTimestamp(detail.time)}</span>
      )}
      {detail.changeType !== null && detail.changeType !== '' && (
        <span className="rounded-full bg-slate-100 px-2.5 py-0.5 font-mono text-[11px] text-slate-600 ring-1 ring-slate-200 dark:bg-slate-800 dark:text-slate-400 dark:ring-slate-700/60">
          {detail.changeType}
        </span>
      )}
      <span>
        {detail.affectedFileCount ?? detail.affectedFiles.length} affected file
        {(detail.affectedFileCount ?? detail.affectedFiles.length) === 1 ? '' : 's'}
      </span>
    </div>
  );
}

/**
 * Read-only `p4 describe -s` panel for one selected changelist row.
 *
 * Fetches `GET /api/v1/changes/:id` (which fans out `p4 -ztag describe -s`
 * across every configured commit server) and renders one compact card per
 * reporting server: changelist metadata, the multiline description, and the
 * affected-file table. Commit-server filtering mirrors the parent list, and a
 * compact search box filters the affected-file rows. Empty results and
 * permission-denied responses (e.g. restricted `p4 describe` access) render
 * inline notices instead of breaking the surrounding view.
 */
export default function ChangeDetailPanel({
  selection,
  selectedServers,
  onClose,
}: {
  selection: ChangeDetailSelection;
  /** Selected commit-server pills of the parent view (empty = All). */
  selectedServers: readonly string[];
  onClose: () => void;
}) {
  const [details, setDetails] = useState<ChangeDetail[]>([]);
  const [error, setError] = useState<{ status?: number; message: string } | null>(null);
  const [loading, setLoading] = useState(true);
  const [fileSearch, setFileSearch] = useState('');
  // Guards against out-of-order responses when the selection changes or
  // Refresh is clicked while a slower request is still in flight.
  const requestIdRef = useRef(0);
  const controllerRef = useRef<AbortController | null>(null);

  const load = useCallback(
    async (refresh = false) => {
      controllerRef.current?.abort();
      const controller = new AbortController();
      controllerRef.current = controller;
      const requestId = ++requestIdRef.current;
      setLoading(true);
      setError(null);
      try {
        const res = await fetch(
          `/api/v1/changes/${selection.change}${refresh ? '?refresh=true' : ''}`,
          { signal: controller.signal },
        );
        if (!res.ok) {
          // Prefer the backend's human-readable message over the bare status.
          let message = `HTTP ${res.status}`;
          try {
            const text = (await res.text()).trim();
            if (text !== '') message = text;
          } catch {
            // Keep the status fallback when the body is unreadable.
          }
          throw Object.assign(new Error(message), { status: res.status });
        }
        const data = (await res.json()) as ChangeDetail[];
        if (requestId !== requestIdRef.current) return;
        setDetails(data);
      } catch (err) {
        if (requestId !== requestIdRef.current) return;
        const typed = err instanceof Error ? (err as StatusError) : null;
        setError({
          status: typed?.status,
          message: typed?.message ?? 'Failed to load changelist detail',
        });
      } finally {
        if (requestId === requestIdRef.current) setLoading(false);
      }
    },
    [selection.change],
  );

  useEffect(() => {
    // A new selection always starts from a clean slate: stale details from the
    // previous changelist must never flash while the new request is in flight.
    setDetails([]);
    setFileSearch('');
    void load();
    return () => {
      // Abort in-flight requests and invalidate their results on selection
      // change or unmount, so a stale response can never overwrite state.
      controllerRef.current?.abort();
      requestIdRef.current += 1;
    };
  }, [load]);

  // Mirror the parent view's commit-server selection: details reported by
  // servers outside the selection are hidden without re-fetching.
  const visibleDetails = useMemo(
    () => details.filter((detail) => commitServerMatches(detail, selectedServers)),
    [details, selectedServers],
  );

  const query = fileSearch.trim().toLowerCase();

  return (
    <section
      aria-label={`Describe changelist ${selection.change}`}
      className="space-y-3 rounded-xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900/40 dark:shadow-none"
    >
      <div className="flex items-center justify-between gap-3">
        <h2 className="flex items-center gap-2 text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
          <FileDiff className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
          Describe · CL {selection.change}
        </h2>
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => void load(true)}
            aria-label={`Refresh describe output for changelist ${selection.change}`}
            title="Re-run p4 describe -s (bypasses the backend cache)"
            className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-2.5 py-1 text-xs font-medium text-slate-600 transition hover:text-slate-900 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300 dark:hover:text-slate-100"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
            Refresh
          </button>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close describe panel"
            title="Close"
            className="rounded-lg p-1.5 text-slate-500 transition hover:bg-slate-100 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </div>

      {error && (
        <div
          role={error.status === 403 ? 'status' : 'alert'}
          className={`rounded-xl border p-4 text-sm ${
            error.status === 403
              ? 'border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-200'
              : 'border-rose-500/40 bg-rose-500/10 text-rose-700 dark:text-rose-200'
          }`}
        >
          {error.status === 403
            ? 'Permission required: '
            : `Unable to load describe output for changelist ${selection.change}: `}
          {error.message}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading describe output…</p>
      )}

      {!loading && !error && visibleDetails.length === 0 && (
        <p className="text-sm text-slate-500 dark:text-slate-400">
          {details.length === 0
            ? `Changelist ${selection.change} was not reported by any commit server. It may not exist there, or p4 describe access may be restricted for the configured user.`
            : 'No describe output from the selected commit servers.'}
        </p>
      )}

      {!loading &&
        !error &&
        visibleDetails.map((detail) => {
          const files = detail.affectedFiles.filter((file) =>
            affectedFileMatchesQuery(file, query),
          );
          return (
            <article
              key={`${detail.commitServer}:${detail.change}`}
              className="space-y-3 rounded-lg border border-slate-200 p-4 dark:border-slate-800"
            >
              <div className="flex flex-wrap items-center gap-2">
                <span className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
                  <GitPullRequestArrow className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
                  {detail.change}
                </span>
                <DetailMeta detail={detail} />
              </div>

              <p className="whitespace-pre-wrap break-words text-sm text-slate-700 dark:text-slate-300">
                {detail.description || (
                  <span className="text-slate-400 dark:text-slate-500">No description</span>
                )}
              </p>

              {detail.affectedFiles.length > 0 && (
                <>
                  <div className="relative max-w-xs">
                    <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-slate-500" />
                    <input
                      type="search"
                      value={fileSearch}
                      onChange={(event) => setFileSearch(event.target.value)}
                      placeholder="Search affected files…"
                      aria-label={`Search affected files of changelist ${detail.change}`}
                      className="w-full rounded-lg border border-slate-200 bg-white py-1.5 pl-9 pr-3 text-xs text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
                    />
                  </div>

                  {files.length > 0 ? (
                    <div className="overflow-x-auto rounded-lg border border-slate-200 dark:border-slate-800">
                      <table className="w-full min-w-[32rem] border-collapse text-left">
                        <thead>
                          <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                            <th scope="col" className="px-3 py-2 font-medium">Action</th>
                            <th scope="col" className="px-3 py-2 font-medium">Depot File</th>
                            <th scope="col" className="px-3 py-2 font-medium">Rev</th>
                          </tr>
                        </thead>
                        <tbody>
                          {files.map((file, index) => (
                            <tr
                              key={`${file.depotFile ?? 'unknown'}:${file.rev ?? 'none'}:${index}`}
                              className="border-b border-slate-100 last:border-b-0 dark:border-slate-800/60"
                            >
                              <td className="whitespace-nowrap px-3 py-1.5">
                                <span
                                  className={`font-mono text-xs font-semibold uppercase ${actionTone(file.action)}`}
                                >
                                  {file.action || '—'}
                                </span>
                              </td>
                              <td className="px-3 py-1.5">
                                <span
                                  className="block max-w-0 truncate font-mono text-xs text-slate-700 dark:text-slate-300"
                                  title={file.depotFile ?? undefined}
                                >
                                  {file.depotFile ?? '—'}
                                </span>
                              </td>
                              <td className="whitespace-nowrap px-3 py-1.5 font-mono text-xs text-slate-500 dark:text-slate-400">
                                {file.rev ?? '—'}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  ) : (
                    <p className="text-xs text-slate-500 dark:text-slate-400">
                      No affected files match the current search.
                    </p>
                  )}
                </>
              )}
            </article>
          );
        })}
    </section>
  );
}