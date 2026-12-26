import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import InspectorTable, {
  downloadTextFile,
  toCsv,
  toJson,
  type InspectorColumn,
} from './InspectorTable';

interface CounterRow {
  counter: string;
  value: number;
  commitServer: string;
  note?: string | null;
}

function makeCounter(
  overrides: Partial<CounterRow> & Pick<CounterRow, 'commitServer' | 'value' | 'counter'>,
): CounterRow {
  return { ...overrides };
}

const COUNTER_COLUMNS: InspectorColumn<CounterRow>[] = [
  { key: 'counter', label: 'Counter', sortable: true },
  { key: 'value', label: 'Value', sortable: true, mono: true, align: 'right' },
  { key: 'note', label: 'Note', searchable: false },
];

const FIXTURE_ROWS: CounterRow[] = [
  makeCounter({ counter: 'handles.open', value: 3, commitServer: 'p4-commit-01', note: 'x' }),
  makeCounter({ counter: 'handles.closed', value: 1, commitServer: 'p4-commit-02', note: 'y' }),
];

/** Renders the first-column cell text of every body row, in DOM order. */
function bodyRowOrder(): string[] {
  const table = screen.getByRole('table');
  return within(table)
    .getAllByRole('row')
    .slice(1)
    .map((row) => row.querySelector('td')?.textContent ?? '');
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('InspectorTable', () => {
  it('renders typed rows with the automatic commit-server attribution column', () => {
    render(
      <InspectorTable rows={FIXTURE_ROWS} columns={COUNTER_COLUMNS} title="Server Counters" />,
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('handles.open')).toBeInTheDocument();
    expect(within(table).getByText('handles.closed')).toBeInTheDocument();
    // Multiple commit servers -> the attribution column appears automatically.
    expect(within(table).getByText('Commit Server')).toBeInTheDocument();
    expect(within(table).getAllByText('p4-commit-01').length).toBeGreaterThan(0);
    expect(within(table).getByText('p4-commit-02')).toBeInTheDocument();
    expect(screen.getByText('2 of 2')).toBeInTheDocument();
  });

  it('hides the attribution column when every row belongs to one commit server', () => {
    render(
      <InspectorTable
        rows={FIXTURE_ROWS.map((row) => ({ ...row, commitServer: 'p4-commit-01' }))}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
      />,
    );

    expect(screen.queryByText('Commit Server')).not.toBeInTheDocument();
  });

  it('sorts a column ascending, then descending, on header clicks', async () => {
    const user = userEvent.setup();
    render(
      <InspectorTable rows={FIXTURE_ROWS} columns={COUNTER_COLUMNS} title="Server Counters" />,
    );

    // Initial order is row order.
    expect(bodyRowOrder()).toEqual(['handles.open', 'handles.closed']);

    const sortButton = screen.getByRole('button', { name: /value/i });
    await user.click(sortButton);
    expect(screen.getByRole('columnheader', { name: /value/i })).toHaveAttribute(
      'aria-sort',
      'ascending',
    );
    expect(bodyRowOrder()).toEqual(['handles.closed', 'handles.open']);

    await user.click(sortButton);
    expect(screen.getByRole('columnheader', { name: /value/i })).toHaveAttribute(
      'aria-sort',
      'descending',
    );
    expect(bodyRowOrder()).toEqual(['handles.open', 'handles.closed']);
  });

  it('filters rows client-side via the built-in search box and honors searchable: false', async () => {
    const user = userEvent.setup();
    render(
      <InspectorTable
        rows={FIXTURE_ROWS}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
        searchLabel="Search counters"
        searchPlaceholder="Search counter…"
      />,
    );

    await user.type(screen.getByRole('searchbox', { name: /search counters/i }), 'closed');

    const table = screen.getByRole('table');
    expect(within(table).getByText('handles.closed')).toBeInTheDocument();
    expect(within(table).queryByText('handles.open')).not.toBeInTheDocument();
    expect(screen.getByText('1 of 2')).toBeInTheDocument();

    // `note` is searchable: false, so its content never matches.
    await user.clear(screen.getByRole('searchbox', { name: /search counters/i }));
    await user.type(screen.getByRole('searchbox', { name: /search counters/i }), 'only-note');
    expect(screen.getByText('No rows match the current search or commit server filter.'))
      .toBeInTheDocument();
  });

  it('shows the empty title/hint with zero rows and the filtered message with zero matches', async () => {
    const user = userEvent.setup();
    const { rerender } = render(
      <InspectorTable
        rows={[]}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
        emptyTitle="No counters found."
        emptyHint={<>Some servers restrict <code className="font-mono">p4 counters</code>.</>}
      />,
    );

    expect(screen.getByText('No counters found.')).toBeInTheDocument();
    expect(screen.getByText(/p4 counters/)).toBeInTheDocument();

    rerender(
      <InspectorTable
        rows={FIXTURE_ROWS}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
        emptyTitle="No counters found."
        searchLabel="Search counters"
      />,
    );
    await user.type(screen.getByRole('searchbox', { name: /search counters/i }), 'zzz');
    expect(
      screen.getByText('No rows match the current search or commit server filter.'),
    ).toBeInTheDocument();
  });

  it('shows the filtered empty state when rows are pre-filtered to zero but data exists', async () => {
    // Simulates a commit-server pill filter that excludes every loaded row:
    // `totalRows` stays non-zero, so the filtered message (not emptyTitle /
    // super-admin emptyHint) renders and the `X of N` denominator is intact.
    render(
      <InspectorTable
        rows={[]}
        totalRows={2}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
        emptyTitle="No counters found."
        emptyHint={<>Some servers restrict <code className="font-mono">p4 counters</code>.</>}
      />,
    );

    expect(
      screen.getByText('No rows match the current search or commit server filter.'),
    ).toBeInTheDocument();
    expect(screen.queryByText('No counters found.')).not.toBeInTheDocument();
    expect(screen.queryByText(/p4 counters/)).not.toBeInTheDocument();
    expect(screen.getByText('0 of 2')).toBeInTheDocument();
  });

  it('keeps null/undefined values sorted last in both directions', async () => {
    const user = userEvent.setup();
    interface SizeRow {
      name: string;
      size: number | null;
      commitServer: string;
    }
    const sizeColumn: InspectorColumn<SizeRow>[] = [
      { key: 'name', label: 'Name' },
      { key: 'size', label: 'Size', sortable: true, align: 'right' },
    ];
    const rows: SizeRow[] = [
      { name: 'small', size: 1, commitServer: 'p4-commit-01' },
      { name: 'missing', size: null, commitServer: 'p4-commit-01' },
      { name: 'large', size: 3, commitServer: 'p4-commit-01' },
    ];
    render(<InspectorTable rows={rows} columns={sizeColumn} title="Disk Space" />);

    const sortButton = screen.getByRole('button', { name: /size/i });
    await user.click(sortButton);
    expect(bodyRowOrder()).toEqual(['small', 'large', 'missing']);

    await user.click(sortButton);
    expect(bodyRowOrder()).toEqual(['large', 'small', 'missing']);
  });

  it('renders only the attribution column when columns is empty', () => {
    render(
      <InspectorTable rows={FIXTURE_ROWS} columns={[]} title="Server Counters" />, 
    );

    const table = screen.getByRole('table');
    expect(within(table).getByText('Commit Server')).toBeInTheDocument();
    expect(within(table).getAllByRole('columnheader')).toHaveLength(1);
    // Every body row renders exactly the single attribution cell.
    expect(bodyRowOrder()).toEqual(['p4-commit-01', 'p4-commit-02']);
  });

  it('surfaces the permission-error banner with endpoint and hint, hiding the table', () => {
    render(
      <InspectorTable
        rows={FIXTURE_ROWS}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
        error="Permission for this action requires 'super' user access."
        resourceLabel="server counters"
        endpoint="/api/v1/counters"
        errorHint="Servers that refuse the command never hide the results of the others."
      />,
    );

    const banner = screen.getByRole('alert');
    expect(banner).toHaveTextContent('Unable to load server counters from');
    expect(banner).toHaveTextContent("/api/v1/counters");
    expect(banner).toHaveTextContent("requires 'super' user access");
    expect(banner).toHaveTextContent('never hide the results of the others');
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('renders a clean error banner without a dangling `from` when no endpoint is given', () => {
    render(
      <InspectorTable
        rows={FIXTURE_ROWS}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
        error="HTTP 500"
        resourceLabel="server counters"
      />,
    );

    const banner = screen.getByRole('alert');
    expect(banner).toHaveTextContent('Unable to load server counters: HTTP 500');
    expect(banner.textContent).not.toMatch(/from\s*:|from\s*$/);
  });

  it('excludes the auto-generated Commit Server column from text search', async () => {
    const user = userEvent.setup();
    render(
      <InspectorTable
        rows={FIXTURE_ROWS}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
        searchLabel="Search counters"
      />,
    );

    await user.type(screen.getByRole('searchbox', { name: /search counters/i }), 'p4-commit-02');
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('exports the currently filtered rows as JSON and CSV', async () => {
    const user = userEvent.setup();
    const createObjectURL = vi.fn((_blob: Blob) => 'blob:mock-url');
    const revokeObjectURL = vi.fn();
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    vi.stubGlobal('URL', Object.assign(URL, { createObjectURL, revokeObjectURL }));

    render(
      <InspectorTable
        rows={FIXTURE_ROWS}
        columns={COUNTER_COLUMNS}
        title="Server Counters"
        exportName="counters"
        searchLabel="Search counters"
      />,
    );

    await user.type(screen.getByRole('searchbox', { name: /search counters/i }), 'open');
    await user.click(screen.getByRole('button', { name: /export json/i }));

    expect(createObjectURL).toHaveBeenCalledTimes(1);
    const jsonBlob = createObjectURL.mock.calls[0][0] as Blob;
    expect(jsonBlob.type).toBe('application/json');
    const json = JSON.parse(await jsonBlob.text()) as CounterRow[];
    expect(json).toHaveLength(1);
    expect(json[0].counter).toBe('handles.open');

    await user.clear(screen.getByRole('searchbox', { name: /search counters/i }));
    await user.click(screen.getByRole('button', { name: /export csv/i }));

    expect(createObjectURL).toHaveBeenCalledTimes(2);
    const csvBlob = createObjectURL.mock.calls[1][0] as Blob;
    expect(csvBlob.type).toBe('text/csv;charset=utf-8');
    const csv = await csvBlob.text();
    expect(csv.split('\r\n')[0]).toBe('Counter,Commit Server,Value,Note');
    expect(csv).toContain('handles.open,p4-commit-01,3,x');
    expect(click).toHaveBeenCalledTimes(2);

    vi.unstubAllGlobals();
  });
});

describe('toCsv', () => {
  it('serializes headers and rows, escaping commas, quotes, and line breaks', () => {
    const csv = toCsv(['Name', 'Value'], [
      ['plain', 1],
      ['has,comma', 2],
      ['has"quote', 3],
      ['has\nnewline', 4],
      [null, undefined],
    ]);
    expect(csv.split('\r\n')).toEqual([
      'Name,Value',
      'plain,1',
      '"has,comma",2',
      '"has""quote",3',
      '"has\nnewline",4',
      ',',
    ]);
  });

  it('neutralizes spreadsheet formula injection in string fields', () => {
    const csv = toCsv(['Field'], [
      ['=SUM(A1:A2)'],
      ['+cmd'],
      ['-text'],
      ['@danger'],
      // Numbers are exempt so legitimate negative values stay intact.
      [-5],
    ]);
    expect(csv.split('\r\n')).toEqual([
      'Field',
      "'=SUM(A1:A2)",
      "'+cmd",
      "'-text",
      "'@danger",
      '-5',
    ]);
  });
});

describe('toJson', () => {
  it('pretty-prints rows as JSON', () => {
    expect(toJson([{ a: 1 }, { b: null }])).toBe('[\n  {\n    "a": 1\n  },\n  {\n    "b": null\n  }\n]');
  });
});

describe('downloadTextFile', () => {
  it('creates and revokes an object URL around the anchor click', () => {
    const createObjectURL = vi.fn(() => 'blob:download');
    const revokeObjectURL = vi.fn();
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    vi.stubGlobal('URL', Object.assign(URL, { createObjectURL, revokeObjectURL }));

    downloadTextFile('report.json', 'application/json', '{}');

    expect(createObjectURL).toHaveBeenCalledTimes(1);
    expect(click).toHaveBeenCalledTimes(1);
    expect(revokeObjectURL).toHaveBeenCalledWith('blob:download');
    vi.unstubAllGlobals();
  });
});
