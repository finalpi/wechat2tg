use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct AiReplyRequest {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    limit: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AiContextBody {
    limit: i32,
}

fn clean_ai_suggestion(line: &str) -> String {
    let mut s = line.trim();
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("• "))
        .or_else(|| s.strip_prefix("* "))
    {
        s = rest.trim();
    } else {
        let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && digits <= 2 {
            let after = &s[digits..];
            if let Some(rest) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix("、"))
                .or_else(|| after.strip_prefix(") "))
                .or_else(|| after.strip_prefix("）"))
                .or_else(|| after.strip_prefix('.'))
            {
                s = rest.trim();
            }
        }
    }
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('「', '」')] {
        if let Some(inner) = s.strip_prefix(open).and_then(|v| v.strip_suffix(close)) {
            s = inner.trim();
            break;
        }
    }
    s.to_string()
}

async fn effective_ai_context_limit(state: &WebUiState) -> i32 {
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
    cfg_limit.or(env_limit).unwrap_or(20).clamp(1, 200)
}

pub(super) fn resolve_ai_config_meta(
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

pub(super) async fn read_bounded_json(mut resp: reqwest::Response, max_bytes: usize) -> Result<Value, ()> {
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(());
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice::<Value>(&buf).map_err(|_| ())
}

pub(super) fn normalize_ai_endpoints(raw_url: &str) -> Result<(String, String, String), &'static str> {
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

pub(super) fn extract_ai_content(v: &Value) -> String {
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

pub(super) async fn resolve_ai_credentials_checked(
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

pub(super) async fn resolve_ai_credentials(
    state: &WebUiState,
    override_url: Option<&str>,
    override_model: Option<&str>,
) -> (String, String, String) {
    resolve_ai_credentials_checked(state, override_url, override_model, None)
        .await
        .unwrap_or_default()
}

pub(super) async fn handle_ai_status(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let (api_url, api_key, model) = resolve_ai_credentials(&state, None, None).await;
    let context_limit = effective_ai_context_limit(&state).await;
    let effective_model = if model.trim().is_empty() {
        "gpt-4o-mini".to_string()
    } else {
        model.trim().to_string()
    };
    Json(json!({
        "ok": true,
        "configured": !api_url.trim().is_empty() && !api_key.trim().is_empty(),
        "apiUrl": api_url.trim(),
        "model": effective_model,
        "contextLimit": context_limit,
    }))
    .into_response()
}

pub(super) async fn handle_ai_context(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<AiContextBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !(1..=200).contains(&req.limit) {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let mut cfg = state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    cfg.ai_context_limit = req.limit;
    if let Err(e) = state.store.save_v6_bot_config(&cfg).await {
        return internal_err(e);
    }
    Json(json!({ "ok": true, "contextLimit": req.limit })).into_response()
}

pub(super) async fn handle_ai_reply(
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
    let effective_model = if model.trim().is_empty() {
        "gpt-4o-mini".to_string()
    } else {
        model.trim().to_string()
    };
    let default_limit = effective_ai_context_limit(&state).await;
    let limit = req
        .limit
        .filter(|&n| n > 0)
        .unwrap_or(default_limit)
        .clamp(1, 200);
    let fetch_limit = i64::from(limit).saturating_mul(3).clamp(1, 600);
    let recent = state
        .store
        .list_inbox_messages(&req.wx_id, None, fetch_limit)
        .await
        .unwrap_or_default();
    let mut filtered: Vec<String> = recent
        .into_iter()
        .filter(|m| !m.body.trim_start().starts_with('/'))
        .filter_map(|m| {
            let who = if m.direction == "outgoing" {
                "我"
            } else {
                m.sender_name.as_deref().unwrap_or(&m.direction)
            };
            let trimmed = m.body.trim();
            let content = if !trimmed.is_empty() {
                trimmed.chars().take(1000).collect::<String>()
            } else {
                match m.msg_type.as_deref().unwrap_or("") {
                    "image" => "[图片]".to_string(),
                    "voice" => "[语音]".to_string(),
                    "video" => "[视频]".to_string(),
                    "emoji" => "[表情]".to_string(),
                    "file" => "[文件]".to_string(),
                    "location" => "[位置]".to_string(),
                    "link" => "[链接]".to_string(),
                    "red_packet" => "[红包]".to_string(),
                    "transfer" => "[转账]".to_string(),
                    "channels" | "video_account" | "video_channel" => "[视频号]".to_string(),
                    "mini_app" | "miniapp" => "[小程序]".to_string(),
                    _ => return None,
                }
            };
            Some(format!("{who}: {content}"))
        })
        .collect();
    let keep = (limit as usize).max(1);
    if filtered.len() > keep {
        filtered = filtered.split_off(filtered.len() - keep);
    }
    let history_count = filtered.len();
    let history = filtered.join("\n");

    let extra = req.prompt.trim();
    let user_msg = if !history.is_empty() && extra.is_empty() {
        format!(
            "以下是最近的微信聊天记录，请模仿「我」的语气给出 3 条自然、简短可直接发送的回复建议，每条单独一行，不要带编号或引号：\n\n{history}"
        )
    } else if !history.is_empty() {
        format!(
            "{extra}\n\n以下是最近聊天记录，请给出 3 条可直接发送的回复建议，每条单独一行，不要带编号或引号：\n{history}"
        )
    } else if !extra.is_empty() {
        extra.to_string()
    } else {
        "当前暂无聊天记录，请给出 3 条简洁自然的中文开场问候语，每条单独一行，不要带编号或引号。"
            .to_string()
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
            "model": effective_model,
            "temperature": 0.7,
            "messages": [
                { "role": "system", "content": "你是一个简洁、自然的中文聊天回复助手，请尽量贴合聊天记录中「我」的说话风格。" },
                { "role": "user", "content": user_msg }
            ]
        });
        if use_completion_tokens {
            payload["max_completion_tokens"] = json!(800);
        } else {
            payload["max_tokens"] = json!(800);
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
            let suggestions: Vec<String> = suggestion
                .lines()
                .map(clean_ai_suggestion)
                .filter(|l| !l.is_empty())
                .take(6)
                .collect();
            Json(json!({
                "ok": true,
                "suggestion": suggestion,
                "suggestions": suggestions,
                "model": effective_model,
                "contextLimit": limit,
                "historyCount": history_count,
            }))
            .into_response()
        }
        Err(_) => error(StatusCode::BAD_GATEWAY, "aiInvalidResponse"),
    }
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct AiToolBody {
    url: Option<String>,
    model: Option<String>,
    key: Option<String>,
}

pub(super) async fn handle_ai_models(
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

pub(super) async fn handle_ai_test(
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

pub(super) async fn build_automation_metadata(state: &WebUiState) -> Value {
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

pub(super) async fn handle_automation_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    Json(build_automation_metadata(&state).await).into_response()
}

pub(super) async fn handle_automation_post(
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

pub(super) async fn handle_automation_test(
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
pub(super) struct AutomationGenerateBody {
    requirement: String,
}

pub(super) async fn handle_automation_generate(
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

