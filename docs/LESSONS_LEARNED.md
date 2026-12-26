# Lessons Learned

Recurring, generalizable p4hub pitfalls — the factory's closed-loop memory.
**Strict budget: <= 80 lines** (enforced by the hygiene test in
`scripts/test_factory.py`). `scripts/factory.py` injects this file into every
`pi` / `agy` worker prompt, and the factory Distiller folds new lessons in
after `REQUEST_CHANGES -> APPROVED` reviews (dedupe + compact, never append
unbounded prose).

## Rust / Axum

- Mirror the COMPLETE `p4 -ztag` field set — including conditionally present
  optional fields (e.g. `ReplicatingFrom`, `StreamDepth`) — in lockstep across
  all four layers: `backend/src/p4/mod.rs`, `CliP4Client`, `MockP4Client`, and
  `frontend/src/types.ts`.
- Route ALL `p4 -ztag` output through the single `parse_ztag()` parser in
  `backend/src/p4/cli.rs`; it must tolerate multiline `... desc` continuations
  (blank lines inside the field). Never hand-roll per-command line splitting.
- Preserve the `(commitGroup, serverId)` composite identity across every
  multi-commit-server endpoint, MCP tool, and UI view — never key Perforce
  entities by name/id alone.
- Every Perforce entity carries its originating `commitServer`, and list
  endpoints / MCP tools accept an optional `commitServer` filter.

## React / TypeScript

- Attach an `AbortController` to async `useEffect` fetches and abort it on
  cleanup, so stale responses never update unmounted or superseded views.
- Retain discovered filter options (e.g. the commit-server list) across empty
  filtered responses — never reset the filter control when a filtered query
  legitimately returns zero rows.

## Perforce / p4 -ztag

- Never rely on the `p4 <spec> -o` exit code for existence checks: it prints a
  template and exits `0` even for missing specs. Probe existence via
  `p4 -ztag <plural>` and inspect the returned records instead.
- Commands with indexed repeating fields (`p4 streamlog` emits `change0`,
  `change1`, ... plus comma-indexed provenance `how2,0`, `stream2,0`) need
  key-index splitting beside `parse_ztag()`; never hand-roll record assembly.
- Helix Core `2026.2` fresh servers (`configurationVersion=2`) enforce
  `security=4`, `dm.user.noautocreate=2`, and `dm.info.hide=1`, and require
  `ParentView: inherit` when running `p4 stream -i`.

## Shell / Docker

- Under `set -u`, always clear `trap - RETURN` inside function-scoped `RETURN`
  traps before returning: a lingering trap leaks into unrelated later
  function calls and breaks them.

## Factory

- `docs/LESSONS_LEARNED.md` stays strictly <= 80 lines: add, dedupe, and
  compact existing entries rather than growing the file unbounded.
- Distilled lessons land on `factory/lessons-pr-<N>` branches and go through
  normal CI + review + auto-merge like every other factory PR.
