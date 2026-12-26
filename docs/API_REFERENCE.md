# p4hub REST API Reference

This document describes the REST API endpoints exposed by the `p4hub` backend
(`backend/src/api.rs`, routed in `backend/src/main.rs`). All endpoints are
versioned under `/api/v1` and return JSON. The same data is also available via
the JSON-RPC 2.0 MCP surface at `POST /mcp` (see `backend/src/mcp.rs`).

- **Base path:** `/api/v1`
- **Content type:** `application/json`
- **Serialization:** response fields are `camelCase`
- **Authentication:** none in v0.1 (self-hosted; place behind your LAN/VPC controls)

## Error responses

When the underlying Perforce provider fails, endpoints respond with
`502 Bad Gateway` and the error description as the response body:

```
HTTP/1.1 502 Bad Gateway
Content-Type: text/plain

p4 CLI execution failed: p4 -ztag info exited with code 1
```

---

## `GET /api/v1/health`

Returns the service health, application version, and the active `P4Client`
provider (`mock` or the official `p4` CLI runner).

**Query parameters:** none

**Example request**

```bash
curl http://localhost:8080/api/v1/health
```

**Example response** — `200 OK`

```json
{
  "status": "ok",
  "version": "0.1.0",
  "provider": "mock"
}
```

| Field      | Type   | Description                                        |
|------------|--------|----------------------------------------------------|
| `status`   | string | Service status; always `"ok"` when reachable.      |
| `version`  | string | p4hub version (from `Cargo.toml`).                 |
| `provider` | string | Active `P4Client` implementation: `"mock"` or `"cli"`. |

---

## `GET /api/v1/topology`

Returns a full topology snapshot: an aggregate summary, a flat list of all
servers, and servers grouped under each commit server (supporting
multi-commit environments).

**Query parameters:** none

**Example request**

```bash
curl http://localhost:8080/api/v1/topology
```

**Example response** — `200 OK` (abbreviated; `servers` and `groups` truncated for readability)

```json
{
  "provider": "mock",
  "summary": {
    "totalServers": 8,
    "commitServerCount": 2,
    "healthyServers": 7,
    "degradedServers": 1,
    "offlineServers": 0,
    "totalActiveUsers": 1427,
    "totalActiveCommands": 252,
    "maxReplicationLagMs": 2450
  },
  "servers": [
    {
      "id": "commit-us-west",
      "name": "p4-commit-01",
      "role": "commit-server",
      "region": "us-west-2",
      "address": "ssl:p4-commit-01.internal:1666",
      "version": "P4D/LINUX26X86_64/2025.2/2714820",
      "status": "healthy",
      "parentId": null,
      "replicationLagMs": 0,
      "activeUsers": 412,
      "activeCommands": 38,
      "uptimeSeconds": 4838400,
      "cpuPercent": 42.5,
      "memoryPercent": 61.2
    },
    {
      "id": "edge-eu-central",
      "name": "p4-edge-fra-01",
      "role": "edge-server",
      "region": "eu-central-1",
      "address": "ssl:p4-edge-fra-01.internal:1666",
      "version": "P4D/LINUX26X86_64/2025.2/2714820",
      "status": "degraded",
      "parentId": "commit-us-west",
      "replicationLagMs": 2450,
      "activeUsers": 194,
      "activeCommands": 47,
      "uptimeSeconds": 1900800,
      "cpuPercent": 84.3,
      "memoryPercent": 78.6
    }
  ],
  "groups": [
    {
      "commitServer": {
        "id": "commit-us-west",
        "name": "p4-commit-01",
        "role": "commit-server",
        "region": "us-west-2",
        "address": "ssl:p4-commit-01.internal:1666",
        "version": "P4D/LINUX26X86_64/2025.2/2714820",
        "status": "healthy",
        "parentId": null,
        "replicationLagMs": 0,
        "activeUsers": 412,
        "activeCommands": 38,
        "uptimeSeconds": 4838400,
        "cpuPercent": 42.5,
        "memoryPercent": 61.2
      },
      "members": [
        {
          "id": "edge-us-east",
          "name": "p4-edge-iad-01",
          "role": "edge-server",
          "region": "us-east-1",
          "address": "ssl:p4-edge-iad-01.internal:1666",
          "version": "P4D/LINUX26X86_64/2025.2/2714820",
          "status": "healthy",
          "parentId": "commit-us-west",
          "replicationLagMs": 85,
          "activeUsers": 289,
          "activeCommands": 24,
          "uptimeSeconds": 3110400,
          "cpuPercent": 31.8,
          "memoryPercent": 54.0
        }
      ],
      "memberCount": 4
    }
  ]
}
```

### Field reference

`summary` (`TopologySummary`):

| Field                  | Type   | Description                                        |
|------------------------|--------|----------------------------------------------------|
| `totalServers`         | number | Total server count across all roles.               |
| `commitServerCount`    | number | Number of commit servers.                          |
| `healthyServers`       | number | Servers with status `"healthy"`.                   |
| `degradedServers`      | number | Servers with status `"degraded"`.                  |
| `offlineServers`       | number | Servers with status `"offline"`.                   |
| `totalActiveUsers`     | number | Sum of active users across all servers.            |
| `totalActiveCommands`  | number | Sum of active commands across all servers.         |
| `maxReplicationLagMs`  | number | Highest replication lag (ms) observed.             |

`servers[]` / `groups[].members[]` / `groups[].commitServer` (`ServerNode`):

| Field              | Type            | Description                                              |
|--------------------|-----------------|----------------------------------------------------------|
| `id`               | string          | Stable server identifier.                                |
| `name`             | string          | Server hostname or display name.                         |
| `role`             | string          | One of `commit-server`, `edge-server`, `forwarding-replica`, `build-replica`. |
| `region`           | string          | Cloud/site region.                                       |
| `address`          | string          | Address clients use to reach the server.                 |
| `version`          | string          | Helix Core version string from `p4 info`.                |
| `status`           | string          | One of `healthy`, `degraded`, `offline`.                 |
| `parentId`         | string \| null  | Parent server `id` in the replication tree; `null` for commit servers. |
| `replicationLagMs` | number          | Replication lag from the parent, in milliseconds.        |
| `activeUsers`      | number          | Currently connected users.                               |
| `activeCommands`   | number          | Currently executing commands.                            |
| `uptimeSeconds`    | number          | Server uptime in seconds.                                |
| `cpuPercent`       | number          | CPU utilization percentage.                              |
| `memoryPercent`    | number          | Memory utilization percentage.                           |

`groups[]` (`CommitServerGroup`):

| Field           | Type   | Description                                                        |
|-----------------|--------|--------------------------------------------------------------------|
| `commitServer`  | object | The commit server rooting this group.                              |
| `members`       | array  | Servers whose parent chain resolves to this commit server.         |
| `memberCount`   | number | Number of `members`.                                               |

> Servers with unresolvable parent chains (cycles or dangling parents) remain
> in `servers` but are omitted from `groups`.

---

## `GET /api/v1/depots`

Lists all depots across every configured commit server. Each depot is
attributed to the commit server it lives on.

**Query parameters**

| Parameter      | Type   | Required | Description                                                             |
|----------------|--------|----------|-------------------------------------------------------------------------|
| `commitServer` | string | no       | Commit server filter. One `ServerID` or several comma-separated (e.g. `commit-us-west,commit-eu-central`). Omit to query every configured commit server. |

**Example request**

```bash
curl http://localhost:8080/api/v1/depots
curl "http://localhost:8080/api/v1/depots?commitServer=commit-eu-central"
```

**Example response** — `200 OK`

```json
[
  {
    "commitServer": "commit-us-west",
    "name": "//game",
    "depotType": "stream",
    "map": "//game/...",
    "description": "Core game source, content, and build configuration.",
    "streamDepth": 2
  },
  {
    "commitServer": "commit-us-west",
    "name": "//engine",
    "depotType": "stream",
    "map": "//engine/...",
    "description": "Proprietary engine, runtime, and platform libraries.",
    "streamDepth": 1
  },
  {
    "commitServer": "commit-eu-central",
    "name": "//spec",
    "depotType": "spec",
    "map": "//spec/...",
    "description": "Type tables, forms, and shared spec definitions.",
    "streamDepth": null
  }
]
```

`Depot` fields:

| Field         | Type            | Description                                          |
|---------------|-----------------|------------------------------------------------------|
| `commitServer`| string          | Identifier of the commit server this depot lives on. |
| `name`        | string          | Depot name (e.g. `"//game"`).                        |
| `depotType`   | string          | Depot type, e.g. `"stream"`, `"spec"`, `"local"`, `"union"`. |
| `map`         | string          | Depot mapping.                                       |
| `description` | string          | Depot description (may be empty).                    |
| `streamDepth` | number \| null  | Maximum stream depth; only present for stream-type depots, otherwise `null`. |

---

## `GET /api/v1/streams`

Lists streams across every configured commit server, optionally filtered by
depot and/or commit server.

**Query parameters**

| Parameter      | Type   | Required | Description                                                                 |
|----------------|--------|----------|-----------------------------------------------------------------------------|
| `depot`        | string | no       | Depot filter. Accepts `game`, `//game`, or `//game/`; all forms are normalized to the bare depot name (`game`). Omit to list all streams. |
| `commitServer` | string | no       | Commit server filter. One `ServerID` or several comma-separated (e.g. `commit-us-west,commit-eu-central`). Omit to query every configured commit server. |

**Example request** — all streams

```bash
curl http://localhost:8080/api/v1/streams
curl "http://localhost:8080/api/v1/streams?depot=game&commitServer=commit-us-west"
```

**Example request** — filtered to the `game` depot

```bash
curl "http://localhost:8080/api/v1/streams?depot=game"
```

**Example response** — `200 OK` for `?depot=game`

```json
[
  {
    "commitServer": "commit-us-west",
    "stream": "//game/main",
    "name": "main",
    "depot": "game",
    "streamType": "mainline",
    "parent": null,
    "owner": "gamedevs",
    "description": "Mainline game stream; always shippable."
  },
  {
    "commitServer": "commit-us-west",
    "stream": "//game/dev",
    "name": "dev",
    "depot": "game",
    "streamType": "development",
    "parent": "//game/main",
    "owner": "gamedevs",
    "description": "Integration stream for day-to-day game development."
  },
  {
    "commitServer": "commit-us-west",
    "stream": "//game/rel/r2025.2",
    "name": "rel/r2025.2",
    "depot": "game",
    "streamType": "release",
    "parent": "//game/dev",
    "owner": "release-eng",
    "description": "Release branch for the 2025.2 shipping milestone."
  }
]
```

`Stream` fields:

| Field         | Type            | Description                                              |
|---------------|-----------------|----------------------------------------------------------|
| `commitServer`| string          | Identifier of the commit server this stream lives on.    |
| `stream`      | string          | Full stream spec path (e.g. `"//game/dev"`).              |
| `name`        | string          | Stream name relative to the depot.                        |
| `depot`       | string          | Bare depot name (e.g. `"game"`).                          |
| `streamType`  | string          | One of `mainline`, `development`, `release`, or a virtual branch type. |
| `parent`      | string \| null  | Parent stream spec; `null` for mainline streams.          |
| `owner`       | string          | Stream owner user or group.                               |
| `description` | string          | Stream description (may be empty).                        |

An unknown `depot` or `commitServer` filter returns an empty array (`200 OK`,
`[]`), not an error.

---

## `GET /api/v1/changes`

Lists recent submitted and pending changelists (backed by `p4 -ztag changes -l`)
across every configured commit server, optionally limited and filtered by depot
and/or commit server. Changelist numbers are independent per commit server, so
the merged result is always sorted newest-first (by time, then by change
number) and only then truncated to `limit`.

**Query parameters**

| Parameter      | Type   | Required | Description                                                              |
|----------------|--------|----------|--------------------------------------------------------------------------|
| `limit`        | int    | no       | Maximum changelists to return. Default `25`, capped at `200`. `limit=0` returns `400 Bad Request`. |
| `depot`        | string | no       | Depot filter. Accepts `game`, `//game`, or `//game/`; limits results to changelists in that depot. Omit to list all. |
| `commitServer` | string | no       | Commit server filter. One `ServerID` or several comma-separated (e.g. `commit-us-west,commit-eu-central`). Omit to query every configured commit server. |

Invalid input returns `400 Bad Request`: `limit=0` (or a non-integer limit), and a `depot` filter containing path/revision/wildcard specifiers (including `.` and `..`).

**Example request**

```bash
curl "http://localhost:8080/api/v1/changes?limit=10"
curl "http://localhost:8080/api/v1/changes?depot=game"
curl "http://localhost:8080/api/v1/changes?commitServer=commit-eu-central"
```

**Example response** — `200 OK`

```json
[
  {
    "commitServer": "commit-us-west",
    "change": 48231,
    "time": 1740086400,
    "user": "alice",
    "client": "alice_game_ws",
    "status": "submitted",
    "changeType": "public",
    "path": "//game/main/...",
    "description": "Added coastal biome terrain tiles and LOD definitions.\n\nReviewed-by: QA."
  },
  {
    "commitServer": "commit-us-west",
    "change": 48228,
    "time": 1739900000,
    "user": "alice",
    "client": "alice_game_ws",
    "status": "pending",
    "changeType": "public",
    "path": "//game/dev/...",
    "description": "WIP: streaming landscape grass culling."
  }
]
```

`Changelist` fields:

| Field         | Type            | Description                                                        |
|---------------|-----------------|--------------------------------------------------------------------|
| `commitServer`| string          | Identifier of the commit server the changelist was submitted to.    |
| `change`      | integer         | Changelist number.                                                 |
| `time`        | integer \| null | Create time (unix epoch seconds); numbered pending changelists report their creation time, `null` only when `p4` omits the field. |
| `user`        | string          | Author user.                                                       |
| `client`      | string          | Client workspace the change was submitted from.                    |
| `status`      | string          | Raw p4 status (`submitted`, `pending`, `suspended`, `deleted`).    |
| `changeType`  | string \| null  | Change type (`public`, `restricted`, ...); `null` when not reported. |
| `path`        | string \| null  | Depot path associated with the changelist, when reported.           |
| `description` | string          | Changelist description; multiline-safe (embedded blank lines preserved). |

---

## `GET /api/v1/streamlog`

Lists Perforce stream spec histories (backed by `p4 -ztag streamlog`) across
every configured commit server. Strictly read-only: p4hub never invokes
interactive or mutating `p4 streamlog` flags.

For each stream on each selected commit server, p4hub runs
`p4 -ztag streamlog <stream>` concurrently and returns one entry per stream
with its full revision history (newest-first, as p4 reports it). Streams a
commit server does not host produce p4's `doesn't exist` error and are skipped
without failing the request; a commit server that denies `p4 streamlog` with a
permission error (insufficient permissions, e.g. a `super`/`admin`-only
installation) is skipped while other commit servers succeed. Only an
all-denied fan-out fails; genuine failures (unreachable server, auth error)
propagate as `502 Bad Gateway` instead of being masked as an empty history
list.

**Query parameters**

| Parameter      | Type   | Required | Description                                                              |
|----------------|--------|----------|--------------------------------------------------------------------------|
| `stream`       | string | no       | Stream spec filter, e.g. `//game/main` or the shortened `game/main`. Omit to list every stream on every selected commit server. |
| `commitServer` | string | no       | Commit server filter. One `ServerID` or several comma-separated (e.g. `commit-us-west,commit-eu-central`). Matches `commitGroup`, `serverId`, or the commit server name. Omit to query every configured commit server. |
| `commitGroup`  | string | no       | Commit group filter; combined with `commitServer` (both match the same entity identity fields). |
| `refresh`      | string | no       | `true`/`1`/`yes` bypasses the cache read and refreshes the entry. |

Invalid input returns `400 Bad Request`: a `stream` filter containing wildcard (`...`, `*`), revision (`#rev`, `@date`, `...#have`), or flag-lookalike specifiers — the filter can never be parsed as a CLI flag or wildcard.

**Example request**

```bash
curl "http://localhost:8080/api/v1/streamlog"
curl "http://localhost:8080/api/v1/streamlog?stream=game/main"
curl "http://localhost:8080/api/v1/streamlog?commitServer=commit-eu-central"
curl "http://localhost:8080/api/v1/streamlog?stream=//game/main&refresh=true"
```

**Example response** — `200 OK`

```json
[
  {
    "commitServer": "commit-us-west",
    "commitGroup": "p4-commit-01",
    "serverId": "p4-commit-01",
    "stream": "//game/dev",
    "revisions": [
      {
        "revision": 0,
        "change": 48020,
        "action": "edit",
        "time": 1739913600,
        "user": "erin",
        "client": "erin_game_ws",
        "associatedChange": 48020,
        "description": "Relaxed lockdesc for daytime integration work.",
        "branches": []
      },
      {
        "revision": 1,
        "change": 45200,
        "action": "add",
        "time": 1735000000,
        "user": "gamedevs",
        "client": "bob_engine_ws",
        "associatedChange": 45200,
        "description": "Stream //game/dev saved.",
        "branches": [
          {
            "how": "branch into",
            "stream": "//game/main",
            "field": "Paths",
            "startFromChange": "default",
            "endFromChange": "45199"
          }
        ]
      }
    ]
  }
]
```

`StreamLogEntry` fields:

| Field         | Type   | Description                                                        |
|---------------|--------|--------------------------------------------------------------------|
| `commitServer`| string | Identifier of the commit server that reported this history.         |
| `commitGroup` | string | Commit group (commit root `ServerID`) the stream's commit server belongs to. |
| `serverId`    | string | `ServerID` of the commit server that reported this history.         |
| `stream`      | string | Stream spec path (e.g. `//game/main`).                              |
| `revisions`   | array  | Stream spec revisions, newest-first (p4 order).                     |

`StreamLogRevision` fields:

| Field              | Type            | Description                                                        |
|--------------------|-----------------|--------------------------------------------------------------------|
| `revision`         | integer         | Zero-based revision index; `0` is the newest revision.             |
| `change`           | integer \| null | Change number; `null` for revisions p4 does not attribute to a changelist. |
| `action`           | string          | Action reported by p4 (`add`, `edit`, `branch`, ...).              |
| `time`             | integer \| null | Epoch seconds when the revision was saved; `null` when omitted.   |
| `user`             | string \| null  | User who saved the revision; `null` when the server omits it.     |
| `client`           | string \| null  | Client workspace the revision was saved from; `null` when omitted. |
| `associatedChange` | integer \| null | Associated changelist; `null` when p4 does not report one.        |
| `description`      | string          | Revision description; multiline-safe.                             |
| `branches`         | array           | Branch/merge provenance entries; empty for revisions without provenance. |

`StreamLogBranch` fields:

| Field             | Type            | Description                                                        |
|-------------------|-----------------|--------------------------------------------------------------------|
| `how`             | string \| null  | Direction reported by p4 (`branch into` / `branch from`).          |
| `stream`          | string \| null  | Peer stream involved in the branch.                               |
| `field`           | string \| null  | Stream spec field carried over (e.g. `Paths`).                    |
| `startFromChange` | string \| null  | Starting change (`default` or a change number).                   |
| `endFromChange`   | string \| null  | Ending change.                                                     |

---

## `GET /api/v1/triggers`

Lists the read-only Perforce triggers table (backed by `p4 -ztag triggers -o`,
never mutating or interactive) across every configured commit server,
optionally filtered by commit server. Each trigger is attributed to the commit
server it lives on. Because `triggers` requires super/admin privileges on some
deployments, a commit server that rejects the command is skipped gracefully:
the remaining commit servers still report their triggers instead of failing
the whole request.

**Query parameters**

| Parameter      | Type   | Required | Description                                                              |
|----------------|--------|----------|--------------------------------------------------------------------------|
| `commitServer` | string | no       | Commit server filter. One `ServerID` or several comma-separated (e.g. `commit-us-west,commit-eu-central`). Omit to query every configured commit server. |
| `commitGroup`  | string | no       | Commit group filter (commit root `ServerID`, e.g. `p4-commit-01`). Matches an entity's `commitGroup`, `serverId`, or `commitServer`; may be combined with `commitServer`. |
| `refresh`      | string | no       | `refresh=true` bypasses the cache TTL and forces a fresh `p4 -ztag triggers -o` query. |

**Example request**

```bash
curl http://localhost:8080/api/v1/triggers
curl "http://localhost:8080/api/v1/triggers?commitServer=commit-eu-central"
curl "http://localhost:8080/api/v1/triggers?refresh=true"
```

**Example response** — `200 OK`

```json
[
  {
    "commitServer": "commit-us-west",
    "commitGroup": "commit-us-west",
    "serverId": "commit-us-west",
    "index": 0,
    "name": "change-submit-notify",
    "triggerType": "change-submit",
    "path": "//game/...",
    "command": "/usr/local/bin/notify-submit %a %g %p",
    "raw": "change-submit-notify change-submit //game/... /usr/local/bin/notify-submit %a %g %p"
  }
]
```

`Trigger` fields (one entry per `TriggersN` line of the `p4 -ztag triggers -o` spec; entries are preserved in table order, so a trigger name may repeat across multiple path mappings):

| Field         | Type   | Description                                                        |
|---------------|--------|--------------------------------------------------------------------|
| `commitServer`| string | Identifier of the commit server the trigger lives on.               |
| `commitGroup` | string | Commit group (commit root `ServerID`) the trigger's commit server belongs to. |
| `serverId`    | string | `ServerID` of the commit server the trigger lives on.               |
| `index`       | number | Position of the entry in the commit server's triggers table (numeric suffix of its `TriggersN` field). |
| `name`        | string | Trigger name (first token of the `TriggersN` entry). May repeat across path mappings. |
| `triggerType` | string | Trigger type (`change-commit`, `change-content`, `change-submit`, `change-spec`, `form-in`, `form-out`, `spec-init`, `spec-sync`, ...). |
| `path`        | string | Depot/file path the trigger applies to (third token of the entry).  |
| `command`     | string | Command invoked by the trigger (everything after the path token); empty when the entry carries no command. |
| `raw`         | string | Raw `TriggersN` spec line the entry was parsed from.                |
---

## `GET /api/v1/license`

Lists Perforce license details across every configured commit server as one
merged entry per server: the license spec from `p4 -ztag license -o` (license
name, expirations, customer, application, IP address, platform, licensed
counts, capabilities) merged with the server usage/limit detail from
`p4 -ztag license -u` (`isLicensed`, user/client/file/repository counts and
limits, license time remaining). Both commands are strictly read-only. An
unlicensed server fails `license -o` but still reports its `license -u`
usage; only a server where both probes fail (e.g. the connected user lacks
`super`/`admin` permission for `p4 license`) is skipped instead of breaking
the whole fan-out.

**Query parameters**

| Parameter      | Type   | Required | Description                                                              |
|----------------|--------|----------|--------------------------------------------------------------------------|
| `commitServer` | string | no       | Commit server filter. One `ServerID` or several comma-separated (e.g. `commit-us-west,commit-eu-central`). Omit to query every configured commit server. |
| `commitGroup`  | string | no       | Commit group filter. Matches an entry's `commitGroup`, `serverId`, or `commitServer`; may be combined with `commitServer`. |

**Example request**

```bash
curl "http://localhost:8080/api/v1/license"
curl "http://localhost:8080/api/v1/license?commitServer=commit-eu-central"
```

**Example response** — `200 OK`

```json
[
  {
    "commitServer": "commit-us-west",
    "commitGroup": "commit-us-west",
    "serverId": "commit-us-west",
    "license": "osdc",
    "licenseExpires": "2027-06-30",
    "supportExpires": "2027-06-30",
    "customer": "Acme Game Studios",
    "application": "p4d",
    "ipAddress": "any",
    "platform": "linux-x64 2023/2",
    "users": "100",
    "clients": "200",
    "files": "500000",
    "capabilities": ["Perforce", "PerforceApplication"],
    "isLicensed": true,
    "userCount": 4,
    "userLimit": 100,
    "clientCount": 12,
    "clientLimit": 200,
    "fileCount": 35000,
    "fileLimit": 500000,
    "repoCount": 2,
    "repoLimit": 10,
    "licenseTimeRemaining": "2027-06-30"
  },
  {
    "commitServer": "commit-eu-central",
    "commitGroup": "commit-eu-central",
    "serverId": "commit-eu-central",
    "license": null,
    "licenseExpires": null,
    "supportExpires": null,
    "customer": null,
    "application": null,
    "ipAddress": null,
    "platform": null,
    "users": null,
    "clients": null,
    "files": null,
    "capabilities": [],
    "isLicensed": false,
    "userCount": 3,
    "userLimit": 5,
    "clientCount": 4,
    "clientLimit": 20,
    "fileCount": 1200,
    "fileLimit": 50000,
    "repoCount": 1,
    "repoLimit": 1,
    "licenseTimeRemaining": null
  }
]
```

`License` fields — one merged entry per commit server. Spec fields come from
`p4 -ztag license -o` and usage fields from `p4 -ztag license -u`; each is
`null` (or an empty `capabilities` array) when p4 does not report it, which is
the normal shape for an **unlicensed** server whose `license -o` probe failed.

| Field                  | Type              | Description                                                        |
|------------------------|-------------------|----------------------------------------------------------------------|
| `commitServer`         | string            | Identifier of the commit server reporting the license entry.        |
| `commitGroup`          | string            | Commit group (commit root `ServerID`) the entry's commit server belongs to. |
| `serverId`             | string            | `ServerID` of the commit server reporting the entry.                |
| `license`              | string \| null   | License name reported by p4 (`License`), e.g. `osdc`; `null` when unlicensed. |
| `licenseExpires`       | string \| null   | Raw license expiration (`License-Expires` / `licenseExpires`); `null` for permanent licenses or when omitted. |
| `supportExpires`       | string \| null   | Raw support expiration (`Support-Expires` / `supportExpires`); `null` when omitted. |
| `customer`             | string \| null   | Customer name reported by p4 (`Customer`); `null` when unlicensed.  |
| `application`          | string \| null   | Application name reported by p4 (`Application`); `null` when unlicensed. |
| `ipAddress`            | string \| null   | Licensed IP address reported by p4 (`IPaddress`), e.g. `any`; `null` when unlicensed. |
| `platform`             | string \| null   | Licensed platform reported by p4 (`Platform`), e.g. `linux-x64`; `null` when unlicensed. |
| `users`                | string \| null   | Raw licensed user count reported by p4 (`Users`); `null` when unlicensed. |
| `clients`              | string \| null   | Raw licensed client count reported by p4 (`Clients`); `null` when unlicensed. |
| `files`                | string \| null   | Raw licensed file count reported by p4 (`Files`); `null` when unlicensed. |
| `capabilities`         | string[]          | Licensed capabilities reported by p4 (`Capabilities*`); empty when unlicensed. |
| `isLicensed`           | boolean \| null  | Whether the server is licensed (`p4 -ztag license -u` `isLicensed`); `null` when not reported. |
| `userCount`            | integer \| null  | Current user count reported by p4 (`userCount`); `null` when not reported. |
| `userLimit`            | integer \| null  | User limit reported by p4 (`userLimit`); `null` when not reported.  |
| `clientCount`          | integer \| null  | Current client workspace count reported by p4 (`clientCount`); `null` when not reported. |
| `clientLimit`          | integer \| null  | Client workspace limit reported by p4 (`clientLimit`); `null` when not reported. |
| `fileCount`            | integer \| null  | Current filed file count reported by p4 (`fileCount`); `null` when not reported. |
| `fileLimit`            | integer \| null  | File limit reported by p4 (`fileLimit`); `null` when not reported.  |
| `repoCount`            | integer \| null  | Current repository count reported by p4 (`repoCount`); `null` when not reported. |
| `repoLimit`            | integer \| null  | Repository limit reported by p4 (`repoLimit`); `null` when not reported. |
| `licenseTimeRemaining` | string \| null   | Raw license time remaining (`licenseTimeRemaining`); `null` when omitted. |

---

## `GET /api/v1/monitor`

Lists monitored Perforce server processes (backed by the strictly read-only
`p4 -ztag monitor show -a -l`) across every configured commit server. Process
identifiers (PIDs) are independent per commit server, so the merged result is
always sorted newest-first (by PID, with a deterministic commit-server
tie-break).

Commit servers that refuse `p4 monitor show` (for example because the
configured `p4` user lacks `super` or `admin` privileges) are logged and
skipped individually, so one restricted server never hides the results of the
others. The endpoint only fails with `502` when **every** configured commit
server failed — a healthy server reporting zero processes returns `200 []`.

**Query parameters**

| Parameter      | Type   | Required | Description                                                              |
|----------------|--------|----------|--------------------------------------------------------------------------|
| `commitServer` | string | no       | Commit server filter. One `ServerID` or several comma-separated (e.g. `commit-us-west,commit-eu-central`). Omit to query every configured commit server. |
| `commitGroup`  | string | no       | Commit group filter matching an entity's `commitGroup`, `serverId`, or `commitServer`; may be combined with `commitServer`. |

**Example request**

```bash
curl http://localhost:8080/api/v1/monitor
curl "http://localhost:8080/api/v1/monitor?commitServer=commit-eu-central"
```

**Example response** — `200 OK`

```json
[
  {
    "commitServer": "commit-us-west",
    "commitGroup": "commit-us-west",
    "serverId": "commit-us-west",
    "id": 22652,
    "status": "R",
    "user": "alice",
    "time": "0:02:41",
    "prog": "p4",
    "args": "submit -c 48233 //game/main/..."
  }
]
```

`MonitorProcess` fields (mirroring the real `p4 -ztag monitor show -a -l`
field set; `client`/`host` require `-e`, which this endpoint never passes):

| Field         | Type            | Description                                                        |
|---------------|-----------------|--------------------------------------------------------------------|
| `commitServer`| string          | Identifier of the commit server reporting the process.              |
| `commitGroup` | string          | Commit group (commit root `ServerID`) the commit server belongs to. |
| `serverId`    | string          | `ServerID` of the reporting commit server.                          |
| `id`          | integer         | Process identifier (PID) reported by `p4 monitor show`.              |
| `status`      | string          | Raw status character as reported by p4 (`R`, `I`, `B`, `T`, `P`, ...). |
| `user`        | string          | User who started the monitored process.                             |
| `time`        | string \| null  | Elapsed run time (`HH:MM:SS`); `null` only when `p4` omits it.      |
| `prog`        | string          | Program of the monitored process (`prog`, e.g. `p4`).                |
| `args`        | string \| null  | Command arguments reported by `-a`; `null` when the process has no arguments. |

---

## `GET /api/v1/upgrades`

Lists Perforce server upgrade steps (backed by the strictly read-only
`p4 -ztag upgrades`) across every configured commit server. The command never
triggers or mutates an upgrade; it only reports the status of each upgrade
step. Each step is attributed to the commit server that reported it, and each
server's steps keep the server's reported upgrade order (commit servers are
concatenated in configured order — unlike monitor PIDs, upgrade steps are
never re-sorted across servers).

`p4 upgrades` requires `super` access. Commit servers that refuse the command
are logged and skipped individually, so one restricted server never hides the
results of the others. The endpoint only fails with `502` when **every**
configured commit server failed — a healthy server reporting zero steps
returns `200 []`.

Like every other cached GET endpoint, responses carry `X-Cache`
(`HIT`/`MISS`/`BYPASS`) and `X-Cache-Backend` (`valkey`/`moka`) headers, and
`?refresh=true` bypasses the cache read while refreshing the entry.

**Query parameters**

| Parameter      | Type   | Required | Description                                                              |
|----------------|--------|----------|--------------------------------------------------------------------------|
| `commitServer` | string | no       | Commit server filter. One `ServerID` or several comma-separated (e.g. `commit-us-west,commit-eu-central`). Omit to query every configured commit server. |
| `commitGroup`  | string | no       | Commit group filter matching an entity's `commitGroup`, `serverId`, or `commitServer`; may be combined with `commitServer`. |
| `refresh`      | string | no       | `true`/`1`/`yes` bypasses the cache read and refreshes the entry.        |

**Example request**

```bash
curl http://localhost:8080/api/v1/upgrades
curl "http://localhost:8080/api/v1/upgrades?commitServer=commit-eu-central"
curl "http://localhost:8080/api/v1/upgrades?refresh=true"
```

**Example response** — `200 OK`

```json
[
  {
    "commitServer": "commit-us-west",
    "commitGroup": "commit-us-west",
    "serverId": "commit-us-west",
    "upgrade": "SplitInteg",
    "state": "completed",
    "began": 1798248565,
    "finished": 1798248565
  },
  {
    "commitServer": "commit-us-west",
    "commitGroup": "commit-us-west",
    "serverId": "commit-us-west",
    "upgrade": "DeprecatedUpgradeStep",
    "state": "completed",
    "began": null,
    "finished": null
  }
]
```

`UpgradeStep` fields (mirroring the real `p4 -ztag upgrades` field set):

| Field         | Type            | Description                                                        |
|---------------|-----------------|--------------------------------------------------------------------|
| `commitServer`| string          | Identifier of the commit server reporting the upgrade step.          |
| `commitGroup` | string          | Commit group (commit root `ServerID`) the commit server belongs to. |
| `serverId`    | string          | `ServerID` of the reporting commit server.                          |
| `upgrade`     | string          | Upgrade step name (`upgrade`, e.g. `SplitInteg`); not unique — deprecated placeholder steps repeat. |
| `state`       | string          | Raw state as reported by p4: `needed`, `pending`, `running`, `completed`, `isolated`, or `failed`. |
| `began`       | integer \| null | Unix epoch seconds when the step began (`began`); `null` when the step has not started (or ever ran, like deprecated placeholders). |
| `finished`    | integer \| null | Unix epoch seconds when the step finished (`finished`); `null` until the step completes. |

---

## Endpoint summary

| Method | Path                 | Description                                  |
|--------|----------------------|----------------------------------------------|
| GET    | `/api/v1/health`     | Service health, version, and active provider. |
| GET    | `/api/v1/topology`   | Server topology snapshot with summary and commit-server groups. |
| GET    | `/api/v1/depots`     | Depots across all commit servers, with `?commitServer=` filter. |
| GET    | `/api/v1/streams`    | Streams, with `?depot=` and `?commitServer=` filters. |
| GET    | `/api/v1/streamlog`  | Stream spec histories, with `?stream=` and `?commitServer=` filters. |
| GET    | `/api/v1/changes`    | Recent changelists, with `?limit=`, `?depot=`, and `?commitServer=` filters. |
| GET    | `/api/v1/triggers`   | Read-only triggers table, with `?commitServer=`, `?commitGroup=`, and `?refresh=` filters. |
| GET    | `/api/v1/license`    | Read-only merged license spec and usage per commit server, with `?commitServer=` filter. |
| GET    | `/api/v1/monitor`    | Monitored server processes (read-only `p4 monitor show`), with `?commitServer=` filter. |
| GET    | `/api/v1/upgrades`   | Server upgrade steps (read-only `p4 upgrades`), with `?commitServer=` and `?refresh=` support. |
