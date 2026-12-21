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

/// Normalizes a raw server `VerifyFlag` integer into a valid non-negative 32-bit flag.
/// Missing, negative, or out-of-range values return `None` (unknown) — never defaulted to 0.
pub fn normalize_verify_flag(raw: i64) -> Option<i32> {
    if (0..=i64::from(i32::MAX)).contains(&raw) {
        Some(raw as i32)
    } else {
        None
    }
}

/// Authoritative WeChat official-account classification using `MM_USERATTRVERIFYFALG_BIZ_BRAND` (`0x8`).
///
/// Exact parity with `origin/v6` (`docs/official-account-classification.md`):
/// - `0, 1, 2, 4, 16` => `Some(false)` (NOT official)
/// - `8, 24, 56, 136, 1048` => `Some(true)` (official)
/// - `None` or negative => `None` (unknown; MUST NOT be treated as personal)
pub fn is_official_verify_flag(verify_flag: Option<i32>) -> Option<bool> {
    let flag = verify_flag?;
    if flag < 0 {
        return None;
    }
    Some((flag & 8) != 0)
}

impl ContactKind {
    pub fn classify(wxid: &str, verify_flag: Option<i32>) -> Self {
        if wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom") {
            Self::Room
        } else if wxid.ends_with("@openim") {
            Self::Enterprise
        } else if is_official_verify_flag(verify_flag) == Some(true) {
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
    pub kind: String, // "image" | "file" | "video" | "emoji"
    pub title: String,
    pub file_name: String,
    pub data_id: String,
    pub cdn_url: String,
    pub cdn_key: String,
    pub data_len: u64,
    pub full_md5: String,
    #[serde(default)]
    pub tp_url: String,
    #[serde(default)]
    pub auth_key: String,
    #[serde(default)]
    pub encrypt_url: String,
    #[serde(default)]
    pub extern_url: String,
    #[serde(default)]
    pub thumb_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordEntry {
    pub index: usize,
    pub sender_key: String,
    pub sender_name: String,
    pub day: String,
    pub time: String,
    #[serde(default)]
    pub unix_ts: Option<i64>,
    pub body_html: String,
    pub image_id: Option<String>,
    pub is_image_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NestedChatRecord {
    pub id: String,
    pub title: String,
    pub raw_xml: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRecord {
    pub title: Option<String>,
    pub entries: Vec<RecordEntry>,
    pub attachments: Vec<RecordAttachmentRef>,
    #[serde(default)]
    pub nested_records: Vec<NestedChatRecord>,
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
        thumb_url: String,
        #[serde(default)]
        length: u64,
        #[serde(default)]
        hd_url: String,
        #[serde(default)]
        hd_length: u64,
        #[serde(default)]
        tp_url: String,
        #[serde(default)]
        tp_mid_url: String,
        #[serde(default)]
        tp_thumb_url: String,
        #[serde(default)]
        tp_thumb_aes_key: String,
        #[serde(default)]
        tp_auth_key: String,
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
        #[serde(default)]
        aes_key: String,
        #[serde(default)]
        cdn_url: String,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
        #[serde(default)]
        thumb_b64: String,
        #[serde(default)]
        tp_url: String,
        #[serde(default)]
        tp_auth_key: String,
    },
    File {
        title: String,
        attach_id: String,
        file_ext: String,
        total_len: u64,
        aes_key: String,
        cdn_url: String,
        xml: String,
        #[serde(default)]
        tp_url: String,
        #[serde(default)]
        tp_auth_key: String,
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
        #[serde(default)]
        cover_url: String,
    },
    MiniApp {
        #[serde(default)]
        app_name: String,
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        web_url: Option<String>,
    },
    Location {
        latitude: f64,
        longitude: f64,
        wgs84_lat: f64,
        wgs84_lon: f64,
        poi_name: String,
        label: String,
    },
    Sticker {
        md5: String,
        cdn_url: String,
        encrypt_url: String,
        aes_key: String,
        width: u32,
        height: u32,
        xml: String,
        #[serde(default)]
        tp_url: String,
        #[serde(default)]
        tp_auth_key: String,
        #[serde(default)]
        extern_url: String,
        #[serde(default)]
        thumb_url: String,
    },
    Channels {
        nickname: String,
        description: String,
        cover_url: String,
        object_id: String,
        #[serde(default)]
        duration_sec: u32,
        #[serde(default)]
        is_live: bool,
    },
    OfficialArticles {
        articles: Vec<crate::cards::OfficialArticleItem>,
    },
    RedPacket {
        send_id: String,
        native_url: String,
        wishing: String,
        title: String,
        scene_id: String,
        cover_url: Option<String>,
        xml: String,
        #[serde(default)]
        is_wecom: bool,
    },
    Transfer {
        transfer_id: String,
        transaction_id: String,
        fee_desc: String,
        pay_memo: String,
        pay_sub_type: i32,
        invalid_time: String,
        payer_username: String,
        #[serde(default)]
        receiver_username: String,
    },
    FriendCard {
        username: String,
        nickname: String,
        alias: String,
        province: String,
        city: String,
        #[serde(default)]
        avatar_url: String,
        #[serde(default)]
        antispam_ticket: String,
        #[serde(default)]
        scene: i32,
    },
    FriendRequest {
        from_username: String,
        from_nickname: String,
        content: String,
        encrypt_username: String,
        ticket: String,
        scene: i32,
    },
    Pat {
        text: String,
    },
    Solitaire {
        title: String,
        items: Vec<String>,
        raw_text: String,
        #[serde(default)]
        raw_xml: String,
    },
    CallStatus {
        text: String,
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
    #[serde(default)]
    pub msg_source: Option<String>,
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
    Unknown,
    Cancelled,
}

impl OutboxStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "sending" => Self::Sending,
            "sent" => Self::Sent,
            "failed" => Self::Failed,
            "pending" => Self::Pending,
            "cancelled" => Self::Cancelled,
            _ => Self::Unknown,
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
pub struct OutboxButton {
    pub text: String,
    #[serde(default)]
    pub callback_data: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub copy_text: Option<String>,
    #[serde(default)]
    pub style: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TelegramDeliveryPayload {
    HtmlText {
        html: String,
        #[serde(default)]
        buttons: Vec<Vec<OutboxButton>>,
        #[serde(default)]
        enable_link_preview: bool,
        #[serde(default)]
        raw_wechat_content: bool,
    },
    RichRecord {
        #[serde(default)]
        buttons: Vec<Vec<OutboxButton>>,
        #[serde(default)]
        fallback_buttons: Vec<Vec<OutboxButton>>,
        rich_html: String,
        compat_html: String,
        /// Optional inline photos encoded as base64 JPEG (id -> base64)
        #[serde(default)]
        inline_photos: Vec<InlinePhotoPayload>,
    },
    Photo {
        caption_html: Option<String>,
        file_name: String,
        #[serde(default)]
        data_b64: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spool_id: Option<String>,
        #[serde(default)]
        buttons: Vec<Vec<OutboxButton>>,
    },
    Voice {
        caption_html: Option<String>,
        file_name: String,
        duration_sec: Option<u32>,
        data_b64: String,
        #[serde(default)]
        buttons: Vec<Vec<OutboxButton>>,
        #[serde(default)]
        auto_transcript_talker: Option<String>,
        #[serde(default)]
        auto_transcript_inbox_id: Option<i64>,
    },
    Video {
        caption_html: Option<String>,
        file_name: String,
        duration_sec: Option<u32>,
        #[serde(default)]
        data_b64: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spool_id: Option<String>,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        thumb_b64: Option<String>,
        #[serde(default)]
        cover_b64: Option<String>,
    },
    Animation {
        caption_html: Option<String>,
        file_name: String,
        #[serde(default)]
        data_b64: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spool_id: Option<String>,
    },
    Sticker {
        file_name: String,
        data_b64: String,
    },
    Venue {
        latitude: f64,
        longitude: f64,
        title: String,
        address: String,
        #[serde(default)]
        buttons: Vec<Vec<OutboxButton>>,
    },
    SpoolDocument {
        caption_html: Option<String>,
        file_name: String,
        spool_id: String,
    },
    SpoolVideo {
        caption_html: Option<String>,
        file_name: String,
        spool_id: String,
        #[serde(default)]
        duration_sec: Option<u32>,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        thumb_b64: Option<String>,
    },
    Document {
        caption_html: Option<String>,
        file_name: String,
        #[serde(default)]
        data_b64: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spool_id: Option<String>,
        #[serde(default)]
        buttons: Vec<Vec<OutboxButton>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_download_wfd_token: Option<String>,
    },
    /// In-place Telegram recall edit (spoiler-masked original content, zero extra bubble),
    /// with silent compact italic reply fallback if the original cannot be edited.
    RecallEdit {
        target_wx_msg_id: String,
        fallback_text: String,
        #[serde(default)]
        is_room: bool,
        #[serde(default)]
        en: bool,
    },
}

impl TelegramDeliveryPayload {
    pub fn spool_id(&self) -> Option<&str> {
        match self {
            Self::SpoolDocument { spool_id, .. } | Self::SpoolVideo { spool_id, .. } => {
                Some(spool_id.as_str())
            }
            Self::Photo { spool_id, .. }
            | Self::Video { spool_id, .. }
            | Self::Animation { spool_id, .. }
            | Self::Document { spool_id, .. } => spool_id.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeliveryStreakMeta {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sender_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    #[serde(default)]
    pub collapsible: bool,
    #[serde(default)]
    pub resets: bool,
    #[serde(default)]
    pub has_header: bool,
    /// True when this message is a Bot-side self message in a 1-on-1 DM whose
    /// `CONTACT_MESSAGE_GROUP` template is empty (`fallback_self_label`).
    #[serde(default)]
    pub self_fallback: bool,
    /// Peer sender header (`<a href="https://wx.invalid">PeerName</a>`) to prepend at
    /// Telegram delivery time when a 1-on-1 peer message immediately follows a Bot-side
    /// `self_fallback` message, so the speaker boundary is unmistakable.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub switch_prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboxPayloadEnvelope {
    #[serde(flatten)]
    pub payload: TelegramDeliveryPayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streak: Option<DeliveryStreakMeta>,
}

impl OutboxPayloadEnvelope {
    /// Strips the rendered sender `prefix` from collapsible text/caption payloads at actual
    /// Telegram delivery time (`v6:TelegramBotClient.ts:6946-6957`).
    pub fn strip_streak_prefix(&mut self, prefix: &str) {
        if prefix.is_empty() {
            return;
        }
        match &mut self.payload {
            TelegramDeliveryPayload::HtmlText { html, .. } => {
                if let Some(rest) = html.strip_prefix(prefix) {
                    let stripped = rest.strip_prefix('\n').unwrap_or(rest);
                    if !stripped.trim().is_empty() {
                        *html = stripped.to_string();
                    }
                }
            }
            TelegramDeliveryPayload::Photo { caption_html, .. }
            | TelegramDeliveryPayload::Voice { caption_html, .. }
            | TelegramDeliveryPayload::Video { caption_html, .. }
            | TelegramDeliveryPayload::Animation { caption_html, .. }
            | TelegramDeliveryPayload::SpoolDocument { caption_html, .. }
            | TelegramDeliveryPayload::SpoolVideo { caption_html, .. }
            | TelegramDeliveryPayload::Document { caption_html, .. } => {
                if let Some(cap) = caption_html.as_mut() {
                    if cap == prefix {
                        *caption_html = None;
                    } else if let Some(rest) = cap.strip_prefix(prefix) {
                        let stripped = rest.strip_prefix('\n').unwrap_or(rest).to_string();
                        if stripped.trim().is_empty() {
                            *caption_html = None;
                        } else {
                            *cap = stripped;
                        }
                    }
                }
            }
            TelegramDeliveryPayload::RichRecord { .. }
            | TelegramDeliveryPayload::Sticker { .. }
            | TelegramDeliveryPayload::Venue { .. }
            | TelegramDeliveryPayload::RecallEdit { .. } => {}
        }
    }

    /// Prepends a rendered sender `prefix` to text/caption payloads at Telegram delivery time
    /// when a 1-on-1 peer message immediately follows a Bot-side self message.
    pub fn prepend_streak_prefix(&mut self, prefix: &str) {
        if prefix.is_empty() {
            return;
        }
        match &mut self.payload {
            TelegramDeliveryPayload::HtmlText { html, .. } => {
                if !html.starts_with(prefix) {
                    *html = format!("{prefix}\n{html}");
                }
            }
            TelegramDeliveryPayload::Photo { caption_html, .. }
            | TelegramDeliveryPayload::Voice { caption_html, .. }
            | TelegramDeliveryPayload::Video { caption_html, .. }
            | TelegramDeliveryPayload::Animation { caption_html, .. }
            | TelegramDeliveryPayload::SpoolDocument { caption_html, .. }
            | TelegramDeliveryPayload::SpoolVideo { caption_html, .. }
            | TelegramDeliveryPayload::Document { caption_html, .. } => match caption_html {
                Some(cap) if !cap.is_empty() => {
                    if !cap.starts_with(prefix) {
                        *cap = format!("{prefix}\n{cap}");
                    }
                }
                _ => {
                    *caption_html = Some(prefix.to_string());
                }
            },
            TelegramDeliveryPayload::RichRecord {
                rich_html,
                compat_html,
                ..
            } => {
                if !rich_html.is_empty() && !rich_html.starts_with(prefix) {
                    *rich_html = format!("{prefix}\n{rich_html}");
                }
                if !compat_html.is_empty() && !compat_html.starts_with(prefix) {
                    *compat_html = format!("{prefix}\n{compat_html}");
                }
            }
            TelegramDeliveryPayload::Sticker { .. }
            | TelegramDeliveryPayload::Venue { .. }
            | TelegramDeliveryPayload::RecallEdit { .. } => {}
        }
    }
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
            compression: true,
            use_file_helper: true,
            receive_public_account: true,
            emoji_picture: false,
            self_message: true,
            sync_wechat: true,
            delete_avatar_notices: false,
            delete_title_notices: false,
            auto_transcript: true,
            only_receive_official_notify: false,
            language: "zh-CN".to_string(),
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
    #[serde(skip_serializing)]
    pub source: Option<String>,
    pub details: Option<String>,
    pub body_format: Option<String>,
    pub hidden: i32,
    pub revoke_status: Option<String>,
    pub revoked_at: Option<i64>,
    #[serde(default)]
    pub revoke_telegram_status: Option<String>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_verify_flag_uses_brand_bit_0x8_only() {
        for flag in [0, 1, 2, 4, 16, 32, 64] {
            assert_eq!(
                is_official_verify_flag(Some(flag)),
                Some(false),
                "flag={flag} must NOT be official"
            );
        }
        for flag in [8, 24, 56, 136, 1048] {
            assert_eq!(
                is_official_verify_flag(Some(flag)),
                Some(true),
                "flag={flag} MUST be official"
            );
        }
        assert_eq!(is_official_verify_flag(None), None);
        assert_eq!(is_official_verify_flag(Some(-1)), None);
        assert_eq!(normalize_verify_flag(-1), None);
        assert_eq!(normalize_verify_flag(0), Some(0));
        assert_eq!(normalize_verify_flag(24), Some(24));
    }

    #[test]
    fn contact_kind_classify_never_guesses_from_gh_prefix() {
        assert_eq!(ContactKind::classify("gh_person", Some(0)), ContactKind::Personal);
        assert_eq!(ContactKind::classify("aifaner383402", Some(24)), ContactKind::Official);
        assert_eq!(ContactKind::classify("worker@openim", Some(24)), ContactKind::Enterprise);
        assert_eq!(ContactKind::classify("123@chatroom", Some(24)), ContactKind::Room);
    }
}
