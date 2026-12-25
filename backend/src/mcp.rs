use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::api::{AppState, DEFAULT_CHANGES_LIMIT, MAX_CHANGES_LIMIT};
use crate::p4::P4Error;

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
                        "description": "Return the Perforce commit/edge/replica topology snapshot with replication lag, load, and health metrics, grouped by commit server for multi-commit environments.",
                        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
                    },
                    {
                        "name": "p4_list_depots",
                        "description": "List all Perforce depots with their type, mapping, description, and stream depth.",
                        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
                    },
                    {
                        "name": "p4_list_streams",
                        "description": "List Perforce streams, optionally filtered to a single depot.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "depot": {
                                    "type": "string",
                                    "description": "Optional depot name (e.g. \"game\" or \"//game\") to limit streams to that depot."
                                }
                            },
                            "additionalProperties": false
                        }
                    },
                    {
                        "name": "p4_list_changes",
                        "description": "List recent submitted and pending Perforce changelists with author, client, status, timestamp, and (multiline-safe) description.",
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
                "p4_list_depots" => match state.p4.list_depots().await {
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
                },
                "p4_list_streams" => {
                    let depot = req
                        .params
                        .get("arguments")
                        .and_then(|args| args.get("depot"))
                        .and_then(Value::as_str);
                    match state.p4.list_streams(depot).await {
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
                    // Enforce the advertised `"type": "string"` schema: a
                    // non-string `depot` must be rejected instead of silently
                    // coerced to `None` (which would skip the depot filter).
                    let depot = match args.and_then(|args| args.get("depot")) {
                        None => None,
                        Some(value) => match value.as_str() {
                            Some(depot) => Some(depot),
                            None => {
                                return Json(JsonRpcResponse::err(
                                    id,
                                    -32602,
                                    "Invalid params: 'depot' must be a string",
                                ))
                            }
                        },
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
                    match state.p4.list_changes(limit, depot).await {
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
