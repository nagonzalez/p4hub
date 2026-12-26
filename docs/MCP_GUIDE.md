# p4hub MCP Guide

This guide documents `p4hub`'s Model Context Protocol (MCP) surface: the JSON-RPC 2.0 endpoint, the read-only tools it exposes, example requests, and client setup notes.

- **Endpoint:** `POST /mcp`
- **Protocol version:** `2024-11-05`
- **Transport:** HTTP POST with a JSON body (Content-Type: `application/json`)
- **Server name reported to clients:** `p4hub`

By default the service listens on `http://localhost:3001`, so the MCP endpoint is typically `http://localhost:3001/mcp`. Override the port with the `P4HUB_PORT` environment variable.

## Error model

All responses are JSON-RPC 2.0 envelopes. On failure, `error` is populated with a numeric `code` and a human-readable `message`:

| Code | Meaning |
| --- | --- |
| `-32600` | Invalid JSON-RPC version (request `jsonrpc` field is not `"2.0"`) |
| `-32601` | Unsupported method or unknown tool name |
| `-32000` | Backend error (e.g. the `p4` CLI execution failed) |

## Methods

### `initialize`

MCP handshake. Returns protocol version, capabilities, and server info.

```json
{
  "protocolVersion": "2024-11-05",
  "capabilities": { "tools": {} },
  "serverInfo": { "name": "p4hub", "version": "<package version>" }
}
```

### `tools/list`

Returns the full tool manifest with JSON input schemas. See the tools section below for the list of tools.

### `tools/call`

Invokes a tool. Parameters follow the standard MCP shape:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": { "name": "<tool name>", "arguments": { } }
}
```

Tool results are returned as MCP content blocks: `result.content` is an array with a single `{ "type": "text", "text": "..." }` entry, where `text` is a pretty-printed JSON payload.

## Tools

All p4hub tools are **read-only**; they never mutate Perforce state.

### `p4_get_health`

Return p4hub server health and the active Perforce provider metadata.

- **Input schema:** no properties (`additionalProperties: false`)
- **Output:** JSON object with `status` (always `"ok"` when p4hub is serving), `version`, and `provider` (`"mock"` or `"cli"`).

### `p4_get_topology`

Return the Perforce commit/edge/replica topology snapshot with replication lag, load, and health metrics, grouped by commit server for multi-commit environments.

- **Input schema:** no properties (`additionalProperties: false`)
- **Output:** JSON object containing:
  - `provider` — active Perforce provider name (`"mock"` or `"cli"`).
  - `summary` — aggregate metrics (`totalServers`, `commitServerCount`, `healthyServers`, `degradedServers`, `offlineServers`, `totalActiveUsers`, `totalActiveCommands`, `maxReplicationLagMs`).
  - `servers` — flat list of all server nodes.
  - `groups` — one entry per commit server, each with the `commitServer` node, its `members` (edge/forwarding/build replicas), and `memberCount`.
  - Each `ServerNode` includes `id`, `name`, `role` (`commit-server` | `edge-server` | `forwarding-replica` | `build-replica`), `region`, `address`, `version`, `status` (`healthy` | `degraded` | `offline`), `parentId`, `replicationLagMs`, `activeUsers`, `activeCommands`, `uptimeSeconds`, `cpuPercent`, and `memoryPercent`.

The list tools (`p4_list_depots`, `p4_list_streams`, `p4_list_changes`,
`p4_list_monitor`, and `p4_get_triggers`) query **every configured commit
server** and attribute each returned entity to the commit server it came
from via `commitServer`, `commitGroup`, and `serverId`. Each tool also
accepts an optional `commitServer` argument (one `ServerID` or several
comma-separated) and an optional `commitGroup` argument (commit root
`ServerID`) to narrow the fan-out to specific commit servers.


### `p4_list_depots`

List Perforce depots across every configured commit server, with their commit
server, type, mapping, description, and stream depth.

- **Input schema:**

  | Argument | Type | Required | Description |
  | --- | --- | --- | --- |
  | `commitServer` | string | no | Optional commit server identifier(s) (e.g. `"commit-eu-central"` or `"commit-us-west,commit-eu-central"`) to limit depots to those commit servers. |

- **Output:** JSON array of depots, each with `commitServer`, `name` (e.g. `//game`), `depotType`, `map`, `description`, and `streamDepth` (stream-type depots only; `null` otherwise).

### `p4_list_streams`

List Perforce streams across every configured commit server, optionally filtered
to a single depot and/or commit server(s).

- **Input schema:**

  | Argument | Type | Required | Description |
  | --- | --- | --- | --- |
  | `depot` | string | no | Optional depot name (e.g. `"game"` or `"//game"`) to limit streams to that depot. |
  | `commitServer` | string | no | Optional commit server identifier(s) (comma-separated for several) to limit streams to those commit servers. |

- **Output:** JSON array of streams, each with `commitServer`, `stream` (e.g. `//game/main`), `name`, `depot`, `streamType`, `parent` (`null` for root streams), `owner`, and `description`.

### `p4_list_changes`

List recent submitted and pending Perforce changelists across every configured
commit server with commit server attribution, author, client, status, timestamp,
and description. Changelists are merged newest-first (by time, then change
number) across commit servers before `limit` is applied.

- **Input schema:**

  | Argument | Type | Required | Description |
  | --- | --- | --- | --- |
  | `limit` | integer | no | Maximum number of changelists to return (default `25`, capped at `200`). |
  | `depot` | string | no | Optional depot name (e.g. `"game"` or `"//game"`) to limit changelists to that depot. |
  | `commitServer` | string | no | Optional commit server identifier(s) (comma-separated for several) to limit changelists to those commit servers. |

- **Output:** JSON array of changelists, each with `commitServer`, `change`, `time` (unix epoch seconds; `null` only when `p4` omits the field), `user`, `client`, `status`, `changeType` (`null` when not reported), `path` (`null` when not reported), and `description` (multiline-safe).

### `p4_get_triggers`

List the read-only Perforce triggers table across every configured commit
server (via `p4 -ztag triggers -o`, never mutating), each trigger attributed
to the commit server it lives on. Entries are returned in table order, one per
`TriggersN` line of the spec; a trigger name may repeat across multiple path
mappings and every entry is preserved. A commit server that rejects the
privileged `triggers` command is skipped gracefully so the remaining commit
servers still report their triggers.


- **Input schema:**

  | Argument | Type | Required | Description |
  | --- | --- | --- | --- |
  | `commitServer` | string | no | Optional commit server identifier(s) (comma-separated for several) to limit triggers to those commit servers. |
  | `commitGroup` | string | no | Optional commit group (commit root `ServerID`) to limit triggers to that commit group. |

- **Output:** JSON array of triggers, each with `commitServer`, `commitGroup`, `serverId`, `index` (position in the commit server's triggers table), `name`, `triggerType` (e.g. `change-commit`, `change-content`, `form-in`, `spec-init`), `path`, `command` (empty when the entry carries no command), and `raw` (the original `TriggersN` spec line).

Non-string `depot`, `commitServer`, or `commitGroup` arguments are rejected
with JSON-RPC error `-32602` (invalid params).

### `p4_list_monitor`

List monitored Perforce server processes (strictly read-only
`p4 -ztag monitor show -a -l`) across every configured commit server with
commit server attribution, process id (PID), status, user, elapsed time,
program, and command arguments. Processes are merged newest-first (by PID,
with a deterministic commit-server tie-break) across commit servers. Commit
servers that refuse `p4 monitor show` (e.g. without `super` or `admin`
privileges) are skipped individually so the other servers' results survive;
the tool only fails when every configured commit server failed (a healthy
server reporting zero processes returns an empty list).


- **Input schema:**

  | Argument | Type | Required | Description |
  | --- | --- | --- | --- |
  | `commitServer` | string | no | Optional commit server identifier(s) (comma-separated for several) to limit processes to those commit servers. |
  | `commitGroup` | string | no | Optional commit group identifier(s) (comma-separated for several) matching an entity's `commitGroup`, `serverId`, or `commitServer`; may be combined with `commitServer`. |

- **Output:** JSON array of monitor processes, each with `commitServer`, `commitGroup` (commit root `ServerID`), `serverId` (the reporting commit server's `ServerID`), `id` (process identifier / PID reported by `p4 monitor show`), `status` (raw status character: `R`, `I`, `B`, `T`, `P`, ...), `user`, `time` (elapsed `HH:MM:SS` duration; `null` when not reported), `prog` (program, e.g. `p4`), and `args` (command arguments reported by `-a`; `null` when the process has no arguments). Fields like `client`/`host` require `p4 monitor show -e`, which this endpoint never passes.

Non-string `depot` or `commitServer` arguments are rejected with JSON-RPC error
`-32602` (invalid params).

### `p4_list_opened`

List files currently opened in client workspaces (strictly read-only
`p4 -ztag opened -a`; the tool never invokes interactive or mutating flags)
across every configured commit server with commit server attribution, the
changelist holding the open (`default` or numbered), client, user, optional
host, depot file, raw action, multiline-safe changelist description, and the
optional head revision/action/time fields. A commit server that denies
`p4 opened -a` (protected installations restrict it to `super`/`admin` users)
is skipped individually so the other servers' opens survive; the tool only
fails when every configured commit server failed (a healthy server reporting
zero opens returns an empty list).

- **Input schema:**

  | Argument | Type | Required | Description |
  | --- | --- | --- | --- |
  | `path` | string | no | Optional Perforce file spec filter (e.g. `"//game/main/..."`), matched as a case-insensitive depot-path prefix. Must start with `//` and contain only path characters. |
  | `user` | string | no | Optional user filter (case-insensitive exact match), e.g. `"alice"`. |
  | `max` | integer | no | Optional maximum number of opened files after the cross-server merge (minimum `1`, capped at `1000`). Omit for the full merged list. |
  | `commitServer` | string | no | Optional commit server identifier(s) (comma-separated for several) to limit opens to those commit servers. |
  | `commitGroup` | string | no | Optional commit group identifier(s) (comma-separated for several) matching an entity's `commitGroup`, `serverId`, or `commitServer`; may be combined with `commitServer`. |

- **Output:** JSON array of opened files, each with `commitServer`, `commitGroup` (commit root `ServerID`), `serverId` (the reporting commit server's `ServerID`), `change` (`default` or the numbered changelist), `client`, `user`, `host` (`null` when not reported), `depotFile`, `action` (raw p4 action: `add`, `edit`, `delete`, `branch`, `move/add`, `integrate`, ...), `description` (multiline-safe; `null` for the default changelist), `headRev` (`null` when the file has no head revision), `headAction` (`null` when not reported), and `headTime` (unix epoch seconds; `null` when not reported).

Non-string `path`, `user`, `commitServer`, or `commitGroup` arguments, an
invalid `path` file spec, or a `max` below `1` are rejected with JSON-RPC
error `-32602` (invalid params).

### `p4_list_upgrades`

List Perforce server upgrade steps (strictly read-only
`p4 -ztag upgrades`) across every configured commit server with commit server
attribution, upgrade step name, state, and the optional `began`/`finished`
unix epoch timestamps servers only report for steps that started or
completed. The command never triggers or mutates an upgrade; it only reports
upgrade step status. Each server's steps keep the server's reported upgrade
order across commit servers. `p4 upgrades` requires `super` access: commit
servers that refuse it are skipped individually so the other servers'
results survive; the tool only fails when every configured commit server
failed (a healthy server reporting zero steps returns an empty list).

- **Input schema:**

  | Argument | Type | Required | Description |
  | --- | --- | --- | --- |
  | `commitServer` | string | no | Optional commit server identifier(s) (comma-separated for several) to limit upgrade steps to those commit servers. |
  | `commitGroup` | string | no | Optional commit group identifier(s) (comma-separated for several) matching an entity's `commitGroup`, `serverId`, or `commitServer`; may be combined with `commitServer`. |

- **Output:** JSON array of upgrade steps, each with `commitServer`, `commitGroup` (commit root `ServerID`), `serverId` (the reporting commit server's `ServerID`), `upgrade` (step name, e.g. `SplitInteg`; not unique — deprecated placeholder steps repeat), `state` (raw state as reported by p4: `needed`, `pending`, `running`, `completed`, `isolated`, or `failed`), `began` (unix epoch seconds when the step began; `null` when the step has not started or ever ran), and `finished` (unix epoch seconds when the step finished; `null` until the step completes).

Non-string `commitServer` or `commitGroup` arguments are rejected with JSON-RPC
error `-32602` (invalid params).

### `p4_get_license`

Read Perforce license details across every configured commit server as one
merged entry per server, combining the license spec (`p4 -ztag license -o`:
license name, expirations, customer, application, IP address, platform, and
capabilities) with server usage/limit detail (`p4 -ztag license -u`:
`isLicensed`, user/client/file/repository counts and limits, and license time
remaining). Strictly read-only. Each entry is attributed to its commit server
via `commitServer`, `commitGroup`, and `serverId`. An **unlicensed** server
still reports its `license -u` usage; only a server where both probes fail
(e.g. the user lacks `super`/`admin` permission for `p4 license`) is skipped
instead of failing the whole fan-out.

- **Input schema:**

  | Argument | Type | Required | Description |
  | --- | --- | --- | --- |
  | `commitServer` | string | no | Optional commit server identifier(s) (comma-separated for several) to limit license entries to those commit servers. |
  | `commitGroup` | string | no | Optional commit group identifier(s) to limit entries to those commit groups; may be combined with `commitServer`. |

- **Output:** JSON array of license entries — one merged entry per commit server. Each entry carries the composite identity `commitServer`, `commitGroup`, and `serverId`, plus spec fields from `p4 -ztag license -o` (`license`, `licenseExpires`, `supportExpires`, `customer`, `application`, `ipAddress`, `platform`, `users`, `clients`, `files`, `capabilities`) and usage fields from `p4 -ztag license -u` (`isLicensed`, `userCount` / `userLimit`, `clientCount` / `clientLimit`, `fileCount` / `fileLimit`, `repoCount` / `repoLimit`, `licenseTimeRemaining`). Fields are `null` (or an empty `capabilities` array) when p4 does not report them — for example, an unlicensed server has `license: null` but still populates its usage fields.

Non-string `commitServer` or `commitGroup` arguments are rejected with JSON-RPC
error `-32602` (invalid params).

## Example `curl` requests

Replace `localhost:3001` with your p4hub host/port if different.

### Initialize

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "initialize",
    "params": {}
  }'
```

### List tools

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 2,
    "method": "tools/list",
    "params": {}
  }'
```

### Call `p4_get_health`

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 3,
    "method": "tools/call",
    "params": { "name": "p4_get_health", "arguments": {} }
  }'
```

### Call `p4_get_topology`

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 4,
    "method": "tools/call",
    "params": { "name": "p4_get_topology", "arguments": {} }
  }'
```

### Call `p4_list_depots`

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 5,
    "method": "tools/call",
    "params": { "name": "p4_list_depots", "arguments": {} }
  }'
```

### Call `p4_list_streams` (all streams)

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 6,
    "method": "tools/call",
    "params": { "name": "p4_list_streams", "arguments": {} }
  }'
```

### Call `p4_list_depots` (filtered by commit server)

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 5,
    "method": "tools/call",
    "params": {
      "name": "p4_list_depots",
      "arguments": { "commitServer": "commit-eu-central" }
    }
  }'
```

### Call `p4_list_streams` (filtered by depot)

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 7,
    "method": "tools/call",
    "params": { "name": "p4_list_streams", "arguments": { "depot": "game" } }
  }'
```

### Call `p4_list_changes` (filtered by commit server)

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 9,
    "method": "tools/call",
    "params": {
      "name": "p4_list_changes",
      "arguments": { "limit": 10, "commitServer": "commit-us-west,commit-eu-central" }
    }
  }'
```

### Call `p4_list_changes`

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 8,
    "method": "tools/call",
    "params": { "name": "p4_list_changes", "arguments": { "limit": 10, "depot": "game" } }
  }'
```

### Call `p4_list_opened` (filtered by file spec and user)

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 9,
    "method": "tools/call",
    "params": {
      "name": "p4_list_opened",
      "arguments": { "path": "//game/main/...", "user": "alice" }
    }
  }'
```

### Call `p4_get_triggers`

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 10,
    "method": "tools/call",
    "params": {
      "name": "p4_get_triggers",
      "arguments": { "commitServer": "commit-us-west" }
    }
  }'
```

### Call `p4_get_license` (filtered by commit server)

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 11,
    "method": "tools/call",
    "params": {
      "name": "p4_get_license",
      "arguments": { "commitServer": "commit-eu-central" }
    }
  }'
```

### Call `p4_get_license`

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 12,
    "method": "tools/call",
    "params": { "name": "p4_get_license", "arguments": {} }
  }'
```

### Call `p4_list_monitor` (filtered by commit server)

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 13,
    "method": "tools/call",
    "params": {
      "name": "p4_list_monitor",
      "arguments": { "commitServer": "commit-us-west" }
    }
  }'
```

### Call `p4_list_upgrades`

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 13,
    "method": "tools/call",
    "params": { "name": "p4_list_upgrades", "arguments": {} }
  }'
```

### Call `p4_list_upgrades` (filtered by commit server)

```bash
curl -s http://localhost:3001/mcp \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 14,
    "method": "tools/call",
    "params": {
      "name": "p4_list_upgrades",
      "arguments": { "commitServer": "commit-eu-central" }
    }
  }'
```


## Client setup notes

### Pointing an MCP client at p4hub

The endpoint is a plain HTTP JSON-RPC route (`POST /mcp`) — not a stdio transport. Configure MCP clients that support remote HTTP servers with:

- **URL:** `http://<p4hub-host>:3001/mcp`
- **Transport:** streamable HTTP / JSON-RPC over HTTP POST
- **Auth:** none by default; put p4hub behind your LAN/VPC boundaries or a reverse proxy that adds authentication if needed.

Example client configuration (generic MCP JSON config):

```json
{
  "mcpServers": {
    "p4hub": {
      "url": "http://localhost:3001/mcp"
    }
  }
}
```

For clients that expect a stdio-to-HTTP bridge, wrap the endpoint with a local proxy such as `mcp-proxy` (e.g. `mcp-proxy --port 8100 http://localhost:3001/mcp`) and register that instead.

### Behavior notes

- **Provider selection:** MCP tools read through the same `P4Client` as the REST API. Set `P4HUB_PROVIDER=mock` (default) for a realistic fixture-based provider, or `P4HUB_PROVIDER=cli` to run the official `p4 -ztag` CLI against a live Helix Core server (`P4PORT`, `P4USER`, etc.).
- **CORS:** the server applies a permissive CORS layer; restrict exposure at the network/proxy layer in production.
- **Notifications:** requests without an `id` are still answered with `"id": null`; only request/response calls are supported (no server-initiated notifications).
- **Read-only guarantee:** no tool performs write operations against Perforce; submit, change, and revision mutations are not exposed via MCP.
