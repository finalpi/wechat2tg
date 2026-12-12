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
    let sections: &[(&str, &[&str])] = &[
        ("Read-only lookup", &["info", "contacts", "members"]),
        ("Search & Bind", &["user", "room", "official", "sync"]),
        (
            "Message Forwarding",
            &["message", "blacklist", "forward", "revoke", "location", "collect"],
        ),
        (
            "Actions & Tools",
            &[
                "add",
                "creategroup",
                "group",
                "invite",
                "announce",
                "quitgroup",
                "remark",
                "nick",
                "at",
                "follow",
                "getqr",
                "ai",
                "solitaire",
                "join",
                "moments",
                "savemoments",
            ],
        ),
        (
            "Login, Settings & Help",
            &[
                "start", "login", "relogin", "settings", "forum", "popout", "fold", "display",
                "help",
            ],
        ),
        (
            "Unbind, Disband & Logout",
            &["unbind", "quit", "orphans", "logout"],
        ),
    ];
    sections
        .iter()
        .map(|(title, cmds)| {
            let mut lines = Vec::with_capacity(cmds.len() + 1);
            lines.push(format!("<b>{}</b>", escape_html(title)));
            for cmd in *cmds {
                lines.push(format!("/{cmd} — {}", escape_html(english(cmd))));
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}
fn mode_display(mode: &str, en: bool) -> &'static str {
    match mode {
        "official_only" => {
            if en {
                "Official Topics Only"
            } else {
                "仅公众号话题"
            }
        }
        "categorized" => {
            if en {
                "3 Categorized Forums"
            } else {
                "分类 3 群"
            }
        }
        "unified" => {
            if en {
                "Single Unified Forum"
            } else {
                "单一总群"
            }
        }
        _ => {
            if en {
                "Standalone Groups (Default)"
            } else {
                "独立群模式（默认）"
            }
        }
    }
}

fn render_step2_preferences_card(cfg: &BotRuntimeConfig) -> (String, String, InlineKeyboardMarkup) {
    let en = cfg.language.starts_with("en");
    let items: [(&str, &str, bool); 4] = [
        (
            "receivePublicAccount",
            if en { "Official Msgs" } else { "接收公众号" },
            cfg.receive_public_account,
        ),
        (
            "autoTranscript",
            if en { "Voice to Text" } else { "语音转文字" },
            cfg.auto_transcript,
        ),
        (
            "selfMessage",
            if en { "Self Messages" } else { "转发自己消息" },
            cfg.self_message,
        ),
        (
            "autoArchive",
            if en { "7d Auto-Archive" } else { "7天自动归档" },
            cfg.auto_archive,
        ),
    ];
    let btn = |(key, label, active): (&str, &str, bool)| {
        InlineButton::callback(
            format!("{} {label}", if active { "✓" } else { "○" }),
            format!("ob:tog:{key}"),
        )
    };
    let rows = vec![
        vec![btn(items[0]), btn(items[1])],
        vec![btn(items[2]), btn(items[3])],
        vec![
            InlineButton::callback(if en { "‹ Back" } else { "‹ 返回首页" }, "ob:home"),
            InlineButton::callback(if en { "Finish" } else { "完成配置" }, "ob:done")
                .with_style("primary"),
        ],
    ];
    let html = if en {
        "<b>Step 1 / 2 · Common Preferences</b>\n\nTap any toggle below to switch immediately. More options (including optional topic modes via /forum) can be changed anytime."
    } else {
        "<b>第 1 / 2 步 · 常用偏好设置</b>\n\n点击下方开关即时生效；其余细节随时可发 /settings 调整（如需话题模式可在 /forum 自定义开启）。"
    }
    .to_string();
    let rich_html = bridge_core::html_to_rich_html(&html);
    (html, rich_html, InlineKeyboardMarkup { rows })
}

impl Bridge {
    async fn render_welcome_card(
        &self,
        cfg: &BotRuntimeConfig,
    ) -> (String, String, InlineKeyboardMarkup) {
        let en = cfg.language.starts_with("en");
        let tg_ok = match &self.user_mtproto {
            Some(u) => u.is_authorized().await,
            None => false,
        };
        let wx_ok = self.active_wxid().await.is_some();
        let pref_val = if en {
            format!(
                "Official {} · Voice {} · Auto-Archive {}",
                if cfg.receive_public_account { "On" } else { "Off" },
                if cfg.auto_transcript { "On" } else { "Off" },
                if cfg.auto_archive { "On" } else { "Off" }
            )
        } else {
            format!(
                "公众号 {} · 语音转文字 {} · 7天归档 {}",
                if cfg.receive_public_account { "开" } else { "关" },
                if cfg.auto_transcript { "开" } else { "关" },
                if cfg.auto_archive { "开" } else { "关" }
            )
        };
        let rows = vec![
            bridge_core::RichTableRow::plain(
                if en { "1. Preferences" } else { "1. 常用偏好" },
                pref_val,
            ),
            bridge_core::RichTableRow::plain(
                if en { "2. Telegram Account" } else { "2. Telegram 账号" },
                if tg_ok {
                    if en { "✓ Connected" } else { "✓ 已登录" }
                } else if en {
                    "○ Pending (User Bot)"
                } else {
                    "○ 待登录（用于建群与收发大图）"
                },
            ),
            bridge_core::RichTableRow::plain(
                if en { "3. WeChat Account" } else { "3. 微信账号" },
                if wx_ok {
                    if en { "✓ Connected" } else { "✓ 已登录" }
                } else if en {
                    "○ Pending QR Scan"
                } else {
                    "○ 待扫码登录"
                },
            ),
        ];
        let title = if en {
            "Welcome to WeChat2TG"
        } else {
            "欢迎使用 WeChat2TG"
        };
        let subtitle = if en {
            "2-step quick setup"
        } else {
            "2 步完成初始化配置"
        };
        let footer = if en {
            "Default uses standalone private groups. Tap below to review preferences and sign in (custom topic modes are optional in /forum)."
        } else {
            "默认采用独立私人群组模式，点击下方调整常用偏好并登录账号（话题模式可随时按需在 /forum 自定义开启）。"
        };
        let rich_html = bridge_core::build_rich_table_card_html(
            &rows,
            Some(title),
            Some(subtitle),
            Some(footer),
            None,
        );
        let html = format!(
            "<b>{}</b> · {}\n\n{}\n\n{}",
            escape_html(title),
            escape_html(subtitle),
            rows.iter()
                .map(|r| format!("{}：{}", escape_html(&r.label), escape_html(&r.value)))
                .collect::<Vec<_>>()
                .join("\n"),
            escape_html(footer)
        );
        let kb = InlineKeyboardMarkup {
            rows: vec![
                vec![
                    InlineButton::callback(
                        if en {
                            "Start Guided Setup"
                        } else {
                            "开始初始化向导"
                        },
                        "ob:start",
                    )
                    .with_style("primary"),
                ],
                vec![
                    InlineButton::callback(
                        if en {
                            "中文 / Language"
                        } else {
                            "Language · English"
                        },
                        "ob:lang",
                    ),
                    InlineButton::callback(if en { "Help" } else { "命令帮助" }, "ob:open:help"),
                ],
            ],
        };
        (html, rich_html, kb)
    }

    async fn render_status_dashboard(
        &self,
        cfg: &BotRuntimeConfig,
    ) -> (String, String, InlineKeyboardMarkup) {
        let en = cfg.language.starts_with("en");
        let tg_ok = match &self.user_mtproto {
            Some(u) => u.is_authorized().await,
            None => false,
        };
        let wx_ok = self.active_wxid().await.is_some();
        let mode = self.cfg.forum_mode(&cfg.forum_topics_mode);
        let bindings = self.store.list_bindings().await.unwrap_or_default();
        let topics_cnt = bindings
            .iter()
            .filter(|b| b.tg_topic_id.is_some_and(|t| t > 1))
            .count();
        let blacklist_cnt = self
            .store
            .list_blacklist()
            .await
            .map(|v| v.len())
            .unwrap_or(0);

        let rows = vec![
            bridge_core::RichTableRow::plain(
                if en { "Connections" } else { "连接状态" },
                if en {
                    format!(
                        "TG {} · WeChat {}",
                        if tg_ok { "✓" } else { "○" },
                        if wx_ok { "✓" } else { "○" }
                    )
                } else {
                    format!(
                        "Telegram {} · 微信 {}",
                        if tg_ok { "✓ 已连" } else { "○ 未连" },
                        if wx_ok { "✓ 在线" } else { "○ 离线" }
                    )
                },
            ),
            bridge_core::RichTableRow::plain(
                if en { "Chat Layout" } else { "收纳模式" },
                mode_display(&mode, en),
            ),
            bridge_core::RichTableRow::plain(
                if en { "Overview" } else { "会话概览" },
                if en {
                    format!(
                        "{} chats · {} topics · {} blocked",
                        bindings.len(),
                        topics_cnt,
                        blacklist_cnt
                    )
                } else {
                    format!(
                        "{} 个会话 · {} 个话题 · {} 项黑名单",
                        bindings.len(),
                        topics_cnt,
                        blacklist_cnt
                    )
                },
            ),
        ];
        let title = if en {
            "WeChat2TG Control Center"
        } else {
            "WeChat2TG 运行状态"
        };
        let subtitle = if en {
            "Online & Ready"
        } else {
            "一切就绪"
        };
        let footer = if en {
            "Tip: Use /popout inside a topic or /fold inside a group to switch individual chats."
        } else {
            "提示：话题内发 /popout 可单独提取独立群，独立群发 /fold 可收入话题。"
        };
        let rich_html = bridge_core::build_rich_table_card_html(
            &rows,
            Some(title),
            Some(subtitle),
            Some(footer),
            None,
        );
        let html = format!(
            "<b>{}</b> · {}\n\n{}\n\n{}",
            escape_html(title),
            escape_html(subtitle),
            rows.iter()
                .map(|r| format!("{}：{}", escape_html(&r.label), escape_html(&r.value)))
                .collect::<Vec<_>>()
                .join("\n"),
            escape_html(footer)
        );
        let kb = InlineKeyboardMarkup {
            rows: vec![
                vec![
                    InlineButton::callback(
                        if en { "Settings" } else { "程序设置" },
                        "ob:open:settings",
                    )
                    .with_style("primary"),
                    InlineButton::callback(
                        if en {
                            "Topic Mode (Optional)"
                        } else {
                            "话题模式（可选）"
                        },
                        "ob:open:forum",
                    ),
                ],
                vec![
                    InlineButton::callback(
                        if en { "Blacklist" } else { "黑名单管理" },
                        "ob:open:blacklist",
                    ),
                    InlineButton::callback(
                        if en { "Re-run Setup" } else { "重新运行引导" },
                        "ob:start",
                    ),
                ],
                vec![InlineButton::callback(
                    if en { "Close" } else { "关闭" },
                    "ob:close",
                )],
            ],
        };
        (html, rich_html, kb)
    }

    pub(crate) async fn welcome(&self, msg: &TgMessage) -> bool {
        if msg.chat.id < 0 {
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    "请在机器人私聊中发送 /start 打开初始化向导与状态面板。",
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        ..Default::default()
                    },
                )
                .await;
            return true;
        }
        if msg.chat.id != self.cfg.tg_owner_id {
            return false;
        }
        let cfg = self.runtime_cfg.read().await.clone();
        let tg_ok = match &self.user_mtproto {
            Some(u) => u.is_authorized().await,
            None => false,
        };
        let wx_ok = self.active_wxid().await.is_some();
        let (html, rich_html, kb) = if cfg.onboarding_completed || (tg_ok && wx_ok) {
            self.render_status_dashboard(&cfg).await
        } else {
            self.render_welcome_card(&cfg).await
        };
        self.tg
            .deliver_rich_card_ref(
                msg.chat.id,
                &html,
                Some(&rich_html),
                None,
                None,
                &SendOptions {
                    reply_markup: Some(kb),
                    ..Default::default()
                },
                false,
            )
            .await
            .is_ok()
    }

    pub(crate) async fn onboarding_action(&self, cb: &TgCallbackQuery, action: &str) {
        let Some(m) = cb
            .message
            .as_ref()
            .filter(|m| m.chat.id == self.cfg.tg_owner_id)
        else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        let card_ref = m.card_ref(Some(cb.from.id));
        if action == "close" {
            let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if action == "open:settings" {
            let cfg = self.runtime_cfg.read().await.clone();
            let (html, rich_html, kb) = crate::interactions::render_settings_card(&cfg);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if action == "open:forum" {
            let (html, rich_html, kb) = self.render_forum_mode_card().await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if action == "open:blacklist" {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            self.show_blacklist_card(m.chat.id, m.message_thread_id, Some(m.message_id))
                .await;
            return;
        }
        if action == "open:help" {
            let lang = self.runtime_cfg.read().await.language.clone();
            let help = help_for(&lang);
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            let _ = self
                .tg
                .send_message(m.chat.id, &help, &SendOptions::default())
                .await;
            return;
        }
        if action == "lang" {
            let snapshot = {
                let mut cfg = self.runtime_cfg.write().await;
                cfg.language = if cfg.language.starts_with("en") {
                    "zh-CN".into()
                } else {
                    "en-US".into()
                };
                cfg.clone()
            };
            let _ = self.store.save_v6_bot_config(&snapshot).await;
            let _ = self.tg.set_my_commands(&commands_for(&snapshot.language)).await;
            let (html, rich_html, kb) = self.render_welcome_card(&snapshot).await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if action == "home" {
            let cfg = self.runtime_cfg.read().await.clone();
            let (html, rich_html, kb) = self.render_welcome_card(&cfg).await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if action == "start" || action == "step:2" {
            let cfg = self.runtime_cfg.read().await.clone();
            let (html, rich_html, kb) = render_step2_preferences_card(&cfg);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if let Some(key) = action.strip_prefix("tog:") {
            let snapshot = {
                let mut cfg = self.runtime_cfg.write().await;
                if apply_settings_toggle(&mut cfg, key).is_none() {
                    let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                    return;
                }
                cfg.clone()
            };
            let _ = self.store.save_v6_bot_config(&snapshot).await;
            if key == "autoArchive" && snapshot.auto_archive {
                self.trigger_auto_archive_sweep();
            }
            let (html, rich_html, kb) = render_step2_preferences_card(&snapshot);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if action == "done" {
            let snapshot = {
                let mut cfg = self.runtime_cfg.write().await;
                cfg.onboarding_completed = true;
                cfg.clone()
            };
            let _ = self.store.save_v6_bot_config(&snapshot).await;
            let (html, rich_html, kb) = self.render_status_dashboard(&snapshot).await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if snapshot.language.starts_with("en") {
                        "Setup saved"
                    } else {
                        "配置已保存"
                    }),
                    false,
                )
                .await;
            return;
        }
        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
    }

    pub(crate) async fn welcome_action(&self, cb: &TgCallbackQuery, key: &str) {
        let Some(m) = cb
            .message
            .as_ref()
            .filter(|m| m.chat.id == self.cfg.tg_owner_id)
        else {
            return;
        };
        let card_ref = m.card_ref(Some(cb.from.id));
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
                    "zh-CN".into()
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
        if cfg.onboarding_completed {
            let (html, rich_html, kb) = self.render_status_dashboard(&cfg).await;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
        } else {
            let (html, rich_html, kb) = render_step2_preferences_card(&cfg);
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &html,
                    Some(&rich_html),
                    None,
                    Some(&card_ref),
                    &SendOptions {
                        reply_markup: Some(kb),
                        ..Default::default()
                    },
                    false,
                )
                .await;
        }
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
