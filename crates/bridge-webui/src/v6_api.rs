use crate::{WebUiEvent, WebUiState, check_auth, internal_err};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use bridge_core::InboxMessage;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

/// Mounts the exact `v6` React SPA compatible API surface onto `/api`,
/// while remaining 100% Telegram-independent in standalone mode (`state.telegram.is_none()`).
pub fn v6_compat_routes() -> Router<Arc<WebUiState>> {
    Router::new()
        .route("/open/capabilities", get(handle_capabilities))
        .route("/auth/telegram", post(handle_auth_telegram))
        .route("/auth/logout", post(handle_auth_logout))
        .route("/telegram/emoji-capability", get(handle_emoji_capability).post(handle_emoji_capability))
        .route("/messages/status", get(handle_messages_status))
        .route("/messages/events", get(crate::handle_sse_events))
        .route("/messages/updates", get(handle_messages_updates))
        .route("/messages/locate", get(handle_messages_locate))
        .route(
            "/messages",
            get(handle_v6_messages_get).post(handle_v6_messages_post),
        )
        .route("/messages/{id}/revoke", post(handle_message_revoke))
        .route("/messages/{id}/sync", post(handle_message_sync))
        .route(
            "/messages/{id}/red-packet",
            get(handle_red_packet_info).post(handle_red_packet_open),
        )
        .route("/contacts/menu", get(handle_contacts_menu))
        .route("/groups/info", get(handle_group_info))
        .route("/groups/members", get(handle_group_members))
        .route("/groups/name", patch(handle_group_name).post(handle_group_name))
        .route(
            "/groups/announcement",
            patch(handle_group_announcement).post(handle_group_announcement),
        )
        .route("/groups/remark", patch(handle_group_remark).post(handle_group_remark))
        .route("/groups/nickname", patch(handle_group_nickname).post(handle_group_nickname))
        .route(
            "/config",
            get(handle_v6_config_get).patch(handle_v6_config_patch),
        )
        .route(
            "/config/telegram-display",
            get(handle_telegram_display_get).patch(handle_telegram_display_patch),
        )
        .route("/avatar", get(handle_avatar))
        .route(
            "/media",
            get(handle_media)
                .post(handle_media_upload)
                .layer(axum::extract::DefaultBodyLimit::max(52 * 1024 * 1024)),
        )
        .route("/media/message/{id}", get(handle_media_message))
        .route("/media/transcript/{id}", get(handle_media_missing))
        .route("/media/red-packet/{id}", get(handle_media_missing))
        .route("/media/{id}", get(handle_media_by_id))
        .route("/media/{id}/thumbnail", get(handle_media_missing))
        .route("/moments", get(handle_moments_list))
        .route("/moments/comment", post(handle_moments_comment))
        .route("/ai/reply", post(handle_ai_reply))
        .route(
            "/automation",
            get(handle_automation_get).put(handle_automation_put),
        )
        .route(
            "/mcp/settings",
            get(handle_mcp_settings_get).patch(handle_mcp_settings_patch),
        )
}

#[derive(Debug, Deserialize, Default)]
struct TokenOnly {
    token: Option<String>,
}

async fn handle_capabilities(State(state): State<Arc<WebUiState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "runtime": "rust",
        "mode": state.mode(),
        "telegramEnabled": state.telegram.is_some(),
        "standalone": state.telegram.is_none(),
        "features": {
            "wechatDirect": true,
            "sseEvents": true,
            "moments": true,
            "aiReply": true,
            "telegramMiniAppAuth": state.telegram.is_some(),
        }
    }))
}

#[derive(Debug, Deserialize)]
struct TelegramAuthBody {
    #[serde(rename = "initData")]
    init_data: Option<String>,
}

async fn handle_auth_telegram(
    State(state): State<Arc<WebUiState>>,
    Json(body): Json<TelegramAuthBody>,
) -> Response {
    let Some(port) = &state.telegram else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": "telegramDisabled",
                "message": "WebUI is running in standalone mode without Telegram"
            })),
        )
            .into_response();
    };
    let init_data = body.init_data.unwrap_or_default();
    match port.verify_mini_app_init_data(&init_data).await {
        Ok(true) => Json(json!({
            "ok": true,
            "token": state.auth_token,
        }))
        .into_response(),
        Ok(false) => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalidTelegramInitData" })),
        )
            .into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_auth_logout() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn handle_emoji_capability(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let tg_on = state.telegram.is_some();
    Json(json!({
        "available": tg_on,
        "enabled": tg_on,
        "mode": if tg_on { "auto" } else { "compatible" },
        "effective": false,
        "state": "unknown",
        "reason": "notChecked",
        "checkedAt": Value::Null,
        "expiresAt": Value::Null,
        "probing": false,
        "retryAfter": 0,
        "lastProbeFailed": false,
    }))
    .into_response()
}

/// Exact `MessageStatus` contract expected by `webui/src/lib/messages-api.ts` & `app.tsx`.
async fn handle_messages_status(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let session = state.store.get_session().await.ok().flatten();
    let tg = match &state.telegram {
        Some(p) => Some(p.status().await),
        None => None,
    };
    let tg_online = tg.as_ref().is_some_and(|t| t.enabled);
    Json(json!({
        "available": true,
        "wechatOnline": session.is_some(),
        "telegramOnline": tg_online,
        "directoryAvailable": true,
        "mode": state.mode(),
        "telegramEnabled": tg_online,
        "wechat": {
            "online": session.is_some(),
            "wxid": session.as_ref().map(|s| &s.wxid),
            "nickname": session.as_ref().map(|s| &s.nickname),
        },
        "telegram": tg,
    }))
    .into_response()
}

/// Exact `ContactsPage` contract for `GET /api/contacts?q=&kind=&offset=&order=`.
/// Merges `inbox` conversation summaries + `bindings` + `contacts` + `rooms` so all
/// existing `v6` conversations appear immediately with real titles & timestamps!
#[derive(Debug, Deserialize)]
pub(crate) struct V6ContactsQuery {
    pub(crate) q: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) offset: Option<usize>,
    pub(crate) limit: Option<usize>,
    pub(crate) token: Option<String>,
}

pub(crate) async fn handle_v6_contacts(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<V6ContactsQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(80).clamp(1, 300);
    let kw = q
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let kind_filter = q.kind.as_deref().unwrap_or("all");

    let mut name_map: HashMap<String, (String, String)> = HashMap::new();
    if let Ok(bindings) = state.store.list_bindings().await {
        for b in bindings {
            if !b.title.trim().is_empty() {
                name_map.insert(b.wxid, (b.title.clone(), b.title));
            }
        }
    }
    if let Ok(contacts) = state.store.list_contacts(None, 2000).await {
        for c in contacts {
            name_map.insert(
                c.wxid.clone(),
                (c.display_name().to_string(), c.nickname.clone()),
            );
        }
    }
    if let Ok(rooms) = state.store.list_rooms(None, 1000).await {
        for r in rooms {
            name_map.insert(
                r.chatroom_id.clone(),
                (r.display_name().to_string(), r.name.clone()),
            );
        }
    }

    let convs = state
        .store
        .list_inbox_conversations(None, 500)
        .await
        .unwrap_or_default();

    let mut all: Vec<Value> = Vec::with_capacity(convs.len());
    let mut counts: HashMap<&'static str, usize> = HashMap::new();

    for c in convs {
        let is_group = c.wxid.ends_with("@chatroom");
        let category = if is_group {
            "group"
        } else if c.wxid.starts_with("gh_") {
            "official"
        } else if c.wxid.ends_with("@openim") {
            "enterprise"
        } else {
            "person"
        };
        let (name, nickname) = name_map
            .get(&c.wxid)
            .cloned()
            .unwrap_or_else(|| {
                let fallback = c
                    .last_sender_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty() && !is_group)
                    .unwrap_or(&c.wxid);
                (fallback.to_string(), fallback.to_string())
            });

        if let Some(ref needle) = kw {
            let matches = name.to_ascii_lowercase().contains(needle)
                || nickname.to_ascii_lowercase().contains(needle)
                || c.wxid.to_ascii_lowercase().contains(needle)
                || c.last_body.to_ascii_lowercase().contains(needle);
            if !matches {
                continue;
            }
        }

        *counts.entry(category).or_insert(0) += 1;

        let kind_ok = match kind_filter {
            "all" | "" => true,
            "group" | "groups" => is_group,
            "contact" | "contacts" | "person" => category == "person",
            "official" => category == "official",
            "enterprise" => category == "enterprise",
            other => category == other,
        };
        if !kind_ok {
            continue;
        }

        all.push(json!({
            "wxId": c.wxid,
            "name": name,
            "nickname": nickname,
            "kind": if is_group { "group" } else { "contact" },
            "category": category,
            "hasAvatar": true,
            "lastActivity": c.last_timestamp,
            "lastSequence": c.last_message_id,
            "lastBody": c.last_body,
            "lastType": c.last_type.unwrap_or_else(|| "text".into()),
            "unsyncedCount": 0,
        }));
    }

    let total = all.len();
    let page: Vec<Value> = all.into_iter().skip(offset).take(limit).collect();
    let has_more = offset + page.len() < total;

    Json(json!({
        "contacts": page,
        "hasMore": has_more,
        "offset": offset,
        "directoryAvailable": true,
        "counts": counts,
        "total": total,
        "countsScope": "cached",
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct V6MessagesQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: Option<String>,
    before: Option<i64>,
    limit: Option<i64>,
    q: Option<String>,
    token: Option<String>,
}

fn clean_name(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("undefined"))
        .map(String::from)
}

fn inbox_to_chat_message(m: InboxMessage) -> Value {
    let mut details = m
        .details
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let raw_type = m.msg_type.unwrap_or_else(|| "text".into());
    let mut body = m.body;
    let mut msg_type = match raw_type.as_str() {
        "revoke" => "revoke_notice".to_string(),
        "mini_app" => "miniapp".to_string(),
        "sticker" => "emoji".to_string(),
        _ => raw_type,
    };
    if body.contains("<revokemsg>")
        && let Some(parsed) = bridge_core::parse_revoke(&body)
        && !parsed.replace_msg.is_empty()
    {
        body = parsed.replace_msg;
        msg_type = "revoke_notice".to_string();
    }
    if msg_type == "red_packet" {
        let has_rp = details
            .as_ref()
            .and_then(|d| d.get("redPacket"))
            .is_some();
        if !has_rp {
            let mut obj = details
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            obj.insert(
                "redPacket".into(),
                json!({
                    "title": if body.trim().is_empty() { "微信红包" } else { body.trim() },
                    "canOpen": false,
                }),
            );
            details = Some(Value::Object(obj));
        }
    }
    let sender_name = clean_name(m.sender_name.as_deref());
    let sender_display = sender_name.clone().or_else(|| m.sender_id.clone());
    let ts_sec = if m.timestamp > 100_000_000_000 {
        m.timestamp / 1000
    } else {
        m.timestamp
    };
    let now_sec = Utc::now().timestamp();
    let revoke_status = m
        .revoke_status
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "none".into());
    let can_revoke = m.direction == "outgoing"
        && m.remote_id.as_deref().is_some_and(|s| !s.is_empty())
        && revoke_status == "none"
        && now_sec.saturating_sub(ts_sec) < 120;
    let revoke_deadline = if can_revoke { Some(ts_sec + 120) } else { None };
    let status = if m.direction == "outgoing" && m.status == "sent" {
        "submitted".to_string()
    } else {
        m.status
    };
    json!({
        "id": m.id,
        "requestId": m.request_id,
        "wxId": m.wxid,
        "remoteId": m.remote_id,
        "senderId": m.sender_id,
        "senderName": sender_name,
        "senderDisplayName": sender_display,
        "senderHasAvatar": m.sender_id.is_some(),
        "body": body,
        "bodyFormat": m.body_format,
        "direction": if m.direction == "outgoing" { "outgoing" } else { "incoming" },
        "type": msg_type,
        "status": status,
        "timestamp": ts_sec,
        "attachmentId": m.attachment_id,
        "telegramStatus": m.telegram_status.unwrap_or_else(|| "skipped".into()),
        "telegramTracked": false,
        "revokeStatus": revoke_status,
        "revokeTelegramStatus": "none",
        "revokeWindowSeconds": 120,
        "canRevoke": can_revoke,
        "revokeDeadline": revoke_deadline,
        "details": details,
    })
}

async fn handle_v6_messages_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<V6MessagesQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let before = q.before.filter(|&b| b > 0);
    let server_time = Utc::now().timestamp();

    if let Some(wxid) = q.wx_id.as_deref().filter(|s| !s.trim().is_empty()) {
        match state.store.list_inbox_messages(wxid, before, limit + 1).await {
            Ok(mut rows) => {
                let has_more = rows.len() > limit as usize;
                if has_more {
                    rows.remove(0);
                }
                if let Some(needle) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    let lower = needle.to_ascii_lowercase();
                    rows.retain(|m| {
                        m.body.to_ascii_lowercase().contains(&lower)
                            || m.sender_name
                                .as_deref()
                                .is_some_and(|s| s.to_ascii_lowercase().contains(&lower))
                    });
                }
                // Enrich group sender names from cached room_members so raw wxids / "undefined" never leak.
                if wxid.ends_with("@chatroom")
                    && let Ok(members) = state.store.list_room_members(wxid).await
                {
                    let member_map: HashMap<String, String> = members
                        .into_iter()
                        .filter_map(|mb| {
                            let best = clean_name(Some(mb.best_name()))?;
                            Some((mb.wxid, best))
                        })
                        .collect();
                    for row in &mut rows {
                        if let Some(sid) = row.sender_id.as_deref()
                            && let Some(best) = member_map.get(sid)
                        {
                            row.sender_name = Some(best.clone());
                        }
                    }
                }
                let next_before = rows.first().map(|m| m.id).unwrap_or(0);
                let messages: Vec<Value> = rows.into_iter().map(inbox_to_chat_message).collect();
                Json(json!({
                    "messages": messages,
                    "serverTime": server_time,
                    "hasMore": has_more,
                    "before": next_before,
                }))
                .into_response()
            }
            Err(e) => internal_err(e),
        }
    } else {
        match state.store.list_inbox_conversations(q.q.as_deref(), limit).await {
            Ok(conversations) => Json(json!({
                "conversations": conversations,
                "serverTime": server_time,
            }))
            .into_response(),
            Err(e) => internal_err(e),
        }
    }
}

#[derive(Debug, Deserialize)]
struct V6UpdatesQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: Option<String>,
    ids: Option<String>,
    token: Option<String>,
}

async fn handle_messages_updates(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<V6UpdatesQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let server_time = Utc::now().timestamp();
    let Some(wxid) = q.wx_id.as_deref().filter(|s| !s.trim().is_empty()) else {
        return Json(json!({ "messages": [], "serverTime": server_time })).into_response();
    };
    let wanted: std::collections::HashSet<i64> = q
        .ids
        .as_deref()
        .unwrap_or("")
        .split(',')
        .filter_map(|s| s.trim().parse::<i64>().ok())
        .collect();
    let rows = state
        .store
        .list_inbox_messages(wxid, None, 100)
        .await
        .unwrap_or_default();
    let messages: Vec<Value> = rows
        .into_iter()
        .filter(|m| wanted.is_empty() || wanted.contains(&m.id))
        .map(inbox_to_chat_message)
        .collect();
    Json(json!({ "messages": messages, "serverTime": server_time })).into_response()
}

#[derive(Debug, Deserialize)]
struct V6LocateQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    id: Option<i64>,
    token: Option<String>,
}

async fn handle_messages_locate(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<V6LocateQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let rows = state
        .store
        .list_inbox_messages(&q.wx_id, None, 50)
        .await
        .unwrap_or_default();
    let target_id = q.id.unwrap_or_else(|| rows.last().map(|m| m.id).unwrap_or(0));
    let before = rows.first().map(|m| m.id).unwrap_or(0);
    let messages: Vec<Value> = rows.into_iter().map(inbox_to_chat_message).collect();
    Json(json!({
        "messages": messages,
        "serverTime": Utc::now().timestamp(),
        "hasMore": false,
        "hasNewer": false,
        "before": before,
        "targetId": target_id,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct V6SendMentions {
    #[serde(rename = "memberIds", default)]
    member_ids: Vec<String>,
    #[serde(default)]
    all: bool,
}

#[derive(Debug, Deserialize)]
struct V6SendMessageBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    text: Option<String>,
    body: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    #[serde(rename = "attachmentId")]
    attachment_id: Option<String>,
    #[serde(default)]
    at: String,
    mentions: Option<V6SendMentions>,
    #[serde(rename = "replyToId")]
    reply_to_id: Option<i64>,
    #[serde(rename = "quoteMsgId")]
    quote_msg_id: Option<String>,
    #[serde(rename = "quoteSender")]
    quote_sender: Option<String>,
    #[serde(rename = "quoteContent")]
    quote_content: Option<String>,
}

async fn handle_v6_messages_post(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<V6SendMessageBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let text = req
        .text
        .as_deref()
        .or(req.body.as_deref())
        .unwrap_or("")
        .trim();
    let attachment_id = req
        .attachment_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if req.wx_id.trim().is_empty() || (text.is_empty() && attachment_id.is_none()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidRequest" })),
        )
            .into_response();
    }
    let session = match state.store.get_session().await {
        Ok(Some(s)) => s,
        Ok(None) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "wechatOffline" })),
            )
                .into_response();
        }
        Err(e) => return internal_err(e),
    };

    let at_csv = if !req.at.trim().is_empty() {
        req.at.clone()
    } else if let Some(ref m) = req.mentions {
        if m.all {
            "notify@all".to_string()
        } else {
            m.member_ids.join(",")
        }
    } else {
        String::new()
    };

    let mut quote_msg_id = req.quote_msg_id.clone().filter(|s| !s.is_empty());
    let mut quote_sender = req.quote_sender.clone();
    let mut quote_content = req.quote_content.clone();
    if quote_msg_id.is_none()
        && let Some(rid) = req.reply_to_id
        && let Ok(Some(target)) = state.store.get_inbox_message(rid).await
        && let Some(remote) = target.remote_id.filter(|s| !s.is_empty())
    {
        quote_msg_id = Some(remote);
        quote_sender = target.sender_name.or(target.sender_id);
        quote_content = Some(target.body);
    }

    let mut sent_msg_type = "text".to_string();
    let mut sent_body = text.to_string();
    let receipt = if let Some(ref att_id) = attachment_id {
        let Some(file_path) = resolve_media_file(att_id) else {
            return (StatusCode::NOT_FOUND, Json(json!({ "error": "mediaMissing" }))).into_response();
        };
        let bytes = match tokio::fs::read(&file_path).await {
            Ok(b) => b,
            Err(e) => return internal_err(e.into()),
        };
        let meta = read_media_meta(att_id).await;
        let orig_name = meta
            .as_ref()
            .and_then(|m| m.get("name").and_then(Value::as_str))
            .unwrap_or(att_id)
            .to_string();
        let (mime, _) = detect_mime_and_ext(&bytes, Some(&orig_name));
        if mime.starts_with("image/") {
            sent_msg_type = "image".into();
            if sent_body.is_empty() {
                sent_body = String::new();
            }
            state.wx.send_image(&session.wxid, req.wx_id.trim(), &bytes).await
        } else {
            sent_msg_type = "file".into();
            if sent_body.is_empty() {
                sent_body = orig_name.clone();
            }
            state
                .wx
                .send_file(&session.wxid, req.wx_id.trim(), &orig_name, bytes)
                .await
        }
    } else if let Some(qid) = quote_msg_id.as_deref() {
        state
            .wx
            .send_quote_reply(
                &session.wxid,
                req.wx_id.trim(),
                text,
                qid,
                quote_sender.as_deref().unwrap_or(req.wx_id.trim()),
                quote_sender.as_deref().unwrap_or(""),
                quote_content.as_deref().unwrap_or(""),
            )
            .await
    } else {
        state
            .wx
            .send_text(&session.wxid, req.wx_id.trim(), text, &at_csv)
            .await
    };

    let receipt = match receipt {
        Ok(r) => r,
        Err(e) => return internal_err(e),
    };

    let self_name = if !session.nickname.trim().is_empty() {
        session.nickname.clone()
    } else if req.wx_id.trim().ends_with("@chatroom")
        && let Ok(Some(member)) = state
            .store
            .get_room_member(req.wx_id.trim(), &session.wxid)
            .await
        && !member.best_name().trim().is_empty()
    {
        member.best_name().to_string()
    } else if let Ok(Some(contact)) = state.store.get_contact(&session.wxid).await
        && !contact.display_name().trim().is_empty()
    {
        contact.display_name().to_string()
    } else {
        session.wxid.clone()
    };

    let ts_sec = if receipt.create_time > 0 {
        receipt.create_time
    } else {
        Utc::now().timestamp()
    };
    let details_json = receipt.client_msg_id.map(|cid| {
        json!({
            "clientMsgId": cid,
            "createTime": ts_sec,
        })
        .to_string()
    });

    let mut msg = InboxMessage {
        id: 0,
        request_id: req.request_id,
        wxid: req.wx_id.trim().to_string(),
        remote_id: (!receipt.new_msg_id.is_empty()).then_some(receipt.new_msg_id),
        sender_id: Some(session.wxid.clone()),
        sender_name: Some(self_name),
        body: sent_body,
        direction: "outgoing".into(),
        msg_type: Some(sent_msg_type),
        status: "sent".into(),
        timestamp: ts_sec,
        attachment_id,
        telegram_status: Some(if state.telegram.is_some() {
            "skipped".into()
        } else {
            "excluded".into()
        }),
        source: Some("webui".into()),
        details: details_json,
        body_format: None,
        hidden: 0,
        revoke_status: None,
        revoked_at: None,
    };

    match state.store.insert_inbox_message(&msg).await {
        Ok(id) => {
            msg.id = id;
            state.publish_event(WebUiEvent::Message {
                message: Box::new(msg.clone()),
            });
            Json(inbox_to_chat_message(msg)).into_response()
        }
        Err(e) => internal_err(e),
    }
}

async fn handle_message_revoke(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(session)) = state.store.get_session().await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "wechatOffline" })),
        )
            .into_response();
    };
    let Ok(Some(mut msg)) = state.store.get_inbox_message(id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "messageNotFound" })),
        )
            .into_response();
    };
    let Some(remote_id) = msg.remote_id.clone().filter(|s| !s.is_empty()) else {
        return Json(json!({
            "id": id,
            "revokeStatus": "unavailable",
            "revokeTelegramStatus": "skipped",
        }))
        .into_response();
    };
    let parsed_details = msg
        .details
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let client_msg_id = parsed_details
        .as_ref()
        .and_then(|d| d.get("clientMsgId").and_then(Value::as_i64))
        .unwrap_or(0);
    let fallback_ts = if msg.timestamp > 100_000_000_000 {
        msg.timestamp / 1000
    } else {
        msg.timestamp
    };
    let create_time = parsed_details
        .as_ref()
        .and_then(|d| d.get("createTime").and_then(Value::as_i64))
        .unwrap_or(fallback_ts);

    match state
        .wx
        .revoke_msg(&session.wxid, &msg.wxid, &remote_id, client_msg_id, create_time)
        .await
    {
        Ok(()) => {
            let now = Utc::now().timestamp();
            msg.revoke_status = Some("revoked".into());
            msg.revoked_at = Some(now);
            let _ = state.store.insert_inbox_message(&msg).await;
            state.publish_event(WebUiEvent::Message {
                message: Box::new(msg),
            });
            Json(json!({
                "id": id,
                "revokeStatus": "revoked",
                "revokeTelegramStatus": "skipped",
            }))
            .into_response()
        }
        Err(err) => {
            tracing::warn!(%err, id, "WebUI revoke_message failed");
            Json(json!({
                "id": id,
                "revokeStatus": "failed",
                "revokeTelegramStatus": "skipped",
                "error": err.to_string(),
            }))
            .into_response()
        }
    }
}

async fn handle_message_sync(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if state.telegram.is_none() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "telegramOffline" })),
        )
            .into_response();
    }
    Json(json!({ "id": id, "telegramStatus": "queued" })).into_response()
}

#[derive(Debug, Deserialize)]
struct WxidQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    token: Option<String>,
}

async fn handle_contacts_menu(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<WxidQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    Json(json!({
        "available": false,
        "menu": Value::Null,
        "reason": if q.wx_id.starts_with("gh_") { "notSynced" } else { "notOfficial" }
    }))
    .into_response()
}

async fn handle_group_info(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<WxidQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let self_wxid = state
        .store
        .get_session()
        .await
        .ok()
        .flatten()
        .map(|s| s.wxid)
        .unwrap_or_default();
    let mut room = state.store.get_room(&q.wx_id).await.ok().flatten();
    let mut members = state
        .store
        .list_room_members(&q.wx_id)
        .await
        .unwrap_or_default();
    let mut meta = wechat_pad::ChatRoomMeta::default();
    if !self_wxid.is_empty() && q.wx_id.ends_with("@chatroom") {
        if let Ok(fetched_meta) = state.wx.get_chatroom_meta(&self_wxid, &q.wx_id).await {
            if !fetched_meta.avatar_url.is_empty() {
                state
                    .avatar_urls
                    .write()
                    .await
                    .insert(q.wx_id.clone(), fetched_meta.avatar_url.clone());
            }
            meta = fetched_meta;
        }
        if room.is_none()
            && let Ok((_, fetched_rooms)) = state
                .wx
                .get_contact_details(&self_wxid, std::slice::from_ref(&q.wx_id))
                .await
            && let Some(r) = fetched_rooms.into_iter().next()
        {
            if !r.avatar_url.is_empty() {
                state
                    .avatar_urls
                    .write()
                    .await
                    .insert(q.wx_id.clone(), r.avatar_url.clone());
            }
            let _ = state.store.upsert_room(&r).await;
            room = Some(r);
        }
        if members.is_empty()
            && let Ok((fetched, avatars)) = state
                .wx
                .get_chatroom_members_with_avatars(&self_wxid, &q.wx_id)
                .await
            && !fetched.is_empty()
        {
            if !avatars.is_empty() {
                state.avatar_urls.write().await.extend(avatars);
            }
            let _ = state.store.upsert_room_members(&fetched).await;
            members = fetched;
        }
    }
    let fallback_name = if room.is_none() && meta.name.is_empty() {
        state
            .store
            .get_binding_by_wxid(&q.wx_id)
            .await
            .ok()
            .flatten()
            .map(|b| b.title)
            .filter(|n| !n.trim().is_empty())
    } else {
        None
    };
    let name = if !meta.name.is_empty() {
        meta.name.clone()
    } else {
        room.as_ref()
            .map(|r| r.display_name().to_string())
            .or(fallback_name)
            .unwrap_or_else(|| q.wx_id.clone())
    };
    let is_owner = !self_wxid.is_empty() && meta.owner_wxid == self_wxid;
    let member_count = if meta.member_count > 0 {
        meta.member_count
    } else {
        members.len()
    };
    Json(json!({
        "roomWxId": q.wx_id,
        "selfWxId": self_wxid,
        "name": name,
        "ownerWxId": meta.owner_wxid,
        "isOwner": is_owner,
        "isAdmin": is_owner,
        "memberCount": member_count,
        "announcement": meta.announcement,
        "announcementEditor": meta.announcement_editor,
        "announcementPublishTime": meta.announcement_publish_time,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct MembersQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    q: Option<String>,
    offset: Option<usize>,
    refresh: Option<bool>,
    token: Option<String>,
}

async fn handle_group_members(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<MembersQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let offset = q.offset.unwrap_or(0);
    let mut members = if q.refresh.unwrap_or(false) {
        Vec::new()
    } else {
        state
            .store
            .list_room_members(&q.wx_id)
            .await
            .unwrap_or_default()
    };
    if members.is_empty()
        && q.wx_id.ends_with("@chatroom")
        && let Ok(Some(session)) = state.store.get_session().await
        && let Ok((fetched, avatars)) = state
            .wx
            .get_chatroom_members_with_avatars(&session.wxid, &q.wx_id)
            .await
        && !fetched.is_empty()
    {
        if !avatars.is_empty() {
            state.avatar_urls.write().await.extend(avatars);
        }
        let _ = state.store.upsert_room_members(&fetched).await;
        members = fetched;
    }
    if let Some(kw) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let lower = kw.to_ascii_lowercase();
        members.retain(|m| {
            m.best_name().to_ascii_lowercase().contains(&lower)
                || m.wxid.to_ascii_lowercase().contains(&lower)
        });
    }
    let total = members.len();
    let page: Vec<Value> = members
        .into_iter()
        .skip(offset)
        .take(50)
        .map(|m| {
            let nick = clean_name(Some(&m.nickname)).unwrap_or_default();
            let disp = clean_name(Some(&m.display_name)).unwrap_or_default();
            let name = if !disp.is_empty() {
                disp.clone()
            } else if !nick.is_empty() {
                nick.clone()
            } else {
                m.wxid.clone()
            };
            json!({
                "wxId": m.wxid,
                "name": name,
                "nickname": nick,
                "displayName": disp,
                "hasAvatar": true,
            })
        })
        .collect();
    Json(json!({
        "wxId": q.wx_id,
        "members": page,
        "hasMore": offset + page.len() < total,
        "offset": offset,
        "total": total,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct GroupEditBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(alias = "name")]
    value: String,
}

async fn handle_group_name(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupEditBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(session)) = state.store.get_session().await else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": "wechatOffline" }))).into_response();
    };
    match state
        .wx
        .set_chatroom_name(&session.wxid, &body.wx_id, body.value.trim())
        .await
    {
        Ok(()) => Json(json!({ "roomWxId": body.wx_id, "name": body.value.trim() })).into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_group_remark(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupEditBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(session)) = state.store.get_session().await else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": "wechatOffline" }))).into_response();
    };
    match state
        .wx
        .set_chatroom_remarks(&session.wxid, &body.wx_id, body.value.trim())
        .await
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_group_nickname(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupEditBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(session)) = state.store.get_session().await else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": "wechatOffline" }))).into_response();
    };
    match state
        .wx
        .set_chatroom_nickname(&session.wxid, &body.wx_id, body.value.trim())
        .await
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => internal_err(e),
    }
}

/// Exact `ConfigSnapshot` contract expected by `webui/src/lib/api.ts` & `app.tsx`.
async fn handle_v6_config_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let cfg = state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let settings: BTreeMap<String, String> = state
        .store
        .list_app_settings()
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();

    let values = json!({
        "selfMessage": cfg.self_message,
        "receivePublicAccount": cfg.receive_public_account,
        "onlyReceiveOfficialNotify": cfg.only_receive_official_notify,
        "botUiEmoji": cfg.bot_ui_emoji,
        "collapseConsecutiveSender": cfg.collapse_consecutive_sender,
        "syncWechat": cfg.sync_wechat,
        "deleteAvatarNotices": cfg.delete_avatar_notices,
        "deleteTitleNotices": cfg.delete_title_notices,
        "autoTranscript": cfg.auto_transcript,
        "autoArchive": cfg.auto_archive,
        "language": cfg.language,
    });

    let groups = json!([
        { "id": "runtime", "label": "运行开关", "caption": "动态生效的转发与显示设置", "icon": "sliders" }
    ]);
    let fields = json!([
        { "key": "selfMessage", "label": "转发自己在微信发送的消息", "description": "同步自己在微信端发出的消息", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "receivePublicAccount", "label": "接收公众号消息", "description": "转发微信公众号推送", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "onlyReceiveOfficialNotify", "label": "公众号仅接收通知消息", "description": "过滤非通知类公众号推文", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "collapseConsecutiveSender", "label": "连续同人消息折叠名称", "description": "同一发送者连续多条消息只保留首条名称", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "botUiEmoji", "label": "Bot 界面展示 Emoji", "description": "控制 Bot 操作提示和按钮是否展示 Emoji", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "syncWechat", "label": "启动时同步群组信息", "description": "启动时自动同步微信通讯录和群成员", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "deleteAvatarNotices", "label": "自动删除头像更换通知", "description": "更新 TG 群头像后自动清理系统通知", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "deleteTitleNotices", "label": "自动删除群名更改通知", "description": "更新 TG 群名后自动清理系统通知", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "autoTranscript", "label": "语音自动转文字", "description": "自动转写收到的微信语音消息", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "autoArchive", "label": "微信端自动归档同步", "description": "同步归档长期不活跃的对话", "group": "runtime", "type": "boolean", "source": "runtime" },
    ]);

    Json(json!({
        "revision": Utc::now().timestamp().to_string(),
        "values": values,
        "secrets": {},
        "envOverridden": [],
        "restartRequired": false,
        "runtimeAvailable": true,
        "startedAt": Utc::now().to_rfc3339(),
        "fields": fields,
        "groups": groups,
        "mode": state.mode(),
        "telegramEnabled": state.telegram.is_some(),
        "settings": settings,
    }))
    .into_response()
}

async fn handle_v6_config_patch(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let values_obj = body
        .get("values")
        .and_then(Value::as_object)
        .or_else(|| body.as_object());

    let mut cfg = state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

    if let Some(map) = values_obj {
        if let Some(v) = map.get("selfMessage").and_then(Value::as_bool) {
            cfg.self_message = v;
        }
        if let Some(v) = map.get("receivePublicAccount").and_then(Value::as_bool) {
            cfg.receive_public_account = v;
        }
        if let Some(v) = map.get("onlyReceiveOfficialNotify").and_then(Value::as_bool) {
            cfg.only_receive_official_notify = v;
        }
        if let Some(v) = map.get("botUiEmoji").and_then(Value::as_bool) {
            cfg.bot_ui_emoji = v;
        }
        if let Some(v) = map.get("collapseConsecutiveSender").and_then(Value::as_bool) {
            cfg.collapse_consecutive_sender = v;
        }
        if let Some(v) = map.get("syncWechat").and_then(Value::as_bool) {
            cfg.sync_wechat = v;
        }
        if let Some(v) = map.get("deleteAvatarNotices").and_then(Value::as_bool) {
            cfg.delete_avatar_notices = v;
        }
        if let Some(v) = map.get("deleteTitleNotices").and_then(Value::as_bool) {
            cfg.delete_title_notices = v;
        }
        if let Some(v) = map.get("autoTranscript").and_then(Value::as_bool) {
            cfg.auto_transcript = v;
        }
        if let Some(v) = map.get("autoArchive").and_then(Value::as_bool) {
            cfg.auto_archive = v;
        }
        if let Some(lang) = map.get("language").and_then(Value::as_str) {
            cfg.language = lang.to_string();
        }
    }

    if let Err(e) = state.store.save_v6_bot_config(&cfg).await {
        return internal_err(e);
    }
    if let Some(port) = &state.telegram {
        port.on_bot_config_updated(&cfg).await;
    }

    Json(json!({
        "revision": Utc::now().timestamp().to_string(),
        "values": {
            "selfMessage": cfg.self_message,
            "receivePublicAccount": cfg.receive_public_account,
            "onlyReceiveOfficialNotify": cfg.only_receive_official_notify,
            "botUiEmoji": cfg.bot_ui_emoji,
            "collapseConsecutiveSender": cfg.collapse_consecutive_sender,
            "syncWechat": cfg.sync_wechat,
            "deleteAvatarNotices": cfg.delete_avatar_notices,
            "deleteTitleNotices": cfg.delete_title_notices,
            "autoTranscript": cfg.auto_transcript,
            "autoArchive": cfg.auto_archive,
            "language": cfg.language,
        },
        "secrets": {},
        "envOverridden": [],
        "restartRequired": false,
        "runtimeAvailable": true,
        "startedAt": Utc::now().to_rfc3339(),
    }))
    .into_response()
}

async fn handle_telegram_display_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let cfg = state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    Json(json!({
        "telegramEnabled": state.telegram.is_some(),
        "botUiEmoji": cfg.bot_ui_emoji,
        "collapseConsecutiveSender": cfg.collapse_consecutive_sender,
        "language": cfg.language,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct TelegramDisplayPatch {
    #[serde(rename = "botUiEmoji")]
    bot_ui_emoji: Option<bool>,
    #[serde(rename = "collapseConsecutiveSender")]
    collapse_consecutive_sender: Option<bool>,
    language: Option<String>,
}

async fn handle_telegram_display_patch(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(patch): Json<TelegramDisplayPatch>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let mut cfg = state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    if let Some(v) = patch.bot_ui_emoji {
        cfg.bot_ui_emoji = v;
    }
    if let Some(v) = patch.collapse_consecutive_sender {
        cfg.collapse_consecutive_sender = v;
    }
    if let Some(lang) = patch.language {
        cfg.language = lang;
    }
    if let Err(e) = state.store.save_v6_bot_config(&cfg).await {
        return internal_err(e);
    }
    if let Some(port) = &state.telegram {
        port.on_bot_config_updated(&cfg).await;
    }
    Json(json!({
        "ok": true,
        "botUiEmoji": cfg.bot_ui_emoji,
        "collapseConsecutiveSender": cfg.collapse_consecutive_sender,
        "language": cfg.language,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct AvatarQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(rename = "roomId", alias = "roomid")]
    room_id: Option<String>,
    token: Option<String>,
}

async fn handle_avatar(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<AvatarQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    // 1. In-memory image byte cache
    if let Some((bytes, ct)) = state.avatar_bytes.read().await.get(&q.wx_id).cloned() {
        let mut resp = bytes.into_response();
        if let Ok(hv) = HeaderValue::from_str(&ct) {
            resp.headers_mut().insert(header::CONTENT_TYPE, hv);
        }
        return resp;
    }
    // 2. Local disk cache (compatible with v6 storage/webui-avatars)
    let safe_id: String = q
        .wx_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@' | '.'))
        .collect();
    let storage_root = std::env::var("STORAGE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("storage"));
    let cache_dir = storage_root.join("webui-avatars");
    for ext in ["jpg", "png", "webp"] {
        let p = cache_dir.join(format!("{safe_id}.{ext}"));
        if let Ok(bytes) = tokio::fs::read(&p).await {
            let mime = match ext {
                "png" => "image/png",
                "webp" => "image/webp",
                _ => "image/jpeg",
            };
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            return resp;
        }
    }
    // 3. Resolve avatar URL from memory cache -> contacts -> rooms -> wx2tg-server
    let mut url = state.avatar_urls.read().await.get(&q.wx_id).cloned();
    if url.is_none() {
        url = state
            .store
            .get_contact(&q.wx_id)
            .await
            .ok()
            .flatten()
            .map(|c| c.avatar_url)
            .filter(|u| !u.is_empty());
    }
    if url.is_none() && q.wx_id.ends_with("@chatroom") {
        url = state
            .store
            .get_room(&q.wx_id)
            .await
            .ok()
            .flatten()
            .map(|r| r.avatar_url)
            .filter(|u| !u.is_empty());
    }
    if url.is_none()
        && let Ok(Some(session)) = state.store.get_session().await
    {
        if let Some(room_id) = q.room_id.as_deref().filter(|s| s.ends_with("@chatroom"))
            && let Ok((_, avatars)) = state
                .wx
                .get_chatroom_members_with_avatars(&session.wxid, room_id)
                .await
        {
            url = avatars.get(&q.wx_id).cloned();
            state.avatar_urls.write().await.extend(avatars);
        }
        if url.is_none()
            && let Ok((contacts, rooms)) = state
                .wx
                .get_contact_details(&session.wxid, std::slice::from_ref(&q.wx_id))
                .await
        {
            if let Some(c) = contacts.into_iter().next()
                && !c.avatar_url.is_empty()
            {
                url = Some(c.avatar_url.clone());
                let _ = state.store.upsert_contact(&c).await;
            } else if let Some(r) = rooms.into_iter().next()
                && !r.avatar_url.is_empty()
            {
                url = Some(r.avatar_url.clone());
                let _ = state.store.upsert_room(&r).await;
            }
        }
    }
    if let Some(u) = url
        && let Ok((bytes, ct)) = state.wx.fetch_url_bytes(&u).await
        && !bytes.is_empty()
    {
        {
            let mut cache = state.avatar_bytes.write().await;
            if cache.len() >= 256 {
                cache.clear();
            }
            cache.insert(q.wx_id.clone(), (bytes.clone(), ct.clone()));
        }
        let mut resp = bytes.into_response();
        if let Ok(hv) = HeaderValue::from_str(&ct) {
            resp.headers_mut().insert(header::CONTENT_TYPE, hv);
        }
        return resp;
    }
    (StatusCode::NOT_FOUND, Json(json!({ "error": "avatarMissing" }))).into_response()
}

fn webui_media_dir() -> PathBuf {
    let storage_root = std::env::var("STORAGE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("storage"));
    storage_root.join("webui-media")
}

fn resolve_media_file(att_id: &str) -> Option<PathBuf> {
    if att_id.is_empty() || att_id.contains('/') || att_id.contains('\\') || att_id.contains("..") {
        return None;
    }
    let save_root = std::env::var("SAVE_FILES_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("save-files"));
    for dir in [webui_media_dir(), save_root] {
        let candidate = dir.join(att_id);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

async fn read_media_meta(att_id: &str) -> Option<Value> {
    let meta_path = webui_media_dir().join(format!("{att_id}.meta.json"));
    let raw = tokio::fs::read_to_string(meta_path).await.ok()?;
    serde_json::from_str(&raw).ok()
}

fn detect_mime_and_ext(bytes: &[u8], hint_name: Option<&str>) -> (&'static str, &'static str) {
    if bytes.starts_with(b"\xFF\xD8\xFF") {
        return ("image/jpeg", "jpg");
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
        return ("image/png", "png");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return ("image/gif", "gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return ("image/webp", "webp");
    }
    if bytes.starts_with(b"OggS") {
        return ("audio/ogg", "ogg");
    }
    if bytes.starts_with(b"ID3") || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0) {
        return ("audio/mpeg", "mp3");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return ("video/mp4", "mp4");
    }
    if bytes.starts_with(b"%PDF-") {
        return ("application/pdf", "pdf");
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return ("application/zip", "zip");
    }
    if let Some(name) = hint_name {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
            return ("image/jpeg", "jpg");
        }
        if lower.ends_with(".png") {
            return ("image/png", "png");
        }
        if lower.ends_with(".gif") {
            return ("image/gif", "gif");
        }
        if lower.ends_with(".webp") {
            return ("image/webp", "webp");
        }
        if lower.ends_with(".mp4") {
            return ("video/mp4", "mp4");
        }
        if lower.ends_with(".ogg") || lower.ends_with(".oga") {
            return ("audio/ogg", "ogg");
        }
        if lower.ends_with(".mp3") {
            return ("audio/mpeg", "mp3");
        }
        if lower.ends_with(".pdf") {
            return ("application/pdf", "pdf");
        }
        if lower.ends_with(".txt") || lower.ends_with(".md") || lower.ends_with(".log") {
            return ("text/plain; charset=utf-8", "txt");
        }
    }
    ("application/octet-stream", "bin")
}

#[derive(Debug, Deserialize)]
struct UploadMediaQuery {
    name: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    token: Option<String>,
}

async fn handle_media_upload(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<UploadMediaQuery>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    if body.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "emptyFile" }))).into_response();
    }
    let dir = webui_media_dir();
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        return internal_err(e.into());
    }
    let att_id = uuid::Uuid::new_v4().to_string();
    let (mime, ext) = detect_mime_and_ext(&body, q.name.as_deref());
    let file_name = q
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("{att_id}.{ext}"));
    let kind = match q.kind.as_deref() {
        Some("voice") => "voice",
        _ if mime.starts_with("image/") => "image",
        _ if mime.starts_with("video/") => "video",
        _ if mime.starts_with("audio/") => "audio",
        _ => "file",
    };
    if let Err(e) = tokio::fs::write(dir.join(&att_id), &body).await {
        return internal_err(e.into());
    }
    let meta = json!({
        "id": att_id,
        "name": file_name,
        "kind": kind,
        "mime": mime,
        "size": body.len(),
    });
    let _ = tokio::fs::write(dir.join(format!("{att_id}.meta.json")), meta.to_string()).await;
    Json(meta).into_response()
}

/// Attempts an on-demand WeChat media download from a stored `inbox.source` JSON payload
/// (compatible with both Node `v6` and Rust `source` rows) and caches it to `webui-media/`.
async fn try_download_inbox_media_on_demand(
    state: &WebUiState,
    msg: &InboxMessage,
) -> Option<(String, Vec<u8>, String)> {
    let session = state.store.get_session().await.ok()??;
    let src_str = msg.source.as_deref()?;
    let src: Value = serde_json::from_str(src_str).ok()?;
    let xml = src
        .get("xml")
        .or_else(|| src.get("Content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let raw_msg_id = src
        .get("MsgId")
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0);
    let kind = msg.msg_type.as_deref().unwrap_or("file");

    let (bytes, suggested_name) = match kind {
        "image" => {
            let aes_key = extract_xml_attr(xml, "aeskey");
            let cdn_url = {
                let mid = extract_xml_attr(xml, "cdnmidimgurl");
                if !mid.is_empty() {
                    mid
                } else {
                    extract_xml_attr(xml, "cdnbigimgurl")
                }
            };
            let length: u64 = extract_xml_attr(xml, "length").parse().unwrap_or(0);
            let mut res = state
                .wx
                .download_image(&session.wxid, &msg.wxid, raw_msg_id, length)
                .await;
            if res.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_media(&session.wxid, 2, &aes_key, &cdn_url, length, "")
                    .await;
            }
            (res.ok()?, format!("image-{}.jpg", msg.id))
        }
        "emoji" | "sticker" => {
            let md5 = extract_xml_attr(xml, "md5");
            let cdn_url = extract_xml_attr(xml, "cdnurl");
            let bytes = state.wx.download_emoji(&session.wxid, &md5, &cdn_url).await.ok()?;
            (bytes, format!("emoji-{}.gif", msg.id))
        }
        "video" => {
            let length: u64 = extract_xml_attr(xml, "length").parse().unwrap_or(0);
            let bytes = state
                .wx
                .download_video(&session.wxid, &msg.wxid, raw_msg_id, length)
                .await
                .ok()?;
            (bytes, format!("video-{}.mp4", msg.id))
        }
        "file" => {
            let app = bridge_core::parse_app_msg(xml)?;
            if app.attach_id.is_empty() || app.total_len > 45 * 1024 * 1024 {
                return None;
            }
            let bytes = state
                .wx
                .download_file_message(&session.wxid, &app.attach_id, app.total_len)
                .await
                .ok()?;
            let name = if app.title.is_empty() {
                format!("file-{}.bin", msg.id)
            } else {
                app.title
            };
            (bytes, name)
        }
        _ => return None,
    };

    if bytes.is_empty() {
        return None;
    }
    let dir = webui_media_dir();
    let _ = tokio::fs::create_dir_all(&dir).await;
    let att_id = uuid::Uuid::new_v4().to_string();
    tokio::fs::write(dir.join(&att_id), &bytes).await.ok()?;
    let (mime, _) = detect_mime_and_ext(&bytes, Some(&suggested_name));
    let meta = json!({
        "id": att_id,
        "name": suggested_name,
        "kind": kind,
        "mime": mime,
        "size": bytes.len(),
    });
    let _ = tokio::fs::write(dir.join(format!("{att_id}.meta.json")), meta.to_string()).await;
    let mut updated = msg.clone();
    updated.attachment_id = Some(att_id.clone());
    let _ = state.store.insert_inbox_message(&updated).await;
    Some((att_id, bytes, suggested_name))
}

fn extract_xml_attr(xml: &str, attr: &str) -> String {
    let needle = format!("{attr}=\"");
    if let Some(pos) = xml.find(&needle) {
        let rest = &xml[pos + needle.len()..];
        if let Some(end) = rest.find('"') {
            return rest[..end].replace("&amp;", "&");
        }
    }
    String::new()
}

async fn handle_media_message(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "mediaMissing" }))).into_response();
    };
    let kind = match msg.msg_type.as_deref().unwrap_or("file") {
        "sticker" => "emoji",
        other => other,
    };
    if let Some(att_id) = msg.attachment_id.as_deref().filter(|s| !s.trim().is_empty())
        && let Some(candidate) = resolve_media_file(att_id)
        && let Ok(bytes) = tokio::fs::read(&candidate).await
    {
        let meta = read_media_meta(att_id).await;
        let details_title = msg
            .details
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|d| d.get("title").and_then(Value::as_str).map(String::from));
        let hint_name = meta
            .as_ref()
            .and_then(|m| m.get("name").and_then(Value::as_str).map(String::from))
            .or(details_title)
            .or_else(|| (!msg.body.trim().is_empty() && !msg.body.starts_with('[')).then(|| msg.body.clone()));
        let (mime, ext) = detect_mime_and_ext(&bytes, hint_name.as_deref());
        let name = hint_name.unwrap_or_else(|| format!("{kind}-{id}.{ext}"));
        return Json(json!({
            "id": att_id,
            "name": name,
            "kind": kind,
            "mime": mime,
            "size": bytes.len(),
        }))
        .into_response();
    }

    // On-demand fallback download from wx2tg-server via stored `source` XML!
    if let Some((att_id, bytes, name)) = try_download_inbox_media_on_demand(&state, &msg).await {
        let (mime, _) = detect_mime_and_ext(&bytes, Some(&name));
        return Json(json!({
            "id": att_id,
            "name": name,
            "kind": kind,
            "mime": mime,
            "size": bytes.len(),
        }))
        .into_response();
    }

    (StatusCode::NOT_FOUND, Json(json!({ "error": "mediaMissing" }))).into_response()
}

async fn handle_media_by_id(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(candidate) = resolve_media_file(&id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "mediaMissing" }))).into_response();
    };
    match tokio::fs::read(&candidate).await {
        Ok(bytes) => {
            let meta = read_media_meta(&id).await;
            let hint = meta
                .as_ref()
                .and_then(|m| m.get("name").and_then(Value::as_str));
            let (mime, _) = detect_mime_and_ext(&bytes, hint);
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=86400"),
            );
            resp
        }
        Err(_) => (StatusCode::NOT_FOUND, Json(json!({ "error": "mediaMissing" }))).into_response(),
    }
}

async fn handle_media_missing(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    (StatusCode::NOT_FOUND, Json(json!({ "error": "mediaMissing" }))).into_response()
}

async fn handle_red_packet_info(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(_id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    Json(json!({
        "state": "unavailable",
        "canOpen": false,
        "reason": "redPacketUnavailable",
    }))
    .into_response()
}

async fn handle_red_packet_open(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(_id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    Json(json!({
        "state": "unavailable",
        "canOpen": false,
        "reason": "redPacketUnavailable",
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct GroupAnnouncementBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    announcement: String,
}

async fn handle_group_announcement(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupAnnouncementBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(session)) = state.store.get_session().await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "wechatOffline" })),
        )
            .into_response();
    };
    match state
        .wx
        .set_chatroom_announcement(&session.wxid, &body.wx_id, body.announcement.trim())
        .await
    {
        Ok(()) => Json(json!({
            "roomWxId": body.wx_id,
            "announcement": body.announcement.trim(),
        }))
        .into_response(),
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct MediaQuery {
    id: String,
    token: Option<String>,
}

async fn handle_media(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<MediaQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    if q.id.is_empty() || q.id.contains('/') || q.id.contains('\\') || q.id.contains("..") {
        return (StatusCode::BAD_REQUEST, "invalid media id").into_response();
    }
    let path = PathBuf::from("storage/webui-media").join(&q.id);
    match tokio::fs::read(&path).await {
        Ok(bytes) => bytes.into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "media not found").into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct MomentsQuery {
    #[serde(default)]
    md5: String,
    #[serde(default)]
    max_id: u64,
    token: Option<String>,
}

async fn handle_moments_list(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<MomentsQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let Ok(Some(session)) = state.store.get_session().await else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": "wechatOffline" }))).into_response();
    };
    match state.wx.get_moments_list(&session.wxid, &q.md5, q.max_id).await {
        Ok(data) => Json(json!({ "ok": true, "data": data })).into_response(),
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct MomentCommentBody {
    id: String,
    #[serde(default)]
    content: String,
    #[serde(default = "default_comment_type")]
    comment_type: i32,
}

fn default_comment_type() -> i32 {
    2
}

async fn handle_moments_comment(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<MomentCommentBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(session)) = state.store.get_session().await else {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "error": "wechatOffline" }))).into_response();
    };
    match state
        .wx
        .comment_moment(&session.wxid, &body.id, &body.content, body.comment_type)
        .await
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct AiReplyRequest {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(default)]
    prompt: String,
}

async fn handle_ai_reply(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<AiReplyRequest>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let api_url = std::env::var("AI_API_URL").unwrap_or_default();
    let api_key = std::env::var("AI_API_KEY").unwrap_or_default();
    let model = std::env::var("AI_MODEL").unwrap_or_else(|_| "gpt-4o-mini".into());
    if api_url.trim().is_empty() || api_key.trim().is_empty() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "AI_API_URL and AI_API_KEY must be configured" })),
        )
            .into_response();
    }
    let recent = state
        .store
        .list_inbox_messages(&req.wx_id, None, 15)
        .await
        .unwrap_or_default();
    let history: String = recent
        .iter()
        .map(|m| {
            format!(
                "{}: {}",
                m.sender_name.as_deref().unwrap_or(&m.direction),
                m.body
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let user_msg = if req.prompt.trim().is_empty() {
        format!("以下是最近的微信聊天记录，请给出简短自然的中文回复建议：\n\n{history}")
    } else {
        format!("{}\n\n聊天记录：\n{history}", req.prompt.trim())
    };

    let endpoint = format!("{}/chat/completions", api_url.trim_end_matches('/'));
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
    {
        Ok(c) => c,
        Err(e) => return internal_err(e.into()),
    };
    let resp = match client
        .post(&endpoint)
        .bearer_auth(api_key.trim())
        .json(&json!({
            "model": model,
            "messages": [
                { "role": "system", "content": "你是一个简洁、自然的聊天回复助手。" },
                { "role": "user", "content": user_msg }
            ]
        }))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return internal_err(e.into()),
    };
    match resp.json::<Value>().await {
        Ok(v) => {
            let suggestion = v
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            Json(json!({ "ok": true, "suggestion": suggestion })).into_response()
        }
        Err(e) => internal_err(e.into()),
    }
}

async fn handle_automation_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if state.automation.list_rules().is_empty()
        && let Ok(Some(raw)) = state.store.get_app_setting("automations").await
    {
        let _ = state.automation.load_rules_json(&raw);
    }
    Json(json!({ "rules": state.automation.list_rules() })).into_response()
}

async fn handle_automation_put(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(rules): Json<Vec<bridge_automation::AutomationRule>>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let raw = match serde_json::to_string(&rules) {
        Ok(s) => s,
        Err(e) => return internal_err(e.into()),
    };
    if let Err(e) = state.store.set_app_setting("automations", &raw).await {
        return internal_err(e);
    }
    state.automation.set_rules(rules.clone());
    Json(json!({ "ok": true, "count": rules.len() })).into_response()
}

async fn handle_mcp_settings_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let write_configured = state
        .store
        .get_app_setting("mcp-token")
        .await
        .ok()
        .flatten()
        .is_some_and(|s| !s.trim().is_empty())
        || std::env::var("MCP_TOKEN").ok().is_some_and(|s| !s.trim().is_empty());
    let read_configured = state
        .store
        .get_app_setting("mcp-read-token")
        .await
        .ok()
        .flatten()
        .is_some_and(|s| !s.trim().is_empty())
        || std::env::var("MCP_READ_TOKEN").ok().is_some_and(|s| !s.trim().is_empty());
    Json(json!({
        "enabled": true,
        "available": true,
        "endpoint": "/mcp",
        "scriptPath": "",
        "revision": "1",
        "writeConfigured": write_configured,
        "readConfigured": read_configured,
    }))
    .into_response()
}

async fn handle_mcp_settings_patch(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    handle_mcp_settings_get(State(state), headers, Query(auth)).await
}
