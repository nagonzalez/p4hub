#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# seed-studio-depot.sh — deterministic first-boot seeder for the synthetic
# studio commit server (p4-commit-02, issue #80).
#
# Populates a fresh, license-free p4d (started empty with security=0 by
# p4-sandbox/entrypoint.sh in P4_SEED_MODE=studio) with a distinct studio
# layout, well under the Helix Core free-tier budgets (<= 5 users, <= 20
# clients):
#
#   Users:     bruno (super), alex, maya, ci-bot
#   Depots:    //platform (stream), //sdk (stream),
#              //release-tools (local), //spec (spec)
#   Streams:   //platform/main (mainline)
#              //platform/dev-render (development, parent //platform/main)
#              //platform/rel-2.4 (release, parent //platform/main)
#              //sdk/main (mainline)
#              //sdk/dev-mcp (development, parent //sdk/main)
#   Changes:   6 deterministic submitted changelists across //platform/main,
#              //sdk/main, and //release-tools authored by bruno, alex, maya,
#              and ci-bot, plus 2 pending changelists.
#
# The script is idempotent: it considers the depot seeded only when the final
# seeding artifact exists (submitted changelists across //platform, //sdk, and
# //release-tools), so a retry after a partial failure re-runs the remaining
# steps instead of skipping them (every step below is individually safe to
# re-apply). Note that //platform/main alone is NOT a valid guard: it is
# created before clients, server registration, and changelists.
#
# Environment (all optional):
#   P4PORT             p4d address to seed               (default: localhost:1666)
#   P4USER             administrative user               (default: bruno)
#   P4_SERVER_ID       commit ServerID to register       (default: p4-commit-02)
#   P4_SEED_WORKDIR    client workspace root directory   (default: /tmp/p4-studio-seed)
# ---------------------------------------------------------------------------
set -euo pipefail

: "${P4PORT:=localhost:1666}"
: "${P4USER:=bruno}"
: "${P4_SERVER_ID:=p4-commit-02}"
: "${P4_SEED_WORKDIR:=/tmp/p4-studio-seed}"
export P4PORT P4USER

# Keep the p4 CLI context clean; the super user needs no client workspace and
# no password (security=0 on the sandbox p4d bypasses authentication).
unset P4CLIENT P4PASSWD P4CONFIG P4CHARSET 2>/dev/null || true

log() { echo "[seed-studio-depot] $*"; }
err() { echo "[seed-studio-depot] ERROR: $*" >&2; }

# Run p4 against the server as the given user.
p4as() { local user="$1"; shift; p4 -u "$user" "$@"; }

# --- Wait for p4d to accept connections -------------------------------------
wait_for_server() {
  local attempts=60 i
  for ((i = 1; i <= attempts; i++)); do
    if p4 -ztag info >/dev/null 2>&1; then
      log "p4d reachable at ${P4PORT}"
      return 0
    fi
    sleep 1
  done
  err "p4d at ${P4PORT} did not become reachable within ${attempts}s"
  return 1
}

# --- Users: bruno (super), alex, maya, ci-bot --------------------------------
# NOTE: `p4 user -o <user>` exits 0 and prints a template spec even when the
# user does not exist, so existence must be checked against `p4 users`.
# Each user creates their own spec via `p4 <user> user -i` (allowed with
# security=0); bruno is created first so the admin/super user exists before
# the protect table is updated.
create_users() {
  local existing u
  # `p4 users` lines look like `alex <<alex@example.com>> (Studio alex) ...`,
  # so match the username only at the start of a line followed by whitespace.
  existing="$(p4as "$P4USER" users 2>/dev/null || true)"
  for u in bruno alex maya ci-bot; do
    if printf '%s\n' "$existing" | grep -qE "^${u}[[:space:]]"; then
      log "user already exists: $u"
      continue
    fi
    printf 'User:\t%s\nEmail:\t%s@example.com\nFullName:\tStudio %s\n' \
      "$u" "$u" "$u" | p4as "$u" user -i >/dev/null
    log "created user: $u"
  done
}

# --- Protect table: bruno super + write access for the studio users ----------
# `p4 protect -o` reads the table (with the `Protections:` header and
# tab-indented rules); `p4 protect -i` writes it back. Protection entries use
# the five-column form <access>\t<type>\t<user|group>\t<host>\t<depot>: the
# type column (`user` or `group`) is mandatory, and `p4 protect -i` rejects
# entries without it. `p4 protects` (no header/indentation) is used to verify
# effective access.
# NOTE: on an empty server `p4 protect -o` synthesizes a default
# `super user bruno` line before db.protect is persisted, so the idempotency
# guard additionally requires a persisted studio write entry; returning early
# on the synthesized default alone would leave the protect table unsaved.
ensure_bruno_super() {
  local current u
  current="$(p4as "$P4USER" protect -o 2>/dev/null)" || {
    err "unable to read protect table"
    return 1
  }
  if printf '%s\n' "$current" \
      | grep -qE "^[[:space:]]+super[[:space:]]+user[[:space:]]+${P4USER}([[:space:]]|$)" \
    && printf '%s\n' "$current" \
      | grep -qE "^[[:space:]]+write[[:space:]]+user[[:space:]]+alex([[:space:]]|$)"; then
    log "protect table already persisted (super + studio write access)"
    return 0
  fi
  log "granting super access to $P4USER"
  {
    printf '%s\n' "$current"
    # Tab-indented rules: <access>\t<type>\t<user|group>\t<host>\t<depot>
    printf '\tsuper\tuser\t%s\t*\t//...\n' "$P4USER"
    for u in alex maya ci-bot; do
      printf '\twrite\tuser\t%s\t*\t//...\n' "$u"
    done
  } | p4as "$P4USER" protect -i >/dev/null
  if ! p4as "$P4USER" protects 2>/dev/null \
    | grep -qE "^[[:space:]]*super[[:space:]]+user[[:space:]]+${P4USER}([[:space:]]|$)"; then
    err "failed to update protect table (no super access for $P4USER)"
    return 1
  fi
  log "super access verified for $P4USER"
}

# --- Depots ------------------------------------------------------------------
# Every `p4 depot -i` spec requires a `Map:` field; stream depots carry
# StreamDepth and the spec depot carries Suffix (.p4s). `Map:` is a server
# filesystem path relative to $P4ROOT (never a // depot path: a leading //
# would resolve to an absolute path outside the persistent depot volume), so
# the mappings below are relative: platform/..., sdk/..., etc.
create_depots() {
  printf 'Depot:\tplatform\nType:\tstream\nMap:\tplatform/...\nStreamDepth:\t//platform/1\nDescription:\tStudio platform engine sources.\n' \
    | p4as "$P4USER" depot -i >/dev/null
  printf 'Depot:\tsdk\nType:\tstream\nMap:\tsdk/...\nStreamDepth:\t//sdk/1\nDescription:\tStudio SDK sources.\n' \
    | p4as "$P4USER" depot -i >/dev/null
  printf 'Depot:\trelease-tools\nType:\tlocal\nMap:\trelease-tools/...\nDescription:\tStudio release tooling.\n' \
    | p4as "$P4USER" depot -i >/dev/null
  printf 'Depot:\tspec\nType:\tspec\nMap:\tspec/...\nSuffix:\t.p4s\nDescription:\tStudio spec depot (depot, user, client, ...).\n' \
    | p4as "$P4USER" depot -i >/dev/null
  log "created depots: //platform //sdk //release-tools //spec"
}

# --- Streams ------------------------------------------------------------------
# Valid stream spec fields: Stream (//prefixed), Name, Type, Parent (none for
# mainlines), Owner, Description, Paths. There is no `Path:` field (`p4 stream
# -i` fails with `Unknown field name 'Path'`).
stream_spec() {
  local stream="$1" name="$2" type="$3" parent="$4" desc="$5"
  printf 'Stream:\t%s\n' "$stream"
  printf 'Name:\t%s\n' "$name"
  printf 'Type:\t%s\n' "$type"
  printf 'Parent:\t%s\n' "$parent"
  printf 'Owner:\t%s\n' "$P4USER"
  printf 'Description:\n\t%s\n' "$desc"
  printf '\nPaths:\n\tshare ...\n'
}

create_streams() {
  stream_spec //platform/main main mainline none 'Platform mainline.' \
    | p4as "$P4USER" stream -i >/dev/null
  stream_spec //platform/dev-render dev-render development //platform/main \
    'Render development stream.' \
    | p4as "$P4USER" stream -i >/dev/null
  stream_spec //platform/rel-2.4 rel-2.4 release //platform/main \
    'Platform 2.4 release stream.' \
    | p4as "$P4USER" stream -i >/dev/null
  stream_spec //sdk/main main mainline none 'SDK mainline.' \
    | p4as "$P4USER" stream -i >/dev/null
  stream_spec //sdk/dev-mcp dev-mcp development //sdk/main \
    'SDK MCP development stream.' \
    | p4as "$P4USER" stream -i >/dev/null
  log "created streams: //platform/{main,dev-render,rel-2.4} //sdk/{main,dev-mcp}"
}

# --- Client workspaces --------------------------------------------------------
# Stream depots (//platform, //sdk) reject classic clients, so each user gets
# a stream-bound client per stream depot plus one classic client for
# //release-tools. 4 users x 3 clients = 12 clients (free-tier budget: <= 20).
# NOTE: `p4 client -o <name>` exits 0 with a template even when the client
# does not exist, so existence is checked via `p4 clients -e`.
create_clients() {
  local user client root
  for user in bruno alex maya ci-bot; do
    # Stream-bound client: //platform/main
    client="studio-${user}-platform"
    root="${P4_SEED_WORKDIR}/${user}/platform"
    mkdir -p "$root"
    if ! p4as "$user" clients -e "$client" 2>/dev/null \
      | grep -qE "^Client[[:space:]]+${client}([[:space:]]|$)"; then
      printf 'Client:\t%s\nOwner:\t%s\nRoot:\t%s\nStream:\t//platform/main\nOptions:\tnoallwrite noclobber nocompress unlocked nomodtime normdir\nDescription:\n\tStudio seed workspace for %s (//platform/main).\n' \
        "$client" "$user" "$root" "$user" \
        | p4as "$user" client -i >/dev/null
      log "created client: ${client}"
    fi
    # Stream-bound client: //sdk/main
    client="studio-${user}-sdk"
    root="${P4_SEED_WORKDIR}/${user}/sdk"
    mkdir -p "$root"
    if ! p4as "$user" clients -e "$client" 2>/dev/null \
      | grep -qE "^Client[[:space:]]+${client}([[:space:]]|$)"; then
      printf 'Client:\t%s\nOwner:\t%s\nRoot:\t%s\nStream:\t//sdk/main\nOptions:\tnoallwrite noclobber nocompress unlocked nomodtime normdir\nDescription:\n\tStudio seed workspace for %s (//sdk/main).\n' \
        "$client" "$user" "$root" "$user" \
        | p4as "$user" client -i >/dev/null
      log "created client: ${client}"
    fi
    # Classic client: //release-tools (non-stream depot)
    client="studio-${user}-tools"
    root="${P4_SEED_WORKDIR}/${user}"
    mkdir -p "$root"
    if ! p4as "$user" clients -e "$client" 2>/dev/null \
      | grep -qE "^Client[[:space:]]+${client}([[:space:]]|$)"; then
      printf 'Client:\t%s\nOwner:\t%s\nRoot:\t%s\nOptions:\tnoallwrite noclobber nocompress unlocked nomodtime normdir\nDescription:\n\tStudio seed workspace for %s (//release-tools).\n\nView:\n\t//release-tools/... //%s/release-tools/...\n' \
        "$client" "$user" "$root" "$user" "$client" \
        | p4as "$user" client -i >/dev/null
      log "created client: ${client}"
    fi
  done
}

# --- Register the commit server spec so `p4 -ztag servers` is not empty -------
# NOTE: `p4 server -o <ServerID>` always exits 0, printing a fully commented
# template spec (defaulting `Services: standard`) when no spec exists, so
# existence must be probed for an uncommented `ServerID:` field instead of the
# command exit status.
register_server() {
  local spec_file
  spec_file="$(mktemp)"
  trap 'rm -f "$spec_file"' RETURN

  if p4as "$P4USER" server -o "$P4_SERVER_ID" 2>/dev/null | grep -qE '^ServerID:'; then
    log "server spec already registered: ${P4_SERVER_ID}"
  else
    # Seed a minimal commit-server spec with real spec fields (ServerID, Type,
    # Name, Address, Services). The template's `Services: standard` default
    # must not be written back, or the server registers as a standard server.
    cat >"$spec_file" <<EOF
ServerID:	${P4_SERVER_ID}
Type:	server
Name:	${P4_SERVER_ID}
Address:	${P4PORT}
Services:	commit-server
EOF
    if ! p4as "$P4USER" server -i <"$spec_file" >/dev/null 2>&1; then
      # Non-fatal: the local commit server is still discoverable via `p4 servers`.
      log "warning: p4 server spec registration failed; continuing"
    fi
  fi

  # Verify the commit server role is reported. `-ztag servers` emits lines
  # prefixed with `... ` and carries the role as `... Services commit-server`
  # (there is no `Type:` ztag field for the server role).
  local i
  for i in 1 2 3 4 5; do
    if p4as "$P4USER" -ztag servers 2>/dev/null \
      | grep -qE '^\.\.\. Services[[:space:]]+commit-server'; then
      log "commit server registered (ServerID: ${P4_SERVER_ID})"
      return 0
    fi
    sleep 1
  done
  log "warning: no commit server found in p4 -ztag servers output"
  return 0
}

# --- File helpers --------------------------------------------------------------
# Write a deterministic file into a user's seed workspace (paths are relative
# to ${P4_SEED_WORKDIR}/<user>, matching the stream/classic client roots).
# Usage: write_file <user> <workspace-relative-path> <content>
write_file() {
  local user="$1" rel_path="$2" content="$3"
  local file="${P4_SEED_WORKDIR}/${user}/${rel_path}"
  mkdir -p "$(dirname "$file")"
  printf '%s\n' "$content" >"$file"
}

# Open the given files via the client and submit them in the default
# changelist with a description. Callers must pass explicit file paths
# (no `...` wildcards: `p4 add` does not expand wildcards against local
# directories), and `p4 submit` is invoked without file arguments since it
# accepts at most one pattern. Retries are safe: when every file is already
# submitted (nothing opened), the submit step is skipped.
submit_as() {
  local user="$1" client="$2" desc="$3"; shift 3
  p4as "$user" -c "$client" add "$@" >/dev/null
  if p4as "$user" -c "$client" opened | grep -q .; then
    p4as "$user" -c "$client" submit -d "$desc" >/dev/null
    log "submitted ($user@$client): $desc"
  else
    log "nothing to submit ($user@$client): $desc (already submitted?)"
  fi
}

# Open the given files (added via the client) in a fresh pending changelist.
# Usage: open_pending <user> <client> <description> <file>...
# Any of the files left opened from a previous partial run are reverted first
# so `p4 add` does not fail on already-open files during retries.
open_pending() {
  local user="$1" client="$2" desc="$3"; shift 3
  p4as "$user" -c "$client" revert "$@" >/dev/null 2>&1 || true
  p4as "$user" -c "$client" add "$@" >/dev/null
  local num
  num="$(printf 'Change:\tnew\n\nDescription:\n\t%s\n' "$desc" \
    | p4as "$user" -c "$client" change -i | grep -oE '[0-9]+' | head -n 1)"
  [ -n "$num" ] || { err "failed to create pending changelist: $desc"; return 1; }
  p4as "$user" -c "$client" reopen -c "$num" "$@" >/dev/null
  log "pending changelist ${num} ($user@$client): $desc"
}

# --- Deterministic changelists ---------------------------------------------------
seed_changes() {
  # Submitted: //platform/main
  write_file bruno platform/core/engine.cpp \
    '// p4-commit-02 studio seed: platform core engine.'
  write_file bruno platform/core/engine.h \
    '#pragma once
// p4-commit-02 studio seed: platform core engine header.'
  submit_as bruno studio-bruno-platform 'Bruno: seed platform core engine.' \
    //platform/main/core/engine.cpp //platform/main/core/engine.h

  write_file alex platform/render/pipeline.cpp \
    '// p4-commit-02 studio seed: render pipeline module.'
  submit_as alex studio-alex-platform 'Alex: add render pipeline module.' \
    //platform/main/render/pipeline.cpp

  # Submitted: //sdk/main
  write_file bruno sdk/core/api.h \
    '#pragma once
// p4-commit-02 studio seed: SDK core API surface.'
  submit_as bruno studio-bruno-sdk 'Bruno: seed SDK core API surface.' \
    //sdk/main/core/api.h

  write_file maya sdk/mcp/bridge.cpp \
    '// p4-commit-02 studio seed: MCP integration bridge.'
  submit_as maya studio-maya-sdk 'Maya: add MCP integration bridge.' \
    //sdk/main/mcp/bridge.cpp

  # Submitted: //release-tools
  write_file ci-bot release-tools/packaging/package.sh \
    '#!/usr/bin/env bash
# p4-commit-02 studio seed: packaging script (placeholder).
echo "packaging studio build"'
  submit_as ci-bot studio-ci-bot-tools 'CI: add packaging script.' \
    //release-tools/packaging/package.sh

  write_file maya release-tools/changelog/generate.py \
    '#!/usr/bin/env python3
"""p4-commit-02 studio seed: deterministic changelog generator (placeholder)."""
print("studio changelog")'
  submit_as maya studio-maya-tools 'Maya: add changelog generator.' \
    //release-tools/changelog/generate.py

  # Pending changelists (1-2, distinct from the submitted set above).
  write_file alex platform/render/experimental-raytracer.cpp \
    '// p4-commit-02 studio seed: experimental raytracer (WIP).'
  open_pending alex studio-alex-platform 'Alex: experimental raytracer (WIP).' \
    //platform/main/render/experimental-raytracer.cpp

  write_file ci-bot release-tools/packaging/release-notes.txt \
    'Studio release notes draft (p4-commit-02 seed, WIP).'
  open_pending ci-bot studio-ci-bot-tools 'CI: draft release notes (WIP).' \
    //release-tools/packaging/release-notes.txt
}

# --- Post-seed verification -------------------------------------------------------
verify() {
  local users depots streams submitted pending
  users="$(p4as "$P4USER" users 2>/dev/null | grep -c . || true)"
  depots="$(p4as "$P4USER" depots 2>/dev/null | grep -c . || true)"
  streams="$(p4as "$P4USER" streams 2>/dev/null | grep -c . || true)"
  submitted="$(p4as "$P4USER" changes -s submitted //platform/... //sdk/... //release-tools/... 2>/dev/null \
    | grep -c '^Change ' || true)"
  pending="$(p4as "$P4USER" changes -s pending 2>/dev/null | grep -c '^Change ' || true)"
  if [ "${users:-0}" -ne 4 ]; then
    err "expected 4 studio users, found ${users:-0}"
    return 1
  fi
  if [ "${depots:-0}" -lt 4 ]; then
    err "expected 4 depots, found ${depots:-0}"
    return 1
  fi
  if [ "${streams:-0}" -ne 5 ]; then
    err "expected 5 streams, found ${streams:-0}"
    return 1
  fi
  if [ "${submitted:-0}" -lt 6 ]; then
    err "expected >= 6 submitted changelists, found ${submitted:-0}"
    return 1
  fi
  if [ "${pending:-0}" -lt 1 ] || [ "${pending:-0}" -gt 2 ]; then
    err "expected 1-2 pending changelists, found ${pending:-0}"
    return 1
  fi
  log "verified: ${users} users, ${depots} depots, ${streams} streams, ${submitted} submitted + ${pending} pending changelists"
}

main() {
  # Wait for p4d first, then apply the idempotency check. The guard must key
  # off the LAST seeding artifact (submitted changelists across //platform,
  # //sdk, and //release-tools), not //platform/main: streams are created
  # before clients, server registration, and changelists, so a retry after a
  # partial failure would otherwise exit 0 with a half-seeded depot and the
  # entrypoint would mark it initialized. `p4 changes` exits 0 with empty
  # output when nothing matches, so test for non-empty output.
  wait_for_server
  local seeded=1 d
  for d in //platform/... //sdk/... //release-tools/...; do
    if ! p4as "$P4USER" changes -s submitted "$d" 2>/dev/null | grep -q '^Change ' ; then
      seeded=0
      break
    fi
  done
  if [ "$seeded" -eq 1 ]; then
    log "studio depot already seeded (submitted changelists present); nothing to do"
    return 0
  fi

  create_users
  ensure_bruno_super
  create_depots
  create_streams
  create_clients
  register_server
  seed_changes
  verify
  log "studio depot seeded on ${P4PORT}"
}

main "$@"
