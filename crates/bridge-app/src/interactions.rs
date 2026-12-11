use bridge_core::{BotRuntimeConfig, escape_html};
use std::collections::{HashMap, HashSet};
use telegram::{InlineButton, InlineKeyboardMarkup};

#[derive(Debug, Clone)]
pub enum PendingCallbackAction {
    RedPacket {
        xml: String,
        send_id: String,
        conversation: String,
        scene_id: String,
    },
    AddFriendCard {
        username: String,
        antispam_ticket: String,
        nickname: String,
        scene: i32,
    },
    Transfer {
        payer: String,
        transfer_id: String,
        transaction_id: String,
        invalid_time: String,
        fee_desc: String,
    },
    QuitGroupConfirm {
        room_wxid: String,
        title: String,
    },
    SolitaireJoin {
        to_wxid: String,
        new_msg_id: String,
        title: String,
    },
    VoiceTranscript {
        talker: String,
        new_msg_id: String,
        inbox_row_id: Option<i64>,
    },
    FriendRequest {
        encrypt_username: String,
        ticket: String,
        scene: i32,
        nickname: String,
    },
    MentionSelect {
        chat_id: i64,
        topic_id: Option<i64>,
        #[allow(dead_code)]
        wx_room_id: String,
        members: Vec<(String, String)>, // (wxid, display_name)
        selected: HashSet<usize>,
        notify_all: bool,
    },
}

#[derive(Debug, Clone)]
pub struct PendingMentionSend {
    pub at_wxids: Vec<String>,
    pub at_labels: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum PendingTextPrompt {
    RenameGroup { room_wxid: String },
    RemarkGroup { room_wxid: String },
    MyGroupNickname { room_wxid: String },
    AnnounceGroup { room_wxid: String },
    RemarkFriend { target_wxid: String },
    SolitaireJoinCustom {
        to_wxid: String,
        new_msg_id: String,
        title: String,
    },
}

#[derive(Default)]
pub struct InteractionStore {
    pub callbacks: HashMap<String, PendingCallbackAction>,
    pub pending_mentions: HashMap<(i64, Option<i64>), PendingMentionSend>,
    pub pending_prompts: HashMap<(i64, Option<i64>), PendingTextPrompt>,
    /// Latest solitaire `(to_wxid, new_msg_id, title)` per `(chat_id, topic_id)` for `/join`.
    pub latest_solitaire: HashMap<(i64, Option<i64>), (String, String, String)>,
}

impl InteractionStore {
    pub fn register_callback(&mut self, action: PendingCallbackAction) -> String {
        if self.callbacks.len() > 2048 {
            self.callbacks.clear();
        }
        let token = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        self.callbacks.insert(token.clone(), action);
        token
    }
}

pub fn render_settings_keyboard(cfg: &BotRuntimeConfig) -> InlineKeyboardMarkup {
    let toggle = |label: &str, on: bool, key: &str| {
        let state = if on { "开启" } else { "关闭" };
        vec![InlineButton::callback(
            format!("{label} · {state}"),
            format!("cfg:{key}"),
        )]
    };
    InlineKeyboardMarkup {
        rows: vec![
            toggle("接收公众号消息", cfg.receive_public_account, "receive_public_account"),
            toggle("公众号仅接收通知消息", cfg.only_receive_official_notify, "only_receive_official_notify"),
            toggle("公众号 Topics 模式", cfg.forum_topics_mode != "off", "forum_topics_mode"),
            toggle("转发自己在微信发送的消息", cfg.self_message, "self_message"),
            toggle("连续同人消息折叠名称", cfg.collapse_consecutive_sender, "collapse_consecutive_sender"),
            toggle("Bot 界面展示 Emoji", cfg.bot_ui_emoji, "bot_ui_emoji"),
            toggle("启动时同步群组信息", cfg.sync_wechat, "sync_wechat"),
            toggle("自动删除头像更换通知", cfg.delete_avatar_notices, "delete_avatar_notices"),
            toggle("自动删除群名更改通知", cfg.delete_title_notices, "delete_title_notices"),
            toggle("语音自动转文字", cfg.auto_transcript, "auto_transcript"),
            toggle("微信端自动归档同步", cfg.auto_archive, "auto_archive"),
        ],
    }
}

pub fn apply_settings_toggle(cfg: &mut BotRuntimeConfig, key: &str) -> Option<&'static str> {
    match key {
        "receive_public_account" => {
            cfg.receive_public_account = !cfg.receive_public_account;
            Some("接收公众号消息")
        }
        "only_receive_official_notify" => {
            cfg.only_receive_official_notify = !cfg.only_receive_official_notify;
            Some("公众号仅接收通知消息")
        }
        "forum_topics_mode" => {
            cfg.forum_topics_mode = if cfg.forum_topics_mode == "off" {
                "official_only".into()
            } else {
                "off".into()
            };
            Some("公众号 Topics 模式")
        }
        "self_message" => {
            cfg.self_message = !cfg.self_message;
            Some("转发自己在微信发送的消息")
        }
        "collapse_consecutive_sender" => {
            cfg.collapse_consecutive_sender = !cfg.collapse_consecutive_sender;
            Some("连续同人消息折叠名称")
        }
        "bot_ui_emoji" => {
            cfg.bot_ui_emoji = !cfg.bot_ui_emoji;
            Some("Bot 界面展示 Emoji")
        }
        "sync_wechat" => {
            cfg.sync_wechat = !cfg.sync_wechat;
            Some("启动时同步群组信息")
        }
        "delete_avatar_notices" => {
            cfg.delete_avatar_notices = !cfg.delete_avatar_notices;
            Some("自动删除头像更换通知")
        }
        "delete_title_notices" => {
            cfg.delete_title_notices = !cfg.delete_title_notices;
            Some("自动删除群名更改通知")
        }
        "auto_transcript" => {
            cfg.auto_transcript = !cfg.auto_transcript;
            Some("语音自动转文字")
        }
        "auto_archive" => {
            cfg.auto_archive = !cfg.auto_archive;
            Some("微信端自动归档同步")
        }
        _ => None,
    }
}

pub fn render_mention_keyboard(
    token: &str,
    members: &[(String, String)],
    selected: &HashSet<usize>,
    notify_all: bool,
) -> (String, InlineKeyboardMarkup) {
    let mut rows: Vec<Vec<InlineButton>> = Vec::new();
    let all_label = if notify_all { "✓ 所有人" } else { "所有人" };
    rows.push(vec![InlineButton::callback(
        all_label,
        format!("ata:{token}"),
    )]);

    let mut row = Vec::new();
    for (idx, (_, name)) in members.iter().take(24).enumerate() {
        let label = if selected.contains(&idx) {
            format!("✓ {name}")
        } else {
            name.clone()
        };
        row.push(InlineButton::callback(label, format!("atm:{token}:{idx}")));
        if row.len() == 2 {
            rows.push(std::mem::take(&mut row));
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }

    let count = if notify_all { 1 } else { selected.len() };
    let mut footer = Vec::new();
    if count > 0 {
        footer.push(
            InlineButton::callback(
                format!("➡️ 下一步（已选 {count} 人）"),
                format!("atg:{token}"),
            )
            .with_style("primary"),
        );
    }
    footer.push(InlineButton::callback("❌ 取消", format!("atx:{token}")).with_style("danger"));
    rows.push(footer);

    let summary = if notify_all {
        "已选择：<b>@所有人</b>".to_string()
    } else if selected.is_empty() {
        "请点击选择要 @ 的群成员：".to_string()
    } else {
        let names: Vec<String> = selected
            .iter()
            .filter_map(|&i| members.get(i).map(|(_, n)| format!("@{}", escape_html(n))))
            .collect();
        format!("已选择：<b>{}</b>", names.join(" "))
    };
    (summary, InlineKeyboardMarkup { rows })
}
