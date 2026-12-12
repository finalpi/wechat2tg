use super::*;
use crate::interactions::{apply_settings_toggle, v6_bot_commands, v6_help_html};
use bridge_core::BotRuntimeConfig;

pub(crate) fn english(key: &str) -> &'static str {
    match key {
        "receivePublicAccount" => "Official accounts",
        "onlyReceiveOfficialNotify" => "Alerts only",
        "emojiPicture" => "Emoji links",
        "selfMessage" => "Own messages",
        "syncWechat" => "Sync on startup",
        "deleteAvatarNotices" => "Hide avatar changes",
        "deleteTitleNotices" => "Hide name changes",
        "autoTranscript" => "Speech to text",
        "botUiEmoji" => "UI emoji",
        "collapseConsecutiveSender" => "Collapse names",
        "autoArchive" => "Auto archive",
        "info" => "Current binding",
        "contacts" => "Contact details",
        "members" => "Group members",
        "user" => "Find or bind a contact",
        "room" => "Find or bind a group",
        "official" => "Find or bind an official account",
        "sync" => "Sync contacts, groups and members",
        "message" => "Receive messages from WeChat",
        "blacklist" => "Manage blocked accounts",
        "forward" => "Forward others' Telegram messages",
        "revoke" => "Revoke a message",
        "location" => "Restore a venue from a reply",
        "collect" => "Save an image to a sticker pack",
        "add" => "Request friendship",
        "creategroup" => "Create a WeChat group",
        "group" => "Group and contact actions",
        "invite" => "Invite contacts",
        "announce" => "Change group announcement",
        "quitgroup" => "Leave a WeChat group",
        "remark" => "Set contact remark",
        "nick" => "Set your group nickname",
        "at" => "Mention group members",
        "follow" => "Follow an official account",
        "getqr" => "Personal QR code",
        "ai" => "Suggest a reply",
        "solitaire" => "Start a sign-up sheet",
        "join" => "Join a sign-up sheet",
        "moments" => "Read Moments",
        "savemoments" => "Archive Moments",
        "start" => "Get started",
        "login" => "Log in",
        "relogin" => "Restore login",
        "settings" => "Settings",
        "forum" => "Topic mode",
        "fold" => "Move this conversation into a topic",
        "popout" => "Move this topic to a separate group",
        "display" => "Telegram display options",
        "help" => "Help",
        "unbind" => "Unbind this chat",
        "quit" => "Delete and unbind the Telegram group",
        "orphans" => "Review unbound groups",
        "logout" => "Log out",
        _ => "WeChat",
    }
}

pub(crate) fn commands_for(lang: &str) -> Vec<telegram::BotCommand> {
    let mut commands = v6_bot_commands();
    if lang.starts_with("en") {
        for c in &mut commands {
            c.description = english(&c.command).into();
        }
    }
    commands
}
pub(crate) fn help_for(lang: &str) -> String {
    if !lang.starts_with("en") {
        return v6_help_html();
    }
    commands_for(lang)
        .iter()
        .map(|c| format!("/{} — {}", c.command, c.description))
        .collect::<Vec<_>>()
        .join("\n")
}
fn options(cfg: &BotRuntimeConfig) -> (String, SendOptions) {
    let en = cfg.language.starts_with("en");
    let mut rows = vec![];
    for (key, label, active) in [
        (
            "receivePublicAccount",
            "接收公众号消息",
            cfg.receive_public_account,
        ),
        ("selfMessage", "同步自己发送的消息", cfg.self_message),
        ("autoTranscript", "语音转文字", cfg.auto_transcript),
        ("autoArchive", "自动归档", cfg.auto_archive),
    ] {
        let mark = if active { "✓" } else { "○" };
        let title = if en { english(key) } else { label };
        rows.push(vec![InlineButton::callback(
            format!("{mark} {title}"),
            format!("intro:{key}"),
        )]);
    }
    for pair in [
        [
            ("off", "独立群", "Groups"),
            ("official_only", "仅公众号话题", "Official topics"),
        ],
        [
            ("categorized", "分类三群", "By category"),
            ("unified", "统一总群", "Unified"),
        ],
    ] {
        rows.push(
            pair.into_iter()
                .map(|(mode, label, eng)| {
                    let mark = if cfg.forum_topics_mode == mode {
                        "✓"
                    } else {
                        "○"
                    };
                    InlineButton::callback(
                        format!("{mark} {}", if en { eng } else { label }),
                        format!("intro:{mode}"),
                    )
                })
                .collect(),
        );
    }
    rows.push(vec![
        InlineButton::callback(if en { "中文" } else { "English" }, "intro:lang"),
        InlineButton::callback(if en { "Done" } else { "完成" }, "intro:done")
            .with_style("primary"),
    ]);
    let text = if en {
        "<b>Welcome</b>\nChoose what to forward and how to organize new chats. Changes are saved immediately. Use /settings and /forum later."
    } else {
        "<b>开始使用</b>\n选择要转发的消息和新会话的分组方式。点击即时保存，之后可用 /settings 和 /forum 修改。"
    };
    (
        text.into(),
        SendOptions {
            reply_markup: Some(InlineKeyboardMarkup { rows }),
            ..Default::default()
        },
    )
}
impl Bridge {
    pub(crate) async fn welcome(&self, msg: &TgMessage) -> bool {
        let cfg = self.runtime_cfg.read().await.clone();
        if cfg.onboarding_completed || msg.chat.id != self.cfg.tg_owner_id {
            return false;
        }
        let (text, opts) = options(&cfg);
        self.tg
            .send_message(msg.chat.id, &text, &opts)
            .await
            .is_ok()
    }
    pub(crate) async fn welcome_action(&self, cb: &TgCallbackQuery, key: &str) {
        let Some(m) = cb
            .message
            .as_ref()
            .filter(|m| m.chat.id == self.cfg.tg_owner_id)
        else {
            return;
        };
        let mut lock = self.runtime_cfg.write().await;
        let mut cfg = lock.clone();
        if cfg.onboarding_completed {
            drop(lock);
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("请使用 /settings 或 /forum"), false)
                .await;
            return;
        }
        match key {
            "lang" => {
                cfg.language = if cfg.language.starts_with("en") {
                    "zh".into()
                } else {
                    "en-US".into()
                }
            }
            "off" | "official_only" | "categorized" | "unified" => {
                if self.cfg.forum_override.is_some() || self.cfg.forum_mode(key) != key {
                    drop(lock);
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some("当前话题模式由配置指定。"), true)
                        .await;
                    return;
                }
                cfg.forum_topics_mode = key.into()
            }
            "done" => cfg.onboarding_completed = true,
            "autoTranscript" | "selfMessage" | "autoArchive" | "receivePublicAccount" => {
                apply_settings_toggle(&mut cfg, key);
            }
            _ => return,
        }
        if self.store.save_v6_bot_config(&cfg).await.is_err() {
            drop(lock);
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some("保存失败"), true)
                .await;
            return;
        }
        *lock = cfg.clone();
        drop(lock);
        if key == "autoArchive" && cfg.auto_archive {
            self.trigger_auto_archive_sweep();
        }
        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
        if key == "lang" {
            let _ = self.tg.set_my_commands(&commands_for(&cfg.language)).await;
        }
        let (text, opts) = if cfg.onboarding_completed {
            let text = if cfg.language.starts_with("en") {
                "Saved. Use /login to log in, /help for commands."
            } else {
                "已保存。使用 /login 登录微信，/help 查看命令。"
            };
            (text.into(), SendOptions::default())
        } else {
            options(&cfg)
        };
        let _ = self
            .tg
            .edit_message_text(m.chat.id, m.message_id, &text, &opts)
            .await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locale_switch_keeps_command_keys() {
        let cn = commands_for("zh");
        let en = commands_for("en-US");
        assert_eq!(cn.len(), en.len());
        assert!(
            cn.iter()
                .zip(&en)
                .all(|(x, y)| x.command == y.command && x.description != y.description)
        );
        assert!(help_for("en-US").contains("/collect"));
    }
}
