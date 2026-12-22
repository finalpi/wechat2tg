use crate::bot_ui_emoji::{is_bot_ui_emoji_enabled, strip_bot_ui_emojis};
#[path = "album.rs"]
mod album;
#[path = "sticker_collection.rs"]
mod sticker_collection;
use crate::types::{
    BotCommand, CardMessageRef, InlineKeyboardMarkup, InlineQueryResultArticle, RichCardResult,
    TgFile, TgForumTopic, TgMessage, TgResponse, TgUpdate, TgUser,
};
use reqwest::Client;
use reqwest::multipart::{Form, Part};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::Mutex;
use tracing::warn;

mod chat_admin;
mod media;
mod messaging;
mod rich;

#[derive(Debug, Error)]
pub enum TelegramError {
    #[error("Telegram API rate limited (retry after {retry_after_sec}s): {description}")]
    RateLimited {
        retry_after_sec: u64,
        description: String,
    },
    #[error("Telegram API rejected request ({code}): {description}")]
    Api { code: i64, description: String },
    #[error("Telegram rich message unsupported ({code}): {description}")]
    RichUnsupported { code: i64, description: String },
    #[error("Telegram connection not established: {0}")]
    NotConnected(String),
    #[error("Local preparation failed: {0}")]
    Preparation(String),
    #[error("Telegram network error: {0}")]
    Transport(String),
}

impl TelegramError {
    /// Sending is not idempotent. A timeout or 5xx after a write may already
    /// have created a message, even if a retry is fine for a read operation.
    pub fn delivery_uncertain(&self) -> bool {
        matches!(
            self,
            Self::Transport(_)
                | Self::Api {
                    code: 408 | 500..=599,
                    ..
                }
        )
    }

    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::NotConnected(_)
                | Self::Preparation(_)
                | Self::Transport(_)
                | Self::Api {
                    code: 500..=599,
                    ..
                }
        )
    }

    pub fn retry_delay_secs(&self, attempt: i32) -> u64 {
        match self {
            Self::RateLimited {
                retry_after_sec, ..
            } => (*retry_after_sec).max(1),
            _ => (2u64.saturating_pow(attempt.clamp(0, 6) as u32)).min(60),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SendOptions {
    pub topic_id: Option<i64>,
    pub reply_to_message_id: Option<i64>,
    pub reply_markup: Option<InlineKeyboardMarkup>,
    /// Override link preview disabling (default `true` = disabled).
    pub disable_link_preview: Option<bool>,
    /// When `true`, message text comes from a WeChat user and must NOT have emojis stripped
    /// even when `botUiEmoji` is disabled (buttons still obey `botUiEmoji`).
    pub raw_wechat_content: bool,
    /// When set in a group chat (`chat_id < 0`), deliver as a Bot API 10.2+ ephemeral
    /// message visible only to this user (`ephemeral_message_parameters: { receiver_user_id }`).
    pub ephemeral_user_id: Option<i64>,
    /// Send silently (`disable_notification: true`) for background probes/notices.
    pub disable_notification: bool,
    /// Prevent forwarding/saving (`protect_content: true`, e.g., Moments cards).
    pub protect_content: bool,
    /// When `true` and `reply_markup` is `None`, sends `{ force_reply: true, selective: true }`.
    pub force_reply: bool,
    /// When `true`, strips Bot API 9.4 inline button `style` colors (`compatible` display mode).
    pub strip_button_styles: bool,
}

#[derive(Debug, Clone)]
pub struct RichMediaAttachment {
    pub id: String,
    pub file_name: String,
    pub bytes: Vec<u8>,
}

/// Per-chat sliding-window burst limiter (matches `v6.1.2-dev.42`):
/// - Telegram groups (`chat_id < 0`): up to 18 messages per 60.5s window, 250ms burst spacing.
/// - Private chats (`chat_id > 0`): 300ms spacing.
#[derive(Default)]
struct ChatPaceState {
    last_sent: Option<Instant>,
    group_window: VecDeque<Instant>,
}

#[path = "poll.rs"]
mod poll;
#[derive(Clone)]
pub struct TelegramClient {
    health: Arc<std::sync::Mutex<poll::PollHealth>>,
    token: String,
    api_base: String,
    http: Client,
    chat_pace: Arc<Mutex<HashMap<i64, ChatPaceState>>>,
    rich_rejected: Arc<std::sync::Mutex<HashMap<i64, Instant>>>,
    ephemeral_rejected: Arc<std::sync::Mutex<HashMap<i64, Instant>>>,
    custom_emoji_rejected: Arc<std::sync::Mutex<HashMap<i64, Instant>>>,
    custom_emoji_confirmed: Arc<std::sync::Mutex<HashMap<i64, Instant>>>,
    supergroup_emoji_cache: Arc<std::sync::Mutex<HashMap<i64, (Instant, bool)>>>,
    probe_receipts: Arc<std::sync::Mutex<HashMap<i64, i64>>>,
}

const CAPABILITY_REJECT_TTL: Duration = Duration::from_secs(6 * 3600);
const CAPABILITY_CONFIRM_TTL: Duration = Duration::from_secs(24 * 3600);

impl TelegramClient {
    pub fn new(
        token: impl Into<String>,
        api_base: Option<&str>,
        proxy_url: Option<&str>,
    ) -> Result<Self, TelegramError> {
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .pool_idle_timeout(Duration::from_secs(60));
        if let Some(p) = proxy_url.filter(|s| !s.trim().is_empty()) {
            let proxy = reqwest::Proxy::all(p.trim())
                .map_err(|e| TelegramError::Transport(redact_error(&e.to_string())))?;
            builder = builder.proxy(proxy);
        }
        let http = builder
            .build()
            .map_err(|e| TelegramError::Transport(redact_error(&e.to_string())))?;

        let base = api_base
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("https://api.telegram.org")
            .trim_end_matches('/')
            .to_string();

        Ok(Self {
            token: token.into(),
            health: Default::default(),
            api_base: base,
            http,
            chat_pace: Arc::new(Mutex::new(HashMap::new())),
            rich_rejected: Arc::new(std::sync::Mutex::new(HashMap::new())),
            ephemeral_rejected: Arc::new(std::sync::Mutex::new(HashMap::new())),
            custom_emoji_rejected: Arc::new(std::sync::Mutex::new(HashMap::new())),
            custom_emoji_confirmed: Arc::new(std::sync::Mutex::new(HashMap::new())),
            supergroup_emoji_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
            probe_receipts: Arc::new(std::sync::Mutex::new(HashMap::new())),
        })
    }

    /// Creates a non-network disabled client for standalone WebUI/MCP mode (no `BOT_TOKEN`).
    pub fn disabled() -> Self {
        Self {
            token: String::new(),
            health: Default::default(),
            api_base: "http://127.0.0.1:0".into(),
            http: Client::new(),
            chat_pace: Arc::new(Mutex::new(HashMap::new())),
            rich_rejected: Arc::new(std::sync::Mutex::new(HashMap::new())),
            ephemeral_rejected: Arc::new(std::sync::Mutex::new(HashMap::new())),
            custom_emoji_rejected: Arc::new(std::sync::Mutex::new(HashMap::new())),
            custom_emoji_confirmed: Arc::new(std::sync::Mutex::new(HashMap::new())),
            supergroup_emoji_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
            probe_receipts: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    pub fn is_enabled(&self) -> bool {
        !self.token.is_empty()
    }

    pub fn is_custom_emoji_rejected(&self, chat_id: i64) -> bool {
        if let Ok(mut map) = self.custom_emoji_rejected.lock()
            && let Some(&at) = map.get(&chat_id)
        {
            if at.elapsed() < CAPABILITY_REJECT_TTL {
                return true;
            }
            map.remove(&chat_id);
        }
        false
    }

    pub fn is_custom_emoji_confirmed(&self, chat_id: i64) -> bool {
        if let Ok(mut map) = self.custom_emoji_confirmed.lock()
            && let Some(&at) = map.get(&chat_id)
        {
            if at.elapsed() < CAPABILITY_CONFIRM_TTL {
                return true;
            }
            map.remove(&chat_id);
        }
        false
    }

    pub fn mark_custom_emoji_rejected(&self, chat_id: i64) {
        if let Ok(mut map) = self.custom_emoji_rejected.lock() {
            map.insert(chat_id, Instant::now());
        }
        if let Ok(mut map) = self.custom_emoji_confirmed.lock() {
            map.remove(&chat_id);
        }
    }

    pub fn mark_custom_emoji_confirmed(&self, chat_id: i64) {
        if let Ok(mut map) = self.custom_emoji_confirmed.lock() {
            map.insert(chat_id, Instant::now());
        }
        if let Ok(mut map) = self.custom_emoji_rejected.lock() {
            map.remove(&chat_id);
        }
    }

    /// Exports non-expired per-chat custom emoji capability states as JSON for persistence across restarts.
    pub fn export_custom_emoji_cache(&self) -> serde_json::Value {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let mut confirmed = serde_json::Map::new();
        if let Ok(map) = self.custom_emoji_confirmed.lock() {
            for (&cid, &at) in map.iter() {
                if at.elapsed() < CAPABILITY_CONFIRM_TTL {
                    let ts = now - at.elapsed().as_secs() as i64;
                    confirmed.insert(cid.to_string(), json!(ts));
                }
            }
        }
        let mut rejected = serde_json::Map::new();
        if let Ok(map) = self.custom_emoji_rejected.lock() {
            for (&cid, &at) in map.iter() {
                if at.elapsed() < CAPABILITY_REJECT_TTL {
                    let ts = now - at.elapsed().as_secs() as i64;
                    rejected.insert(cid.to_string(), json!(ts));
                }
            }
        }
        json!({ "confirmed": confirmed, "rejected": rejected })
    }

    /// Restores persisted per-chat custom emoji capability states loaded from disk/KV on startup.
    pub fn import_custom_emoji_cache(&self, val: &serde_json::Value) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        if let Some(obj) = val.get("confirmed").and_then(Value::as_object)
            && let Ok(mut map) = self.custom_emoji_confirmed.lock()
        {
            for (k, v) in obj {
                if let (Ok(cid), Some(ts)) = (k.parse::<i64>(), v.as_i64()) {
                    let age = (now - ts).max(0) as u64;
                    if age < CAPABILITY_CONFIRM_TTL.as_secs()
                        && let Some(inst) = Instant::now().checked_sub(Duration::from_secs(age))
                    {
                        map.insert(cid, inst);
                    }
                }
            }
        }
        if let Some(obj) = val.get("rejected").and_then(Value::as_object)
            && let Ok(mut map) = self.custom_emoji_rejected.lock()
        {
            for (k, v) in obj {
                if let (Ok(cid), Some(ts)) = (k.parse::<i64>(), v.as_i64()) {
                    let age = (now - ts).max(0) as u64;
                    if age < CAPABILITY_REJECT_TTL.as_secs()
                        && let Some(inst) = Instant::now().checked_sub(Duration::from_secs(age))
                    {
                        map.insert(cid, inst);
                    }
                }
            }
        }
    }

    /// Reads/sets the persistent control message ID for custom-emoji probing (`v6:TelegramEmojiProbe.ts`).
    pub fn probe_receipt_message_id(&self, chat_id: i64) -> Option<i64> {
        self.probe_receipts
            .lock()
            .ok()
            .and_then(|m| m.get(&chat_id).copied())
            .filter(|&id| id > 0)
    }

    pub fn set_probe_receipt_message_id(&self, chat_id: i64, message_id: i64) {
        if chat_id != 0
            && message_id > 0
            && let Ok(mut m) = self.probe_receipts.lock()
        {
            m.insert(chat_id, message_id);
        }
    }

    /// Checks whether a boosted supergroup has its own custom emoji sticker set
    /// (`v6:TelegramBotClient.ts:6542-6550`), cached for 60s.
    pub async fn is_supergroup_custom_emoji_allowed(&self, chat_id: i64) -> bool {
        if chat_id >= 0 {
            return false;
        }
        if let Ok(map) = self.supergroup_emoji_cache.lock()
            && let Some(&(at, allowed)) = map.get(&chat_id)
            && at.elapsed() < Duration::from_secs(60)
        {
            return allowed;
        }
        let allowed = self
            .get_chat(chat_id)
            .await
            .ok()
            .is_some_and(|chat| {
                chat.kind == "supergroup"
                    && chat
                        .custom_emoji_sticker_set_name
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
            });
        if let Ok(mut map) = self.supergroup_emoji_cache.lock() {
            if map.len() >= 100 {
                map.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(60));
                if map.len() >= 100 {
                    map.clear();
                }
            }
            map.insert(chat_id, (Instant::now(), allowed));
        }
        allowed
    }

    /// Probes custom emoji & inline button `icon_custom_emoji_id` support on a persistent silent
    /// control message (matching `v6:TelegramBotClient.ts:6571-6585` + `TelegramEmojiCapability.ts:90-97`).
    pub async fn probe_custom_emoji_button(&self, chat_id: i64) -> Result<bool, TelegramError> {
        let existing = self.probe_receipt_message_id(chat_id);
        let (ok, _) = self
            .probe_custom_emoji_button_with_receipt(chat_id, existing)
            .await?;
        Ok(ok)
    }

    pub async fn probe_custom_emoji_button_with_receipt(
        &self,
        chat_id: i64,
        existing_msg_id: Option<i64>,
    ) -> Result<(bool, Option<i64>), TelegramError> {
        // Probed with `[微笑]` from the HD WeChat custom emoji pack (`wechat_emoji_hd_by_wx2tg_leat_bot`).
        const PROBE_ICON_ID: &str = "6145346439565288409";
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let reply_markup = json!({
            "inline_keyboard": [[{
                "text": "原生表情检测",
                "icon_custom_emoji_id": PROBE_ICON_ID,
                "copy_text": { "text": format!("原生表情检测 {now_ms}") }
            }]]
        });
        if let Some(mid) = existing_msg_id.filter(|&id| id > 0) {
            let edit_body = json!({
                "chat_id": chat_id,
                "message_id": mid,
                "reply_markup": reply_markup
            });
            match self
                .post_json::<TgMessage>("editMessageReplyMarkup", &edit_body)
                .await
            {
                Ok(edited) => {
                    let supported = reply_markup_has_icon_id(&edited.reply_markup, PROBE_ICON_ID);
                    if supported {
                        self.mark_custom_emoji_confirmed(chat_id);
                    } else {
                        self.mark_custom_emoji_rejected(chat_id);
                    }
                    self.set_probe_receipt_message_id(chat_id, mid);
                    return Ok((supported, Some(mid)));
                }
                Err(TelegramError::Api {
                    code: 400,
                    ref description,
                }) if description
                    .to_ascii_lowercase()
                    .contains("message to edit not found")
                    || description
                        .to_ascii_lowercase()
                        .contains("message can't be edited") =>
                {
                    // Stale control message deleted; recreate below.
                }
                Err(e) if is_custom_emoji_rejected_err(&e) => {
                    self.mark_custom_emoji_rejected(chat_id);
                    return Ok((false, Some(mid)));
                }
                Err(e) => return Err(e),
            }
        }
        let body = json!({
            "chat_id": chat_id,
            "text": "Telegram 原生表情能力检测\n此消息用于自动选择微信表情的展示方式。",
            "disable_notification": true,
            "reply_markup": reply_markup
        });
        match self.post_json::<TgMessage>("sendMessage", &body).await {
            Ok(sent) => {
                if sent.message_id > 0 {
                    self.set_probe_receipt_message_id(chat_id, sent.message_id);
                }
                let supported = reply_markup_has_icon_id(&sent.reply_markup, PROBE_ICON_ID);
                if supported {
                    self.mark_custom_emoji_confirmed(chat_id);
                } else {
                    self.mark_custom_emoji_rejected(chat_id);
                }
                Ok((supported, (sent.message_id > 0).then_some(sent.message_id)))
            }
            Err(e) if is_custom_emoji_rejected_err(&e) => {
                self.mark_custom_emoji_rejected(chat_id);
                Ok((false, None))
            }
            Err(e) => Err(e),
        }
    }

    /// Calls Bot API `getChat` to verify chat reachability and metadata.
    pub async fn get_chat(&self, chat_id: i64) -> Result<crate::TgChat, TelegramError> {
        self.post_json("getChat", &json!({ "chat_id": chat_id })).await
    }

    /// Downloads the live Telegram chat's current big profile photo via `getChat` + `getFile`
    /// so avatar sync can visually compare against the existing group photo before calling `EditPhoto`.
    pub async fn get_chat_photo_bytes(&self, chat_id: i64) -> Option<Vec<u8>> {
        let chat: Value = self
            .post_json("getChat", &json!({ "chat_id": chat_id }))
            .await
            .ok()?;
        let file_id = chat
            .pointer("/photo/big_file_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?;
        self.download_file_bytes(file_id)
            .await
            .ok()
            .map(|(_, b)| b)
            .filter(|b| !b.is_empty())
    }

    /// Sets the bot's default profile photo via Bot API 9.4 `setMyProfilePhoto` if it currently
    /// has no profile photo (`v6:src/service/TelegramBotAvatar.ts:11-23`).
    pub async fn ensure_default_bot_avatar(&self, bot_id: i64, png_bytes: Vec<u8>) -> bool {
        if bot_id <= 0 || png_bytes.is_empty() {
            return false;
        }
        let total_count = self
            .post_json::<Value>(
                "getUserProfilePhotos",
                &json!({ "user_id": bot_id, "limit": 1 }),
            )
            .await
            .ok()
            .and_then(|v| v.get("total_count").and_then(Value::as_i64));
        // Fail closed on an incomplete or errored response; never replace an existing avatar.
        if total_count != Some(0) {
            return false;
        }
        let photo_spec = json!({
            "type": "static",
            "photo": "attach://bot_avatar"
        });
        let form = Form::new()
            .text("photo", photo_spec.to_string())
            .part(
                "bot_avatar",
                Part::bytes(png_bytes).file_name("avatar.png"),
            );
        self.post_multipart::<Value>("setMyProfilePhoto", form)
            .await
            .is_ok()
    }

    /// Inspects a returned `TgMessage` after sending HTML containing `<tg-emoji` to detect
    /// silent Telegram stripping (`missingEntities` in `v6`). Returns `true` if stripped.
    pub fn observe_custom_emoji_result(&self, chat_id: i64, sent_html: &str, msg: &TgMessage) -> bool {
        let expected = extract_expected_tg_emoji_ids(sent_html);
        if expected.is_empty() {
            return false;
        }
        if msg.text.is_none() && msg.caption.is_none() {
            return false;
        }
        let received: Vec<&str> = msg
            .entities
            .as_deref()
            .into_iter()
            .flatten()
            .chain(msg.caption_entities.as_deref().into_iter().flatten())
            .filter(|e| e.kind == "custom_emoji")
            .map(|e| e.custom_emoji_id.as_deref().unwrap_or(""))
            .collect();
        let supported = expected.len() == received.len()
            && expected
                .iter()
                .zip(received.iter())
                .all(|(exp, got)| exp.as_str() == *got);
        if supported {
            self.mark_custom_emoji_confirmed(chat_id);
            false
        } else {
            self.mark_custom_emoji_rejected(chat_id);
            true
        }
    }

    fn method_url(&self, method: &str) -> String {
        format!("{}/bot{}/{}", self.api_base, self.token, method)
    }

    fn file_url(&self, file_path: &str) -> String {
        format!(
            "{}/file/bot{}/{}",
            self.api_base,
            self.token,
            file_path.trim_start_matches('/')
        )
    }

    async fn pace_chat(&self, chat_id: i64) {
        const GROUP_WINDOW: Duration = Duration::from_millis(60_500);
        const GROUP_MAX_PER_WINDOW: usize = 18;
        const GROUP_BURST_GAP: Duration = Duration::from_millis(250);
        const PRIVATE_GAP: Duration = Duration::from_millis(300);

        loop {
            let wait_for = {
                let mut map = self.chat_pace.lock().await;
                let state = map.entry(chat_id).or_default();
                let now = Instant::now();

                let min_gap = if chat_id < 0 {
                    GROUP_BURST_GAP
                } else {
                    PRIVATE_GAP
                };
                let mut delay = state
                    .last_sent
                    .and_then(|last| (last + min_gap).checked_duration_since(now))
                    .unwrap_or(Duration::ZERO);

                if chat_id < 0 {
                    while let Some(&front) = state.group_window.front() {
                        if now.duration_since(front) >= GROUP_WINDOW {
                            state.group_window.pop_front();
                        } else {
                            break;
                        }
                    }
                    if state.group_window.len() >= GROUP_MAX_PER_WINDOW
                        && let Some(&oldest) = state.group_window.front()
                    {
                        let window_wait = (oldest + GROUP_WINDOW)
                            .checked_duration_since(now)
                            .unwrap_or(Duration::ZERO);
                        if window_wait > delay {
                            delay = window_wait;
                        }
                    }
                }

                if delay.is_zero() {
                    state.last_sent = Some(now);
                    if chat_id < 0 {
                        state.group_window.push_back(now);
                    }
                    None
                } else {
                    Some(delay)
                }
            };

            match wait_for {
                Some(d) => tokio::time::sleep(d).await,
                None => return,
            }
        }
    }

    async fn post_json<T: DeserializeOwned>(
        &self,
        method: &str,
        body: &Value,
    ) -> Result<T, TelegramError> {
        let resp = self
            .http
            .post(self.method_url(method))
            .json(body)
            .send()
            .await
            .map_err(|e| self.request_error(e))?;
        self.parse_response(method, resp).await
    }

    async fn post_multipart<T: DeserializeOwned>(
        &self,
        method: &str,
        form: Form,
    ) -> Result<T, TelegramError> {
        let resp = self
            .http
            .post(self.method_url(method))
            .multipart(form)
            .send()
            .await
            .map_err(|e| self.request_error(e))?;
        self.parse_response(method, resp).await
    }

    fn request_error(&self, e: reqwest::Error) -> TelegramError {
        let message = self.redact(&e.to_string());
        if e.is_connect() {
            TelegramError::NotConnected(message)
        } else {
            TelegramError::Transport(message)
        }
    }

    async fn parse_response<T: DeserializeOwned>(
        &self,
        method: &str,
        resp: reqwest::Response,
    ) -> Result<T, TelegramError> {
        let status = resp.status().as_u16() as i64;
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| TelegramError::Transport(self.redact(&e.to_string())))?;
        if status >= 500 || status == 408 {
            return Err(TelegramError::Api {
                code: status,
                description: format!("{method} unavailable"),
            });
        }
        let parsed: TgResponse<T> = serde_json::from_slice(&bytes).map_err(|e| {
            if status == 429 {
                return TelegramError::RateLimited {
                    retry_after_sec: 5,
                    description: "rate limit".into(),
                };
            }
            TelegramError::Transport(format!("invalid JSON from {method} (HTTP {status}): {e}"))
        })?;
        if parsed.ok
            && let Some(result) = parsed.result
        {
            return Ok(result);
        }
        if parsed.ok || (parsed.error_code.is_none() && status < 400) {
            return Err(TelegramError::Transport(format!(
                "missing {method} receipt"
            )));
        }
        let code = parsed.error_code.unwrap_or(status);
        let desc = self.redact(parsed.description.as_deref().unwrap_or("unknown error"));
        if code == 429 {
            return Err(TelegramError::RateLimited {
                retry_after_sec: parsed.parameters.and_then(|p| p.retry_after).unwrap_or(5),
                description: desc,
            });
        }
        if method == "sendRichMessage"
            && (400..500).contains(&code)
            && code != 408
            && is_rich_unsupported(code, &desc)
        {
            return Err(TelegramError::RichUnsupported {
                code,
                description: desc,
            });
        }
        Err(TelegramError::Api {
            code,
            description: desc,
        })
    }

    fn redact(&self, text: &str) -> String {
        text.replace(&self.token, "[REDACTED_TOKEN]")
    }

    pub async fn get_me(&self) -> Result<TgUser, TelegramError> {
        self.post_json("getMe", &json!({})).await
    }

    async fn poll(&self, offset: i64, timeout_sec: u64) -> Result<Vec<TgUpdate>, TelegramError> {
        let resp = self
            .http
            .post(self.method_url("getUpdates"))
            .timeout(Duration::from_secs(85))
            .json(&json!({
                "offset": offset,
                "timeout": timeout_sec,
                "allowed_updates": ["message", "callback_query", "inline_query", "message_reaction"]
            }))
            .send()
            .await
            .map_err(|e| TelegramError::Transport(self.redact(&e.to_string())))?;
        self.parse_response("getUpdates", resp).await
    }

}

fn format_outgoing_text(html: &str, raw_wechat_content: bool) -> String {
    if raw_wechat_content || is_bot_ui_emoji_enabled() {
        html.to_string()
    } else {
        strip_bot_ui_emojis(html)
    }
}

fn format_rich_payload_json(value: &Value, raw_wechat_content: bool) -> Value {
    if is_bot_ui_emoji_enabled() {
        return value.clone();
    }
    fn walk(v: &Value, buttons_only: bool) -> Value {
        match v {
            Value::String(s) => {
                if buttons_only {
                    Value::String(s.clone())
                } else {
                    Value::String(strip_bot_ui_emojis(s))
                }
            }
            Value::Array(arr) => Value::Array(arr.iter().map(|x| walk(x, buttons_only)).collect()),
            Value::Object(map) => {
                if map.get("type").and_then(Value::as_str) == Some("button")
                    && let Some(btn) = map.get("button").and_then(Value::as_object)
                {
                    let cb = btn.get("callback_data").and_then(Value::as_str);
                    let mut out_btn = btn.clone();
                    if let Some(t) = btn.get("text").and_then(Value::as_str) {
                        out_btn.insert(
                            "text".into(),
                            Value::String(crate::bot_ui_emoji::format_bot_ui_button_text(t, cb)),
                        );
                    }
                    let mut out = map.clone();
                    out.insert("button".into(), Value::Object(out_btn));
                    return Value::Object(out);
                }
                if map.get("type").and_then(Value::as_str) == Some("buttons")
                    && let Some(btns) = map.get("buttons").and_then(Value::as_array)
                {
                    let formatted_btns = btns
                        .iter()
                        .map(|item| {
                            if let Some(btn) = item.as_object() {
                                let cb = btn.get("callback_data").and_then(Value::as_str);
                                let mut out_btn = btn.clone();
                                if let Some(t) = btn.get("text").and_then(Value::as_str) {
                                    out_btn.insert(
                                        "text".into(),
                                        Value::String(
                                            crate::bot_ui_emoji::format_bot_ui_button_text(t, cb),
                                        ),
                                    );
                                }
                                Value::Object(out_btn)
                            } else {
                                walk(item, buttons_only)
                            }
                        })
                        .collect();
                    let mut out = map.clone();
                    out.insert("buttons".into(), Value::Array(formatted_btns));
                    return Value::Object(out);
                }
                let mut out = serde_json::Map::with_capacity(map.len());
                for (k, val) in map {
                    let next = match k.as_str() {
                        "type" | "style" | "url" | "callback_data" | "id" | "media" | "align"
                        | "valign" | "bot_command" => val.clone(),
                        _ => walk(val, buttons_only),
                    };
                    out.insert(k.clone(), next);
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }
    walk(value, raw_wechat_content)
}

fn apply_json_send_opts(body: &mut Value, opts: &SendOptions) {
    if let Some(tid) = opts.topic_id {
        body["message_thread_id"] = json!(tid);
    }
    if let Some(reply_id) = opts.reply_to_message_id {
        body["reply_parameters"] = json!({
            "message_id": reply_id,
            "allow_sending_without_reply": true
        });
    }
    if let Some(markup) = opts
        .reply_markup
        .as_ref()
        .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
    {
        body["reply_markup"] = markup;
    } else if opts.force_reply {
        body["reply_markup"] = json!({
            "force_reply": true,
            "selective": true
        });
    }
    if opts.disable_notification {
        body["disable_notification"] = json!(true);
    }
    if opts.protect_content {
        body["protect_content"] = json!(true);
    }
}

fn link_preview_options_for_html(html: &str, disable_preview: bool) -> Value {
    if disable_preview {
        return json!({ "is_disabled": true });
    }
    if !html.contains("https://wx.invalid") {
        if let Some(start) = html.find("https://telegra.ph/") {
            let tail = &html[start..];
            let end = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
                .unwrap_or(tail.len());
            if end > "https://telegra.ph/".len() {
                let url = tail[..end].replace("&amp;", "&");
                return json!({
                    "is_disabled": false,
                    "url": url,
                    "prefer_large_media": true,
                    "show_above_text": false
                });
            }
        }
        return json!({ "is_disabled": false });
    }
    // Strip synthetic `<a href="https://wx.invalid">...</a>` sender headers so Telegram
    // previews the first real HTTP(S) URL in the body (or disables preview if none exists).
    let mut stripped = String::with_capacity(html.len());
    let mut cursor = 0usize;
    while let Some(rel) = html[cursor..].find('<') {
        let lt = cursor + rel;
        stripped.push_str(&html[cursor..lt]);
        let rest = &html[lt..];
        let Some(gt_rel) = rest.find('>') else {
            stripped.push_str(rest);
            cursor = html.len();
            break;
        };
        let open_tag = &rest[..=gt_rel];
        let lower_open = open_tag.to_ascii_lowercase();
        let is_sender_link = lower_open.starts_with("<a")
            && (lower_open.contains("\"https://wx.invalid\"")
                || lower_open.contains("'https://wx.invalid'"));
        if is_sender_link {
            let after_open = lt + gt_rel + 1;
            let lower_after = html[after_open..].to_ascii_lowercase();
            if let Some(close_rel) = lower_after.find("</a>") {
                cursor = after_open + close_rel + 4;
                continue;
            }
        }
        stripped.push_str(open_tag);
        cursor = lt + gt_rel + 1;
    }
    if cursor < html.len() {
        stripped.push_str(&html[cursor..]);
    }
    let lower = stripped.to_ascii_lowercase();
    let mut best: Option<usize> = None;
    for scheme in ["https://", "http://"] {
        if let Some(pos) = lower.find(scheme) {
            best = Some(best.map_or(pos, |cur| cur.min(pos)));
        }
    }
    if let Some(start) = best {
        let tail = &stripped[start..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .unwrap_or(tail.len());
        if end > "http://".len() {
            let url = tail[..end].replace("&amp;", "&");
            if url.starts_with("https://telegra.ph/") {
                return json!({
                    "is_disabled": false,
                    "url": url,
                    "prefer_large_media": true,
                    "show_above_text": false
                });
            }
            return json!({ "url": url });
        }
    }
    json!({ "is_disabled": true })
}

fn apply_media_form_opts(
    mut form: Form,
    caption_html: Option<&str>,
    opts: &SendOptions,
    caption_above: bool,
) -> Form {
    if let Some(cap) = caption_html
        && !cap.is_empty()
    {
        let formatted = format_outgoing_text(cap, opts.raw_wechat_content);
        form = form.text("caption", formatted).text("parse_mode", "HTML");
        if caption_above {
            form = form.text("show_caption_above_media", "true");
        }
    }
    if let Some(tid) = opts.topic_id {
        form = form.text("message_thread_id", tid.to_string());
    }
    if let Some(reply_id) = opts.reply_to_message_id {
        form = form.text(
            "reply_parameters",
            json!({
                "message_id": reply_id,
                "allow_sending_without_reply": true
            })
            .to_string(),
        );
    }
    if let Some(markup) = opts
        .reply_markup
        .as_ref()
        .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
    {
        form = form.text("reply_markup", markup.to_string());
    }
    if opts.disable_notification {
        form = form.text("disable_notification", "true");
    }
    if opts.protect_content {
        form = form.text("protect_content", "true");
    }
    form
}

fn apply_ephemeral_opt(body: &mut Value, chat_id: i64, opts: &SendOptions) {
    if chat_id < 0
        && let Some(uid) = opts.ephemeral_user_id
        && uid > 0
    {
        body["ephemeral_message_parameters"] = json!({
            "receiver_user_id": uid
        });
    }
}

pub fn is_not_modified_err(err: &TelegramError) -> bool {
    matches!(
        err,
        TelegramError::Api { code: 400, description }
            if description.to_ascii_lowercase().contains("message is not modified")
    )
}

pub fn is_uneditable_err(err: &TelegramError) -> bool {
    matches!(
        err,
        TelegramError::Api { code: 400, description }
            if {
                let d = description.to_ascii_lowercase();
                d.contains("message to edit not found")
                    || d.contains("can't be edited")
                    || d.contains("cannot be edited")
                    || d.contains("was deleted")
                    || d.contains("there is no text in the message to edit")
            }
    )
}

pub fn is_custom_emoji_rejected_err(err: &TelegramError) -> bool {
    match err {
        TelegramError::Api {
            code: 400,
            description,
        } => {
            let d = description.to_ascii_lowercase();
            d.contains("custom_emoji")
                || d.contains("custom emoji")
                || d.contains("document_invalid")
                || d.contains("icon_custom_emoji")
                || d.contains("premium")
        }
        _ => false,
    }
}

/// Telegram Bot API `sendPhoto` rejects extreme aspect ratios (e.g. >20:1 banners),
/// oversized pixel sums (>10000), or unsupported image variants with 400 errors that
/// succeed cleanly when delivered as `sendDocument`.
pub fn is_photo_rejected_err(err: &TelegramError) -> bool {
    match err {
        TelegramError::Api {
            code: 400,
            description,
        } => {
            let d = description.to_ascii_lowercase();
            d.contains("photo_invalid_dimensions")
                || d.contains("image_process_failed")
                || d.contains("photo_ext_invalid")
                || d.contains("photo_save_file_invalid")
        }
        _ => false,
    }
}

fn reply_markup_has_icon_id(markup: &Option<Value>, icon_id: &str) -> bool {
    markup
        .as_ref()
        .and_then(|m| m.get("inline_keyboard"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .flatten()
        .any(|btn| btn.get("icon_custom_emoji_id").and_then(Value::as_str) == Some(icon_id))
}

fn extract_expected_tg_emoji_ids(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<tg-emoji") {
        let after = &rest[pos + "<tg-emoji".len()..];
        let Some(gt) = after.find('>') else {
            break;
        };
        let attrs = &after[..gt];
        if let Some(eq_pos) = attrs.find("emoji-id=") {
            let val_part = &attrs[eq_pos + "emoji-id=".len()..];
            let mut chars = val_part.chars();
            if let Some(quote @ ('"' | '\'')) = chars.next() {
                let inner: String = chars.take_while(|&c| c != quote).collect();
                if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()) {
                    ids.push(inner);
                }
            }
        }
        rest = &after[gt + 1..];
    }
    ids
}

pub fn is_rich_rejected_err(err: &TelegramError) -> bool {
    match err {
        TelegramError::RichUnsupported { .. } => true,
        TelegramError::Api { code, description } => {
            let lower = description.to_ascii_lowercase();
            if *code == 404 {
                return lower == "not found"
                    || lower.contains("sendrichmessage")
                    || lower.contains("unknown method")
                    || lower.contains("unsupported method");
            }
            *code == 400
                && (lower.contains("text is empty")
                    || lower.contains("text is required")
                    || lower.contains("text must be non-empty")
                    || ((lower.contains("rich_message")
                        || lower.contains("rich message")
                        || lower.contains("inputrichmessage"))
                        && (lower.contains("invalid")
                            || lower.contains("unsupported")
                            || lower.contains("not supported")
                            || lower.contains("parse")
                            || lower.contains("required")
                            || lower.contains("not allowed"))))
        }
        _ => false,
    }
}

fn is_ephemeral_rejected_err(err: &TelegramError) -> bool {
    match err {
        TelegramError::Api { code, description } => {
            let lower = description.to_ascii_lowercase();
            if *code == 404 {
                return lower == "not found"
                    || lower.contains("ephemeral")
                    || lower.contains("unknown method")
                    || lower.contains("unsupported method");
            }
            *code == 400
                && (lower.contains("ephemeral")
                    || lower.contains("receiver_user_id")
                    || lower.contains("offline")
                    || lower.contains("not supported")
                    || lower.contains("unsupported")
                    || lower.contains("unknown field"))
        }
        _ => false,
    }
}

fn auto_html_to_rich_html(html: &str) -> String {
    let normalized = html.replace("\r\n", "\n").replace('\r', "\n");
    let parts: Vec<&str> = normalized
        .trim()
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let mut blocks = Vec::with_capacity(parts.len());
    for (idx, chunk) in parts.iter().enumerate() {
        let lower = chunk.to_ascii_lowercase();
        if lower.starts_with("<blockquote") && lower.ends_with("</blockquote>") {
            blocks.push(chunk.replace('\n', "<br>"));
        } else if idx == 0 && !chunk.contains('\n') && is_auto_rich_heading(chunk) {
            blocks.push(format!("<h4>{chunk}</h4>"));
        } else if idx + 1 == parts.len()
            && parts.len() > 1
            && !chunk.contains('\n')
            && chunk.starts_with("<i>")
            && chunk.ends_with("</i>")
            && chunk.len() > 7
        {
            blocks.push(format!("<footer>{}</footer>", &chunk[3..chunk.len() - 4]));
        } else {
            blocks.push(format!("<p>{}</p>", chunk.replace('\n', "<br>")));
        }
    }
    blocks.join("\n")
}

fn is_auto_rich_heading(chunk: &str) -> bool {
    let Some(rest) = chunk.strip_prefix("<b>") else {
        return false;
    };
    let Some((inner, tail)) = rest.split_once("</b>") else {
        return false;
    };
    if inner.is_empty() {
        return false;
    }
    let tail = tail.trim();
    if tail.is_empty() {
        return true;
    }
    let Some(after_dot) = tail.strip_prefix('·').map(str::trim) else {
        return false;
    };
    (after_dot.starts_with("<i>") && after_dot.ends_with("</i>") && after_dot.len() > 7)
        || (after_dot.starts_with("<code>")
            && after_dot.ends_with("</code>")
            && after_dot.len() > 13)
}

fn is_rich_unsupported(code: i64, desc: &str) -> bool {
    let lower = desc.to_ascii_lowercase();
    code == 404
        || lower.contains("rich_message")
        || lower.contains("sendrichmessage")
        || lower.contains("unsupported")
}

fn redact_error(s: &str) -> String {
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_redaction_strips_bot_token() {
        let client = TelegramClient::new("123456:SUPER_SECRET_TOKEN", None, None).unwrap();
        let leaked = "error sending request for url (https://api.telegram.org/bot123456:SUPER_SECRET_TOKEN/sendMessage)";
        let safe = client.redact(leaked);
        assert!(!safe.contains("SUPER_SECRET_TOKEN"));
        assert!(safe.contains("[REDACTED_TOKEN]"));
    }

    #[test]
    fn uncertain_sends_are_not_replayable() {
        assert!(TelegramError::Transport("reset".into()).delivery_uncertain());
        assert!(
            TelegramError::Api {
                code: 503,
                description: "busy".into()
            }
            .delivery_uncertain()
        );
        assert!(!TelegramError::NotConnected("dns".into()).delivery_uncertain());
        assert!(
            !TelegramError::RateLimited {
                retry_after_sec: 7,
                description: String::new()
            }
            .delivery_uncertain()
        );
    }

    #[test]
    fn rich_unsupported_detection_and_retry_classification() {
        assert!(is_rich_unsupported(404, "Not Found"));
        assert!(is_rich_unsupported(
            400,
            "Bad Request: sendRichMessage is unsupported"
        ));
        assert!(!is_rich_unsupported(400, "Bad Request: chat not found"));

        let rate_err = TelegramError::RateLimited {
            retry_after_sec: 12,
            description: "Too Many Requests".to_string(),
        };
        assert!(rate_err.is_retryable());
        assert_eq!(rate_err.retry_delay_secs(0), 12);

        let client_err = TelegramError::Api {
            code: 400,
            description: "Bad Request".to_string(),
        };
        assert!(!client_err.is_retryable());
    }

    #[test]
    fn sender_link_preview_skips_synthetic_wx_invalid_url() {
        assert_eq!(
            link_preview_options_for_html(
                r#"<a href="https://wx.invalid">ac</a>\nhello"#,
                false
            ),
            json!({ "is_disabled": true })
        );
        assert_eq!(
            link_preview_options_for_html(
                r#"<a href="https://wx.invalid">ac</a>\nsee https://example.com/?a=1&amp;b=2"#,
                false
            ),
            json!({ "url": "https://example.com/?a=1&b=2" })
        );
        assert_eq!(
            link_preview_options_for_html(
                r#"<a href="https://wx.invalid">ac</a>\nsee https://example.com"#,
                true
            ),
            json!({ "is_disabled": true })
        );
        assert_eq!(
            link_preview_options_for_html(
                r#"<a href="https://wx.invalid">公众号</a>\n<a href="https://telegra.ph/Demo-12-13">标题</a>"#,
                false
            ),
            json!({
                "is_disabled": false,
                "url": "https://telegra.ph/Demo-12-13",
                "prefer_large_media": true,
                "show_above_text": false
            })
        );
        assert_eq!(
            link_preview_options_for_html(
                r#"⚡ <b>即时预览</b>\n<a href="https://telegra.ph/Demo-12-13">标题</a>"#,
                false
            ),
            json!({
                "is_disabled": false,
                "url": "https://telegra.ph/Demo-12-13",
                "prefer_large_media": true,
                "show_above_text": false
            })
        );
    }

    #[test]
    fn ephemeral_card_ref_and_auto_rich_html_match_v6() {
        let eph_msg: TgMessage = serde_json::from_value(json!({
            "ephemeral_message_id": 999,
            "is_ephemeral": true,
            "receiver_user": { "id": 777, "is_bot": false, "first_name": "Alice" },
            "chat": { "id": -10012345, "type": "supergroup" },
            "date": 1700000000
        }))
        .unwrap();
        assert_eq!(eph_msg.effective_ephemeral_id(), Some(999));
        let card_ref = eph_msg.card_ref(Some(111));
        assert!(card_ref.is_ephemeral());
        assert_eq!(card_ref.ephemeral_message_id, Some(999));
        assert_eq!(card_ref.ephemeral_user_id, Some(777));
        assert_eq!(card_ref.message_id, None);

        let reg_msg: TgMessage = serde_json::from_value(json!({
            "message_id": 42,
            "chat": { "id": -10012345, "type": "supergroup" },
            "date": 1700000000
        }))
        .unwrap();
        let reg_ref = reg_msg.card_ref(Some(111));
        assert!(!reg_ref.is_ephemeral());
        assert_eq!(reg_ref.message_id, Some(42));

        assert_eq!(
            auto_html_to_rich_html("<b>标题</b> · <code>详情</code>\n\n正文\n第二行\n\n<i>页脚</i>"),
            "<h4><b>标题</b> · <code>详情</code></h4>\n<p>正文<br>第二行</p>\n<footer>页脚</footer>"
        );
    }
}
