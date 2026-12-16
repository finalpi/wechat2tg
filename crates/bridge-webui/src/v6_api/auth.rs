use super::*;

pub(super) async fn handle_capabilities(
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
            "wechatWebLogin": state.wechat_auth().is_some(),
            "sseEvents": true,
            "moments": true,
            "aiReply": true,
            "telegramMiniAppAuth": state.telegram.is_some(),
        }
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct TelegramAuthBody {
    #[serde(rename = "initData")]
    init_data: Option<String>,
}

pub(super) async fn handle_auth_telegram(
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

pub(super) async fn handle_auth_logout(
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
pub(super) struct ProbeBody {
    confirm: bool,
}

pub(super) async fn handle_emoji_probe(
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

pub(super) async fn handle_emoji_capability(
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
    let saved_env_mode = crate::v6_setting(state.store.as_ref(), "TELEGRAM_DISPLAY_MODE")
        .await
        .ok()
        .flatten()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "auto" | "compatible" | "enhanced"));
    let env_mode = std::env::var("TELEGRAM_DISPLAY_MODE")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "auto" | "compatible" | "enhanced"));
    let raw_mode = state
        .telegram
        .as_ref()
        .and_then(|tg| tg.mini_app_owner_id())
        .and_then(|id| policy.chats.get(&id.to_string()).cloned())
        .filter(|s| matches!(s.as_str(), "auto" | "compatible" | "enhanced"))
        .or(env_mode)
        .or_else(|| {
            let g = policy.global.trim().to_ascii_lowercase();
            matches!(g.as_str(), "auto" | "compatible" | "enhanced").then_some(g)
        })
        .or(saved_env_mode)
        .unwrap_or_else(|| "auto".to_string());
    let mode = raw_mode;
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
pub(super) async fn handle_messages_status(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let mut session = state.store.get_session().await.ok().flatten();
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
    if let Some(ref mut s) = session
        && s.nickname.trim().is_empty()
        && !s.wxid.trim().is_empty()
    {
        let mut resolved = state
            .store
            .get_contact(&s.wxid)
            .await
            .ok()
            .flatten()
            .map(|c| c.nickname)
            .filter(|n| !n.trim().is_empty() && n.trim() != s.wxid);
        if resolved.is_none()
            && wechat_online
            && let Ok(Ok(Some(nick))) = tokio::time::timeout(
                std::time::Duration::from_millis(2500),
                state.wx.get_self_nickname(&s.wxid),
            )
            .await
        {
            resolved = Some(nick);
        }
        if let Some(nick) = resolved {
            s.nickname = nick;
            let _ = state.store.save_session(s).await;
        }
    }
    let mut payload = json!({
        "available": true,
        "wechatOnline": wechat_online,
        "wechatAuthAvailable": state.wechat_auth().is_some(),
        "telegramOnline": tg_online,
        "directoryAvailable": true,
        "mode": state.mode(),
        "telegramEnabled": tg_enabled,
        "wechat": {
            "online": wechat_online,
            "wxid": session.as_ref().map(|s| &s.wxid),
            "nickname": session.as_ref().map(|s| &s.nickname),
            "deviceType": session.as_ref().map(|s| &s.device_type),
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

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct WechatAuthQrBody {
    device_type: Option<String>,
    #[serde(default)]
    force: bool,
}

pub(super) async fn handle_wechat_auth_status(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = state.wechat_auth() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "wechatAuthUnavailable");
    };
    Json(port.auth_status().await).into_response()
}

pub(super) async fn handle_wechat_auth_qr(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    body: Option<Json<WechatAuthQrBody>>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = state.wechat_auth() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "wechatAuthUnavailable");
    };
    let req = body.map(|Json(b)| b).unwrap_or_default();
    match port.start_qr_login(req.device_type, req.force).await {
        Ok(status) => Json(status).into_response(),
        Err(err) => error(StatusCode::BAD_REQUEST, &err.to_string()),
    }
}

pub(super) async fn handle_wechat_auth_cancel(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = state.wechat_auth() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "wechatAuthUnavailable");
    };
    match port.cancel_qr_login().await {
        Ok(status) => Json(status).into_response(),
        Err(err) => internal_err(err),
    }
}

pub(super) async fn handle_wechat_auth_relogin(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = state.wechat_auth() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "wechatAuthUnavailable");
    };
    match port.relogin().await {
        Ok(status) => Json(status).into_response(),
        Err(err) => error(StatusCode::BAD_REQUEST, &err.to_string()),
    }
}

pub(super) async fn handle_wechat_auth_logout(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = state.wechat_auth() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "wechatAuthUnavailable");
    };
    match port.logout().await {
        Ok(status) => Json(status).into_response(),
        Err(err) => internal_err(err),
    }
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct TgPhoneBody {
    phone: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct TgCodeBody {
    code: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct TgPasswordBody {
    password: Option<String>,
}

fn disabled_telegram_auth_status(is_en: bool) -> crate::TelegramAuthStatus {
    crate::TelegramAuthStatus {
        enabled: false,
        bot_connected: false,
        bot_id: None,
        bot_username: None,
        bot_error: None,
        mtproto_configured: false,
        mtproto_ready: false,
        user_authorized: false,
        user_summary: None,
        step: "idle".into(),
        password_hint: None,
        message: Some(
            if is_en {
                "Telegram is disabled (standalone WebUI / MCP mode)"
            } else {
                "当前未启用 Telegram（纯 WebUI / MCP 模式）"
            }
            .into(),
        ),
    }
}

pub(super) async fn handle_telegram_auth_status(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    match &state.telegram {
        Some(port) => Json(port.telegram_auth_status().await).into_response(),
        None => {
            let is_en = request_is_en(&headers, "zh-CN");
            Json(disabled_telegram_auth_status(is_en)).into_response()
        }
    }
}

pub(super) async fn handle_telegram_auth_code(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<TgPhoneBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = &state.telegram else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "telegramDisabled");
    };
    let phone = body.phone.unwrap_or_default();
    match port.request_tg_login_code(&phone).await {
        Ok(status) => Json(status).into_response(),
        Err(err) => error(StatusCode::BAD_REQUEST, &err.to_string()),
    }
}

pub(super) async fn handle_telegram_auth_verify(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<TgCodeBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = &state.telegram else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "telegramDisabled");
    };
    let code = body.code.unwrap_or_default();
    match port.submit_tg_login_code(&code).await {
        Ok(status) => Json(status).into_response(),
        Err(err) => error(StatusCode::BAD_REQUEST, &err.to_string()),
    }
}

pub(super) async fn handle_telegram_auth_password(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<TgPasswordBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = &state.telegram else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "telegramDisabled");
    };
    let password = body.password.unwrap_or_default();
    match port.submit_tg_2fa_password(&password).await {
        Ok(status) => Json(status).into_response(),
        Err(err) => error(StatusCode::BAD_REQUEST, &err.to_string()),
    }
}

pub(super) async fn handle_telegram_auth_cancel(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    match &state.telegram {
        Some(port) => match port.cancel_tg_login().await {
            Ok(status) => Json(status).into_response(),
            Err(err) => internal_err(err),
        },
        None => {
            let is_en = request_is_en(&headers, "zh-CN");
            Json(disabled_telegram_auth_status(is_en)).into_response()
        }
    }
}

pub(super) async fn handle_telegram_auth_logout(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(port) = &state.telegram else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "telegramDisabled");
    };
    match port.logout_tg_user().await {
        Ok(status) => Json(status).into_response(),
        Err(err) => error(StatusCode::BAD_REQUEST, &err.to_string()),
    }
}

