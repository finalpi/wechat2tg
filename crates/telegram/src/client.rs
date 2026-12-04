use crate::types::{TgFile, TgForumTopic, TgMessage, TgResponse, TgUpdate, TgUser};
use reqwest::Client;
use reqwest::multipart::{Form, Part};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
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
    #[error("Telegram network error: {0}")]
    Transport(String),
}

impl TelegramError {
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Transport(_) | Self::Api { code: 500..=599, .. }
        )
    }

    pub fn retry_delay_secs(&self, attempt: i32) -> u64 {
        match self {
            Self::RateLimited { retry_after_sec, .. } => (*retry_after_sec).max(1),
            _ => (2u64.saturating_pow(attempt.clamp(0, 6) as u32)).min(60),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SendOptions {
    pub topic_id: Option<i64>,
    pub reply_to_message_id: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct RichMediaAttachment {
    pub id: String,
    pub file_name: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct TelegramClient {
    token: String,
    api_base: String,
    http: Client,
    chat_pace: Arc<Mutex<HashMap<i64, Instant>>>,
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
        let min_gap = Duration::from_millis(350);
        let wait_until = {
            let mut map = self.chat_pace.lock().await;
            let now = Instant::now();
            let next = map
                .get(&chat_id)
                .copied()
                .map(|last| (last + min_gap).max(now))
                .unwrap_or(now);
            map.insert(chat_id, next);
            next
        };
        if let Some(delay) = wait_until.checked_duration_since(Instant::now())
            && !delay.is_zero()
        {
            tokio::time::sleep(delay).await;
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
            .map_err(|e| TelegramError::Transport(self.redact(&e.to_string())))?;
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
            .map_err(|e| TelegramError::Transport(self.redact(&e.to_string())))?;
        self.parse_response(method, resp).await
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
        let parsed: TgResponse<T> = serde_json::from_slice(&bytes).map_err(|e| {
            TelegramError::Transport(format!("invalid JSON from {method} (HTTP {status}): {e}"))
        })?;
        if parsed.ok
            && let Some(result) = parsed.result
        {
            return Ok(result);
        }
        let code = parsed.error_code.unwrap_or(status);
        let desc = self.redact(parsed.description.as_deref().unwrap_or("unknown error"));
        if code == 429 {
            return Err(TelegramError::RateLimited {
                retry_after_sec: parsed.parameters.and_then(|p| p.retry_after).unwrap_or(5),
                description: desc,
            });
        }
        if method == "sendRichMessage" && is_rich_unsupported(code, &desc) {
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

    pub async fn get_updates(
        &self,
        offset: i64,
        timeout_sec: u64,
    ) -> Result<Vec<TgUpdate>, TelegramError> {
        let resp = self
            .http
            .post(self.method_url("getUpdates"))
            .timeout(Duration::from_secs(timeout_sec + 15))
            .json(&json!({
                "offset": offset,
                "timeout": timeout_sec,
                "allowed_updates": ["message"]
            }))
            .send()
            .await
            .map_err(|e| TelegramError::Transport(self.redact(&e.to_string())))?;
        self.parse_response("getUpdates", resp).await
    }

    pub async fn send_message(
        &self,
        chat_id: i64,
        html: &str,
        opts: &SendOptions,
    ) -> Result<TgMessage, TelegramError> {
        self.pace_chat(chat_id).await;
        let mut body = json!({
            "chat_id": chat_id,
            "text": html,
            "parse_mode": "HTML",
            "link_preview_options": { "is_disabled": true }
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
        form = apply_media_form_opts(form, caption_html, opts);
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
        form = apply_media_form_opts(form, caption_html, opts);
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
        form = apply_media_form_opts(form, caption_html, opts);
        self.post_multipart("sendDocument", form).await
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

    pub async fn get_file(&self, file_id: &str) -> Result<TgFile, TelegramError> {
        self.post_json("getFile", &json!({ "file_id": file_id })).await
    }

    /// Downloads a Telegram file with bounded backoff retry on transient network drops (e.g. ECONNRESET)
    /// and guarantees the Bot Token is never leaked in logs or error messages.
    pub async fn download_file_bytes(&self, file_id: &str) -> Result<(String, Vec<u8>), TelegramError> {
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
                        warn!(attempt = attempt + 1, status, "Telegram file server error, retrying");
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

fn apply_media_form_opts(mut form: Form, caption_html: Option<&str>, opts: &SendOptions) -> Form {
    if let Some(cap) = caption_html
        && !cap.is_empty()
    {
        form = form
            .text("caption", cap.to_string())
            .text("parse_mode", "HTML");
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
    fn rich_unsupported_detection_and_retry_classification() {
        assert!(is_rich_unsupported(404, "Not Found"));
        assert!(is_rich_unsupported(400, "Bad Request: sendRichMessage is unsupported"));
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
}
