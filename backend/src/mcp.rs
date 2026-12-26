use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::api::{AppState, DEFAULT_CHANGES_LIMIT, MAX_CHANGES_LIMIT, MAX_OPENED_LIMIT};
use crate::p4::{normalize_commit_server_filters, validate_opened_file_filter, P4Client, P4Error};

/// Reads an optional string tool argument.
///
/// Enforces the advertised `"type": "string"` schema: a non-string value is
/// rejected with `Err(())` (mapped to JSON-RPC -32602) instead of being
/// silently coerced, which would drop the filter entirely.
fn string_argument<'a>(args: Option<&'a Value>, key: &str) -> Result<Option<&'a str>, ()> {
    match args.and_then(|args| args.get(key)) {
        None => Ok(None),
        Some(value) => value.as_str().map(Some).ok_or(()),
    }
}

/// Reads the optional comma-separated `commitServer` and `commitGroup` tool
/// arguments into one merged, normalized filter list.
///
/// Both arguments match an entity's `commitGroup`, `serverId`, or
/// `commitServer`; a non-string value for either is rejected with `Err(())`
/// (mapped to JSON-RPC -32602) instead of being silently coerced.
fn commit_server_argument(args: Option<&Value>) -> Result<Option<Vec<String>>, ()> {
    Ok(normalize_commit_server_filters(
        string_argument(args, "commitServer")?.map(str::trim),
        string_argument(args, "commitGroup")?.map(str::trim),
    ))
}

/// The shared `commitServer` input schema property advertised by every
/// Perforce list tool.
fn commit_server_schema() -> Value {
    json!({
        "type": "string",
        "description": "Optional commit server identifier(s) (e.g. \"commit-eu-central\" or \"commit-us-west,commit-eu-central\") to limit results to those commit servers. Matches an entity's commitServer, commitGroup, or serverId. Omit to query every configured commit server."
    })
}

/// The shared `commitGroup` input schema property advertised by every
/// Perforce list tool alongside `commitServer`.
fn commit_group_schema() -> Value {
    json!({
        "type": "string",
        "description": "Optional commit group identifier(s) (e.g. \"p4-commit-01\") to limit results to those commit groups. A commit group is rooted by one commit server's ServerID; entities match when their commitGroup, serverId, or commitServer equals one of the requested identifiers. May be combined with commitServer."
    })
}

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

impl JsonRpcResponse {
    fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(json!({ "code": code, "message": message.into() })),
        }
    }
}

pub async fn handle_mcp(
    State(state): State<AppState>,
    Json(req): Json<JsonRpcRequest>,
) -> Json<JsonRpcResponse> {
    let id = req.id.unwrap_or(Value::Null);
    if req.jsonrpc != "2.0" {
        return Json(JsonRpcResponse::err(id, -32600, "Invalid JSON-RPC version"));
    }

    match req.method.as_str() {
        "initialize" => Json(JsonRpcResponse::ok(
            id,
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "p4hub",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )),
        "tools/list" => Json(JsonRpcResponse::ok(
            id,
            json!({
                "tools": [
                    {
                        "name": "p4_get_health",
                        "description": "Return p4hub server health and active Perforce provider metadata.",
                        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
                    },
                    {
                        "name": "p4_get_topology",
                        "description": "Return the Perforce commit/edge/replica topology snapshot with replication lag, load, and health metrics, grouped by commit server for multi-commit environments. Every server carries its composite (commitGroup, serverId) identity: commitGroup is the commit root's ServerID (e.g. \"p4-commit-01\"), serverId is the server's own ServerID, so identical serverIds in different commit groups never collide.",
                        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
                    },
                    {
                        "name": "p4_list_depots",
                        "description": "List Perforce depots across every configured commit server, each attributed to the commit server it lives on, with its type, mapping, description, and stream depth.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_streams",
                        "description": "List Perforce streams across every configured commit server, optionally filtered to a single depot and/or commit server(s).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "depot": {
                                    "type": "string",
                                    "description": "Optional depot name (e.g. \"game\" or \"//game\") to limit streams to that depot."
                                },
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_changes",
                        "description": "List recent submitted and pending Perforce changelists across every configured commit server, merged newest-first, with commit server attribution, author, client, status, timestamp, and (multiline-safe) description.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "limit": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "description": "Maximum number of changelists to return (default 25, capped at 200)."
                                },
                                "depot": {
                                    "type": "string",
                                    "description": "Optional depot name (e.g. \"game\" or \"//game\") to limit changelists to that depot."
                                },
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_get_sizes",
                        "description": "Return read-only depot/path file counts and total sizes (`p4 -ztag sizes -s <path>`, defaulting to `//...`) across every configured commit server, with commit server attribution and per-server error isolation.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "path": {
                                    "type": "string",
                                    "description": "Optional Perforce depot/path spec (e.g. \"//...\" or \"//game/...\" or \"game\"). Defaults to \"//...\"."
                                },
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_get_triggers",
                        "description": "List the read-only Perforce triggers table across every configured commit server (via `p4 -ztag triggers -o`, never mutating), each trigger attributed to the commit server it lives on, with its name, type, path, command, and table index. Entries are preserved in table order; a trigger name may repeat across multiple path mappings.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_get_protect",
                        "description": "Return the read-only Perforce protections table (p4 -ztag protect -o) across every configured commit server, with commit server attribution and parsed protection entries.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_get_license",
                        "description": "Read Perforce license details across every configured commit server as one merged entry per server, combining the license spec (p4 -ztag license -o: license, licenseExpires, supportExpires, customer, application, ipAddress, platform, users, clients, files, capabilities) with server usage/limit detail (p4 -ztag license -u: isLicensed, userCount/userLimit, clientCount/clientLimit, fileCount/fileLimit, repoCount/repoLimit, licenseTimeRemaining). Each entry is attributed to its commit server via commitServer, commitGroup, and serverId. Strictly read-only. An unlicensed server still reports its license -u usage; only a server where both probes fail (e.g. the user lacks super/admin permission) is skipped instead of failing the whole fan-out.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_monitor",
                        "description": "List currently monitored Perforce server processes (read-only p4 monitor show) across every configured commit server, merged newest-first, with commit server attribution, process id (PID), status, user, elapsed time, program, and command arguments. May require super or admin privileges on the commit servers.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_upgrades",
                        "description": "List Perforce server upgrade steps (strictly read-only p4 upgrades) across every configured commit server, each attributed to the commit server that reported it, with upgrade step name, state (needed, pending, running, completed, isolated, or failed), and the optional began/finished unix epoch timestamps servers only report for steps that started or completed. Requires super access on the commit servers; a server that refuses the command is skipped instead of failing the whole fan-out.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_users",
                        "description": "List Perforce users across every configured commit server, each attributed to the commit server that reported it, with name, email, full name, last update/access timestamps, access count, user type, and authentication method.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_clients",
                        "description": "List Perforce client workspaces across every configured commit server (strictly read-only p4 clients query), each attributed to the commit server that reported it, with workspace name, owner, host, root, spec-feed stream, spec options, submit options, line-end type, optional client type/stream-at-change/backup/client-bound ServerID, last update/access timestamps, and (multiline-safe) description.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_groups",
                        "description": "List Perforce groups across every configured commit server, each attributed to the commit server that reported it, with the group name, per-group limits (max results, max scan rows, max lock time, max open files, and optional max memory), timeouts, the isSubGroup/isOwner/isUser role flags, and the optional user tag some servers report.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_opened",
                        "description": "List files currently opened in client workspaces across every configured commit server (strictly read-only p4 opened -a query), each attributed to the commit server that reported it, with the changelist (default or numbered), client, user, optional host, depot file, raw action, multiline-safe changelist description, and optional head revision/action/time fields.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "path": {
                                    "type": "string",
                                    "description": "Optional Perforce file spec filter matched as a case-insensitive depot-path prefix, e.g. \"//game/main/...\" or \"//game/main/Source/Player.cpp\". Must start with // and contain only path characters. Omit to list opens across every depot."
                                },
                                "user": {
                                    "type": "string",
                                    "description": "Optional user filter (case-insensitive exact match), e.g. \"alice\". Omit to list opens by every user."
                                },
                                "max": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "description": "Maximum number of opened files to return after the cross-server merge (capped at 1000). Omit for the full merged list."
                                },
                                "commitServer": commit_server_schema(),
                                "commitGroup": commit_group_schema()
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_set_commit_group",
                        "description": "Relabel a commit server's commitGroup display name by persisting the p4hub.commitGroup Perforce property via `p4 property -a` and invalidating cached views.",
                        "inputSchema": {
                            "type": "object",
                            "required": ["serverId", "newCommitGroup"],
                            "properties": {
                                "serverId": {
                                    "type": "string",
                                    "description": "ServerID of the commit server to relabel."
                                },
                                "currentCommitGroup": {
                                    "type": "string",
                                    "description": "Optional current commitGroup label for context."
                                },
                                "newCommitGroup": {
                                    "type": "string",
                                    "description": "New commitGroup display label (1-64 chars, letters/digits/'-'/'_'/'.', no leading '-' or '..')."
                                }
                            },
                            "additionalProperties": false
                        }
                    }
                ]
            }),
        )),
        "tools/call" => {
            let name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
            match name {
                "p4_get_health" => {
                    let payload = json!({
                        "status": "ok",
                        "version": env!("CARGO_PKG_VERSION"),
                        "provider": state.p4.provider_name()
                    });
                    Json(JsonRpcResponse::ok(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": payload.to_string() }]
                        }),
                    ))
                }
                "p4_get_topology" => match state.p4.get_topology().await {
                    Ok(snapshot) => {
                        let text = serde_json::to_string_pretty(&snapshot).unwrap_or_default();
                        Json(JsonRpcResponse::ok(
                            id,
                            json!({
                                "content": [{ "type": "text", "text": text }]
                            }),
                        ))
                    }
                    Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                },
                "p4_list_depots" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_depots(commit_servers.as_deref()).await {
                        Ok(depots) => {
                            let text = serde_json::to_string_pretty(&depots).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_list_streams" => {
                    let args = req.params.get("arguments");
                    let depot = match string_argument(args, "depot") {
                        Ok(depot) => depot,
                        Err(()) => {
                            return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'depot' must be a string",
                            ))
                        }
                    };
                    let commit_servers =
                        match commit_server_argument(args) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state
                        .p4
                        .list_streams(depot, commit_servers.as_deref())
                        .await
                    {
                        Ok(streams) => {
                            let text = serde_json::to_string_pretty(&streams).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_list_changes" => {
                    let args = req.params.get("arguments");
                    // Enforce the advertised schema: a non-string `depot`,
                    // `commitServer`, or `commitGroup` must be rejected
                    // instead of silently coerced to `None` (which would
                    // skip the filter).
                    let depot = match string_argument(args, "depot") {
                        Ok(depot) => depot,
                        Err(()) => {
                            return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'depot' must be a string",
                            ))
                        }
                    };
                    let commit_servers =
                        match commit_server_argument(args) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    // Enforce the advertised `minimum: 1` schema and reject
                    // non-integer values instead of silently defaulting: `p4
                    // changes -m` requires a positive integer. Clamp on `u64`
                    // first so oversized values are capped identically on 32
                    // and 64-bit targets.
                    let limit = match args.and_then(|args| args.get("limit")) {
                        None => DEFAULT_CHANGES_LIMIT,
                        Some(value) => match value.as_u64() {
                            Some(limit) if limit >= 1 => {
                                limit.min(MAX_CHANGES_LIMIT as u64) as usize
                            }
                            _ => {
                                return Json(JsonRpcResponse::err(
                                    id,
                                    -32602,
                                    "Invalid params: 'limit' must be an integer >= 1",
                                ))
                            }
                        },
                    };
                    match state
                        .p4
                        .list_changes(limit, depot, commit_servers.as_deref())
                        .await
                    {
                        Ok(changes) => {
                            let text = serde_json::to_string_pretty(&changes).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(
                            id,
                            match err {
                                // Invalid arguments are client errors, not p4 faults.
                                P4Error::InvalidInput(_) => -32602,
                                _ => -32000,
                            },
                            err.to_string(),
                        )),
                    }
                }
                "p4_get_sizes" => {
                    let args = req.params.get("arguments");
                    let path = match string_argument(args, "path") {
                        Ok(path) => path,
                        Err(()) => {
                            return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'path' must be a string",
                            ))
                        }
                    };
                    let commit_servers =
                        match commit_server_argument(args) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_sizes(path, commit_servers.as_deref()).await {
                        Ok(sizes) => {
                            let text = serde_json::to_string_pretty(&sizes).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(
                            id,
                            match err {
                                // Invalid arguments are client errors, not p4 faults.
                                P4Error::InvalidInput(_) => -32602,
                                _ => -32000,
                            },
                            err.to_string(),
                        )),
                    }
                }
                "p4_get_triggers" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_triggers(commit_servers.as_deref()).await {
                        Ok(triggers) => {
                            let text = serde_json::to_string_pretty(&triggers).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_get_protect" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.get_protect(commit_servers.as_deref()).await {
                        Ok(tables) => {
                            let text = serde_json::to_string_pretty(&tables).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_get_license" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_licenses(commit_servers.as_deref()).await {
                        Ok(licenses) => {
                            let text = serde_json::to_string_pretty(&licenses).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_list_monitor" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_monitor(commit_servers.as_deref()).await {
                        Ok(monitors) => {
                            let text = serde_json::to_string_pretty(&monitors).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_list_upgrades" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_upgrades(commit_servers.as_deref()).await {
                        Ok(upgrades) => {
                            let text = serde_json::to_string_pretty(&upgrades).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_list_users" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_users(commit_servers.as_deref()).await {
                        Ok(users) => {
                            let text = serde_json::to_string_pretty(&users).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_list_clients" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_clients(commit_servers.as_deref()).await {
                        Ok(clients) => {
                            let text = serde_json::to_string_pretty(&clients).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_list_groups" => {
                    let commit_servers =
                        match commit_server_argument(req.params.get("arguments")) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    match state.p4.list_groups(commit_servers.as_deref()).await {
                        Ok(groups) => {
                            let text = serde_json::to_string_pretty(&groups).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(id, -32000, err.to_string())),
                    }
                }
                "p4_list_opened" => {
                    let args = req.params.get("arguments");
                    // Enforce the advertised schema: a non-string `path`,
                    // `user`, `commitServer`, or `commitGroup` must be
                    // rejected instead of silently coerced to `None` (which
                    // would skip the filter).
                    let path = match string_argument(args, "path") {
                        Ok(path) => path,
                        Err(()) => {
                            return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'path' must be a string",
                            ))
                        }
                    };
                    let user = match string_argument(args, "user") {
                        Ok(user) => user,
                        Err(()) => {
                            return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'user' must be a string",
                            ))
                        }
                    };
                    let commit_servers =
                        match commit_server_argument(args) {
                            Ok(commit_servers) => commit_servers,
                            Err(()) => return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'commitServer' or 'commitGroup' must be a string",
                            )),
                        };
                    // Validate the file spec like the REST handler so a
                    // malformed filter is a client error (-32602), never a
                    // p4 fault.
                    let path = match path.map(str::trim).filter(|path| !path.is_empty()) {
                        Some(raw) => match validate_opened_file_filter(raw) {
                            Ok(valid) => Some(valid),
                            Err(err) => {
                                return Json(JsonRpcResponse::err(id, -32602, err.to_string()))
                            }
                        },
                        None => None,
                    };
                    // Enforce the advertised `minimum: 1` schema and reject
                    // non-integer values instead of silently defaulting.
                    // Clamp on `u64` first so oversized values are capped
                    // identically on 32- and 64-bit targets.
                    let max = match args.and_then(|args| args.get("max")) {
                        None => None,
                        Some(value) => match value.as_u64() {
                            Some(max) if max >= 1 => {
                                Some(max.min(MAX_OPENED_LIMIT as u64) as usize)
                            }
                            _ => {
                                return Json(JsonRpcResponse::err(
                                    id,
                                    -32602,
                                    "Invalid params: 'max' must be an integer >= 1",
                                ))
                            }
                        },
                    };
                    match state
                        .p4
                        .list_opened(path.as_deref(), user, max, commit_servers.as_deref())
                        .await
                    {
                        Ok(opened) => {
                            let text = serde_json::to_string_pretty(&opened).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => Json(JsonRpcResponse::err(
                            id,
                            match err {
                                // Invalid arguments are client errors, not p4 faults.
                                P4Error::InvalidInput(_) => -32602,
                                _ => -32000,
                            },
                            err.to_string(),
                        )),
                    }
                }
                "p4_set_commit_group" => {
                    let args = req.params.get("arguments");
                    let server_id = match string_argument(args, "serverId") {
                        Ok(Some(value)) if !value.trim().is_empty() => value.trim(),
                        _ => {
                            return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'serverId' must be a non-empty string",
                            ))
                        }
                    };
                    let current_commit_group = match string_argument(args, "currentCommitGroup") {
                        Ok(value) => value,
                        Err(()) => {
                            return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'currentCommitGroup' must be a string",
                            ))
                        }
                    };
                    let new_commit_group = match string_argument(args, "newCommitGroup") {
                        Ok(Some(value)) => value,
                        _ => {
                            return Json(JsonRpcResponse::err(
                                id,
                                -32602,
                                "Invalid params: 'newCommitGroup' must be a string",
                            ))
                        }
                    };
                    match state
                        .p4
                        .set_commit_group_and_invalidate(
                            server_id,
                            current_commit_group,
                            new_commit_group,
                        )
                        .await
                    {
                        Ok(result) => {
                            let text = serde_json::to_string_pretty(&result).unwrap_or_default();
                            Json(JsonRpcResponse::ok(
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": text }]
                                }),
                            ))
                        }
                        Err(err) => {
                            let code = match err {
                                P4Error::InvalidInput(_) => -32602,
                                P4Error::PermissionDenied(_) => -32003,
                                _ => -32000,
                            };
                            Json(JsonRpcResponse::err(id, code, err.to_string()))
                        }
                    }
                }
                other => Json(JsonRpcResponse::err(
                    id,
                    -32601,
                    format!("Unknown MCP tool: {other}"),
                )),
            }
        }
        other => Json(JsonRpcResponse::err(
            id,
            -32601,
            format!("Unsupported MCP method: {other}"),
        )),
    }
}
