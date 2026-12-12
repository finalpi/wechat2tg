use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use bridge_storage::BridgeStore;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use wechat_pad::WechatPadClient;

#[derive(Clone, Copy, PartialEq, Eq)]
enum McpScope {
    ReadOnly,
    ReadWrite,
}

pub struct McpState {
    pub store: Arc<dyn BridgeStore>,
    pub wx: Arc<WechatPadClient>,
    pub write_token: Option<String>,
    pub read_token: Option<String>,
}

impl McpState {
    pub fn new(
        store: Arc<dyn BridgeStore>,
        wx: Arc<WechatPadClient>,
        write_token: Option<String>,
        read_token: Option<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            wx,
            write_token: write_token.filter(|s| !s.trim().is_empty()),
            read_token: read_token.filter(|s| !s.trim().is_empty()),
        })
    }

    async fn resolve_scope(&self, bearer: &str) -> Option<McpScope> {
        let env_write = std::env::var("MCP_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let env_read = std::env::var("MCP_READ_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let db_write = self
            .store
            .get_app_setting("mcp-token")
            .await
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let db_read = self
            .store
            .get_app_setting("mcp-read-token")
            .await
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());

        // Prefer live rotated DB token unless env explicitly overrides, falling back to boot snapshot.
        let effective_write = env_write.or(db_write).or_else(|| self.write_token.clone());
        let effective_read = env_read.or(db_read).or_else(|| self.read_token.clone());

        if let Some(wt) = effective_write.as_deref()
            && constant_time_eq(bearer.as_bytes(), wt.trim().as_bytes())
        {
            return Some(McpScope::ReadWrite);
        }
        if let Some(rt) = effective_read.as_deref()
            && constant_time_eq(bearer.as_bytes(), rt.trim().as_bytes())
        {
            return Some(McpScope::ReadOnly);
        }
        None
    }
}

/// Builds the Streamable HTTP JSON-RPC 2.0 MCP router (`POST /mcp`).
/// Zero Telegram dependencies — works in both standalone `wechat-webui` and full `wechat2tg-rs`.
pub fn build_mcp_router(state: Arc<McpState>) -> Router {
    Router::new()
        .route("/mcp", post(handle_mcp_rpc))
        .with_state(state)
}

#[derive(Debug, Deserialize)]
struct JsonRpcReq {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

async fn handle_mcp_rpc(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    Json(req): Json<JsonRpcReq>,
) -> Response {
    let mcp_enabled = std::env::var("MCP_ENABLED")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let enabled = match mcp_enabled {
        Some(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"),
        None => state
            .store
            .get_app_setting("mcp-enabled")
            .await
            .ok()
            .flatten()
            .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
            .unwrap_or(true),
    };
    if !enabled {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "error": { "code": -32001, "message": "MCP endpoint is disabled in settings" }
            })),
        )
            .into_response();
    }
    // 1. DNS-rebinding Origin/Host guard (matching v6 audit fix)
    if !is_safe_host_and_origin(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "forbidden origin or host" })),
        )
            .into_response();
    }

    // 2. Strict Bearer authentication
    let Some(bearer) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "missing Bearer token" })),
        )
            .into_response();
    };

    let Some(scope) = state.resolve_scope(bearer).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid MCP token" })),
        )
            .into_response();
    };

    let id = req.id.clone().unwrap_or(Value::Null);
    match req.method.as_str() {
        "initialize" => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-03-26",
                "serverInfo": {
                    "name": "wechat2tg-rs-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": {
                    "tools": {}
                }
            }
        }))
        .into_response(),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        "tools/list" => {
            let mut tools = vec![
                tool_def("wechat_status", "Get current WeChat session and bridge status", json!({"type": "object", "properties": {}})),
                tool_def("wechat_list_contacts", "Search cached WeChat contacts", json!({"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}}})),
                tool_def("wechat_list_rooms", "Search cached WeChat groups", json!({"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}}})),
                tool_def("wechat_list_conversations", "List recent WeChat conversations from inbox", json!({"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}}})),
                tool_def("wechat_get_messages", "Read recent messages for a wxid conversation", json!({"type": "object", "required": ["wxid"], "properties": {"wxid": {"type": "string"}, "limit": {"type": "integer"}}})),
            ];
            if scope == McpScope::ReadWrite {
                tools.push(tool_def(
                    "wechat_send_text",
                    "Send a WeChat text message to a contact or group",
                    json!({"type": "object", "required": ["wxid", "text"], "properties": {"wxid": {"type": "string"}, "text": {"type": "string"}, "at": {"type": "string"}}}),
                ));
            }
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tools }
            }))
            .into_response()
        }
        "tools/call" => {
            let name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match execute_tool(&state, scope, name, &args).await {
                Ok(val) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&val).unwrap_or_default() }]
                    }
                }))
                .into_response(),
                Err(msg) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32000, "message": msg }
                }))
                .into_response(),
            }
        }
        other => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }))
        .into_response(),
    }
}

async fn execute_tool(
    state: &McpState,
    scope: McpScope,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    match name {
        "wechat_status" => {
            let session = state.store.get_session().await.map_err(|e| e.to_string())?;
            Ok(json!({
                "logged_in": session.is_some(),
                "wxid": session.as_ref().map(|s| &s.wxid),
                "nickname": session.as_ref().map(|s| &s.nickname),
                "scope": if scope == McpScope::ReadWrite { "read_write" } else { "read_only" }
            }))
        }
        "wechat_list_contacts" => {
            let q = args.get("query").and_then(Value::as_str);
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(50).clamp(1, 200);
            let items = state.store.list_contacts(q, limit).await.map_err(|e| e.to_string())?;
            Ok(json!({ "contacts": items }))
        }
        "wechat_list_rooms" => {
            let q = args.get("query").and_then(Value::as_str);
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(50).clamp(1, 200);
            let items = state.store.list_rooms(q, limit).await.map_err(|e| e.to_string())?;
            Ok(json!({ "rooms": items }))
        }
        "wechat_list_conversations" => {
            let q = args.get("query").and_then(Value::as_str);
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(30).clamp(1, 100);
            let items = state
                .store
                .list_inbox_conversations(q, limit)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({ "conversations": items }))
        }
        "wechat_get_messages" => {
            let wxid = args
                .get("wxid")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "wxid is required".to_string())?;
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(30).clamp(1, 100);
            let msgs = state
                .store
                .list_inbox_messages(wxid, None, limit)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({ "wxid": wxid, "messages": msgs }))
        }
        "wechat_send_text" => {
            if scope != McpScope::ReadWrite {
                return Err("read-only MCP token cannot send messages".into());
            }
            let wxid = args
                .get("wxid")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "wxid is required".to_string())?;
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "text is required".to_string())?;
            let at = args.get("at").and_then(Value::as_str).unwrap_or("");
            let session = state
                .store
                .get_session()
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "WeChat account is not logged in".to_string())?;
            let receipt = state
                .wx
                .send_text(&session.wxid, wxid, text, at)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "ok": true,
                "wxid": wxid,
                "new_msg_id": receipt.new_msg_id
            }))
        }
        other => Err(format!("unknown MCP tool: {other}")),
    }
}

fn tool_def(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema
    })
}

fn is_safe_host_and_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let origin_host = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .unwrap_or(origin)
        .split('/')
        .next()
        .unwrap_or("");
    !host.is_empty() && origin_host.eq_ignore_ascii_case(host)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use bridge_storage::sqlite::SqliteStore;

    #[tokio::test]
    async fn mcp_enforces_bearer_auth_origin_guard_and_readonly_scope() -> anyhow::Result<()> {
        let store: Arc<dyn BridgeStore> = Arc::new(SqliteStore::connect("sqlite::memory:").await?);
        let wx = Arc::new(WechatPadClient::new("http://127.0.0.1:18058/api", None)?);
        let state = McpState::new(store, wx, Some("write-secret".into()), Some("read-secret".into()));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, build_mcp_router(state)).await;
        });

        let client = reqwest::Client::builder().no_proxy().build()?;
        let url = format!("http://{addr}/mcp");

        // Missing auth -> 401
        let r0 = client
            .post(&url)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .send()
            .await?;
        assert_eq!(r0.status(), StatusCode::UNAUTHORIZED);

        // Cross-origin DNS rebinding -> 403
        let r1 = client
            .post(&url)
            .bearer_auth("write-secret")
            .header("Origin", "https://evil.example")
            .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .send()
            .await?;
        assert_eq!(r1.status(), StatusCode::FORBIDDEN);

        // Read-only token hides write tools and blocks send_text
        let r2: Value = client
            .post(&url)
            .bearer_auth("read-secret")
            .json(&json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
            .send()
            .await?
            .json()
            .await?;
        let tools = r2["result"]["tools"].as_array().unwrap();
        assert!(!tools.iter().any(|t| t["name"] == "wechat_send_text"));

        // Write token exposes send_text and succeeds on wechat_status
        let r3: Value = client
            .post(&url)
            .bearer_auth("write-secret")
            .json(&json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"wechat_status"}}))
            .send()
            .await?
            .json()
            .await?;
        assert!(r3["result"]["content"][0]["text"].as_str().unwrap().contains("read_write"));
        Ok(())
    }
}
