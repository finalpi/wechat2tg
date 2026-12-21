use super::*;
use crate::interactions::{apply_settings_toggle, v6_bot_commands, v6_help_html};
use bridge_core::BotRuntimeConfig;

/// Normalizes `WEBUI_MINI_APP_URL` to a root-path `https://` origin URL matching
/// `origin/v6:src/webui/mini-app-auth.ts` (`normalizeMiniAppUrl`).
pub(crate) fn normalize_mini_app_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 4096
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        || trimmed.contains('\\')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
        || trimmed.contains("..")
    {
        return None;
    }
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    if parsed.path() != "/" && !parsed.path().is_empty() {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    let mut out = format!("https://{host}");
    if let Some(port) = parsed.port() {
        out.push(':');
        out.push_str(&port.to_string());
    }
    out.push('/');
    Some(out)
}

pub(crate) fn english(key: &str) -> &'static str {
    match key {
        "receivePublicAccount" => "Official Msgs",
        "onlyReceiveOfficialNotify" => "Notify Only",
        "emojiPicture" => "Emoji Links",
        "selfMessage" => "Self Messages",
        "syncWechat" => "Startup Sync",
        "deleteAvatarNotices" => "Del Avatar Note",
        "deleteTitleNotices" => "Del Name Note",
        "autoTranscript" => "Voice to Text",
        "botUiEmoji" => "Bot UI Emoji",
        "collapseConsecutiveSender" => "Collapse Sender",
        "autoArchive" => "7d Auto-Archive",
        "info" => "Show the bound WeChat profile and, for groups, its members",
        "contacts" => "View contact details (including WeCom, read-only)",
        "members" => "View WeChat group members (read-only)",
        "user" => "Select a WeChat contact to bind or create a Telegram chat",
        "room" => "Select a WeChat group to bind or create a Telegram chat",
        "official" => "Select an official account to bind or create a chat",
        "sync" => "Sync WeChat contacts, groups, and group members from API",
        "message" => "Set whether to forward WeChat messages to Telegram",
        "blacklist" => "Manage blacklist (add/edit/remove/search blocked chats)",
        "forward" => "Set whether to relay other Telegram group members to WeChat",
        "revoke" => "Revoke message",
        "location" => "Reply to a location card to restore a forwardable venue",
        "collect" => "Reply to an image or sticker to save it to your Telegram sticker pack",
        "add" => "Add friend by phone number, add the phone number after the command",
        "creategroup" => "Create a WeChat group chat by picking friends",
        "group" => "Group/friend management (name, announcement, invite, quit, delete)",
        "invite" => "Invite friends to the current WeChat group",
        "announce" => "Edit group announcement (owner/admin only)",
        "quitgroup" => "Quit the current WeChat group (with confirmation)",
        "remark" => "Set or clear remark for the bound friend (use - to clear)",
        "nick" => "Set or clear your nickname in the current WeChat group (use - to clear)",
        "at" => "Mention group members or @all in a WeChat group",
        "follow" => "Follow official account via QR code",
        "getqr" => "Get my QR code card",
        "ai" => "AI reply suggestions",
        "solitaire" => "Start a WeChat group solitaire",
        "join" => "Join a solitaire with custom text",
        "moments" => "Browse contact Moments and local archives",
        "savemoments" => "Save all currently visible Moments for a contact",
        "start" => "Start",
        "login" => "Login",
        "relogin" => "Re-login (use when disconnected unexpectedly)",
        "settings" => "Program settings",
        "forum" => "Full Forum Topics mode, bidirectional migration & chat switch",
        "fold" => "Fold current standalone group into Forum Topics (delta sync or link-only)",
        "popout" => "Extract current topic into a standalone group (reuses archived group)",
        "display" => "Telegram display mode and owner membership",
        "help" => "Help",
        "unbind" => "Unbind group",
        "quit" => "Delete and unbind the Telegram group, not the WeChat group",
        "orphans" => "Scan and clean up unbound 2-member orphan groups",
        "logout" => "Logout and clear cache",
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
        ("Find and bind", &["user", "room", "official", "sync"]),
        (
            "Message forwarding",
            &["message", "blacklist", "forward", "revoke", "location"],
        ),
        (
            "Interactions and tools",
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
            "Login, settings and help",
            &[
                "start", "login", "relogin", "settings", "forum", "popout", "fold", "display",
                "help",
            ],
        ),
        (
            "Unbind, delete or log out",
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
pub(crate) fn help_rich_blocks(lang: &str) -> serde_json::Value {
    let en = lang.starts_with("en");
    let mut blocks: Vec<serde_json::Value> = Vec::new();
    let sections: Vec<(&str, Vec<(&str, &str)>)> = if !en {
        crate::interactions::v6_command_sections()
            .iter()
            .map(|(title, items)| (*title, items.to_vec()))
            .collect()
    } else {
        vec![
            (
                "Read-only lookup",
                ["info", "contacts", "members"]
                    .into_iter()
                    .map(|c| (c, english(c)))
                    .collect(),
            ),
            (
                "Find and bind",
                ["user", "room", "official", "sync"]
                    .into_iter()
                    .map(|c| (c, english(c)))
                    .collect(),
            ),
            (
                "Message forwarding",
                ["message", "blacklist", "forward", "revoke", "location"]
                    .into_iter()
                    .map(|c| (c, english(c)))
                    .collect(),
            ),
            (
                "Interactions and tools",
                [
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
                ]
                .into_iter()
                .map(|c| (c, english(c)))
                .collect(),
            ),
            (
                "Login, settings and help",
                [
                    "start", "login", "relogin", "settings", "forum", "popout", "fold", "display",
                    "help",
                ]
                .into_iter()
                .map(|c| (c, english(c)))
                .collect(),
            ),
            (
                "Unbind, delete or log out",
                ["unbind", "quit", "orphans", "logout"]
                    .into_iter()
                    .map(|c| (c, english(c)))
                    .collect(),
            ),
        ]
    };
    for (title, items) in sections {
        blocks.push(serde_json::json!({
            "type": "heading",
            "size": 4,
            "text": { "type": "bold", "text": title }
        }));
        let cells: Vec<Vec<serde_json::Value>> = items
            .into_iter()
            .map(|(cmd, desc)| {
                let slash = format!("/{cmd}");
                vec![
                    serde_json::json!({
                        "is_header": true,
                        "align": "left",
                        "valign": "middle",
                        "text": {
                            "type": "bot_command",
                            "text": slash,
                            "bot_command": slash
                        }
                    }),
                    serde_json::json!({
                        "align": "left",
                        "valign": "middle",
                        "text": desc
                    }),
                ]
            })
            .collect();
        blocks.push(serde_json::json!({
            "type": "table",
            "is_bordered": true,
            "is_striped": true,
            "is_compact": true,
            "cells": cells
        }));
    }
    serde_json::json!({
        "blocks": blocks,
        "skip_entity_detection": true
    })
}

fn mode_short(mode: &str, en: bool) -> &'static str {
    if en {
        match mode {
            "official_only" => "Official Topics",
            "categorized" => "3 Forums",
            "unified" => "1 Forum",
            _ => "Groups",
        }
    } else {
        match mode {
            "official_only" => "仅公众号话题",
            "categorized" => "分类 3 群",
            "unified" => "单一总群",
            _ => "独立群模式",
        }
    }
}

fn mode_display(mode: &str, en: bool) -> &'static str {
    match mode {
        "official_only" => {
            if en {
                "Official Accounts Topics Only"
            } else {
                "仅公众号/服务号话题"
            }
        }
        "categorized" => {
            if en {
                "3 Categorized Forums"
            } else {
                "分类 3 话题群"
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
                "Standalone Private Groups"
            } else {
                "独立私人群组"
            }
        }
    }
}

fn render_step1_mode_card(
    mode: &str,
    locked: bool,
    en: bool,
) -> (String, String, InlineKeyboardMarkup) {
    let lines = if en {
        vec![
            "<b>Chat Layout Mode (Optional)</b>".to_string(),
            String::new(),
            "• <b>Standalone Private Groups (Default)</b> — Classic 1 Telegram group per WeChat chat (pairs nicely with 7-day auto-archive).".to_string(),
            "• <b>Official Accounts Topics Only</b> — Collects Official/Service Accounts into 1 topic forum while keeping friends and groups as standalone groups.".to_string(),
            "• <b>3 Categorized Forums</b> — Organizes Contacts, Groups, and Official Accounts into 3 forum supergroups.".to_string(),
            "• <b>Single Unified Forum</b> — Puts every WeChat conversation inside 1 \"WeChat\" forum.".to_string(),
            String::new(),
            format!(
                "Current: <b>{}</b>{}",
                escape_html(mode_display(mode, true)),
                if locked { " (locked by FORUM_TOPICS_MODE)" } else { "" }
            ),
        ]
    } else {
        vec![
            "<b>自定义收纳模式（可选）</b>".to_string(),
            String::new(),
            "• <b>独立私人群组（默认）</b> — 每个微信会话建一个独立 TG 群（可配合 7 天自动归档，活跃时自动移出）。".to_string(),
            "• <b>仅公众号/服务号话题</b> — 仅把公众号与服务号收进 1 个话题群，好友和微信群继续保持独立群。".to_string(),
            "• <b>分类 3 话题群</b> — 按「联系人 / 微信群 / 公众号」收进 3 个话题群。".to_string(),
            "• <b>单一总群</b> — 所有好友、群聊、公众号全部收进 1 个「WeChat」话题群。".to_string(),
            String::new(),
            format!(
                "当前已选：<b>{}</b>{}",
                escape_html(mode_display(mode, false)),
                if locked {
                    "（由环境变量 FORUM_TOPICS_MODE 锁定）"
                } else {
                    ""
                }
            ),
        ]
    };
    let mut rows = Vec::new();
    if !locked {
        rows.push(vec![
            InlineButton::callback(
                format!(
                    "{}{}",
                    if mode == "off" { "✓ " } else { "" },
                    if en { "Standalone Groups" } else { "独立私人群组" }
                ),
                "ob:mode:off",
            ),
            InlineButton::callback(
                format!(
                    "{}{}",
                    if mode == "official_only" { "✓ " } else { "" },
                    if en { "Official Topics Only" } else { "仅公众号话题" }
                ),
                "ob:mode:official_only",
            ),
        ]);
        rows.push(vec![
            InlineButton::callback(
                format!(
                    "{}{}",
                    if mode == "categorized" { "✓ " } else { "" },
                    if en { "3 Forums" } else { "分类 3 话题群" }
                ),
                "ob:mode:categorized",
            ),
            InlineButton::callback(
                format!(
                    "{}{}",
                    if mode == "unified" { "✓ " } else { "" },
                    if en { "Single Forum" } else { "单一总群" }
                ),
                "ob:mode:unified",
            ),
        ]);
    }
    rows.push(vec![
        InlineButton::callback(
            if en {
                "Next: Preferences ›"
            } else {
                "下一步：常用偏好 ›"
            },
            "ob:step:2",
        )
        .with_style("primary"),
        InlineButton::callback(
            if en { "Skip to Login" } else { "直接去登录" },
            "ob:step:3",
        ),
    ]);
    let html = lines.join("\n");
    let rich_html = bridge_core::html_to_rich_html(&html);
    (html, rich_html, InlineKeyboardMarkup { rows })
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
            InlineButton::callback(
                if en {
                    "Next: Sign In ›"
                } else {
                    "下一步：登录账号 ›"
                },
                "ob:step:3",
            )
            .with_style("primary"),
        ],
    ];
    let html = if en {
        "<b>Step 1 / 2 · Common Preferences</b>\nTap any toggle below to switch immediately. More options (including optional topic modes via /forum) can be changed anytime."
    } else {
        "<b>第 1 / 2 步 · 常用偏好设置</b>\n点击下方开关即时生效；其余细节随时可发 /settings 调整（如需话题模式可在 /forum 自定义开启）。"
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
        let owner_bound = self.owner_id() > 0;
        let footer = if owner_bound {
            if en {
                "Default uses standalone private groups. Tap below to review preferences and sign in (custom topic modes are optional in /forum)."
            } else {
                "默认采用独立私人群组模式，点击下方调整常用偏好并登录账号（话题模式可随时按需在 /forum 自定义开启）。"
            }
        } else if en {
            "Starting setup binds you as the sole owner of this bot."
        } else {
            "点击「开始初始化向导」即绑定你为本机器人管理员。"
        };
        let rich_html = bridge_core::build_rich_table_card_html(
            &rows,
            Some(title),
            Some(subtitle),
            Some(footer),
            None,
        );
        let sep = if en { ": " } else { "：" };
        let html = format!(
            "<b>{}</b> · {}\n\n{}\n\n{}",
            escape_html(title),
            escape_html(subtitle),
            rows.iter()
                .map(|r| format!("{}{sep}{}", escape_html(&r.label), escape_html(&r.value)))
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
        let sep = if en { ": " } else { "：" };
        let html = format!(
            "<b>{}</b> · {}\n\n{}\n\n{}",
            escape_html(title),
            escape_html(subtitle),
            rows.iter()
                .map(|r| format!("{}{sep}{}", escape_html(&r.label), escape_html(&r.value)))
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
                        "ob:step:2",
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

    async fn render_step3_login_card(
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
                if en { "Preferences" } else { "常用偏好" },
                pref_val,
            ),
            bridge_core::RichTableRow::plain(
                if en {
                    "Telegram User Bot"
                } else {
                    "Telegram 账号"
                },
                if tg_ok {
                    if en { "✓ Logged in" } else { "✓ 已登录" }
                } else if en {
                    "○ Not logged in"
                } else {
                    "○ 待登录"
                },
            ),
            bridge_core::RichTableRow::plain(
                if en { "WeChat Account" } else { "微信账号" },
                if wx_ok {
                    if en { "✓ Logged in" } else { "✓ 已登录" }
                } else if en {
                    "○ Waiting QR scan"
                } else {
                    "○ 待扫码登录"
                },
            ),
        ];
        let title = if en {
            "Step 2 / 2 · Connect Accounts"
        } else {
            "第 2 / 2 步 · 登录账号"
        };
        let subtitle = if tg_ok && wx_ok {
            if en { "All connected" } else { "全部就绪" }
        } else if !tg_ok {
            if en {
                "Next: Telegram sign-in"
            } else {
                "下一步：登录 Telegram 账号"
            }
        } else if en {
            "Next: WeChat QR scan"
        } else {
            "下一步：微信扫码登录"
        };
        let footer = if !tg_ok {
            if en {
                "After Telegram signs in, the WeChat QR code will appear automatically."
            } else {
                "Telegram 登录完成后会自动弹出微信登录二维码，全程无需重复输命令。"
            }
        } else if !wx_ok {
            if en {
                "Tap below to receive your WeChat login QR code."
            } else {
                "点击下方即可获取微信登录二维码。"
            }
        } else if en {
            "Both accounts are online — tap Finish to start chatting!"
        } else {
            "双端已在线，点击完成即可开始使用。"
        };
        let rich_html = bridge_core::build_rich_table_card_html(
            &rows,
            Some(title),
            Some(subtitle),
            Some(footer),
            None,
        );
        let sep = if en { ": " } else { "：" };
        let html = format!(
            "<b>{}</b> · {}\n\n{}\n\n{}",
            escape_html(title),
            escape_html(subtitle),
            rows.iter()
                .map(|r| format!("{}{sep}{}", escape_html(&r.label), escape_html(&r.value)))
                .collect::<Vec<_>>()
                .join("\n"),
            escape_html(footer)
        );
        let mut kb_rows = Vec::new();
        if !tg_ok {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en {
                        "Sign In to Telegram Account"
                    } else {
                        "开始登录 Telegram 账号"
                    },
                    "ob:login:tg",
                )
                .with_style("primary"),
            ]);
        } else if !wx_ok {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en {
                        "Get WeChat Login QR Code"
                    } else {
                        "获取微信登录二维码"
                    },
                    "ob:login:wx",
                )
                .with_style("primary"),
            ]);
        } else {
            kb_rows.push(vec![
                InlineButton::callback(
                    if en { "Finish Setup" } else { "完成初始化" },
                    "ob:done",
                )
                .with_style("primary"),
            ]);
        }
        kb_rows.push(vec![InlineButton::callback(
            if en {
                "‹ Preferences"
            } else {
                "‹ 返回偏好设置"
            },
            "ob:step:2",
        )]);
        (html, rich_html, InlineKeyboardMarkup { rows: kb_rows })
    }

    pub(crate) async fn welcome(&self, msg: &TgMessage) -> bool {
        let cfg = self.runtime_cfg.read().await.clone();
        let en = cfg.language.starts_with("en");
        if msg.chat.id < 0 {
            let notice = if en {
                "Please send /start in a private chat with the bot to open setup & status."
            } else {
                "请在机器人私聊中发送 /start 打开初始化向导与状态面板。"
            };
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    notice,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        ..Default::default()
                    },
                )
                .await;
            return true;
        }
        let owner = self.owner_id();
        if owner > 0 && msg.chat.id != owner {
            let notice = if en {
                "This bot is already bound to another owner."
            } else {
                "此机器人已绑定管理员，无法重复初始化。"
            };
            let _ = self
                .tg
                .send_message(msg.chat.id, notice, &SendOptions::default())
                .await;
            return true;
        }
        let tg_ok = match &self.user_mtproto {
            Some(u) => u.is_authorized().await,
            None => false,
        };
        let wx_ok = self.active_wxid().await.is_some();
        if owner > 0 {
            self.refresh_mini_app_menu(msg.chat.id).await;
        }
        let (html, rich_html, kb) = if tg_ok && wx_ok {
            self.render_status_dashboard(&cfg).await
        } else {
            self.render_welcome_card(&cfg).await
        };
        let compat = self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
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
                compat,
            )
            .await
            .is_ok()
    }

    pub(crate) async fn refresh_mini_app_menu(&self, chat_id: i64) {
        if !self.cfg.webui_enabled || chat_id <= 0 {
            return;
        }
        let raw = bridge_webui::v6_setting(self.store.as_ref(), "WEBUI_MINI_APP_URL")
            .await
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.cfg.webui_mini_app_url.clone());
        let Some(mini_url) = raw.as_deref().and_then(normalize_mini_app_url) else {
            return;
        };
        let label = if self.is_en().await {
            "Console"
        } else {
            "控制台"
        };
        let _ = self
            .tg
            .set_chat_menu_button_webapp(chat_id, label, &mini_url)
            .await;
    }

    pub(crate) async fn onboarding_action(
        self: &Arc<Self>,
        cb: &TgCallbackQuery,
        action: &str,
    ) {
        let en_now = self.runtime_cfg.read().await.language.starts_with("en");
        let owner = self.owner_id();
        let Some(m) = cb.message.as_ref().filter(|m| {
            m.chat.kind == "private"
                && (owner == 0 || (m.chat.id == owner && cb.from.id == owner))
        }) else {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en_now {
                        "Only the bot owner can operate this."
                    } else {
                        "仅机器人管理员可操作。"
                    }),
                    true,
                )
                .await;
            return;
        };
        // Explicit onboarding actions claim owner if unbound (`v6:TelegramOnboardingHandler.ts:73-82`).
        let should_claim = matches!(
            action,
            "start" | "step:1" | "step:2" | "step:3" | "login:tg" | "login:wx" | "done"
        ) || action.starts_with("mode:")
            || action.starts_with("quickmode:")
            || action.starts_with("tog:");
        if should_claim && owner == 0 && m.chat.id > 0 {
            self.claim_owner(m.chat.id).await;
            self.refresh_mini_app_menu(m.chat.id).await;
        }
        let card_ref = m.card_ref(Some(cb.from.id));
        let compat = self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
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
                    compat,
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
                    compat,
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
            let compat = self.is_compat_mode(m.chat.id).await;
            if !compat {
                let rich = help_rich_blocks(&lang);
                if self
                    .tg
                    .send_rich_payload(m.chat.id, &rich, &SendOptions::default())
                    .await
                    .is_ok()
                {
                    return;
                }
            }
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
            let en_flag = snapshot.language.starts_with("en");
            bridge_core::set_default_language_en(en_flag);
            bridge_automation::set_default_language_en(en_flag);
            telegram::set_default_language_en(en_flag);
            telegram_mtproto::set_default_language_en(en_flag);
            let _ = self.store.save_v6_bot_config(&snapshot).await;
            let _ = self.tg.set_my_commands(&commands_for(&snapshot.language)).await;
            self.refresh_mini_app_menu(m.chat.id).await;
            let tg_ok = match &self.user_mtproto {
                Some(u) => u.is_authorized().await,
                None => false,
            };
            let wx_ok = self.active_wxid().await.is_some();
            let (html, rich_html, kb) = if tg_ok && wx_ok {
                self.render_status_dashboard(&snapshot).await
            } else {
                self.render_welcome_card(&snapshot).await
            };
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
                    compat,
                )
                .await;
            let toast = if snapshot.language.starts_with("en") {
                "Switched to English"
            } else {
                "已切换为中文"
            };
            let _ = self.tg.answer_callback_query(&cb.id, Some(toast), false).await;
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
                    compat,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if action == "start" || action == "step:2" {
            let cfg = self.runtime_cfg.read().await.clone();
            let en = cfg.language.starts_with("en");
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
                    compat,
                )
                .await;
            let toast = if action == "start" {
                Some(if en {
                    "Setup started"
                } else {
                    "已绑定管理员，请确认常用偏好"
                })
            } else {
                None
            };
            let _ = self.tg.answer_callback_query(&cb.id, toast, false).await;
            return;
        }
        if action == "step:3" {
            let cfg = self.runtime_cfg.read().await.clone();
            let (html, rich_html, kb) = self.render_step3_login_card(&cfg).await;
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
                    compat,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if action == "step:1" {
            let cfg = self.runtime_cfg.read().await.clone();
            let en = cfg.language.starts_with("en");
            let mode = self.cfg.forum_mode(&cfg.forum_topics_mode);
            let locked = self.cfg.forum_override.is_some();
            let (html, rich_html, kb) = render_step1_mode_card(&mode, locked, en);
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
                    compat,
                )
                .await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        if let Some((is_quick, mode)) = action
            .strip_prefix("quickmode:")
            .map(|m| (true, m))
            .or_else(|| action.strip_prefix("mode:").map(|m| (false, m)))
        {
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            if let Err(err) = self.change_forum_mode(mode).await {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(&err.to_string()), true)
                    .await;
                return;
            }
            let snapshot = if is_quick {
                let mut cfg = self.runtime_cfg.write().await;
                cfg.onboarding_completed = true;
                let s = cfg.clone();
                drop(cfg);
                let _ = self.store.save_v6_bot_config(&s).await;
                s
            } else {
                self.runtime_cfg.read().await.clone()
            };
            let effective = self.cfg.forum_mode(&snapshot.forum_topics_mode);
            let (html, rich_html, kb) = if is_quick {
                self.render_status_dashboard(&snapshot).await
            } else {
                render_step1_mode_card(&effective, self.cfg.forum_override.is_some(), en)
            };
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
                    compat,
                )
                .await;
            let toast = if is_quick {
                if en {
                    format!("Mode saved: {}", mode_short(&effective, true))
                } else {
                    format!("已设为{}", mode_short(&effective, false))
                }
            } else if en {
                format!("Selected {}", mode_short(&effective, true))
            } else {
                format!("已选择{}", mode_short(&effective, false))
            };
            let _ = self.tg.answer_callback_query(&cb.id, Some(&toast), false).await;
            return;
        }
        if action == "login:tg" {
            {
                let mut cfg = self.runtime_cfg.write().await;
                if !cfg.onboarding_completed {
                    cfg.onboarding_completed = true;
                    let _ = self.store.save_v6_bot_config(&cfg).await;
                }
            }
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            let html = if en {
                "<b>Step 2 / 2 · Signing in to Telegram…</b>\nFollow the prompt below to enter your phone number and verification code. Your WeChat login QR code will appear automatically once Telegram connects."
            } else {
                "<b>第 2 / 2 步 · 正在启动 Telegram 账号登录…</b>\n请按下方提示依次输入手机号与验证码（若开启两步验证再输入密码）；登录成功后会自动弹出微信扫码二维码。"
            };
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    html,
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions::default(),
                    compat,
                )
                .await;
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Starting Telegram login…"
                    } else {
                        "正在启动 Telegram 登录…"
                    }),
                    false,
                )
                .await;
            self.start_interactive_tg_login(m.chat.id, true).await;
            return;
        }
        if action == "login:wx" {
            {
                let mut cfg = self.runtime_cfg.write().await;
                if !cfg.onboarding_completed {
                    cfg.onboarding_completed = true;
                    let _ = self.store.save_v6_bot_config(&cfg).await;
                }
            }
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            let html = if en {
                "<b>Step 2 / 2 · Fetching WeChat QR Code…</b>\nPlease open WeChat on your phone and scan the QR code that appears below."
            } else {
                "<b>第 2 / 2 步 · 正在获取微信登录二维码…</b>\n请打开手机微信扫描下方即将发送的二维码确认登录。"
            };
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    html,
                    None,
                    None,
                    Some(&card_ref),
                    &SendOptions::default(),
                    compat,
                )
                .await;
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Fetching WeChat QR…"
                    } else {
                        "正在获取微信二维码…"
                    }),
                    false,
                )
                .await;
            if let Err(e) = self.start_qr_login(m.chat.id).await {
                let err_msg = if en {
                    format!(
                        "Failed to get login QR code: {}",
                        escape_html(&e.to_string())
                    )
                } else {
                    format!("获取登录二维码失败：{}", escape_html(&e.to_string()))
                };
                let _ = self
                    .tg
                    .send_message(m.chat.id, &err_msg, &SendOptions::default())
                    .await;
            }
            return;
        }
        if let Some(key) = action.strip_prefix("tog:") {
            let (snapshot, now_on) = {
                let mut cfg = self.runtime_cfg.write().await;
                if !matches!(
                    key,
                    "receivePublicAccount" | "autoTranscript" | "selfMessage" | "autoArchive"
                ) || apply_settings_toggle(&mut cfg, key).is_none()
                {
                    let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                    return;
                }
                let on = match key {
                    "receivePublicAccount" => cfg.receive_public_account,
                    "autoTranscript" => cfg.auto_transcript,
                    "selfMessage" => cfg.self_message,
                    "autoArchive" => cfg.auto_archive,
                    _ => false,
                };
                (cfg.clone(), on)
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
                    compat,
                )
                .await;
            let toast = match (snapshot.language.starts_with("en"), now_on) {
                (true, true) => "Enabled",
                (true, false) => "Disabled",
                (false, true) => "已开启",
                (false, false) => "已关闭",
            };
            let _ = self.tg.answer_callback_query(&cb.id, Some(toast), false).await;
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
                    compat,
                )
                .await;
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if snapshot.language.starts_with("en") {
                        "Setup completed!"
                    } else {
                        "初始化完成！"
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
            .filter(|m| m.chat.id == self.owner_id())
        else {
            return;
        };
        let card_ref = m.card_ref(Some(cb.from.id));
        let mut lock = self.runtime_cfg.write().await;
        let mut cfg = lock.clone();
        let en = cfg.language.starts_with("en");
        if cfg.onboarding_completed {
            drop(lock);
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Please use /settings or /forum"
                    } else {
                        "请使用 /settings 或 /forum"
                    }),
                    false,
                )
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
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Topic mode is locked by configuration."
                            } else {
                                "当前话题模式由配置指定。"
                            }),
                            true,
                        )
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
                .answer_callback_query(
                    &cb.id,
                    Some(if en { "Failed to save" } else { "保存失败" }),
                    true,
                )
                .await;
            return;
        }
        *lock = cfg.clone();
        drop(lock);
        if key == "lang" {
            let en_flag = cfg.language.starts_with("en");
            bridge_core::set_default_language_en(en_flag);
            bridge_automation::set_default_language_en(en_flag);
            telegram::set_default_language_en(en_flag);
            telegram_mtproto::set_default_language_en(en_flag);
        }
        if key == "autoArchive" && cfg.auto_archive {
            self.trigger_auto_archive_sweep();
        }
        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
        if key == "lang" {
            let _ = self.tg.set_my_commands(&commands_for(&cfg.language)).await;
            self.refresh_mini_app_menu(m.chat.id).await;
        }
        let compat = self.is_compat_mode(m.chat.id).await;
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
                    compat,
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
                    compat,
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
        assert!(help_for("en-US").contains("/blacklist"));
        assert!(!help_for("en-US").contains("/collect"));
        let rich = help_rich_blocks("zh-CN");
        let blocks = rich["blocks"].as_array().unwrap();
        assert!(blocks.iter().any(|b| b["type"] == "table"));
        let first_table = blocks.iter().find(|b| b["type"] == "table").unwrap();
        assert_eq!(first_table["cells"][0][0]["text"]["type"], "bot_command");
        assert_eq!(first_table["cells"][0][0]["text"]["bot_command"], "/info");
    }
}
