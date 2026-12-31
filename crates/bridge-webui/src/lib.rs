pub use v6_api::ai_context::{
    AiChatContext, AiCompletionError, AiTaskMode, build_ai_prompts, build_chat_ai_context,
    call_ai_chat_completion, extract_reply_suggestions, infer_ai_task_mode,
    infer_model_supports_vision, model_supports_vision,
};
pub use v6_api::forward::{
    PreparedRecordItem, assemble_merged_appmsg, build_clean_file_forward_xml, escape_cdata,
    extract_appmsg_fragment, extract_reusable_file_attach_id, format_record_time, md5_hex,
};
pub use v6_api::{
    CachedSticker, StickerRecordParams, cache_telegram_media, extract_source_xml,
    prune_webui_media_cache, record_cached_sticker, record_cached_sticker_from_attachment,
    select_transcript,
};
mod compat;
mod tencent_asr;
pub use compat::{
    display_policy, is_legacy_default_template, migrate_legacy_message_templates,
    save_display_policy, v6_environment, v6_setting,
};
pub use tencent_asr::transcribe_tencent_asr;
mod v6_api;

use anyhow::Result;
use async_trait::async_trait;
use axum::extract::{ConnectInfo, FromRequestParts, Path as AxumPath, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use bridge_automation::AutomationEngine;
use bridge_core::{BlacklistEntry, BotRuntimeConfig, InboxMessage};
use bridge_mcp::{McpState, build_mcp_router};
use bridge_media::MediaConverter;
use bridge_storage::BridgeStore;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{RwLock, broadcast};
use tracing::{debug, info, warn};
use wechat_pad::WechatPadClient;

pub(crate) struct MaybePeerAddr(pub Option<SocketAddr>);

impl<S: Send + Sync> FromRequestParts<S> for MaybePeerAddr {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ci| ci.0),
        ))
    }
}

pub(crate) fn normalize_mini_app_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 4096
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        || trimmed.contains('\\')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
        || trimmed.contains("..")
    {
        return None;
    }
    let url = reqwest::Url::parse(trimmed).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url.to_string())
}

/// Runtime status reported by an attached Telegram bridge (only present in coexist mode).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelegramBridgeStatus {
    pub enabled: bool,
    pub bot_id: Option<i64>,
    pub bot_username: Option<String>,
    pub user_mtproto_authorized: bool,
    pub bot_mtproto_ready: bool,
    pub bound_count: usize,
}

/// Result of verifying Telegram Mini App `initData` HMAC-SHA256 & owner ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiniAppAuthVerdict {
    Authorized,
    Unauthorized,
    Forbidden,
}

/// Live Telegram Bot + User MTProto authentication snapshot exposed to WebUI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramAuthStatus {
    pub enabled: bool,
    pub bot_connected: bool,
    pub bot_id: Option<i64>,
    pub bot_username: Option<String>,
    pub bot_error: Option<String>,
    pub mtproto_configured: bool,
    pub mtproto_ready: bool,
    pub user_authorized: bool,
    pub user_summary: Option<String>,
    /// `"idle" | "awaiting_code" | "awaiting_password" | "authorized"`
    pub step: String,
    pub password_hint: Option<String>,
    pub message: Option<String>,
}

/// Optional integration hook injected by `bridge-app` when WebUI coexists with the Telegram bridge.
/// In standalone WebUI mode (`wechat-webui`), this port is `None` and the binary has zero
/// compile-time or runtime dependency on Telegram.
#[async_trait]
pub trait TelegramBridgePort: Send + Sync {
    async fn status(&self) -> TelegramBridgeStatus;
    fn mini_app_owner_id(&self) -> Option<i64> {
        None
    }
    fn polling_health(&self) -> Value {
        Value::Null
    }
    async fn probe_custom_emoji(&self) -> Result<bool> {
        anyhow::bail!("emoji probe unavailable")
    }

    async fn mark_revoked(&self, _chat_id: i64, _message_id: i64) -> Result<bool> {
        Ok(false)
    }

    async fn mark_revoked_in_topic(
        &self,
        chat_id: i64,
        _topic_id: Option<i64>,
        message_id: i64,
    ) -> Result<bool> {
        self.mark_revoked(chat_id, message_id).await
    }

    /// Sends a Telegram recall notice and classifies the outcome as `"synced"`, `"unknown"`,
    /// or `"failed"` matching `v6:src/webui/telegram-recall.ts:20-23`.
    async fn mark_revoked_status(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        message_id: i64,
    ) -> &'static str {
        match self.mark_revoked_in_topic(chat_id, topic_id, message_id).await {
            Ok(true) => "synced",
            Ok(false) | Err(_) => "failed",
        }
    }

    /// Auto-creates a Telegram binding for `wxid` when `AUTO_CREATE_GROUPS=true` (coexist mode).
    async fn ensure_binding_for_wxid(&self, _wxid: &str) -> Result<Option<bridge_core::Binding>> {
        Ok(None)
    }

    /// Sends a plain/escaped text message to a bound Telegram chat/topic on behalf of an automation rule.
    async fn send_automation_text(
        &self,
        _chat_id: i64,
        _topic_id: Option<i64>,
        _text: &str,
    ) -> Result<()> {
        anyhow::bail!("telegramOffline")
    }

    /// Verifies Telegram Mini App `initData` HMAC-SHA256 using `BOT_TOKEN` (coexist mode only).
    async fn verify_mini_app_init_data(&self, _init_data: &str) -> Result<bool> {
        Ok(false)
    }

    /// Detailed Mini App verification separating invalid signature (401) from non-owner (403).
    async fn verify_mini_app_init_data_detailed(
        &self,
        init_data: &str,
    ) -> Result<MiniAppAuthVerdict> {
        if self.verify_mini_app_init_data(init_data).await? {
            Ok(MiniAppAuthVerdict::Authorized)
        } else {
            Ok(MiniAppAuthVerdict::Unauthorized)
        }
    }

    /// Notifies the attached Telegram bridge when runtime config (e.g. `botUiEmoji`) changes via WebUI.
    async fn on_bot_config_updated(&self, _cfg: &BotRuntimeConfig) {}

    /// Live Telegram Bot + User MTProto login status for WebUI.
    async fn telegram_auth_status(&self) -> TelegramAuthStatus {
        let st = self.status().await;
        TelegramAuthStatus {
            enabled: st.enabled,
            bot_connected: st.enabled && st.bot_id.is_some_and(|id| id > 0),
            bot_id: st.bot_id,
            bot_username: st.bot_username,
            bot_error: None,
            mtproto_configured: st.user_mtproto_authorized || st.bot_mtproto_ready,
            mtproto_ready: st.user_mtproto_authorized || st.bot_mtproto_ready,
            user_authorized: st.user_mtproto_authorized,
            user_summary: None,
            step: if st.user_mtproto_authorized {
                "authorized".into()
            } else {
                "idle".into()
            },
            password_hint: None,
            message: None,
        }
    }

    async fn request_tg_login_code(&self, _phone: &str) -> Result<TelegramAuthStatus> {
        anyhow::bail!(if bridge_core::is_default_language_en() {
            "Telegram user login is unavailable (configure BOT_TOKEN, API_ID, and API_HASH first)"
        } else {
            "Telegram 个人号登录不可用（请先配置 BOT_TOKEN、API_ID 和 API_HASH）"
        })
    }

    async fn submit_tg_login_code(&self, _code: &str) -> Result<TelegramAuthStatus> {
        anyhow::bail!(if bridge_core::is_default_language_en() {
            "Telegram user login is unavailable"
        } else {
            "Telegram 个人号登录不可用"
        })
    }

    async fn submit_tg_2fa_password(&self, _password: &str) -> Result<TelegramAuthStatus> {
        anyhow::bail!(if bridge_core::is_default_language_en() {
            "Telegram user login is unavailable"
        } else {
            "Telegram 个人号登录不可用"
        })
    }

    async fn cancel_tg_login(&self) -> Result<TelegramAuthStatus> {
        Ok(self.telegram_auth_status().await)
    }

    async fn logout_tg_user(&self) -> Result<TelegramAuthStatus> {
        anyhow::bail!(if bridge_core::is_default_language_en() {
            "Telegram user account is not enabled"
        } else {
            "Telegram 个人号未启用"
        })
    }
}

/// Live WeChat authentication & QR login snapshot exposed to WebUI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WechatAuthStatus {
    pub online: bool,
    pub wxid: Option<String>,
    pub nickname: Option<String>,
    pub device_type: String,
    pub device_name: Option<String>,
    pub supported_device_types: Vec<String>,
    pub has_saved_session: bool,
    /// `"idle" | "qr_ready" | "scanned" | "logged_in" | "expired" | "cancelled" | "error"`
    pub state: String,
    pub qr_data_url: Option<String>,
    pub expires_at: Option<i64>,
    pub message: Option<String>,
}

/// WeChat login / relogin / logout controller injected by `bridge-app` into `WebUiState`.
#[async_trait]
pub trait WechatAuthPort: Send + Sync {
    async fn auth_status(&self) -> WechatAuthStatus;
    async fn start_qr_login(
        &self,
        device_type: Option<String>,
        force: bool,
    ) -> Result<WechatAuthStatus>;
    async fn cancel_qr_login(&self) -> Result<WechatAuthStatus>;
    async fn relogin(&self) -> Result<WechatAuthStatus>;
    async fn logout(&self) -> Result<WechatAuthStatus>;
}

/// Live events fanned out to connected WebUI SSE clients (works with or without Telegram).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WebUiEvent {
    Message { message: Box<InboxMessage> },
    StatusChanged { wechat_logged_in: bool },
    Contacts,
    WechatAuth,
}

pub struct WebUiState {
    pub store: Arc<dyn BridgeStore>,
    pub wx: Arc<WechatPadClient>,
    pub auth_token: Option<String>,
    pub mcp_write_token: Option<String>,
    pub mcp_read_token: Option<String>,
    pub static_dir: Option<PathBuf>,
    pub events_tx: broadcast::Sender<WebUiEvent>,
    pub telegram: Option<Arc<dyn TelegramBridgePort>>,
    pub wechat_auth: std::sync::RwLock<Option<Arc<dyn WechatAuthPort>>>,
    pub automation: Arc<AutomationEngine>,
    pub media: MediaConverter,
    config_write: tokio::sync::Mutex<()>,
    pub automation_mutation: tokio::sync::Mutex<()>,
    pub started_at: String,
    pub restart_required: std::sync::atomic::AtomicBool,
    pub startup_env: RwLock<Option<BTreeMap<String, String>>>,
    pub sse_active: std::sync::atomic::AtomicUsize,
    /// Live WeChat connection state: `0` = unknown/standalone, `1` = offline, `2` = online.
    pub wechat_online_state: std::sync::atomic::AtomicU8,
    pub auth_failures: std::sync::Mutex<HashMap<String, Vec<i64>>>,
    pub ai_busy: tokio::sync::Mutex<()>,
    pub avatar_urls: RwLock<HashMap<String, String>>,
    pub avatar_bytes: RwLock<HashMap<String, (Vec<u8>, String)>>,
    /// Keyed by confirmation token -> `(msg_id, account_wxid, expires_at)` so concurrent tabs never overwrite.
    pub red_packet_confirmations: RwLock<HashMap<String, (i64, String, i64)>>,
    /// Mini App sessions expire after one hour and are bound to the issuing owner.
    pub mini_app_sessions: std::sync::RwLock<HashMap<String, (i64, Option<i64>)>>,
    pub(crate) emoji_probe: tokio::sync::Mutex<Option<(i64, Option<bool>)>>,
    pub(crate) thumbnail_locks: tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub(crate) revoke_in_flight: tokio::sync::Mutex<std::collections::HashSet<i64>>,
    pub(crate) h5_sessions:
        std::sync::RwLock<HashMap<String, Arc<v6_api::h5_sandbox::H5SandboxSession>>>,
}

impl WebUiState {
    pub fn new(
        store: Arc<dyn BridgeStore>,
        wx: Arc<WechatPadClient>,
        auth_token: Option<String>,
        static_dir: Option<PathBuf>,
        telegram: Option<Arc<dyn TelegramBridgePort>>,
    ) -> Arc<Self> {
        Self::with_mcp_tokens(
            store,
            wx,
            auth_token,
            std::env::var("MCP_TOKEN").ok(),
            std::env::var("MCP_READ_TOKEN").ok(),
            static_dir,
            telegram,
        )
    }

    pub fn with_mcp_tokens(
        store: Arc<dyn BridgeStore>,
        wx: Arc<WechatPadClient>,
        auth_token: Option<String>,
        mcp_write_token: Option<String>,
        mcp_read_token: Option<String>,
        static_dir: Option<PathBuf>,
        telegram: Option<Arc<dyn TelegramBridgePort>>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(256);
        let ffmpeg_bin = ["FFMPEG_BIN", "FFMPEG_PATH"]
            .into_iter()
            .find_map(|k| std::env::var(k).ok().filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| "ffmpeg".into());
        Arc::new(Self {
            store,
            wx,
            auth_token: auth_token.filter(|t| !t.trim().is_empty()),
            mcp_write_token: mcp_write_token.filter(|t| !t.trim().is_empty()),
            mcp_read_token: mcp_read_token.filter(|t| !t.trim().is_empty()),
            static_dir: static_dir.filter(|p| p.is_dir()),
            events_tx,
            telegram,
            wechat_auth: std::sync::RwLock::new(None),
            automation: Arc::new(AutomationEngine::default()),
            media: MediaConverter::new(
                ffmpeg_bin,
                "silk_v3_decoder".into(),
                "silk_v3_encoder".into(),
            ),
            config_write: tokio::sync::Mutex::new(()),
            automation_mutation: tokio::sync::Mutex::new(()),
            started_at: chrono::Utc::now().to_rfc3339(),
            restart_required: std::sync::atomic::AtomicBool::new(false),
            startup_env: RwLock::new(None),
            sse_active: std::sync::atomic::AtomicUsize::new(0),
            wechat_online_state: std::sync::atomic::AtomicU8::new(0),
            auth_failures: std::sync::Mutex::new(HashMap::new()),
            ai_busy: tokio::sync::Mutex::new(()),
            avatar_urls: RwLock::new(HashMap::new()),
            avatar_bytes: RwLock::new(HashMap::new()),
            red_packet_confirmations: RwLock::new(HashMap::new()),
            mini_app_sessions: std::sync::RwLock::new(HashMap::new()),
            emoji_probe: tokio::sync::Mutex::new(None),
            thumbnail_locks: tokio::sync::Mutex::new(HashMap::new()),
            revoke_in_flight: tokio::sync::Mutex::new(std::collections::HashSet::new()),
            h5_sessions: std::sync::RwLock::new(HashMap::new()),
        })
    }

    pub fn set_wechat_auth(&self, port: Arc<dyn WechatAuthPort>) {
        if let Ok(mut guard) = self.wechat_auth.write() {
            *guard = Some(port);
        }
    }

    pub fn wechat_auth(&self) -> Option<Arc<dyn WechatAuthPort>> {
        self.wechat_auth.read().ok().and_then(|g| g.clone())
    }

    pub async fn cache_avatar_url(&self, wxid: String, url: String) {
        if url.trim().is_empty() {
            return;
        }
        let mut map = self.avatar_urls.write().await;
        if map.len() >= 2048 && !map.contains_key(&wxid) {
            map.clear();
        }
        map.insert(wxid, url);
    }

    pub async fn cache_avatar_urls(&self, entries: impl IntoIterator<Item = (String, String)>) {
        let mut map = self.avatar_urls.write().await;
        for (wxid, url) in entries {
            if url.trim().is_empty() {
                continue;
            }
            if map.len() >= 2048 && !map.contains_key(&wxid) {
                map.clear();
            }
            map.insert(wxid, url);
        }
    }

    pub fn issue_mini_app_session(&self) -> (String, i64) {
        let owner = self.telegram.as_ref().and_then(|tg| tg.mini_app_owner_id());
        self.issue_mini_app_session_for(owner)
    }

    pub fn issue_mini_app_session_for(&self, resolved_owner: Option<i64>) -> (String, i64) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let expires_at = now_ms + 3_600_000;
        let token = format!(
            "miniapp_{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let key = hash_token(&token);
        if let Ok(mut map) = self.mini_app_sessions.write() {
            let owner = resolved_owner.or_else(|| {
                self.telegram.as_ref().and_then(|tg| tg.mini_app_owner_id())
            });
            map.retain(|_, (exp, id)| *exp > now_ms && *id == owner);
            while map.len() >= 128 {
                if let Some(oldest) = map.iter().min_by_key(|(_, v)| v.0).map(|(k, _)| k.clone()) {
                    map.remove(&oldest);
                } else {
                    break;
                }
            }
            map.insert(key, (expires_at, owner));
        }
        (token, expires_at)
    }

    pub fn verify_mini_app_session(&self, token: &str) -> bool {
        if !token.starts_with("miniapp_") || token.len() != 72 {
            return false;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let key = hash_token(token);
        let live_owner = self
            .telegram
            .as_ref()
            .and_then(|tg| tg.mini_app_owner_id())
            .filter(|&id| id > 0);
        let verdict = if let Ok(map) = self.mini_app_sessions.read() {
            match map.get(&key) {
                Some(&(exp, owner)) if exp > now_ms => {
                    let owner_ok = match (&self.telegram, live_owner) {
                        (Some(_), Some(live)) => owner == Some(live),
                        (Some(_), None) => false,
                        (None, _) => owner.is_none(),
                    };
                    Some(owner_ok)
                }
                Some(_) => Some(false),
                None => None,
            }
        } else {
            None
        };
        if verdict == Some(false) {
            if let Ok(mut map) = self.mini_app_sessions.write() {
                map.remove(&key);
            }
            return false;
        }
        verdict == Some(true)
    }

    pub fn revoke_mini_app_session(&self, token: &str) {
        let key = hash_token(token);
        if let Ok(mut map) = self.mini_app_sessions.write() {
            map.remove(&key);
        }
    }

    pub fn mode(&self) -> &'static str {
        if self.telegram.is_some() {
            "coexist"
        } else {
            "standalone"
        }
    }

    pub fn is_wechat_online(&self, session_present: bool) -> bool {
        match self
            .wechat_online_state
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            2 => true,
            1 => false,
            _ => session_present,
        }
    }

    pub async fn require_live_wechat_session(&self) -> Result<bridge_core::AccountSession, Response> {
        match self.store.get_session().await {
            Ok(Some(s)) if self.is_wechat_online(true) => Ok(s),
            Ok(Some(s)) if !s.wxid.trim().is_empty() => {
                // If `wechat_online_state` was transiently marked offline (e.g. during startup or
                // brief Pad restart) and user did not explicitly sign out, probe live Pad health!
                let signed_out = self
                    .store
                    .get_kv("wx-signed-out")
                    .await
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("1");
                if !signed_out {
                    let mut alive = self.wx.heartbeat_alive(&s.wxid).await.unwrap_or(false);
                    if !alive
                        && let Ok(reauth) = self.wx.twice_auto_auth(&s.wxid).await
                        && reauth.code == 0
                        && reauth.success
                    {
                        alive = self.wx.heartbeat_alive(&s.wxid).await.unwrap_or(true);
                    }
                    if alive {
                        self.publish_event(WebUiEvent::StatusChanged {
                            wechat_logged_in: true,
                        });
                        return Ok(s);
                    }
                }
                Err((
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({ "error": "wechatOffline" })),
                )
                    .into_response())
            }
            Ok(_) => Err((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "wechatOffline" })),
            )
                .into_response()),
            Err(e) => Err(internal_err(e)),
        }
    }

    pub fn publish_event(&self, event: WebUiEvent) {
        if let WebUiEvent::StatusChanged { wechat_logged_in } = &event {
            self.wechat_online_state.store(
                if *wechat_logged_in { 2 } else { 1 },
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        let _ = self.events_tx.send(event);
    }

    /// Hydrates the shared `AutomationEngine` from `app_settings["automations"]` or
    /// auto-migrates legacy `v6` `storage/automations.json` on first startup.
    pub async fn hydrate_automation(&self) {
        let already = self.automation.snapshot();
        if !already.scripts.is_empty() || !already.rules.is_empty() || !already.claims.is_empty() {
            return;
        }
        let db_raw = match self.store.get_app_setting("automations").await {
            Ok(Some(s)) if !s.trim().is_empty() => Some(s),
            _ => self
                .store
                .get_app_setting("automation-state-v6")
                .await
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
        };
        let storage_root = std::env::var_os("STORAGE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("storage"));
        let legacy_path = storage_root.join("automations.json");
        match self
            .automation
            .hydrate_from_db_or_file(db_raw.as_deref(), &legacy_path)
        {
            Ok(Some(migrated_json)) => {
                if let Err(err) = self
                    .store
                    .set_app_setting("automations", &migrated_json)
                    .await
                {
                    tracing::warn!(%err, "failed to persist migrated automations.json to DB");
                } else {
                    let snap = self.automation.snapshot();
                    info!(
                        scripts = snap.scripts.len(),
                        rules = snap.rules.len(),
                        claims = snap.claims.len(),
                        runs = snap.runs.len(),
                        "migrated legacy storage/automations.json into database"
                    );
                }
            }
            Ok(None) => {
                let snap = self.automation.snapshot();
                if !snap.scripts.is_empty() || !snap.rules.is_empty() {
                    debug!(
                        scripts = snap.scripts.len(),
                        rules = snap.rules.len(),
                        claims = snap.claims.len(),
                        "hydrated automation engine from database"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(%err, "failed to hydrate automation state");
            }
        }
    }
}

/// Builds the decoupled WebUI `axum::Router`. Can be mounted inside `bridge-app` (coexist mode)
/// or served directly by the standalone `wechat-webui` binary (zero Telegram dependency).
/// Resolves the WebUI bearer token from explicit config/env, falling back to the legacy v6
/// `app_settings` (`webui-token`) entry when present.
pub async fn resolve_auth_token(
    explicit: Option<String>,
    store: &dyn BridgeStore,
) -> Option<String> {
    let candidate = match explicit.filter(|s| !s.trim().is_empty()) {
        Some(token) => token,
        None => {
            let nonce = uuid::Uuid::new_v4().simple().to_string();
            match store.get_or_create_app_setting("webui-token", &nonce).await {
                Ok(token) => token,
                Err(err) => {
                    warn!(%err, "WebUI token unavailable; protected routes disabled");
                    return None;
                }
            }
        }
    };
    if candidate.trim().len() < 16 {
        warn!("WEBUI_TOKEN must contain at least 16 characters; protected routes disabled");
        return None;
    }
    Some(candidate)
}

/// Resolves MCP `(write_token, read_token)` from env vars, falling back to `app_settings`
/// (`mcp-token` and `mcp-read-token`) so legacy `v6` MCP clients keep working seamlessly.
pub async fn resolve_mcp_tokens(store: &dyn BridgeStore) -> (Option<String>, Option<String>) {
    if let Ok(data) = bridge_mcp::McpSettings::read(store).await {
        let effective = data.effective();
        if effective.enabled && effective.valid_credentials() {
            return (
                (!effective.write.is_empty()).then_some(effective.write),
                (!effective.read.is_empty()).then_some(effective.read),
            );
        }
    }
    (None, None)
}

pub fn build_router(state: Arc<WebUiState>) -> Router {
    let auth_state = Arc::clone(&state);
    let api = Router::new()
        .route("/health", get(handle_health))
        .route("/status", get(handle_status))
        .route("/conversations", get(handle_list_conversations))
        .route(
            "/conversations/{wxid}/messages",
            get(handle_list_messages).post(handle_send_message),
        )
        .route("/contacts", get(v6_api::handle_v6_contacts))
        .route("/rooms", get(handle_list_rooms))
        .route("/rooms/{wxid}/members", get(handle_list_room_members))
        .route("/settings", get(handle_list_settings))
        .route("/bot-config", get(handle_get_bot_config))
        .route(
            "/blacklist",
            get(handle_list_blacklist).post(handle_upsert_blacklist),
        )
        .route("/blacklist/{wxid}", delete(handle_delete_blacklist))
        .route("/bindings", get(handle_list_bindings))
        .route("/events", get(handle_sse_events))
        .merge(v6_api::v6_compat_routes())
        .layer(axum::middleware::from_fn(
            move |req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next| {
                let auth_state = Arc::clone(&auth_state);
                async move {
                    let path = req.uri().path();
                    let skip = matches!(path, "/health" | "/api/health" | "/auth/telegram" | "/api/auth/telegram")
                        || path.starts_with("/open/")
                        || path.starts_with("/api/open/")
                        || path.starts_with("/webhooks/")
                        || path.starts_with("/api/webhooks/")
                        || path.starts_with("/h5/s/")
                        || path.starts_with("/api/h5/s/");
                    if !skip {
                        let peer_key = req
                            .extensions()
                            .get::<ConnectInfo<SocketAddr>>()
                            .map(|ci| ci.0.ip().to_string())
                            .unwrap_or_else(|| "unknown".to_string());
                        if let Err(resp) = check_auth_with_peer(&auth_state, req.headers(), &peer_key) {
                            return resp;
                        }
                    }
                    next.run(req).await
                }
            },
        ));

    let mcp_state = McpState::with_center(
        Arc::clone(&state.store),
        Arc::clone(&state.wx),
        state.mcp_write_token.clone(),
        state.mcp_read_token.clone(),
        Some(Arc::new(v6_api::Center(state.clone()))),
    );

    let csp_store = Arc::clone(&state.store);

    Router::new()
        .nest("/api", api)
        .fallback(get(handle_static_fallback))
        .with_state(state)
        .merge(build_mcp_router(mcp_state))
        .layer(axum::middleware::from_fn(
            move |req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next| {
                let csp_store = Arc::clone(&csp_store);
                async move {
                    let is_h5_sandbox = req.uri().path().starts_with("/api/h5/s/");
                    let mut resp = next.run(req).await;
                    if is_h5_sandbox {
                        resp.headers_mut().insert(
                            axum::http::header::CONTENT_SECURITY_POLICY,
                            HeaderValue::from_static("frame-ancestors 'self'"),
                        );
                        resp.headers_mut().insert(
                            axum::http::header::REFERRER_POLICY,
                            HeaderValue::from_static("no-referrer"),
                        );
                        if !resp.headers().contains_key(axum::http::header::CACHE_CONTROL) {
                            resp.headers_mut().insert(
                                axum::http::header::CACHE_CONTROL,
                                HeaderValue::from_static("no-store"),
                            );
                        }
                        return resp;
                    }
                    // Read merged env + DB-saved `WEBUI_MINI_APP_URL` with strict https origin validation.
                    let mini_app_enabled = std::env::var("WEBUI_MINI_APP_URL")
                        .ok()
                        .and_then(|s| normalize_mini_app_url(&s))
                        .is_some()
                        || v6_setting(csp_store.as_ref(), "WEBUI_MINI_APP_URL")
                            .await
                            .ok()
                            .flatten()
                            .and_then(|s| normalize_mini_app_url(&s))
                            .is_some();
                    let (script_src, frame_ancestors) = if mini_app_enabled {
                        (
                            "script-src 'self' https://telegram.org",
                            "frame-ancestors https://web.telegram.org https://*.web.telegram.org",
                        )
                    } else {
                        ("script-src 'self'", "frame-ancestors 'none'")
                    };
                    let csp = format!(
                        "default-src 'self'; {script_src}; frame-src 'self' blob:; object-src 'self' blob:; worker-src 'self'; style-src 'self'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self' blob:; base-uri 'none'; form-action 'self'; {frame_ancestors}"
                    );
                    if let Ok(val) = axum::http::HeaderValue::from_str(&csp) {
                        resp.headers_mut()
                            .insert(axum::http::header::CONTENT_SECURITY_POLICY, val);
                    }
                    resp.headers_mut().insert(
                        axum::http::header::X_CONTENT_TYPE_OPTIONS,
                        HeaderValue::from_static("nosniff"),
                    );
                    resp.headers_mut().insert(
                        axum::http::header::REFERRER_POLICY,
                        HeaderValue::from_static("no-referrer"),
                    );
                    if !resp.headers().contains_key(axum::http::header::CACHE_CONTROL) {
                        resp.headers_mut().insert(
                            axum::http::header::CACHE_CONTROL,
                            HeaderValue::from_static("no-store"),
                        );
                    }
                    resp
                }
            },
        ))
}

/// Sends an outbound JSON webhook POST from an automation rule (`api.webhook.post`).
/// Allows public and self-hosted LAN endpoints while blocking non-HTTP schemes and cloud metadata IPs.
pub async fn execute_outbound_webhook(
    url: &str,
    body: &Value,
    headers: &HashMap<String, String>,
) -> bridge_automation::ActionOutcome {
    let parsed = match reqwest::Url::parse(url.trim()) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        _ => return bridge_automation::ActionOutcome::Rejected("invalidWebhookUrl".into()),
    };
    if parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("169.254.169.254") || h.eq_ignore_ascii_case("metadata.google.internal"))
    {
        return bridge_automation::ActionOutcome::Rejected("blockedWebhookHost".into());
    }
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
    {
        Ok(c) => c,
        Err(e) => return bridge_automation::ActionOutcome::Rejected(e.to_string()),
    };
    let mut req = client
        .post(parsed)
        .header(reqwest::header::USER_AGENT, "wechat2tg-automation/1.0")
        .json(body);
    for (k, v) in headers {
        let kl = k.trim().to_ascii_lowercase();
        if !kl.is_empty() && !matches!(kl.as_str(), "host" | "content-length" | "transfer-encoding") {
            req = req.header(k.trim(), v.trim());
        }
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => bridge_automation::ActionOutcome::Success,
        Ok(resp) if resp.status().as_u16() == 408 || resp.status().as_u16() == 429 || resp.status().is_server_error() => {
            bridge_automation::ActionOutcome::Unknown
        }
        Ok(resp) => bridge_automation::ActionOutcome::Rejected(format!("HTTP {}", resp.status().as_u16())),
        Err(_) => bridge_automation::ActionOutcome::Unknown,
    }
}

/// Binds and serves the WebUI HTTP server until shutdown.
pub async fn serve(bind_addr: SocketAddr, state: Arc<WebUiState>) -> Result<()> {
    state.hydrate_automation().await;
    let mode = state.mode();
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    info!(%bind_addr, mode, "WebUI HTTP server listening");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

// -----------------------------------------------------------------------------
// Auth helper (constant-time token check; /api/health remains public)
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct AuthQuery {
    #[allow(dead_code)]
    token: Option<String>,
}

pub(crate) fn check_origin(headers: &HeaderMap) -> Result<(), Response> {
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let Some(host) = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err((StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" }))).into_response());
        };
        if !origin.eq_ignore_ascii_case(&format!("https://{host}"))
            && !origin.eq_ignore_ascii_case(&format!("http://{host}"))
        {
            return Err((StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" }))).into_response());
        }
    }
    Ok(())
}

/// Records an auth failure for `peer_key` and returns `429 rateLimited` if the peer has
/// already reached 20 failed attempts within the last 60s (`v6:server.ts`).
/// Only called on FAILED auth so unauthenticated spam never locks out valid callers.
pub(crate) fn check_auth_rate_limited(state: &WebUiState, peer_key: &str) -> Option<Response> {
    let now_s = chrono::Utc::now().timestamp();
    if let Ok(mut buckets) = state.auth_failures.lock() {
        buckets.retain(|_, v| {
            v.retain(|t| *t >= now_s - 60);
            !v.is_empty()
        });
        if buckets.get(peer_key).map(Vec::len).unwrap_or(0) >= 20 {
            return Some(
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({ "error": "rateLimited" })),
                )
                    .into_response(),
            );
        }
    }
    None
}

pub(crate) fn record_auth_failure_or_limit(state: &WebUiState, peer_key: &str) -> Option<Response> {
    let now_s = chrono::Utc::now().timestamp();
    if let Ok(mut buckets) = state.auth_failures.lock() {
        buckets.retain(|_, v| {
            v.retain(|t| *t >= now_s - 60);
            !v.is_empty()
        });
        let count = buckets.get(peer_key).map(Vec::len).unwrap_or(0);
        if count >= 20 {
            return Some(
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({ "error": "rateLimited" })),
                )
                    .into_response(),
            );
        }
        if buckets.len() >= 1024
            && !buckets.contains_key(peer_key)
            && let Some(oldest) = buckets.keys().next().cloned()
        {
            buckets.remove(&oldest);
        }
        buckets.entry(peer_key.to_string()).or_default().push(now_s);
    }
    None
}

pub(crate) fn check_auth_silent(
    state: &WebUiState,
    headers: &HeaderMap,
    _query_token: Option<&str>,
) -> bool {
    let Some(expected) = state.auth_token.as_deref() else {
        return false;
    };
    let candidate = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.strip_prefix("Bearer ")
                .or_else(|| s.strip_prefix("bearer "))
        })
        .or_else(|| headers.get("x-webui-token").and_then(|v| v.to_str().ok()));
    candidate.is_some_and(|c| {
        constant_time_eq(c.as_bytes(), expected.as_bytes()) || state.verify_mini_app_session(c)
    })
}

pub(crate) fn check_auth_with_peer(
    state: &WebUiState,
    headers: &HeaderMap,
    peer_key: &str,
) -> Result<(), Response> {
    let Some(expected) = state.auth_token.as_deref() else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"authUnavailable"})),
        )
            .into_response());
    };
    check_origin(headers)?;
    let candidate = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.strip_prefix("Bearer ")
                .or_else(|| s.strip_prefix("bearer "))
        })
        .or_else(|| headers.get("x-webui-token").and_then(|v| v.to_str().ok()));

    if candidate.is_some_and(|c| {
        constant_time_eq(c.as_bytes(), expected.as_bytes()) || state.verify_mini_app_session(c)
    }) {
        Ok(())
    } else {
        if let Some(limit_resp) = record_auth_failure_or_limit(state, peer_key) {
            return Err(limit_resp);
        }
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response())
    }
}

pub(crate) fn check_auth(
    state: &WebUiState,
    headers: &HeaderMap,
    _query_token: Option<&str>,
) -> Result<(), Response> {
    check_auth_with_peer(state, headers, "unknown")
}

fn hash_token(token: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

pub(crate) fn automations_mirror_path() -> PathBuf {
    std::env::var_os("STORAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("storage"))
        .join("automations.json")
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

pub(crate) fn internal_err(err: anyhow::Error) -> Response {
    warn!(%err, "WebUI handler error");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": err.to_string() })),
    )
        .into_response()
}

// -----------------------------------------------------------------------------
// Handlers
// -----------------------------------------------------------------------------

async fn handle_health(State(state): State<Arc<WebUiState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "mode": state.mode(),
        "telegram_enabled": state.telegram.is_some(),
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn handle_status(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let session = match state.store.get_session().await {
        Ok(s) => s,
        Err(e) => return internal_err(e),
    };
    let telegram = match &state.telegram {
        Some(port) => port.status().await,
        None => TelegramBridgeStatus {
            enabled: false,
            bot_id: None,
            bot_username: None,
            user_mtproto_authorized: false,
            bot_mtproto_ready: false,
            bound_count: 0,
        },
    };
    let conversations = state
        .store
        .list_inbox_conversations(None, 1)
        .await
        .map(|v| !v.is_empty())
        .unwrap_or(false);

    Json(json!({
        "mode": state.mode(),
        "telegram_enabled": telegram.enabled,
        "wechat": {
            "logged_in": session.is_some(),
            "wxid": session.as_ref().map(|s| &s.wxid),
            "nickname": session.as_ref().map(|s| &s.nickname),
            "device_type": session.as_ref().map(|s| &s.device_type),
        },
        "telegram": telegram,
        "has_inbox_history": conversations,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    q: Option<String>,
    limit: Option<i64>,
    token: Option<String>,
}

async fn handle_list_conversations(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    match state
        .store
        .list_inbox_conversations(q.q.as_deref(), limit)
        .await
    {
        Ok(items) => Json(json!({ "conversations": items })).into_response(),
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct MessagesQuery {
    before_id: Option<i64>,
    limit: Option<i64>,
    token: Option<String>,
}

async fn handle_list_messages(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(wxid): AxumPath<String>,
    Query(q): Query<MessagesQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    match state
        .store
        .list_inbox_messages(&wxid, q.before_id, limit)
        .await
    {
        Ok(messages) => Json(json!({ "wxid": wxid, "messages": messages })).into_response(),
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct SendMessageRequest {
    text: String,
    #[serde(default)]
    at_wxids: String,
    #[serde(rename = "requestId", alias = "request_id")]
    request_id: Option<String>,
}

async fn handle_send_message(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(wxid): AxumPath<String>,
    Query(auth): Query<AuthQuery>,
    Json(body): Json<SendMessageRequest>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    v6_api::legacy_send(&state, wxid, body.text, body.at_wxids, body.request_id).await
}

async fn handle_list_rooms(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    match state.store.list_rooms(q.q.as_deref(), limit).await {
        Ok(rooms) => Json(json!({ "rooms": rooms })).into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_list_room_members(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(wxid): AxumPath<String>,
    Query(auth): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    match state.store.list_room_members(&wxid).await {
        Ok(members) => Json(json!({ "wxid": wxid, "members": members })).into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_list_settings(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    match state.store.list_app_settings().await {
        Ok(pairs) => {
            let map: BTreeMap<String, String> =
                pairs.into_iter().filter(|(k, _)| !is_secret(k)).collect();
            Json(json!({ "settings": map })).into_response()
        }
        Err(e) => internal_err(e),
    }
}

fn is_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    if matches!(
        key.as_str(),
        "environment"
            | "mcp"
            | "automations"
            | "mcp-enabled"
            | "mcp-endpoint"
            | "mcp-script-path"
            | "mcp-revision"
            | "telegram-display-policy"
            | "telegram-display-v1"
    ) || key.starts_with("telegram-display:")
        || key.starts_with("official-menu:")
        || key.starts_with("official-service-type:")
    {
        return true;
    }
    [
        "token",
        "api-key",
        "api_key",
        "secret",
        "password",
        "credential",
    ]
    .iter()
    .any(|k| key.contains(k))
}

async fn handle_get_bot_config(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    match state.store.get_v6_bot_config().await {
        Ok(cfg) => Json(json!({
            "telegram_enabled": state.telegram.is_some(),
            "config": cfg.unwrap_or_default(),
        }))
        .into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_list_blacklist(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    // Mirror any disabled bindings into blacklist (matching `v6:BlacklistService.syncFromMutedBindings`).
    if let (Ok(bindings), Ok(existing)) = (
        state.store.list_bindings().await,
        state.store.list_blacklist().await,
    ) {
        let have: std::collections::HashSet<String> =
            existing.into_iter().map(|e| e.wxid).collect();
        let now = Utc::now().timestamp_millis();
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
        for b in bindings.into_iter().filter(|b| !b.enabled) {
            if !have.contains(&b.wxid) {
                let is_official = if b.is_room {
                    false
                } else if b.wxid == "app"
                    || b.wxid.starts_with("gh_")
                    || b.wxid.ends_with("@app")
                    || official_hints.contains(&b.wxid)
                {
                    true
                } else if !b.wxid.ends_with("@openim") {
                    state
                        .store
                        .get_contact(&b.wxid)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
                        == Some(true)
                } else {
                    false
                };
                let kind: i32 = if b.is_room {
                    1
                } else if is_official {
                    2
                } else {
                    0
                };
                let _ = state
                    .store
                    .upsert_blacklist(&BlacklistEntry {
                        wxid: b.wxid,
                        name: b.title,
                        kind,
                        note: String::new(),
                        source: "group".into(),
                        created_at: now,
                        updated_at: now,
                    })
                    .await;
            }
        }
    }
    match state.store.list_blacklist().await {
        Ok(items) => Json(json!({ "blacklist": items })).into_response(),
        Err(e) => internal_err(e),
    }
}

async fn handle_upsert_blacklist(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<AuthQuery>,
    Json(mut entry): Json<BlacklistEntry>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let now = Utc::now().timestamp_millis();
    if entry.created_at == 0 {
        entry.created_at = now;
    }
    entry.updated_at = now;
    match state.store.upsert_blacklist(&entry).await {
        Ok(()) => {
            if let Ok(Some(mut b)) = state.store.get_binding_by_wxid(&entry.wxid).await
                && b.enabled
            {
                b.enabled = false;
                b.updated_at = Utc::now().timestamp();
                let _ = state.store.update_binding(&b).await;
            }
            Json(json!({ "ok": true, "entry": entry })).into_response()
        }
        Err(e) => internal_err(e),
    }
}

async fn handle_delete_blacklist(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(wxid): AxumPath<String>,
    Query(auth): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    match state.store.delete_blacklist(&wxid).await {
        Ok(deleted) => {
            if let Ok(Some(mut b)) = state.store.get_binding_by_wxid(&wxid).await
                && !b.enabled
            {
                b.enabled = true;
                b.updated_at = Utc::now().timestamp();
                let _ = state.store.update_binding(&b).await;
            }
            Json(json!({ "ok": true, "deleted": deleted })).into_response()
        }
        Err(e) => internal_err(e),
    }
}

async fn handle_list_bindings(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    match state.store.list_bindings().await {
        Ok(bindings) => Json(json!({
            "telegram_enabled": state.telegram.is_some(),
            "bindings": bindings,
        }))
        .into_response(),
        Err(e) => internal_err(e),
    }
}

pub(crate) async fn handle_sse_events(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<AuthQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let prev = state
        .sse_active
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if prev >= 32 {
        state
            .sse_active
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        let mut resp = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "streamLimit" })),
        )
            .into_response();
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        return resp;
    }
    let rx = state.events_tx.subscribe();
    let stream = async_stream_from_broadcast(rx, state, headers);
    let mut resp = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(15)))
        .into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-store, no-transform"),
    );
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

fn async_stream_from_broadcast(
    rx: broadcast::Receiver<WebUiEvent>,
    state: Arc<WebUiState>,
    headers: HeaderMap,
) -> impl futures_core::Stream<Item = Result<Event, Infallible>> {
    struct BroadcastStream {
        rx: broadcast::Receiver<WebUiEvent>,
    }

    // Simple unfold-free channel adapter using tokio mpsc for zero extra crate deps.
    let (tx, mpsc_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(32);
    let mut bcast = BroadcastStream { rx };
    tokio::spawn(async move {
        struct SseDropGuard(Arc<WebUiState>);
        impl Drop for SseDropGuard {
            fn drop(&mut self) {
                self.0
                    .sse_active
                    .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let _guard = SseDropGuard(state.clone());
        // Emit the initial `ready` frame expected by v6 `message-events.ts`.
        if tx
            .send(Ok(Event::default().event("ready").data("{}")))
            .await
            .is_err()
        {
            return;
        }
        // Coalesce bursts over 150ms per `(type, wxId)` merging up to 100 message IDs (`v6:message-events.ts`).
        let mut pending_msgs: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        let mut pending_status = false;
        let mut pending_contacts = false;
        let mut pending_wechat_auth = false;
        let mut flush_deadline: Option<tokio::time::Instant> = None;

        async fn flush_pending(
            tx: &tokio::sync::mpsc::Sender<Result<Event, Infallible>>,
            pending_msgs: &mut BTreeMap<String, Vec<i64>>,
            pending_status: &mut bool,
            pending_contacts: &mut bool,
            pending_wechat_auth: &mut bool,
        ) -> bool {
            let msgs = std::mem::take(pending_msgs);
            for (wx_id, ids) in msgs {
                if let Ok(payload) = serde_json::to_string(&json!({
                    "type": "messages",
                    "wxId": wx_id,
                    "ids": ids,
                })) && tx
                    .send(Ok(Event::default().event("change").data(payload)))
                    .await
                    .is_err()
                {
                    return false;
                }
            }
            if std::mem::take(pending_status)
                && let Ok(payload) = serde_json::to_string(&json!({ "type": "status" }))
                && tx
                    .send(Ok(Event::default().event("change").data(payload)))
                    .await
                    .is_err()
            {
                return false;
            }
            if std::mem::take(pending_contacts)
                && let Ok(payload) = serde_json::to_string(&json!({ "type": "contacts" }))
                && tx
                    .send(Ok(Event::default().event("change").data(payload)))
                    .await
                    .is_err()
            {
                return false;
            }
            if std::mem::take(pending_wechat_auth)
                && let Ok(payload) = serde_json::to_string(&json!({ "type": "wechat_auth" }))
                && tx
                    .send(Ok(Event::default().event("change").data(payload)))
                    .await
                    .is_err()
            {
                return false;
            }
            true
        }

        loop {
            let sleep_dur = match flush_deadline {
                Some(dl) => dl.saturating_duration_since(tokio::time::Instant::now()),
                None => std::time::Duration::from_secs(15),
            };
            let event = tokio::select! {
                _ = tx.closed() => break,
                _ = tokio::time::sleep(sleep_dur) => None,
                changed = bcast.rx.recv() => Some(changed),
            };
            if !check_auth_silent(&state, &headers, None) {
                let _ = tx
                    .send(Ok(Event::default().event("auth-expired").data("{}")))
                    .await;
                break;
            }
            match event {
                None => {
                    if flush_deadline.take().is_some()
                        && !flush_pending(
                            &tx,
                            &mut pending_msgs,
                            &mut pending_status,
                            &mut pending_contacts,
                            &mut pending_wechat_auth,
                        )
                        .await
                    {
                        break;
                    }
                }
                Some(Ok(ev)) => {
                    let mut force_flush = false;
                    match ev {
                        WebUiEvent::Message { message } => {
                            let ids = pending_msgs.entry(message.wxid).or_default();
                            if !ids.contains(&message.id) {
                                ids.push(message.id);
                            }
                            if ids.len() >= 100 {
                                force_flush = true;
                            }
                        }
                        WebUiEvent::StatusChanged { .. } => {
                            pending_status = true;
                            force_flush = true;
                        }
                        WebUiEvent::Contacts => {
                            pending_contacts = true;
                        }
                        WebUiEvent::WechatAuth => {
                            pending_wechat_auth = true;
                            force_flush = true;
                        }
                    }
                    if force_flush {
                        flush_deadline = None;
                        if !flush_pending(
                            &tx,
                            &mut pending_msgs,
                            &mut pending_status,
                            &mut pending_contacts,
                            &mut pending_wechat_auth,
                        )
                        .await
                        {
                            break;
                        }
                    } else if flush_deadline.is_none() {
                        flush_deadline =
                            Some(tokio::time::Instant::now() + std::time::Duration::from_millis(150));
                    }
                }
                Some(Err(broadcast::error::RecvError::Lagged(_))) => {
                    // Opening a fresh stream triggers the client's catch-up refresh.
                    break;
                }
                Some(Err(broadcast::error::RecvError::Closed)) => break,
            }
        }
    });

    struct MpscStream(tokio::sync::mpsc::Receiver<Result<Event, Infallible>>);
    impl futures_core::Stream for MpscStream {
        type Item = Result<Event, Infallible>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            self.0.poll_recv(cx)
        }
    }
    MpscStream(mpsc_rx)
}

async fn handle_static_fallback(
    State(state): State<Arc<WebUiState>>,
    uri: axum::http::Uri,
) -> Response {
    // NEVER return index.html for unknown /api/* or /mcp/* routes (prevents HTML-as-JSON / unguarded MCP fallback).
    if uri.path().starts_with("/api/")
        || uri.path() == "/api"
        || uri.path().starts_with("/mcp/")
        || uri.path() == "/mcp"
    {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "notFound" }))).into_response();
    }
    let Some(root) = state.static_dir.as_deref() else {
        return (
            StatusCode::OK,
            Json(json!({
                "service": "wechat-webui",
                "mode": state.mode(),
                "telegram_enabled": state.telegram.is_some(),
                "api": "/api/health",
            })),
        )
            .into_response();
    };

    let rel = uri.path().trim_start_matches('/');
    // Compatibility alias: legacy telegram_html messages reference /assets/wechat-emoji/*
    let mapped_rel = rel
        .strip_prefix("assets/wechat-emoji/")
        .map(|f| format!("emoji/{f}"));
    let rel_path = mapped_rel.as_deref().unwrap_or(rel);
    let mut candidate = root.to_path_buf();
    if !rel_path.is_empty() {
        for comp in Path::new(rel_path).components() {
            match comp {
                Component::Normal(part) => candidate.push(part),
                _ => {
                    return (StatusCode::BAD_REQUEST, "invalid path").into_response();
                }
            }
        }
    }
    // Preserve v6's explicitly mounted static verification files only.
    if matches!(
        rel,
        "subhd-verify.html" | "subhd-verify.js" | "subhd-verify.css"
    ) {
        let legacy = Path::new("/app/dist/webui/public").join(rel);
        if legacy.is_file() {
            candidate = legacy;
        } else if !candidate.is_file() {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    let is_asset_request = !rel_path.is_empty()
        && (rel_path == "sw.js"
            || rel_path.starts_with("assets/")
            || rel_path.starts_with("emoji/")
            || rel_path.starts_with("icons/")
            || Path::new(rel_path)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| !ext.eq_ignore_ascii_case("html")));
    let file_path = if candidate.is_file() {
        candidate
    } else if is_asset_request {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    } else {
        root.join("index.html")
    };
    match tokio::fs::read(&file_path).await {
        Ok(bytes) => {
            let mime = guess_static_mime(&file_path);
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            if rel_path == "sw.js" {
                resp.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("no-cache, no-store, must-revalidate"),
                );
            } else if rel_path.starts_with("emoji/") || rel_path.starts_with("assets/") {
                resp.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("public, max-age=31536000, immutable"),
                );
            }
            resp
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

fn guess_static_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bridge_storage::sqlite::SqliteStore;

    pub(super) struct MockTgPort;

    #[async_trait]
    impl TelegramBridgePort for MockTgPort {
        async fn status(&self) -> TelegramBridgeStatus {
            TelegramBridgeStatus {
                enabled: true,
                bot_id: Some(6881469187),
                bot_username: Some("wx2tg_leat_bot".into()),
                user_mtproto_authorized: true,
                bot_mtproto_ready: true,
                bound_count: 107,
            }
        }
    }

    #[tokio::test]
    async fn standalone_webui_serves_api_without_telegram_and_enforces_token() -> Result<()> {
        let store: Arc<dyn BridgeStore> = Arc::new(SqliteStore::connect("sqlite::memory:").await?);
        store.set_app_setting("ui_theme", "light").await?;
        let wx = Arc::new(WechatPadClient::new("http://127.0.0.1:18058/api", None)?);
        let state = WebUiState::new(store, wx, Some("secret-token".into()), None, None);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, build_router(state)).await;
        });

        let client = reqwest::Client::builder().no_proxy().build()?;
        let health: Value = client
            .get(format!("http://{addr}/api/health"))
            .send()
            .await?
            .json()
            .await?;
        assert_eq!(health["mode"], "standalone");
        assert_eq!(health["telegram_enabled"], false);

        // Protected route rejects missing token
        let unauth = client
            .get(format!("http://{addr}/api/status"))
            .send()
            .await?;
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Authorized request succeeds with zero Telegram dependency
        let status: Value = client
            .get(format!("http://{addr}/api/status"))
            .bearer_auth("secret-token")
            .send()
            .await?
            .json()
            .await?;
        assert_eq!(status["mode"], "standalone");
        assert_eq!(status["telegram"]["enabled"], false);

        let settings: Value = client
            .get(format!("http://{addr}/api/settings"))
            .bearer_auth("secret-token")
            .send()
            .await?
            .json()
            .await?;
        assert_eq!(settings["settings"]["ui_theme"], "light");
        Ok(())
    }

    #[tokio::test]
    async fn coexist_webui_reports_attached_telegram_bridge_status() -> Result<()> {
        let store: Arc<dyn BridgeStore> = Arc::new(SqliteStore::connect("sqlite::memory:").await?);
        let wx = Arc::new(WechatPadClient::new("http://127.0.0.1:18058/api", None)?);
        let state = WebUiState::new(
            store,
            wx,
            Some("test-coexist-token".into()),
            None,
            Some(Arc::new(MockTgPort)),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, build_router(state)).await;
        });

        let client = reqwest::Client::builder().no_proxy().build()?;
        let status: Value = client
            .get(format!("http://{addr}/api/status"))
            .bearer_auth("test-coexist-token")
            .send()
            .await?
            .json()
            .await?;
        assert_eq!(status["mode"], "coexist");
        assert_eq!(status["telegram_enabled"], true);
        assert_eq!(status["telegram"]["bot_id"], 6881469187i64);
        assert_eq!(status["telegram"]["bound_count"], 107);
        Ok(())
    }
}

#[cfg(test)]
mod integration_tests;
