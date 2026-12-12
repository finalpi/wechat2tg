use crate::bridge::Bridge;
pub(crate) mod extra;
#[path = "collection.rs"]
pub(crate) mod collection;
#[path = "group_sessions.rs"]
pub(crate) mod group_sessions;
#[path = "command_guard.rs"]
pub(crate) mod guard;
#[path = "welcome.rs"]
pub(crate) mod welcome;
#[path = "moment_photos.rs"]
pub(in crate::commands) mod moment_photos;
use crate::interactions::{
    DirectoryItem, DirectoryKind, DirectoryResolution, DirectoryScope, OrphanEntry,
    OrphanScanSession, PendingCallbackAction, PendingTextPrompt, render_forward_status_card,
    render_receive_status_card, render_settings_card,
};
use bridge_core::{
    Binding, BlacklistEntry, RichTableRow, build_rich_table_card_html, escape_html,
    html_to_rich_html, is_official_verify_flag,
};
use bridge_media::{
    large_wechat_avatar_url, prepare_group_avatar_jpeg, prepare_profile_header_banner_jpeg,
};
use chrono::Utc;
use std::sync::Arc;
use telegram::{
    InlineButton, InlineKeyboardMarkup, RichMediaAttachment, SendOptions, TgCallbackQuery,
    TgMessage, set_bot_ui_emoji_enabled,
};

mod blacklist;
mod directory;
mod forum;
mod group_panel;
mod orphans;
mod settings;

impl Bridge {
    /// Builds a clickable Telegram jump link (`https://t.me/c/<id>/<topic>` for forum topics,
    /// or `exportChatInviteLink` for dedicated groups) matching `origin/v6:selectDirectoryItem`.
    pub(crate) async fn build_chat_jump_url(
        &self,
        tg_chat_id: i64,
        tg_topic_id: Option<i64>,
    ) -> Option<String> {
        if let Some(tid) = tg_topic_id {
            let raw = tg_chat_id.to_string();
            let stripped = raw.strip_prefix("-100").unwrap_or_else(|| raw.trim_start_matches('-'));
            return Some(format!("https://t.me/c/{stripped}/{tid}"));
        }
        if let Ok(link) = self.tg.export_chat_invite_link(tg_chat_id).await
            && !link.trim().is_empty()
        {
            return Some(link);
        }
        let raw = tg_chat_id.to_string();
        if let Some(stripped) = raw.strip_prefix("-100") {
            return Some(format!("https://t.me/c/{stripped}/1"));
        }
        None
    }

    pub(crate) async fn is_compat_mode(&self, chat_id: i64) -> bool {
        self.compatible_display(chat_id).await
            || !self.cfg.rich_messages_enabled
            || self.tg.is_rich_rejected(chat_id)
    }

    pub(crate) async fn is_en(&self) -> bool {
        self.runtime_cfg.read().await.language.starts_with("en")
    }

}

pub(crate) fn classify_blacklist_kind(wxid: &str, verify_flag: Option<i32>) -> i32 {
    if wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom") {
        1
    } else if wxid.starts_with("gh_")
        || wxid == "app"
        || wxid.ends_with("@app")
        || (!wxid.ends_with("@openim") && is_official_verify_flag(verify_flag) == Some(true))
    {
        2
    } else {
        0
    }
}

pub(crate) fn is_system_wechat_id(wxid: &str) -> bool {
    matches!(
        wxid,
        "filehelper"
            | "weixin"
            | "fmessage"
            | "medianote"
            | "newsapp"
            | "floatbottle"
            | "qmessage"
            | "tmessage"
            | "qqmail"
            | "mphelper"
            | "weibo"
            | "qqsafe"
            | "brandsessionholder"
            | "notification_messages"
            | "exmail_tool"
            | "chatroom_session_box"
            | "appbrand_notify_message"
    )
}

pub(crate) fn parse_flood_wait_secs(err: &str) -> Option<u64> {
    let idx = err.find("FLOOD_WAIT")?;
    let tail = &err[idx + "FLOOD_WAIT".len()..];
    let digits: String = tail
        .trim_start_matches(['_', ':', ' '])
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if let Ok(secs) = digits.parse::<u64>()
        && secs > 0
    {
        Some(secs)
    } else {
        Some(30)
    }
}
