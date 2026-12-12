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
        const PROBE_ICON_ID: &str = "5461028200781979412";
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

    /// Forward a previously linked history message preserving native `forward_origin.date` (`v6` parity).
    pub async fn forward_history_message(
        &self,
        source_chat: i64,
        source_id: i64,
        target_chat: i64,
        topic: Option<i64>,
    ) -> Result<i64, TelegramError> {
        self.pace_chat(target_chat).await;
        let mut body = json!({"from_chat_id":source_chat, "message_id":source_id, "chat_id":target_chat, "disable_notification":true});
        if let Some(id) = topic {
            body["message_thread_id"] = json!(id);
        }
        let result: Value = self.post_json("forwardMessage", &body).await?;
        result["message_id"]
            .as_i64()
            .filter(|v| *v > 0)
            .ok_or_else(|| TelegramError::Transport("missing forwardMessage receipt".to_owned()))
    }

    /// Copy just the previously linked message. Never enumerate other chats or topics.
    pub async fn copy_history_message(
        &self,
        source_chat: i64,
        source_id: i64,
        target_chat: i64,
        topic: Option<i64>,
    ) -> Result<i64, TelegramError> {
        self.pace_chat(target_chat).await;
        let mut body = json!({"from_chat_id":source_chat, "message_id":source_id, "chat_id":target_chat, "disable_notification":true});
        if let Some(id) = topic {
            body["message_thread_id"] = json!(id);
        }
        let result: Value = self.post_json("copyMessage", &body).await?;
        result["message_id"]
            .as_i64()
            .filter(|v| *v > 0)
            .ok_or_else(|| TelegramError::Transport("missing copyMessage receipt".to_owned()))
    }

    pub async fn send_message(
        &self,
        chat_id: i64,
        html: &str,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let text = format_outgoing_text(html, opts.raw_wechat_content);
        let disable_preview = opts.disable_link_preview.unwrap_or(true);
        let mut body = json!({
            "chat_id": chat_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": link_preview_options_for_html(&text, disable_preview)
        });
        apply_json_send_opts(&mut body, opts);
        apply_ephemeral_opt(&mut body, chat_id, opts);
        self.post_json("sendMessage", &body).await
    }

    /// Plain-text `sendMessage` without `parse_mode`, used as fallback when HTML parsing fails.
    pub async fn send_plain_message(
        &self,
        chat_id: i64,
        plain: &str,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let text = format_outgoing_text(plain, opts.raw_wechat_content);
        let disable_preview = opts.disable_link_preview.unwrap_or(true);
        let mut body = json!({
            "chat_id": chat_id,
            "text": text,
            "link_preview_options": { "is_disabled": disable_preview }
        });
        apply_json_send_opts(&mut body, opts);
        apply_ephemeral_opt(&mut body, chat_id, opts);
        self.post_json("sendMessage", &body).await
    }

    /// Sends a Bot API 10.1+ Rich Message using Rich HTML and optional inline photo attachments.
    pub async fn send_rich_message(
        &self,
        chat_id: i64,
        rich_html: &str,
        attachments: &[RichMediaAttachment],
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let rich_html = format_outgoing_text(rich_html, opts.raw_wechat_content);
        let rich_json_blocks = rich_html
            .trim_start()
            .starts_with('{')
            .then(|| serde_json::from_str::<Value>(&rich_html).ok())
            .flatten()
            .filter(|v| v.get("blocks").and_then(Value::as_array).is_some());

        if attachments.is_empty() {
            let rich_obj = if let Some(mut obj) = rich_json_blocks {
                if obj.get("skip_entity_detection").is_none() {
                    obj["skip_entity_detection"] = json!(true);
                }
                obj
            } else {
                json!({
                    "html": rich_html,
                    "skip_entity_detection": true
                })
            };
            let mut body = json!({
                "chat_id": chat_id,
                "rich_message": rich_obj
            });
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
            }
            if opts.disable_notification {
                body["disable_notification"] = json!(true);
            }
            if opts.protect_content {
                body["protect_content"] = json!(true);
            }
            apply_ephemeral_opt(&mut body, chat_id, opts);
            return self.post_json("sendRichMessage", &body).await;
        }

        let is_blocks_mode = rich_json_blocks.is_some();
        let rich = if let Some(mut obj) = rich_json_blocks {
            // Bot API 10.1+ `blocks` mode (`v6:TelegramArticleMessage.ts:39`) must NOT include a
            // top-level `media` array; photo blocks reference `attach://<id>` directly.
            if obj.get("skip_entity_detection").is_none() {
                obj["skip_entity_detection"] = json!(true);
            }
            obj
        } else {
            let media: Vec<Value> = attachments
                .iter()
                .map(|a| {
                    json!({
                        "id": format!("img_{}", a.id),
                        "media": {
                            "type": "photo",
                            "media": format!("attach://img_{}", a.id)
                        }
                    })
                })
                .collect();
            json!({
                "html": rich_html,
                "media": media,
                "skip_entity_detection": true
            })
        };
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("rich_message", rich.to_string());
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
        if chat_id < 0
            && let Some(uid) = opts.ephemeral_user_id
            && uid > 0
            && self.allows_ephemeral(chat_id)
        {
            form = form.text(
                "ephemeral_message_parameters",
                json!({ "receiver_user_id": uid }).to_string(),
            );
        }
        for a in attachments {
            let field = if is_blocks_mode {
                a.id.clone()
            } else {
                format!("img_{}", a.id)
            };
            let mime = if a.bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
                "image/png"
            } else if a.bytes.starts_with(b"GIF87a") || a.bytes.starts_with(b"GIF89a") {
                "image/gif"
            } else if a.bytes.len() >= 12 && &a.bytes[0..4] == b"RIFF" && &a.bytes[8..12] == b"WEBP"
            {
                "image/webp"
            } else {
                "image/jpeg"
            };
            let part = Part::bytes(a.bytes.clone())
                .file_name(a.file_name.clone())
                .mime_str(mime)
                .map_err(|e| TelegramError::Transport(e.to_string()))?;
            form = form.part(field, part);
        }
        self.post_multipart("sendRichMessage", form).await
    }

    /// Sends a Bot API 10.1+ Rich Message using a raw `rich_message` JSON object (e.g. `{ blocks: [...] }`).
    pub async fn send_rich_payload(
        &self,
        chat_id: i64,
        rich_message: &Value,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let rich_formatted = format_rich_payload_json(rich_message, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "rich_message": rich_formatted,
        });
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
        }
        if opts.disable_notification {
            body["disable_notification"] = json!(true);
        }
        if opts.protect_content {
            body["protect_content"] = json!(true);
        }
        apply_ephemeral_opt(&mut body, chat_id, opts);
        self.post_json("sendRichMessage", &body).await
    }

    /// Edits a Bot API 10.1+ Rich Message in-place via `editMessageText({ rich_message })`.
    pub async fn edit_rich_payload(
        &self,
        chat_id: i64,
        message_id: i64,
        rich_message: &Value,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        let rich_formatted = format_rich_payload_json(rich_message, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "rich_message": rich_formatted,
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editMessageText", &body).await
    }

    /// Edits a Bot API 10.2+ ephemeral Rich Message via `editEphemeralMessageText({ rich_message })`.
    pub async fn edit_ephemeral_rich_payload(
        &self,
        chat_id: i64,
        receiver_user_id: i64,
        ephemeral_message_id: i64,
        rich_message: &Value,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        let rich_formatted = format_rich_payload_json(rich_message, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "receiver_user_id": receiver_user_id,
            "ephemeral_message_id": ephemeral_message_id,
            "rich_message": rich_formatted,
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editEphemeralMessageText", &body).await
    }

    /// Edits a Bot API 10.2+ ephemeral HTML message via `editEphemeralMessageText`.
    pub async fn edit_ephemeral_text(
        &self,
        chat_id: i64,
        receiver_user_id: i64,
        ephemeral_message_id: i64,
        html: &str,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        let text = format_outgoing_text(html, opts.raw_wechat_content);
        let disable_preview = opts.disable_link_preview.unwrap_or(true);
        let mut body = json!({
            "chat_id": chat_id,
            "receiver_user_id": receiver_user_id,
            "ephemeral_message_id": ephemeral_message_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": link_preview_options_for_html(&text, disable_preview),
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editEphemeralMessageText", &body).await
    }

    /// Deletes a Bot API 10.2+ ephemeral message via `deleteEphemeralMessage`.
    pub async fn delete_ephemeral_message(
        &self,
        chat_id: i64,
        receiver_user_id: i64,
        ephemeral_message_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "deleteEphemeralMessage",
            &json!({
                "chat_id": chat_id,
                "receiver_user_id": receiver_user_id,
                "ephemeral_message_id": ephemeral_message_id,
            }),
        )
        .await
    }

    /// Deletes either an ephemeral card (`deleteEphemeralMessage`) or regular message (`deleteMessage`).
    /// Mirrors `origin/v6:deleteCardByRef`.
    pub async fn delete_card_by_ref(&self, card_ref: &CardMessageRef) -> bool {
        if let (Some(eph_id), Some(uid)) = (card_ref.ephemeral_message_id, card_ref.ephemeral_user_id)
            && eph_id > 0
            && uid > 0
        {
            return self
                .delete_ephemeral_message(card_ref.chat_id, uid, eph_id)
                .await
                .is_ok();
        }
        if let Some(mid) = card_ref.message_id
            && mid > 0
        {
            return self.delete_message(card_ref.chat_id, mid).await.is_ok();
        }
        false
    }

    /// Edits either an ephemeral card or regular message with fallback HTML.
    /// Mirrors `origin/v6:editCardByRef`.
    pub async fn edit_card_by_ref(&self, card_ref: &CardMessageRef, html: &str) -> bool {
        let opts = SendOptions::default();
        if let (Some(eph_id), Some(uid)) = (card_ref.ephemeral_message_id, card_ref.ephemeral_user_id)
            && eph_id > 0
            && uid > 0
        {
            return self
                .edit_ephemeral_text(card_ref.chat_id, uid, eph_id, html, &opts)
                .await
                .is_ok();
        }
        if let Some(mid) = card_ref.message_id
            && mid > 0
        {
            return self
                .edit_message_text(card_ref.chat_id, mid, html, &opts)
                .await
                .is_ok();
        }
        false
    }

    /// Dismisses an interactive panel: deletes ephemeral message via `deleteEphemeralMessage`
    /// or regular message via `deleteMessage`, optionally falling back to editing text.
    /// Mirrors `origin/v6:dismissRichCard`.
    pub async fn dismiss_rich_card(
        &self,
        msg: &TgMessage,
        fallback_user_id: Option<i64>,
        fallback_html: Option<&str>,
    ) -> bool {
        let card_ref = msg.card_ref(fallback_user_id);
        if self.delete_card_by_ref(&card_ref).await {
            return true;
        }
        if let Some(html) = fallback_html {
            return self.edit_card_by_ref(&card_ref, html).await;
        }
        false
    }

    pub fn is_rich_rejected(&self, chat_id: i64) -> bool {
        !self.allows_rich(chat_id)
    }

    fn allows_rich(&self, chat_id: i64) -> bool {
        self.rich_rejected
            .lock()
            .map(|mut g| match g.get(&chat_id).copied() {
                Some(ts) if ts.elapsed() < CAPABILITY_REJECT_TTL => false,
                Some(_) => {
                    g.remove(&chat_id);
                    true
                }
                None => true,
            })
            .unwrap_or(true)
    }

    pub fn reject_rich(&self, chat_id: i64) {
        if let Ok(mut g) = self.rich_rejected.lock() {
            if g.len() >= 1024 {
                g.retain(|_, ts| ts.elapsed() < CAPABILITY_REJECT_TTL);
                if g.len() >= 1024 {
                    g.clear();
                }
            }
            g.insert(chat_id, Instant::now());
        }
    }

    fn allows_ephemeral(&self, chat_id: i64) -> bool {
        self.ephemeral_rejected
            .lock()
            .map(|mut g| match g.get(&chat_id).copied() {
                Some(ts) if ts.elapsed() < CAPABILITY_REJECT_TTL => false,
                Some(_) => {
                    g.remove(&chat_id);
                    true
                }
                None => true,
            })
            .unwrap_or(true)
    }

    fn reject_ephemeral(&self, chat_id: i64) {
        if let Ok(mut g) = self.ephemeral_rejected.lock() {
            if g.len() >= 1024 {
                g.retain(|_, ts| ts.elapsed() < CAPABILITY_REJECT_TTL);
                if g.len() >= 1024 {
                    g.clear();
                }
            }
            g.insert(chat_id, Instant::now());
        }
    }

    /// Rich-first & Bot API 10.2 ephemeral-aware card delivery matching
    /// `origin/v6:src/util/TelegramRichCard.ts:deliverRichCard`.
    #[allow(clippy::too_many_arguments)]
    pub async fn deliver_rich_card_ref(
        &self,
        chat_id: i64,
        html: &str,
        rich_html: Option<&str>,
        rich_payload: Option<&Value>,
        edit_ref: Option<&CardMessageRef>,
        opts: &SendOptions,
        compatibility: bool,
    ) -> Result<RichCardResult, TelegramError> {
        let rich_val = if !compatibility {
            if let Some(p) = rich_payload {
                Some(p.clone())
            } else {
                let rh = rich_html
                    .map(str::to_string)
                    .unwrap_or_else(|| auto_html_to_rich_html(html));
                Some(json!({
                    "html": format_outgoing_text(&rh, opts.raw_wechat_content),
                    "skip_entity_detection": true,
                }))
            }
        } else {
            None
        };

        let is_group = chat_id < 0;
        let edit_eph_id = edit_ref.and_then(|r| r.ephemeral_message_id.filter(|&id| id > 0));
        let eph_uid = opts
            .ephemeral_user_id
            .or_else(|| edit_ref.and_then(|r| r.ephemeral_user_id))
            .filter(|&u| u > 0);
        let want_ephemeral = !compatibility
            && is_group
            && eph_uid.is_some()
            && (edit_eph_id.is_some() || (edit_ref.is_none() && opts.ephemeral_user_id.is_some()))
            && self.allows_ephemeral(chat_id);

        if want_ephemeral && let Some(receiver_uid) = eph_uid {
            if let Some(eph_id) = edit_eph_id {
                if self.allows_rich(chat_id)
                    && let Some(rv) = &rich_val
                {
                    match self
                        .edit_ephemeral_rich_payload(chat_id, receiver_uid, eph_id, rv, opts)
                        .await
                    {
                        Ok(_) => {
                            return Ok(RichCardResult {
                                message_id: Some(eph_id),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_not_modified_err(e) => {
                            return Ok(RichCardResult {
                                message_id: Some(eph_id),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_rich_rejected_err(e) => {
                            self.reject_rich(chat_id);
                        }
                        Err(ref e) if is_ephemeral_rejected_err(e) => {
                            self.reject_ephemeral(chat_id);
                        }
                        Err(_) => {}
                    }
                }
                if self.allows_ephemeral(chat_id) {
                    match self
                        .edit_ephemeral_text(chat_id, receiver_uid, eph_id, html, opts)
                        .await
                    {
                        Ok(_) => {
                            return Ok(RichCardResult {
                                message_id: Some(eph_id),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_not_modified_err(e) => {
                            return Ok(RichCardResult {
                                message_id: Some(eph_id),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_ephemeral_rejected_err(e) => {
                            self.reject_ephemeral(chat_id);
                        }
                        Err(_) => {}
                    }
                }
                // NEVER leak an existing ephemeral group card into a public group message on
                // transient edit failure (`v6:TelegramRichCard.ts:356-445`). If ephemeral is still
                // allowed, send a fresh ephemeral card instead; otherwise fail closed.
                if self.allows_ephemeral(chat_id) {
                    let mut eph_opts = opts.clone();
                    eph_opts.ephemeral_user_id = Some(receiver_uid);
                    if self.allows_rich(chat_id)
                        && let Some(rv) = &rich_val
                        && let Ok(sent) = self.send_rich_payload(chat_id, rv, &eph_opts).await
                    {
                        return Ok(RichCardResult {
                            message_id: sent.any_message_id(),
                            ephemeral: true,
                        });
                    }
                    if let Ok(sent) = self.send_message(chat_id, html, &eph_opts).await {
                        return Ok(RichCardResult {
                            message_id: sent.any_message_id(),
                            ephemeral: true,
                        });
                    }
                }
                return Ok(RichCardResult {
                    message_id: Some(eph_id),
                    ephemeral: true,
                });
            } else if edit_ref.is_none() {
                let mut eph_opts = opts.clone();
                eph_opts.ephemeral_user_id = Some(receiver_uid);
                if self.allows_rich(chat_id)
                    && let Some(rv) = &rich_val
                {
                    match self.send_rich_payload(chat_id, rv, &eph_opts).await {
                        Ok(sent) => {
                            return Ok(RichCardResult {
                                message_id: sent.any_message_id(),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_rich_rejected_err(e) => {
                            self.reject_rich(chat_id);
                        }
                        Err(ref e) if is_ephemeral_rejected_err(e) => {
                            self.reject_ephemeral(chat_id);
                        }
                        Err(_) => {}
                    }
                }
                if self.allows_ephemeral(chat_id) {
                    match self.send_message(chat_id, html, &eph_opts).await {
                        Ok(sent) => {
                            return Ok(RichCardResult {
                                message_id: sent.any_message_id(),
                                ephemeral: true,
                            });
                        }
                        Err(ref e) if is_ephemeral_rejected_err(e) => {
                            self.reject_ephemeral(chat_id);
                        }
                        Err(_) => {}
                    }
                }
            }
        }

        // Regular (non-ephemeral) delivery / edit path — strip ephemeral_user_id so fallbacks never resend it.
        // Note: `v6` (`TelegramDisplayPolicy.ts` / `TelegramKeyboard.ts`) preserves Bot API 9.4 button `style`
        // in `compatible` mode as well, only disabling `customEmoji`, `richMessage`, and `ephemeral`.
        let mut regular_opts = opts.clone();
        regular_opts.ephemeral_user_id = None;
        let regular_edit_id = edit_ref.and_then(|r| r.message_id.filter(|&id| id > 0));

        if !compatibility
            && self.allows_rich(chat_id)
            && let Some(rv) = &rich_val
        {
            if let Some(mid) = regular_edit_id {
                match self.edit_rich_payload(chat_id, mid, rv, &regular_opts).await {
                    Ok(_) => {
                        return Ok(RichCardResult {
                            message_id: Some(mid),
                            ephemeral: false,
                        });
                    }
                    Err(ref e) if is_not_modified_err(e) => {
                        return Ok(RichCardResult {
                            message_id: Some(mid),
                            ephemeral: false,
                        });
                    }
                    Err(ref e) if is_rich_rejected_err(e) => {
                        self.reject_rich(chat_id);
                    }
                    Err(ref e) if is_uneditable_err(e) => {
                        // On uneditable transition (e.g. photo -> rich), retry `sendRichMessage`
                        // and clean up the old message before ever downgrading to plain HTML
                        // (`v6:TelegramRichCard.ts:386-399`).
                        match self.send_rich_payload(chat_id, rv, &regular_opts).await {
                            Ok(sent) => {
                                let _ = self.delete_message(chat_id, mid).await;
                                return Ok(RichCardResult {
                                    message_id: sent.any_message_id(),
                                    ephemeral: false,
                                });
                            }
                            Err(ref e) if is_rich_rejected_err(e) => {
                                self.reject_rich(chat_id);
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    Err(e) => return Err(e),
                }
            } else {
                match self.send_rich_payload(chat_id, rv, &regular_opts).await {
                    Ok(sent) => {
                        return Ok(RichCardResult {
                            message_id: sent.any_message_id(),
                            ephemeral: false,
                        });
                    }
                    Err(ref e) if is_rich_rejected_err(e) => {
                        self.reject_rich(chat_id);
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        if let Some(mid) = regular_edit_id {
            match self.edit_message_text(chat_id, mid, html, &regular_opts).await {
                Ok(_) => {
                    return Ok(RichCardResult {
                        message_id: Some(mid),
                        ephemeral: false,
                    });
                }
                Err(ref e) if is_not_modified_err(e) => {
                    return Ok(RichCardResult {
                        message_id: Some(mid),
                        ephemeral: false,
                    });
                }
                Err(ref e) if is_uneditable_err(e) => {}
                Err(e) => return Err(e),
            }
        }
        let sent = match self.send_message(chat_id, html, &regular_opts).await {
            Ok(msg) => msg,
            Err(err) => {
                // Match `v6:TelegramRichCard.ts:490-509`: fall back to plain text if HTML parsing fails.
                let plain = Self::strip_html_to_plain(html);
                if plain.is_empty() {
                    return Err(err);
                }
                match self.send_plain_message(chat_id, &plain, &regular_opts).await {
                    Ok(msg) => msg,
                    Err(_) => return Err(err),
                }
            }
        };
        if let Some(old_mid) = regular_edit_id {
            let _ = self.delete_message(chat_id, old_mid).await;
        }
        Ok(RichCardResult {
            message_id: sent.any_message_id(),
            ephemeral: false,
        })
    }

/// Strips HTML tags and decodes common HTML entities for plain-text fallback when Telegram rejects HTML markup.
fn strip_html_to_plain(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .trim()
        .to_string()
}

    /// Rich-first Bot UI card delivery matching `origin/v6:src/util/TelegramRichCard.ts`.
    /// Tries `sendRichMessage` / `editMessageText({ rich_message })`, transparently falling back
    /// to standard HTML `sendMessage` / `editMessageText` if rich messages are unsupported.
    #[allow(clippy::too_many_arguments)]
    pub async fn deliver_rich_card(
        &self,
        chat_id: i64,
        html: &str,
        rich_html: Option<&str>,
        rich_payload: Option<&Value>,
        edit_message_id: Option<i64>,
        opts: &SendOptions,
        compatibility: bool,
    ) -> Result<i64, TelegramError> {
        let edit_ref = edit_message_id
            .filter(|&mid| mid > 0)
            .map(|mid| CardMessageRef::regular(chat_id, mid));
        let res = self
            .deliver_rich_card_ref(
                chat_id,
                html,
                rich_html,
                rich_payload,
                edit_ref.as_ref(),
                opts,
                compatibility,
            )
            .await?;
        Ok(res.message_id.unwrap_or(0))
    }

    pub async fn send_photo(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("photo", part);
        form = apply_media_form_opts(form, caption_html, opts, true);
        self.post_multipart("sendPhoto", form).await
    }

    pub async fn send_voice(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("voice", part);
        if let Some(dur) = duration_sec {
            form = form.text("duration", dur.to_string());
        }
        form = apply_media_form_opts(form, caption_html, opts, false);
        self.post_multipart("sendVoice", form).await
    }

    pub async fn send_document(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("document", part);
        form = apply_media_form_opts(form, caption_html, opts, false);
        self.post_multipart("sendDocument", form).await
    }

    pub async fn send_video(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.send_video_full(
            chat_id,
            file_name,
            bytes,
            duration_sec,
            None,
            None,
            None,
            None,
            caption_html,
            opts,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_video_full(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        thumbnail: Option<Vec<u8>>,
        cover: Option<Vec<u8>>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("supports_streaming", "true")
            .part("video", part);
        if let Some(dur) = duration_sec {
            form = form.text("duration", dur.to_string());
        }
        if let Some(w) = width.filter(|v| *v > 0) {
            form = form.text("width", w.to_string());
        }
        if let Some(h) = height.filter(|v| *v > 0) {
            form = form.text("height", h.to_string());
        }
        if let Some(thumb) = thumbnail.filter(|b| !b.is_empty()) {
            let tpart = Part::bytes(thumb)
                .file_name("thumb.jpg".to_string())
                .mime_str("image/jpeg")
                .map_err(|e| TelegramError::Transport(e.to_string()))?;
            form = form.text("thumbnail", "attach://video_thumb").part("video_thumb", tpart);
        }
        if let Some(cov) = cover.filter(|b| !b.is_empty()) {
            let cpart = Part::bytes(cov)
                .file_name("cover.jpg".to_string())
                .mime_str("image/jpeg")
                .map_err(|e| TelegramError::Transport(e.to_string()))?;
            form = form.text("cover", "attach://video_cover").part("video_cover", cpart);
        }
        form = apply_media_form_opts(form, caption_html, opts, true);
        self.post_multipart("sendVideo", form).await
    }

    pub async fn send_animation(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("animation", part);
        form = apply_media_form_opts(form, caption_html, opts, true);
        self.post_multipart("sendAnimation", form).await
    }

    pub async fn send_sticker(
        &self,
        chat_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part("sticker", part);
        form = apply_media_form_opts(form, None, opts, false);
        self.post_multipart("sendSticker", form).await
    }

    pub async fn send_venue(
        &self,
        chat_id: i64,
        latitude: f64,
        longitude: f64,
        title: &str,
        address: &str,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut body = json!({
            "chat_id": chat_id,
            "latitude": latitude,
            "longitude": longitude,
            "title": title,
            "address": address,
        });
        apply_json_send_opts(&mut body, opts);
        self.post_json("sendVenue", &body).await
    }

    pub async fn send_location(
        &self,
        chat_id: i64,
        latitude: f64,
        longitude: f64,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut body = json!({
            "chat_id": chat_id,
            "latitude": latitude,
            "longitude": longitude,
        });
        apply_json_send_opts(&mut body, opts);
        self.post_json("sendLocation", &body).await
    }

    pub async fn edit_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        html: &str,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        let text = format_outgoing_text(html, opts.raw_wechat_content);
        let disable_preview = opts.disable_link_preview.unwrap_or(true);
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": link_preview_options_for_html(&text, disable_preview)
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editMessageText", &body).await
    }

    pub async fn edit_message_caption(
        &self,
        chat_id: i64,
        message_id: i64,
        caption_html: &str,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.edit_message_caption_with_pos(chat_id, message_id, caption_html, opts, true)
            .await
    }

    /// Edits a media message caption while only passing `show_caption_above_media: true` for
    /// photo/video/animation (`above_media = true`) — NEVER for voice/audio/document
    /// (`v6:TelegramBotApiMessageSender.ts:215`).
    pub async fn edit_message_caption_with_pos(
        &self,
        chat_id: i64,
        message_id: i64,
        caption_html: &str,
        opts: &SendOptions,
        above_media: bool,
    ) -> Result<Value, TelegramError> {
        let cap = format_outgoing_text(caption_html, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "caption": cap,
            "parse_mode": "HTML",
        });
        if above_media {
            body["show_caption_above_media"] = json!(true);
        }
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editMessageCaption", &body).await
    }

    pub async fn edit_message_reply_markup(
        &self,
        chat_id: i64,
        message_id: i64,
        markup: Option<&InlineKeyboardMarkup>,
    ) -> Result<Value, TelegramError> {
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
        });
        if let Some(m) = markup.and_then(InlineKeyboardMarkup::to_telegram_json) {
            body["reply_markup"] = m;
        } else {
            body["reply_markup"] = json!({ "inline_keyboard": [] });
        }
        self.post_json("editMessageReplyMarkup", &body).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn edit_message_media_video(
        &self,
        chat_id: i64,
        message_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.edit_message_media_video_full(
            chat_id,
            message_id,
            file_name,
            bytes,
            duration_sec,
            None,
            None,
            None,
            None,
            caption_html,
            opts,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn edit_message_media_video_full(
        &self,
        chat_id: i64,
        message_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        duration_sec: Option<u32>,
        width: Option<u32>,
        height: Option<u32>,
        thumbnail: Option<Vec<u8>>,
        cover: Option<Vec<u8>>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut media = json!({
            "type": "video",
            "media": "attach://video_file",
            "supports_streaming": true,
        });
        if let Some(dur) = duration_sec {
            media["duration"] = json!(dur);
        }
        if let Some(w) = width.filter(|&v| v > 0) {
            media["width"] = json!(w);
        }
        if let Some(h) = height.filter(|&v| v > 0) {
            media["height"] = json!(h);
        }
        let has_thumb = thumbnail.as_ref().is_some_and(|b| !b.is_empty());
        let has_cover = cover.as_ref().is_some_and(|b| !b.is_empty());
        if has_thumb {
            media["thumbnail"] = json!("attach://thumb_file");
        }
        if has_cover {
            media["cover"] = json!("attach://cover_file");
        }
        if let Some(cap) = caption_html
            && !cap.is_empty()
        {
            media["caption"] = json!(format_outgoing_text(cap, opts.raw_wechat_content));
            media["parse_mode"] = json!("HTML");
            media["show_caption_above_media"] = json!(true);
        }
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("message_id", message_id.to_string())
            .text("media", media.to_string())
            .part("video_file", part);
        if let Some(tb) = thumbnail.filter(|b| !b.is_empty()) {
            form = form.part("thumb_file", Part::bytes(tb).file_name("thumb.jpg"));
        }
        if let Some(cb) = cover.filter(|b| !b.is_empty()) {
            form = form.part("cover_file", Part::bytes(cb).file_name("cover.jpg"));
        }
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            form = form.text("reply_markup", markup.to_string());
        } else {
            form = form.text("reply_markup", json!({ "inline_keyboard": [] }).to_string());
        }
        self.post_multipart("editMessageMedia", form).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn edit_message_media_photo(
        &self,
        chat_id: i64,
        message_id: i64,
        file_name: &str,
        bytes: Vec<u8>,
        caption_html: Option<&str>,
        opts: &SendOptions,
    ) -> Result<Value, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut media = json!({
            "type": "photo",
            "media": "attach://photo_file",
        });
        if let Some(cap) = caption_html
            && !cap.is_empty()
        {
            media["caption"] = json!(format_outgoing_text(cap, opts.raw_wechat_content));
            media["parse_mode"] = json!("HTML");
            media["show_caption_above_media"] = json!(true);
        }
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("message_id", message_id.to_string())
            .text("media", media.to_string())
            .part("photo_file", part);
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(|m| m.to_telegram_json_with_style(!opts.strip_button_styles))
        {
            form = form.text("reply_markup", markup.to_string());
        }
        self.post_multipart("editMessageMedia", form).await
    }

    pub async fn reopen_forum_topic(
        &self,
        chat_id: i64,
        message_thread_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "reopenForumTopic",
            &json!({ "chat_id": chat_id, "message_thread_id": message_thread_id }),
        )
        .await
    }

    pub async fn close_forum_topic(
        &self,
        chat_id: i64,
        message_thread_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "closeForumTopic",
            &json!({ "chat_id": chat_id, "message_thread_id": message_thread_id }),
        )
        .await
    }

    pub async fn mark_revoked(&self, chat: i64, message: i64) -> bool {
        self.mark_revoked_in_topic(chat, None, message, None).await
    }

    pub async fn mark_revoked_in_topic(
        &self,
        chat: i64,
        topic_id: Option<i64>,
        message: i64,
        text: Option<&str>,
    ) -> bool {
        self.mark_revoked_in_topic_result(chat, topic_id, message, text)
            .await
            .is_ok()
    }

    pub async fn mark_revoked_in_topic_result(
        &self,
        chat: i64,
        topic_id: Option<i64>,
        message: i64,
        text: Option<&str>,
    ) -> Result<(), TelegramError> {
        // Match `origin/v6:src/webui/telegram-recall.ts:5-24`: pass `message_thread_id`,
        // `allow_sending_without_reply: true`, and actual recall notice text, preserving
        // `TelegramError` so callers can classify `"failed"` vs `"unknown"` accurately.
        self.pace_chat(chat).await;
        let mut body = json!({
            "chat_id": chat,
            "text": text.filter(|s| !s.trim().is_empty()).unwrap_or("消息已撤回"),
            "reply_parameters": {
                "message_id": message,
                "allow_sending_without_reply": true
            }
        });
        if let Some(tid) = topic_id.filter(|&t| t > 0) {
            body["message_thread_id"] = json!(tid);
        }
        self.post_json::<TgMessage>("sendMessage", &body).await?;
        Ok(())
    }

    pub async fn set_message_reaction(
        &self,
        chat_id: i64,
        message_id: i64,
        emoji: &str,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "setMessageReaction",
            &json!({"chat_id":chat_id, "message_id":message_id,
            "reaction":[{"type":"emoji","emoji":emoji}]}),
        )
        .await
    }

    pub async fn delete_message(
        &self,
        chat_id: i64,
        message_id: i64,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "deleteMessage",
            &json!({ "chat_id": chat_id, "message_id": message_id }),
        )
        .await
    }

    pub async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
        show_alert: bool,
    ) -> Result<bool, TelegramError> {
        let mut body = json!({
            "callback_query_id": callback_query_id,
            "show_alert": show_alert,
        });
        if let Some(t) = text {
            let formatted = if is_bot_ui_emoji_enabled() {
                t.to_string()
            } else {
                strip_bot_ui_emojis(t)
            };
            body["text"] = json!(formatted);
        }
        self.post_json("answerCallbackQuery", &body).await
    }

    pub async fn answer_inline_query(
        &self,
        inline_query_id: &str,
        results: &[InlineQueryResultArticle],
        cache_time: u32,
        is_personal: bool,
    ) -> Result<bool, TelegramError> {
        let serialized: Vec<Value> = results.iter().map(|r| r.to_telegram_json()).collect();
        self.post_json(
            "answerInlineQuery",
            &json!({
                "inline_query_id": inline_query_id,
                "results": serialized,
                "cache_time": cache_time,
                "is_personal": is_personal,
            }),
        )
        .await
    }

    pub async fn set_my_commands(&self, commands: &[BotCommand]) -> Result<bool, TelegramError> {
        self.post_json("setMyCommands", &json!({ "commands": commands }))
            .await
    }

    /// Installs the owner-only private chat WebApp menu button ("控制台") for Telegram Mini App.
    pub async fn set_chat_menu_button_webapp(
        &self,
        chat_id: i64,
        text: &str,
        url: &str,
    ) -> Result<bool, TelegramError> {
        self.post_json(
            "setChatMenuButton",
            &json!({
                "chat_id": chat_id,
                "menu_button": {
                    "type": "web_app",
                    "text": text,
                    "web_app": { "url": url }
                }
            }),
        )
        .await
    }

    pub async fn edit_forum_topic(
        &self,
        chat_id: i64,
        topic_id: i64,
        name: &str,
    ) -> Result<bool, TelegramError> {
        let clipped: String = name.trim().chars().take(128).collect();
        self.post_json(
            "editForumTopic",
            &json!({
                "chat_id": chat_id,
                "message_thread_id": topic_id,
                "name": clipped,
            }),
        )
        .await
    }

    pub async fn create_forum_topic(
        &self,
        chat_id: i64,
        name: &str,
    ) -> Result<TgForumTopic, TelegramError> {
        self.pace_chat(chat_id).await;
        let clipped: String = name.chars().take(128).collect();
        self.post_json(
            "createForumTopic",
            &json!({
                "chat_id": chat_id,
                "name": if clipped.trim().is_empty() { "微信会话" } else { clipped.trim() }
            }),
        )
        .await
    }

    pub async fn delete_forum_topic(
        &self,
        chat_id: i64,
        topic_id: i64,
    ) -> Result<bool, TelegramError> {
        self.pace_chat(chat_id).await;
        self.post_json(
            "deleteForumTopic",
            &json!({
                "chat_id": chat_id,
                "message_thread_id": topic_id
            }),
        )
        .await
    }

    pub async fn export_chat_invite_link(&self, chat_id: i64) -> Result<String, TelegramError> {
        self.pace_chat(chat_id).await;
        self.post_json("exportChatInviteLink", &json!({ "chat_id": chat_id }))
            .await
    }

    pub async fn get_file(&self, file_id: &str) -> Result<TgFile, TelegramError> {
        self.post_json("getFile", &json!({ "file_id": file_id }))
            .await
    }

    /// Downloads a Telegram file with bounded backoff retry on transient network drops (e.g. ECONNRESET)
    /// and guarantees the Bot Token is never leaked in logs or error messages.
    pub async fn download_file_bytes(
        &self,
        file_id: &str,
    ) -> Result<(String, Vec<u8>), TelegramError> {
        let file = self.get_file(file_id).await?;
        let path = file.file_path.ok_or_else(|| TelegramError::Api {
            code: 400,
            description: "Telegram getFile returned no file_path".into(),
        })?;
        let url = self.file_url(&path);
        let delays = [Duration::from_millis(500), Duration::from_millis(1500)];

        for attempt in 0..=delays.len() {
            match self.http.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(bytes) => {
                        let name = path.rsplit('/').next().unwrap_or("file.bin").to_string();
                        return Ok((name, bytes.to_vec()));
                    }
                    Err(err) => {
                        let safe = self.redact(&err.to_string());
                        if attempt < delays.len() {
                            warn!(attempt = attempt + 1, err = %safe, "transient Telegram file read failure, retrying");
                            tokio::time::sleep(delays[attempt]).await;
                            continue;
                        }
                        return Err(TelegramError::Transport(safe));
                    }
                },
                Ok(resp) => {
                    let status = resp.status().as_u16() as i64;
                    if status >= 500 && attempt < delays.len() {
                        warn!(
                            attempt = attempt + 1,
                            status, "Telegram file server error, retrying"
                        );
                        tokio::time::sleep(delays[attempt]).await;
                        continue;
                    }
                    return Err(TelegramError::Api {
                        code: status,
                        description: format!("file download HTTP {status}"),
                    });
                }
                Err(err) => {
                    let safe = self.redact(&err.to_string());
                    if attempt < delays.len() {
                        warn!(attempt = attempt + 1, err = %safe, "transient Telegram file download error, retrying");
                        tokio::time::sleep(delays[attempt]).await;
                        continue;
                    }
                    return Err(TelegramError::Transport(safe));
                }
            }
        }
        unreachable!()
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
                let mut out = serde_json::Map::with_capacity(map.len());
                for (k, val) in map {
                    let next = match k.as_str() {
                        "type" | "style" | "url" | "callback_data" | "id" | "media" => val.clone(),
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
