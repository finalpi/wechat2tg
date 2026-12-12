use crate::bot_ui_emoji::format_bot_ui_button_text;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgResponse<T> {
    pub ok: bool,
    pub result: Option<T>,
    pub error_code: Option<i64>,
    pub description: Option<String>,
    pub parameters: Option<TgResponseParams>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgResponseParams {
    pub retry_after: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgUser {
    pub id: i64,
    pub is_bot: bool,
    pub first_name: String,
    pub last_name: Option<String>,
    pub username: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgChat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: Option<String>,
    pub is_forum: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgPhotoSize {
    pub file_id: String,
    pub width: i32,
    pub height: i32,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgVoice {
    pub file_id: String,
    pub duration: u32,
    pub mime_type: Option<String>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgDocument {
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgVideo {
    pub file_id: String,
    pub width: i32,
    pub height: i32,
    pub duration: u32,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgAnimation {
    pub file_id: String,
    pub width: i32,
    pub height: i32,
    pub duration: u32,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgSticker {
    pub file_id: String,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub is_animated: bool,
    #[serde(default)]
    pub is_video: bool,
    pub emoji: Option<String>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgAudio {
    pub file_id: String,
    pub duration: u32,
    pub performer: Option<String>,
    pub title: Option<String>,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgVideoNote {
    pub file_id: String,
    pub length: i32,
    pub duration: u32,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgContact {
    pub phone_number: String,
    pub first_name: String,
    pub last_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgLocation {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgVenue {
    pub location: TgLocation,
    pub title: String,
    pub address: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgMessageEntity {
    #[serde(rename = "type")]
    pub kind: String,
    pub offset: usize,
    pub length: usize,
    pub url: Option<String>,
    pub custom_emoji_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgMessage {
    #[serde(default)]
    pub has_protected_content: bool,
    pub message_id: i64,
    pub message_thread_id: Option<i64>,
    pub from: Option<TgUser>,
    pub chat: TgChat,
    pub date: i64,
    pub text: Option<String>,
    pub caption: Option<String>,
    pub entities: Option<Vec<TgMessageEntity>>,
    pub caption_entities: Option<Vec<TgMessageEntity>>,
    pub photo: Option<Vec<TgPhotoSize>>,
    pub voice: Option<TgVoice>,
    pub audio: Option<TgAudio>,
    pub video: Option<TgVideo>,
    pub video_note: Option<TgVideoNote>,
    pub animation: Option<TgAnimation>,
    pub sticker: Option<TgSticker>,
    pub document: Option<TgDocument>,
    pub location: Option<TgLocation>,
    pub venue: Option<TgVenue>,
    pub contact: Option<TgContact>,
    pub media_group_id: Option<String>,
    #[serde(default, deserialize_with = "parse_telegram_reply")]
    pub reply_to_message: Option<Box<TgMessage>>,
}

fn parse_telegram_reply<'de,D: serde::Deserializer<'de>>(deserializer:D) -> Result<Option<Box<TgMessage>>,D::Error> {
    let Some(value)=Option::<serde_json::Value>::deserialize(deserializer)? else {return Ok(None)};
    if ["forum_topic_created", "forum_topic_edited", "forum_topic_closed", "forum_topic_reopened",
        "general_forum_topic_hidden", "general_forum_topic_unhidden"]
        .iter().any(|name|value.get(*name).is_some()) {return Ok(None);}
    serde_json::from_value(value).map(Some).map_err(serde::de::Error::custom)
}

impl TgMessage {
    /// Telegram inserts a synthetic reply to the topic's creation service message.
    pub fn real_reply(&self) -> Option<&TgMessage> {
        self.reply_to_message.as_deref().filter(|reply| {
            reply.chat.id == self.chat.id && self.message_thread_id != Some(reply.message_id)
        })
    }
}

#[cfg(test)]
mod reply_scope {
    use super::*;
    #[test]
    fn ignores_topic_roots_and_service_replies() {
        let mut data = serde_json::json!({"message_id":8,"date":10,"chat":{"id":-42,"type":"supergroup"},
            "message_thread_id":7,"reply_to_message":{"message_id":7,"date":10,"chat":{"id":-42,"type":"supergroup"}}});
        assert!(serde_json::from_value::<TgMessage>(data.clone()).unwrap().real_reply().is_none());
        data["reply_to_message"]["message_id"]=serde_json::json!(4);
        assert!(serde_json::from_value::<TgMessage>(data.clone()).unwrap().real_reply().is_some());
        data["reply_to_message"]["forum_topic_edited"]=serde_json::json!({});
        assert!(serde_json::from_value::<TgMessage>(data).unwrap().real_reply().is_none());
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgCallbackQuery {
    pub id: String,
    pub from: TgUser,
    pub message: Option<TgMessage>,
    pub inline_message_id: Option<String>,
    pub data: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgInlineQuery {
    pub id: String,
    pub from: TgUser,
    pub query: String,
    pub offset: String,
    pub chat_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgUpdate {
    pub message_reaction: Option<TgMessageReaction>,
    pub update_id: i64,
    pub message: Option<TgMessage>,
    pub callback_query: Option<TgCallbackQuery>,
    pub inline_query: Option<TgInlineQuery>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgFile {
    pub file_id: String,
    pub file_size: Option<u64>,
    pub file_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TgMessageReaction {
    pub chat: TgChat,
    pub message_id: i64,
    pub date: i64,
    pub user: Option<TgUser>,
    pub actor_chat: Option<serde_json::Value>,
    pub old_reaction: Vec<serde_json::Value>,
    pub new_reaction: Vec<serde_json::Value>,
}

impl TgMessageReaction {
    pub fn new_owner_thumb(&self, owner: i64, since: i64) -> bool {
        let thumbs = |v: &serde_json::Value| v["type"] == "emoji" && v["emoji"] == "👍";
        owner > 0 && self.date >= since && self.actor_chat.is_none()
            && self.user.as_ref().is_some_and(|u| u.id == owner)
            && self.new_reaction.iter().any(thumbs)
            && !self.old_reaction.iter().any(thumbs)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct TgForumTopic {
    pub message_thread_id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotCommand {
    pub command: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineButtonAction {
    Callback(String),
    Url(String),
    CopyText(String),
    SwitchInlineCurrentChat(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineButton {
    pub text: String,
    pub action: InlineButtonAction,
    pub style: Option<String>,
}

impl InlineButton {
    pub fn callback(text: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            action: InlineButtonAction::Callback(data.into()),
            style: None,
        }
    }

    pub fn url(text: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            action: InlineButtonAction::Url(url.into()),
            style: None,
        }
    }

    pub fn copy_text(text: impl Into<String>, copy: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            action: InlineButtonAction::CopyText(copy.into()),
            style: None,
        }
    }

    pub fn switch_inline_current(text: impl Into<String>, query: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            action: InlineButtonAction::SwitchInlineCurrentChat(query.into()),
            style: None,
        }
    }

    pub fn with_style(mut self, style: impl Into<String>) -> Self {
        let s = style.into();
        if matches!(s.as_str(), "primary" | "success" | "danger") {
            self.style = Some(s);
        }
        self
    }

    pub fn to_telegram_json(&self) -> Option<Value> {
        if self.text.trim().is_empty() {
            return None;
        }
        let mut obj = match &self.action {
            InlineButtonAction::Callback(data) => {
                if data.is_empty() || data.len() > 64 {
                    return None;
                }
                let text = format_bot_ui_button_text(&self.text, Some(data));
                json!({ "text": text, "callback_data": data })
            }
            InlineButtonAction::Url(url) => {
                if !is_safe_inline_url(url) {
                    return None;
                }
                let text = format_bot_ui_button_text(&self.text, None);
                json!({ "text": text, "url": url })
            }
            InlineButtonAction::CopyText(copy) => {
                if copy.is_empty() || copy.len() > 256 {
                    return None;
                }
                let text = format_bot_ui_button_text(&self.text, None);
                json!({ "text": text, "copy_text": { "text": copy } })
            }
            InlineButtonAction::SwitchInlineCurrentChat(q) => {
                let text = format_bot_ui_button_text(&self.text, None);
                json!({ "text": text, "switch_inline_query_current_chat": q })
            }
        };
        if let Some(style) = &self.style {
            obj["style"] = json!(style);
        }
        Some(obj)
    }
}

#[derive(Debug, Clone, Default)]
pub struct InlineKeyboardMarkup {
    pub rows: Vec<Vec<InlineButton>>,
}

impl InlineKeyboardMarkup {
    pub fn single_row(buttons: Vec<InlineButton>) -> Self {
        Self {
            rows: vec![buttons],
        }
    }

    pub fn to_telegram_json(&self) -> Option<Value> {
        let rows: Vec<Vec<Value>> = self
            .rows
            .iter()
            .map(|row| row.iter().filter_map(InlineButton::to_telegram_json).collect())
            .filter(|r: &Vec<Value>| !r.is_empty())
            .collect();
        if rows.is_empty() {
            None
        } else {
            Some(json!({ "inline_keyboard": rows }))
        }
    }
}

#[derive(Debug, Clone)]
pub struct InlineQueryResultArticle {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub message_text_html: String,
    pub reply_markup: Option<InlineKeyboardMarkup>,
}

impl InlineQueryResultArticle {
    pub fn to_telegram_json(&self) -> Value {
        let mut obj = json!({
            "type": "article",
            "id": self.id,
            "title": self.title,
            "input_message_content": {
                "message_text": self.message_text_html,
                "parse_mode": "HTML"
            }
        });
        if let Some(desc) = &self.description {
            obj["description"] = json!(desc);
        }
        if let Some(markup) = self
            .reply_markup
            .as_ref()
            .and_then(InlineKeyboardMarkup::to_telegram_json)
        {
            obj["reply_markup"] = markup;
        }
        obj
    }
}

pub fn is_safe_inline_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none()
}
