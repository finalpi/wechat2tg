use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct AiReplyRequest {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    limit: Option<i32>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default, rename = "focusMessageId", alias = "focus_message_id")]
    focus_message_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AiContextBody {
    limit: i32,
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
    // Show actual effective ENV value when overridden; secrets stay masked via `ai_key_set`.
    let url = crate::compat::read_env("AI_API_URL")
        .or_else(|| {
            settings
                .get("AI_API_URL")
                .filter(|s| !s.trim().is_empty())
                .cloned()
        })
        .unwrap_or_default();
    let key = settings
        .get("AI_API_KEY")
        .is_some_and(|s| !s.trim().is_empty())
        || crate::compat::read_env("AI_API_KEY").is_some();
    let model = crate::compat::read_env("AI_MODEL")
        .or_else(|| {
            settings
                .get("AI_MODEL")
                .filter(|s| !s.trim().is_empty())
                .cloned()
        })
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
    let supports_vision = model_supports_vision(&api_url, &effective_model);
    Json(json!({
        "ok": true,
        "configured": !api_url.trim().is_empty() && !api_key.trim().is_empty(),
        "apiUrl": api_url.trim(),
        "model": effective_model,
        "contextLimit": context_limit,
        "supportsVision": supports_vision,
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
    let supports_vision = model_supports_vision(&api_url, &effective_model);
    let task_mode = match req.mode.as_deref().map(str::trim) {
        Some("reply") => AiTaskMode::Reply,
        Some("analyze" | "summary") => AiTaskMode::Analyze,
        _ => infer_ai_task_mode(&req.prompt),
    };
    let custom_sys = crate::v6_setting(state.store.as_ref(), "AI_SYSTEM_PROMPT")
        .await
        .ok()
        .flatten();
    let cfg_lang = state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .map(|c| c.language)
        .unwrap_or_else(|| "zh-CN".to_string());
    let is_en = request_is_en(&headers, &cfg_lang);
    let ctx = build_chat_ai_context(
        state.store.as_ref(),
        state.wx.as_ref(),
        &req.wx_id,
        limit,
        supports_vision,
        is_en,
        req.focus_message_id,
    )
    .await;

    let (sys_prompt, user_msg) = build_ai_prompts(
        task_mode,
        &ctx,
        &req.prompt,
        custom_sys.as_deref(),
        is_en,
    );

    match call_ai_chat_completion(
        &api_url,
        &api_key,
        &effective_model,
        &sys_prompt,
        &user_msg,
        &ctx.image_data_urls,
        task_mode.max_tokens(),
    )
    .await
    {
        Ok((suggestion, vision_used)) => {
            let suggestions = match task_mode {
                AiTaskMode::Reply => extract_reply_suggestions(&suggestion),
                AiTaskMode::Analyze => {
                    let trimmed = suggestion.trim();
                    if trimmed.is_empty() {
                        Vec::new()
                    } else {
                        vec![trimmed.to_string()]
                    }
                }
            };
            let image_count = if vision_used {
                ctx.image_data_urls.len()
            } else {
                0
            };
            Json(json!({
                "ok": true,
                "mode": task_mode.as_str(),
                "suggestion": suggestion,
                "suggestions": suggestions,
                "model": effective_model,
                "contextLimit": limit,
                "historyCount": ctx.history_count,
                "supportsVision": model_supports_vision(&api_url, &effective_model),
                "visionUsed": vision_used,
                "imageCount": image_count,
                "docCount": ctx.doc_count,
            }))
            .into_response()
        }
        Err(err) => {
            let status = match err.code {
                "aiInvalidURL" => StatusCode::BAD_REQUEST,
                _ => StatusCode::BAD_GATEWAY,
            };
            error(status, err.code)
        }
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
        let mut seen_wx = std::collections::HashSet::new();
        // Always offer File Transfer Assistant first so users can test webhook notifications safely.
        seen_wx.insert("filehelper".to_string());
        scopes.push(json!({
            "source": "wechat",
            "accountId": account_id,
            "groupId": "filehelper",
            "name": "文件传输助手",
            "kind": "contact",
        }));
        for r in &rooms {
            if seen_wx.insert(r.chatroom_id.clone()) {
                scopes.push(json!({
                    "source": "wechat",
                    "accountId": account_id,
                    "groupId": r.chatroom_id,
                    "name": r.display_name(),
                    "kind": "group",
                }));
            }
        }
        for b in &bindings_all {
            if (b.is_room || b.wxid.ends_with("@chatroom") || b.wxid.ends_with("@im.chatroom"))
                && seen_wx.insert(b.wxid.clone())
            {
                scopes.push(json!({
                    "source": "wechat",
                    "accountId": account_id,
                    "groupId": b.wxid,
                    "name": if b.title.trim().is_empty() { b.wxid.as_str() } else { b.title.as_str() },
                    "kind": "group",
                }));
            }
        }
        let contacts = state
            .store
            .list_contacts(None, 2000)
            .await
            .unwrap_or_default();
        for c in &contacts {
            if !c.wxid.is_empty()
                && !c.wxid.ends_with("@chatroom")
                && !c.wxid.ends_with("@im.chatroom")
                && seen_wx.insert(c.wxid.clone())
            {
                scopes.push(json!({
                    "source": "wechat",
                    "accountId": account_id,
                    "groupId": c.wxid,
                    "name": c.display_name(),
                    "kind": "contact",
                }));
            }
        }
    }
    if let Some(tg) = state.telegram.as_ref()
        && let Some(bot_id) = tg.status().await.bot_id
    {
        for b in bindings_all.iter().filter(|b| b.tg_chat_id < 0 && b.enabled) {
            let mut scope = json!({
                "source": "telegram",
                "accountId": bot_id.to_string(),
                "groupId": b.tg_chat_id.to_string(),
                "name": b.title,
                "kind": "group",
            });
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
        "permissions": ["reply", "send", "solitaire.join", "solitaire.create", "state", "webhook"],
        "available": wechat_online || state.telegram.is_some(),
        "prompt": bridge_automation::AUTOMATION_AI_PROMPT,
        "templates": {
            "solitaire": bridge_automation::AUTOMATION_TEMPLATE_SOLITAIRE,
            "reply": bridge_automation::AUTOMATION_TEMPLATE_REPLY,
            "webhook": bridge_automation::AUTOMATION_TEMPLATE_WEBHOOK,
            "outboundWebhook": bridge_automation::AUTOMATION_TEMPLATE_OUTBOUND_WEBHOOK,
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
            let active_session = state.store.get_session().await.ok().flatten();
            let wechat_online = state.is_wechat_online(active_session.is_some());
            if !wechat_online && state.telegram.is_none() {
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

struct WebUiAutomationExecutor {
    state: Arc<WebUiState>,
    self_wxid: String,
}

#[async_trait::async_trait]
impl bridge_automation::AutomationExecutor for WebUiAutomationExecutor {
    async fn execute(
        &self,
        action: &bridge_automation::PlannedAction,
        _event: &bridge_automation::V6Event,
        request_id: &str,
    ) -> bridge_automation::ActionOutcome {
        use bridge_automation::{ActionOutcome, PlannedAction};
        match action {
            PlannedAction::Send { target, text } => {
                if target.source == "telegram" {
                    let Some(tg) = self.state.telegram.as_ref() else {
                        return ActionOutcome::Rejected("telegramOffline".into());
                    };
                    let chat_id = target.group_id.parse::<i64>().unwrap_or(0);
                    let topic_id = target.topic_id.as_deref().and_then(|s| s.parse::<i64>().ok());
                    if chat_id >= 0 {
                        return ActionOutcome::Rejected("unknownTarget".into());
                    }
                    return match tg.send_automation_text(chat_id, topic_id, text).await {
                        Ok(()) => ActionOutcome::Success,
                        Err(e) => ActionOutcome::Rejected(e.to_string()),
                    };
                }
                if target.source != "wechat" {
                    return ActionOutcome::Rejected("unsupportedSource".into());
                }
                if self.self_wxid.is_empty() || !self.state.is_wechat_online(true) {
                    return ActionOutcome::Rejected("wechatOffline".into());
                }
                if target.account_id != self.self_wxid {
                    return ActionOutcome::Rejected("accountMismatch".into());
                }
                match self
                    .state
                    .store
                    .reserve_send(request_id, &target.group_id)
                    .await
                {
                    Ok(SendReservation::Fresh) => {}
                    Ok(SendReservation::Completed(tag)) => {
                        return if tag == "rejected" {
                            ActionOutcome::Rejected("rejected".into())
                        } else {
                            ActionOutcome::Success
                        };
                    }
                    Ok(SendReservation::Pending | SendReservation::Conflict) | Err(_) => {
                        return ActionOutcome::Unknown;
                    }
                }
                match self
                    .state
                    .wx
                    .send_text(&self.self_wxid, &target.group_id, text, "")
                    .await
                {
                    Ok(receipt) if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" => {
                        let _ = self
                            .state
                            .store
                            .complete_send(request_id, &receipt.new_msg_id)
                            .await;
                        let mut row = InboxMessage {
                            id: 0,
                            request_id: Some(request_id.to_string()),
                            wxid: target.group_id.clone(),
                            remote_id: Some(receipt.new_msg_id.clone()),
                            sender_id: Some(self.self_wxid.clone()),
                            sender_name: Some("我".into()),
                            body: text.clone(),
                            direction: "outgoing".into(),
                            msg_type: Some("text".into()),
                            status: "submitted".into(),
                            timestamp: Utc::now().timestamp(),
                            attachment_id: None,
                            telegram_status: Some(if self.state.telegram.is_some() {
                                "pending".into()
                            } else {
                                "excluded".into()
                            }),
                            source: None,
                            details: Some(json!({ "origin": "webhook" }).to_string()),
                            body_format: None,
                            hidden: 0,
                            revoke_status: None,
                            revoked_at: None,
                            revoke_telegram_status: None,
                        };
                        if let Ok(id) = self.state.store.insert_inbox_message(&row).await
                            && id > 0
                        {
                            row.id = id;
                            if self.state.telegram.is_some() {
                                let _ = sync_message(&self.state, id, false).await;
                            }
                            self.state.publish_event(WebUiEvent::Message {
                                message: Box::new(row),
                            });
                        }
                        ActionOutcome::Success
                    }
                    Ok(_) => ActionOutcome::Unknown,
                    Err(e) => {
                        let em = e.to_string().to_ascii_lowercase();
                        let uncertain = em.contains("timeout")
                            || em.contains("timed out")
                            || em.contains("connection")
                            || em.contains("500")
                            || em.contains("502")
                            || em.contains("503")
                            || em.contains("504");
                        if !uncertain && (em.contains("failed (") || em.contains("rejected by ")) {
                            let _ = self.state.store.complete_send(request_id, "rejected").await;
                            ActionOutcome::Rejected(e.to_string())
                        } else {
                            ActionOutcome::Unknown
                        }
                    }
                }
            }
            PlannedAction::WebhookPost { url, body, headers } => {
                crate::execute_outbound_webhook(url, body, headers).await
            }
            PlannedAction::Reply { .. }
            | PlannedAction::SolitaireJoin { .. }
            | PlannedAction::SolitaireCreate { .. } => {
                ActionOutcome::Rejected("unsupportedActionForWebhook".into())
            }
        }
    }

    async fn verify_scope(&self, scope: &bridge_automation::V6Scope) -> bool {
        if scope.source == "telegram" {
            let Some(tg) = self.state.telegram.as_ref() else {
                return false;
            };
            let st = tg.status().await;
            if st.bot_id.map(|id| id.to_string()).as_deref() != Some(scope.account_id.as_str()) {
                return false;
            }
            let Ok(chat) = scope.group_id.parse::<i64>() else {
                return false;
            };
            let thread = scope.topic_id.as_deref().and_then(|t| t.parse::<i64>().ok());
            return chat < 0
                && matches!(
                    self.state.store.get_binding_by_tg(chat, thread).await,
                    Ok(Some(b)) if b.enabled
                );
        }
        if scope.source == "wechat" {
            if self.self_wxid.is_empty() || scope.account_id != self.self_wxid {
                return false;
            }
            if scope.group_id == "filehelper" {
                return true;
            }
            if matches!(
                self.state.store.get_binding_by_wxid(&scope.group_id).await,
                Ok(Some(b)) if b.enabled
            ) {
                return true;
            }
            if scope.group_id.ends_with("@chatroom") || scope.group_id.ends_with("@im.chatroom") {
                return matches!(self.state.store.get_room(&scope.group_id).await, Ok(Some(_)));
            }
            return matches!(
                self.state.store.get_contact(&scope.group_id).await,
                Ok(Some(_))
            );
        }
        false
    }
}

/// Public external webhook ingress: `POST` / `GET` / `PUT /api/webhooks/{webhook_id}`.
/// Authenticates via per-rule secret (`Authorization: Bearer <secret>`, `X-Webhook-Secret`,
/// or `?secret=<secret>`), completely isolated from the WebUI master token.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_automation_webhook(
    State(state): State<Arc<WebUiState>>,
    MaybePeerAddr(peer): MaybePeerAddr,
    AxumPath(webhook_id): AxumPath<String>,
    method: axum::http::Method,
    headers: HeaderMap,
    Query(query_map): Query<HashMap<String, String>>,
    raw_bytes: axum::body::Bytes,
) -> Response {
    let peer_key = peer
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".into());
    if let Some(resp) = crate::check_auth_rate_limited(&state, &peer_key) {
        return resp;
    }
    if webhook_id.is_empty()
        || webhook_id.len() > 64
        || !webhook_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return error(StatusCode::NOT_FOUND, "webhookNotFound");
    }
    if raw_bytes.len() > 256 * 1024 {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "payloadTooLarge");
    }

    let provided_secret = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("x-webhook-secret")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            query_map
                .get("secret")
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");

    state.hydrate_automation().await;
    let raw_body = String::from_utf8_lossy(&raw_bytes).into_owned();
    let body_val = if raw_body.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str::<Value>(&raw_body).unwrap_or_else(|_| Value::String(raw_body.clone()))
    };

    let mut clean_headers = HashMap::new();
    for (k, v) in &headers {
        let kl = k.as_str().to_ascii_lowercase();
        if matches!(
            kl.as_str(),
            "authorization" | "x-webhook-secret" | "cookie" | "x-api-key"
        ) {
            continue;
        }
        if let Ok(val) = v.to_str()
            && clean_headers.len() < 32
        {
            clean_headers.insert(kl, val.chars().take(256).collect());
        }
    }
    let mut clean_query = HashMap::new();
    for (k, v) in &query_map {
        if !k.eq_ignore_ascii_case("secret") && clean_query.len() < 32 {
            clean_query.insert(k.clone(), v.chars().take(256).collect());
        }
    }

    let idempotency = headers
        .get("idempotency-key")
        .or_else(|| headers.get("x-idempotency-key"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_string);
    let event_id = idempotency.unwrap_or_else(|| format!("wh-{}", uuid::Uuid::new_v4().simple()));
    let summary_text = match &body_val {
        Value::String(s) => s.clone(),
        Value::Object(map) => map
            .get("text")
            .or_else(|| map.get("content"))
            .or_else(|| map.get("message"))
            .or_else(|| map.get("title"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| raw_body.chars().take(240).collect()),
        _ => raw_body.chars().take(240).collect(),
    };

    let event = bridge_automation::V6Event {
        id: event_id,
        source: "webhook".into(),
        account_id: "webhook".into(),
        group_id: webhook_id.clone(),
        topic_id: None,
        event_type: "webhook.received".into(),
        text: summary_text,
        sender: bridge_automation::V6Sender {
            id: "webhook".into(),
            name: "Webhook".into(),
        },
        timestamp: Utc::now().timestamp_millis(),
        is_self: false,
        solitaire: None,
        webhook: Some(bridge_automation::V6WebhookPayload {
            id: webhook_id.clone(),
            method: method.as_str().to_string(),
            headers: clean_headers,
            query: clean_query,
            body: body_val,
            raw_body: raw_body.chars().take(4096).collect(),
        }),
    };

    let self_wxid = state
        .store
        .get_session()
        .await
        .ok()
        .flatten()
        .map(|s| s.wxid)
        .unwrap_or_default();
    let exec = WebUiAutomationExecutor {
        state: Arc::clone(&state),
        self_wxid,
    };
    let store_bg = Arc::clone(&state.store);
    let auto_bg = Arc::clone(&state.automation);
    let result = state
        .automation
        .receive_webhook(&webhook_id, provided_secret, event, &exec, move |raw_json| {
            let s = Arc::clone(&store_bg);
            let a = Arc::clone(&auto_bg);
            async move {
                let _ = s.set_app_setting("automations", &raw_json).await;
                let mirror = crate::automations_mirror_path();
                a.write_mirror_file(&mirror);
            }
        })
        .await;

    if result.http_status == 401
        && let Some(limited) = crate::record_auth_failure_or_limit(&state, &peer_key)
    {
        return limited;
    }

    let status = StatusCode::from_u16(result.http_status).unwrap_or(StatusCode::OK);
    (status, Json(result)).into_response()
}

