use serde::{Deserialize, Serialize};

/// Account session persisted across restarts (keeps DeviceID/DeviceName stable to avoid risk control).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSession {
    pub wxid: String,
    pub nickname: String,
    pub device_type: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactKind {
    Personal,
    Enterprise,
    Official,
    Room,
}

impl ContactKind {
    pub fn classify(wxid: &str, verify_flag: Option<i32>) -> Self {
        if wxid.ends_with("@chatroom") {
            Self::Room
        } else if wxid.ends_with("@openim") {
            Self::Enterprise
        } else if verify_flag.is_some_and(|v| (v & 8) != 0) {
            Self::Official
        } else {
            Self::Personal
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Enterprise => "enterprise",
            Self::Official => "official",
            Self::Room => "room",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "enterprise" => Self::Enterprise,
            "official" => Self::Official,
            "room" => Self::Room,
            _ => Self::Personal,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contact {
    pub wxid: String,
    pub nickname: String,
    pub remark: String,
    pub alias: String,
    pub avatar_url: String,
    pub verify_flag: Option<i32>,
    pub kind: ContactKind,
    pub updated_at: i64,
}

impl Contact {
    pub fn display_name(&self) -> &str {
        if !self.remark.trim().is_empty() {
            self.remark.trim()
        } else if !self.nickname.trim().is_empty() {
            self.nickname.trim()
        } else {
            &self.wxid
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Room {
    pub chatroom_id: String,
    pub name: String,
    pub remark: String,
    pub avatar_url: String,
    pub member_count: i32,
    pub updated_at: i64,
}

impl Room {
    pub fn display_name(&self) -> &str {
        if !self.remark.trim().is_empty() {
            self.remark.trim()
        } else if !self.name.trim().is_empty() {
            self.name.trim()
        } else {
            &self.chatroom_id
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomMember {
    pub chatroom_id: String,
    pub wxid: String,
    pub nickname: String,
    pub display_name: String,
}

impl RoomMember {
    pub fn best_name(&self) -> &str {
        if !self.display_name.trim().is_empty() {
            self.display_name.trim()
        } else if !self.nickname.trim().is_empty() {
            self.nickname.trim()
        } else {
            &self.wxid
        }
    }
}

/// Maps a WeChat conversation (wxid or @chatroom) to a Telegram chat (and optional Forum topic).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Binding {
    pub wxid: String,
    pub tg_chat_id: i64,
    pub tg_topic_id: Option<i64>,
    pub title: String,
    pub is_room: bool,
    pub enabled: bool,
    #[serde(default)]
    pub forward_others: bool,
    #[serde(default)]
    pub avatar_hash: String,
    pub updated_at: i64,
}

/// Bidirectional message ID mapping for replies, quotes, and revokes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageLink {
    pub wx_msg_id: String,
    pub wx_conversation_id: String,
    #[serde(default)]
    pub wx_sender_id: String,
    #[serde(default)]
    pub wx_client_msg_id: Option<i64>,
    pub tg_chat_id: i64,
    pub tg_topic_id: Option<i64>,
    pub tg_message_id: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    WechatToTelegram,
    TelegramToWechat,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordAttachmentRef {
    pub id: String,
    pub kind: String, // "image" | "file" | "video"
    pub title: String,
    pub file_name: String,
    pub data_id: String,
    pub cdn_url: String,
    pub cdn_key: String,
    pub data_len: u64,
    pub full_md5: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordEntry {
    pub index: usize,
    pub sender_key: String,
    pub sender_name: String,
    pub day: String,
    pub time: String,
    pub body_html: String,
    pub image_id: Option<String>,
    pub is_image_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRecord {
    pub title: Option<String>,
    pub entries: Vec<RecordEntry>,
    pub attachments: Vec<RecordAttachmentRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageContent {
    Text {
        text: String,
    },
    Image {
        xml: String,
        #[serde(default)]
        aes_key: String,
        #[serde(default)]
        cdn_url: String,
        #[serde(default)]
        length: u64,
    },
    Voice {
        xml: String,
        duration_ms: u32,
        buf_id: String,
        length: u64,
    },
    Video {
        xml: String,
        duration_sec: u32,
        length: u64,
    },
    File {
        title: String,
        attach_id: String,
        file_ext: String,
        total_len: u64,
        aes_key: String,
        cdn_url: String,
        xml: String,
    },
    Quote {
        text: String,
        refer_msg_id: String,
        refer_sender_id: String,
        refer_sender_name: String,
        refer_content: String,
        refer_type: i32,
    },
    ChatRecord {
        record: ChatRecord,
        raw_xml: String,
    },
    Link {
        title: String,
        description: String,
        url: String,
    },
    MiniApp {
        title: String,
    },
    Revoke {
        target_msg_id: String,
        replace_text: String,
    },
    Unsupported {
        msg_type: i32,
        label: String,
    },
}

/// Unified inbound WeChat message normalized from wx2tg-server AddMsg.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanonicalMessage {
    pub new_msg_id: String,
    pub msg_id: i64,
    pub conversation_id: String,
    pub sender_id: String,
    pub is_room: bool,
    pub is_self: bool,
    pub create_time: i64,
    pub push_content: Option<String>,
    pub raw_content: String,
    pub content: MessageContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    Pending,
    Sending,
    Sent,
    Failed,
}

impl OutboxStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "sending" => Self::Sending,
            "sent" => Self::Sent,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }
}

/// Durable outbox entry for reliable WeChat -> Telegram delivery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboxItem {
    pub id: i64,
    pub dedup_key: String,
    pub wx_msg_id: String,
    pub wx_conversation_id: String,
    pub tg_chat_id: i64,
    pub tg_topic_id: Option<i64>,
    pub reply_to_tg_msg_id: Option<i64>,
    pub payload_json: String,
    pub status: OutboxStatus,
    pub attempts: i32,
    pub next_retry_at: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TelegramDeliveryPayload {
    HtmlText {
        html: String,
    },
    RichRecord {
        rich_html: String,
        compat_html: String,
        /// Optional inline photos encoded as base64 JPEG (id -> base64)
        #[serde(default)]
        inline_photos: Vec<InlinePhotoPayload>,
    },
    Photo {
        caption_html: Option<String>,
        file_name: String,
        data_b64: String,
    },
    Voice {
        caption_html: Option<String>,
        file_name: String,
        duration_sec: Option<u32>,
        data_b64: String,
    },
    Document {
        caption_html: Option<String>,
        file_name: String,
        data_b64: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InlinePhotoPayload {
    pub id: String,
    pub file_name: String,
    pub data_b64: String,
}

/// Full runtime configuration matching `v6` `configuration` table (both SQLite and PostgreSQL).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotRuntimeConfig {
    pub chat_id: i64,
    pub bot_id: i64,
    pub compression: bool,
    pub use_file_helper: bool,
    pub receive_public_account: bool,
    pub emoji_picture: bool,
    pub self_message: bool,
    pub sync_wechat: bool,
    pub delete_avatar_notices: bool,
    pub delete_title_notices: bool,
    pub auto_transcript: bool,
    pub only_receive_official_notify: bool,
    pub language: String,
    pub ai_context_limit: i32,
    pub bot_ui_emoji: bool,
    pub collapse_consecutive_sender: bool,
    pub auto_archive: bool,
    pub forum_topics_mode: String,
    pub onboarding_completed: bool,
}

impl Default for BotRuntimeConfig {
    fn default() -> Self {
        Self {
            chat_id: 0,
            bot_id: 0,
            compression: false,
            use_file_helper: false,
            receive_public_account: false,
            emoji_picture: false,
            self_message: true,
            sync_wechat: true,
            delete_avatar_notices: false,
            delete_title_notices: false,
            auto_transcript: false,
            only_receive_official_notify: false,
            language: "zh".to_string(),
            ai_context_limit: 20,
            bot_ui_emoji: true,
            collapse_consecutive_sender: true,
            auto_archive: false,
            forum_topics_mode: "off".to_string(),
            onboarding_completed: false,
        }
    }
}

/// WebUI / WeChat unified inbox message row (100% compatible with `v6` `inbox` table).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxMessage {
    pub id: i64,
    pub request_id: Option<String>,
    pub wxid: String,
    pub remote_id: Option<String>,
    pub sender_id: Option<String>,
    pub sender_name: Option<String>,
    pub body: String,
    pub direction: String,
    pub msg_type: Option<String>,
    pub status: String,
    pub timestamp: i64,
    pub attachment_id: Option<String>,
    pub telegram_status: Option<String>,
    pub source: Option<String>,
    pub details: Option<String>,
    pub body_format: Option<String>,
    pub hidden: i32,
    pub revoke_status: Option<String>,
    pub revoked_at: Option<i64>,
}

/// Aggregated conversation summary for WebUI recents sidebar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationSummary {
    pub wxid: String,
    pub last_message_id: i64,
    pub last_body: String,
    pub last_type: Option<String>,
    pub last_sender_name: Option<String>,
    pub last_direction: String,
    pub last_timestamp: i64,
    pub message_count: i64,
}

/// Blacklist entry compatible with `v6` `blacklist` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlacklistEntry {
    pub wxid: String,
    pub name: String,
    pub kind: i32,
    pub note: String,
    pub source: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Summary of bindings synchronized from legacy `v6` tables (`bind_group`, `chat_topic`, `official_account_topic`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct V6ImportSummary {
    pub bind_group_imported: usize,
    pub chat_topic_imported: usize,
    pub official_topic_imported: usize,
}
