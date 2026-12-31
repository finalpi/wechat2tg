//! v6 stores its UI-managed connection options as a single JSON document.
//! Individual Rust keys are a fallback for pre-migration installations.
use crate::*;
use anyhow::{Context, ensure};

const ALIASES: &[(&str, &str)] = &[
    ("AI_API_KEY", "ai-api-key"),
    ("AI_API_URL", "ai-api-url"),
    ("AI_MODEL", "ai-model"),
    ("OPEN_API_KEY", "open-api-key"),
];

/// Exact 6 legacy default message templates upgraded automatically by Node `v6`
/// (`src/webui/store.ts:63-102`). Truly custom user templates are NEVER modified.
pub const LEGACY_DEFAULT_TEMPLATES: &[&str] = &[
    "<b>#[alias_first]: </b>",
    "<b>#[name]: </b>",
    "<b>#[member_name]: </b>",
    r#"<b><a href="https://wx.invalid">#[member_name]</a></b>"#,
    r#"<b><a href="https://wx.invalid">#[alias_first]</a></b>#[ · <code>member_tag</code>]"#,
    r#"<b><a href="https://wx.invalid">#[name]</a></b>"#,
];

const TEMPLATE_MIGRATION_KEYS: &[(&str, &str)] = &[
    ("CONTACT_MESSAGE", ""),
    ("CONTACT_MESSAGE_GROUP", ""),
    ("OFFICIAL_MESSAGE", r#"<a href="https://wx.invalid">#[name]</a>"#),
    ("OFFICIAL_MESSAGE_GROUP", r#"<a href="https://wx.invalid">#[name]</a>"#),
    ("ROOM_MESSAGE", r#"<a href="https://wx.invalid">#[wechat_name]</a>"#),
    ("ROOM_MESSAGE_GROUP", r#"<a href="https://wx.invalid">#[wechat_name]</a>"#),
];

pub fn is_legacy_default_template(value: &str) -> bool {
    LEGACY_DEFAULT_TEMPLATES.contains(&value)
}

/// One-time migration upgrading exact legacy v6 default templates in `app_settings.environment`
/// (and standalone fallback keys) to the finalized v6 defaults, preserving any custom templates.
/// Exact parity with `origin/v6:src/webui/store.ts:upgradeRoomLinkTemplates`.
pub async fn migrate_legacy_message_templates(store: &dyn BridgeStore) -> Result<bool> {
    if store.get_kv("message-templates-v3").await?.as_deref() == Some("1") {
        return Ok(false);
    }
    let mut changed = false;
    if let Some(raw) = store.get_app_setting("environment").await?
        && let Ok(mut doc) = serde_json::from_str::<BTreeMap<String, String>>(&raw)
    {
        let mut doc_changed = false;
        for &(key, target) in TEMPLATE_MIGRATION_KEYS {
            if let Some(existing) = doc.get(key)
                && is_legacy_default_template(existing)
            {
                doc.insert(key.to_string(), target.to_string());
                doc_changed = true;
            }
        }
        if doc_changed {
            store
                .set_app_setting("environment", &serde_json::to_string(&doc)?)
                .await?;
            changed = true;
        }
    }
    for &(key, target) in TEMPLATE_MIGRATION_KEYS {
        if let Some(existing) = store.get_app_setting(key).await?
            && is_legacy_default_template(&existing)
        {
            store.set_app_setting(key, target).await?;
            changed = true;
        }
    }
    store.set_kv("message-templates-v3", "1").await?;
    Ok(changed)
}
pub async fn v6_environment(store: &dyn BridgeStore) -> Result<BTreeMap<String, String>> {
    let mut values: BTreeMap<String, String> = match store.get_app_setting("environment").await? {
        Some(raw) => serde_json::from_str(&raw).context("invalid v6 environment document")?,
        None => BTreeMap::new(),
    };
    for &(key, alias) in ALIASES {
        if !values.contains_key(key)
            && let Some(value) = store.get_app_setting(alias).await?
        {
            values.insert(key.into(), value);
        }
    }
    for (key, _, _) in crate::v6_api::TEMPLATES {
        if !values.contains_key(key)
            && let Some(value) = store.get_app_setting(key).await?
        {
            values.insert(key.into(), value);
        }
    }
    Ok(values)
}

pub async fn v6_setting(store: &dyn BridgeStore, key: &str) -> Result<Option<String>> {
    if let Ok(raw) = std::env::var(key)
        && !raw.trim().is_empty()
    {
        return Ok(Some(raw));
    }
    if let Some(raw) = store.get_app_setting("environment").await? {
        let mut doc: BTreeMap<String, String> =
            serde_json::from_str(&raw).context("invalid v6 environment document")?;
        if let Some(value) = doc.remove(key) {
            return Ok(Some(value));
        }
    }
    let alias = ALIASES
        .iter()
        .find_map(|(k, v)| (*k == key).then_some(*v))
        .unwrap_or(key);
    store.get_app_setting(alias).await
}
pub(crate) async fn display_identity(store: &dyn BridgeStore) -> Result<Option<(i64, i64)>> {
    let cfg = store.get_v6_bot_config().await?.unwrap_or_default();
    let bot = std::env::var("BOT_TOKEN")
        .ok()
        .and_then(|v| v.split_once(':')?.0.parse::<i64>().ok())
        .unwrap_or(cfg.bot_id);
    let owner = std::env::var("TG_OWNER_ID")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|id| *id > 0)
        .unwrap_or(cfg.chat_id);
    Ok((bot > 0 && owner > 0).then_some((bot, owner)))
}

pub async fn display_policy(store: &dyn BridgeStore) -> Result<Value> {
    if let Some((bot, owner)) = display_identity(store).await? {
        let key = format!("telegram-display:{bot}:{owner}");
        for k in [&key[..], "telegram-display-v1"] {
            if let Some(raw) = store.get_app_setting(k).await? {
                let Ok(mut doc) = serde_json::from_str::<Value>(&raw) else {
                    return Ok(json!({"global":"compatible","chats":{}}));
                };
                if doc["version"] != 1 || doc["botId"] != bot || doc["ownerId"] != owner {
                    continue;
                }
                if !doc["chats"].is_object() {
                    doc["chats"] = json!({});
                }
                if !doc["global"].is_string() {
                    doc["global"] = json!("inherit");
                }
                doc["revision"] = json!(crate::v6_api::fingerprint(&json!([
                    bot,
                    owner,
                    doc["global"],
                    doc["chats"]
                ])));
                return Ok(doc);
            }
        }
    }
    match store.get_app_setting("telegram-display-policy").await? {
        Some(raw) => Ok(serde_json::from_str(&raw)
            .unwrap_or_else(|_| json!({"global":"compatible","chats":{}}))),
        None => Ok(json!({"global":"inherit","chats":{},"revision":"1"})),
    }
}

pub async fn save_display_policy(store: &dyn BridgeStore, policy: &Value) -> Result<()> {
    ensure!(policy["chats"].is_object(), "invalid display overrides");
    let mut doc = policy.clone();
    if let Some((bot, owner)) = display_identity(store).await? {
        doc["version"] = json!(1);
        doc["botId"] = json!(bot);
        doc["ownerId"] = json!(owner);
        doc.as_object_mut().unwrap().remove("revision");
        if doc["global"] == "inherit" {
            doc.as_object_mut().unwrap().remove("global");
        }
        store
            .set_app_setting(&format!("telegram-display:{bot}:{owner}"), &doc.to_string())
            .await?;
    } else {
        store
            .set_app_setting("telegram-display-policy", &doc.to_string())
            .await?;
    }
    Ok(())
}

// Settings v6 stores as strings in app_settings.environment. All connection
// fields take effect at restart, unlike message formatting and AI credentials.
const FIELDS: &[(&str, &str, &str, &str)] = &[
    ("connection", "BOT_TOKEN", "Bot Token", "password"),
    ("connection", "API_ID", "Telegram API ID", "number"),
    ("connection", "API_HASH", "Telegram API Hash", "password"),
    ("connection", "BASE_API", "微信服务地址", "text"),
    ("connection", "DEVICE_TYPE", "登录设备", "select"),
    ("connection", "MODE", "微信接收方式", "select"),
    ("connection", "CALLBACK_PORT", "回调端口", "number"),
    ("connection", "CALLBACK_API", "回调服务地址", "text"),
    ("connection", "FILE_API", "文件服务地址", "text"),
    ("forward", "AUTO_CREATE_GROUPS", "自动创建独立群", "boolean"),
    (
        "forward",
        "TELEGRAM_DISPLAY_MODE",
        "Telegram 默认展示",
        "select",
    ),
    (
        "forward",
        "TELEGRAM_EMOJI_FALLBACK",
        "兼容表情展示",
        "select",
    ),
    (
        "forward",
        "WECHAT_CUSTOM_EMOJI_ENABLED",
        "微信表情映射",
        "boolean",
    ),
    ("proxy", "PROXY_PROTOCOL", "Telegram 代理协议", "select"),
    ("proxy", "PROXY_HOST", "Telegram 代理主机", "text"),
    ("proxy", "PROXY_PORT", "Telegram 代理端口", "number"),
    ("proxy", "PROXY_USERNAME", "Telegram 代理用户名", "text"),
    ("proxy", "PROXY_PASSWORD", "Telegram 代理密码", "password"),
    ("proxy", "WX_PROXY_HOST", "微信 SOCKS 代理", "text"),
    ("proxy", "WX_PROXY_USERNAME", "微信代理用户名", "text"),
    ("proxy", "WX_PROXY_PASSWORD", "微信代理密码", "password"),
    ("ai", "AI_CONTEXT_LIMIT", "默认上下文条数", "number"),
    ("ai", "VOICE_TRANSCRIPT_PROVIDER", "语音转文字引擎", "select"),
    ("ai", "TENCENT_SECRET_ID", "腾讯云 ASR SecretId", "password"),
    ("ai", "TENCENT_SECRET_KEY", "腾讯云 ASR SecretKey", "password"),
    (
        "advanced",
        "OFFICIAL_ACCOUNT_FORUM_CHAT_ID",
        "公众号话题群 ID",
        "text",
    ),
    (
        "advanced",
        "WEBUI_MINI_APP_URL",
        "Telegram Mini App 地址",
        "text",
    ),
    (
        "advanced",
        "SEND_TO_WX_MAX_RETRIES",
        "微信最大重试次数",
        "number",
    ),
    (
        "advanced",
        "SEND_TO_WX_TIMEOUT",
        "微信发送超时（毫秒）",
        "number",
    ),
    (
        "advanced",
        "SEND_TO_TG_MAX_RETRIES",
        "Telegram 最大重试次数",
        "number",
    ),
    (
        "advanced",
        "SEND_TO_TG_RETRY_DELAY",
        "Telegram 重试等待（毫秒）",
        "number",
    ),
    (
        "advanced",
        "MESSAGE_BUFFER_EXPIRE_TIME",
        "消息缓冲保留时间（毫秒）",
        "number",
    ),
    (
        "advanced",
        "AUTO_DELETE_OLD_MESSAGES",
        "自动清理历史记录",
        "boolean",
    ),
    (
        "advanced",
        "MESSAGE_RETENTION_DAYS",
        "消息保留天数",
        "number",
    ),
    (
        "advanced",
        "AUTO_DOWNLOAD_SMALL_FILE",
        "小文件自动接收",
        "boolean",
    ),
    (
        "advanced",
        "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB",
        "小文件自动接收上限（MiB）",
        "number",
    ),
    (
        "advanced",
        "WEBUI_AUTO_CACHE_MEDIA",
        "纯 WebUI 自动缓存入站媒体",
        "boolean",
    ),
    (
        "advanced",
        "WEBUI_MEDIA_CACHE_RETENTION_DAYS",
        "媒体缓存保留天数",
        "number",
    ),
    (
        "advanced",
        "WEBUI_MEDIA_CACHE_MAX_MB",
        "媒体缓存容量上限（MiB）",
        "number",
    ),
    ("advanced", "LOG_LEVEL", "日志级别", "select"),
    ("advanced", "DEBUG_MODE", "调试模式", "boolean"),
];
fn options(key: &str) -> &'static [&'static str] {
    match key {
        "MODE" => &["polling", "callback"],
        "DEVICE_TYPE" => &["ipad", "car", "mac", "pad", "win", "ipadX"],
        "TELEGRAM_DISPLAY_MODE" => &["auto", "compatible", "enhanced"],
        "TELEGRAM_EMOJI_FALLBACK" => &["links", "text"],
        "PROXY_PROTOCOL" => &["", "http", "https", "socks5"],
        "VOICE_TRANSCRIPT_PROVIDER" => &["auto", "wechat", "tencent"],
        "LOG_LEVEL" => &["trace", "debug", "info", "warn", "error", "fatal"],
        _ => &[],
    }
}
fn range(key: &str) -> (i64, i64) {
    match key {
        "API_ID" => (1, i32::MAX as i64),
        "CALLBACK_PORT" | "PROXY_PORT" => (1, 65535),
        "SEND_TO_WX_TIMEOUT" => (1000, 3600000),
        "SEND_TO_TG_RETRY_DELAY" => (100, 60000),
        "MESSAGE_BUFFER_EXPIRE_TIME" => (1000, 31536000000),
        "MESSAGE_RETENTION_DAYS" => (1, 3650),
        "WEBUI_MEDIA_CACHE_RETENTION_DAYS" => (0, 3650),
        "WEBUI_MEDIA_CACHE_MAX_MB" => (100, 102400),
        "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB" => (1, 45),
        "AI_CONTEXT_LIMIT" => (1, 200),
        _ => (0, 1000),
    }
}
pub(crate) fn read_env(key: &str) -> Option<String> {
    let alias = match key {
        "BASE_API" => "WX_SERVER_URL",
        "API_ID" => "TG_API_ID",
        "API_HASH" => "TG_API_HASH",
        "MODE" => "WX_RECEIVE_MODE",
        "DEVICE_TYPE" => "WX_DEVICE_TYPE",
        "AUTO_CREATE_GROUPS" => "AUTO_CREATE_GROUP",
        "WX_PROXY_HOST" => "WX_PROXY_IP",
        "WX_PROXY_USERNAME" => "WX_PROXY_USER",
        _ => key,
    };
    [alias, key]
        .into_iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
}

fn field_label(key: &str, zh_label: &'static str, is_en: bool) -> &'static str {
    if !is_en {
        return zh_label;
    }
    match key {
        "BOT_TOKEN" => "Bot Token",
        "API_ID" => "Telegram API ID",
        "API_HASH" => "Telegram API Hash",
        "BASE_API" => "WeChat Server URL",
        "DEVICE_TYPE" => "Login Device",
        "MODE" => "WeChat Receive Mode",
        "CALLBACK_PORT" => "Callback Port",
        "CALLBACK_API" => "Callback Server URL",
        "FILE_API" => "File Server URL",
        "AUTO_CREATE_GROUPS" => "Auto-Create Groups",
        "TELEGRAM_DISPLAY_MODE" => "Telegram Default Display",
        "TELEGRAM_EMOJI_FALLBACK" => "Emoji Fallback Mode",
        "WECHAT_CUSTOM_EMOJI_ENABLED" => "WeChat Emoji Mapping",
        "AUTO_DOWNLOAD_SMALL_FILE" => "Auto-Download Small Files",
        "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB" => "Small File Auto-Download Limit (MiB)",
        "PROXY_PROTOCOL" => "Telegram Proxy Protocol",
        "PROXY_HOST" => "Telegram Proxy Host",
        "PROXY_PORT" => "Telegram Proxy Port",
        "PROXY_USERNAME" => "Telegram Proxy Username",
        "PROXY_PASSWORD" => "Telegram Proxy Password",
        "WX_PROXY_HOST" => "WeChat SOCKS Proxy",
        "WX_PROXY_USERNAME" => "WeChat Proxy Username",
        "WX_PROXY_PASSWORD" => "WeChat Proxy Password",
        "AI_CONTEXT_LIMIT" => "Default Context Messages",
        "VOICE_TRANSCRIPT_PROVIDER" => "Voice Transcription Engine",
        "TENCENT_SECRET_ID" => "Tencent ASR SecretId",
        "TENCENT_SECRET_KEY" => "Tencent ASR SecretKey",
        "OFFICIAL_ACCOUNT_FORUM_CHAT_ID" => "Official Account Forum Chat ID",
        "WEBUI_MINI_APP_URL" => "Telegram Mini App URL",
        "SEND_TO_WX_MAX_RETRIES" => "WeChat Max Retries",
        "SEND_TO_WX_TIMEOUT" => "WeChat Send Timeout (ms)",
        "SEND_TO_TG_MAX_RETRIES" => "Telegram Max Retries",
        "SEND_TO_TG_RETRY_DELAY" => "Telegram Retry Delay (ms)",
        "MESSAGE_BUFFER_EXPIRE_TIME" => "Message Buffer TTL (ms)",
        "AUTO_DELETE_OLD_MESSAGES" => "Auto-Clean Message History",
        "MESSAGE_RETENTION_DAYS" => "Message Retention Days",
        "WEBUI_AUTO_CACHE_MEDIA" => "Auto-Cache Inbound Media (WebUI-Only)",
        "WEBUI_MEDIA_CACHE_RETENTION_DAYS" => "Media Cache Retention Days",
        "WEBUI_MEDIA_CACHE_MAX_MB" => "Media Cache Size Cap (MiB)",
        "LOG_LEVEL" => "Log Level",
        "DEBUG_MODE" => "Debug Mode",
        _ => zh_label,
    }
}

fn field_description(key: &str, is_en: bool) -> &'static str {
    if is_en {
        match key {
            "BOT_TOKEN" => "Optional. Enables Telegram bridging; leave blank for standalone WebUI.",
            "API_ID" => "Optional. Required for Telegram auto group creation and userbot features.",
            "API_HASH" => "Optional. Paired with Telegram API ID.",
            "BASE_API" => "Endpoint URL for wx2tg-server.",
            "DEVICE_TYPE" => "Default WeChat login device type (can also be switched in the QR login dialog).",
            "MODE" => "How WeChat messages are received: polling or callback.",
            "AUTO_CREATE_GROUPS" => "Automatically create Telegram groups when messages arrive from new chats.",
            "TELEGRAM_DISPLAY_MODE" => "Default message style: auto, compatible, or enhanced.",
            "WECHAT_CUSTOM_EMOJI_ENABLED" => "Render WeChat [smile] emojis as native Telegram custom emojis.",
            "AUTO_DOWNLOAD_SMALL_FILE" => "Automatically download incoming WeChat files within the size limit with live progress and replace the placeholder in place (shows a retry button on failure); live.",
            "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB" => "Maximum file size for automatic download (1–45 MiB, default 35 MiB); live.",
            "OFFICIAL_ACCOUNT_FORUM_CHAT_ID" => "Optional. Telegram Forum supergroup ID (starts with -100) for Official Account topics.",
            "WEBUI_MINI_APP_URL" => "HTTPS URL to open this console from the Telegram menu.",
            "AUTO_DELETE_OLD_MESSAGES" => "Periodically purge expired message history.",
            "MESSAGE_RETENTION_DAYS" => "Number of days to keep message history (1–3650).",
            "WEBUI_AUTO_CACHE_MEDIA" => "In standalone WebUI mode (no Telegram), automatically cache inbound images, stickers, voice notes, and small files locally before WeChat CDN expires; live.",
            "WEBUI_MEDIA_CACHE_RETENTION_DAYS" => "Automatically delete cached local media files older than this many days (0 = disable age cleanup, default 30); live.",
            "WEBUI_MEDIA_CACHE_MAX_MB" => "Maximum disk size for local webui-media cache in MiB (100–102400, default 2048). Oldest files are pruned automatically when exceeded; live.",
            "VOICE_TRANSCRIPT_PROVIDER" => "Voice transcription engine: auto, wechat (built-in), or tencent.",
            "TENCENT_SECRET_ID" | "TENCENT_SECRET_KEY" => "Optional. Credentials for Tencent Cloud ASR.",
            "SEND_TO_WX_MAX_RETRIES" | "SEND_TO_WX_TIMEOUT" => "Network timeout and retry count for sending WeChat messages.",
            "CALLBACK_API" | "FILE_API" | "TELEGRAM_EMOJI_FALLBACK" | "MESSAGE_BUFFER_EXPIRE_TIME" | "DEBUG_MODE" => "Legacy v6 compatibility setting.",
            _ => "Takes effect after restart.",
        }
    } else {
        match key {
            "BOT_TOKEN" => "选填。填写后启用 Telegram 转发，留空仅使用 WebUI。",
            "API_ID" => "选填。启用 Telegram 自动建群与个人号功能时填写。",
            "API_HASH" => "选填。与 Telegram API ID 配套填写。",
            "BASE_API" => "wx2tg-server 接口地址。",
            "DEVICE_TYPE" => "默认微信登录设备类型（也可在扫码弹窗直接切换）。",
            "MODE" => "接收微信消息方式：polling（轮询）或 callback（回调）。",
            "AUTO_CREATE_GROUPS" => "新会话来消息时自动在 Telegram 建群。",
            "TELEGRAM_DISPLAY_MODE" => "默认消息样式：auto（自动）、compatible（兼容）或 enhanced（增强）。",
            "WECHAT_CUSTOM_EMOJI_ENABLED" => "将微信 [微笑] 表情显示为 Telegram 原生自定义表情。",
            "AUTO_DOWNLOAD_SMALL_FILE" => "收到不超过上限大小的微信文件时自动下载并原地替换为真实文件（带下载进度条，失败可点重试），立即生效。",
            "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB" => "自动接收小文件的体积上限（1–45 MiB，默认 35 MiB），立即生效。",
            "OFFICIAL_ACCOUNT_FORUM_CHAT_ID" => "选填。指定承接公众号话题的 Forum 超级群 ID（-100 开头）。",
            "WEBUI_MINI_APP_URL" => "填写 HTTPS 地址后可从 Telegram 菜单打开控制台。",
            "AUTO_DELETE_OLD_MESSAGES" => "定期自动清理超期历史消息。",
            "MESSAGE_RETENTION_DAYS" => "历史消息保留天数（1–3650）。",
            "WEBUI_AUTO_CACHE_MEDIA" => "纯 WebUI 模式（未启用 Telegram）下自动在后台缓存入站图片、表情、语音和小文件到本地，避免微信 CDN 过期失效，立即生效。",
            "WEBUI_MEDIA_CACHE_RETENTION_DAYS" => "本地媒体缓存保留天数，超期自动删除（0 表示不按天数清理，默认 30 天），立即生效。",
            "WEBUI_MEDIA_CACHE_MAX_MB" => "本地 webui-media 缓存总容量上限（100–102400 MiB，默认 2048 MiB），超限时按最旧文件自动淘汰释放空间，立即生效。",
            "VOICE_TRANSCRIPT_PROVIDER" => "语音转写引擎：auto（自动）、wechat（微信自带）或 tencent（腾讯云）。",
            "TENCENT_SECRET_ID" | "TENCENT_SECRET_KEY" => "选填。使用腾讯云语音识别时填写。",
            "SEND_TO_WX_MAX_RETRIES" | "SEND_TO_WX_TIMEOUT" => "发送微信消息的网络超时与连接重试次数。",
            "CALLBACK_API" | "FILE_API" | "TELEGRAM_EMOJI_FALLBACK" | "MESSAGE_BUFFER_EXPIRE_TIME" | "DEBUG_MODE" => "旧版 v6 兼容项。",
            _ => "修改后重启生效。",
        }
    }
}

pub(crate) fn is_live_environment_key(key: &str) -> bool {
    matches!(
        key,
        "AI_API_KEY"
            | "AI_API_URL"
            | "AI_MODEL"
            | "AI_SYSTEM_PROMPT"
            | "AI_CONTEXT_LIMIT"
            | "OPEN_API_KEY"
            | "VOICE_TRANSCRIPT_PROVIDER"
            | "TENCENT_SECRET_ID"
            | "TENCENT_SECRET_KEY"
            | "AUTO_DOWNLOAD_SMALL_FILE"
            | "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB"
            | "AUTO_CREATE_GROUPS"
            | "TELEGRAM_DISPLAY_MODE"
            | "TELEGRAM_EMOJI_FALLBACK"
            | "WECHAT_CUSTOM_EMOJI_ENABLED"
            | "OFFICIAL_ACCOUNT_FORUM_CHAT_ID"
            | "WEBUI_MINI_APP_URL"
            | "AUTO_DELETE_OLD_MESSAGES"
            | "MESSAGE_RETENTION_DAYS"
            | "WEBUI_AUTO_CACHE_MEDIA"
            | "WEBUI_MEDIA_CACHE_RETENTION_DAYS"
            | "WEBUI_MEDIA_CACHE_MAX_MB"
            | "SEND_TO_TG_MAX_RETRIES"
            | "SEND_TO_TG_RETRY_DELAY"
            | "DEVICE_TYPE"
    )
}

pub(crate) fn add_fields(
    env: &BTreeMap<String, String>,
    fields: &mut Value,
    values: &mut Value,
    secrets: &mut Value,
    overrides: &mut Vec<String>,
    is_en: bool,
) {
    for &(group, key, zh_label, kind) in FIELDS {
        let overridden = read_env(key);
        if overridden.is_some() {
            overrides.push(key.into());
        }
        // Display the actual effective ENV value when overridden by process environment
        // (except password secrets, which stay redacted via `secrets[key] = true`).
        let raw = overridden
            .as_deref()
            .or_else(|| env.get(key).map(String::as_str))
            .unwrap_or(match key {
                "AUTO_CREATE_GROUPS"
                | "WECHAT_CUSTOM_EMOJI_ENABLED"
                | "AUTO_DOWNLOAD_SMALL_FILE"
                | "WEBUI_AUTO_CACHE_MEDIA" => "true",
                "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB" => "35",
                "WEBUI_MEDIA_CACHE_RETENTION_DAYS" => "30",
                "WEBUI_MEDIA_CACHE_MAX_MB" => "2048",
                "MODE" => "polling",
                "DEVICE_TYPE" => "ipad",
                "TELEGRAM_DISPLAY_MODE" => "auto",
                "TELEGRAM_EMOJI_FALLBACK" => "links",
                "VOICE_TRANSCRIPT_PROVIDER" => "auto",
                "CALLBACK_PORT" => "8056",
                "AI_CONTEXT_LIMIT" => "20",
                "MESSAGE_BUFFER_EXPIRE_TIME" => "300000",
                "MESSAGE_RETENTION_DAYS" => "7",
                "SEND_TO_TG_RETRY_DELAY" => "5000",
                "SEND_TO_WX_TIMEOUT" => "30000",
                "SEND_TO_TG_MAX_RETRIES" | "SEND_TO_WX_MAX_RETRIES" => "3",
                "LOG_LEVEL" => "info",
                _ => "",
            });
        let mut f = json!({
            "group": group,
            "key": key,
            "label": field_label(key, zh_label, is_en),
            "type": kind,
            "source": "environment",
            "description": field_description(key, is_en),
        });
        // Telegram credentials are optional so users can run in pure WebUI + MCP mode.
        values[key] = match kind {
            "boolean" => json!(raw == "true" || raw == "1"),
            "password" => {
                secrets[key] = json!(!raw.is_empty() || overridden.is_some());
                json!("")
            }
            "select" => {
                f["options"] = json!(options(key));
                json!(raw)
            }
            "number" => {
                let (min, max) = range(key);
                f["min"] = json!(min);
                f["max"] = json!(max);
                raw.parse::<i64>().map(|n| json!(n)).unwrap_or(json!(""))
            }
            _ => json!(raw),
        };
        fields.as_array_mut().unwrap().push(f);
    }
}

pub(crate) fn patch_environment(
    env: &mut BTreeMap<String, String>,
    patch: &serde_json::Map<String, Value>,
) -> std::result::Result<bool, &'static str> {
    let mut restart = false;
    for &(group, key, _, kind) in FIELDS.iter().chain(
        [
            ("ai", "AI_API_URL", "", "text"),
            ("ai", "AI_API_KEY", "", "password"),
            ("ai", "AI_MODEL", "", "text"),
            ("ai", "AI_SYSTEM_PROMPT", "", "textarea"),
            ("advanced", "OPEN_API_KEY", "", "password"),
        ]
        .iter(),
    ) {
        let Some(input) = patch.get(key) else {
            continue;
        };
        let value = match input {
            Value::String(v) => v.trim().to_owned(),
            Value::Bool(_) if kind == "boolean" => input.to_string(),
            Value::Number(_) if kind == "number" => input.to_string(),
            _ => return Err("invalidSetting"),
        };
        if value.is_empty() && kind == "password" {
            if matches!(
                key,
                "BOT_TOKEN"
                    | "API_HASH"
                    | "OPEN_API_KEY"
                    | "AI_API_KEY"
                    | "PROXY_PASSWORD"
                    | "WX_PROXY_PASSWORD"
                    | "TENCENT_SECRET_ID"
                    | "TENCENT_SECRET_KEY"
            ) && env.remove(key).is_some()
                && !matches!(
                    key,
                    "OPEN_API_KEY"
                        | "AI_API_KEY"
                        | "TENCENT_SECRET_ID"
                        | "TENCENT_SECRET_KEY"
                )
            {
                restart = true;
            }
            continue;
        }
        if value.is_empty() && key == "CALLBACK_PORT" {
            return Err("invalidSetting");
        }
        let has_bad_control = if kind == "textarea" {
            value
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        } else {
            value.chars().any(char::is_control)
        };
        if value.len() > 4096 || has_bad_control {
            return Err("invalidSetting");
        }
        if !value.is_empty() {
            if key == "OFFICIAL_ACCOUNT_FORUM_CHAT_ID" {
                let valid_forum = value.starts_with("-100")
                    && value.len() > 4
                    && value.as_bytes()[4] != b'0'
                    && value[4..].bytes().all(|b| b.is_ascii_digit());
                if !valid_forum {
                    return Err("invalidSetting");
                }
            }
            if key == "OPEN_API_KEY"
                && (value.len() < 16
                    || value.len() > 256
                    || !value
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'~' | b'-')))
            {
                return Err("weakOpenApiKey");
            }
            match kind {
                "select" if !options(key).contains(&value.as_str()) => {
                    return Err("invalidSetting");
                }
                "boolean" if !matches!(value.as_str(), "true" | "false") => {
                    return Err("invalidSetting");
                }
                "number" => {
                    let (a, b) = range(key);
                    if !value.parse::<i64>().is_ok_and(|v| (a..=b).contains(&v)) {
                        return Err("invalidSetting");
                    }
                }
                _ => {}
            }
            if key == "WEBUI_MINI_APP_URL" {
                if crate::normalize_mini_app_url(&value).is_none() {
                    return Err("invalidSettingUrl");
                }
            } else if matches!(
                key,
                "BASE_API" | "AI_API_URL" | "FILE_API" | "CALLBACK_API"
            ) {
                let url = reqwest::Url::parse(&value).map_err(|_| "invalidSettingUrl")?;
                if !matches!(url.scheme(), "http" | "https")
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err("invalidSettingUrl");
                }
            }
        }
        if !is_live_environment_key(key) && !group.is_empty() {
            restart = true;
        }
        env.insert(key.into(), value);
    }
    // Cross-field validation: require host+port only when PROXY_PROTOCOL is non-empty
    // (allowing users to disable proxy by clearing PROXY_PROTOCOL, matching `v6:server.ts:186-205`).
    let eff = |k: &str| {
        read_env(k)
            .or_else(|| env.get(k).cloned())
            .unwrap_or_default()
    };
    let p_proto = eff("PROXY_PROTOCOL");
    let p_host = eff("PROXY_HOST");
    let p_port = eff("PROXY_PORT");
    if !p_proto.is_empty() && (p_host.is_empty() || p_port.is_empty()) {
        return Err("proxyIncomplete");
    }
    let effective_mode = eff("MODE");
    let cb_port = eff("CALLBACK_PORT").parse::<u16>().unwrap_or(8056);
    let webui_port = std::env::var("WEBUI_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(17863);
    if effective_mode == "callback" && cb_port == webui_port {
        return Err("portConflict");
    }
    Ok(restart)
}

pub(crate) fn is_known_environment_key(key: &str) -> bool {
    FIELDS.iter().any(|(_, k, _, _)| *k == key)
        || matches!(
            key,
            "AI_API_URL" | "AI_API_KEY" | "AI_MODEL" | "AI_SYSTEM_PROMPT" | "OPEN_API_KEY"
        )
        || crate::v6_api::TEMPLATES.iter().any(|(k, _, _)| *k == key)
}

#[cfg(test)]
mod auto_download_small_file_tests {
    use super::*;

    #[test]
    fn small_file_auto_download_defaults_and_live_patch_validation() {
        let env = BTreeMap::new();
        let mut fields = json!([]);
        let mut values = json!({});
        let mut secrets = json!({});
        let mut overrides = Vec::new();
        add_fields(
            &env,
            &mut fields,
            &mut values,
            &mut secrets,
            &mut overrides,
            false,
        );
        assert_eq!(values["AUTO_DOWNLOAD_SMALL_FILE"], json!(true));
        assert_eq!(values["AUTO_DOWNLOAD_SMALL_FILE_MAX_MB"], json!(35));

        let mut env_mut = BTreeMap::new();
        let patch = json!({
            "AUTO_DOWNLOAD_SMALL_FILE": false,
            "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB": 20,
        });
        let restart = patch_environment(&mut env_mut, patch.as_object().unwrap()).unwrap();
        assert!(!restart, "small file auto-download settings must be live");
        assert_eq!(env_mut.get("AUTO_DOWNLOAD_SMALL_FILE").map(String::as_str), Some("false"));
        assert_eq!(env_mut.get("AUTO_DOWNLOAD_SMALL_FILE_MAX_MB").map(String::as_str), Some("20"));

        let bad_low = json!({"AUTO_DOWNLOAD_SMALL_FILE_MAX_MB": 0});
        assert_eq!(
            patch_environment(&mut env_mut, bad_low.as_object().unwrap()),
            Err("invalidSetting")
        );
        let bad_high = json!({"AUTO_DOWNLOAD_SMALL_FILE_MAX_MB": 46});
        assert_eq!(
            patch_environment(&mut env_mut, bad_high.as_object().unwrap()),
            Err("invalidSetting")
        );

        assert_eq!(values["WEBUI_AUTO_CACHE_MEDIA"], json!(true));
        assert_eq!(values["WEBUI_MEDIA_CACHE_RETENTION_DAYS"], json!(30));
        assert_eq!(values["WEBUI_MEDIA_CACHE_MAX_MB"], json!(2048));
        let cache_patch = json!({
            "WEBUI_AUTO_CACHE_MEDIA": false,
            "WEBUI_MEDIA_CACHE_RETENTION_DAYS": 14,
            "WEBUI_MEDIA_CACHE_MAX_MB": 1024,
        });
        let restart_cache =
            patch_environment(&mut env_mut, cache_patch.as_object().unwrap()).unwrap();
        assert!(!restart_cache, "webui media cache settings must be live");
        assert_eq!(
            env_mut.get("WEBUI_MEDIA_CACHE_MAX_MB").map(String::as_str),
            Some("1024")
        );
        let bad_cap = json!({"WEBUI_MEDIA_CACHE_MAX_MB": 10});
        assert_eq!(
            patch_environment(&mut env_mut, bad_cap.as_object().unwrap()),
            Err("invalidSetting")
        );
    }
}
