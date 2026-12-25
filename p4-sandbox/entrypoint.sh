#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# p4d-entrypoint.sh — container entrypoint for the p4-sandbox Helix Core image.
#
# First boot (when /p4root/.p4hub-initialized does not exist), per P4_SEED_MODE:
#
#   sample-depot (default):
#     1. Restore the Sample Depot checkpoint into $P4ROOT (p4d -r ... -jr ...).
#     2. Run the schema upgrade (p4d -r ... -xu).
#     3. Start p4d temporarily and run trim-sample-depot.sh (license-free
#        user/client trimming, bruno super access, ServerID registration).
#     4. Stop the temporary p4d and mark the depot initialized.
#
#   studio (issue #80):
#     1. Initialize an empty p4d in $P4ROOT and register the ServerID.
#     2. Run the schema upgrade and set security=0.
#     3. Start p4d temporarily and run seed-studio-depot.sh (synthetic studio
#        depots, streams, users, and changelists for p4-commit-02).
#     4. Stop the temporary p4d and mark the depot initialized.
#
# Afterwards, p4d runs in the foreground on 0.0.0.0:1666.
#
# Environment (all optional):
#   P4ROOT              depot root                (default: /p4root)
#   P4_PORT             listen port               (default: 1666)
#   P4_LISTEN           p4d listen address        (default: 0.0.0.0:1666)
#   P4_SERVER_ID        commit ServerID           (default: p4-commit-01)
#   P4_SEED_MODE        sample-depot | studio     (default: sample-depot)
#   P4_MAX_USERS        trim budget for users     (default: 5)
#   P4_MAX_CLIENTS      trim budget for clients   (default: 20)
#   P4_SAMPLE_DIR       staged Sample Depot dir   (default: /opt/p4/sampledepot)
#   SAMPLE_DEPOT_URL    fallback download URL     (ftp.perforce.com sampledepot)
# ---------------------------------------------------------------------------
set -euo pipefail

: "${P4ROOT:=/p4root}"
: "${P4_PORT:=1666}"
: "${P4_LISTEN:=0.0.0.0:${P4_PORT}}"
: "${P4_SERVER_ID:=p4-commit-01}"
: "${P4_SEED_MODE:=sample-depot}"
: "${P4_MAX_USERS:=5}"
: "${P4_MAX_CLIENTS:=20}"
: "${P4_SAMPLE_DIR:=/opt/p4/sampledepot}"
: "${SAMPLE_DEPOT_URL:=https://ftp.perforce.com/perforce/tools/sampledepot.tar.gz}"

INIT_MARKER="${P4ROOT}/.p4hub-initialized"
JOURNAL_DIR="${P4ROOT}/journals"
JOURNAL_FILE="${JOURNAL_DIR}/journal"
CLIENT_PORT="localhost:${P4_PORT}"

log() { echo "[p4d-entrypoint] $*"; }
err() { echo "[p4d-entrypoint] ERROR: $*" >&2; }

# Validate P4_SEED_MODE only after log()/err() are defined, so an invalid mode
# logs a proper error instead of aborting with `err: command not found`.
if [ "$P4_SEED_MODE" != "sample-depot" ] && [ "$P4_SEED_MODE" != "studio" ]; then
  err "invalid P4_SEED_MODE '${P4_SEED_MODE}' (expected: sample-depot or studio)"
  exit 2
fi

mkdir -p "$P4ROOT" "$JOURNAL_DIR"

# Locate the Sample Depot checkpoint inside the staged depot directory.
# The official tarball stages the depot under a `depot/` subdirectory; the
# checkpoint may be plain or gzip-compressed (p4d -jr reads gzip natively).
find_checkpoint() {
  local ckpt=""
  if [ -d "$P4_SAMPLE_DIR" ]; then
    for candidate in \
      "${P4_SAMPLE_DIR}/depot/checkpoint" \
      "${P4_SAMPLE_DIR}/depot/depotCheckpoint" \
      "${P4_SAMPLE_DIR}/checkpoint"; do
      if [ -f "$candidate" ]; then
        ckpt="$candidate"
        break
      fi
    done
    if [ -z "$ckpt" ]; then
      ckpt="$(find "$P4_SAMPLE_DIR" -type f \( -iname '*checkpoint*' \) 2>/dev/null | head -n 1 || true)"
    fi
  fi
  printf '%s' "$ckpt"
}

# Fetch + stage the Sample Depot on first boot if it was not baked in.
stage_sample_depot() {
  if [ -d "$P4_SAMPLE_DIR" ] && [ -n "$(find "$P4_SAMPLE_DIR" -type f 2>/dev/null | head -n 1)" ]; then
    return 0
  fi
  log "Sample Depot not baked in; downloading from ${SAMPLE_DEPOT_URL}"
  local tarball
  tarball="$(mktemp --suffix=.tar.gz)"
  curl -fsSL "$SAMPLE_DEPOT_URL" -o "$tarball"
  mkdir -p "$P4_SAMPLE_DIR"
  tar -xzf "$tarball" -C "$P4_SAMPLE_DIR" --strip-components=1
  rm -f "$tarball"
}

# Wait until p4d accepts p4 CLI connections on the given address.
wait_for_p4d() {
  local addr="$1" attempts="${2:-60}" i
  for ((i = 1; i <= attempts; i++)); do
    if p4 -p "$addr" info >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  return 1
}

# Stop a temporary first-boot p4d (graceful admin stop, then kill fallback).
stop_temp_p4d() {
  local p4d_pid="$1" i
  log "stopping temporary p4d"
  p4 -p "$CLIENT_PORT" -u bruno admin stop >/dev/null 2>&1 || true
  for ((i = 1; i <= 30; i++)); do
    kill -0 "$p4d_pid" 2>/dev/null || break
    sleep 1
  done
  if kill -0 "$p4d_pid" 2>/dev/null; then
    log "graceful stop timed out; sending SIGTERM"
    kill "$p4d_pid" 2>/dev/null || true
    sleep 2
    kill -0 "$p4d_pid" 2>/dev/null && kill -9 "$p4d_pid" 2>/dev/null || true
  fi
  wait "$p4d_pid" 2>/dev/null || true
}

first_boot_init() {
  log "first boot: initializing depot at ${P4ROOT}"
  stage_sample_depot

  # 1. Restore the Sample Depot checkpoint into $P4ROOT.
  local ckpt
  ckpt="$(find_checkpoint)"
  if [ -n "$ckpt" ]; then
    log "restoring Sample Depot checkpoint: ${ckpt}"
    p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -jr "$ckpt"
  else
    err "no Sample Depot checkpoint found under ${P4_SAMPLE_DIR}; starting with an empty depot"
  fi

  # 2. Schema upgrade + one brief startup to complete 2026.1+ startup upgrades,
  #    then set security=0 for local PoC passwordless bruno super access.
  log "running schema upgrade (p4d -xu)"
  p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -xu
  if [ ! -f "${P4ROOT}/server.id" ]; then
    p4d -r "$P4ROOT" -xD "$P4_SERVER_ID"
  fi

  log "running one-time startup upgrade pass before setting security=0"
  p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -p "$P4_LISTEN" &
  local upgrade_pid=$!
  wait_for_p4d "$CLIENT_PORT" || true
  kill "$upgrade_pid" 2>/dev/null || true
  wait "$upgrade_pid" 2>/dev/null || true
  p4d -r "$P4ROOT" "-cset security=0"

  # 3. Temporary p4d for trimming, then stop it.
  log "starting temporary p4d on ${P4_LISTEN} for depot trimming"
  p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -p "$P4_LISTEN" &
  local p4d_pid=$!

  if ! wait_for_p4d "$CLIENT_PORT"; then
    err "temporary p4d (pid ${p4d_pid}) did not become reachable"
    kill "$p4d_pid" 2>/dev/null || true
    wait "$p4d_pid" 2>/dev/null || true
    return 1
  fi

  log "trimming Sample Depot (users<=${P4_MAX_USERS}, clients<=${P4_MAX_CLIENTS}, super=bruno)"
  local trim_status=0
  P4PORT="$CLIENT_PORT" \
  P4USER=bruno \
  P4_SERVER_ID="$P4_SERVER_ID" \
  P4_MAX_USERS="$P4_MAX_USERS" \
  P4_MAX_CLIENTS="$P4_MAX_CLIENTS" \
    /usr/local/bin/trim-sample-depot.sh || trim_status=$?

  # 4. Stop the temporary p4d (graceful admin stop, then kill as fallback).
  stop_temp_p4d "$p4d_pid"

  if [ "$trim_status" -ne 0 ]; then
    err "trim-sample-depot.sh failed (exit ${trim_status}); continuing anyway"
  fi

  # 5. Mark the depot initialized so subsequent boots skip restoration.
  touch "$INIT_MARKER"
  log "depot initialized"
}

# First boot for P4_SEED_MODE=studio: initialize an empty p4d, set
# security=0 + ServerID, then seed the synthetic studio depot with
# seed-studio-depot.sh (issue #80).
first_boot_init_studio() {
  log "first boot (studio): initializing empty depot at ${P4ROOT}"

  # 1. Initialize an empty depot and register the commit ServerID (idempotent on retry).
  if [ ! -f "${P4ROOT}/server.id" ]; then
    p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -xD "$P4_SERVER_ID"
  fi

  # 2. Schema upgrade + one brief startup to complete 2026.1+ startup upgrades
  #    (which otherwise enable secure-by-default: security=4,
  #    dm.user.noautocreate=2, dm.info.hide=1), then relax those configurables
  #    for local PoC passwordless bruno super access and seeding.
  log "running schema upgrade (p4d -xu)"
  p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -xu

  log "running one-time startup upgrade pass before relaxing 2026.1+ defaults"
  p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -p "$P4_LISTEN" &
  local upgrade_pid=$!
  wait_for_p4d "$CLIENT_PORT" || true
  kill "$upgrade_pid" 2>/dev/null || true
  wait "$upgrade_pid" 2>/dev/null || true
  p4d -r "$P4ROOT" "-cset security=0"
  p4d -r "$P4ROOT" "-cset dm.user.noautocreate=0"
  p4d -r "$P4ROOT" "-cset dm.info.hide=0"

  # 3. Temporary p4d for seeding the studio depot, then stop it.
  log "starting temporary p4d on ${P4_LISTEN} for studio seeding"
  p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -p "$P4_LISTEN" &
  local p4d_pid=$!

  if ! wait_for_p4d "$CLIENT_PORT"; then
    err "temporary p4d (pid ${p4d_pid}) did not become reachable"
    stop_temp_p4d "$p4d_pid"
    return 1
  fi

  log "seeding synthetic studio depot (users<=${P4_MAX_USERS}, clients<=${P4_MAX_CLIENTS})"
  local seed_status=0
  P4PORT="$CLIENT_PORT" \
  P4USER=bruno \
  P4_SERVER_ID="$P4_SERVER_ID" \
    /usr/local/bin/seed-studio-depot.sh || seed_status=$?

  # 4. Stop the temporary p4d (graceful admin stop, then kill as fallback).
  stop_temp_p4d "$p4d_pid"

  # 5. Propagate seeding failures: without the init marker the container exits
  #    non-zero and retries seeding on the next start, instead of permanently
  #    starting a half-seeded server that passes the `p4 info` healthcheck.
  if [ "$seed_status" -ne 0 ]; then
    err "seed-studio-depot.sh failed (exit ${seed_status}); depot NOT marked initialized"
    return "$seed_status"
  fi

  # 6. Mark the depot initialized so subsequent boots skip seeding.
  touch "$INIT_MARKER"
  log "studio depot initialized"
}

if [ ! -f "$INIT_MARKER" ]; then
  if [ "$P4_SEED_MODE" = "studio" ]; then
    first_boot_init_studio
  else
    first_boot_init
  fi
fi

# Foreground p4d on 0.0.0.0:1666 (or $P4_LISTEN).
log "starting p4d: root=${P4ROOT} listen=${P4_LISTEN} ServerID=${P4_SERVER_ID}"
exec p4d -r "$P4ROOT" -J "$JOURNAL_FILE" -p "$P4_LISTEN"
