#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# smoke-test.sh — verification harness for the live p4d sandbox PoC stack
# (docker-compose.sandbox.yml, issue #48).
#
# Default mode — run after:
#   docker compose -f docker-compose.yml -f docker-compose.sandbox.yml up -d --build
#
# verifies:
#   * p4 user count    <= P4_MAX_USERS   (default 5)
#   * p4 client count  <= P4_MAX_CLIENTS (default 20)
#   * bruno has `super` access in the protect table
#   * /api/v1/health reports provider "cli"
#   * /api/v1/topology, /api/v1/depots and /api/v1/streams return HTTP 200
#     with live Sample Depot data
#   * /api/v1/counters returns HTTP 200 with live server counters
#
# --trim mode — used by the p4-sandbox-trim one-shot service in
# docker-compose.sandbox.yml. Trims the seeded Sample Depot down to the Helix
# Core free-tier budgets (<= 5 users, <= 20 clients) while keeping `bruno`
# super. This works around parsing bugs in p4-sandbox/trim-sample-depot.sh
# against p4d 2025.2 `-ztag` output (its list_all_clients awk expects
# `Client:`/`Owner:` spec-form lines while `p4 -ztag clients -a` emits
# `... client`/`... Owner` records, and its trim_users reads full `p4 users`
# report lines instead of user names, so every user deletion fails). Remove
# this mode once that script is fixed.
#
# Environment (all optional):
#   P4_BIN           p4 CLI binary               (default: p4)
#   P4PORT           p4d address                 (default: localhost:1666)
#   P4USER           administrative user         (default: bruno)
#   P4_MAX_USERS     user budget                 (default: 5)
#   P4_MAX_CLIENTS   client budget               (default: 20)
#   P4HUB_URL        p4hub base URL              (default: http://localhost:3001)
#   P4_INIT_MARKER   depot-initialized marker    (default: ${P4ROOT:-/p4root}/.p4hub-initialized)
#
# Requires: bash; plus the p4 CLI and curl for the default smoke mode.
# ---------------------------------------------------------------------------
set -euo pipefail

P4_BIN="${P4_BIN:-p4}"
P4PORT="${P4PORT:-localhost:1666}"
P4USER="${P4USER:-bruno}"
P4_MAX_USERS="${P4_MAX_USERS:-5}"
P4_MAX_CLIENTS="${P4_MAX_CLIENTS:-20}"
P4HUB_URL="${P4HUB_URL:-http://localhost:3001}"
P4_INIT_MARKER="${P4_INIT_MARKER:-${P4ROOT:-/p4root}/.p4hub-initialized}"

PASS=0
FAIL=0
TMPBODY=""

cleanup() {
  if [ -n "${TMPBODY:-}" ]; then rm -f "$TMPBODY"; fi
}
trap cleanup EXIT

log() { echo "[smoke-test] $*"; }
ok() { echo "ok   - $*"; PASS=$((PASS + 1)); }
bad() { echo "FAIL - $*"; FAIL=$((FAIL + 1)); }

# Keep the p4 CLI context clean; the super user needs no client workspace and
# no password (super access on the sandbox p4d bypasses authentication).
unset P4CLIENT P4PASSWD P4CONFIG P4CHARSET 2>/dev/null || true

# Run p4 against the sandbox server as the admin user.
p4super() { "$P4_BIN" -p "$P4PORT" -u "$P4USER" "$@"; }

# --- ztag listing helpers (p4d 2025.2 `-ztag` field formats) ------------------

# Users: one blank-line-separated record per user, starting with
# "... User <name>". Prints one username per line.
list_users() {
  p4super -ztag users 2>/dev/null | awk '/^\.\.\. User / { print $3 }'
}

# Clients: "... client <name>" and "... Owner <owner>" appear within the same
# blank-line-separated record. Prints "owner<TAB>name" per line.
list_clients() {
  p4super -ztag clients -a 2>/dev/null | awk '
    /^\.\.\. client / { c = $3; next }
    /^\.\.\. Owner /  { if (c != "") { print $3 "\t" c; c = "" } }
    /^$/              { c = "" }
  '
}

# Best-effort revert of opened files in a client (runs as super; never fatal).
revert_opens() {
  p4super -c "$1" revert -a //... >/dev/null 2>&1 || true
  p4super -c "$1" resolve -a //... >/dev/null 2>&1 || true
}

wait_for_p4d() { # $1: attempts (seconds)
  local attempts="${1:-120}" i
  for ((i = 1; i <= attempts; i++)); do
    if p4super -ztag info >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  return 1
}

# --- --trim mode ---------------------------------------------------------------
# Trims the Sample Depot to the free-tier budgets. Invoked by the
# p4-sandbox-trim one-shot service in docker-compose.sandbox.yml.
run_trim() {
  # 1. Wait for the p4d entrypoint to finish first-boot initialization. The
  #    marker is touched only after the temporary trimming p4d has been
  #    stopped and just before the foreground p4d starts, so waiting for it
  #    avoids racing the temporary server (which listens on the same port).
  #    Skipped when the marker directory is absent (e.g. running --trim
  #    manually).
  if [ -d "$(dirname "$P4_INIT_MARKER")" ]; then
    log "waiting for ${P4_INIT_MARKER} ..."
    local i
    for ((i = 1; i <= 300; i++)); do
      [ -f "$P4_INIT_MARKER" ] && break
      sleep 1
    done
    if [ ! -f "$P4_INIT_MARKER" ]; then
      log "WARN: ${P4_INIT_MARKER} did not appear within 300s; proceeding anyway"
    fi
  fi

  # 2. Wait for the foreground p4d (it comes up seconds after the marker).
  if ! wait_for_p4d 120; then
    log "ERROR: p4d at ${P4PORT} did not become reachable"
    return 1
  fi
  log "p4d reachable at ${P4PORT}"

  # 3. Trim users: keep bruno + the first (P4_MAX_USERS - 1) others
  #    alphabetically; delete the rest (reverting opened files first).
  local users u k owner c keep deleted total_users
  mapfile -t users < <(list_users | sort)
  total_users=${#users[@]}
  if ((total_users > P4_MAX_USERS)); then
    local kept=("$P4USER")
    for u in "${users[@]}"; do
      [[ "$u" == "$P4USER" ]] && continue
      kept+=("$u")
    done
    if ((${#kept[@]} > P4_MAX_USERS)); then kept=("${kept[@]:0:P4_MAX_USERS}"); fi
    deleted=0
    for u in "${users[@]}"; do
      keep=false
      for k in "${kept[@]}"; do
        if [[ "$u" == "$k" ]]; then keep=true; break; fi
      done
      if $keep; then continue; fi
      while IFS=$'\t' read -r owner c; do
        if [[ "$owner" == "$u" ]]; then revert_opens "$c"; fi
      done < <(list_clients)
      if p4super user -df "$u" >/dev/null 2>&1 || p4super -f user -d "$u" >/dev/null 2>&1; then
        deleted=$((deleted + 1))
      else
        log "WARN: failed to delete user $u"
      fi
    done
    log "users: deleted $deleted of $total_users; keeping: ${kept[*]}"
  else
    log "users: $total_users <= $P4_MAX_USERS; nothing to trim"
  fi

  # 4. Trim clients: bruno-owned clients first, then all remaining clients
  #    alphabetically by owner/name; delete everything past the budget.
  local ordered entry idx total_clients
  mapfile -t ordered < <(
    { list_clients | awk -F'\t' -v u="$P4USER" '$1 == u' | sort -t$'\t' -k2,2
      list_clients | awk -F'\t' -v u="$P4USER" '$1 != u' | sort -t$'\t' -k1,1 -k2,2
    }
  )
  total_clients=${#ordered[@]}
  if ((total_clients > P4_MAX_CLIENTS)); then
    deleted=0
    idx=0
    for entry in "${ordered[@]}"; do
      idx=$((idx + 1))
      if ((idx <= P4_MAX_CLIENTS)); then continue; fi
      IFS=$'\t' read -r owner c <<< "$entry"
      revert_opens "$c"
      if p4super client -df "$c" >/dev/null 2>&1 || p4super -f client -d "$c" >/dev/null 2>&1; then
        deleted=$((deleted + 1))
      else
        log "WARN: failed to delete client $c"
      fi
    done
    log "clients: deleted $deleted of $total_clients"
  else
    log "clients: $total_clients <= $P4_MAX_CLIENTS; nothing to trim"
  fi

  # 5. Verify super access survived the trim.
  if p4super protects 2>/dev/null | grep -iE '^[[:space:]]*super' | grep -qw "$P4USER"; then
    log "$P4USER has super access"
  else
    log "WARN: $P4USER lacks super access in p4 protects"
  fi

  log "trim complete: users=$(list_users | wc -l | tr -d ' ') clients=$(list_clients | wc -l | tr -d ' ')"
}

# --- default mode: end-to-end smoke checks -------------------------------------
run_smoke() {
  command -v "$P4_BIN" >/dev/null 2>&1 || {
    echo "error: p4 CLI '$P4_BIN' not found (install it or set P4_BIN)" >&2
    exit 2
  }
  command -v curl >/dev/null 2>&1 || {
    echo "error: curl not found" >&2
    exit 2
  }

  local hub_up i code health users clients api_depots p4_depots
  TMPBODY="$(mktemp)"

  log "waiting for p4d at ${P4PORT} (first boot can take a minute) ..."
  if ! wait_for_p4d 180; then
    bad "p4d at ${P4PORT} is not reachable"
    log "${PASS} passed, ${FAIL} failed"
    exit 1
  fi
  ok "p4d reachable at ${P4PORT}"

  log "waiting for p4hub at ${P4HUB_URL} ..."
  hub_up=false
  for ((i = 1; i <= 180; i++)); do
    if curl -fsS "${P4HUB_URL}/api/v1/health" >/dev/null 2>&1; then hub_up=true; break; fi
    sleep 1
  done
  if [ "$hub_up" != true ]; then
    bad "p4hub at ${P4HUB_URL} did not become healthy"
    log "${PASS} passed, ${FAIL} failed"
    exit 1
  fi
  ok "p4hub API reachable at ${P4HUB_URL}"

  # 1. User count within the free-tier budget.
  users="$(list_users | wc -l | tr -d ' ')"
  if ((users <= P4_MAX_USERS)); then
    ok "p4 user count ${users} <= ${P4_MAX_USERS}"
  else
    bad "p4 user count ${users} > ${P4_MAX_USERS}"
  fi

  # 2. Client count within the free-tier budget.
  clients="$(list_clients | wc -l | tr -d ' ')"
  if ((clients <= P4_MAX_CLIENTS)); then
    ok "p4 client count ${clients} <= ${P4_MAX_CLIENTS}"
  else
    bad "p4 client count ${clients} > ${P4_MAX_CLIENTS}"
  fi

  # 3. bruno is super.
  if p4super protects 2>/dev/null | grep -iE '^[[:space:]]*super' | grep -qw "$P4USER"; then
    ok "${P4USER} is super"
  else
    bad "${P4USER} is not super"
  fi

  # 4. Health endpoint reports the cli provider.
  health="$(curl -fsS "${P4HUB_URL}/api/v1/health")"
  if printf '%s' "$health" | grep -Eq '"provider"[[:space:]]*:[[:space:]]*"cli"'; then
    ok '/api/v1/health reports provider "cli"'
  else
    bad "/api/v1/health does not report provider \"cli\": ${health}"
  fi

  # 5. Topology endpoint: HTTP 200 with at least one live server.
  code="$(curl -s -o "$TMPBODY" -w '%{http_code}' "${P4HUB_URL}/api/v1/topology")"
  if [ "$code" = 200 ] && grep -Eq '"totalServers"[[:space:]]*:[[:space:]]*[1-9]' "$TMPBODY"; then
    ok "/api/v1/topology returns 200 with live server data"
  else
    bad "/api/v1/topology unexpected (HTTP ${code})"
  fi

  # 6. Depots endpoint: HTTP 200 and a depot record count matching the p4 CLI.
  #    (Note: the backend currently maps p4d 2025.2 `-ztag depots` lowercase
  #    fields — name/type/map — onto capitalized keys, so individual depot
  #    field values come back empty; the record count is still live Sample
  #    Depot data. Tracked separately from issue #48.)
  code="$(curl -s -o "$TMPBODY" -w '%{http_code}' "${P4HUB_URL}/api/v1/depots")"
  api_depots="$(grep -o '"depotType"' "$TMPBODY" | wc -l | tr -d ' ')"
  p4_depots="$(p4super -ztag depots 2>/dev/null | grep -c '^\.\.\. name ' || true)"
  if [ "$code" = 200 ] && [ "$api_depots" -gt 0 ] && [ "$api_depots" -eq "$p4_depots" ]; then
    ok "/api/v1/depots returns 200 with ${api_depots} live Sample Depot depots"
  else
    bad "/api/v1/depots unexpected (HTTP ${code}, api=${api_depots} vs p4=${p4_depots})"
  fi

  # 7. Streams endpoint: HTTP 200 with live Sample Depot stream data.
  code="$(curl -s -o "$TMPBODY" -w '%{http_code}' "${P4HUB_URL}/api/v1/streams")"
  if [ "$code" = 200 ] && grep -q '//HR/draft' "$TMPBODY"; then
    ok "/api/v1/streams returns 200 with live Sample Depot streams (//HR/draft)"
  else
    bad "/api/v1/streams unexpected (HTTP ${code})"
  fi

  # 8. Counters endpoint: HTTP 200 with live server counters (the smoke user
  #    is super, so `p4 counters` is authorized; every live server reports at
  #    least the db.stat.* counters).
  code="$(curl -s -o "$TMPBODY" -w '%{http_code}' "${P4HUB_URL}/api/v1/counters")"
  if [ "$code" = 200 ] && grep -Eq '"name"[[:space:]]*:' "$TMPBODY"; then
    ok "/api/v1/counters returns 200 with live server counters"
  else
    bad "/api/v1/counters unexpected (HTTP ${code})"
  fi

  log "${PASS} passed, ${FAIL} failed"
  if ((FAIL > 0)); then
    exit 1
  fi
  log "sandbox smoke test passed"
}

usage() {
  cat <<EOF
usage: ${0##*/} [--trim]
  (no mode)  run the end-to-end smoke checks against the sandbox stack
             (docker-compose.sandbox.yml); see the header of this script for
             the checks performed and the environment overrides (P4_BIN,
             P4PORT, P4USER, P4HUB_URL, ...)
  --trim     trim the Sample Depot to the free-tier budgets (one-shot job;
             used by docker-compose.sandbox.yml, not needed manually)
EOF
}

case "${1:-}" in
  --trim) run_trim ;;
  "") run_smoke ;;
  -h | --help) usage ;;
  *)
    echo "error: unknown option '$1' (see --help)" >&2
    exit 2
    ;;
esac