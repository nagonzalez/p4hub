import { KeyRound, RefreshCw, Search } from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import CommitServerFilter, { CommitServerBadge } from './CommitServerFilter';
import type { License } from './types';
import { commitServerMatches, licenseMatchesQuery, uniqueCommitServers } from './utils';

const FEATURE_BADGE =
  'bg-indigo-500/10 text-indigo-700 ring-1 ring-indigo-500/30 dark:bg-indigo-500/15 dark:text-indigo-300';

const FEATURE_TYPE_BADGE =
  'bg-emerald-500/10 text-emerald-700 ring-1 ring-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300';

function EmptyCell() {
  return <span className="text-slate-400 dark:text-slate-500">—</span>;
}

function LicenseRow({ license }: { license: License }) {
  // Usage rows (`p4 -ztag license -u`) carry the consuming user/client;
  // feature-detail rows (`p4 -ztag license -o`) do not.
  const isUsage = license.user !== null || license.client !== null;
  return (
    <tr className="border-b border-slate-200 last:border-b-0 dark:border-slate-800/80">
      <td className="whitespace-nowrap px-4 py-3">
        <span
          className="inline-flex items-center gap-1.5 font-mono text-sm font-semibold text-slate-900 dark:text-slate-100"
          title={isUsage ? `License seat consumed by ${license.user ?? 'unknown'}` : license.feature}
        >
          <KeyRound className="h-3.5 w-3.5 shrink-0 text-indigo-600 dark:text-indigo-400" />
          <span className="max-w-48 truncate">{license.feature}</span>
        </span>
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {license.featureType ? (
          <span
            className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${FEATURE_TYPE_BADGE}`}
          >
            {license.featureType}
          </span>
        ) : (
          <EmptyCell />
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        <CommitServerBadge commitServer={license.commitServer} />
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {license.seats !== null ? (
          <span
            className="font-mono text-sm font-semibold text-slate-900 dark:text-slate-100"
            title="Licensed seat count"
          >
            {license.seats}
          </span>
        ) : (
          <EmptyCell />
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {license.expiration !== null ? (
          <span className="font-mono text-xs text-slate-700 dark:text-slate-300">
            {license.expiration}
          </span>
        ) : (
          <span
            className={`inline-flex rounded-full px-2.5 py-0.5 text-xs font-medium ${FEATURE_BADGE}`}
            title="Permanent license (no expiration reported)"
          >
            permanent
          </span>
        )}
      </td>
      <td className="whitespace-nowrap px-4 py-3 text-sm text-slate-700 dark:text-slate-300">
        {license.user || <EmptyCell />}
      </td>
      <td className="whitespace-nowrap px-4 py-3">
        {license.client ? (
          <span
            className="inline-block max-w-40 truncate rounded-md bg-slate-100 px-2 py-0.5 font-mono text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-300"
            title={license.client}
          >
            {license.client}
          </span>
        ) : (
          <EmptyCell />
        )}
      </td>
    </tr>
  );
}

export default function LicenseView() {
  const [licenses, setLicenses] = useState<License[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  // Selected commit server IDs (empty = All); options are discovered from data.
  const [selectedServers, setSelectedServers] = useState<string[]>([]);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      // License data is tiny (a handful of features per server), so one
      // unfiltered fetch keeps filtering entirely client-side and never
      // collapses the commit server pills when a single server is selected.
      const res = await fetch('/api/v1/license');
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      setLicenses((await res.json()) as License[]);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load license');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // Commit server pills discovered across the loaded license entries. Pills
  // use the unified primary identifier (commit group = commit root `ServerID`),
  // falling back to the server ID / commit server when no group is reported.
  const commitServerOptions = useMemo(() => uniqueCommitServers(licenses), [licenses]);
  // Prune stale selections (a server that dropped out after a refresh) from
  // state so a stale choice cannot silently reactivate when it reappears.
  useEffect(() => {
    setSelectedServers((current) => {
      const pruned = current.filter((server) => commitServerOptions.includes(server));
      return pruned.length === current.length ? current : pruned;
    });
  }, [commitServerOptions]);

  const query = search.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      licenses.filter(
        (license) =>
          commitServerMatches(license, selectedServers) && licenseMatchesQuery(license, query),
      ),
    [licenses, selectedServers, query],
  );

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="relative w-full sm:max-w-xs">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-slate-500" />
          <input
            type="search"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            placeholder="Search feature, user, client…"
            aria-label="Search licenses"
            className="w-full rounded-lg border border-slate-200 bg-white py-2 pl-9 pr-3 text-sm text-slate-900 placeholder:text-slate-400 focus:border-indigo-500/50 focus:outline-none focus:ring-1 focus:ring-indigo-500/30 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
        <button
          type="button"
          onClick={() => void load()}
          className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white transition hover:bg-indigo-500"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} />
          Refresh
        </button>
      </div>

      <CommitServerFilter
        servers={commitServerOptions}
        selected={selectedServers}
        onChange={setSelectedServers}
      />

      {error && (
        <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-700 dark:text-rose-200">
          Unable to load Perforce licenses from <code className="font-mono">/api/v1/license</code>:{' '}
          {error}
        </div>
      )}

      {loading && !error && (
        <p className="text-sm text-slate-500 dark:text-slate-400">Loading licenses…</p>
      )}

      {!loading && !error && (
        <section className="space-y-3">
          <div className="flex items-center gap-3">
            <h2 className="text-sm font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Licenses
            </h2>
            <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {filtered.length} of {licenses.length}
            </span>
          </div>

          {filtered.length > 0 ? (
            <div className="overflow-x-auto rounded-xl border border-slate-200 bg-white shadow-sm dark:border-slate-800 dark:bg-slate-900/70 dark:shadow-none">
              <table className="w-full min-w-[56rem] border-collapse text-left">
                <thead>
                  <tr className="border-b border-slate-200 text-xs uppercase tracking-wider text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    <th scope="col" className="px-4 py-3 font-medium">Feature</th>
                    <th scope="col" className="px-4 py-3 font-medium">Type</th>
                    <th scope="col" className="px-4 py-3 font-medium">Commit Server</th>
                    <th scope="col" className="px-4 py-3 font-medium">Seats</th>
                    <th scope="col" className="px-4 py-3 font-medium">Expiration</th>
                    <th scope="col" className="px-4 py-3 font-medium">User</th>
                    <th scope="col" className="px-4 py-3 font-medium">Client</th>
                  </tr>
                </thead>
                <tbody>
                  {filtered.map((license) => (
                    <LicenseRow
                      key={`${license.commitServer}:${license.feature}:${license.user ?? ''}`}
                      license={license}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-slate-500 dark:text-slate-400">
              {licenses.length === 0
                ? 'No license entries reported by the configured commit servers.'
                : 'No licenses match the current search or commit server filter.'}
            </p>
          )}
        </section>
      )}
    </div>
  );
}