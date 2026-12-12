/// Events emitted by Bot / User MTProto update streams into `bridge-app`.
#[derive(Debug, Clone)]
pub enum MtprotoEvent {
    /// One or more Telegram messages were deleted; `chat_id` is in Bot API dialog ID
    /// format (`-100...` for channels/supergroups, or `None` for legacy private/basic-group deletes).
    MessagesDeleted {
        source: MtprotoRole,
        chat_id: Option<i64>,
        message_ids: Vec<i32>,
    },
    /// A message sent by another non-bot, non-self user inside a bound Telegram group
    /// (forwarded to WeChat when `binding.forward_others` is enabled).
    OtherUserGroupMessage {
        chat_id: i64,
        topic_id: Option<i64>,
        message_id: i32,
        sender_user_id: i64,
        sender_name: Option<String>,
        text: String,
        custom_spans: Vec<(usize, usize, String)>,
        location: Option<(f64, f64, Option<String>, Option<String>)>,
        has_media: bool,
    },
}

/// Binary media fetched on-demand via User MTProto for `forward_others` group relays.
#[derive(Debug, Clone)]
pub struct DownloadedGroupMedia {
    pub kind: String,
    pub file_name: String,
    pub mime_type: String,
    pub duration_sec: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MtprotoRole {
    Bot,
    User,
}
