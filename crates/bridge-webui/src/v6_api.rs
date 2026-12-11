use crate::{WebUiEvent, WebUiState, check_auth, internal_err};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bridge_core::InboxMessage;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Mounts the full `v6` React SPA compatible API routes onto `/api`, while remaining
/// 100% Telegram-independent in standalone mode (`state.telegram.is_none()`).
pub fn v6_compat_routes() -> Router<Arc<WebUiState>> {
    Router::new()
        .route("/open/capabilities", get(handle_capabilities))
        .route("/auth/telegram", post(handle_auth_telegram))
        .route("/auth/logout", post(handle_auth_logout))
        .route("/messages/status", get(handle_messages_status))
        .route("/messages/events", get(crate::handle_sse_events))
        .route("/messages/updates", get(handle_messages_updates))
        .route(
            "/messages",
            get(handle_v6_messages_get).post(handle_v6_messages_post),
        )
        .route("/contacts/menu", get(handle_contacts_menu))
        .route("/groups/info", get(handle_group_info))
        .route("/groups/members", get(handle_group_members))
        .route("/groups/name", post(handle_group_name))
        .route("/groups/remark", post(handle_group_remark))
        .route("/groups/nickname", post(handle_group_nickname))
        .route(
            "/config",
            get(handle_v6_config_get).patch(handle_v6_config_patch),
        )
        .route(
            "/config/telegram-display",
            get(handle_telegram_display_get).patch(handle_telegram_display_patch),
        )
        .route("/avatar", get(handle_avatar))
        .route("/media", get(handle_media))
        .route("/moments", get(handle_moments_list))
        .route("/moments/comment", post(handle_moments_comment))
        .route("/ai/reply", post(handle_ai_reply))
        .route(
            "/automation",
            get(handle_automation_get).put(handle_automation_put),
        )
        .route("/mcp/settings", get(handle_mcp_settings_get))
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
    Json(json!({
        "ok": true,
        "mode": state.mode(),
        "ready": session.is_some(),
        "wechat": {
            "online": session.is_some(),
            "wxid": session.as_ref().map(|s| &s.wxid),
            "nickname": session.as_ref().map(|s| &s.nickname),
        },
        "telegramEnabled": tg.as_ref().is_some_and(|t| t.enabled),
        "telegram": tg,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct V6MessagesQuery {
    wxid: Option<String>,
    before: Option<i64>,
    limit: Option<i64>,
    q: Option<String>,
    token: Option<String>,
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
    if let Some(wxid) = q.wxid.as_deref().filter(|s| !s.trim().is_empty()) {
        match state.store.list_inbox_messages(wxid, q.before, limit).await {
            Ok(messages) => Json(json!({ "wxid": wxid, "messages": messages })).into_response(),
            Err(e) => internal_err(e),
        }
    } else {
        match state.store.list_inbox_conversations(q.q.as_deref(), limit).await {
            Ok(conversations) => Json(json!({ "conversations": conversations })).into_response(),
            Err(e) => internal_err(e),
        }
    }
}

#[derive(Debug, Deserialize)]
struct V6UpdatesQuery {
    since: Option<i64>,
    limit: Option<i64>,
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
    let limit = q.limit.unwrap_or(30).clamp(1, 100);
    let since = q.since.unwrap_or(0);
    match state.store.list_inbox_conversations(None, limit).await {
        Ok(convs) => {
            let filtered: Vec<_> = convs
                .into_iter()
                .filter(|c| c.last_message_id > since)
                .collect();
            let high = filtered
                .iter()
                .map(|c| c.last_message_id)
                .max()
                .unwrap_or(since);
            Json(json!({ "cursor": high, "conversations": filtered })).into_response()
        }
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct V6SendMessageBody {
    wxid: String,
    text: Option<String>,
    body: Option<String>,
    #[serde(default)]
    at: String,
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
    if req.wxid.trim().is_empty() || text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "wxid and text are required" })),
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

    let receipt = if let Some(qid) = req.quote_msg_id.as_deref().filter(|s| !s.is_empty()) {
        state
            .wx
            .send_quote_reply(
                &session.wxid,
                req.wxid.trim(),
                text,
                qid,
                req.quote_sender.as_deref().unwrap_or(req.wxid.trim()),
                req.quote_sender.as_deref().unwrap_or(""),
                req.quote_content.as_deref().unwrap_or(""),
            )
            .await
    } else {
        state
            .wx
            .send_text(&session.wxid, req.wxid.trim(), text, &req.at)
            .await
    };

    let receipt = match receipt {
        Ok(r) => r,
        Err(e) => return internal_err(e),
    };

    let mut msg = InboxMessage {
        id: 0,
        request_id: None,
        wxid: req.wxid.trim().to_string(),
        remote_id: (!receipt.new_msg_id.is_empty()).then_some(receipt.new_msg_id),
        sender_id: Some(session.wxid.clone()),
        sender_name: Some(if session.nickname.is_empty() {
            session.wxid.clone()
        } else {
            session.nickname.clone()
        }),
        body: text.to_string(),
        direction: "outgoing".into(),
        msg_type: Some("text".into()),
        status: "sent".into(),
        timestamp: Utc::now().timestamp_millis(),
        attachment_id: None,
        telegram_status: state.telegram.as_ref().map(|_| "skipped".into()),
        source: Some("webui".into()),
        details: None,
        body_format: None,
        hidden: 0,
        revoke_status: None,
        revoked_at: None,
    };

    match state.store.insert_inbox_message(&msg).await {
        Ok(id) => {
            msg.id = id;
            state.publish_event(WebUiEvent::Message {
                message: msg.clone(),
            });
            Json(json!({ "ok": true, "message": msg })).into_response()
        }
        Err(e) => internal_err(e),
    }
}

async fn handle_contacts_menu(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let contacts = state.store.list_contacts(None, 500).await.unwrap_or_default();
    let rooms = state.store.list_rooms(None, 500).await.unwrap_or_default();
    Json(json!({
        "contacts": contacts,
        "rooms": rooms,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct WxidQuery {
    wxid: String,
    token: Option<String>,
}

async fn handle_group_info(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<WxidQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let room = state.store.get_room(&q.wxid).await.ok().flatten();
    let members = state
        .store
        .list_room_members(&q.wxid)
        .await
        .unwrap_or_default();
    Json(json!({
        "wxid": q.wxid,
        "room": room,
        "memberCount": members.len(),
    }))
    .into_response()
}

async fn handle_group_members(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<WxidQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    match state.store.list_room_members(&q.wxid).await {
        Ok(members) => Json(json!({ "wxid": q.wxid, "members": members })).into_response(),
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct GroupEditBody {
    wxid: String,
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
        .set_chatroom_name(&session.wxid, &body.wxid, body.value.trim())
        .await
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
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
        .set_chatroom_remarks(&session.wxid, &body.wxid, body.value.trim())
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
        .set_chatroom_nickname(&session.wxid, &body.wxid, body.value.trim())
        .await
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_v6_config_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let settings: BTreeMap<String, String> = state
        .store
        .list_app_settings()
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();
    let bot_config = state.store.get_v6_bot_config().await.ok().flatten();
    Json(json!({
        "mode": state.mode(),
        "telegramEnabled": state.telegram.is_some(),
        "settings": settings,
        "botConfig": bot_config,
    }))
    .into_response()
}

async fn handle_v6_config_patch(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(patch): Json<serde_json::Map<String, Value>>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    for (k, v) in patch {
        let s = match v {
            Value::String(st) => st,
            other => other.to_string(),
        };
        if let Err(e) = state.store.set_app_setting(&k, &s).await {
            return internal_err(e);
        }
    }
    Json(json!({ "ok": true })).into_response()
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

async fn handle_avatar(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<WxidQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let safe_id: String = q
        .wxid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@' | '.'))
        .collect();
    let cache_dir = PathBuf::from("storage/webui-avatars");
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
    let url = state
        .store
        .get_contact(&q.wxid)
        .await
        .ok()
        .flatten()
        .map(|c| c.avatar_url)
        .filter(|u| !u.is_empty())
        .or_else(|| None);
    if let Some(u) = url
        && let Ok(bytes) = state.wx.download_url_bytes(&u).await
    {
        let mut resp = bytes.into_response();
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        return resp;
    }
    (StatusCode::NOT_FOUND, "avatar not found").into_response()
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
    if q.id.is_empty()
        || q.id.contains('/')
        || q.id.contains('\\')
        || q.id.contains("..")
    {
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
    wxid: String,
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
        .list_inbox_messages(&req.wxid, None, 15)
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
    let has_write = state
        .store
        .get_app_setting("mcp-token")
        .await
        .ok()
        .flatten()
        .is_some_and(|s| !s.trim().is_empty())
        || std::env::var("MCP_TOKEN").ok().is_some_and(|s| !s.trim().is_empty());
    let has_read = state
        .store
        .get_app_setting("mcp-read-token")
        .await
        .ok()
        .flatten()
        .is_some_and(|s| !s.trim().is_empty())
        || std::env::var("MCP_READ_TOKEN").ok().is_some_and(|s| !s.trim().is_empty());
    Json(json!({
        "available": true,
        "endpoint": "/mcp",
        "hasWriteToken": has_write,
        "hasReadToken": has_read,
    }))
    .into_response()
}
