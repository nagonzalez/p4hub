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
# The script is idempotent: when //platform/main already exists the depot is
# considered seeded and the script exits 0 without touching anything.
#
# Environment (all optional):
#   P4PORT             p4d address to seed               (default: localhost:1666)
#   P4USER             administrative user               (default: bruno)
#   P4_SEED_WORKDIR    client workspace root directory   (default: /tmp/p4-studio-seed)
# ---------------------------------------------------------------------------
set -euo pipefail

: "${P4PORT:=localhost:1666}"
: "${P4USER:=bruno}"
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
create_users() {
  local u
  for u in bruno alex maya ci-bot; do
    if p4 user -o "$u" >/dev/null 2>&1; then
      continue
    fi
    printf 'User:\t%s\nEmail:\t%s@example.com\nFullName:\tStudio %s\n' \
      "$u" "$u" "$u" | p4as "$P4USER" user -i >/dev/null
    log "created user: $u"
  done
}

# --- Depots ------------------------------------------------------------------
create_depots() {
  printf 'Depot:\tplatform\nType:\tstream\nDescription:\tStudio platform engine sources.\n' \
    | p4as "$P4USER" depot -i >/dev/null
  printf 'Depot:\tsdk\nType:\tstream\nDescription:\tStudio SDK sources.\n' \
    | p4as "$P4USER" depot -i >/dev/null
  printf 'Depot:\trelease-tools\nType:\tlocal\nDescription:\tStudio release tooling.\n' \
    | p4as "$P4USER" depot -i >/dev/null
  printf 'Depot:\tspec\nType:\tspec\nDescription:\tStudio spec depot (depot, user, client, ...).\n' \
    | p4as "$P4USER" depot -i >/dev/null
  log "created depots: //platform //sdk //release-tools //spec"
}

# --- Streams ------------------------------------------------------------------
create_streams() {
  printf 'Stream:\tplatform/main\nStreamType:\tmainline\nDescription:\tPlatform mainline.\n' \
    | p4as "$P4USER" stream -i >/dev/null
  printf 'Stream:\tplatform/dev-render\nStreamType:\tdevelopment\nDescription:\tRender development stream (parent //platform/main).\n' \
    | p4as "$P4USER" stream -i >/dev/null
  printf 'Stream:\tplatform/rel-2.4\nStreamType:\trelease\nDescription:\tPlatform 2.4 release stream (parent //platform/main).\n' \
    | p4as "$P4USER" stream -i >/dev/null
  printf 'Stream:\tsdk/main\nStreamType:\tmainline\nDescription:\tSDK mainline.\n' \
    | p4as "$P4USER" stream -i >/dev/null
  printf 'Stream:\tsdk/dev-mcp\nStreamType:\tdevelopment\nDescription:\tSDK MCP development stream (parent //sdk/main).\n' \
    | p4as "$P4USER" stream -i >/dev/null
  log "created streams: //platform/{main,dev-render,rel-2.4} //sdk/{main,dev-mcp}"
}

# --- Protect table: bruno super ----------------------------------------------
ensure_bruno_super() {
  local current
  current="$(p4as "$P4USER" protects 2>/dev/null)" || {
    err "unable to read protect table"
    return 1
  }
  if printf '%s\n' "$current" | grep -iE '^[[:space:]]*super' | grep -qw "$P4USER"; then
    log "$P4USER already has super access"
    return 0
  fi
  log "granting super access to $P4USER"
  {
    printf '%s\n' "$current"
    printf 'Super user %s * ... user=%s\n' "$P4USER" "$P4USER"
  } | p4as "$P4USER" protect -o >/dev/null 2>&1 || {
    err "failed to update protect table"
    return 1
  }
}

# --- Client workspaces (one per studio user) ---------------------------------
# Every studio user gets a client rooted in $P4_SEED_WORKDIR whose view spans
# the stream/local depots they seed, e.g. //platform/... maps to
# //studio-alex/platform/... inside the workspace.
create_clients() {
  local user
  for user in bruno alex maya ci-bot; do
    local client="studio-${user}"
    local root="${P4_SEED_WORKDIR}/${user}"
    mkdir -p "$root"
    if p4as "$user" client -o "$client" >/dev/null 2>&1; then
      continue
    fi
    cat <<EOF | p4as "$user" client -i >/dev/null
Client:\t${client}
Owner:\t${user}
Root:\t${root}
Options:\tnoallwrite noclobber nocompress unlocked nomodtime normdir
Description:\tStudio seed workspace for ${user}.

View:
\t//platform/... //${client}/platform/...
\t//sdk/... //${client}/sdk/...
\t//release-tools/... //${client}/release-tools/...
EOF
    log "created client: ${client}"
  done
}

# --- File helpers --------------------------------------------------------------
# Write a deterministic file into a client's workspace.
# Usage: write_file <user> <client-relative-path> <content>
write_file() {
  local user="$1" rel_path="$2" content="$3"
  local file="${P4_SEED_WORKDIR}/${user}/${rel_path}"
  mkdir -p "$(dirname "$file")"
  printf '%s\n' "$content" >"$file"
}

# Submit exactly the opened files under the given pathspec as the given user.
submit_as() {
  local user="$1" client="$2" desc="$3"; shift 3
  p4as "$user" -c "$client" submit -d "$desc" "$@" >/dev/null
  log "submitted ($user@$client): $desc"
}

# Open the given files (added via the client) in a fresh pending changelist.
# Usage: open_pending <user> <client> <description> <pathspec>...
open_pending() {
  local user="$1" client="$2" desc="$3"; shift 3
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
  submit_as bruno studio-bruno 'Bruno: seed platform core engine.' \
    //platform/core/...

  write_file alex platform/render/pipeline.cpp \
    '// p4-commit-02 studio seed: render pipeline module.'
  submit_as alex studio-alex 'Alex: add render pipeline module.' \
    //platform/render/pipeline.cpp

  # Submitted: //sdk/main
  write_file bruno sdk/core/api.h \
    '#pragma once
// p4-commit-02 studio seed: SDK core API surface.'
  submit_as bruno studio-bruno 'Bruno: seed SDK core API surface.' \
    //sdk/core/api.h

  write_file maya sdk/mcp/bridge.cpp \
    '// p4-commit-02 studio seed: MCP integration bridge.'
  submit_as maya studio-maya 'Maya: add MCP integration bridge.' \
    //sdk/mcp/bridge.cpp

  # Submitted: //release-tools
  write_file ci-bot release-tools/packaging/package.sh \
    '#!/usr/bin/env bash
# p4-commit-02 studio seed: packaging script (placeholder).
echo "packaging studio build"'
  submit_as ci-bot studio-ci-bot 'CI: add packaging script.' \
    //release-tools/packaging/package.sh

  write_file maya release-tools/changelog/generate.py \
    '#!/usr/bin/env python3
"""p4-commit-02 studio seed: deterministic changelog generator (placeholder)."""
print("studio changelog")'
  submit_as maya studio-maya 'Maya: add changelog generator.' \
    //release-tools/changelog/generate.py

  # Pending changelists (1-2, distinct from the submitted set above).
  write_file alex platform/render/experimental-raytracer.cpp \
    '// p4-commit-02 studio seed: experimental raytracer (WIP).'
  open_pending alex studio-alex 'Alex: experimental raytracer (WIP).' \
    //platform/render/experimental-raytracer.cpp

  write_file ci-bot release-tools/packaging/release-notes.txt \
    'Studio release notes draft (p4-commit-02 seed, WIP).'
  open_pending ci-bot studio-ci-bot 'CI: draft release notes (WIP).' \
    //release-tools/packaging/release-notes.txt
}

# --- Post-seed verification -------------------------------------------------------
verify() {
  local users submitted
  users="$(p4as "$P4USER" users 2>/dev/null | wc -l | tr -d ' ')"
  submitted="$(p4as "$P4USER" changes //platform/... //sdk/... //release-tools/... 2>/dev/null \
    | { grep -c '^Change [0-9]' || true; })"
  submitted="${submitted:-0}"
  if [ "$users" -ne 4 ]; then
    err "expected 4 studio users, found ${users}"
    return 1
  fi
  if [ "$submitted" -lt 6 ]; then
    err "expected >= 6 submitted changelists, found ${submitted}"
    return 1
  fi
  log "verified: ${users} users, ${submitted} submitted changelists"
}

main() {
  # Idempotency: the presence of //platform/main means the studio depot was
  # already seeded on a previous boot; leave everything untouched.
  if p4as "$P4USER" streams -e //platform/main >/dev/null 2>&1; then
    log "studio depot already seeded (//platform/main exists); nothing to do"
    return 0
  fi

  wait_for_server
  create_users
  create_depots
  create_streams
  ensure_bruno_super
  create_clients
  seed_changes
  verify
  log "studio depot seeded on ${P4PORT}"
}

main "$@"