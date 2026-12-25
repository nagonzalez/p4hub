#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# trim-sample-depot.sh — trim the prebundled Perforce Sample Depot so the
# sandbox runs license-free (Helix Core free tier: <= 5 users, <= 20 clients
# workspaces) while keeping `bruno` as the `super` user.
#
# Environment (all optional):
#   P4PORT          p4d address to manage            (default: localhost:1666)
#   P4USER          administrative user              (default: bruno)
#   P4_MAX_USERS    max users to keep                (default: 5)
#   P4_MAX_CLIENTS  max clients/workspaces to keep   (default: 20)
#   P4_SERVER_ID    ServerID for the commit server   (default: p4-commit-01)
# ---------------------------------------------------------------------------
set -euo pipefail

: "${P4PORT:=localhost:1666}"
: "${P4USER:=bruno}"
: "${P4_MAX_USERS:=5}"
: "${P4_MAX_CLIENTS:=20}"
: "${P4_SERVER_ID:=p4-commit-01}"
export P4PORT P4USER

# Keep the p4 CLI context clean; the super user needs no client workspace and
# no password (super access bypasses authentication for local connections).
unset P4CLIENT P4PASSWD P4CONFIG P4CHARSET 2>/dev/null || true

log() { echo "[trim-sample-depot] $*"; }
err() { echo "[trim-sample-depot] ERROR: $*" >&2; }

# --- Wait for p4d to accept connections -------------------------------------
wait_for_server() {
  local attempts=60
  local i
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

# --- Revert opened files for a client (best effort) --------------------------
# Unlicensed p4d refuses to delete clients/users with unresolved opened files,
# so revert adds/edits/deletes/integrates first. Never fatal: -df follows.
revert_client_opens() {
  local owner="$1" client="$2"
  p4 -u "$owner" -c "$client" revert -a //... >/dev/null 2>&1 || true
  p4 -u "$owner" -c "$client" revert //... >/dev/null 2>&1 || true
  p4 -u "$owner" -c "$client" resolve -a //... >/dev/null 2>&1 || true
}

# --- List all clients (owner<TAB>name), super/admin view ---------------------
list_all_clients() {
  local out
  out="$(p4 -ztag clients -a 2>/dev/null)" || out="$(p4 -ztag clients 2>/dev/null)" || true
  [ -n "$out" ] || return 0
  printf '%s\n' "$out" | awk '
    /^Client:/ { sub(/^Client:[[:space:]]*/, ""); client = $0; next }
    /^Owner:/  { sub(/^Owner:[[:space:]]*/, ""); owner = $0;
                 if (client != "") { print owner "\t" client; client = "" } }
  '
}

# --- Trim users: keep `bruno` + the first (P4_MAX_USERS - 1) other users -----
trim_users() {
  local users u
  mapfile -t users < <(p4 users | sort)
  if [ "${#users[@]}" -eq 0 ]; then
    err "unable to list users from ${P4PORT}"
    return 1
  fi
  if [ "${#users[@]}" -le "$P4_MAX_USERS" ]; then
    log "user count ${#users[@]} <= ${P4_MAX_USERS}; nothing to trim"
    return 0
  fi

  # Keep bruno first, then the remaining users in alphabetical order.
  local kept=("$P4USER")
  for u in "${users[@]}"; do
    [ "$u" = "$P4USER" ] && continue
    kept+=("$u")
  done
  local keep_n="$P4_MAX_USERS"
  (( keep_n > ${#kept[@]} )) && keep_n=${#kept[@]}
  kept=("${kept[@]:0:$keep_n}")

  local deleted=0
  for u in "${users[@]}"; do
    local keep=false k
    for k in "${kept[@]}"; do
      [ "$u" = "$k" ] && keep=true && break
    done
    $keep && continue
    log "trimming user: $u"
    # Revert any files this user has opened across all of their clients.
    local c owner
    while IFS=$'\t' read -r owner c; do
      [ "$owner" = "$u" ] && revert_client_opens "$owner" "$c"
    done < <(list_all_clients)
    p4 user -df "$u" >/dev/null 2>&1 \
      || p4 -f user -d "$u" >/dev/null 2>&1 \
      || { err "failed to delete user $u"; return 1; }
    deleted=$((deleted + 1))
  done
  log "deleted $deleted user(s); ${#kept[@]} user(s) remain"
}

# --- Trim clients/workspaces: keep bruno's first, then up to P4_MAX_CLIENTS --
trim_clients() {
  local total
  total="$(list_all_clients | wc -l | tr -d ' ')"
  if [ "$total" -le "$P4_MAX_CLIENTS" ]; then
    log "client count ${total} <= ${P4_MAX_CLIENTS}; nothing to trim"
    return 0
  fi

  # Deterministic ordering: bruno-owned clients first (kept first), then all
  # remaining clients alphabetically by owner/name. Everything past the
  # P4_MAX_CLIENTS budget is deleted.
  local ordered
  ordered="$(
    { list_all_clients | awk -F'\t' -v u="$P4USER" '$1 == u' | sort -t$'\t' -k2,2;
      list_all_clients | awk -F'\t' -v u="$P4USER" '$1 != u' | sort -t$'\t' -k1,1 -k2,2; }
  )"

  local idx=0 owner c deleted=0
  while IFS=$'\t' read -r owner c; do
    [ -n "$c" ] || continue
    idx=$((idx + 1))
    if [ "$idx" -le "$P4_MAX_CLIENTS" ]; then
      continue # keep this client
    fi
    log "trimming client: $c (owner: $owner)"
    revert_client_opens "$owner" "$c"
    p4 client -df "$c" >/dev/null 2>&1 \
      || p4 -f client -d "$c" >/dev/null 2>&1 \
      || { err "failed to delete client $c"; return 1; }
    deleted=$((deleted + 1))
  done <<< "$ordered"

  log "deleted $deleted client(s)"
}

# --- Ensure `bruno` has super access in the protect table --------------------
ensure_bruno_super() {
  local current
  current="$(p4 protects 2>/dev/null)" || {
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
  } | p4 protect -o >/dev/null 2>&1 || {
    err "failed to update protect table"
    return 1
  }
  if ! p4 protects 2>/dev/null | grep -iE '^[[:space:]]*super' | grep -qw "$P4USER"; then
    err "$P4USER super access could not be verified in p4 protects"
    return 1
  fi
  log "$P4USER super access verified"
}

# --- Register the commit server spec so `p4 -ztag servers` is clean ----------
register_server() {
  local spec_file
  spec_file="$(mktemp)"
  trap 'rm -f "$spec_file"' RETURN

  # Start from the existing spec for this ServerID when present, otherwise
  # seed a minimal commit-server spec.
  if ! p4 server -o "$P4_SERVER_ID" >"$spec_file" 2>/dev/null; then
    cat >"$spec_file" <<EOF
ServerName:	${P4_SERVER_ID}
ServerAddress:	${P4PORT}
ServerType:	commit
EOF
  fi

  if ! p4 server -i <"$spec_file" >/dev/null 2>&1; then
    # Non-fatal: the local commit server is still discoverable via `p4 servers`.
    log "warning: p4 server spec registration failed; continuing"
  fi

  # Verify the commit server is returned cleanly.
  local i
  for i in 1 2 3 4 5; do
    if p4 -ztag servers 2>/dev/null | grep -qE '^Type:[[:space:]]*commit'; then
      log "commit server registered (ServerID: ${P4_SERVER_ID})"
      return 0
    fi
    sleep 1
  done
  log "warning: no commit server found in p4 -ztag servers output"
  return 0
}

main() {
  wait_for_server
  trim_clients
  trim_users
  ensure_bruno_super
  register_server
  log "sample depot trimmed: users<=${P4_MAX_USERS}, clients<=${P4_MAX_CLIENTS}, super=${P4USER}"
}

main "$@"
