use crate::bot_ui_emoji::{is_bot_ui_emoji_enabled, strip_bot_ui_emojis};
#[path = "album.rs"]
mod album;
#[path = "sticker_collection.rs"]
mod sticker_collection;
use crate::types::{
    BotCommand, InlineKeyboardMarkup, InlineQueryResultArticle, TgFile, TgForumTopic, TgMessage,
    TgResponse, TgUpdate, TgUser,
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
}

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
        })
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
        if attachments.is_empty() {
            let mut body = json!({
                "chat_id": chat_id,
                "rich_message": {
                    "html": rich_html,
                    "skip_entity_detection": true
                }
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
                .and_then(InlineKeyboardMarkup::to_telegram_json)
            {
                body["reply_markup"] = markup;
            }
            return self.post_json("sendRichMessage", &body).await;
        }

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
        let rich = json!({
            "html": rich_html,
            "media": media,
            "skip_entity_detection": true
        });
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
            .and_then(InlineKeyboardMarkup::to_telegram_json)
        {
            form = form.text("reply_markup", markup.to_string());
        }
        for a in attachments {
            let field = format!("img_{}", a.id);
            let part = Part::bytes(a.bytes.clone())
                .file_name(a.file_name.clone())
                .mime_str("image/jpeg")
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
        let mut body = json!({
            "chat_id": chat_id,
            "rich_message": rich_message,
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
            .and_then(InlineKeyboardMarkup::to_telegram_json)
        {
            body["reply_markup"] = markup;
        }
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
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "rich_message": rich_message,
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(InlineKeyboardMarkup::to_telegram_json)
        {
            body["reply_markup"] = markup;
        }
        self.post_json("editMessageText", &body).await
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
        if !compatibility {
            let rich_val = if let Some(p) = rich_payload {
                Some(p.clone())
            } else {
                rich_html.map(|rh| {
                    json!({
                        "html": format_outgoing_text(rh, opts.raw_wechat_content),
                        "skip_entity_detection": true,
                    })
                })
            };
            if let Some(rv) = rich_val {
                if let Some(mid) = edit_message_id {
                    match self.edit_rich_payload(chat_id, mid, &rv, opts).await {
                        Ok(_) => return Ok(mid),
                        Err(TelegramError::Api { description, .. })
                            if description
                                .to_ascii_lowercase()
                                .contains("message is not modified") =>
                        {
                            return Ok(mid);
                        }
                        Err(_) => {
                            // Fall through to HTML edit / send below.
                        }
                    }
                } else if let Ok(sent) = self.send_rich_payload(chat_id, &rv, opts).await {
                    return Ok(sent.message_id);
                }
            }
        }
        if let Some(mid) = edit_message_id {
            match self.edit_message_text(chat_id, mid, html, opts).await {
                Ok(_) => return Ok(mid),
                Err(TelegramError::Api { description, .. })
                    if description
                        .to_ascii_lowercase()
                        .contains("message is not modified") =>
                {
                    return Ok(mid);
                }
                Err(_) => {
                    // Fall through to sending a fresh message if the original cannot be edited.
                }
            }
        }
        let sent = self.send_message(chat_id, html, opts).await?;
        Ok(sent.message_id)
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
        self.pace_chat(chat_id).await;
        let part = Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .text("supports_streaming", "true")
            .part("video", part);
        if let Some(dur) = duration_sec {
            form = form.text("duration", dur.to_string());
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
            .and_then(InlineKeyboardMarkup::to_telegram_json)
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
        let cap = format_outgoing_text(caption_html, opts.raw_wechat_content);
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "caption": cap,
            "parse_mode": "HTML",
        });
        if let Some(markup) = opts
            .reply_markup
            .as_ref()
            .and_then(InlineKeyboardMarkup::to_telegram_json)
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

    pub async fn mark_revoked(&self, chat: i64, message: i64) -> bool {
        let opts = SendOptions::default();
        if self
            .edit_message_text(chat, message, "[消息已撤回]", &opts)
            .await
            .is_ok()
        {
            return true;
        }
        self.edit_message_caption(chat, message, "[消息已撤回]", &opts)
            .await
            .is_ok()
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
        .and_then(InlineKeyboardMarkup::to_telegram_json)
    {
        body["reply_markup"] = markup;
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
        .and_then(InlineKeyboardMarkup::to_telegram_json)
    {
        form = form.text("reply_markup", markup.to_string());
    }
    form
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
}
