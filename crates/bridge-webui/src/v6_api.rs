use crate::{MaybePeerAddr, WebUiEvent, WebUiState, check_auth, internal_err};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use bridge_core::InboxMessage;
use bridge_storage::SendReservation;
use sha2::{Digest, Sha256};

mod binary;
mod covers;
mod integrations;
pub(crate) use integrations::{Center, legacy_send};
use integrations::{open_accounts, open_auth, open_messages, open_send};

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
        .route("/open/official/accounts", get(open_accounts))
        .route("/open/official/messages", get(open_messages))
        .route("/open/official/send", post(open_send))
        .route("/open/capabilities", get(handle_capabilities))
        .route("/auth/telegram", post(handle_auth_telegram))
        .route("/auth/logout", post(handle_auth_logout))
        .route(
            "/telegram/emoji-capability",
            get(handle_emoji_capability).post(handle_emoji_probe),
        )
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
        .route("/contacts/delete", post(handle_contact_delete))
        .route("/groups/info", get(handle_group_info))
        .route("/groups/members", get(handle_group_members))
        .route("/groups/create", post(handle_group_create))
        .route("/groups/invite", post(handle_group_invite))
        .route("/groups/quit", post(handle_group_quit))
        .route("/groups/name", patch(handle_group_name))
        .route("/groups/announcement", patch(handle_group_announcement))
        .route(
            "/groups/remark",
            patch(handle_group_remark).post(handle_group_remark),
        )
        .route(
            "/groups/nickname",
            patch(handle_group_nickname).post(handle_group_nickname),
        )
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
        .route("/media/article/{id}/{index}", get(covers::article))
        .route("/media/message/{id}", get(handle_media_message))
        .route("/media/transcript/{id}", get(handle_media_transcript))
        .route("/media/red-packet/{id}", get(handle_media_red_packet))
        .route("/media/{id}", get(handle_media_by_id))
        .route("/media/{id}/thumbnail", get(handle_media_thumbnail))
        .route("/moments", get(handle_moments_list))
        .route("/moments/comment", post(handle_moments_comment))
        .route("/ai/reply", post(handle_ai_reply))
        .route("/ai/models", post(handle_ai_models))
        .route("/ai/test", post(handle_ai_test))
        .route(
            "/automation",
            get(handle_automation_get).post(handle_automation_post),
        )
        .route("/automation/test", post(handle_automation_test))
        .route("/automation/generate", post(handle_automation_generate))
        .route(
            "/mcp/settings",
            get(handle_mcp_settings_get).patch(handle_mcp_settings_patch),
        )
        .route("/mcp/token", post(handle_mcp_token))
}

#[derive(Debug, Deserialize, Default)]
struct TokenOnly {
    token: Option<String>,
}

async fn handle_capabilities(
    State(state): State<Arc<WebUiState>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    headers: HeaderMap,
) -> Result<Json<Value>, Response> {
    let peer_key = peer
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".into());
    open_auth(&state, &headers, &peer_key).await?;
    Ok(Json(json!({
        "capabilities":["official.accounts","official.messages","official.send"],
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
    })))
}

#[derive(Debug, Deserialize)]
struct TelegramAuthBody {
    #[serde(rename = "initData")]
    init_data: Option<String>,
}

async fn handle_auth_telegram(
    State(state): State<Arc<WebUiState>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = crate::check_origin(&headers) {
        return resp;
    }
    let peer_key = peer
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".into());
    if let Some(limit_resp) = crate::check_auth_rate_limited(&state, &peer_key) {
        return limit_resp;
    }
    let ct_ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
        });
    if !ct_ok {
        return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "jsonRequired");
    }
    if raw_body.len() > 20 * 1024 {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "tooLarge");
    }
    let Some(port) = &state.telegram else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "miniAppUnavailable");
    };
    let mini_app_ok = std::env::var("WEBUI_MINI_APP_URL")
        .ok()
        .and_then(|v| crate::normalize_mini_app_url(&v))
        .is_some()
        || crate::v6_setting(state.store.as_ref(), "WEBUI_MINI_APP_URL")
            .await
            .ok()
            .flatten()
            .and_then(|v| crate::normalize_mini_app_url(&v))
            .is_some();
    if !mini_app_ok {
        return error(StatusCode::SERVICE_UNAVAILABLE, "miniAppUnavailable");
    }
    let owner = match port.mini_app_owner_id().filter(|&id| id > 0) {
        Some(id) => Some(id),
        None => state
            .store
            .get_v6_bot_config()
            .await
            .ok()
            .flatten()
            .map(|c| c.chat_id)
            .filter(|&id| id > 0),
    };
    if owner.is_none() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "miniAppUnavailable");
    }
    let body: TelegramAuthBody = match serde_json::from_slice(&raw_body) {
        Ok(b) => b,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalidRequest"),
    };
    let init_data = body.init_data.unwrap_or_default();
    match port.verify_mini_app_init_data_detailed(&init_data).await {
        Ok(crate::MiniAppAuthVerdict::Authorized) => {
            if port.mini_app_owner_id().is_some_and(|id| Some(id) != owner) {
                return error(StatusCode::FORBIDDEN, "miniAppForbidden");
            }
            let (token, expires_at) = state.issue_mini_app_session_for(owner);
            Json(json!({
                "ok": true,
                "token": token,
                "expiresAt": expires_at,
            }))
            .into_response()
        }
        Ok(crate::MiniAppAuthVerdict::Forbidden) => {
            if let Some(limit_resp) = crate::record_auth_failure_or_limit(&state, &peer_key) {
                return limit_resp;
            }
            error(StatusCode::FORBIDDEN, "miniAppForbidden")
        }
        Ok(crate::MiniAppAuthVerdict::Unauthorized) => {
            if let Some(limit_resp) = crate::record_auth_failure_or_limit(&state, &peer_key) {
                return limit_resp;
            }
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "miniAppUnauthorized" })),
            )
                .into_response()
        }
        Err(e) => internal_err(e),
    }
}

async fn handle_auth_logout(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.strip_prefix("Bearer ")
                .or_else(|| s.strip_prefix("bearer "))
        })
        .or_else(|| headers.get("x-webui-token").and_then(|v| v.to_str().ok()))
        .or(auth.token.as_deref());
    if let Some(tok) = supplied {
        state.revoke_mini_app_session(tok);
    }
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeBody {
    confirm: bool,
}
async fn handle_emoji_probe(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<ProbeBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.confirm {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Some(tg) = state.telegram.as_ref() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "telegramOffline");
    };
    {
        let Ok(mut slot) = state.emoji_probe.try_lock() else {
            return error(StatusCode::TOO_MANY_REQUESTS, "emojiProbeRateLimited");
        };
        let now = Utc::now().timestamp_millis();
        if slot.is_some_and(|(time, _)| now.saturating_sub(time) < 60_000) {
            return error(StatusCode::TOO_MANY_REQUESTS, "emojiProbeRateLimited");
        }
        *slot = Some((now, None));
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(20), tg.probe_custom_emoji()).await;
        if let Ok(Ok(supported)) = result {
            *slot = Some((now, Some(supported)));
            let key = if supported {
                "telegram-emoji-confirmed-at"
            } else {
                "telegram-emoji-unsupported-at"
            };
            if let Err(e) = state.store.set_app_setting(key, &now.to_string()).await {
                return internal_err(e);
            }
        } else {
            // Match `v6:TelegramEmojiProbe.ts:41-68`: record failure + retryAfter cooldown and return HTTP 200 snapshot.
            *slot = Some((now, None));
        }
    }
    handle_emoji_capability(State(state), headers, Query(auth)).await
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
    if !tg_on {
        return error(StatusCode::SERVICE_UNAVAILABLE, "telegramOffline");
    }
    let custom_emoji_on = crate::v6_setting(state.store.as_ref(), "WECHAT_CUSTOM_EMOJI_ENABLED")
        .await
        .ok()
        .flatten()
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        })
        .unwrap_or(true);
    let now_ms = Utc::now().timestamp_millis();
    const CONFIRM_TTL_MS: i64 = 24 * 60 * 60 * 1000;
    const REJECT_TTL_MS: i64 = 6 * 60 * 60 * 1000;
    // An enabled switch does not prove Telegram supports custom emoji.
    // Merge explicit probe timestamps (`app_settings`) with live per-chat bridge observations
    // (`app_kv["telegram-emoji-probe"]`, stored in Unix seconds) matching `v6:TelegramEmojiCapability.ts`.
    let mut verified = state
        .store
        .get_app_setting("telegram-emoji-confirmed-at")
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|ts| (0..CONFIRM_TTL_MS).contains(&(now_ms - *ts)));
    let mut unsupported = state
        .store
        .get_app_setting("telegram-emoji-unsupported-at")
        .await
        .ok()
        .flatten()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|ts| (0..REJECT_TTL_MS).contains(&(now_ms - *ts)));
    if let Ok(Some(raw)) = state.store.get_kv("telegram-emoji-probe").await
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        if let Some(obj) = val.get("confirmed").and_then(Value::as_object) {
            for v in obj.values() {
                if let Some(ts_sec) = v.as_i64() {
                    let ts_ms = ts_sec.saturating_mul(1000);
                    if (0..CONFIRM_TTL_MS).contains(&(now_ms - ts_ms)) {
                        verified = Some(verified.map_or(ts_ms, |prev| prev.max(ts_ms)));
                    }
                }
            }
        }
        if let Some(obj) = val.get("rejected").and_then(Value::as_object) {
            for v in obj.values() {
                if let Some(ts_sec) = v.as_i64() {
                    let ts_ms = ts_sec.saturating_mul(1000);
                    if (0..REJECT_TTL_MS).contains(&(now_ms - ts_ms)) {
                        unsupported = Some(unsupported.map_or(ts_ms, |prev| prev.max(ts_ms)));
                    }
                }
            }
        }
    }
    let checked = verified.max(unsupported);
    let supported = verified.is_some() && verified > unsupported;
    let expires_at = if supported {
        verified.map(|ts| ts + CONFIRM_TTL_MS)
    } else if unsupported.is_some() {
        unsupported.map(|ts| ts + REJECT_TTL_MS)
    } else {
        None
    };
    let policy = load_display_policy(state.store.as_ref()).await;
    let raw_mode = state
        .telegram
        .as_ref()
        .and_then(|tg| tg.mini_app_owner_id())
        .and_then(|id| policy.chats.get(&id.to_string()).cloned())
        .or_else(|| {
            std::env::var("TELEGRAM_DISPLAY_MODE")
                .ok()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(policy.global);
    let mode = if raw_mode == "inherit" || raw_mode.trim().is_empty() {
        "auto".to_string()
    } else {
        raw_mode
    };
    let effective = tg_on && custom_emoji_on && supported && mode != "compatible";
    let (probing, failed, retry) = match state.emoji_probe.try_lock() {
        Ok(probe) => match *probe {
            Some((ts, v)) => {
                let rem_ms = (60_000 - (now_ms - ts)).max(0);
                (false, v.is_none(), (rem_ms + 999) / 1000)
            }
            None => (false, false, 0),
        },
        Err(_) => (true, false, 0),
    };
    Json(json!({
        "available": tg_on,
        "enabled": custom_emoji_on,
        "mode":mode,
        "effective": effective,
        "state":if supported{"supported"}else if unsupported.is_some(){"unsupported"}else{"unknown"},
        "reason":if supported{"confirmed"}else if unsupported.is_some(){"rejected"}else{"notChecked"},
        "checkedAt": checked,
        "expiresAt": expires_at,
        "probing": probing,
        "retryAfter": retry,
        "lastProbeFailed": failed,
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
    let health = state
        .telegram
        .as_ref()
        .map(|p| p.polling_health())
        .unwrap_or(Value::Null);
    let tg_enabled = tg.as_ref().is_some_and(|t| t.enabled);
    let tg_online = tg_enabled && health["healthy"].as_bool().unwrap_or(true);
    let wechat_online = state.is_wechat_online(session.is_some());
    let mut payload = json!({
        "available": true,
        "wechatOnline": wechat_online,
        "telegramOnline": tg_online,
        "directoryAvailable": true,
        "mode": state.mode(),
        "telegramEnabled": tg_enabled,
        "wechat": {
            "online": wechat_online,
            "wxid": session.as_ref().map(|s| &s.wxid),
            "nickname": session.as_ref().map(|s| &s.nickname),
        },
        "telegram": tg,
    });
    if !health.is_null()
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("telegramPolling".into(), health);
    }
    Json(payload).into_response()
}

/// Exact `ContactsPage` contract for `GET /api/contacts?q=&kind=&offset=&order=`.
/// Merges `inbox` conversation summaries + `bindings` + `contacts` + `rooms` so all
/// existing `v6` conversations appear immediately with real titles & timestamps!
#[derive(Debug, Deserialize)]
pub(crate) struct V6ContactsQuery {
    pub(crate) q: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) order: Option<String>,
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
    let limit = q.limit.unwrap_or(60).clamp(1, 300);
    let kw =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
    let kind_filter = q.kind.as_deref().unwrap_or("all");
    if offset > 10000
        || kw.as_deref().is_some_and(|v| v.chars().count() > 100)
        || !matches!(
            kind_filter,
            "all"
                | "recent"
                | "group"
                | "groups"
                | "contact"
                | "contacts"
                | "person"
                | "official"
                | "service"
                | "enterprise"
                | "unknown"
        )
        || q.order.as_deref().is_some_and(|v| v != "letter")
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }

    let mut name_map: HashMap<String, (String, String)> = HashMap::new();
    let mut verify_flag_map: HashMap<String, Option<i32>> = HashMap::new();
    let mut avatar_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut aliases_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut push_alias = |wxid: &str, candidate: &str| {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            let list = aliases_map.entry(wxid.to_string()).or_default();
            if !list.iter().any(|s| s == trimmed) {
                list.push(trimmed.to_string());
            }
        }
    };
    if let Ok(bindings) = state.store.list_bindings().await {
        for b in bindings {
            if !b.title.trim().is_empty() {
                push_alias(&b.wxid, &b.title);
                name_map.insert(b.wxid, (b.title.clone(), b.title));
            }
        }
    }
    if let Ok(contacts) = state.store.list_contacts(None, 10000).await {
        for c in contacts {
            verify_flag_map.insert(c.wxid.clone(), c.verify_flag);
            if !c.avatar_url.trim().is_empty() {
                avatar_set.insert(c.wxid.clone());
            }
            push_alias(&c.wxid, c.display_name());
            push_alias(&c.wxid, &c.nickname);
            push_alias(&c.wxid, &c.remark);
            push_alias(&c.wxid, &c.alias);
            name_map.insert(
                c.wxid.clone(),
                (c.display_name().to_string(), c.nickname.clone()),
            );
        }
    }
    if let Ok(rooms) = state.store.list_rooms(None, 10000).await {
        for r in rooms {
            if !r.avatar_url.trim().is_empty() {
                avatar_set.insert(r.chatroom_id.clone());
            }
            push_alias(&r.chatroom_id, r.display_name());
            push_alias(&r.chatroom_id, &r.name);
            push_alias(&r.chatroom_id, &r.remark);
            name_map.insert(
                r.chatroom_id.clone(),
                (r.display_name().to_string(), r.name.clone()),
            );
        }
    }
    let official_hints: std::collections::HashSet<String> = state
        .store
        .list_kv_prefix("active-topic:")
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| {
            (v.trim() == "official")
                .then(|| k.strip_prefix("active-topic:").map(str::to_string))
                .flatten()
        })
        .collect();

    let mut convs = state
        .store
        .list_inbox_conversations(None, 10000)
        .await
        .unwrap_or_default();

    let mut cached = Vec::new();
    if kind_filter != "recent" {
        let active = convs
            .iter()
            .map(|c| &c.wxid)
            .collect::<std::collections::HashSet<_>>();
        for id in name_map.keys().filter(|wxid| !active.contains(wxid)) {
            cached.push(bridge_core::ConversationSummary {
                wxid: id.clone(),
                last_message_id: 0,
                last_body: String::new(),
                last_type: None,
                last_sender_name: None,
                last_direction: String::new(),
                last_timestamp: 0,
                message_count: 0,
            });
        }
        cached.sort_by(|a, b| {
            name_map[&a.wxid]
                .0
                .cmp(&name_map[&b.wxid].0)
                .then(a.wxid.cmp(&b.wxid))
        });
    }
    convs.extend(cached);
    let unsynced: HashMap<_, _> = state
        .store
        .get_unsynced_counts()
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();
    let service_types: HashMap<String, i32> = state
        .store
        .list_app_settings()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| {
            let wxid = k.strip_prefix("official-service-type:")?;
            let st = v.trim().parse::<i32>().ok()?;
            Some((wxid.to_string(), st))
        })
        .collect();
    let cached_avatar_urls = state.avatar_urls.read().await;
    let binding_avatars: std::collections::HashSet<String> = state
        .store
        .list_bindings()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|b| !b.avatar_hash.trim().is_empty())
        .map(|b| b.wxid)
        .collect();
    let mut all: Vec<Value> = Vec::with_capacity(convs.len());
    // Initialize all 6 category keys to 0 and track pre-kind `total` (matching `v6:contact-directory.ts:48,62`).
    let mut counts: HashMap<&'static str, usize> = HashMap::from([
        ("person", 0),
        ("group", 0),
        ("official", 0),
        ("service", 0),
        ("enterprise", 0),
        ("unknown", 0),
    ]);
    let mut pre_kind_total = 0usize;

    for c in convs {
        let is_group = c.wxid.ends_with("@chatroom") || c.wxid.ends_with("@im.chatroom");
        let vf = verify_flag_map.get(&c.wxid).copied().flatten();
        let category = if is_group {
            "group"
        } else if c.wxid.ends_with("@openim") {
            "enterprise"
        } else {
            match bridge_core::is_official_verify_flag(vf) {
                Some(true) => {
                    if service_types.get(&c.wxid).copied() == Some(1) {
                        "service"
                    } else {
                        "official"
                    }
                }
                Some(false) => "person",
                None => {
                    if let Some(&st) = service_types.get(&c.wxid) {
                        if st == 1 { "service" } else { "official" }
                    } else if official_hints.contains(&c.wxid) {
                        "official"
                    } else {
                        "unknown"
                    }
                }
            }
        };
        let (name, nickname) = name_map.get(&c.wxid).cloned().unwrap_or_else(|| {
            let fallback = c
                .last_sender_name
                .as_deref()
                .filter(|s| !s.trim().is_empty() && !is_group)
                .unwrap_or(&c.wxid);
            (fallback.to_string(), fallback.to_string())
        });

        if let Some(ref needle) = kw {
            let alias_hit = aliases_map.get(&c.wxid).is_some_and(|list| {
                list.iter()
                    .any(|a| bridge_core::matches_directory_query(a, needle))
            });
            let matches = alias_hit
                || bridge_core::matches_directory_query(&name, needle)
                || bridge_core::matches_directory_query(&nickname, needle)
                || c.wxid.to_ascii_lowercase().contains(needle);
            if !matches {
                continue;
            }
        }

        *counts.entry(category).or_insert(0) += 1;
        pre_kind_total += 1;

        let kind_ok = match kind_filter {
            "all" | "" | "recent" => true,
            "group" | "groups" => is_group,
            "contact" | "contacts" => !is_group,
            "person" => category == "person",
            "official" => category == "official",
            "service" => category == "service",
            "enterprise" => category == "enterprise",
            other => category == other,
        };
        if !kind_ok {
            continue;
        }

        let has_avatar = avatar_set.contains(&c.wxid)
            || cached_avatar_urls.contains_key(&c.wxid)
            || binding_avatars.contains(&c.wxid);
        let initial = bridge_core::contact_index_letter(&name);
        all.push(json!({
            "indexLetter": initial,
            "wxId": c.wxid,
            "name": name,
            "nickname": nickname,
            "kind": if is_group { "group" } else { "contact" },
            "category": category,
            "hasAvatar": has_avatar,
            "lastActivity": c.last_timestamp,
            "lastSequence": c.last_message_id,
            "lastBody": c.last_body,
            "lastType": c.last_type.unwrap_or_else(|| "text".into()),
            "unsyncedCount": unsynced.get(&c.wxid).copied().unwrap_or_default(),
        }));
    }
    drop(cached_avatar_urls);

    if q.order.as_deref() == Some("letter")
        || matches!(
            kind_filter,
            "person" | "official" | "service" | "enterprise" | "unknown" | "contacts" | "groups"
        )
    {
        all.sort_by(|a, b| {
            let key = |v: &Value| {
                let letter = v["indexLetter"].as_str().unwrap_or("#");
                (
                    letter == "#",
                    letter.to_string(),
                    v["name"].as_str().unwrap_or("").to_lowercase(),
                    v["wxId"].as_str().unwrap_or("").to_string(),
                )
            };
            key(a).cmp(&key(b))
        });
    }
    let filtered_total = all.len();
    let page: Vec<Value> = all.into_iter().skip(offset).take(limit).collect();
    let has_more = offset.saturating_add(page.len()) < filtered_total;

    Json(json!({
        "contacts": page,
        "hasMore": has_more,
        "offset": offset.saturating_add(page.len()),
        "directoryAvailable": true,
        "counts": counts,
        "total": pre_kind_total,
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

pub fn extract_source_xml(source: Option<&str>) -> Option<String> {
    let raw = source?.trim();
    if raw.is_empty() {
        return None;
    }
    let candidate = if raw.starts_with('{') {
        let v: Value = serde_json::from_str(raw).ok()?;
        v.get("xml")
            .or_else(|| v.get("Content"))
            .and_then(Value::as_str)?
            .to_string()
    } else if raw.contains('<') {
        raw.to_string()
    } else {
        return None;
    };
    let trimmed = candidate.trim();
    // Strip optional `<sender_wxid>:\n` group prefix before XML root
    if let Some(idx) = trimmed.find(":\n") {
        let after = trimmed[idx + 2..].trim_start();
        if after.starts_with('<') {
            return Some(after.to_string());
        }
    }
    Some(trimmed.to_string())
}

fn strip_simple_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

// v6 paths are one-based positions within the containing transcript
// ("root", "2", "2.3", ...), not indexes into a flattened list.
fn transcript_level(xml: &str) -> (bridge_core::ChatRecord, BTreeMap<usize, String>) {
    use quick_xml::{Reader, events::Event};
    let mut reader = Reader::from_str(xml);
    let mut result = String::new();
    let mut nested = BTreeMap::new();
    let mut start = 0;
    let mut index = 0;
    let mut in_item = false;
    loop {
        let before = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(tag)) if tag.name().as_ref().eq_ignore_ascii_case(b"dataitem") => {
                index += 1;
                in_item = true;
            }
            Ok(Event::End(tag)) if tag.name().as_ref().eq_ignore_ascii_case(b"dataitem") => {
                in_item = false
            }
            Ok(Event::Start(tag))
                if in_item
                    && matches!(
                        tag.name().as_ref(),
                        b"recordxml" | b"recorditem" | b"recordinfo"
                    ) =>
            {
                let Ok(span) = reader.read_to_end(tag.name()) else {
                    break;
                };
                let raw = xml[span.start as usize..span.end as usize].trim();
                let child = if let Some(text) = raw
                    .strip_prefix("<![CDATA[")
                    .and_then(|x| x.strip_suffix("]]>"))
                {
                    text.to_owned()
                } else if !raw.contains('<') {
                    quick_xml::escape::unescape(raw)
                        .unwrap_or_default()
                        .into_owned()
                } else {
                    raw.to_owned()
                };
                if !child.is_empty() {
                    nested.insert(index, child);
                }
                result.push_str(&xml[start..before]);
                start = reader.buffer_position() as usize;
            }
            Err(_) | Ok(Event::Eof) => break,
            _ => {}
        }
    }
    result.push_str(&xml[start..]);
    (bridge_core::parse_chat_record(&result), nested)
}
fn child_path(path: &str, id: usize) -> String {
    if path == "root" {
        id.to_string()
    } else {
        format!("{path}.{id}")
    }
}
pub fn select_transcript(input: &str, path: &str) -> Option<bridge_core::ChatRecord> {
    let mut current_xml = input.to_string();
    if !matches!(path, "root" | "0") {
        if path.len() > 80 || path.split('.').count() > 6 {
            return None;
        }
        for item in path.split('.') {
            let n = item.parse::<usize>().ok()?;
            let mut level = transcript_level(&current_xml);
            current_xml = level.1.remove(&n)?;
        }
    }
    Some(bridge_core::parse_chat_record_top_level(&current_xml))
}

fn build_transcript_json(xml: &str) -> Option<Value> {
    let app = bridge_core::parse_app_msg(xml)?;
    if app.record_item.trim().is_empty() {
        return None;
    }
    let mut budget = 300usize;
    let mut text_budget = 100 * 1024usize;
    transcript_json(&app.record_item, &app.title, "root", 0, &mut budget, &mut text_budget)
}

fn collect_flat_transcript_attachments(tr: &Value, out: &mut Vec<Value>) {
    if let Some(atts) = tr.get("attachments").and_then(Value::as_array) {
        for a in atts {
            out.push(a.clone());
        }
    }
    if let Some(children) = tr.get("children").and_then(Value::as_array) {
        for c in children {
            collect_flat_transcript_attachments(c, out);
        }
    }
}

fn extract_first_href(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let idx = lower.find("href=")?;
    let rest = html[idx + 5..].trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let inner = &rest[1..];
    let end = inner.find(quote)?;
    let url = inner[..end].replace("&amp;", "&");
    if url.starts_with("http://") || url.starts_with("https://") {
        Some(url)
    } else {
        None
    }
}

fn transcript_json(
    xml: &str,
    fallback: &str,
    path: &str,
    depth: usize,
    budget: &mut usize,
    text_budget: &mut usize,
) -> Option<Value> {
    if *budget == 0 || depth > 6 {
        return None;
    }
    let (mut rec, mut nested) = transcript_level(xml);
    let mut truncated = rec.entries.len() > *budget;
    rec.entries.truncate(*budget);
    *budget -= rec.entries.len();
    let mut children = Vec::new();
    let title = rec
        .title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!fallback.trim().is_empty()).then_some(fallback))
        .unwrap_or("聊天记录")
        .to_string();

    let mut entries = Vec::with_capacity(rec.entries.len());
    for e in &rec.entries {
        let nested_id = if let Some(child) = nested.remove(&e.index) {
            let key = child_path(path, e.index);
            if let Some(tree) =
                transcript_json(&child, "聊天记录", &key, depth + 1, budget, text_budget)
            {
                children.push(tree);
                Some(key)
            } else {
                truncated = true;
                None
            }
        } else {
            None
        };
        let plain = strip_simple_html_tags(&e.body_html);
        if plain.len() > *text_budget {
            truncated = true;
            break;
        }
        *text_budget -= plain.len();
        let time_str = if e.day.is_empty() {
            e.time.clone()
        } else if e.time.is_empty() {
            e.day.clone()
        } else {
            format!("{} {}", e.day, e.time)
        };
        let matched_att = e
            .image_id
            .as_deref()
            .and_then(|img_id| rec.attachments.iter().find(|a| a.id == img_id))
            .or_else(|| {
                rec.attachments
                    .iter()
                    .find(|a| a.id == e.index.to_string())
            });
        let att_id = e
            .image_id
            .clone()
            .or_else(|| matched_att.map(|a| a.id.clone()));
        let href = extract_first_href(&e.body_html);
        let entry_type = if nested_id.is_some() {
            "record"
        } else if let Some(att) = matched_att {
            match att.kind.as_str() {
                "image" => "image",
                "voice" => "voice",
                "video" => "video",
                "emoji" | "sticker" => "emoji",
                "file" => "file",
                _ => "file",
            }
        } else if e.is_image_only {
            "image"
        } else if href.is_some() {
            "link"
        } else if plain.starts_with("[语音]") {
            "voice"
        } else if plain.starts_with("[视频]") {
            "video"
        } else if plain.starts_with("[表情]") || plain.starts_with("[动画表情]") {
            "emoji"
        } else if plain.starts_with("[小程序]") {
            "mini_app"
        } else if plain.starts_with("[文件]") {
            "file"
        } else if plain.trim().is_empty() {
            "unknown"
        } else {
            "text"
        };
        let mut entry = json!({
            "id": e.index.to_string(),
            "sender": e.sender_name,
            "sourceName": e.sender_name,
            "time": time_str,
            "nestedId": nested_id,
            "type": entry_type,
            "text": plain,
            "attachmentId": att_id,
        });
        if let Some(u) = href
            && let Some(obj) = entry.as_object_mut()
        {
            obj.insert("url".into(), json!(u));
        }
        entries.push(entry);
    }

    let attachments: Vec<Value> = rec
        .attachments
        .iter()
        .map(|a| {
            json!({
                "path": path,
                "id": a.id,
                "type": a.kind,
                "name": a.file_name,
                "title": a.title,
                "size": a.data_len,
            })
        })
        .collect();

    let content = rec
        .entries
        .iter()
        .map(|e| {
            format!(
                "{}: {}",
                e.sender_name,
                strip_simple_html_tags(&e.body_html)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    Some(json!({
        "path": path,
        "title": title,
        "content": content,
        "entries": entries,
        "attachments": attachments,
        "children": children,
        "truncated": truncated,
    }))
}

/// Both v6 JSON source fields and the earlier Rust details metadata are
/// common in upgraded databases. Keep the two readers on the same rules.
fn revoke_receipt(msg: &InboxMessage) -> (i64, i64, i64) {
    fn positive(v: &Value) -> Option<i64> {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .filter(|n| *n > 0)
    }
    let src = msg
        .source
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_default();
    let detail = msg
        .details
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_default();
    let client = positive(&src["ClientMsgId"])
        .or_else(|| positive(&src["MsgId"]))
        .or_else(|| positive(&detail["clientMsgId"]))
        .unwrap_or(0);
    let ts = positive(&src["CreateTime"])
        .or_else(|| positive(&detail["createTime"]))
        .unwrap_or(msg.timestamp);
    let ts = if ts > 100_000_000_000 { ts / 1000 } else { ts };
    let app = positive(&src["AppType"]).or_else(|| {
        extract_source_xml(msg.source.as_deref())
            .and_then(|xml| bridge_core::parse_app_msg(&xml))
            .map(|a| a.app_type as i64)
            .filter(|&n| n > 0)
    });
    let file = app == Some(6)
        || (app.is_none()
            && matches!(msg.msg_type.as_deref(), Some("file" | "audio"))
            && matches!(positive(&src["MsgType"]), Some(49) | None));
    (client, ts, if file { 10800 } else { 120 })
}

struct MessageFormatCtx<'a> {
    known_avatars: Option<&'a std::collections::HashSet<String>>,
    wechat_online: bool,
    self_wxid: Option<&'a str>,
}

pub(crate) fn inbox_to_chat_message(m: InboxMessage) -> Value {
    inbox_to_chat_message_with_ctx(
        m,
        &MessageFormatCtx {
            known_avatars: None,
            wechat_online: true,
            self_wxid: None,
        },
    )
}

fn inbox_to_chat_message_with_ctx(m: InboxMessage, ctx: &MessageFormatCtx<'_>) -> Value {
    let (client_id, created_at, window) = revoke_receipt(&m);
    let article_revoked = m.revoke_status.as_deref() == Some("revoked");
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
    // Strip accidental transport XML stored in `body` for media rows.
    let is_media_type = matches!(
        msg_type.as_str(),
        "image" | "emoji" | "video" | "voice" | "file"
    );
    if is_media_type {
        let trimmed = body.trim_start();
        if trimmed.starts_with("<msg") || trimmed.starts_with("<?xml") {
            body.clear();
        }
    }

    let source_xml = extract_source_xml(m.source.as_deref());
    // Mark unrecoverable legacy rows (no cached attachmentId and no XML source) as unavailable
    // so WebUI displays a clean notice instead of firing doomed 404 requests.
    if is_media_type
        && m.attachment_id
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        && source_xml.is_none()
    {
        let mut obj = details
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        obj.insert("attachmentUnavailable".into(), json!(true));
        details = Some(Value::Object(obj));
    }
    let mut transcript: Option<Value> = None;

    if msg_type == "chat_histroy"
        && let Some(ref xml) = source_xml
    {
        transcript = build_transcript_json(xml);
    }

    let is_room_wx = m.wxid.ends_with("@chatroom") || m.wxid.ends_with("@im.chatroom");
    let rp_owned = ctx
        .self_wxid
        .is_none_or(|me| red_packet_owned_by_account(m.source.as_deref(), me));

    // Derive missing `details` cleanly from stored `source` XML for historical v6 & Rust rows.
    if let Some(ref xml) = source_xml {
        match msg_type.as_str() {
            "file" if details.is_none() => {
                if let Some(app) = bridge_core::parse_app_msg(xml) {
                    details = Some(json!({
                        "title": if app.title.is_empty() { body.clone() } else { app.title },
                        "size": app.total_len,
                    }));
                }
            }
            "link" | "official_account" | "article" if details.is_none() => {
                let articles = bridge_core::parse_official_articles_xml(xml);
                if !articles.is_empty() {
                    let first_title = articles[0].title.clone();
                    let first_desc = articles[0].digest.clone();
                    let first_url = articles[0].url.clone();
                    let first_cover = articles[0].cover_url.clone();
                    let mapped: Vec<Value> = articles
                        .into_iter()
                        .map(|a| {
                            json!({
                                "title": a.title,
                                "description": a.digest,
                                "coverUrl": a.cover_url,
                                "url": a.url,
                            })
                        })
                        .collect();
                    details = Some(json!({
                        "title": first_title,
                        "description": first_desc,
                        "url": first_url,
                        "coverUrl": first_cover,
                        "articles": mapped,
                    }));
                } else if let Some(app) = bridge_core::parse_app_msg(xml) {
                    let mut obj = json!({
                        "title": app.title,
                        "description": app.des,
                        "url": app.url,
                    });
                    if !app.thumb_url.trim().is_empty()
                        && let Some(map) = obj.as_object_mut()
                    {
                        map.insert("coverUrl".into(), json!(app.thumb_url.trim()));
                    }
                    details = Some(obj);
                }
            }
            "miniapp" if details.is_none() => {
                let mp = bridge_core::parse_mini_program_xml(xml);
                let title = if !mp.title.is_empty() {
                    mp.title
                } else {
                    body.clone()
                };
                details = Some(json!({
                    "title": title,
                    "description": if !mp.description.is_empty() { mp.description } else { mp.app_name },
                    "url": mp.web_url,
                }));
            }
            "location" if details.is_none() => {
                if let Some(loc) = bridge_core::parse_location_xml(xml) {
                    details = Some(json!({
                        "title": if !loc.poi_name.is_empty() { loc.poi_name } else { loc.label.clone() },
                        "description": loc.label,
                        "latitude": loc.latitude,
                        "longitude": loc.longitude,
                    }));
                }
            }
            "contact" if details.is_none() => {
                if let Some(card) = bridge_core::parse_friend_card_xml(xml) {
                    let title = if !card.nickname.trim().is_empty() {
                        card.nickname
                    } else if !card.alias.trim().is_empty() {
                        card.alias
                    } else {
                        card.username.clone()
                    };
                    details = Some(json!({
                        "title": title,
                        "wxId": card.username,
                    }));
                }
            }
            "quote" if details.is_none() => {
                if let Some(q) = bridge_core::parse_quote(xml) {
                    details = Some(json!({
                        "replyTo": {
                            "remoteId": q.refer_svrid,
                            "name": q.refer_displayname,
                            "preview": if q.refer_type == 1 { q.refer_content } else { "[引用消息]".into() },
                        }
                    }));
                }
            }
            "red_packet" => {
                let parsed_rp = bridge_core::parse_red_packet_xml(xml);
                let has_rp = details.as_ref().and_then(|d| d.get("redPacket")).is_some();
                if let Some(rp) = parsed_rp {
                    let rp_title = if !rp.wishing.trim().is_empty() {
                        rp.wishing.trim().to_string()
                    } else if !rp.title.trim().is_empty() {
                        rp.title.trim().to_string()
                    } else if !body.trim().is_empty() {
                        body.trim().to_string()
                    } else {
                        "微信红包".into()
                    };
                    let can_open = ctx.wechat_online
                        && !article_revoked
                        && rp_owned
                        && rp.is_claimable()
                        && !(m.direction == "outgoing" && !is_room_wx);
                    let mut rp_obj = json!({
                        "title": rp_title,
                        "canOpen": can_open,
                    });
                    if rp.cover_url.is_some()
                        && !article_revoked
                        && let Some(map) = rp_obj.as_object_mut()
                    {
                        map.insert(
                            "coverPath".into(),
                            json!(format!("/api/media/red-packet/{}", m.id)),
                        );
                    }
                    let mut obj = details
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default();
                    obj.insert("redPacket".into(), rp_obj);
                    details = Some(Value::Object(obj));
                } else if !has_rp {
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
                body.clear();
            }
            _ => {}
        }
    } else if msg_type == "red_packet" {
        let has_rp = details.as_ref().and_then(|d| d.get("redPacket")).is_some();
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
        body.clear();
    }
    let sender_name = clean_name(m.sender_name.as_deref());
    let sender_display = sender_name.clone().or_else(|| m.sender_id.clone());
    let sender_has_avatar = m.sender_id.as_deref().is_some_and(|sid| match ctx.known_avatars {
        Some(set) => set.contains(sid),
        None => true,
    });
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
    let has_remote = m
        .remote_id
        .as_deref()
        .is_some_and(|s| !s.is_empty() && s != "0");
    let own_account_match = match ctx.self_wxid {
        Some(me) if !me.is_empty() => m.sender_id.as_deref() == Some(me),
        _ => m.sender_id.as_deref().is_some_and(|s| !s.trim().is_empty()),
    };
    let revoke_unavailable_reason: Option<&'static str> =
        if m.direction != "outgoing" || !own_account_match {
            Some("revokeOwnOnly")
        } else if revoke_status == "revoked" {
        Some("revoked")
    } else if !matches!(m.status.as_str(), "sent" | "submitted") {
        Some("messageNotSubmitted")
    } else if !has_remote || client_id <= 0 || created_at <= 0 {
        Some("revokeUnavailable")
    } else if created_at > now_sec + 5 || now_sec.saturating_sub(created_at) >= window {
        Some("revokeExpired")
    } else if !matches!(revoke_status.as_str(), "none" | "unknown" | "failed") {
        Some("revokeUnavailable")
    } else {
        None
    };
    let can_revoke = revoke_unavailable_reason.is_none();
    let revoke_deadline = can_revoke.then(|| created_at + window);
    let status = if m.direction == "outgoing" && m.status == "sent" {
        "submitted".to_string()
    } else {
        m.status
    };
    if matches!(msg_type.as_str(), "link" | "official_account" | "article") {
        covers::enrich(&mut details, m.source.as_deref(), m.id, article_revoked);
    }
    let mut flat_tr_attachments = Vec::new();
    if let Some(ref tr) = transcript {
        collect_flat_transcript_attachments(tr, &mut flat_tr_attachments);
    }
    let mut out = json!({
        "id": m.id,
        "requestId": m.request_id,
        "wxId": m.wxid,
        "remoteId": m.remote_id,
        "senderId": m.sender_id,
        "senderName": sender_name,
        "senderDisplayName": sender_display,
        "senderHasAvatar": sender_has_avatar,
        "body": body,
        "bodyFormat": m.body_format,
        "direction": if m.direction == "outgoing" { "outgoing" } else { "incoming" },
        "type": msg_type,
        "status": status,
        "timestamp": ts_sec,
        "attachmentId": m.attachment_id,
        "telegramStatus": m.telegram_status.as_deref().unwrap_or("skipped"),
        "telegramTracked": matches!(
            m.telegram_status.as_deref(),
            Some("synced" | "sent" | "pending" | "queued" | "failed" | "unknown" | "unverified" | "syncing")
        ),
        "revokeStatus": revoke_status,
        "revokeTelegramStatus": m.revoke_telegram_status.as_deref().unwrap_or("none"),
        "revokeWindowSeconds": window,
        "canRevoke": can_revoke,
        "revokeDeadline": revoke_deadline,
        "revokeUnavailableReason": revoke_unavailable_reason,
        "details": details,
    });
    if let Some(tr) = transcript
        && let Some(map) = out.as_object_mut()
    {
        map.insert("transcript".into(), tr);
    }
    if !flat_tr_attachments.is_empty()
        && let Some(map) = out.as_object_mut()
    {
        map.insert("transcriptAttachments".into(), json!(flat_tr_attachments));
    }
    out
}

async fn load_message_format_context(
    state: &WebUiState,
    rows: &[InboxMessage],
) -> (std::collections::HashSet<String>, bool, Option<String>) {
    let mut avatars = std::collections::HashSet::new();
    let cached_urls = state.avatar_urls.read().await;
    let sender_ids: std::collections::HashSet<&str> = rows
        .iter()
        .filter_map(|r| r.sender_id.as_deref())
        .collect();
    for sid in sender_ids {
        if cached_urls.contains_key(sid) {
            avatars.insert(sid.to_string());
        } else if let Ok(Some(c)) = state.store.get_contact(sid).await
            && !c.avatar_url.trim().is_empty()
        {
            avatars.insert(sid.to_string());
        }
    }
    drop(cached_urls);
    let session = state.store.get_session().await.ok().flatten();
    let wechat_online = state.is_wechat_online(session.is_some());
    (avatars, wechat_online, session.map(|s| s.wxid))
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
        let query = q.q.as_deref().unwrap_or("").trim();
        if query.chars().count() > 100 || wxid.chars().count() > 256 {
            return error(StatusCode::BAD_REQUEST, "invalidRequest");
        }
        let rows_res = if query.is_empty() {
            state
                .store
                .list_inbox_messages(wxid, before, limit + 1)
                .await
        } else {
            state
                .store
                .search_inbox(wxid, query, before, limit + 1)
                .await
        };
        match rows_res {
            Ok(mut rows) => {
                let has_more = rows.len() > limit as usize;
                if has_more {
                    rows.remove(0);
                }
                // Enrich group sender names from cached contacts remarks & room_members so raw wxids / "undefined" never leak.
                if wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom") {
                    let mut member_map: HashMap<String, String> = HashMap::new();
                    if let Ok(members) = state.store.list_room_members(wxid).await {
                        for mb in members {
                            if let Some(best) = clean_name(Some(mb.best_name())) {
                                member_map.insert(mb.wxid, best);
                            }
                        }
                    }
                    let sender_ids: std::collections::HashSet<String> = rows
                        .iter()
                        .filter_map(|r| r.sender_id.clone())
                        .collect();
                    for sid in sender_ids {
                        if let Ok(Some(c)) = state.store.get_contact(&sid).await
                            && let Some(rem) = clean_name(Some(&c.remark))
                        {
                            member_map.insert(sid, rem);
                        }
                    }
                    for row in &mut rows {
                        if let Some(sid) = row.sender_id.as_deref()
                            && let Some(best) = member_map.get(sid)
                        {
                            row.sender_name = Some(best.clone());
                        }
                    }
                }
                let next_before = rows.first().map(|m| m.id).unwrap_or(0);
                let (avatars, wechat_online, self_wxid) =
                    load_message_format_context(&state, &rows).await;
                let fmt_ctx = MessageFormatCtx {
                    known_avatars: Some(&avatars),
                    wechat_online,
                    self_wxid: self_wxid.as_deref(),
                };
                let messages: Vec<Value> = rows
                    .into_iter()
                    .map(|r| inbox_to_chat_message_with_ctx(r, &fmt_ctx))
                    .collect();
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
        match state
            .store
            .list_inbox_conversations(q.q.as_deref(), limit)
            .await
        {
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
    q: Option<String>,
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
    let Some(wxid) = q
        .wx_id
        .as_deref()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256)
    else {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    };
    let filter = q.q.as_deref().unwrap_or("").trim().to_lowercase();
    let ids = q
        .ids
        .as_deref()
        .unwrap_or("")
        .split(',')
        .collect::<Vec<_>>();
    if ids.len() > 100 || filter.chars().count() > 100 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let mut member_map: HashMap<String, String> = HashMap::new();
    if (wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom"))
        && let Ok(members) = state.store.list_room_members(wxid).await
    {
        for mb in members {
            if let Some(best) = clean_name(Some(mb.best_name())) {
                member_map.insert(mb.wxid, best);
            }
        }
    }
    let mut matched_rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in ids {
        let Some(id) = raw
            .parse::<i64>()
            .ok()
            .filter(|v| *v > 0 && *v <= 9007199254740991)
        else {
            return error(StatusCode::BAD_REQUEST, "invalidRequest");
        };
        if seen.insert(id)
            && let Some(mut row) = match state.store.get_inbox_message(id).await {
                Ok(v) => v,
                Err(e) => return internal_err(e),
            }
            && row.hidden == 0
            && row.wxid == wxid
        {
            if wxid.ends_with("@chatroom")
                && let Some(sid) = row.sender_id.as_deref()
            {
                if let Ok(Some(c)) = state.store.get_contact(sid).await
                    && let Some(rem) = clean_name(Some(&c.remark))
                {
                    row.sender_name = Some(rem);
                } else if let Some(best) = member_map.get(sid) {
                    row.sender_name = Some(best.clone());
                }
            }
            if filter.is_empty()
                || row.body.to_lowercase().contains(&filter)
                || row
                    .sender_name
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase().contains(&filter))
            {
                matched_rows.push(row);
            }
        }
    }
    let (avatars, wechat_online, self_wxid) =
        load_message_format_context(&state, &matched_rows).await;
    let fmt_ctx = MessageFormatCtx {
        known_avatars: Some(&avatars),
        wechat_online,
        self_wxid: self_wxid.as_deref(),
    };
    let messages: Vec<Value> = matched_rows
        .into_iter()
        .map(|r| inbox_to_chat_message_with_ctx(r, &fmt_ctx))
        .collect();
    Json(json!({ "messages": messages, "serverTime": server_time })).into_response()
}

#[derive(Debug, Deserialize)]
struct V6LocateQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    id: Option<i64>,
    #[serde(rename = "remoteId", alias = "remoteid")]
    remote_id: Option<String>,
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
    if q.wx_id.trim().is_empty() || q.wx_id.chars().count() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let remote_trimmed = q
        .remote_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(rem) = remote_trimmed {
        let valid_remote = rem.len() <= 64
            && (rem.bytes().all(|b| b.is_ascii_digit())
                || rem
                    .strip_prefix("legacy:")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                || rem
                    .strip_prefix("revoke:")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())));
        if !valid_remote {
            return error(StatusCode::BAD_REQUEST, "invalidRequest");
        }
    }
    let has_id = q.id.is_some_and(|id| id > 0);
    let has_remote = remote_trimmed.is_some();
    if !has_id && !has_remote {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let target = if let Some(id) = q.id.filter(|id| *id > 0) {
        state
            .store
            .get_inbox_message(id)
            .await
            .ok()
            .flatten()
            .filter(|m| remote_trimmed.is_none_or(|r| m.remote_id.as_deref() == Some(r)))
    } else if let Some(remote) = remote_trimmed {
        match state.store.get_inbox_by_remote(&q.wx_id, remote).await {
            Ok(v) => v,
            Err(e) => return internal_err(e),
        }
    } else {
        None
    };
    let Some(target) = target.filter(|m| m.hidden == 0 && m.wxid == q.wx_id) else {
        return error(StatusCode::NOT_FOUND, "messageMissing");
    };
    let resolved_target = target.id;
    let mut rows = match state
        .store
        .list_inbox_messages(&q.wx_id, Some(target.id), 26)
        .await
    {
        Ok(v) => v,
        Err(e) => return internal_err(e),
    };
    let has_more = rows.len() > 25;
    if has_more {
        rows.remove(0);
    }
    let mut newer = match state.store.inbox_next(&q.wx_id, target.id, 25).await {
        Ok(v) => v,
        Err(e) => return internal_err(e),
    };
    let has_newer = newer.len() > 24;
    newer.truncate(24);
    rows.push(target);
    rows.extend(newer);
    let before = rows.first().map(|m| m.id).unwrap_or(0);
    if q.wx_id.ends_with("@chatroom") || q.wx_id.ends_with("@im.chatroom") {
        let mut member_map: HashMap<String, String> = HashMap::new();
        if let Ok(members) = state.store.list_room_members(&q.wx_id).await {
            for mb in members {
                if let Some(best) = clean_name(Some(mb.best_name())) {
                    member_map.insert(mb.wxid, best);
                }
            }
        }
        if let Ok(contacts) = state.store.list_contacts(None, 10000).await {
            for c in contacts {
                if let Some(remark) = clean_name(Some(&c.remark)) {
                    member_map.insert(c.wxid, remark);
                }
            }
        }
        for row in &mut rows {
            if let Some(sid) = row.sender_id.as_deref()
                && let Some(best) = member_map.get(sid)
            {
                row.sender_name = Some(best.clone());
            }
        }
    }
    let (avatars, wechat_online, self_wxid) = load_message_format_context(&state, &rows).await;
    let fmt_ctx = MessageFormatCtx {
        known_avatars: Some(&avatars),
        wechat_online,
        self_wxid: self_wxid.as_deref(),
    };
    let messages: Vec<Value> = rows
        .into_iter()
        .map(|r| inbox_to_chat_message_with_ctx(r, &fmt_ctx))
        .collect();
    Json(json!({
        "messages": messages,
        "serverTime": Utc::now().timestamp(),
        "hasMore": has_more,
        "hasNewer": has_newer,
        "before": before,
        "targetId": resolved_target,
    }))
    .into_response()
}

#[derive(Debug, Deserialize, serde::Serialize, Default)]
struct V6SendMentions {
    #[serde(rename = "memberIds", default)]
    member_ids: Vec<String>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    inline: bool,
}

#[derive(Debug, Deserialize, serde::Serialize, Default)]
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

pub(super) fn is_valid_request_id(id: &str) -> bool {
    (16..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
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
    if req.wx_id.trim().is_empty() || req.wx_id.chars().count() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Some(rid) = req.request_id.as_deref() else {
        return error(StatusCode::BAD_REQUEST, "invalidRequestId");
    };
    if !is_valid_request_id(rid) {
        return error(StatusCode::BAD_REQUEST, "invalidRequestId");
    }
    let mut response = submit(&state, req).await;
    if response.status().is_success() {
        *response.status_mut() = StatusCode::ACCEPTED;
    }
    response
}

fn error(code: StatusCode, message: &str) -> Response {
    (code, Json(json!({"error":message}))).into_response()
}

pub(crate) fn fingerprint(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

// Reserve before invoking Pad: a crash between Pad and SQLite/PG must not
// cause a subsequent retry to send again. Store only the resulting row ID.
async fn submit(state: &WebUiState, req: V6SendMessageBody) -> Response {
    submit_with_options(state, req, false).await
}

async fn submit_with_options(
    state: &WebUiState,
    mut req: V6SendMessageBody,
    allow_uncached_official: bool,
) -> Response {
    req.wx_id = req.wx_id.trim().to_owned();
    let raw_text_opt = req.text.take().or_else(|| req.body.take());
    if raw_text_opt.as_deref().is_some_and(|s| s.len() > 20_000) {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "tooLarge");
    }
    // Preserve intentional leading/trailing whitespace in outbound text (`v6:server.ts:668`),
    // checking `.trim().is_empty()` only for emptiness validation.
    req.text = raw_text_opt;
    req.body = None;
    let request_id = req
        .request_id
        .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
        .clone();
    if !is_valid_request_id(&request_id) {
        return error(StatusCode::BAD_REQUEST, "invalidRequestId");
    }
    let text = req
        .text
        .as_deref()
        .or(req.body.as_deref())
        .unwrap_or("");
    let attachment_id = req
        .attachment_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if let Some(ref att) = attachment_id
        && !is_strict_media_uuid(att)
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if req.wx_id.trim().is_empty() || (text.trim().is_empty() && attachment_id.is_none()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidRequest" })),
        )
            .into_response();
    }
    if let Some(ref mut m) = req.mentions {
        let mut deduped: Vec<String> = m
            .member_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        deduped.sort();
        deduped.dedup();
        m.member_ids = deduped;
        m.inline = (m.all || !m.member_ids.is_empty()) && m.inline;
    }
    let raw_input_text = text.to_string();
    let target_wxid = req.wx_id.trim();
    // Check existing requestId replay BEFORE live session / recipient / quote / mention / media checks
    // (`v6:src/webui/messages.ts:778-783`).
    if let Ok(Some(prev)) = state.store.find_inbox_by_request(&request_id).await {
        let prev_details: Value = prev
            .details
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        let prev_text = prev_details
            .get("mentions")
            .and_then(|_| prev_details.get("text").and_then(Value::as_str))
            .unwrap_or(prev.body.as_str())
            .trim();
        let prev_att = prev.attachment_id.as_deref().unwrap_or("").trim();
        let cur_att = attachment_id.as_deref().unwrap_or("").trim();
        let prev_reply_id = prev_details
            .pointer("/replyTo/id")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let cur_reply_id = req.reply_to_id.unwrap_or(0);
        let prev_mentions_all = prev_details
            .pointer("/mentions/all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut prev_mention_ids: Vec<String> = prev_details
            .pointer("/mentions/members")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("wxId").and_then(Value::as_str).map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        prev_mention_ids.sort();
        prev_mention_ids.dedup();
        let prev_mentions_inline = (prev_mentions_all || !prev_mention_ids.is_empty())
            && prev_details
                .pointer("/mentions/inline")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let cur_mentions_all = req.mentions.as_ref().is_some_and(|m| m.all);
        let cur_mention_ids: Vec<String> = req
            .mentions
            .as_ref()
            .map(|m| m.member_ids.clone())
            .unwrap_or_default();
        let cur_mentions_inline = (cur_mentions_all || !cur_mention_ids.is_empty())
            && req.mentions.as_ref().is_some_and(|m| m.inline);
        let same_payload = prev.wxid == target_wxid
            && prev_att == cur_att
            && prev_reply_id == cur_reply_id
            && prev_mentions_all == cur_mentions_all
            && prev_mentions_inline == cur_mentions_inline
            && prev_mention_ids == cur_mention_ids
            && (prev_text == text || (!cur_att.is_empty() && text.is_empty()));
        if !same_payload {
            return error(StatusCode::CONFLICT, "requestConflict");
        }
        if prev.hidden == 0 {
            return Json(inbox_to_chat_message(prev)).into_response();
        }
        return error(StatusCode::CONFLICT, "requestAlreadyProcessed");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let is_room = target_wxid.ends_with("@chatroom") || target_wxid.ends_with("@im.chatroom");
    let recipient_known = if is_room {
        state.store.get_room(target_wxid).await.ok().flatten().is_some()
            || state.store.get_contact(target_wxid).await.ok().flatten().is_some()
            || state.store.get_binding_by_wxid(target_wxid).await.ok().flatten().is_some()
    } else {
        target_wxid == "filehelper"
            || target_wxid == session.wxid
            || (allow_uncached_official && target_wxid.starts_with("gh_"))
            || state.store.get_contact(target_wxid).await.ok().flatten().is_some()
            || state.store.get_binding_by_wxid(target_wxid).await.ok().flatten().is_some()
            || state.store.is_official_topic_wxid(target_wxid).await.unwrap_or(false)
    };
    if !recipient_known {
        return error(StatusCode::NOT_FOUND, "recipientMissing");
    }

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

    // Disallow unverified raw client quote fields without `replyToId`.
    if req.reply_to_id.is_none()
        && (req.quote_msg_id.is_some()
            || req.quote_sender.is_some()
            || req.quote_content.is_some())
    {
        return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
    }
    let quoting = req.reply_to_id.is_some();
    if text.chars().count() > 4000 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if attachment_id.is_some() {
        if !text.trim().is_empty() {
            return error(StatusCode::BAD_REQUEST, "attachmentTextSeparate");
        }
        if quoting {
            return error(StatusCode::BAD_REQUEST, "quoteTextOnly");
        }
        if !at_csv.is_empty() {
            return error(StatusCode::BAD_REQUEST, "mentionsTextOnly");
        }
    }
    let is_room_target =
        req.wx_id.ends_with("@chatroom") || req.wx_id.ends_with("@im.chatroom");
    if !at_csv.is_empty() {
        if quoting {
            return error(StatusCode::BAD_REQUEST, "quoteMentionsUnsupported");
        }
        if !is_room_target {
            return error(StatusCode::BAD_REQUEST, "mentionsGroupOnly");
        }
        if let Some(m) = req.mentions.as_ref() {
            if m.all && !m.member_ids.is_empty() {
                return error(StatusCode::BAD_REQUEST, "mentionAllExclusive");
            }
            if m.member_ids.len() > 20
                || m.member_ids
                    .iter()
                    .any(|id| id.is_empty() || id.contains(',') || id == "notify@all")
            {
                return error(StatusCode::BAD_REQUEST, "invalidMentions");
            }
        }
    }

    let mut quote_msg_type: i32 = 1;
    let mut quote_msg_id: Option<String> = None;
    let mut quote_sender: Option<String> = None;
    let mut quote_name: Option<String> = None;
    let mut quote_content: Option<String> = None;
    let mut quote_preview: Option<String> = None;
    if let Some(rid) = req.reply_to_id {
        if rid <= 0 {
            return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
        }
        let Ok(Some(target)) = state.store.get_inbox_message(rid).await else {
            return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
        };
        if target.wxid != req.wx_id {
            return error(StatusCode::BAD_REQUEST, "quoteWrongConversation");
        }
        if target.hidden != 0
            || target.revoke_status.as_deref() == Some("revoked")
            || !matches!(target.status.as_str(), "received" | "submitted" | "sent")
            || target.msg_type.as_deref() == Some("revoke_notice")
        {
            return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
        }
        quote_msg_type = match target.msg_type.as_deref() {
            Some("image") => 3,
            Some("voice") => 34,
            Some("video") => 43,
            Some("emoji" | "sticker") => 47,
            Some("location") => 48,
            Some("contact") => 42,
            Some(
                "file" | "audio" | "link" | "quote" | "chat_histroy" | "red_packet" | "transfer"
                | "solitaire" | "miniapp" | "mini_app" | "video_channel",
            ) => 49,
            _ => 1,
        };
        quote_msg_id = target.remote_id;
        quote_name = target.sender_name;
        quote_sender = target.sender_id.filter(|s| !s.trim().is_empty());
        if target.direction == "outgoing"
            && quote_sender
                .as_deref()
                .is_none_or(|s| s.ends_with("@chatroom") || s.ends_with("@im.chatroom"))
        {
            quote_sender = Some(session.wxid.clone());
        } else if is_room_target
            && quote_sender
                .as_deref()
                .is_none_or(|s| s.ends_with("@chatroom") || s.ends_with("@im.chatroom"))
        {
            return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
        }
        // Keep human-readable `quote_preview` separate from raw WeChat XML `quote_content`
        // so AES keys / CDN URLs never leak into `details.replyTo.preview` (`v6:quotes.ts:14-22`).
        let human_preview = if !target.body.trim().is_empty() {
            target.body.trim().chars().take(500).collect::<String>()
        } else {
            format!("[{}]", target.msg_type.as_deref().unwrap_or("消息"))
        };
        quote_preview = Some(human_preview);
        let raw_refer = if quote_msg_type != 1 {
            extract_source_xml(target.source.as_deref()).map(|s| {
                let (_, rest) = bridge_core::split_group_sender(&target.wxid, &s);
                rest.to_string()
            })
        } else {
            None
        };
        quote_content = Some(raw_refer.unwrap_or(target.body));
    }
    if quoting
        && quote_msg_id
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            == 0
    {
        return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
    }
    let mut rendered = String::new();
    let mut mention_members: Vec<Value> = Vec::new();
    if let Some(mentions) = &req.mentions {
        if mentions.all && !mentions.inline {
            rendered.push_str("@所有人\u{2005}");
        }
        let mut refreshed_members = false;
        for id in &mentions.member_ids {
            let mut member_opt = state
                .store
                .get_room_member(&req.wx_id, id)
                .await
                .ok()
                .flatten();
            if member_opt.is_none() && !refreshed_members && req.wx_id.ends_with("@chatroom") {
                refreshed_members = true;
                if let Ok((fetched, avatars)) = state
                    .wx
                    .get_chatroom_members_with_avatars(&session.wxid, &req.wx_id)
                    .await
                    && !fetched.is_empty()
                {
                    if !avatars.is_empty() {
                        state.avatar_urls.write().await.extend(avatars);
                    }
                    let _ = state.store.upsert_room_members(&fetched).await;
                    member_opt = fetched.into_iter().find(|m| m.wxid == *id);
                }
            }
            let Some(member) = member_opt else {
                return error(StatusCode::BAD_REQUEST, "mentionMemberMissing");
            };
            let best = member.best_name().to_string();
            if !mentions.inline {
                rendered.push_str(&format!("@{best}\u{2005}"));
            }
            mention_members.push(json!({
                "wxId": id,
                "name": best,
                "nickname": member.nickname,
                "displayName": member.display_name,
            }));
        }
    }
    rendered.push_str(text);
    let text = rendered.as_str();
    if text.chars().count() > 4000 {
        return error(StatusCode::BAD_REQUEST, "mentionTextTooLong");
    }
    if let Some(id) = attachment_id.as_deref()
        && resolve_media_file(id).is_none()
    {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    }
    // Pre-read and transcode attachment BEFORE reserving the requestId so local I/O or
    // ffmpeg failures never leave a requestId permanently stuck as `Pending`.
    enum PreparedMediaSend {
        Voice { silk: Vec<u8>, dur_ms: u32 },
        Emoji { bytes: Vec<u8> },
        Image { bytes: Vec<u8> },
        Video { bytes: Vec<u8>, thumb: Vec<u8>, dur_sec: u32 },
        File { name: String, bytes: Vec<u8> },
    }
    let mut sent_msg_type = "text".to_string();
    let mut sent_body = text.to_string();
    let mut att_detail: Option<(String, usize, String)> = None;
    let prepared_media = if let Some(ref att_id) = attachment_id {
        let Some(file_path) = resolve_media_file(att_id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "mediaMissing" })),
            )
                .into_response();
        };
        let bytes = match tokio::fs::read(&file_path).await {
            Ok(b) => b,
            Err(e) => return internal_err(e.into()),
        };
        let meta = read_media_meta(state, att_id).await;
        let orig_name = meta
            .as_ref()
            .and_then(|m| m.get("name").and_then(Value::as_str))
            .unwrap_or(att_id)
            .to_string();
        let meta_kind = meta
            .as_ref()
            .and_then(|m| m.get("kind").and_then(Value::as_str))
            .unwrap_or("");
        let (mime, ext) = detect_mime_and_ext(&bytes, Some(&orig_name));
        att_detail = Some((orig_name.clone(), bytes.len(), mime.to_string()));
        if meta_kind == "voice" {
            sent_msg_type = "voice".into();
            sent_body = String::new();
            let (silk, probed_ms) = match state.media.audio_to_silk(&bytes, ext).await {
                Ok(v) => v,
                Err(e) => return internal_err(e),
            };
            let dur_ms = probed_ms.clamp(1000, 60_000) as u32;
            Some(PreparedMediaSend::Voice { silk, dur_ms })
        } else if mime == "image/gif" || orig_name.to_ascii_lowercase().ends_with(".gif") {
            sent_msg_type = "emoji".into();
            if sent_body.is_empty() {
                sent_body = String::new();
            }
            Some(PreparedMediaSend::Emoji { bytes })
        } else if mime.starts_with("image/") {
            sent_msg_type = "image".into();
            if sent_body.is_empty() {
                sent_body = String::new();
            }
            let send_bytes = if matches!(mime, "image/jpeg" | "image/png") {
                bytes
            } else {
                bridge_media::convert_image_to_png(&bytes).unwrap_or(bytes)
            };
            Some(PreparedMediaSend::Image { bytes: send_bytes })
        } else if meta_kind == "video" || mime.starts_with("video/") {
            let thumb = state
                .media
                .extract_video_thumbnail_jpeg(&bytes)
                .await
                .unwrap_or_default();
            let dur_sec = state
                .media
                .probe_duration_ms(&bytes, ext)
                .await
                .map(|ms| ((ms + 500) / 1000).clamp(1, 3600) as u32)
                .unwrap_or(5);
            sent_msg_type = "video".into();
            Some(PreparedMediaSend::Video {
                bytes,
                thumb,
                dur_sec,
            })
        } else {
            sent_msg_type = if meta_kind == "audio" || mime.starts_with("audio/") {
                "audio".into()
            } else {
                "file".into()
            };
            if sent_body.is_empty() {
                sent_body = orig_name.clone();
            }
            Some(PreparedMediaSend::File {
                name: orig_name,
                bytes,
            })
        }
    } else {
        None
    };

    let signature = fingerprint(&json!([session.wxid, &req]));
    match state.store.reserve_send(&request_id, &signature).await {
        Err(e) => return internal_err(e),
        Ok(SendReservation::Conflict) => return error(StatusCode::CONFLICT, "requestConflict"),
        Ok(SendReservation::Pending) => return error(StatusCode::CONFLICT, "requestPending"),
        Ok(SendReservation::Completed(saved)) => {
            if let Ok(id) = saved.parse::<i64>()
                && let Ok(Some(row)) = state.store.get_inbox_message(id).await
                && row.request_id.as_deref() == Some(request_id.as_str())
                && row.hidden == 0
            {
                return Json(inbox_to_chat_message(row)).into_response();
            }
            return error(StatusCode::CONFLICT, "requestAlreadyProcessed");
        }
        Ok(SendReservation::Fresh) => {}
    }
    let receipt = if let Some(media_send) = prepared_media {
        match media_send {
            PreparedMediaSend::Voice { silk, dur_ms } => {
                state
                    .wx
                    .send_voice(&session.wxid, req.wx_id.trim(), &silk, dur_ms, 4)
                    .await
            }
            PreparedMediaSend::Emoji { bytes } => {
                state
                    .wx
                    .send_emoji_bytes(&session.wxid, req.wx_id.trim(), &bytes)
                    .await
            }
            PreparedMediaSend::Image { bytes } => {
                state
                    .wx
                    .send_image(&session.wxid, req.wx_id.trim(), &bytes)
                    .await
            }
            PreparedMediaSend::Video {
                bytes,
                thumb,
                dur_sec,
            } => {
                state
                    .wx
                    .send_video(&session.wxid, req.wx_id.trim(), &bytes, &thumb, dur_sec)
                    .await
            }
            PreparedMediaSend::File { name, bytes } => {
                state
                    .wx
                    .send_file(&session.wxid, req.wx_id.trim(), &name, bytes)
                    .await
            }
        }
    } else if let Some(qid) = quote_msg_id.as_deref() {
        state
            .wx
            .send_quote_reply_typed(
                &session.wxid,
                req.wx_id.trim(),
                text,
                quote_msg_type,
                qid,
                quote_sender.as_deref().unwrap_or(req.wx_id.trim()),
                quote_name.as_deref().unwrap_or(""),
                quote_content.as_deref().unwrap_or(""),
            )
            .await
    } else {
        state
            .wx
            .send_text(&session.wxid, req.wx_id.trim(), text, &at_csv)
            .await
    };

    let (receipt, clearly_rejected) = match receipt {
        Ok(r) => (r, false),
        Err(ref e) => {
            let em = e.to_string().to_ascii_lowercase();
            let uncertain = em.contains("timeout")
                || em.contains("timed out")
                || em.contains("connect")
                || em.contains("connection")
                || em.contains("eof")
                || em.contains("500")
                || em.contains("502")
                || em.contains("503")
                || em.contains("504");
            let rejected = !uncertain && em.contains("failed (");
            tracing::warn!(
                error = %e,
                rejected,
                "Pad submission returned no confirmed receipt"
            );
            (wechat_pad::types::SendReceipt::default(), rejected)
        }
    };
    let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|n| n != 0);

    let self_name = if !session.nickname.trim().is_empty() {
        session.nickname.clone()
    } else if is_room_target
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
    let client_id = receipt
        .client_msg_id
        .filter(|id| *id > 0)
        .or_else(|| (receipt.msg_id > 0).then_some(receipt.msg_id));
    let mut details = json!({"origin":"webui","clientMsgId":client_id,"createTime":ts_sec});
    if let Some((title, size, mime)) = att_detail {
        details["title"] = json!(title);
        details["size"] = json!(size);
        details["mime"] = json!(mime);
    }
    if let Some(ref m) = req.mentions
        && (m.all || !m.member_ids.is_empty())
    {
        details["text"] = json!(raw_input_text);
        details["mentions"] = json!({
            "all": m.all,
            "inline": m.inline,
            "members": mention_members,
        });
    }
    if let Some(parent) = req.reply_to_id {
        details["replyTo"] =
            json!({"id":parent,"remoteId":quote_msg_id,"name":quote_name,"preview":quote_preview});
    }
    let wire_type = match sent_msg_type.as_str() {
        "voice" => 34,
        "video" => 43,
        "image" => 3,
        "emoji" => 47,
        "file" | "audio" => 49,
        _ if quoting => 49,
        _ => 1,
    };
    let source = json!({"MsgType":wire_type,"AppType":if quoting{57}else if wire_type==49{6}else{0},
        "ClientMsgId":client_id.map(|n|n.to_string()),"MsgId":receipt.msg_id.to_string(),"CreateTime":ts_sec,
        "FromUserName":session.wxid,"ToUserName":req.wx_id,"NewMsgId":receipt.new_msg_id});
    let mut msg = InboxMessage {
        id: 0,
        request_id: req.request_id,
        wxid: req.wx_id.trim().to_string(),
        remote_id: confirmed.then_some(receipt.new_msg_id),
        sender_id: Some(session.wxid.clone()),
        sender_name: Some(self_name),
        body: sent_body,
        direction: "outgoing".into(),
        msg_type: Some(sent_msg_type),
        status: if confirmed {
            "submitted"
        } else if clearly_rejected {
            "failed"
        } else {
            "unknown"
        }
        .into(),
        timestamp: ts_sec,
        attachment_id,
        telegram_status: Some(if confirmed && state.telegram.is_some() {
            "pending".into()
        } else {
            "excluded".into()
        }),
        source: Some(source.to_string()),
        details: Some(details.to_string()),
        body_format: None,
        hidden: 0,
        revoke_status: None,
        revoke_telegram_status: None,
        revoked_at: None,
    };

    match state.store.insert_inbox_message(&msg).await {
        Ok(id) => {
            msg.id = id;
            if let Err(err) = state
                .store
                .complete_send(&request_id, &id.to_string())
                .await
            {
                tracing::warn!(%err,"Could not finalize send receipt; reservation remains blocked");
            }
            if confirmed && state.telegram.is_some() {
                // Persist first, then mirror the original receipt. This is also
                // the automatic-send path for the v6 MCP message center.
                let result = sync_message(state, id, false).await;
                if let Ok(Some(current)) = state.store.get_inbox_message(id).await {
                    msg = current;
                    if !result.status().is_success()
                        && msg.telegram_status.as_deref() == Some("pending")
                    {
                        let problem = axum::body::to_bytes(result.into_body(), 4096)
                            .await
                            .ok()
                            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                        let status = match problem.as_ref().and_then(|v| v["error"].as_str()) {
                            // A competing Pad callback has already queued this delivery.
                            // Its atomic outbox transition is authoritative.
                            Some("telegramQueued") => None,
                            Some("messageExcluded" | "syncUnavailable") => Some("excluded"),
                            Some("syncUncertain") => Some("unknown"),
                            _ => Some("failed"),
                        };
                        if let Some(status) = status {
                            msg.telegram_status = Some(status.into());
                            let _ = state.store.insert_inbox_message(&msg).await;
                        }
                    }
                }
            }
            state.publish_event(WebUiEvent::Message {
                message: Box::new(msg.clone()),
            });
            Json(inbox_to_chat_message(msg)).into_response()
        }
        Err(e) => internal_err(e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokeBody {
    request_id: String,
    confirm: bool,
    #[serde(default)]
    confirm_uncertain: bool,
}

async fn handle_message_revoke(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
    Json(request): Json<RevokeBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !request.confirm {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if !is_valid_request_id(&request.request_id) {
        return error(StatusCode::BAD_REQUEST, "invalidRequestId");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let Ok(Some(mut msg)) = state.store.get_inbox_message(id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "messageMissing" })),
        )
            .into_response();
    };
    if msg.direction != "outgoing"
        || msg.sender_id.as_deref() != Some(session.wxid.as_str())
        || msg.hidden != 0
    {
        return error(StatusCode::FORBIDDEN, "revokeOwnOnly");
    }
    let Some(remote_id) = msg
        .remote_id
        .clone()
        .filter(|s| s.parse::<u64>().is_ok_and(|n| n != 0))
    else {
        return error(StatusCode::CONFLICT, "revokeUnavailable");
    };
    let req_fp = fingerprint(&json!([id, &msg.wxid, &remote_id]));
    let req_id_key = format!("revoke-req:{}:{}", session.wxid, request.request_id);
    // Peek existing reservation WITHOUT claiming on pre-flight rejections (`v6:messages.ts:686-695`),
    // so WebUI retries reusing the same `requestId` with `confirmUncertain: true` succeed cleanly.
    match state.store.peek_send_reservation(&req_id_key, &req_fp).await {
        Ok(None) => {}
        Ok(Some(SendReservation::Conflict)) => {
            return error(StatusCode::CONFLICT, "requestConflict");
        }
        Ok(Some(SendReservation::Completed(saved_outcome))) => match saved_outcome.as_str() {
            "revoked" | "failed" | "unknown" => {
                return Json(json!({
                    "id": id,
                    "revokeStatus": msg.revoke_status.as_deref().unwrap_or(saved_outcome.as_str()),
                    "revokeTelegramStatus": msg.revoke_telegram_status.as_deref().unwrap_or("skipped"),
                }))
                .into_response();
            }
            _ => return error(StatusCode::CONFLICT, "revokeAlreadyAttempted"),
        },
        Ok(Some(SendReservation::Pending | SendReservation::Fresh)) => {
            return error(StatusCode::CONFLICT, "revokeAlreadyAttempted");
        }
        Err(e) => return internal_err(e),
    }
    if msg.revoke_status.as_deref() == Some("revoked") {
        match state.store.reserve_send(&req_id_key, &req_fp).await {
            Ok(SendReservation::Conflict) => {
                return error(StatusCode::CONFLICT, "requestConflict");
            }
            Ok(SendReservation::Fresh) => {
                let _ = state.store.complete_send(&req_id_key, "revoked").await;
            }
            Ok(_) => {}
            Err(e) => return internal_err(e),
        }
        return Json(json!({"id":id,"revokeStatus":"revoked","revokeTelegramStatus":msg.revoke_telegram_status.as_deref().unwrap_or("skipped")}))
            .into_response();
    }
    let (client_msg_id, create_time, window) = revoke_receipt(&msg);
    let now = Utc::now().timestamp();
    if client_msg_id == 0
        || !matches!(msg.status.as_str(), "sent" | "submitted")
        || create_time <= 0
    {
        return error(StatusCode::CONFLICT, "revokeUnavailable");
    }
    if create_time > now + 5 || now.saturating_sub(create_time) >= window {
        return error(StatusCode::BAD_REQUEST, "revokeExpired");
    }
    if msg.revoke_status.as_deref() == Some("unknown") && !request.confirm_uncertain {
        return error(StatusCode::CONFLICT, "revokeUnknown");
    }
    // Prevent concurrent retries with distinct `requestId`s from calling `wx.revoke_msg` simultaneously.
    {
        let mut inflight = state.revoke_in_flight.lock().await;
        if !inflight.insert(id) {
            return error(StatusCode::CONFLICT, "revokeAlreadyAttempted");
        }
    }
    struct RevokeFlightGuard {
        state: Arc<WebUiState>,
        id: i64,
    }
    impl Drop for RevokeFlightGuard {
        fn drop(&mut self) {
            let st = Arc::clone(&self.state);
            let msg_id = self.id;
            if let Ok(mut guard) = st.revoke_in_flight.try_lock() {
                guard.remove(&msg_id);
            } else {
                tokio::spawn(async move {
                    st.revoke_in_flight.lock().await.remove(&msg_id);
                });
            }
        }
    }
    let _revoke_guard = RevokeFlightGuard {
        state: Arc::clone(&state),
        id,
    };
    match state.store.reserve_send(&req_id_key, &req_fp).await {
        Ok(SendReservation::Fresh) => {}
        Ok(SendReservation::Conflict) => return error(StatusCode::CONFLICT, "requestConflict"),
        Ok(SendReservation::Completed(saved_outcome))
            if matches!(saved_outcome.as_str(), "revoked" | "failed" | "unknown") =>
        {
            return Json(json!({
                "id": id,
                "revokeStatus": msg.revoke_status.as_deref().unwrap_or(saved_outcome.as_str()),
                "revokeTelegramStatus": msg.revoke_telegram_status.as_deref().unwrap_or("skipped"),
            }))
            .into_response();
        }
        Ok(_) => return error(StatusCode::CONFLICT, "revokeAlreadyAttempted"),
        Err(e) => return internal_err(e),
    }
    let allow_retry = matches!(
        msg.revoke_status.as_deref(),
        Some("unknown") | Some("failed")
    );
    let revoke_key = if allow_retry {
        format!("revoke:{}:{id}:{}", session.wxid, request.request_id)
    } else {
        format!("revoke:{}:{id}", session.wxid)
    };
    match state
        .store
        .reserve_send(&revoke_key, &fingerprint(&json!([msg.wxid, remote_id])))
        .await
    {
        Ok(SendReservation::Fresh) => {}
        Ok(_) => return error(StatusCode::CONFLICT, "revokeAlreadyAttempted"),
        Err(e) => return internal_err(e),
    }
    match state
        .wx
        .revoke_msg(
            &session.wxid,
            &msg.wxid,
            &remote_id,
            client_msg_id,
            create_time,
        )
        .await
    {
        Ok(()) => {
            // Never forward an already revoked message from a delayed queue.
            if let Err(err) = state
                .store
                .cancel_pending_message(&msg.wxid, &remote_id)
                .await
            {
                tracing::warn!(%err,"could not cancel pending message after revocation");
            }
            let now = Utc::now().timestamp();
            msg.revoke_status = Some("revoked".into());
            msg.revoked_at = Some(now);
            if let Err(e) = state.store.insert_inbox_message(&msg).await {
                return internal_err(e);
            }
            let telegram_result = if let Some(port) = &state.telegram
                && let Some((tg_chat_id, tg_topic_id, tg_msg_id)) =
                    resolve_revoked_tg_target(&state, &msg).await
            {
                port.mark_revoked_status(tg_chat_id, tg_topic_id, tg_msg_id)
                    .await
            } else {
                "skipped"
            };
            msg.revoke_telegram_status = Some(telegram_result.into());
            if let Err(e) = state.store.insert_inbox_message(&msg).await {
                return internal_err(e);
            }
            let _ = state
                .store
                .complete_send(&revoke_key, telegram_result)
                .await;
            let _ = state
                .store
                .complete_send(&req_id_key, "revoked")
                .await;
            let orig_type = msg.msg_type.as_deref().unwrap_or("text").to_ascii_lowercase();
            let type_label = match orig_type.as_str() {
                "image" => Some("图片"),
                "video" => Some("视频"),
                "voice" => Some("语音"),
                "audio" => Some("音频"),
                "emoji" => Some("表情"),
                "file" => Some("文件"),
                "link" => Some("链接"),
                "quote" => Some("引用消息"),
                "chat_histroy" => Some("聊天记录"),
                "contact" => Some("名片"),
                "location" => Some("位置"),
                _ => None,
            };
            let type_code: i32 = match orig_type.as_str() {
                "image" => 3,
                "voice" => 34,
                "video" => 43,
                "emoji" => 47,
                "location" => 48,
                "contact" => 42,
                "file" | "link" | "quote" | "chat_histroy" => 49,
                _ => 1,
            };
            let strip_html_tags = |s: &str| -> String {
                let mut out = String::with_capacity(s.len());
                let mut in_tag = false;
                for ch in s.chars() {
                    match ch {
                        '<' => in_tag = true,
                        '>' => in_tag = false,
                        _ if !in_tag => out.push(ch),
                        _ => {}
                    }
                }
                out
            };
            let sanitize_preview = |cand: &str| -> String {
                let t = cand.trim();
                let low = t.to_ascii_lowercase();
                if t.is_empty()
                    || low.contains("<?xml")
                    || low.contains("<msg")
                    || low.contains("<sysmsg")
                    || low.contains("<recordinfo")
                    || low.contains("<appmsg")
                    || low.contains("&lt;msg")
                    || low.contains("&lt;sysmsg")
                    || low.contains("&lt;recordinfo")
                    || low.contains("&lt;appmsg")
                {
                    return String::new();
                }
                if t.starts_with('{')
                    && let Ok(v) = serde_json::from_str::<Value>(t)
                    && (v.get("Content").is_some()
                        || v.get("xml").is_some()
                        || v.get("fileAesKey").is_some()
                        || v.get("cdnDataKey").is_some())
                {
                    return String::new();
                }
                strip_html_tags(t)
                    .trim_start_matches('👤')
                    .trim()
                    .chars()
                    .take(500)
                    .collect()
            };
            let orig_details: Value = msg
                .details
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            let mut preview = format!("[{}]", type_label.unwrap_or("消息"));
            if matches!(orig_type.as_str(), "text" | "0" | "1" | "quote") {
                let candidate = if orig_type == "quote" {
                    orig_details
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(msg.body.as_str())
                } else {
                    msg.body.as_str()
                };
                let cleaned = sanitize_preview(candidate);
                if !cleaned.is_empty() {
                    preview = cleaned;
                }
            } else if type_label.is_some() {
                let detail_title = orig_details
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let summary = {
                    let t = sanitize_preview(detail_title);
                    if !t.is_empty() {
                        t
                    } else {
                        let b = sanitize_preview(&msg.body);
                        if b == preview
                            || matches!(
                                b.as_str(),
                                "[图片]"
                                    | "[视频]"
                                    | "[语音]"
                                    | "[音频]"
                                    | "[表情]"
                                    | "[文件]"
                                    | "[链接]"
                                    | "[引用消息]"
                                    | "[聊天记录]"
                                    | "[名片]"
                                    | "[位置]"
                                    | "[消息]"
                            )
                        {
                            String::new()
                        } else {
                            b
                        }
                    }
                };
                if !summary.is_empty() {
                    preview = format!("{preview} {summary}").chars().take(500).collect();
                }
            }
            let reply_name: String = strip_html_tags(
                msg.sender_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or(msg.sender_id.as_deref())
                    .unwrap_or(""),
            )
            .trim_start_matches('👤')
            .trim()
            .chars()
            .take(200)
            .collect();
            let notice = InboxMessage {
                id: 0,
                request_id: None,
                wxid: msg.wxid.clone(),
                remote_id: Some(format!("revoke:{remote_id}")),
                sender_id: Some(session.wxid.clone()),
                sender_name: msg.sender_name.clone(),
                body: "你撤回了一条消息".into(),
                direction: "outgoing".into(),
                msg_type: Some("revoke_notice".into()),
                status: "submitted".into(),
                timestamp: now,
                attachment_id: None,
                telegram_status: Some("excluded".into()),
                source: None,
                details: Some(
                    json!({
                        "replyTo": {
                            "id": id,
                            "remoteId": remote_id,
                            "wxId": msg.wxid,
                            "name": reply_name,
                            "preview": preview,
                            "type": type_code,
                        }
                    })
                    .to_string(),
                ),
                body_format: None,
                hidden: 0,
                revoke_status: None,
                revoke_telegram_status: None,
                revoked_at: None,
            };
            if let Ok(notice_id) = state.store.insert_inbox_message(&notice).await {
                let mut notice_ev = notice;
                notice_ev.id = notice_id;
                state.publish_event(WebUiEvent::Message {
                    message: Box::new(notice_ev),
                });
            }
            state.publish_event(WebUiEvent::Message {
                message: Box::new(msg),
            });
            Json(json!({"id":id,"revokeStatus":"revoked","revokeTelegramStatus":telegram_result}))
                .into_response()
        }
        Err(err) => {
            let err_str = err.to_string();
            let rejected = !err_str.contains("Revoke unconfirmed")
                && (err_str.contains("Pad API error")
                    || err_str.contains("RevokeMsg failed")
                    || err_str.contains("Revoke rejected")
                    || err_str.contains("Revoke HTTP 4"));
            if rejected {
                tracing::warn!(%err, id, "WebUI revoke explicitly rejected by WeChat");
                msg.revoke_status = Some("failed".into());
                let _ = state.store.complete_send(&req_id_key, "failed").await;
                let _ = state.store.complete_send(&revoke_key, "failed").await;
                if let Err(e) = state.store.insert_inbox_message(&msg).await {
                    return internal_err(e);
                }
                state.publish_event(WebUiEvent::Message {
                    message: Box::new(msg),
                });
                // Match `v6:messages.ts:696-701` & `server.ts:607`: return HTTP 200 `{revokeStatus: "failed"}`
                // so the WebUI clears `revokeRequests` and the next click can retry cleanly.
                Json(json!({
                    "id": id,
                    "revokeStatus": "failed",
                    "revokeTelegramStatus": "skipped",
                }))
                .into_response()
            } else {
                tracing::warn!(%err, id, "WebUI revoke result uncertain");
                msg.revoke_status = Some("unknown".into());
                let _ = state.store.complete_send(&req_id_key, "unknown").await;
                let _ = state.store.complete_send(&revoke_key, "unknown").await;
                if let Err(e) = state.store.insert_inbox_message(&msg).await {
                    return internal_err(e);
                }
                state.publish_event(WebUiEvent::Message {
                    message: Box::new(msg),
                });
                Json(json!({
                    "id": id,
                    "revokeStatus": "unknown",
                    "revokeTelegramStatus": "skipped",
                }))
                .into_response()
            }
        }
    }
}

#[derive(Deserialize, Default)]
struct SyncRequest {
    #[serde(default, alias = "confirmUncertain")]
    confirm: bool,
}

async fn handle_message_sync(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let req: SyncRequest = if body.is_empty() {
        SyncRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return error(StatusCode::BAD_REQUEST, "invalidRequest"),
        }
    };
    let mut result = sync_message(&state, id, req.confirm).await;
    if result.status().is_success() {
        *result.status_mut() = StatusCode::ACCEPTED;
    }
    result
}

fn parse_revoked_tg_details(
    details_raw: Option<&str>,
    wxid: &str,
    legacy_standalone_chat_id: Option<i64>,
) -> Option<(i64, Option<i64>, i64)> {
    let parse_i64 = |v: &Value| -> Option<i64> {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    };
    let details: Value = serde_json::from_str(details_raw?).ok()?;
    if details.get("origin").and_then(Value::as_str) != Some("telegram") {
        return None;
    }
    let tg = details.get("telegram")?;
    let chat_id = tg.get("chatId").and_then(parse_i64).filter(|&v| v != 0)?;
    let msg_id = tg.get("messageId").and_then(parse_i64).filter(|&v| v > 0)?;
    let topic_id = tg.get("threadId").and_then(parse_i64).filter(|&v| v > 0);
    let conv_wx = tg
        .get("conversationWxId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let owned = match conv_wx {
        Some(c) => c == wxid,
        None => topic_id.is_none() && legacy_standalone_chat_id == Some(chat_id),
    };
    owned.then_some((chat_id, topic_id, msg_id))
}

async fn resolve_revoked_tg_target(
    state: &WebUiState,
    msg: &InboxMessage,
) -> Option<(i64, Option<i64>, i64)> {
    if let Some(remote) = msg
        .remote_id
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "0")
        && let Ok(Some(link)) = state.store.find_link_by_wx_msg_id(remote).await
        && link.wx_conversation_id == msg.wxid
        && link.tg_message_id > 0
    {
        return Some((link.tg_chat_id, link.tg_topic_id, link.tg_message_id));
    }
    let legacy_chat_id = state
        .store
        .get_binding_by_wxid(&msg.wxid)
        .await
        .ok()
        .flatten()
        .filter(|b| b.tg_topic_id.is_none())
        .map(|b| b.tg_chat_id);
    parse_revoked_tg_details(msg.details.as_deref(), &msg.wxid, legacy_chat_id)
}

async fn sync_message(state: &WebUiState, id: i64, confirm: bool) -> Response {
    if state.telegram.is_none() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "telegramOffline" })),
        )
            .into_response();
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "messageMissing" })),
        )
            .into_response();
    };
    if msg.hidden != 0 {
        return error(StatusCode::CONFLICT, "messageExcluded");
    }
    if !matches!(msg.status.as_str(), "submitted" | "received" | "sent")
        || msg
            .remote_id
            .as_deref()
            .is_none_or(|r| r.is_empty() || r == "0")
    {
        return error(StatusCode::CONFLICT, "messageNotSubmitted");
    }
    let revoked = msg.revoke_status.as_deref() == Some("revoked");
    let status = if revoked {
        msg.revoke_telegram_status.as_deref()
    } else {
        msg.telegram_status.as_deref()
    };
    if !revoked
        && (matches!(status, Some("synced" | "sent"))
            || msg.source.as_deref() == Some("telegram")
            || msg
                .details
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .is_some_and(|d| d["origin"] == "telegram"))
    {
        return Json(json!({"id":id,"telegramStatus":"synced"})).into_response();
    }
    match status {
        Some("excluded" | "cancelled") => return error(StatusCode::CONFLICT, "messageExcluded"),
        Some("syncing" | "queued" | "sending") => {
            return error(StatusCode::CONFLICT, "telegramQueued");
        }
        Some("unknown" | "unverified") if !confirm => {
            return error(StatusCode::CONFLICT, "syncUncertain");
        }
        _ => {}
    }
    // Recall sync follows the original delivered Telegram route regardless of current
    // blacklist, fold/popout, or unbind state (`v6:src/webui/messages.ts:118-136, 264-269`).
    if revoked {
        let mut msg = msg;
        let result = if msg.revoke_telegram_status.as_deref() == Some("synced") {
            "synced"
        } else if let Some(tg) = state.telegram.as_ref()
            && let Some((tg_chat_id, tg_topic_id, tg_msg_id)) =
                resolve_revoked_tg_target(state, &msg).await
        {
            tg.mark_revoked_status(tg_chat_id, tg_topic_id, tg_msg_id)
                .await
        } else {
            "skipped"
        };
        msg.revoke_telegram_status = Some(result.into());
        if let Err(e) = state.store.insert_inbox_message(&msg).await {
            return internal_err(e);
        }
        state.publish_event(WebUiEvent::Message {
            message: Box::new(msg),
        });
        return Json(json!({"id":id,"telegramStatus":result,"revokeTelegramStatus":result}))
            .into_response();
    }
    match state.store.list_blacklist().await {
        Ok(list) if list.iter().any(|item| item.wxid == msg.wxid) => {
            return error(StatusCode::CONFLICT, "messageExcluded");
        }
        Err(e) => return internal_err(e),
        _ => {}
    }
    let binding = match state.store.get_binding_by_wxid(&msg.wxid).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            let auto_create = crate::v6_setting(state.store.as_ref(), "AUTO_CREATE_GROUPS")
                .await
                .ok()
                .flatten()
                .map(|v| !v.trim().eq_ignore_ascii_case("false"))
                .unwrap_or(true);
            if auto_create
                && let Some(port) = &state.telegram
                && let Ok(Some(created)) = port.ensure_binding_for_wxid(&msg.wxid).await
            {
                created
            } else {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({ "error": "automaticGroupCreationDisabled" })),
                )
                    .into_response();
            }
        }
        Err(e) => return internal_err(e),
    };
    if msg.hidden != 0 || !binding.enabled {
        return error(StatusCode::CONFLICT, "messageExcluded");
    }
    if let Some(remote) = msg.remote_id.as_deref()
        && let Ok(Some(link)) = state.store.find_link_by_wx_msg_id(remote).await
        && link.wx_conversation_id == msg.wxid
        && link.tg_message_id > 0
    {
        return Json(json!({"id":id,"telegramStatus":"synced"})).into_response();
    }
    let sender = msg
        .sender_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("我");
    let body_text = if msg.body.trim().is_empty() {
        format!("[{}]", msg.msg_type.as_deref().unwrap_or("消息"))
    } else {
        msg.body.clone()
    };
    // Render using configured `v6` message templates (`MESSAGE_DISPLAY` + group header template).
    let env_map = crate::v6_environment(state.store.as_ref())
        .await
        .unwrap_or_default();
    let tpl_val = |key: &str, default: &str| {
        crate::compat::read_env(key)
            .or_else(|| env_map.get(key).cloned())
            .unwrap_or_else(|| default.to_string())
    };
    let is_room_wx = msg.wxid.ends_with("@chatroom") || msg.wxid.ends_with("@im.chatroom");
    let is_official_wx = if is_room_wx || msg.wxid.ends_with("@openim") {
        false
    } else if msg.wxid == "app" {
        true
    } else {
        state
            .store
            .get_contact(&msg.wxid)
            .await
            .ok()
            .flatten()
            .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
            == Some(true)
    };
    let is_topic = binding.tg_topic_id.is_some();
    let group_tpl = if is_room_wx {
        let key = if is_topic {
            "ROOM_MESSAGE"
        } else {
            "ROOM_MESSAGE_GROUP"
        };
        tpl_val(key, "<a href=\"https://wx.invalid\">#[wechat_name]</a>")
    } else if is_official_wx {
        let key = if is_topic {
            "OFFICIAL_MESSAGE"
        } else {
            "OFFICIAL_MESSAGE_GROUP"
        };
        tpl_val(key, "<a href=\"https://wx.invalid\">#[name]</a>")
    } else if is_topic {
        tpl_val("CONTACT_MESSAGE", "")
    } else {
        tpl_val("CONTACT_MESSAGE_GROUP", "")
    };
    let display_tpl = tpl_val("MESSAGE_DISPLAY", "#[identity]#[br]#[body]");
    let sender_id = msg.sender_id.as_deref().unwrap_or("").trim();
    let contact_for_sender = if !sender_id.is_empty() {
        state.store.get_contact(sender_id).await.ok().flatten()
    } else if !is_room_wx {
        state.store.get_contact(&msg.wxid).await.ok().flatten()
    } else {
        None
    };
    let member_for_sender = if is_room_wx && !sender_id.is_empty() {
        state
            .store
            .get_room_member(&msg.wxid, sender_id)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let alias_raw = contact_for_sender
        .as_ref()
        .map(|c| c.remark.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let member_raw = member_for_sender
        .as_ref()
        .map(|m| m.best_name().trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(sender);
    let name_raw = contact_for_sender
        .as_ref()
        .map(|c| c.nickname.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(sender);
    let first_raw = [alias_raw, name_raw, binding.title.as_str()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or(sender);
    let best_raw = [alias_raw, member_raw, name_raw]
        .into_iter()
        .find(|s| !s.is_empty() && (sender_id.is_empty() || *s != sender_id))
        .or_else(|| {
            [alias_raw, member_raw, name_raw, binding.title.as_str()]
                .into_iter()
                .find(|s| !s.is_empty())
        })
        .unwrap_or(sender);
    let member_tag_raw = if member_raw.is_empty()
        || member_raw == first_raw
        || (!sender_id.is_empty() && member_raw == sender_id && !first_raw.is_empty())
    {
        ""
    } else {
        member_raw
    };
    let escaped_best = bridge_core::escape_html(best_raw);
    let escaped_name = bridge_core::escape_html(name_raw);
    let escaped_alias = bridge_core::escape_html(alias_raw);
    let escaped_member = bridge_core::escape_html(member_raw);
    let escaped_member_tag = bridge_core::escape_html(member_tag_raw);
    let escaped_first = bridge_core::escape_html(first_raw);
    let escaped_body = bridge_core::escape_html(&body_text);
    let escaped_topic = bridge_core::escape_html(&binding.title);
    let identity = if group_tpl.trim().is_empty() {
        if msg.direction == "outgoing" {
            format!(
                "<a href=\"{}\">{escaped_best}</a>",
                bridge_core::SENDER_LINK_URL
            )
        } else {
            String::new()
        }
    } else {
        group_tpl
            .replace("#[wechat_name]", &escaped_best)
            .replace("#[member_name]", &escaped_member)
            .replace("#[member_tag]", &escaped_member_tag)
            .replace("#[alias_first]", &escaped_first)
            .replace("#[topic]", &escaped_topic)
            .replace("#[[name]]", &escaped_name)
            .replace("#[name]", &escaped_name)
            .replace("#[alias]", &escaped_alias)
            .replace("#[br]", "\n")
            .replace("<i></i>", "")
            .trim()
            .to_string()
    };
    let details_json = msg
        .details
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    // Fall back to parsing `<refermsg>` XML from `msg.source` for migrated `v6` `quote` rows
    // whose `details` column is `NULL` (`v6:messages.ts:333-345`).
    let parsed_source_quote = if details_json
        .as_ref()
        .and_then(|v| v.get("replyTo"))
        .is_none()
        && msg.msg_type.as_deref() == Some("quote")
    {
        extract_source_xml(msg.source.as_deref())
            .and_then(|xml| bridge_core::parse_quote(&xml))
    } else {
        None
    };
    let reply_remote_id = details_json
        .as_ref()
        .and_then(|v| {
            v.pointer("/replyTo/remoteId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            parsed_source_quote
                .as_ref()
                .map(|q| q.refer_svrid.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    let reply_to_tg_msg_id = if let Some(remote_reply) = reply_remote_id.as_deref()
        && let Ok(Some(link)) = state.store.find_link_by_wx_msg_id(remote_reply).await
        && link.tg_chat_id == binding.tg_chat_id
        && link.tg_topic_id == binding.tg_topic_id
        && link.tg_message_id > 0
    {
        Some(link.tg_message_id)
    } else {
        None
    };
    // When quoting an older/unsynced message that has no Telegram message link in this chat/topic,
    // prepend the fallback quote blockquote (`v6:messages.ts:334-345`).
    let body_with_quote = if reply_to_tg_msg_id.is_none() {
        let fallback_quote = details_json
            .as_ref()
            .and_then(|v| v.get("replyTo"))
            .map(|rt| {
                let q_name = rt
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("引用消息")
                    .to_string();
                let q_preview = rt
                    .get("preview")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                (q_name, q_preview)
            })
            .or_else(|| {
                parsed_source_quote.as_ref().map(|q| {
                    let q_name = if q.refer_displayname.trim().is_empty() {
                        "引用消息".to_string()
                    } else {
                        q.refer_displayname.trim().to_string()
                    };
                    let q_preview = if q.refer_type == 1 {
                        q.refer_content.trim().to_string()
                    } else {
                        "[引用消息]".to_string()
                    };
                    (q_name, q_preview)
                })
            });
        if let Some((q_name, q_preview)) = fallback_quote
            && !q_preview.is_empty()
        {
            let q_block =
                bridge_core::format_quote_html(&q_name, &bridge_core::escape_html(&q_preview));
            format!("{q_block}\n{escaped_body}")
        } else {
            escaped_body.clone()
        }
    } else {
        escaped_body.clone()
    };
    let html = if identity.is_empty() {
        body_with_quote.clone()
    } else {
        display_tpl
            .replace("#[identity]", &identity)
            .replace("#[br]", "\n")
            .replace("#[body]", &body_with_quote)
            .replace("#[wechat_name]", &escaped_best)
            .replace("#[member_name]", &escaped_member)
            .replace("#[topic]", &escaped_topic)
    };
    // For received WeChat file messages without a local cached attachment (`MsgType 49 / AppType 6`),
    // emit the lightweight clickable `wfd:row:{id}` download card (`v6:WechatFileNotice.ts`)
    // instead of eagerly downloading (which fails on >45 MiB files).
    let is_wechat_file_notice = msg.msg_type.as_deref() == Some("file")
        && msg.attachment_id.is_none()
        && msg.direction != "outgoing"
        && extract_source_xml(msg.source.as_deref()).is_some();
    let mut resolved_att = msg.attachment_id.clone();
    if resolved_att.is_none()
        && !is_wechat_file_notice
        && matches!(
            msg.msg_type.as_deref(),
            Some("image" | "voice" | "video" | "file" | "audio" | "sticker" | "emoji")
        )
        && let Some((fetched, _, _)) = try_download_inbox_media_on_demand(state, &msg).await
    {
        resolved_att = Some(fetched);
    }
    use bridge_core::TelegramDeliveryPayload as Payload;
    let payload = if let Some(att) = resolved_att.as_deref() {
        use base64::Engine;
        let Some(path) = resolve_media_file(att) else {
            return error(StatusCode::NOT_FOUND, "mediaMissing");
        };
        if tokio::fs::metadata(&path)
            .await
            .is_ok_and(|m| m.len() > 45 * 1024 * 1024)
        {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "syncMediaTooLarge");
        }
        let bytes = match tokio::fs::read(path).await {
            Ok(data) => data,
            Err(e) => return internal_err(e.into()),
        };
        let data_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let file_name = read_media_meta(state, att)
            .await
            .and_then(|v| v["name"].as_str().map(str::to_string))
            .unwrap_or_else(|| att.to_owned());
        let caption_html = Some(html);
        match msg.msg_type.as_deref() {
            Some("image") => Payload::Photo {
                caption_html,
                file_name,
                data_b64,
                buttons: Vec::new(),
            },
            Some("emoji" | "sticker") => {
                if bytes.starts_with(b"GIF8") || file_name.to_ascii_lowercase().ends_with(".gif") {
                    Payload::Animation {
                        caption_html,
                        file_name,
                        data_b64,
                    }
                } else {
                    Payload::Photo {
                        caption_html,
                        file_name,
                        data_b64,
                        buttons: Vec::new(),
                    }
                }
            }
            Some("video") => Payload::Video {
                caption_html,
                file_name,
                data_b64,
                duration_sec: None,
                width: None,
                height: None,
                thumb_b64: None,
                cover_b64: None,
            },
            Some("voice") => Payload::Voice {
                caption_html,
                file_name,
                data_b64,
                duration_sec: None,
                buttons: Vec::new(),
                auto_transcript_talker: None,
                auto_transcript_inbox_id: None,
            },
            _ => Payload::Document {
                caption_html,
                file_name,
                data_b64,
            },
        }
    } else if is_wechat_file_notice {
        let app = extract_source_xml(msg.source.as_deref())
            .and_then(|xml| bridge_core::parse_app_msg(&xml));
        let title = app
            .as_ref()
            .map(|a| a.title.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                details_json
                    .as_ref()
                    .and_then(|v| v.get("title").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| (!msg.body.trim().is_empty()).then_some(msg.body.trim()))
            .unwrap_or("未命名文件");
        let total_len = app
            .as_ref()
            .map(|a| a.total_len)
            .filter(|&n| n > 0)
            .or_else(|| {
                details_json
                    .as_ref()
                    .and_then(|v| v.get("size").and_then(Value::as_u64))
            })
            .unwrap_or(0);
        let size_str = if total_len < 1024 {
            format!("{total_len} B")
        } else if total_len < 1024 * 1024 {
            format!("{:.1} KB", total_len as f64 / 1024.0)
        } else if total_len < 1024 * 1024 * 1024 {
            format!("{:.1} MB", total_len as f64 / (1024.0 * 1024.0))
        } else {
            format!("{:.2} GB", total_len as f64 / (1024.0 * 1024.0 * 1024.0))
        };
        let card_body = format!(
            "📄 <b>{}</b>\n大小：<code>{}</code>",
            bridge_core::escape_html(title),
            bridge_core::escape_html(&size_str)
        );
        let file_html = if identity.is_empty() {
            card_body
        } else {
            format!("{identity}\n{card_body}")
        };
        Payload::HtmlText {
            html: file_html,
            buttons: vec![vec![bridge_core::OutboxButton {
                text: "📥 下载文件".into(),
                callback_data: Some(format!("wfd:row:{id}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]],
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    } else if matches!(
        msg.msg_type.as_deref(),
        Some("image" | "voice" | "video" | "file" | "audio" | "sticker" | "emoji")
    ) {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    } else if msg.msg_type.as_deref() == Some("location")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(loc) = bridge_core::parse_location_xml(&xml)
    {
        Payload::Venue {
            latitude: loc.wgs84_lat,
            longitude: loc.wgs84_lon,
            title: if loc.poi_name.is_empty() {
                "位置".into()
            } else {
                loc.poi_name
            },
            address: loc.label,
            buttons: Vec::new(),
        }
    } else if msg.msg_type.as_deref() == Some("chat_histroy")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(app) = bridge_core::parse_app_msg(&xml)
        && !app.record_item.trim().is_empty()
    {
        let rec = bridge_core::parse_chat_record_top_level(&app.record_item);
        let compat_body = bridge_core::render_record_compat_html(&rec);
        let compat_html = if identity.is_empty() {
            compat_body
        } else {
            format!("{identity}\n{compat_body}")
        };
        let mut buttons: Vec<Vec<bridge_core::OutboxButton>> = Vec::new();
        let mut att_totals: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for att in rec.attachments.iter().take(20) {
            *att_totals.entry(att.kind.as_str()).or_insert(0) += 1;
        }
        let mut att_seen: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (idx, att) in rec.attachments.iter().take(20).enumerate() {
            let seq = {
                let c = att_seen.entry(att.kind.as_str()).or_insert(0);
                *c += 1;
                *c
            };
            let many = att_totals.get(att.kind.as_str()).copied().unwrap_or(0) > 1;
            let label = match att.kind.as_str() {
                "image" => if many { format!("📥 下载图片 {seq}") } else { "📥 下载图片".into() },
                "emoji" => if many { format!("📥 下载表情 {seq}") } else { "📥 下载表情".into() },
                "video" => if many { format!("📥 下载视频 {seq}") } else { "📥 下载视频".into() },
                _ => {
                    let short: String = att.file_name.trim().chars().take(24).collect();
                    if !short.is_empty() {
                        format!("📥 下载文件 {short}")
                    } else if many {
                        format!("📥 下载文件 {seq}")
                    } else {
                        "📥 下载文件".into()
                    }
                }
            };
            buttons.push(vec![bridge_core::OutboxButton {
                text: label,
                callback_data: Some(format!("record:{id}:{idx}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]);
        }
        for (idx, nr) in rec.nested_records.iter().take(6).enumerate() {
            let short: String = nr.title.chars().take(22).collect();
            buttons.push(vec![bridge_core::OutboxButton {
                text: format!("📂 展开聊天记录 · {short}"),
                callback_data: Some(format!("chrn:row:{id}:{idx}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]);
        }
        if let Some(rich_html) = bridge_core::try_render_record_rich_html(
            &rec,
            &std::collections::HashSet::new(),
            if identity.is_empty() {
                None
            } else {
                Some(identity.as_str())
            },
        ) {
            Payload::RichRecord {
                buttons: buttons.clone(),
                fallback_buttons: buttons,
                rich_html,
                compat_html,
                inline_photos: Vec::new(),
            }
        } else {
            Payload::HtmlText {
                html: compat_html,
                buttons,
                enable_link_preview: false,
                raw_wechat_content: true,
            }
        }
    } else if matches!(msg.msg_type.as_deref(), Some("link" | "official_account"))
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
    {
        let articles = bridge_core::parse_official_articles_xml(&xml);
        let rich_body = if !articles.is_empty() {
            articles
                .iter()
                .map(|a| {
                    let t = bridge_core::escape_html(&a.title);
                    let u = bridge_core::escape_html(&a.url);
                    let mut line = if !a.url.is_empty() {
                        format!("<a href=\"{u}\"><b>{t}</b></a>")
                    } else {
                        format!("<b>{t}</b>")
                    };
                    if !a.digest.trim().is_empty() {
                        line.push('\n');
                        line.push_str(&format!(
                            "<blockquote>{}</blockquote>",
                            bridge_core::escape_html(a.digest.trim())
                        ));
                    }
                    line
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        } else if let Some(app) = bridge_core::parse_app_msg(&xml) {
            let mut out = if !app.url.trim().is_empty() {
                format!(
                    "<a href=\"{}\"><b>{}</b></a>",
                    bridge_core::escape_html(app.url.trim()),
                    bridge_core::escape_html(if app.title.is_empty() {
                        &body_text
                    } else {
                        &app.title
                    })
                )
            } else {
                format!("<b>{}</b>", bridge_core::escape_html(&app.title))
            };
            if !app.des.trim().is_empty() {
                out.push_str(&format!(
                    "\n<blockquote>{}</blockquote>",
                    bridge_core::escape_html(app.des.trim())
                ));
            }
            out
        } else {
            escaped_body.clone()
        };
        let final_html = if identity.is_empty() {
            rich_body
        } else {
            format!("{identity}\n{rich_body}")
        };
        Payload::HtmlText {
            html: final_html,
            buttons: Vec::new(),
            enable_link_preview: true,
            raw_wechat_content: true,
        }
    } else if matches!(msg.msg_type.as_deref(), Some("miniapp" | "mini_app"))
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
    {
        let mp = bridge_core::parse_mini_program_xml(&xml);
        let card = bridge_core::render_mini_program_html(&mp);
        let final_html = if identity.is_empty() {
            card
        } else {
            format!("{identity}\n{card}")
        };
        Payload::HtmlText {
            html: final_html,
            buttons: Vec::new(),
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    } else if msg.msg_type.as_deref() == Some("contact")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(card) = bridge_core::parse_friend_card_xml(&xml)
    {
        let card_html = format!(
            "推荐给你一位联系人 <b>{}</b>",
            bridge_core::escape_html(&card.nickname)
        );
        let final_html = if identity.is_empty() {
            card_html
        } else {
            format!("{identity}\n{card_html}")
        };
        let buttons = if !card.username.is_empty() && !card.antispam_ticket.is_empty() {
            vec![vec![bridge_core::OutboxButton {
                text: "➕ 添加好友".into(),
                callback_data: Some(format!("af:row:{id}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]]
        } else {
            Vec::new()
        };
        Payload::HtmlText {
            html: final_html,
            buttons,
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    } else if msg.msg_type.as_deref() == Some("red_packet")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(rp) = bridge_core::parse_red_packet_xml(&xml)
    {
        let wishing = if rp.wishing.trim().is_empty() {
            "恭喜发财，大吉大利"
        } else {
            rp.wishing.trim()
        };
        let rp_html = format!("🧧 <b>微信红包</b>\n{}", bridge_core::escape_html(wishing));
        let final_html = if identity.is_empty() {
            rp_html
        } else {
            format!("{identity}\n{rp_html}")
        };
        let active_wx = state
            .store
            .get_session()
            .await
            .ok()
            .flatten()
            .map(|s| s.wxid)
            .unwrap_or_default();
        let can_claim = rp.is_claimable()
            && !active_wx.is_empty()
            && red_packet_owned_by_account(msg.source.as_deref(), &active_wx)
            && (msg.direction != "outgoing" || is_room_wx);
        let buttons = if can_claim {
            vec![vec![bridge_core::OutboxButton {
                text: "🧧 拆红包".into(),
                callback_data: Some(format!("rp:row:{id}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]]
        } else {
            Vec::new()
        };
        Payload::HtmlText {
            html: final_html,
            buttons,
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    } else {
        Payload::HtmlText {
            html,
            buttons: Vec::new(),
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    };
    let payload_json = match serde_json::to_string(&payload) {
        Ok(s) => s,
        Err(e) => return internal_err(e.into()),
    };
    let outbox = bridge_storage::NewOutboxItem {
        dedup_key: format!(
            "wx2tg:{}:{}",
            binding.tg_chat_id,
            msg.remote_id.as_deref().unwrap_or_default()
        ),
        wx_msg_id: msg
            .remote_id
            .clone()
            .unwrap_or_else(|| format!("webui_{}", msg.id)),
        wx_conversation_id: msg.wxid.clone(),
        tg_chat_id: binding.tg_chat_id,
        tg_topic_id: binding.tg_topic_id,
        reply_to_tg_msg_id,
        payload_json,
    };
    match state.store.enqueue_manual_outbox(&outbox, confirm).await {
        Ok(Some(_)) => Json(json!({"id":id,"telegramStatus":"syncing"})).into_response(),
        Ok(None) => error(StatusCode::CONFLICT, "telegramQueued"),
        Err(e) => internal_err(e),
    }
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
    let wx = q.wx_id.trim();
    if wx.is_empty() || wx.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let contact = state.store.get_contact(wx).await.ok().flatten();
    let vf = contact.as_ref().and_then(|c| c.verify_flag);
    let is_official = !wx.ends_with("@chatroom")
        && !wx.ends_with("@openim")
        && bridge_core::is_official_verify_flag(vf) == Some(true);
    let maybe_unsynced_gh = !wx.ends_with("@chatroom")
        && !wx.ends_with("@openim")
        && vf.is_none()
        && wx.starts_with("gh_");
    if is_official
        && let Ok(Some(raw)) = state.store.get_official_menu(wx).await
        && let Some(menu) = safe_menu(&raw)
    {
        return Json(json!({"available":true,"menu":menu})).into_response();
    }
    Json(json!({
        "available": false,
        "menu": Value::Null,
        "reason": if is_official || maybe_unsynced_gh { "notSynced" } else { "notOfficial" }
    }))
    .into_response()
}

fn map_group_or_friend_err(e: anyhow::Error) -> Response {
    let msg = e.to_string();
    let lower = msg.to_ascii_lowercase();
    if msg.contains("endpointUnsupported") || lower.contains("404") || lower.contains("405") {
        return error(StatusCode::NOT_IMPLEMENTED, "endpointUnsupported");
    }
    if msg.contains("仅群主或群管理员") || msg.contains("管理员") {
        return error(StatusCode::FORBIDDEN, "notRoomAdmin");
    }
    if msg.contains("最多允许") && msg.contains("字符") {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    if msg.contains("超过 40") || msg.contains("最多邀请") {
        return error(StatusCode::BAD_REQUEST, "tooManyMembers");
    }
    if msg.contains("需选择") && msg.contains("位好友") {
        return error(StatusCode::BAD_REQUEST, "tooFewMembers");
    }
    if msg.contains("至少") {
        return error(StatusCode::BAD_REQUEST, "tooFewMembers");
    }
    if msg.contains("群名必须") || msg.contains("1 至 64") {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    if msg.contains("不支持的群聊") || msg.contains("不支持该群类型") {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    if msg.contains("不支持的联系人 ID") || msg.contains("成员") {
        return error(StatusCode::BAD_REQUEST, "invalidMember");
    }
    tracing::warn!(%e, "WeChat group/friend management failed");
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({ "error": "manageFailed", "detail": msg })),
    )
        .into_response()
}

fn is_system_wxid(wxid: &str) -> bool {
    matches!(
        wxid,
        "filehelper"
            | "weixin"
            | "fmessage"
            | "medianote"
            | "floatbottle"
            | "qmessage"
            | "qqmail"
            | "newsapp"
            | "mphelper"
            | "session"
    )
}

async fn handle_group_info(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<WxidQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let self_wxid = session.wxid;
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
        "isAdmin": is_owner || meta.is_admin,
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
    if !q.wx_id.ends_with("@chatroom")
        || q.wx_id.len() > 256
        || q.offset.is_some_and(|v| v > 10000)
        || q.q.as_deref().is_some_and(|v| v.chars().count() > 100)
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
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
    let remark_map: HashMap<String, (String, bool)> = state
        .store
        .list_contacts(None, 10000)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            (
                c.wxid,
                (
                    clean_name(Some(&c.remark)).unwrap_or_default(),
                    !c.avatar_url.trim().is_empty(),
                ),
            )
        })
        .collect();
    let cached_avatars = state.avatar_urls.read().await;
    if let Some(kw) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let lower = kw.to_ascii_lowercase();
        members.retain(|m| {
            let remark = remark_map
                .get(&m.wxid)
                .map(|(r, _)| r.as_str())
                .unwrap_or("");
            m.best_name().to_ascii_lowercase().contains(&lower)
                || remark.to_ascii_lowercase().contains(&lower)
                || m.wxid.to_ascii_lowercase().contains(&lower)
        });
    }
    let total = members.len();
    let page: Vec<Value> = members
        .into_iter()
        .skip(offset)
        .take(100)
        .map(|m| {
            let nick = clean_name(Some(&m.nickname)).unwrap_or_default();
            let disp = clean_name(Some(&m.display_name)).unwrap_or_default();
            let remark = remark_map
                .get(&m.wxid)
                .map(|(r, _)| r.as_str())
                .unwrap_or("");
            let name = if !remark.is_empty() {
                remark.to_string()
            } else if !disp.is_empty() {
                disp.clone()
            } else if !nick.is_empty() {
                nick.clone()
            } else {
                m.wxid.clone()
            };
            let has_avatar = cached_avatars.contains_key(&m.wxid)
                || remark_map.get(&m.wxid).is_some_and(|(_, has)| *has);
            json!({
                "wxId": m.wxid,
                "name": name,
                "nickname": nick,
                "displayName": disp,
                "hasAvatar": has_avatar,
            })
        })
        .collect();
    Json(json!({
        "wxId": q.wx_id,
        "members": page,
        "hasMore": offset.saturating_add(page.len()) < total,
        "offset": offset.saturating_add(page.len()),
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
    if !body.wx_id.ends_with("@chatroom") || body.wx_id.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    let trimmed = body.value.trim();
    if trimmed.is_empty() {
        return error(StatusCode::BAD_REQUEST, "emptyName");
    }
    if trimmed.chars().count() > 64 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let cached_owner = state
        .store
        .get_kv(&format!("room-owner:{}", body.wx_id))
        .await
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    match state
        .wx
        .set_chatroom_name_with_fallback(
            &session.wxid,
            &body.wx_id,
            trimmed,
            cached_owner.as_deref(),
        )
        .await
    {
        Ok(()) => {
            if let Ok(Some(mut room)) = state.store.get_room(&body.wx_id).await {
                room.name = trimmed.to_string();
                room.updated_at = Utc::now().timestamp();
                let _ = state.store.upsert_room(&room).await;
            }
            if let Ok(Some(mut binding)) = state.store.get_binding_by_wxid(&body.wx_id).await {
                binding.title = trimmed.to_string();
                binding.updated_at = Utc::now().timestamp();
                let _ = state.store.update_binding(&binding).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "roomWxId": body.wx_id, "name": trimmed })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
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
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .set_chatroom_remarks(&session.wxid, &body.wx_id, body.value.trim())
        .await
    {
        Ok(()) => {
            if let Ok(Some(mut room)) = state.store.get_room(&body.wx_id).await {
                room.remark = body.value.trim().to_string();
                room.updated_at = Utc::now().timestamp();
                let _ = state.store.upsert_room(&room).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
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
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .set_chatroom_nickname(&session.wxid, &body.wx_id, body.value.trim())
        .await
    {
        Ok(()) => {
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

/// Exact `ConfigSnapshot` contract expected by `webui/src/lib/api.ts` & `app.tsx`.
pub(crate) const TEMPLATES: [(&str, &str, &str); 6] = [
    ("CONTACT_MESSAGE_GROUP", "私聊消息前缀", ""),
    (
        "ROOM_MESSAGE_GROUP",
        "群聊消息前缀",
        r#"<a href="https://wx.invalid">#[wechat_name]</a>"#,
    ),
    (
        "OFFICIAL_MESSAGE_GROUP",
        "公众号消息前缀",
        r#"<a href="https://wx.invalid">#[name]</a>"#,
    ),
    ("MESSAGE_DISPLAY", "正文格式", "#[identity]#[br]#[body]"),
    ("CREATE_ROOM_NAME", "微信群对应的群名称", "#[alias_first]"),
    (
        "CREATE_CONTACT_NAME",
        "联系人对应的群名称",
        "#[alias]#[[name]]",
    ),
];

fn config_revision(
    cfg: &bridge_core::BotRuntimeConfig,
    settings: &BTreeMap<String, String>,
) -> String {
    // Hash only form-managed fields (exclude runtime `chat_id`, `bot_id`, `onboarding_completed`)
    // so background state updates never trigger spurious 409 conflicts (`v6:server.ts:447`).
    let form_cfg = json!({
        "selfMessage": cfg.self_message,
        "receivePublicAccount": cfg.receive_public_account,
        "onlyReceiveOfficialNotify": cfg.only_receive_official_notify,
        "emojiPicture": cfg.emoji_picture,
        "aiContextLimit": cfg.ai_context_limit,
        "botUiEmoji": cfg.bot_ui_emoji,
        "collapseConsecutiveSender": cfg.collapse_consecutive_sender,
        "syncWechat": cfg.sync_wechat,
        "deleteAvatarNotices": cfg.delete_avatar_notices,
        "deleteTitleNotices": cfg.delete_title_notices,
        "autoTranscript": cfg.auto_transcript,
        "autoArchive": cfg.auto_archive,
        "language": cfg.language,
        "forumTopicsMode": cfg.forum_topics_mode,
    });
    fingerprint(&json!([form_cfg, settings]))
}
async fn handle_v6_config_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let _guard = state.config_write.lock().await;
    if let Ok(env_now) = crate::v6_environment(state.store.as_ref()).await {
        let mut base = state.startup_env.write().await;
        if base.is_none() {
            *base = Some(env_now);
        }
    }
    let restart_req = state
        .restart_required
        .load(std::sync::atomic::Ordering::Relaxed);
    config_snapshot(&state, restart_req).await
}

async fn config_snapshot(state: &WebUiState, restart_required: bool) -> Response {
    let cfg = match state.store.get_v6_bot_config().await {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => return internal_err(e),
    };
    let settings = match crate::v6_environment(state.store.as_ref()).await {
        Ok(items) => items.into_iter().collect(),
        Err(e) => return internal_err(e),
    };
    let (ai_url, ai_key_set, ai_model, mut env_overridden) =
        resolve_ai_config_meta(state, &settings);

    let mut values = json!({
        "selfMessage": cfg.self_message,
        "receivePublicAccount": cfg.receive_public_account,
        "onlyReceiveOfficialNotify": cfg.only_receive_official_notify,
        "emojiPicture": cfg.emoji_picture,
        "botUiEmoji": cfg.bot_ui_emoji,
        "collapseConsecutiveSender": cfg.collapse_consecutive_sender,
        "syncWechat": cfg.sync_wechat,
        "deleteAvatarNotices": cfg.delete_avatar_notices,
        "deleteTitleNotices": cfg.delete_title_notices,
        "autoTranscript": cfg.auto_transcript,
        "autoArchive": cfg.auto_archive,
        "aiContextLimit": cfg.ai_context_limit,
        "language": cfg.language,
        "forumTopicsMode": cfg.forum_topics_mode,
        "AI_API_URL": ai_url,
        "AI_API_KEY": "",
        "OPEN_API_KEY": "",
        "AI_MODEL": ai_model,
    });

    let groups = json!([
        {"id":"connection","label":"账号与连接","caption":"登录和服务地址","icon":"network"},
        {"id":"proxy","label":"代理","caption":"微信和 Telegram 代理","icon":"network"},
        {"id":"advanced","label":"高级设置","caption":"任务、日志和历史清理","icon":"sliders"},
        { "id": "runtime", "label": "运行开关", "caption": "动态生效的转发与显示设置", "icon": "sliders" },
        { "id": "forward", "label": "Telegram 显示与转发", "caption": "Emoji 能力与单会话显示覆写", "icon": "send" },
        { "id":"templates","label":"消息样式","caption":"消息前缀、正文与群名","icon":"type" },
        { "id": "ai", "label": "AI 与语音", "caption": "OpenAI 兼容接口、模型选择与连接测试", "icon": "spark" }
    ]);
    let mut fields = json!([
        {"key":"language","label":"机器人语言","description":"切换 Telegram 提示语言","group":"runtime","type":"select","options":["zh-CN","en-US"],"source":"runtime"},
        { "key": "selfMessage", "label": "转发自己在微信发送的消息", "description": "同步自己在微信端发出的消息", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "receivePublicAccount", "label": "接收公众号消息", "description": "转发微信公众号推送", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "onlyReceiveOfficialNotify", "label": "公众号仅接收通知消息", "description": "过滤非通知类公众号推文", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "emojiPicture", "label": "微信表情以图片链接显示", "description": "用可点击原图链接替代动画表情下载", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "collapseConsecutiveSender", "label": "连续同人消息折叠名称", "description": "同一发送者连续多条消息只保留首条名称", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "botUiEmoji", "label": "Bot 界面展示 Emoji", "description": "控制 Bot 操作提示和按钮是否展示 Emoji", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "syncWechat", "label": "启动时同步群组信息", "description": "启动时自动同步微信通讯录和群成员", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "deleteAvatarNotices", "label": "自动删除头像更换通知", "description": "更新 TG 群头像后自动清理系统通知", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "deleteTitleNotices", "label": "自动删除群名更改通知", "description": "更新 TG 群名后自动清理系统通知", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "autoTranscript", "label": "语音自动转文字", "description": "自动转写收到的微信语音消息", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "autoArchive", "label": "7 天无消息自动归档", "description": "自动归档 7 天无消息的 Telegram 群聊，有新消息时自动移出归档，实时生效", "group": "runtime", "type": "boolean", "source": "runtime" },
        { "key": "forumTopicsMode", "label": "话题群模式（Forum Topics）", "description": "off（独立群） / official_only（仅公众号收进话题） / categorized（分类 3 群） / unified（单一总群），实时生效", "group": "forward", "type": "select", "options": ["off", "official_only", "categorized", "unified"], "source": "runtime" },
        { "key": "AI_API_URL", "label": "AI API 地址", "description": "OpenAI 兼容 Base URL（例如 https://api.openai.com/v1），保存后立即生效", "group": "ai", "type": "text", "source": "environment" },
        { "key": "OPEN_API_KEY", "label": "开放接口密钥", "description": "用于公众号开放接口，至少 16 个字符。留空保留。", "group": "advanced", "type": "password", "source": "environment" },
        { "key": "AI_API_KEY", "label": "AI API 密钥", "description": "留空则保留当前已保存的密钥，保存后立即生效", "group": "ai", "type": "password", "source": "environment" },
        { "key": "AI_MODEL", "label": "AI 模型名称", "description": "用于回复建议、/ai 命令与自动化脚本草稿生成，保存后立即生效", "group": "ai", "type": "text", "source": "environment" },
        { "key": "aiContextLimit", "label": "AI 上下文消息条数", "description": "调用 /ai 建议回复时读取的最近聊天记录条数（1-200），实时生效", "group": "ai", "type": "number", "min": 1, "max": 200, "source": "runtime" },
    ]);

    let mut defaults = json!({});
    for (key, label, default) in TEMPLATES {
        let value = settings
            .get(key)
            .map(String::as_str)
            .unwrap_or(default)
            .to_owned();
        if crate::compat::read_env(key).is_some() {
            env_overridden.push(key.into());
        }
        defaults[key] = json!(default);
        values[key] = json!(value);
        let description = match key {
            "MESSAGE_DISPLAY" => "用 #[identity]、#[br] 和 #[body] 组合前缀、换行与正文。",
            "CREATE_ROOM_NAME" | "CREATE_CONTACT_NAME" => {
                "创建群聊时使用。可用 #[alias_first]、#[alias]、#[name] 或 #[topic]。"
            }
            _ => "支持 HTML 和 #[wechat_name]、#[name] 等占位符。留空时隐藏前缀。",
        };
        fields.as_array_mut().unwrap().push(json!({"key":key,"label":label,"description":description,"group":"templates","type":"textarea","source":"environment"}));
    }
    if std::env::var("OPEN_API_KEY").is_ok_and(|v| !v.is_empty()) {
        env_overridden.push("OPEN_API_KEY".into());
    }
    let mut secrets = json!({"AI_API_KEY":ai_key_set,"OPEN_API_KEY":settings.get("OPEN_API_KEY").is_some_and(|v|!v.is_empty())||crate::compat::read_env("OPEN_API_KEY").is_some()});
    crate::compat::add_fields(
        &settings,
        &mut fields,
        &mut values,
        &mut secrets,
        &mut env_overridden,
    );
    Json(json!({
        "templateDefaults":defaults,
        "revision": config_revision(&cfg,&settings),
        "values": values,
        "secrets":secrets,
        "envOverridden": env_overridden,
        "restartRequired": restart_required,
        "runtimeAvailable": state.telegram.is_some(),
        "startedAt": state.started_at,
        "fields": fields,
        "groups": groups,
        "mode": state.mode(),
        "telegramEnabled": state.telegram.is_some(),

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

    let _guard = state.config_write.lock().await;
    let mut cfg = match state.store.get_v6_bot_config().await {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => return internal_err(e),
    };
    let mut env = match crate::v6_environment(state.store.as_ref()).await {
        Ok(v) => v,
        Err(e) => return internal_err(e),
    };
    let old_env = env.clone();
    {
        let mut base = state.startup_env.write().await;
        if base.is_none() {
            *base = Some(old_env.clone());
        }
    }
    let Some(revision) = body
        .get("revision")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    };
    if revision != config_revision(&cfg, &env) {
        return error(StatusCode::CONFLICT, "conflict");
    }
    let requested_source = body.get("source").and_then(Value::as_str);
    if let Some(src) = requested_source
        && !matches!(src, "environment" | "runtime")
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if requested_source == Some("runtime") && state.telegram.is_none() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "runtimeUnavailable");
    }
    let runtime_keys = [
        "selfMessage",
        "receivePublicAccount",
        "onlyReceiveOfficialNotify",
        "emojiPicture",
        "aiContextLimit",
        "botUiEmoji",
        "collapseConsecutiveSender",
        "syncWechat",
        "deleteAvatarNotices",
        "deleteTitleNotices",
        "autoTranscript",
        "autoArchive",
        "language",
        "forumTopicsMode",
    ];
    let mut restart = false;
    if let Some(map) = values_obj {
        for key in map.keys() {
            if matches!(key.as_str(), "revision" | "source" | "values")
                && body.get("values").is_none()
            {
                continue;
            }
            let is_rt = runtime_keys.contains(&key.as_str());
            let is_env = crate::compat::is_known_environment_key(key);
            if !is_rt && !is_env {
                return error(StatusCode::BAD_REQUEST, "invalidRequest");
            }
            if requested_source == Some("environment") && !is_env {
                return error(StatusCode::BAD_REQUEST, "invalidRequest");
            }
            if requested_source == Some("runtime") && !is_rt {
                return error(StatusCode::BAD_REQUEST, "invalidRequest");
            }
            if is_rt && state.telegram.is_none() {
                return error(StatusCode::SERVICE_UNAVAILABLE, "runtimeUnavailable");
            }
        }
        let mut templates = Vec::new();
        for (key, _, default) in TEMPLATES {
            if let Some(value) = map.get(key) {
                let Some(text) = value.as_str().filter(|s| s.chars().count() <= 4000) else {
                    return error(StatusCode::BAD_REQUEST, "invalidTemplate");
                };
                let effective = if text.trim().is_empty() && !key.ends_with("_GROUP") {
                    default
                } else {
                    text
                };
                if key == "MESSAGE_DISPLAY" && !effective.contains("#[body]") {
                    return error(StatusCode::BAD_REQUEST, "missingMessageBody");
                }
                templates.push((key, effective));
            }
        }
        if map
            .get("aiContextLimit")
            .is_some_and(|v| !v.as_i64().is_some_and(|n| (1..=200).contains(&n)))
        {
            return error(StatusCode::BAD_REQUEST, "invalidContextLimit");
        }
        if map
            .get("language")
            .is_some_and(|v| !v.as_str().is_some_and(|s| matches!(s, "zh-CN" | "en-US")))
        {
            return error(StatusCode::BAD_REQUEST, "invalidRequest");
        }
        if map.get("forumTopicsMode").is_some_and(|v| {
            !v.as_str()
                .is_some_and(|s| matches!(s, "off" | "official_only" | "categorized" | "unified"))
        }) {
            return error(StatusCode::BAD_REQUEST, "invalidRequest");
        }
        if map
            .get("OPEN_API_KEY")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty() && v.trim().len() < 16)
        {
            return error(StatusCode::BAD_REQUEST, "weakOpenApiKey");
        }
        for (key, val) in templates {
            env.insert(key.into(), val.into());
        }
        restart = match crate::compat::patch_environment(&mut env, map) {
            Ok(v) => v,
            Err("envOverridden") => return error(StatusCode::CONFLICT, "envOverridden"),
            Err(msg) => return error(StatusCode::BAD_REQUEST, msg),
        };
        if let Some(v) = map.get("selfMessage").and_then(Value::as_bool) {
            cfg.self_message = v;
        }
        if let Some(v) = map.get("receivePublicAccount").and_then(Value::as_bool) {
            cfg.receive_public_account = v;
        }
        if let Some(v) = map
            .get("onlyReceiveOfficialNotify")
            .and_then(Value::as_bool)
        {
            cfg.only_receive_official_notify = v;
        }
        if let Some(v) = map.get("emojiPicture").and_then(Value::as_bool) {
            cfg.emoji_picture = v;
        }
        if let Some(v) = map.get("aiContextLimit").and_then(Value::as_i64)
            && (1..=200).contains(&v)
        {
            cfg.ai_context_limit = v as i32;
        }
        if let Some(v) = map.get("botUiEmoji").and_then(Value::as_bool) {
            cfg.bot_ui_emoji = v;
        }
        if let Some(v) = map
            .get("collapseConsecutiveSender")
            .and_then(Value::as_bool)
        {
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
        if let Some(mode) = map.get("forumTopicsMode").and_then(Value::as_str)
            && matches!(mode, "off" | "official_only" | "categorized" | "unified")
        {
            cfg.forum_topics_mode = mode.to_string();
        }
    }
    if old_env != env
        && let Err(e) = state
            .store
            .set_app_setting("environment", &json!(env).to_string())
            .await
    {
        return internal_err(e);
    }
    if let Err(e) = state.store.save_v6_bot_config(&cfg).await {
        return internal_err(e);
    }
    // Dynamically compute `restartRequired` by comparing restart-sensitive keys against startup baseline.
    let dynamic_restart = {
        let base_guard = state.startup_env.read().await;
        if let Some(base) = base_guard.as_ref() {
            let live_keys = [
                "AI_API_KEY",
                "AI_API_URL",
                "AI_MODEL",
                "AI_CONTEXT_LIMIT",
                "OPEN_API_KEY",
                "VOICE_TRANSCRIPT_PROVIDER",
                "TENCENT_SECRET_ID",
                "TENCENT_SECRET_KEY",
            ];
            let all_keys: std::collections::BTreeSet<&String> =
                base.keys().chain(env.keys()).collect();
            all_keys.into_iter().any(|k| {
                !live_keys.contains(&k.as_str())
                    && !TEMPLATES.iter().any(|(tk, _, _)| *tk == k.as_str())
                    && base.get(k) != env.get(k)
            })
        } else {
            restart
        }
    };
    state
        .restart_required
        .store(dynamic_restart, std::sync::atomic::Ordering::Relaxed);
    let any_restart = dynamic_restart;
    if let Some(port) = &state.telegram {
        port.on_bot_config_updated(&cfg).await;
    }

    config_snapshot(&state, any_restart).await
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
struct TelegramDisplayPolicyStore {
    #[serde(default = "default_display_mode")]
    global: String,
    #[serde(default)]
    chats: HashMap<String, String>,
    #[serde(default)]
    revision: String,
}

fn default_display_mode() -> String {
    "auto".to_string()
}

impl Default for TelegramDisplayPolicyStore {
    fn default() -> Self {
        Self {
            global: "auto".into(),
            chats: HashMap::new(),
            revision: "1".into(),
        }
    }
}

async fn load_display_policy(
    store: &dyn bridge_storage::BridgeStore,
) -> TelegramDisplayPolicyStore {
    crate::display_policy(store)
        .await
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_else(|| TelegramDisplayPolicyStore {
            global: "compatible".into(),
            ..Default::default()
        })
}

async fn handle_telegram_display_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if state.telegram.is_none()
        || crate::compat::display_identity(state.store.as_ref())
            .await
            .ok()
            .flatten()
            .is_none()
    {
        return Json(json!({ "available": false })).into_response();
    }
    let policy = load_display_policy(state.store.as_ref()).await;
    let env_overridden = std::env::var("TELEGRAM_DISPLAY_MODE")
        .ok()
        .is_some_and(|s| !s.trim().is_empty());
    Json(json!({
        "available": true,
        "revision": if policy.revision.is_empty() { "1" } else { &policy.revision },
        "global": policy.global,
        "chats": policy.chats,
        "envOverridden": env_overridden,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct TelegramDisplayPatch {
    #[serde(rename = "chatId")]
    chat_id: Option<i64>,
    mode: Option<String>,
    #[allow(dead_code)]
    revision: Option<String>,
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
    if state.telegram.is_none()
        || crate::compat::display_identity(state.store.as_ref())
            .await
            .ok()
            .flatten()
            .is_none()
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, "telegramOffline");
    }
    let mode = patch.mode.as_deref().unwrap_or("inherit");
    if !matches!(mode, "inherit" | "auto" | "compatible" | "enhanced") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidDisplayMode" })),
        )
            .into_response();
    }
    let _guard = state.config_write.lock().await;
    let mut policy = load_display_policy(state.store.as_ref()).await;
    let current_rev = if policy.revision.is_empty() {
        "1"
    } else {
        policy.revision.as_str()
    };
    let Some(req_rev) = patch
        .revision
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    };
    if req_rev != current_rev {
        return error(StatusCode::CONFLICT, "conflict");
    }
    if let Some(cid) = patch.chat_id {
        if cid == 0 {
            return error(StatusCode::BAD_REQUEST, "invalidDisplayChatId");
        }
        if mode == "inherit" {
            policy.chats.remove(&cid.to_string());
        } else {
            if !policy.chats.contains_key(&cid.to_string()) && policy.chats.len() >= 1000 {
                return error(StatusCode::BAD_REQUEST, "displayOverridesLimit");
            }
            policy.chats.insert(cid.to_string(), mode.to_string());
        }
    } else {
        policy.global = mode.to_string();
    }
    policy.revision = uuid::Uuid::new_v4().to_string();
    if let Err(e) = crate::save_display_policy(state.store.as_ref(), &json!(policy)).await {
        return internal_err(e);
    }
    let policy = load_display_policy(state.store.as_ref()).await;
    let env_overridden = std::env::var("TELEGRAM_DISPLAY_MODE")
        .ok()
        .is_some_and(|s| !s.trim().is_empty());
    Json(json!({
        "available": true,
        "revision": policy.revision,
        "global": policy.global,
        "chats": policy.chats,
        "envOverridden": env_overridden,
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
    let wx_trimmed = q.wx_id.trim();
    if wx_trimmed.is_empty() || wx_trimmed.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if let Some(ref room_id) = q.room_id
        && !room_id.is_empty()
        && (room_id.len() > 256
            || (!room_id.ends_with("@chatroom") && !room_id.ends_with("@im.chatroom")))
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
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
    if let Some(u) = url {
        let url_hash = format!("{:x}", Sha256::digest(u.as_bytes()));
        let hashed_path = cache_dir.join(format!("{url_hash}.png"));
        if let Ok(bytes) = tokio::fs::read(&hashed_path).await
            && !bytes.is_empty()
        {
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            return resp;
        }
        if let Ok((bytes, ct)) = fetch_allowed_image_bytes(&u, false).await
            && !bytes.is_empty()
        {
            let raw_bytes = bytes.clone();
            let (final_bytes, final_ct) = match tokio::task::spawn_blocking(move || {
                bridge_media::normalize_avatar_96_png(&raw_bytes)
            })
            .await
            {
                Ok(Ok(png)) if !png.is_empty() => {
                    let _ = tokio::fs::create_dir_all(&cache_dir).await;
                    let _ = tokio::fs::write(&hashed_path, &png).await;
                    (png, "image/png")
                }
                _ => (bytes, ct),
            };
            {
                let mut cache = state.avatar_bytes.write().await;
                if cache.len() >= 256 {
                    cache.clear();
                }
                cache.insert(q.wx_id.clone(), (final_bytes.clone(), final_ct.to_string()));
            }
            let mut resp = final_bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(final_ct));
            return resp;
        }
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "avatarUnavailable" })),
    )
        .into_response()
}

fn webui_media_dir() -> PathBuf {
    let storage_root = std::env::var("STORAGE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("storage"));
    storage_root.join("webui-media")
}

fn is_strict_media_uuid(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'-')
        && uuid::Uuid::parse_str(id).is_ok()
}

fn resolve_media_file(att_id: &str) -> Option<PathBuf> {
    // Strictly allow only UUID-shaped media IDs (never `.meta.json`, `.thumb.jpg`, or arbitrary files).
    if !is_strict_media_uuid(att_id) {
        return None;
    }
    let media_candidate = webui_media_dir().join(att_id);
    if media_candidate.is_file() {
        return Some(media_candidate);
    }
    let save_root = std::env::var("SAVE_FILES_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("save-files"));
    let legacy_candidate = save_root.join(att_id);
    if legacy_candidate.is_file() {
        return Some(legacy_candidate);
    }
    None
}

async fn read_media_meta(state: &WebUiState, att_id: &str) -> Option<Value> {
    let meta_path = webui_media_dir().join(format!("{att_id}.meta.json"));
    if let Ok(bytes) = tokio::fs::read(&meta_path).await
        && let Ok(meta) = serde_json::from_slice(&bytes)
    {
        return Some(meta);
    }
    state.store.get_legacy_media(att_id).await.ok().flatten()
}

fn detect_mime_and_ext(bytes: &[u8], hint_name: Option<&str>) -> (&'static str, &'static str) {
    let hint_lower = hint_name.map(|s| s.to_ascii_lowercase()).unwrap_or_default();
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
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return ("audio/wav", "wav");
    }
    if bytes.starts_with(b"fLaC") {
        return ("audio/flac", "flac");
    }
    if bytes.starts_with(b"\x1A\x45\xDF\xA3") {
        // EBML covers both Matroska (.mkv) and WebM (video or audio). Avoid misclassifying
        // `.mkv` or video `.webm` streams as `audio/webm` (`v6:src/webui/media.ts:18-26`).
        let probe = &bytes[..bytes.len().min(4096)];
        let has_video_codec = [b"V_VP8".as_slice(), b"V_VP9", b"V_AV1", b"V_MPEG", b"V_THEORA"]
            .iter()
            .any(|needle| probe.windows(needle.len()).any(|w| w == *needle));
        if hint_lower.ends_with(".mkv") {
            return ("application/octet-stream", "mkv");
        }
        if has_video_codec {
            return (
                "application/octet-stream",
                if hint_lower.ends_with(".webm") {
                    "webm"
                } else {
                    "mkv"
                },
            );
        }
        if hint_lower.ends_with(".webm") {
            return ("audio/webm", "webm");
        }
        return ("application/octet-stream", "bin");
    }
    if bytes.starts_with(b"OggS") {
        return ("audio/ogg", "ogg");
    }
    if bytes.starts_with(b"ID3") {
        return ("audio/mpeg", "mp3");
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xF0) == 0xF0 {
        if hint_lower.ends_with(".aac") {
            return ("audio/aac", "aac");
        }
        if (bytes[1] & 0x06) == 0 {
            return ("audio/aac", "aac");
        }
        return ("audio/mpeg", "mp3");
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        return ("audio/mpeg", "mp3");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"M4A " || brand == b"M4B " || hint_lower.ends_with(".m4a") {
            return ("audio/mp4", "m4a");
        }
        return ("video/mp4", "mp4");
    }
    if bytes.starts_with(b"%PDF-") {
        return ("application/pdf", "pdf");
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return ("application/zip", "zip");
    }
    if !hint_lower.is_empty() {
        if hint_lower.ends_with(".jpg") || hint_lower.ends_with(".jpeg") {
            return ("image/jpeg", "jpg");
        }
        if hint_lower.ends_with(".png") {
            return ("image/png", "png");
        }
        if hint_lower.ends_with(".gif") {
            return ("image/gif", "gif");
        }
        if hint_lower.ends_with(".webp") {
            return ("image/webp", "webp");
        }
        if hint_lower.ends_with(".mp4") {
            return ("video/mp4", "mp4");
        }
        if hint_lower.ends_with(".m4a") {
            return ("audio/mp4", "m4a");
        }
        if hint_lower.ends_with(".webm") {
            return ("audio/webm", "webm");
        }
        if hint_lower.ends_with(".wav") {
            return ("audio/wav", "wav");
        }
        if hint_lower.ends_with(".aac") {
            return ("audio/aac", "aac");
        }
        if hint_lower.ends_with(".flac") {
            return ("audio/flac", "flac");
        }
        if hint_lower.ends_with(".ogg") || hint_lower.ends_with(".oga") {
            return ("audio/ogg", "ogg");
        }
        if hint_lower.ends_with(".mp3") {
            return ("audio/mpeg", "mp3");
        }
        if hint_lower.ends_with(".pdf") {
            return ("application/pdf", "pdf");
        }
        if hint_lower.ends_with(".txt") || hint_lower.ends_with(".md") || hint_lower.ends_with(".log")
        {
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
    let ct_ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or("").trim())
        .is_some_and(|s| s.eq_ignore_ascii_case("application/octet-stream"));
    if !ct_ok {
        return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "binaryRequired");
    }
    if q.name
        .as_ref()
        .is_some_and(|name| name.chars().count() > 240)
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if q.kind
        .as_deref()
        .is_some_and(|k| !matches!(k, "auto" | "voice"))
    {
        return error(StatusCode::BAD_REQUEST, "invalidMediaType");
    }
    if body.len() > 50 * 1024 * 1024 {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "mediaTooLarge");
    }
    if body.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "emptyMedia" })),
        )
            .into_response();
    }
    let dir = webui_media_dir();
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        return internal_err(e.into());
    }
    let att_id = uuid::Uuid::new_v4().to_string();
    let (mime, ext) = detect_mime_and_ext(&body, q.name.as_deref());
    if q.kind.as_deref() == Some("voice") && !mime.starts_with("audio/") {
        return error(StatusCode::BAD_REQUEST, "invalidVoiceFormat");
    }
    let file_name = q
        .name
        .as_deref()
        .map(|s| {
            s.trim()
                .chars()
                .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '\0' | '"' | '<' | '>' | '|'))
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{att_id}.{ext}"));
    let kind = match q.kind.as_deref() {
        Some("voice") => "voice",
        _ if mime == "image/gif" || file_name.to_ascii_lowercase().ends_with(".gif") => "emoji",
        _ if mime.starts_with("image/") => "image",
        _ if mime.starts_with("video/") => "video",
        _ if mime.starts_with("audio/") => "audio",
        _ => "file",
    };
    if let Err(e) = tokio::fs::write(dir.join(&att_id), &body).await {
        return internal_err(e.into());
    }
    match persist_metadata(
        state.store.as_ref(),
        &att_id,
        &body,
        &file_name,
        kind,
        mime,
    )
    .await
    {
        Ok(meta) => (StatusCode::CREATED, Json(meta)).into_response(),
        Err(e) => {
            let _ = tokio::fs::remove_file(dir.join(&att_id)).await;
            internal_err(e)
        }
    }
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
    let xml = extract_source_xml(Some(src_str))?;
    let raw_msg_id = src
        .get("MsgId")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    let kind = msg.msg_type.as_deref().unwrap_or("file");

    let (bytes, suggested_name) = match kind {
        "image" => {
            let aes_key = extract_xml_attr(&xml, "aeskey");
            let big_url = extract_xml_attr(&xml, "cdnbigimgurl");
            let mid_url = extract_xml_attr(&xml, "cdnmidimgurl");
            let hd_len: u64 = extract_xml_attr(&xml, "hdlength").parse().unwrap_or(0);
            let mid_len: u64 = extract_xml_attr(&xml, "length").parse().unwrap_or(0);
            let tp_url = extract_xml_attr(&xml, "tphdurl");
            let tp_url = if tp_url.is_empty() {
                extract_xml_attr(&xml, "tpurl")
            } else {
                tp_url
            };
            let tp_auth = extract_xml_attr(&xml, "tpauthkey");
            let mut res: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("no image source"));
            if !tp_url.is_empty() {
                res = state
                    .wx
                    .download_tp_media(&tp_url, &tp_auth, &aes_key, false)
                    .await;
            }
            if res.is_err() && !aes_key.is_empty() && !big_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_image(&session.wxid, &aes_key, &big_url)
                    .await;
                if res.is_err() {
                    res = state
                        .wx
                        .cdn_download_media(&session.wxid, 2, &aes_key, &big_url, hd_len.max(mid_len), "")
                        .await;
                }
            }
            if res.is_err() {
                let to_target = if msg.wxid.ends_with("@chatroom") || msg.wxid.ends_with("@im.chatroom") || msg.direction == "outgoing" {
                    msg.wxid.as_str()
                } else {
                    session.wxid.as_str()
                };
                res = state
                    .wx
                    .download_image(&session.wxid, to_target, raw_msg_id, hd_len.max(mid_len))
                    .await;
                if res.is_err() && to_target != msg.wxid.as_str() {
                    res = state
                        .wx
                        .download_image(&session.wxid, &msg.wxid, raw_msg_id, hd_len.max(mid_len))
                        .await;
                }
            }
            if res.is_err() && !aes_key.is_empty() && !mid_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_image(&session.wxid, &aes_key, &mid_url)
                    .await;
                if res.is_err() {
                    res = state
                        .wx
                        .cdn_download_media(&session.wxid, 2, &aes_key, &mid_url, mid_len, "")
                        .await;
                }
            }
            (res.ok()?, format!("image-{}.jpg", msg.id))
        }
        "emoji" | "sticker" => {
            let parsed = bridge_core::parse_sticker_xml(&xml);
            let md5 = parsed
                .as_ref()
                .map(|p| p.md5.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| extract_xml_attr(&xml, "md5"));
            let cdn_url = parsed
                .as_ref()
                .map(|p| p.cdn_url.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| extract_xml_attr(&xml, "cdnurl"));
            let encrypt_url = parsed
                .as_ref()
                .map(|p| p.encrypt_url.clone())
                .unwrap_or_default();
            let aes_key = parsed
                .as_ref()
                .map(|p| p.aes_key.clone())
                .unwrap_or_default();
            let tp_url = parsed
                .as_ref()
                .map(|p| p.tp_url.clone())
                .unwrap_or_default();
            let tp_auth = parsed
                .as_ref()
                .map(|p| p.auth_key.clone())
                .unwrap_or_default();
            let extern_url = parsed
                .as_ref()
                .map(|p| p.extern_url.clone())
                .unwrap_or_default();
            let thumb_url = parsed
                .as_ref()
                .map(|p| p.thumb_url.clone())
                .unwrap_or_default();
            let bytes = state
                .wx
                .download_emoji_candidates(
                    &session.wxid,
                    &md5,
                    &cdn_url,
                    &encrypt_url,
                    &aes_key,
                    &tp_url,
                    &tp_auth,
                    &extern_url,
                    &thumb_url,
                )
                .await
                .ok()?;
            (bytes, format!("emoji-{}.gif", msg.id))
        }
        "voice" => {
            let buf_id = extract_xml_attr(&xml, "bufid");
            let length: u64 = extract_xml_attr(&xml, "length").parse().unwrap_or(0);
            let from_user = msg
                .sender_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    src.get("FromUserName")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                })
                .unwrap_or(&msg.wxid);
            let raw_voice = state
                .wx
                .download_voice(&session.wxid, from_user, raw_msg_id, &buf_id, length)
                .await
                .ok()?;
            let ogg = state.media.wechat_voice_to_ogg(&raw_voice).await.ok()?;
            (ogg, format!("voice-{}.ogg", msg.id))
        }
        "video" => {
            let length: u64 = extract_xml_attr(&xml, "length").parse().unwrap_or(0);
            let aes_key = extract_xml_attr(&xml, "aeskey");
            let cdn_url = extract_xml_attr(&xml, "cdnvideourl");
            let tp_url = extract_xml_attr(&xml, "tpvideourl");
            let tp_auth = extract_xml_attr(&xml, "tpauthkey");
            let mut res: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("no video source"));
            if !tp_url.is_empty() {
                res = state
                    .wx
                    .download_tp_media(&tp_url, &tp_auth, &aes_key, false)
                    .await;
            }
            if res.is_err() {
                let to_target = if msg.wxid.ends_with("@chatroom") || msg.wxid.ends_with("@im.chatroom") || msg.direction == "outgoing" {
                    msg.wxid.as_str()
                } else {
                    session.wxid.as_str()
                };
                res = state
                    .wx
                    .download_video(&session.wxid, to_target, raw_msg_id, length)
                    .await;
                if res.is_err() && to_target != msg.wxid.as_str() {
                    res = state
                        .wx
                        .download_video(&session.wxid, &msg.wxid, raw_msg_id, length)
                        .await;
                }
            }
            if res.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_media(&session.wxid, 4, &aes_key, &cdn_url, length, "")
                    .await;
            }
            (res.ok()?, format!("video-{}.mp4", msg.id))
        }
        "file" => {
            let app = bridge_core::parse_app_msg(&xml)?;
            // Match `v6:media.ts:11` (`MAX_DOWNLOAD_BYTES = 256 MiB`) for buffered on-demand WebUI/MCP downloads.
            if app.total_len > 256 * 1024 * 1024 {
                return None;
            }
            let mut res: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("no file source"));
            if !app.tp_url.is_empty() {
                res = state
                    .wx
                    .download_tp_media(&app.tp_url, &app.tp_auth_key, &app.aes_key, false)
                    .await;
            }
            if res.is_err() && (!app.attach_id.is_empty() || msg.remote_id.is_some()) {
                res = state
                    .wx
                    .download_file_v6(
                        &session.wxid,
                        &msg.wxid,
                        raw_msg_id,
                        msg.remote_id.as_deref().unwrap_or(""),
                        &xml,
                        &app.attach_id,
                        app.total_len,
                    )
                    .await;
            }
            if res.is_err() && !app.aes_key.is_empty() && !app.cdn_attach_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_media(
                        &session.wxid,
                        8,
                        &app.aes_key,
                        &app.cdn_attach_url,
                        app.total_len,
                        &app.md5,
                    )
                    .await;
            }
            let bytes = res.ok()?;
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
    persist_metadata(
        state.store.as_ref(),
        &att_id,
        &bytes,
        &suggested_name,
        kind,
        mime,
    )
    .await
    .ok()?;
    let mut updated = msg.clone();
    updated.attachment_id = Some(att_id.clone());
    let _ = state.store.insert_inbox_message(&updated).await;
    Some((att_id, bytes, suggested_name))
}

/// Extracts an XML attribute value tolerating whitespace around `=` (e.g. `cdnurl = "..."`).
fn extract_xml_attr(xml: &str, attr: &str) -> String {
    let lower_xml = xml.to_ascii_lowercase();
    let lower_attr = attr.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower_xml[search_from..].find(&lower_attr) {
        let pos = search_from + rel;
        let prev_ok = pos == 0
            || !xml.as_bytes()[pos - 1].is_ascii_alphanumeric() && xml.as_bytes()[pos - 1] != b'_';
        let after_name = &xml[pos + lower_attr.len()..];
        let trimmed = after_name.trim_start();
        if prev_ok && let Some(after_eq) = trimmed.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            if let Some(quote) = after_eq.chars().next()
                && (quote == '"' || quote == '\'')
            {
                let rest = &after_eq[1..];
                if let Some(end) = rest.find(quote) {
                    return rest[..end].replace("&amp;", "&");
                }
            }
        }
        search_from = pos + lower_attr.len();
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
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    }
    let kind = match msg.msg_type.as_deref().unwrap_or("file") {
        "sticker" => "emoji",
        other => other,
    };
    if let Some(att_id) = msg
        .attachment_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && let Some(candidate) = resolve_media_file(att_id)
        && let Ok(bytes) = tokio::fs::read(&candidate).await
    {
        let meta = read_media_meta(&state, att_id).await;
        let details_title = msg
            .details
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|d| d.get("title").and_then(Value::as_str).map(String::from));
        let hint_name = meta
            .as_ref()
            .and_then(|m| m.get("name").and_then(Value::as_str).map(String::from))
            .or(details_title)
            .or_else(|| {
                (!msg.body.trim().is_empty() && !msg.body.starts_with('['))
                    .then(|| msg.body.clone())
            });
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

    // Enforce `v6:media.ts:11` (`MAX_DOWNLOAD_BYTES = 256 MiB`) -> HTTP 413 `downloadTooLarge`.
    if msg.msg_type.as_deref() == Some("file")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(app) = bridge_core::parse_app_msg(&xml)
        && app.total_len > 256 * 1024 * 1024
    {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "downloadTooLarge");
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

    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "mediaMissing" })),
    )
        .into_response()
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
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    binary::file_response(&state, &headers, &id, candidate).await
}

async fn handle_media_thumbnail(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(candidate) = resolve_media_file(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "thumbnailUnavailable" })),
        )
            .into_response();
    };
    let meta = read_media_meta(&state, &id).await;
    let is_video = meta
        .as_ref()
        .and_then(|m| m["kind"].as_str())
        .is_some_and(|k| k == "video")
        || meta
            .as_ref()
            .and_then(|m| m["mime"].as_str())
            .is_some_and(|m| m.starts_with("video/"));
    if meta.is_some() && !is_video {
        return error(StatusCode::NOT_FOUND, "thumbnailUnavailable");
    }
    let lock = {
        let mut locks = state.thumbnail_locks.lock().await;
        if locks.len() > 256 {
            locks.retain(|_, v| Arc::strong_count(v) > 1);
        }
        Arc::clone(
            locks
                .entry(id.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    };
    let _per_id_guard = lock.lock().await;
    let thumb_path = webui_media_dir().join(format!("{id}.thumb.jpg"));
    if !thumb_path.is_file() {
        let tmp_path = webui_media_dir().join(format!("{id}.{}.thumb.jpg", uuid::Uuid::new_v4()));
        if state
            .media
            .extract_video_thumbnail_file(&candidate, &tmp_path)
            .await
            .is_err()
        {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "thumbnailUnavailable" })),
            )
                .into_response();
        }
        let _ = tokio::fs::rename(&tmp_path, &thumb_path).await;
    }
    match tokio::fs::read(&thumb_path).await {
        Ok(bytes) if !bytes.is_empty() => {
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            resp
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "thumbnailUnavailable" })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct TranscriptMediaQuery {
    #[allow(dead_code)]
    path: Option<String>,
    id: String,
    token: Option<String>,
}

async fn handle_media_transcript(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(msg_id): AxumPath<i64>,
    Query(q): Query<TranscriptMediaQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let path = q.path.as_deref().unwrap_or("root");
    let valid_path = path == "root"
        || (!path.is_empty()
            && path.len() <= 80
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')));
    let valid_id = !q.id.is_empty()
        && q.id.len() <= 128
        && q.id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_path || !valid_id {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(msg_id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    let Some(app) = bridge_core::parse_app_msg(&xml) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    let Some(rec) = select_transcript(&app.record_item, path) else {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    };
    let Some(att) = rec
        .attachments
        .iter()
        .find(|a| a.id == q.id || a.data_id == q.id)
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    // Enforce `v6:messages.ts:254` (`MAX_DOWNLOAD_BYTES = 256 MiB`) before downloading into RAM.
    if att.data_len > 256 * 1024 * 1024 {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "downloadTooLarge");
    }

    // Deterministic UUID-shaped ID (`[a-f0-9-]{36}`) compatible with `scripts/wechat-mcp.cjs:63`
    // and checked BEFORE the WeChat offline guard so cached attachments still open offline.
    let digest_hex = fingerprint(&json!(["transcript", msg_id, path, &att.id]));
    let safe_key = format!(
        "{}-{}-{}-{}-{}",
        &digest_hex[0..8],
        &digest_hex[8..12],
        &digest_hex[12..16],
        &digest_hex[16..20],
        &digest_hex[20..32]
    );
    if let Some(existing) = resolve_media_file(&safe_key)
        && let Ok(bytes) = tokio::fs::read(&existing).await
        && !bytes.is_empty()
    {
        let (mime, _) = detect_mime_and_ext(&bytes, Some(&att.file_name));
        return Json(json!({
            "id": safe_key,
            "name": att.file_name,
            "kind": att.kind,
            "mime": mime,
            "size": bytes.len(),
        }))
        .into_response();
    }

    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };

    let downloaded = if att.kind == "emoji" {
        let cdn_res = if !att.cdn_key.is_empty()
            && !att.cdn_url.is_empty()
            && !att.cdn_url.starts_with("http://")
            && !att.cdn_url.starts_with("https://")
        {
            state
                .wx
                .cdn_download_record_item(
                    &session.wxid,
                    2,
                    &att.cdn_key,
                    &att.cdn_url,
                    &att.data_id,
                    att.data_len,
                    &att.full_md5,
                )
                .await
                .ok()
                .filter(|b| !b.is_empty() && wechat_pad::aes128::has_plain_image_magic(b))
        } else {
            None
        };
        match cdn_res {
            Some(b) => Ok(b),
            None => {
                state
                    .wx
                    .download_emoji_candidates(
                        &session.wxid,
                        &att.full_md5,
                        &att.cdn_url,
                        &att.encrypt_url,
                        &att.cdn_key,
                        &att.tp_url,
                        &att.auth_key,
                        &att.extern_url,
                        &att.thumb_url,
                    )
                    .await
            }
        }
    } else {
        let data_type = match att.kind.as_str() {
            "image" => 2,
            "video" => 4,
            _ => 8,
        };
        state
            .wx
            .cdn_download_record_item(
                &session.wxid,
                data_type,
                &att.cdn_key,
                &att.cdn_url,
                &att.data_id,
                att.data_len,
                &att.full_md5,
            )
            .await
    };
    let Ok(bytes) = downloaded else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    if bytes.is_empty() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    }
    let dir = webui_media_dir();
    let _ = tokio::fs::create_dir_all(&dir).await;
    let _ = tokio::fs::write(dir.join(&safe_key), &bytes).await;
    let (mime, _) = detect_mime_and_ext(&bytes, Some(&att.file_name));
    match persist_metadata(
        state.store.as_ref(),
        &safe_key,
        &bytes,
        &att.file_name,
        &att.kind,
        mime,
    )
    .await
    {
        Ok(meta) => Json(meta).into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_media_red_packet(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    let Some(rp) = bridge_core::parse_red_packet_xml(&xml) else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    let Some(cover_url) = rp.cover_url else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    match fetch_allowed_image_bytes(&cover_url, true).await {
        Ok((bytes, ct)) if !bytes.is_empty() => {
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        _ => error(StatusCode::NOT_FOUND, "coverUnavailable"),
    }
}

async fn handle_red_packet_info(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "redPacketUnavailable");
    };
    if msg.hidden != 0
        || msg.revoke_status.as_deref() == Some("revoked")
        || msg.msg_type.as_deref() != Some("red_packet")
    {
        return error(StatusCode::NOT_FOUND, "redPacketUnavailable");
    }
    if msg.direction == "outgoing" && !msg.wxid.ends_with("@chatroom") {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    };
    let Some(rp) = bridge_core::parse_red_packet_xml(&xml) else {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    };
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    if !red_packet_owned_by_account(msg.source.as_deref(), &session.wxid) {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    if !rp.send_id.is_empty()
        && let Some(resp_obj) =
            resolve_stored_red_packet_state(state.store.as_ref(), &session.wxid, &rp.send_id).await
    {
        return Json(resp_obj).into_response();
    }
    if rp.is_wecom() {
        return error(StatusCode::CONFLICT, "wecomGroup");
    }
    if !rp.is_claimable() {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    let now = Utc::now().timestamp();
    let expires_at = now + 120;
    {
        let mut map = state.red_packet_confirmations.write().await;
        map.retain(|_, (_, _, exp)| *exp >= now);
        if map.len() > 2048 {
            map.clear();
        }
        map.insert(token.clone(), (id, session.wxid.clone(), expires_at));
    }
    Json(json!({
        "state": "ready",
        "canOpen": true,
        "confirmation": token,
    }))
    .into_response()
}

fn red_packet_owned_by_account(source: Option<&str>, self_wxid: &str) -> bool {
    // Strictly fail CLOSED when source metadata is missing, malformed, or lacks account match
    // (`v6:src/webui/red-packets.ts:2-8`).
    let Some(raw) = source else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    let extract = |k: &str| {
        val.get(k)
            .and_then(|v| {
                v.as_str()
                    .or_else(|| v.get("string").and_then(Value::as_str))
            })
            .unwrap_or("")
            .trim()
    };
    let self_tag = extract("SelfWxid");
    if !self_tag.is_empty() {
        return self_tag == self_wxid;
    }
    let from = extract("FromUserName");
    let to = extract("ToUserName");
    if from.is_empty() && to.is_empty() {
        return false;
    }
    from == self_wxid || to == self_wxid
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RedPacketOpenBody {
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    confirmation: String,
}

async fn handle_red_packet_open(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
    raw_body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let body: RedPacketOpenBody = match serde_json::from_slice(&raw_body) {
        Ok(b) => b,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalidRequest"),
    };
    let conf = body.confirmation.trim();
    let valid_conf_hex = conf.len() == 32
        && conf
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !body.confirm || !valid_conf_hex {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "redPacketUnavailable");
    };
    if msg.hidden != 0
        || msg.revoke_status.as_deref() == Some("revoked")
        || msg.msg_type.as_deref() != Some("red_packet")
        || (msg.direction == "outgoing" && !msg.wxid.ends_with("@chatroom"))
        || !red_packet_owned_by_account(msg.source.as_deref(), &session.wxid)
    {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    };
    let Some(rp) = bridge_core::parse_red_packet_xml(&xml) else {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    };
    if rp.is_wecom() {
        return error(StatusCode::CONFLICT, "wecomGroup");
    }
    if !rp.is_claimable() {
        return error(StatusCode::CONFLICT, "redPacketUnavailable");
    }
    let key = format!("packet:{}:{}", session.wxid, rp.send_id);
    let state_kv_key = format!("rp-state:{}:{}", session.wxid, rp.send_id);
    if !rp.send_id.is_empty()
        && let Some(resp_obj) =
            resolve_stored_red_packet_state(state.store.as_ref(), &session.wxid, &rp.send_id).await
    {
        return Json(resp_obj).into_response();
    }
    let now = Utc::now().timestamp();
    let valid = {
        let mut map = state.red_packet_confirmations.write().await;
        matches!(
            map.remove(conf),
            Some((msg_id, acct, exp)) if msg_id == id && acct == session.wxid && now <= exp
        )
    };
    if !valid {
        return error(StatusCode::CONFLICT, "redPacketConfirmationExpired");
    }
    if rp.send_id.is_empty()
        || !matches!(
            state.store.reserve_send(&key, &msg.wxid).await,
            Ok(bridge_storage::SendReservation::Fresh)
        )
    {
        return Json(json!({"state":"unknown","canOpen":false})).into_response();
    }
    let owner_id = resolve_red_packet_owner_id(&state).await;
    // Persist `'opening'` state BEFORE calling Pad so a crash mid-open can never
    // allow duplicate opening in either `rs` or `v6` (`v6:RedPacketService.ts:132,196`).
    let opening_payload = json!({
        "state": "opening",
        "canOpen": false,
        "conversation": msg.wxid,
        "remoteId": msg.remote_id.as_deref().unwrap_or(""),
        "updatedAt": Utc::now().timestamp_millis(),
    });
    let _ = state
        .store
        .set_kv(&state_kv_key, &opening_payload.to_string())
        .await;
    let _ = state
        .store
        .upsert_v6_red_packet_state(
            &session.wxid,
            &rp.send_id,
            &msg.wxid,
            msg.remote_id.as_deref().unwrap_or(""),
            owner_id,
            "opening",
            None,
            None,
        )
        .await;
    let (v6_state, v6_amount, v6_reason, payload) = match state
        .wx
        .open_hong_bao(&session.wxid, &xml, &msg.wxid, &rp.send_id, &rp.scene_id)
        .await
    {
        wechat_pad::RedPacketOpenOutcome::Received { amount_fen } => (
            "received",
            Some(amount_fen),
            None,
            json!({
                "state": "received",
                "canOpen": false,
                "amountFen": amount_fen,
            }),
        ),
        wechat_pad::RedPacketOpenOutcome::Unavailable { reason } => (
            "unavailable",
            None,
            Some(reason),
            json!({
                "state": "unavailable",
                "canOpen": false,
                "reason": reason,
            }),
        ),
        wechat_pad::RedPacketOpenOutcome::Unknown => (
            "unknown",
            None,
            None,
            json!({
                "state": "unknown",
                "canOpen": false,
            }),
        ),
    };
    let mut persisted_kv = payload.clone();
    persisted_kv["conversation"] = json!(msg.wxid);
    persisted_kv["remoteId"] = json!(msg.remote_id.as_deref().unwrap_or(""));
    persisted_kv["updatedAt"] = json!(Utc::now().timestamp_millis());
    let _ = state
        .store
        .set_kv(&state_kv_key, &persisted_kv.to_string())
        .await;
    let _ = state
        .store
        .upsert_v6_red_packet_state(
            &session.wxid,
            &rp.send_id,
            &msg.wxid,
            msg.remote_id.as_deref().unwrap_or(""),
            owner_id,
            v6_state,
            v6_amount,
            v6_reason,
        )
        .await;
    let _ = state.store.complete_send(&key, "processed").await;
    Json(payload).into_response()
}

fn project_red_packet_public_state(parsed: &Value) -> Value {
    let st = parsed
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut out = json!({ "state": st, "canOpen": st == "ready" });
    if st == "received"
        && let Some(amt) = parsed
            .get("amountFen")
            .or_else(|| parsed.get("amount"))
            .and_then(Value::as_i64)
    {
        out["amountFen"] = json!(amt);
    }
    if let Some(reason) = parsed.get("reason").and_then(Value::as_str)
        && !reason.is_empty()
    {
        out["reason"] = json!(reason);
    }
    out
}

/// Resolves authoritative stored red-packet state across both Rust `app_kv` (`rp-state:*`)
/// and shared `red_packets` table so newer `v6` terminal states are never shadowed by stale `app_kv`.
async fn resolve_stored_red_packet_state(
    store: &dyn bridge_storage::BridgeStore,
    account: &str,
    send_id: &str,
) -> Option<Value> {
    let kv_val = store
        .get_kv(&format!("rp-state:{account}:{send_id}"))
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let tbl_val = store
        .get_v6_red_packet_state(account, send_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.get("state").and_then(Value::as_str) != Some("ready"));

    let rank = |v: &Value| -> (u8, i64) {
        let st = v.get("state").and_then(Value::as_str).unwrap_or("unknown");
        let prio = match st {
            "received" => 3,
            "unavailable" => 2,
            _ => 1,
        };
        let ts = v
            .get("updatedAt")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        (prio, ts)
    };

    match (kv_val, tbl_val) {
        (Some(kv), Some(tbl)) => {
            let (kp, kt) = rank(&kv);
            let (tp, tt) = rank(&tbl);
            // Terminal `received` wins over `unknown`; otherwise prefer newer `updatedAt`, breaking ties toward `red_packets`.
            let chosen = if tp > kp || (tp == kp && tt >= kt) {
                tbl
            } else {
                kv
            };
            Some(project_red_packet_public_state(&chosen))
        }
        (Some(kv), None) => Some(project_red_packet_public_state(&kv)),
        (None, Some(tbl)) => Some(project_red_packet_public_state(&tbl)),
        (None, None) => None,
    }
}

async fn resolve_red_packet_owner_id(state: &WebUiState) -> i64 {
    if let Some(id) = state
        .telegram
        .as_ref()
        .and_then(|tg| tg.mini_app_owner_id())
        .filter(|&id| id > 0)
    {
        return id;
    }
    state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .map(|c| c.chat_id)
        .filter(|&id| id > 0)
        .unwrap_or(0)
}

#[derive(Debug, Deserialize)]
struct GroupCreateBody {
    #[serde(rename = "memberWxIds", default)]
    member_wx_ids: Vec<String>,
    #[serde(default)]
    name: String,
}

async fn handle_group_create(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupCreateBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if body.name.chars().count() > 64 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    if body.member_wx_ids.len() < 2 {
        return error(StatusCode::BAD_REQUEST, "tooFewMembers");
    }
    if body.member_wx_ids.len() > 40 {
        return error(StatusCode::BAD_REQUEST, "tooManyMembers");
    }
    if body
        .member_wx_ids
        .iter()
        .any(|id| id.trim().is_empty() || id.len() > 256 || id.ends_with("@chatroom"))
    {
        return error(StatusCode::BAD_REQUEST, "invalidMember");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .create_chatroom(&session.wxid, &body.member_wx_ids)
        .await
    {
        Ok(room_id) => {
            let desired_name = body.name.trim();
            let applied_name = if !desired_name.is_empty()
                && state
                    .wx
                    .set_chatroom_name_unchecked(&session.wxid, &room_id, desired_name)
                    .await
                    .is_ok()
            {
                desired_name
            } else {
                ""
            };
            let _ = state
                .store
                .upsert_room(&bridge_core::Room {
                    chatroom_id: room_id.clone(),
                    name: applied_name.to_string(),
                    remark: String::new(),
                    avatar_url: String::new(),
                    member_count: (body.member_wx_ids.len() + 1) as i32,
                    updated_at: Utc::now().timestamp(),
                })
                .await;
            if let Ok((fetched, avatars)) = state
                .wx
                .get_chatroom_members_with_avatars(&session.wxid, &room_id)
                .await
                && !fetched.is_empty()
            {
                if !avatars.is_empty() {
                    state.avatar_urls.write().await.extend(avatars);
                }
                let _ = state.store.upsert_room_members(&fetched).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({
                "roomWxId": room_id,
                "name": applied_name,
                "memberWxIds": body.member_wx_ids,
            }))
            .into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct GroupInviteBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(rename = "memberWxIds", default)]
    member_wx_ids: Vec<String>,
}

async fn handle_group_invite(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupInviteBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.wx_id.ends_with("@chatroom") || body.wx_id.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    if body.member_wx_ids.is_empty() {
        return error(StatusCode::BAD_REQUEST, "tooFewMembers");
    }
    if body.member_wx_ids.len() > 40 {
        return error(StatusCode::BAD_REQUEST, "tooManyMembers");
    }
    if body
        .member_wx_ids
        .iter()
        .any(|id| id.trim().is_empty() || id.len() > 256 || id.ends_with("@chatroom"))
    {
        return error(StatusCode::BAD_REQUEST, "invalidMember");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let live_count = state
        .wx
        .get_chatroom_meta(&session.wxid, &body.wx_id)
        .await
        .ok()
        .map(|m| m.member_count)
        .unwrap_or(0);
    let current_count = if live_count > 0 {
        live_count
    } else {
        state
            .store
            .list_room_members(&body.wx_id)
            .await
            .map(|v| v.len())
            .unwrap_or(0)
    };
    match state
        .wx
        .invite_chatroom_members(
            &session.wxid,
            &body.wx_id,
            &body.member_wx_ids,
            current_count,
        )
        .await
    {
        Ok(mode) => {
            if let Ok((fetched, avatars)) = state
                .wx
                .get_chatroom_members_with_avatars(&session.wxid, &body.wx_id)
                .await
                && !fetched.is_empty()
            {
                if !avatars.is_empty() {
                    state.avatar_urls.write().await.extend(avatars);
                }
                let _ = state.store.upsert_room_members(&fetched).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({
                "roomWxId": body.wx_id,
                "memberWxIds": body.member_wx_ids,
                "mode": mode,
            }))
            .into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct ConfirmWxidBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(default)]
    confirm: bool,
}

async fn handle_group_quit(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<ConfirmWxidBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.confirm || !body.wx_id.ends_with("@chatroom") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidRequest" })),
        )
            .into_response();
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state.wx.quit_chatroom(&session.wxid, &body.wx_id).await {
        Ok(()) => {
            let _ = state.store.delete_room(&body.wx_id).await;
            let _ = state.store.delete_binding(&body.wx_id).await;
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "roomWxId": body.wx_id })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

async fn handle_contact_delete(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<ConfirmWxidBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.confirm
        || body.wx_id.trim().is_empty()
        || body.wx_id.ends_with("@chatroom")
        || body.wx_id.ends_with("@openim")
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidRequest" })),
        )
            .into_response();
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let is_official_contact = state
        .store
        .get_contact(&body.wx_id)
        .await
        .ok()
        .flatten()
        .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
        == Some(true);
    if body.wx_id == session.wxid || is_system_wxid(&body.wx_id) || is_official_contact {
        return error(StatusCode::BAD_REQUEST, "invalidFriend");
    }
    match state.wx.delete_friend(&session.wxid, &body.wx_id).await {
        Ok(()) => {
            let _ = state.store.delete_contact(&body.wx_id).await;
            let _ = state.store.delete_binding(&body.wx_id).await;
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "wxId": body.wx_id })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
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
    if !body.wx_id.ends_with("@chatroom") || body.wx_id.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    let raw_trimmed = body.announcement.trim();
    let normalized = if raw_trimmed == "-" || raw_trimmed.eq_ignore_ascii_case("clear") {
        ""
    } else {
        raw_trimmed
    };
    if normalized.chars().count() > 2000 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let cached_owner = state
        .store
        .get_kv(&format!("room-owner:{}", body.wx_id))
        .await
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    match state
        .wx
        .set_chatroom_announcement_with_fallback(
            &session.wxid,
            &body.wx_id,
            normalized,
            cached_owner.as_deref(),
        )
        .await
    {
        Ok(()) => Json(json!({
            "roomWxId": body.wx_id,
            "announcement": normalized,
        }))
        .into_response(),
        Err(e) => map_group_or_friend_err(e),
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
    let Some(path) = resolve_media_file(&q.id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "mediaMissing" }))).into_response();
    };
    binary::file_response(&state, &headers, &q.id, path).await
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
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .get_moments_list(&session.wxid, &q.md5, q.max_id)
        .await
    {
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
    let id = body.id.trim();
    let content = body.content.trim();
    if id.is_empty()
        || id.len() > 64
        || !matches!(body.comment_type, 1 | 2)
        || (body.comment_type == 2 && (content.is_empty() || content.chars().count() > 2000))
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .comment_moment(&session.wxid, id, content, body.comment_type)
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

fn resolve_ai_config_meta(
    _state: &WebUiState,
    settings: &BTreeMap<String, String>,
) -> (String, bool, String, Vec<String>) {
    let mut overrides = Vec::new();
    for key in ["AI_API_URL", "AI_API_KEY", "AI_MODEL"] {
        if crate::compat::read_env(key).is_some() {
            overrides.push(key.to_string());
        }
    }
    // Show saved DB values in `values` while `envOverridden` indicates ENV override (`v6` parity).
    let url = settings
        .get("AI_API_URL")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_default();
    let key = settings
        .get("AI_API_KEY")
        .is_some_and(|s| !s.trim().is_empty())
        || crate::compat::read_env("AI_API_KEY").is_some();
    let model = settings
        .get("AI_MODEL")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_default();
    (url, key, model, overrides)
}

fn validate_allowed_image_url(parsed: &reqwest::Url, red_packet_only: bool) -> Result<(), &'static str> {
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return Err("invalidUrl");
    }
    let host = parsed
        .host_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    let allowed = if red_packet_only {
        host == "wx.gtimg.com" || (host.starts_with("snssvp") && host.ends_with(".video.qq.com"))
    } else {
        host == "wx.qlogo.cn"
            || host == "thirdwx.qlogo.cn"
            || host.ends_with(".qlogo.cn")
            || host.ends_with(".qpic.cn")
            || host.ends_with(".weixin.qq.com")
    };
    if !allowed {
        return Err("hostNotAllowed");
    }
    Ok(())
}

/// Strict SSRF-hardened image fetcher for `/api/avatar` and `/api/media/red-packet/{id}`:
/// allowlisted Tencent/WeChat hosts only, up to 3 re-validated redirects, 2 MiB size cap, magic-byte MIME detection.
async fn fetch_allowed_image_bytes(
    raw_url: &str,
    red_packet_only: bool,
) -> Result<(Vec<u8>, &'static str), &'static str> {
    let mut current = reqwest::Url::parse(raw_url.trim()).map_err(|_| "invalidUrl")?;
    validate_allowed_image_url(&current, red_packet_only)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|_| "httpError")?;
    let mut resp = None;
    for _ in 0..=3 {
        let r = client.get(current.clone()).send().await.map_err(|_| "httpError")?;
        if r.status().is_redirection() {
            let loc = r
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("httpError")?;
            current = current.join(loc).map_err(|_| "invalidUrl")?;
            validate_allowed_image_url(&current, red_packet_only)?;
            continue;
        }
        resp = Some(r);
        break;
    }
    let resp = resp.ok_or("httpError")?;
    if !resp.status().is_success() {
        return Err("httpError");
    }
    if resp.content_length().is_some_and(|n| n > 2 * 1024 * 1024) {
        return Err("tooLarge");
    }
    let bytes = resp.bytes().await.map_err(|_| "httpError")?.to_vec();
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return Err("tooLarge");
    }
    let ct = if bytes.starts_with(b"\xFF\xD8\xFF") {
        "image/jpeg"
    } else if bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
        "image/png"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return Err("invalidImage");
    };
    Ok((bytes, ct))
}

async fn read_bounded_json(mut resp: reqwest::Response, max_bytes: usize) -> Result<Value, ()> {
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(());
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice::<Value>(&buf).map_err(|_| ())
}

fn normalize_ai_endpoints(raw_url: &str) -> Result<(String, String, String), &'static str> {
    let trimmed = raw_url.trim();
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| "aiInvalidURL")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("aiInvalidURL");
    }
    let origin = parsed.origin().ascii_serialization();
    let raw_path = parsed.path().trim_end_matches('/');
    let lower_path = raw_path.to_ascii_lowercase();
    let (chat_path, models_path) = if lower_path.ends_with("/chat/completions") {
        let base = &raw_path[..raw_path.len() - "/chat/completions".len()];
        (raw_path.to_string(), format!("{base}/models"))
    } else if lower_path.ends_with("/models") {
        let base = &raw_path[..raw_path.len() - "/models".len()];
        (format!("{base}/chat/completions"), raw_path.to_string())
    } else {
        (format!("{raw_path}/chat/completions"), format!("{raw_path}/models"))
    };
    let mut chat_u = parsed.clone();
    chat_u.set_path(&chat_path);
    let mut models_u = parsed;
    models_u.set_path(&models_path);
    Ok((chat_u.into(), models_u.into(), origin))
}

fn extract_ai_content(v: &Value) -> String {
    let Some(content) = v.pointer("/choices/0/message/content") else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.trim().to_string();
    }
    if let Some(arr) = content.as_array() {
        return arr
            .iter()
            .filter_map(|p| {
                p.as_str()
                    .or_else(|| p.get("text").and_then(Value::as_str))
            })
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string();
    }
    String::new()
}

async fn resolve_ai_credentials_checked(
    state: &WebUiState,
    override_url: Option<&str>,
    override_model: Option<&str>,
    override_key: Option<&str>,
) -> Result<(String, String, String), (StatusCode, &'static str)> {
    let env = crate::v6_environment(state.store.as_ref())
        .await
        .unwrap_or_default();
    let get = |key: &str| {
        crate::compat::read_env(key).or_else(|| env.get(key).filter(|v| !v.is_empty()).cloned())
    };
    let saved_url = get("AI_API_URL").unwrap_or_default();
    let saved_key = get("AI_API_KEY").unwrap_or_default();
    let requested_override = override_url.map(str::trim).filter(|s| !s.is_empty());
    let key_override = override_key.map(str::trim).filter(|s| !s.is_empty());
    let model_override = override_model.map(str::trim).filter(|s| !s.is_empty());
    if requested_override.is_some_and(|s| s.len() > 4096)
        || key_override.is_some_and(|s| s.len() > 4096)
        || model_override.is_some_and(|s| s.len() > 4096)
    {
        return Err((StatusCode::BAD_REQUEST, "invalidRequest"));
    }
    let effective_url = requested_override
        .map(String::from)
        .unwrap_or_else(|| saved_url.clone());
    if let Some(ov) = requested_override
        && key_override.is_none()
        && !saved_key.is_empty()
    {
        let ov_origin = normalize_ai_endpoints(ov)
            .map(|(_, _, o)| o)
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        let saved_origin = normalize_ai_endpoints(&saved_url).map(|(_, _, o)| o).ok();
        if saved_origin.as_deref() != Some(ov_origin.as_str()) {
            return Err((StatusCode::BAD_REQUEST, "aiKeyForNewProvider"));
        }
    }
    let effective_key = key_override.map(String::from).unwrap_or(saved_key);
    let model = model_override
        .map(String::from)
        .or_else(|| get("AI_MODEL"))
        .unwrap_or_default();
    Ok((effective_url, effective_key, model))
}

async fn resolve_ai_credentials(
    state: &WebUiState,
    override_url: Option<&str>,
    override_model: Option<&str>,
) -> (String, String, String) {
    resolve_ai_credentials_checked(state, override_url, override_model, None)
        .await
        .unwrap_or_default()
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
    let Ok(_ai_guard) = state.ai_busy.try_lock() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "aiBusy");
    };
    let (api_url, api_key, model) = resolve_ai_credentials(&state, None, None).await;
    if api_url.is_empty() || api_key.is_empty() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "aiNotConfigured" })),
        )
            .into_response();
    }
    if model.is_empty() {
        return error(StatusCode::BAD_REQUEST, "aiModelRequired");
    }
    // Runtime `aiContextLimit` takes precedence over `AI_CONTEXT_LIMIT` fallback default (`v6` parity).
    let cfg_limit = state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .map(|c| c.ai_context_limit)
        .filter(|&n| n > 0);
    let env_limit = crate::v6_setting(state.store.as_ref(), "AI_CONTEXT_LIMIT")
        .await
        .ok()
        .flatten()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|&n| n > 0);
    let limit = cfg_limit.or(env_limit).unwrap_or(20).clamp(1, 200);
    let recent = state
        .store
        .list_inbox_messages(&req.wx_id, None, i64::from(limit))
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

    let Ok((endpoint, _, _)) = normalize_ai_endpoints(&api_url) else {
        return error(StatusCode::BAD_REQUEST, "aiInvalidURL");
    };
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(60))
        .build()
    {
        Ok(c) => c,
        Err(e) => return internal_err(e.into()),
    };
    let send_req = |use_completion_tokens: bool| {
        let mut payload = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": "你是一个简洁、自然的聊天回复助手。" },
                { "role": "user", "content": user_msg }
            ]
        });
        if use_completion_tokens {
            payload["max_completion_tokens"] = json!(512);
        } else {
            payload["max_tokens"] = json!(512);
        }
        client
            .post(&endpoint)
            .bearer_auth(api_key.trim())
            .json(&payload)
    };
    let mut resp = match send_req(false).send().await {
        Ok(r) => r,
        Err(_) => return error(StatusCode::BAD_GATEWAY, "aiConnectionFailed"),
    };
    if resp.status().as_u16() == 400 {
        let body_txt = resp.text().await.unwrap_or_default();
        let lower = body_txt.to_ascii_lowercase();
        if lower.contains("max_tokens") || lower.contains("max_completion_tokens") {
            resp = match send_req(true).send().await {
                Ok(r) => r,
                Err(_) => return error(StatusCode::BAD_GATEWAY, "aiConnectionFailed"),
            };
        } else {
            return error(StatusCode::BAD_GATEWAY, "aiRequestRejected");
        }
    }
    if !resp.status().is_success() {
        let code = match resp.status().as_u16() {
            401 | 403 => "aiUnauthorized",
            404 => "aiEndpointMissing",
            429 => "aiRateLimited",
            _ => "aiRequestRejected",
        };
        return error(StatusCode::BAD_GATEWAY, code);
    }
    let Ok(bytes) = resp.bytes().await else {
        return error(StatusCode::BAD_GATEWAY, "aiConnectionFailed");
    };
    if bytes.len() > 1024 * 1024 {
        return error(StatusCode::BAD_GATEWAY, "aiResponseTooLarge");
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) => {
            let suggestion = extract_ai_content(&v);
            Json(json!({ "ok": true, "suggestion": suggestion })).into_response()
        }
        Err(_) => error(StatusCode::BAD_GATEWAY, "aiInvalidResponse"),
    }
}

#[derive(Debug, Deserialize, Default)]
struct AiToolBody {
    url: Option<String>,
    model: Option<String>,
    key: Option<String>,
}

async fn handle_ai_models(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<AiToolBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(_ai_guard) = state.ai_busy.try_lock() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "aiBusy");
    };
    let (api_url, api_key, _) = match resolve_ai_credentials_checked(
        &state,
        req.url.as_deref(),
        None,
        req.key.as_deref(),
    )
    .await
    {
        Ok(v) => v,
        Err((status, code)) => return error(status, code),
    };
    let Ok((_, endpoint, _)) = normalize_ai_endpoints(&api_url) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "aiInvalidURL" })),
        )
            .into_response();
    };
    let started = std::time::Instant::now();
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(20))
        .build()
    {
        Ok(c) => c,
        Err(_) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "aiConnectionFailed" })),
            )
                .into_response();
        }
    };
    let mut builder = client.get(&endpoint);
    if !api_key.is_empty() {
        builder = builder.bearer_auth(&api_key);
    }
    let resp = match builder.send().await {
        Ok(r) => r,
        Err(_) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "aiConnectionFailed" })),
            )
                .into_response();
        }
    };
    let code = resp.status().as_u16();
    if code == 401 || code == 403 {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiUnauthorized" })),
        )
            .into_response();
    }
    if code == 404 {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiEndpointMissing" })),
        )
            .into_response();
    }
    if code == 429 {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiRateLimited" })),
        )
            .into_response();
    }
    if !resp.status().is_success() {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiRequestRejected" })),
        )
            .into_response();
    }
    let Ok(body) = read_bounded_json(resp, 2 * 1024 * 1024).await else {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiInvalidModels" })),
        )
            .into_response();
    };
    let Some(arr) = body
        .get("data")
        .or_else(|| body.get("models"))
        .and_then(Value::as_array)
    else {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiInvalidModels" })),
        )
            .into_response();
    };
    let mut models: Vec<String> = arr
        .iter()
        .filter_map(|item| {
            item.get("id")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .or_else(|| item.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 200)
                .map(String::from)
        })
        .collect();
    models.sort();
    models.dedup();
    models.truncate(2000);
    Json(json!({
        "models": models,
        "elapsedMs": started.elapsed().as_millis() as u64,
    }))
    .into_response()
}

async fn handle_ai_test(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<AiToolBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(_ai_guard) = state.ai_busy.try_lock() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "aiBusy");
    };
    let (api_url, api_key, model) = match resolve_ai_credentials_checked(
        &state,
        req.url.as_deref(),
        req.model.as_deref(),
        req.key.as_deref(),
    )
    .await
    {
        Ok(v) => v,
        Err((status, code)) => return error(status, code),
    };
    let Ok((endpoint, _, _)) = normalize_ai_endpoints(&api_url) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "aiInvalidURL" })),
        )
            .into_response();
    };
    if model.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "aiModelRequired" })),
        )
            .into_response();
    }
    let started = std::time::Instant::now();
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(25))
        .build()
    {
        Ok(c) => c,
        Err(_) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "aiConnectionFailed" })),
            )
                .into_response();
        }
    };
    let send_test = |use_completion_tokens: bool| {
        let mut payload = json!({
            "model": model,
            "messages": [
                { "role": "user", "content": "Reply with exactly OK." }
            ]
        });
        if use_completion_tokens {
            payload["max_completion_tokens"] = json!(128);
        } else {
            payload["max_tokens"] = json!(128);
        }
        let mut b = client.post(&endpoint).json(&payload);
        if !api_key.is_empty() {
            b = b.bearer_auth(&api_key);
        }
        b
    };
    let mut resp = match send_test(false).send().await {
        Ok(r) => r,
        Err(_) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "aiConnectionFailed" })),
            )
                .into_response();
        }
    };
    if resp.status().as_u16() == 400 {
        let body_txt = resp.text().await.unwrap_or_default();
        if body_txt.to_ascii_lowercase().contains("max_tokens")
            || body_txt.to_ascii_lowercase().contains("max_completion_tokens")
        {
            resp = match send_test(true).send().await {
                Ok(r) => r,
                Err(_) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "error": "aiConnectionFailed" })),
                    )
                        .into_response();
                }
            };
        } else {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": "aiRequestRejected" })),
            )
                .into_response();
        }
    }
    let code = resp.status().as_u16();
    if code == 401 || code == 403 {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiUnauthorized" })),
        )
            .into_response();
    }
    if code == 404 {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiEndpointMissing" })),
        )
            .into_response();
    }
    if code == 429 {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiRateLimited" })),
        )
            .into_response();
    }
    if !resp.status().is_success() {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "aiRequestRejected" })),
        )
            .into_response();
    }
    let reply = read_bounded_json(resp, 2 * 1024 * 1024)
        .await
        .ok()
        .map(|v| extract_ai_content(&v))
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "model": model,
        "elapsedMs": started.elapsed().as_millis() as u64,
        "emptyReply": reply.is_empty(),
        "reply": reply,
    }))
    .into_response()
}

async fn build_automation_metadata(state: &WebUiState) -> Value {
    state.hydrate_automation().await;
    let snap = state.automation.snapshot();
    let session = state.store.get_session().await.ok().flatten();
    let wechat_online = state.is_wechat_online(session.is_some());
    let account_id = if wechat_online {
        session.as_ref().map(|s| s.wxid.as_str()).unwrap_or("")
    } else {
        ""
    };
    let rooms = if !account_id.is_empty() {
        state
            .store
            .list_rooms(None, 10000)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut scopes: Vec<Value> = Vec::new();
    let bindings_all = state.store.list_bindings().await.unwrap_or_default();
    if !account_id.is_empty() {
        let mut seen_rooms = std::collections::HashSet::new();
        for r in &rooms {
            if seen_rooms.insert(r.chatroom_id.clone()) {
                scopes.push(json!({
                    "source": "wechat",
                    "accountId": account_id,
                    "groupId": r.chatroom_id,
                    "name": r.display_name(),
                }));
            }
        }
        for b in &bindings_all {
            if (b.is_room || b.wxid.ends_with("@chatroom") || b.wxid.ends_with("@im.chatroom"))
                && seen_rooms.insert(b.wxid.clone())
            {
                scopes.push(json!({
                    "source": "wechat",
                    "accountId": account_id,
                    "groupId": b.wxid,
                    "name": if b.title.trim().is_empty() { b.wxid.as_str() } else { b.title.as_str() },
                }));
            }
        }
    }
    if let Some(tg) = state.telegram.as_ref()
        && let Some(bot_id) = tg.status().await.bot_id
    {
        for b in bindings_all.iter().filter(|b| b.tg_chat_id < 0 && b.enabled) {
            let mut scope = json!({"source":"telegram","accountId":bot_id.to_string(),"groupId":b.tg_chat_id.to_string(),"name":b.title});
            if let Some(topic) = b.tg_topic_id {
                scope["topicId"] = json!(topic.to_string());
            }
            scopes.push(scope);
        }
    }
    let mut samples: Vec<Value> = snap
        .samples
        .iter()
        .filter_map(|s| serde_json::to_value(s).ok())
        .collect();
    let mut runs = snap.runs;
    runs.reverse();
    samples.reverse();
    json!({
        "revision": state.automation.revision(),
        "scripts": snap.scripts,
        "rules": snap.rules,
        "runs": runs,
        "samples": samples,
        "scopes": scopes,
        "permissions": ["reply", "send", "solitaire.join", "solitaire.create", "state"],
        "available": state.telegram.is_some(),
        "prompt": bridge_automation::AUTOMATION_AI_PROMPT,
        "templates": {
            "solitaire": bridge_automation::AUTOMATION_TEMPLATE_SOLITAIRE,
            "reply": bridge_automation::AUTOMATION_TEMPLATE_REPLY,
        },
    })
}

async fn handle_automation_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    Json(build_automation_metadata(&state).await).into_response()
}

async fn handle_automation_post(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let _auto_lock = state.automation_mutation.lock().await;
    state.hydrate_automation().await;
    // Check required optimistic revision BEFORE live scope verification (`v6:engine.ts`).
    let Some(req_rev) = body.get("revision").and_then(|v| {
        v.as_str()
            .map(|s| s.trim().to_string())
            .or_else(|| v.as_u64().map(|n| n.to_string()))
    }) else {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    };
    if req_rev.is_empty() {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if req_rev != state.automation.revision() {
        return error(StatusCode::CONFLICT, "conflict");
    }
    // Check incomplete scopes (with structured `issues` for BOTH preview and live rules) and
    // run confirmLive + live scope availability checks in exact `v6` order.
    if body.get("operation").and_then(Value::as_str) == Some("saveRule")
        && let Some(rule_obj) = body.get("rule")
    {
        let is_live_enabled = rule_obj
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && rule_obj.get("mode").and_then(Value::as_str) == Some("live");
        let confirm_live = body
            .get("confirmLive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut incomplete_issues: Vec<Value> = Vec::new();
        let mut incomplete_in_targets = false;
        for field in ["scopes", "targets"] {
            if let Some(arr) = rule_obj.get(field).and_then(Value::as_array) {
                for (idx, item) in arr.iter().enumerate() {
                    if let Ok(scope) =
                        serde_json::from_value::<bridge_automation::V6Scope>(item.clone())
                        && !scope.is_complete()
                    {
                        if field == "targets" {
                            incomplete_in_targets = true;
                        }
                        if scope.account_id.trim().is_empty() {
                            incomplete_issues.push(
                                json!({"path": [field, idx, "accountId"], "code": "required"}),
                            );
                        }
                        if scope.group_id.trim().is_empty() {
                            incomplete_issues.push(
                                json!({"path": [field, idx, "groupId"], "code": "required"}),
                            );
                        }
                    }
                }
            }
        }
        if !incomplete_issues.is_empty() {
            let code = if incomplete_in_targets {
                "targetScopeIncomplete"
            } else {
                "scopeIncomplete"
            };
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": code, "issues": incomplete_issues })),
            )
                .into_response();
        }
        if is_live_enabled {
            if state.telegram.is_none() {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "automationRuntimeUnavailable",
                );
            }
            if !confirm_live {
                return error(StatusCode::BAD_REQUEST, "liveConfirmationRequired");
            }
            let meta = build_automation_metadata(&state).await;
            let known_keys: std::collections::HashSet<String> = meta
                .get("scopes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|s| serde_json::from_value::<bridge_automation::V6Scope>(s.clone()).ok())
                .map(|s| s.key())
                .collect();
            let active_session = state.store.get_session().await.ok().flatten();
            let wechat_online = state.is_wechat_online(active_session.is_some());
            for field in ["scopes", "targets"] {
                if let Some(arr) = rule_obj.get(field).and_then(Value::as_array) {
                    for item in arr {
                        if let Ok(scope) =
                            serde_json::from_value::<bridge_automation::V6Scope>(item.clone())
                        {
                            let missing = if scope.source == "wechat" {
                                !wechat_online
                                    || active_session.as_ref().map(|s| s.wxid.as_str())
                                        != Some(scope.account_id.as_str())
                                    || !known_keys.contains(&scope.key())
                            } else {
                                !known_keys.contains(&scope.key())
                            };
                            if missing {
                                return (
                                    StatusCode::CONFLICT,
                                    Json(json!({ "error": "scopeUnavailable" })),
                                )
                                    .into_response();
                            }
                        }
                    }
                }
            }
        }
    }
    let prev_json = state.automation.export_json().ok();
    if let Err((code, msg)) = state.automation.apply_webui_operation_async(&body).await {
        let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
        return (status, Json(json!({ "error": msg }))).into_response();
    }
    match state.automation.export_json() {
        Ok(raw) => {
            if let Err(e) = state.store.set_app_setting("automations", &raw).await {
                if let Some(prev) = prev_json {
                    let _ = state.automation.load_state_json(&prev);
                }
                return internal_err(e);
            }
            let mirror = crate::automations_mirror_path();
            state.automation.write_mirror_file(&mirror);
        }
        Err(e) => {
            if let Some(prev) = prev_json {
                let _ = state.automation.load_state_json(&prev);
            }
            return internal_err(e);
        }
    }
    Json(build_automation_metadata(&state).await).into_response()
}

async fn handle_automation_test(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    state.hydrate_automation().await;
    let rule = body.get("rule").cloned().unwrap_or_else(|| json!({}));
    let event = body.get("event").cloned().unwrap_or_else(|| json!({}));
    let source = body.get("source").and_then(Value::as_str).unwrap_or("");
    let rule_id = body.get("id").and_then(Value::as_str);
    match state
        .automation
        .dry_run_test(&rule, source, &event, rule_id)
        .await
    {
        Ok(res) => Json(res).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct AutomationGenerateBody {
    requirement: String,
}

async fn handle_automation_generate(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<AutomationGenerateBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let requirement = req.requirement.trim();
    if requirement.is_empty() || requirement.chars().count() > 4000 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidRequest" })),
        )
            .into_response();
    }
    let (api_url, api_key, model) = resolve_ai_credentials(&state, None, None).await;
    if api_url.is_empty() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "aiNotConfigured" })),
        )
            .into_response();
    }
    if model.is_empty() {
        return error(StatusCode::BAD_REQUEST, "aiModelRequired");
    }
    let Ok(_ai_guard) = state.ai_busy.try_lock() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "aiBusy");
    };
    let Ok((endpoint, _, _)) = normalize_ai_endpoints(&api_url) else {
        return error(StatusCode::BAD_REQUEST, "aiInvalidURL");
    };
    let started = std::time::Instant::now();
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(60))
        .build()
    {
        Ok(c) => c,
        Err(e) => return internal_err(e.into()),
    };
    let send_gen = |use_completion_tokens: bool| {
        let mut payload = json!({
            "model": model,
            "messages": [
                { "role": "system", "content": bridge_automation::AUTOMATION_AI_PROMPT },
                { "role": "user", "content": requirement }
            ]
        });
        if use_completion_tokens {
            payload["max_completion_tokens"] = json!(4096);
        } else {
            payload["max_tokens"] = json!(4096);
        }
        let mut req_b = client.post(&endpoint).json(&payload);
        if !api_key.is_empty() {
            req_b = req_b.bearer_auth(&api_key);
        }
        req_b.send()
    };
    let mut resp = match send_gen(false).await {
        Ok(r) => r,
        Err(_) => return error(StatusCode::BAD_GATEWAY, "aiConnectionFailed"),
    };
    if resp.status().as_u16() == 400 {
        let err_txt = resp.text().await.unwrap_or_default();
        if err_txt.contains("max_completion_tokens") || err_txt.contains("max_tokens") {
            resp = match send_gen(true).await {
                Ok(r) => r,
                Err(_) => return error(StatusCode::BAD_GATEWAY, "aiConnectionFailed"),
            };
        } else {
            return error(StatusCode::BAD_GATEWAY, "aiRequestRejected");
        }
    }
    if !resp.status().is_success() {
        let code = match resp.status().as_u16() {
            401 | 403 => "aiUnauthorized",
            404 => "aiEndpointMissing",
            429 => "aiRateLimited",
            _ => "aiRequestRejected",
        };
        return error(StatusCode::BAD_GATEWAY, code);
    }
    match read_bounded_json(resp, 2 * 1024 * 1024).await {
        Ok(v) => {
            let raw = extract_ai_content(&v);
            let without_open = raw
                .strip_prefix("```javascript")
                .or_else(|| raw.strip_prefix("```js"))
                .or_else(|| raw.strip_prefix("```"))
                .unwrap_or(&raw);
            let stripped = without_open
                .strip_suffix("```")
                .unwrap_or(without_open)
                .trim();
            if stripped.is_empty() || stripped.len() > 20 * 1024 {
                return error(StatusCode::BAD_GATEWAY, "aiInvalidScript");
            }
            Json(json!({
                "source": stripped,
                "model": model,
                "elapsedMs": started.elapsed().as_millis() as u64,
            }))
            .into_response()
        }
        Err(_) => error(StatusCode::BAD_GATEWAY, "aiInvalidResponse"),
    }
}

mod mcp_config;
use mcp_config::{handle_mcp_settings_get, handle_mcp_settings_patch, handle_mcp_token};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_xml_attr_tolerates_spaces_around_equals() {
        let xml = r#"<msg><emoji md5="abc123" len = "5635" cdnurl = "http://wxapp.tc.qq.com/stodownload?a=1&amp;b=2" /></msg>"#;
        assert_eq!(extract_xml_attr(xml, "md5"), "abc123");
        assert_eq!(extract_xml_attr(xml, "len"), "5635");
        assert_eq!(
            extract_xml_attr(xml, "cdnurl"),
            "http://wxapp.tc.qq.com/stodownload?a=1&b=2"
        );
    }

    #[test]
    fn build_transcript_json_parses_chat_record_entries_and_attachments() {
        let xml = r#"<msg><appmsg><title>测试聊天记录</title><type>19</type><recorditem><![CDATA[<recordinfo><title>测试聊天记录</title><datalist count="2"><dataitem datatype="2" dataid="img01"><datadesc>[图片]</datadesc><cdndataurl>url1</cdndataurl><cdndatakey>key1</cdndatakey><datasize>1234</datasize><sourcename>张三</sourcename><sourcetime>2026-12-10 17:18:09</sourcetime></dataitem><dataitem datatype="1" dataid="txt02"><datadesc>你好世界</datadesc><sourcename>李四</sourcename><sourcetime>2026-12-10 17:19:00</sourcetime></dataitem></datalist></recordinfo>]]></recorditem></appmsg></msg>"#;
        let tr = build_transcript_json(xml).expect("transcript parsed");
        assert_eq!(tr["title"], "测试聊天记录");
        assert_eq!(tr["entries"].as_array().unwrap().len(), 2);
        assert_eq!(tr["attachments"].as_array().unwrap().len(), 1);
        assert_eq!(tr["attachments"][0]["type"], "image");
    }
}

// Only expose safe, normalized v6 menu buttons. Never copy raw native
// event payloads, keys or mini program metadata into the browser.
fn safe_menu(raw: &str) -> Option<Value> {
    fn buttons(source: &Value, depth: usize) -> Option<Vec<Value>> {
        if depth > 1 {
            return None;
        }
        let input = source.as_array()?;
        if input.is_empty() || input.len() > 20 {
            return None;
        }
        input.iter().map(|row|{
            let name=row["name"].as_str()?.trim();
            if name.is_empty()||name.len()>256{return None}
            match row["kind"].as_str()?{
                "group"=>Some(json!({"name":name,"kind":"group","children":buttons(&row["children"],depth+1)?})),
                "url"=>{
                    let url=reqwest::Url::parse(row["url"].as_str()?).ok()?;
                    if !matches!(url.scheme(),"https"|"http")||url.host_str().is_none()||!url.username().is_empty()||url.password().is_some(){return None}
                    Some(json!({"name":name,"kind":"url","url":row["url"]}))
                },
                "unsupported"=>{
                    let reason=row["reason"].as_str().filter(|s|matches!(*s,"event"|"miniapp"|"wechat")).unwrap_or("unknown");
                    Some(json!({"name":name,"kind":"unsupported","reason":reason}))
                },
                _=>None
            }
        }).collect()
    }
    if raw.len() > 128 * 1024 {
        return None;
    }
    let doc: Value = serde_json::from_str(raw).ok()?;
    Some(json!({"buttons":buttons(&doc["buttons"],0)?}))
}

async fn persist_metadata(
    store: &dyn bridge_storage::BridgeStore,
    id: &str,
    bytes: &[u8],
    name: &str,
    kind: &str,
    mime: &str,
) -> anyhow::Result<Value> {
    let digest = format!("{:x}", Sha256::digest(bytes));
    let meta =
        json!({"id":id,"name":name,"kind":kind,"mime":mime,"size":bytes.len(),"digest":digest});
    store
        .save_legacy_media(id, name, kind, mime, bytes.len() as i64, &digest)
        .await?;
    if let Err(e) = tokio::fs::write(
        webui_media_dir().join(format!("{id}.meta.json")),
        meta.to_string(),
    )
    .await
    {
        tracing::warn!(%e, "media metadata stored in database only");
    }
    Ok(meta)
}

pub async fn cache_telegram_media(
    store: &dyn bridge_storage::BridgeStore,
    bytes: &[u8],
    name: &str,
    kind: &str,
) -> anyhow::Result<String> {
    anyhow::ensure!(!bytes.is_empty(), "empty media");
    let id = uuid::Uuid::new_v4().to_string();
    let dir = webui_media_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let path = dir.join(&id);
    tokio::fs::write(&path, bytes).await?;
    let (mime, ext) = detect_mime_and_ext(bytes, Some(name));
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{kind}.{ext}"));
    if let Err(err) = persist_metadata(store, &id, bytes, &name, kind, mime).await {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(err);
    }
    Ok(id)
}

#[cfg(test)]
mod switching_tests {
    use super::*;
    #[test]
    fn duplicate_child_attachment_ids_use_distinct_paths() {
        let one = r#"<dataitem datatype="2" dataid="image"><cdndataurl>inner</cdndataurl><cdndatakey>key</cdndatakey><datasize>123</datasize></dataitem>"#;
        let nested = format!(
            "<recordinfo><datalist><dataitem datatype=\"17\"><recordxml><recordinfo><datalist>{one}</datalist></recordinfo></recordxml></dataitem></datalist></recordinfo>"
        );
        let v = transcript_json(&nested, "", "root", 0, &mut 300, &mut (100 * 1024)).unwrap();
        assert_eq!(v["entries"][0]["nestedId"], "1");
        assert_eq!(v["children"][0]["attachments"][0]["path"], "1");
        assert!(
            select_transcript(&nested, "root")
                .unwrap()
                .attachments
                .is_empty()
        );
        assert_eq!(
            select_transcript(&nested, "1").unwrap().attachments[0].cdn_url,
            "inner"
        );
        assert!(select_transcript(&nested, "2").is_none());
    }

    #[test]
    fn revoked_tg_details_parses_string_ids_and_checks_ownership() {
        let str_payload = r#"{"origin":"telegram","telegram":{"chatId":"-100123456","messageId":"42","threadId":"7","conversationWxId":"wxid_alice"}}"#;
        assert_eq!(
            parse_revoked_tg_details(Some(str_payload), "wxid_alice", None),
            Some((-100123456, Some(7), 42))
        );
        // Mismatched conversationWxId must be rejected.
        assert_eq!(
            parse_revoked_tg_details(Some(str_payload), "wxid_bob", Some(-100123456)),
            None
        );
        // Non-telegram origin must be rejected.
        let non_tg = r#"{"origin":"webui","telegram":{"chatId":"-100123456","messageId":"42","conversationWxId":"wxid_alice"}}"#;
        assert_eq!(
            parse_revoked_tg_details(Some(non_tg), "wxid_alice", Some(-100123456)),
            None
        );
        // Legacy payload without conversationWxId requires matching standalone chatId and no threadId.
        let legacy = r#"{"origin":"telegram","telegram":{"chatId":"-42","messageId":"9"}}"#;
        assert_eq!(
            parse_revoked_tg_details(Some(legacy), "wxid_alice", Some(-42)),
            Some((-42, None, 9))
        );
        assert_eq!(
            parse_revoked_tg_details(Some(legacy), "wxid_alice", Some(-99)),
            None
        );
    }
}
