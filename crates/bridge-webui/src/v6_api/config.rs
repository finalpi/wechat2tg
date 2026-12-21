use super::*;

pub(super) fn config_revision(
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

pub(super) async fn handle_v6_config_get(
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
    config_snapshot(&state, restart_req, &headers).await
}

pub(super) async fn config_snapshot(
    state: &WebUiState,
    restart_required: bool,
    headers: &HeaderMap,
) -> Response {
    let cfg = match state.store.get_v6_bot_config().await {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => return internal_err(e),
    };
    let is_en = request_is_en(headers, &cfg.language);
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
        "AI_SYSTEM_PROMPT": settings.get("AI_SYSTEM_PROMPT").cloned().unwrap_or_default(),
    });

    let groups = if is_en {
        json!([
            {"id":"connection","label":"Account & Connection","caption":"Login and service endpoints","icon":"network"},
            {"id":"proxy","label":"Proxy","caption":"WeChat and Telegram proxies","icon":"network"},
            {"id":"advanced","label":"Advanced","caption":"Tasks, logging, and history cleanup","icon":"sliders"},
            {"id":"runtime","label":"Runtime Toggles","caption":"Live forwarding and display switches","icon":"sliders"},
            {"id":"forward","label":"Telegram Display & Forwarding","caption":"Emoji capabilities and per-chat display overrides","icon":"send"},
            {"id":"templates","label":"Message Templates","caption":"Message prefixes, body format, and group names","icon":"type"},
            {"id":"ai","label":"AI & Voice","caption":"OpenAI-compatible endpoint, model selection, and testing","icon":"spark"}
        ])
    } else {
        json!([
            {"id":"connection","label":"账号与连接","caption":"登录和服务地址","icon":"network"},
            {"id":"proxy","label":"代理","caption":"微信和 Telegram 代理","icon":"network"},
            {"id":"advanced","label":"高级设置","caption":"任务、日志和历史清理","icon":"sliders"},
            { "id": "runtime", "label": "运行开关", "caption": "动态生效的转发与显示设置", "icon": "sliders" },
            { "id": "forward", "label": "Telegram 显示与转发", "caption": "Emoji 能力与单会话显示覆写", "icon": "send" },
            { "id":"templates","label":"消息样式","caption":"消息前缀、正文与群名","icon":"type" },
            { "id": "ai", "label": "AI 与语音", "caption": "OpenAI 兼容接口、模型选择与连接测试", "icon": "spark" }
        ])
    };
    let mut fields = if is_en {
        json!([
            {"key":"language","label":"Bot Language","description":"Switch Telegram bot prompt language","group":"runtime","type":"select","options":["zh-CN","en-US"],"source":"runtime"},
            {"key":"selfMessage","label":"Forward Self Messages","description":"Sync messages you send from the WeChat client","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"receivePublicAccount","label":"Receive Official Accounts","description":"Forward WeChat Official Account pushes","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"onlyReceiveOfficialNotify","label":"Official Account Notifications Only","description":"Filter out non-notification Official Account articles","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"emojiPicture","label":"Show WeChat Stickers as Image Links","description":"Use clickable image links instead of downloading animated stickers","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"collapseConsecutiveSender","label":"Collapse Consecutive Sender Names","description":"Show sender name only on the first consecutive message from the same sender","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"botUiEmoji","label":"Show Bot UI Emojis","description":"Control whether bot prompts and buttons include emojis","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"syncWechat","label":"Sync Contacts & Groups on Startup","description":"Automatically sync WeChat contacts and group members on startup","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"deleteAvatarNotices","label":"Auto-Delete Avatar Change Notices","description":"Automatically remove Telegram system notices after updating group avatars","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"deleteTitleNotices","label":"Auto-Delete Title Change Notices","description":"Automatically remove Telegram system notices after renaming groups","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"autoTranscript","label":"Auto-Transcribe Voice Messages","description":"Automatically transcribe incoming WeChat voice messages","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"autoArchive","label":"Auto-Archive After 7 Days Inactive","description":"Archive Telegram groups after 7 days of inactivity and unarchive on new messages (live)","group":"runtime","type":"boolean","source":"runtime"},
            {"key":"forumTopicsMode","label":"Forum Topics Mode","description":"off (separate groups) / official_only (Official Accounts in topics) / categorized (3 topic groups) / unified (single group), live","group":"forward","type":"select","options":["off","official_only","categorized","unified"],"source":"runtime"},
            {"key":"AI_API_URL","label":"AI API URL","description":"OpenAI-compatible Base URL (e.g. https://api.openai.com/v1), takes effect immediately","group":"ai","type":"text","source":"environment"},
            {"key":"OPEN_API_KEY","label":"Open API Key","description":"Used for the Official Account Open API (at least 16 chars). Leave blank to keep.","group":"advanced","type":"password","source":"environment"},
            {"key":"AI_API_KEY","label":"AI API Key","description":"Leave blank to keep the currently saved key; takes effect immediately","group":"ai","type":"password","source":"environment"},
            {"key":"AI_MODEL","label":"AI Model Name","description":"Used for reply suggestions, /ai command, and automation script drafting; takes effect immediately","group":"ai","type":"text","source":"environment"},
            {"key":"AI_SYSTEM_PROMPT","label":"AI Custom Style / Persona Prompt","description":"Optional. Specify tone or constraints for /ai (e.g. concise, casual); leave blank for built-in prompt; takes effect immediately","group":"ai","type":"textarea","source":"environment"},
            {"key":"aiContextLimit","label":"AI Context Message Limit","description":"Number of recent chat messages loaded for /ai replies (1–200), live","group":"ai","type":"number","min":1,"max":200,"source":"runtime"}
        ])
    } else {
        json!([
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
            { "key": "AI_SYSTEM_PROMPT", "label": "AI 自定义风格/人设提示词", "description": "可选。补充你希望 /ai 遵循的说话风格或约束（如简短口语化、少用感叹号），留空使用内置提示词，保存后立即生效", "group": "ai", "type": "textarea", "source": "environment" },
            { "key": "aiContextLimit", "label": "AI 上下文消息条数", "description": "调用 /ai 建议回复时读取的最近聊天记录条数（1-200），实时生效", "group": "ai", "type": "number", "min": 1, "max": 200, "source": "runtime" }
        ])
    };

    let mut defaults = json!({});
    for (key, zh_label, default) in TEMPLATES {
        let value = match settings.get(key).map(String::as_str) {
            Some(v) if !(v.trim().is_empty() && !key.ends_with("_GROUP")) => v.to_owned(),
            _ => default.to_owned(),
        };
        if crate::compat::read_env(key).is_some() {
            env_overridden.push(key.into());
        }
        defaults[key] = json!(default);
        values[key] = json!(value);
        let description = if is_en {
            match key {
                "MESSAGE_DISPLAY" => "Combine prefix, line break, and body using #[identity], #[br], and #[body].",
                "CREATE_ROOM_NAME" | "CREATE_CONTACT_NAME" => {
                    "Used when creating Telegram groups. Supports #[alias_first], #[alias], #[name], or #[topic]."
                }
                _ => "Supports HTML and placeholders like #[wechat_name], #[name]. Leave blank to hide prefix.",
            }
        } else {
            match key {
                "MESSAGE_DISPLAY" => "用 #[identity]、#[br] 和 #[body] 组合前缀、换行与正文。",
                "CREATE_ROOM_NAME" | "CREATE_CONTACT_NAME" => {
                    "创建群聊时使用。可用 #[alias_first]、#[alias]、#[name] 或 #[topic]。"
                }
                _ => "支持 HTML 和 #[wechat_name]、#[name] 等占位符。留空时隐藏前缀。",
            }
        };
        let label = template_label(key, zh_label, is_en);
        fields.as_array_mut().unwrap().push(json!({"key":key,"label":label,"description":description,"group":"templates","type":"textarea","source":"environment"}));
    }
    if std::env::var("OPEN_API_KEY").is_ok_and(|v| !v.is_empty()) {
        env_overridden.push("OPEN_API_KEY".into());
    }
    if crate::compat::read_env("AI_SYSTEM_PROMPT").is_some() {
        env_overridden.push("AI_SYSTEM_PROMPT".into());
    }
    let mut secrets = json!({"AI_API_KEY":ai_key_set,"OPEN_API_KEY":settings.get("OPEN_API_KEY").is_some_and(|v|!v.is_empty())||crate::compat::read_env("OPEN_API_KEY").is_some()});
    crate::compat::add_fields(
        &settings,
        &mut fields,
        &mut values,
        &mut secrets,
        &mut env_overridden,
        is_en,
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

pub(super) async fn handle_v6_config_patch(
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
    let lang_en = cfg.language.starts_with("en");
    bridge_core::set_default_language_en(lang_en);
    bridge_automation::set_default_language_en(lang_en);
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

    config_snapshot(&state, any_restart, &headers).await
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
pub(super) struct TelegramDisplayPolicyStore {
    #[serde(default = "default_display_mode")]
    pub(super) global: String,
    #[serde(default)]
    pub(super) chats: HashMap<String, String>,
    #[serde(default)]
    pub(super) revision: String,
}

pub(super) fn default_display_mode() -> String {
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

pub(super) async fn load_display_policy(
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

pub(super) async fn handle_telegram_display_get(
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
pub(super) struct TelegramDisplayPatch {
    #[serde(rename = "chatId")]
    chat_id: Option<i64>,
    mode: Option<String>,
    #[allow(dead_code)]
    revision: Option<String>,
}

pub(super) async fn handle_telegram_display_patch(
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

