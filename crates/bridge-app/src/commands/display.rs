use super::*;
use crate::routing::DisplayMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisplayScope {
    Chat,
    Global,
}

fn mode_name(mode: &str, en: bool) -> &'static str {
    match (mode, en) {
        ("compatible", true) => "Compatible",
        ("compatible", false) => "兼容",
        ("enhanced", true) => "Enhanced",
        ("enhanced", false) => "增强",
        ("inherit", true) => "Inherit global",
        ("inherit", false) => "继承全局",
        (_, true) => "Auto",
        (_, false) => "自动",
    }
}

impl Bridge {
    pub(crate) async fn render_display_card(
        &self,
        chat_id: i64,
        scope: DisplayScope,
        policy: &serde_json::Value,
        en: bool,
    ) -> (String, String, InlineKeyboardMarkup) {
        let effective = self.resolve_display_mode(chat_id).await;
        let effective_str = effective.as_str();
        let chat_override = policy["chats"][chat_id.to_string()]
            .as_str()
            .and_then(DisplayMode::parse)
            .map(DisplayMode::as_str);
        let env_mode = std::env::var("TELEGRAM_DISPLAY_MODE")
            .ok()
            .and_then(|v| DisplayMode::parse(&v))
            .map(DisplayMode::as_str);
        let db_global = policy["global"]
            .as_str()
            .and_then(DisplayMode::parse)
            .map(DisplayMode::as_str);
        let effective_global = env_mode.or(db_global).unwrap_or("auto");

        let rich = self.cfg.rich_messages_enabled
            && effective != DisplayMode::Compatible
            && !self.tg.is_rich_rejected(chat_id);
        let owner_premium = match &self.user_mtproto {
            Some(u) => u.is_self_premium().await,
            None => None,
        }
        .or_else(|| {
            self.interactions
                .try_lock()
                .ok()
                .and_then(|g| g.owner_is_premium)
        });
        let owner_label = match (owner_premium, en) {
            (Some(true), _) => "Premium",
            (Some(false), true) => "Non-Premium",
            (Some(false), false) => "非会员",
            (None, true) => "Unknown",
            (None, false) => "未知",
        };
        let emoji_enabled_cfg =
            bridge_webui::v6_setting(self.store.as_ref(), "WECHAT_CUSTOM_EMOJI_ENABLED")
                .await
                .ok()
                .flatten()
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
                .unwrap_or(true);
        let emoji_label = if !emoji_enabled_cfg
            || effective == DisplayMode::Compatible
            || self.tg.is_custom_emoji_rejected(chat_id)
        {
            if en { "Unsupported" } else { "当前不支持" }
        } else if self.tg.is_custom_emoji_confirmed(chat_id) {
            if en { "Supported" } else { "已确认支持" }
        } else if en {
            "Unverified"
        } else {
            "尚未确认"
        };
        let rich_label = if rich {
            if en { "Enhanced" } else { "增强" }
        } else if en {
            "Compatible"
        } else {
            "兼容"
        };

        let source_hint = if chat_override.is_some() {
            if en {
                "chat override"
            } else {
                "本会话覆盖"
            }
        } else if env_mode.is_some() {
            if en {
                "env override"
            } else {
                "环境变量"
            }
        } else if en {
            "inherits global"
        } else {
            "继承全局"
        };
        let effective_plain = if en {
            format!("{} ({source_hint})", mode_name(effective_str, true))
        } else {
            format!("{}（{source_hint}）", mode_name(effective_str, false))
        };
        let effective_html = if en {
            format!(
                "<b>{}</b> ({})",
                escape_html(mode_name(effective_str, true)),
                escape_html(source_hint)
            )
        } else {
            format!(
                "<b>{}</b>（{}）",
                escape_html(mode_name(effective_str, false)),
                escape_html(source_hint)
            )
        };
        let (global_plain, global_html) = if env_mode.is_some() {
            let env_tag = if en { "env" } else { "环境变量" };
            let plain = if en {
                format!("{} ({env_tag})", mode_name(effective_global, true))
            } else {
                format!("{}（{env_tag}）", mode_name(effective_global, false))
            };
            let html = if en {
                format!(
                    "<b>{}</b> ({env_tag})",
                    escape_html(mode_name(effective_global, true))
                )
            } else {
                format!(
                    "<b>{}</b>（{env_tag}）",
                    escape_html(mode_name(effective_global, false))
                )
            };
            (plain, html)
        } else {
            let m = mode_name(effective_global, en);
            (m.to_string(), format!("<b>{}</b>", escape_html(m)))
        };

        let title = if en { "Display Settings" } else { "展示模式设置" };
        let badge = mode_name(
            if scope == DisplayScope::Global {
                effective_global
            } else {
                effective_str
            },
            en,
        );
        let footer = if en {
            "Auto enables rich layouts and ephemeral prompts with automatic fallback; custom emoji adapts to delivery results."
        } else {
            "自动模式默认启用富媒体布局与群内临时卡片（不支持时自动回退）；原生表情按实际发送结果动态识别。"
        };

        let rows = if en {
            vec![
                RichTableRow::plain("Chat mode", &effective_plain),
                RichTableRow::plain("Global default", &global_plain),
                RichTableRow::plain("Owner", owner_label),
                RichTableRow::plain("Custom emoji", emoji_label),
                RichTableRow::plain("Rich layout", rich_label),
            ]
        } else {
            vec![
                RichTableRow::plain("生效模式", &effective_plain),
                RichTableRow::plain("全局默认", &global_plain),
                RichTableRow::plain("主人身份", owner_label),
                RichTableRow::plain("原生表情", emoji_label),
                RichTableRow::plain("富媒体布局", rich_label),
            ]
        };

        let rich_html =
            build_rich_table_card_html(&rows, Some(title), Some(badge), Some(footer), None);
        let sep = if en { ": " } else { "：" };
        let quote_lines = if en {
            [
                format!("Chat mode{sep}{effective_html}"),
                format!("Global default{sep}{global_html}"),
                format!("Owner{sep}<b>{}</b>", escape_html(owner_label)),
                format!("Custom emoji{sep}<b>{}</b>", escape_html(emoji_label)),
                format!("Rich layout{sep}<b>{}</b>", escape_html(rich_label)),
            ]
        } else {
            [
                format!("生效模式{sep}{effective_html}"),
                format!("全局默认{sep}{global_html}"),
                format!("主人身份{sep}<b>{}</b>", escape_html(owner_label)),
                format!("原生表情{sep}<b>{}</b>", escape_html(emoji_label)),
                format!("富媒体布局{sep}<b>{}</b>", escape_html(rich_label)),
            ]
        };
        let html = format!(
            "{}<b>{}</b> · <code>{}</code>\n\n<blockquote>{}</blockquote>\n<i>{}</i>",
            telegram::bot_ui_prefix("🎨 "),
            escape_html(title),
            escape_html(badge),
            quote_lines.join("\n"),
            escape_html(footer),
        );

        let scope_btn = |target: DisplayScope, text: &str, cb: &str| {
            let active = scope == target;
            let label = if active {
                format!("✓ {text}")
            } else {
                text.to_string()
            };
            InlineButton::callback(label, cb)
        };
        let mut kb_rows = vec![vec![
            scope_btn(
                DisplayScope::Chat,
                if en { "Current chat" } else { "当前会话" },
                "dp:scope:chat",
            ),
            scope_btn(
                DisplayScope::Global,
                if en { "Global default" } else { "全局默认" },
                "dp:scope:global",
            ),
        ]];

        let mode_btn = |active: bool, text: &str, cb: String| {
            let label = if active {
                format!("✓ {text}")
            } else {
                text.to_string()
            };
            let btn = InlineButton::callback(label, cb);
            if active {
                btn.with_style("success")
            } else {
                btn
            }
        };

        match scope {
            DisplayScope::Chat => {
                kb_rows.push(vec![
                    mode_btn(
                        chat_override == Some("auto"),
                        mode_name("auto", en),
                        "dp:chat:auto".into(),
                    ),
                    mode_btn(
                        chat_override == Some("compatible"),
                        mode_name("compatible", en),
                        "dp:chat:compatible".into(),
                    ),
                ]);
                kb_rows.push(vec![
                    mode_btn(
                        chat_override == Some("enhanced"),
                        mode_name("enhanced", en),
                        "dp:chat:enhanced".into(),
                    ),
                    mode_btn(
                        chat_override.is_none(),
                        mode_name("inherit", en),
                        "dp:chat:inherit".into(),
                    ),
                ]);
            }
            DisplayScope::Global => {
                let active_g = db_global.unwrap_or("auto");
                kb_rows.push(vec![
                    mode_btn(
                        active_g == "auto",
                        mode_name("auto", en),
                        "dp:global:auto".into(),
                    ),
                    mode_btn(
                        active_g == "compatible",
                        mode_name("compatible", en),
                        "dp:global:compatible".into(),
                    ),
                    mode_btn(
                        active_g == "enhanced",
                        mode_name("enhanced", en),
                        "dp:global:enhanced".into(),
                    ),
                ]);
            }
        }

        kb_rows.push(vec![
            InlineButton::callback(if en { "Done" } else { "完成" }, "dp:close")
                .with_style("primary"),
        ]);

        (html, rich_html, InlineKeyboardMarkup { rows: kb_rows })
    }

    pub(crate) async fn handle_display_command(
        &self,
        msg: &TgMessage,
        arg: &str,
        opts: &SendOptions,
    ) {
        let en = self.is_en().await;
        let mut policy = match bridge_webui::display_policy(self.store.as_ref()).await {
            Ok(v) => v,
            Err(_) => {
                let err_msg = if en {
                    "Could not read display settings; no changes were made."
                } else {
                    "无法读取展示配置，未作更改。"
                };
                let _ = self.tg.send_message(msg.chat.id, err_msg, opts).await;
                return;
            }
        };

        let mut scope = DisplayScope::Chat;
        let tokens: Vec<&str> = arg.split_whitespace().collect();
        if !tokens.is_empty() {
            let is_global = tokens[0].eq_ignore_ascii_case("global");
            if is_global {
                scope = DisplayScope::Global;
            }
            let mode_raw = if is_global {
                tokens.get(1).copied().unwrap_or("")
            } else {
                tokens[0]
            };
            let mode = mode_raw.to_ascii_lowercase();
            let expected_len = if is_global { 2 } else { 1 };
            if tokens.len() != expected_len
                || !matches!(
                    mode.as_str(),
                    "auto" | "compatible" | "enhanced" | "inherit"
                )
            {
                let usage = if en {
                    "<b>Usage</b>\n<code>/display auto | compatible | enhanced | inherit</code>\n<code>/display global auto | compatible | enhanced | inherit</code>"
                } else {
                    "<b>用法说明</b>\n<code>/display auto | compatible | enhanced | inherit</code>\n<code>/display global auto | compatible | enhanced | inherit</code>"
                };
                let _ = self.tg.send_message(msg.chat.id, usage, opts).await;
                return;
            }
            if is_global {
                policy["global"] = serde_json::json!(if mode == "inherit" {
                    "auto"
                } else {
                    mode.as_str()
                });
            } else if let Some(chats) = policy.get_mut("chats").and_then(|v| v.as_object_mut()) {
                if mode == "inherit" {
                    chats.remove(&msg.chat.id.to_string());
                } else {
                    chats.insert(msg.chat.id.to_string(), serde_json::json!(mode));
                }
            }
            policy["revision"] = serde_json::json!(Utc::now().timestamp_millis().to_string());
            if bridge_webui::save_display_policy(self.store.as_ref(), &policy)
                .await
                .is_err()
            {
                let err_msg = if en {
                    "Could not save display settings. Previous settings remain active."
                } else {
                    "展示设置保存失败，仍使用原设置。"
                };
                let _ = self.tg.send_message(msg.chat.id, err_msg, opts).await;
                return;
            }
        }

        let (html, rich_html, kb) = self
            .render_display_card(msg.chat.id, scope, &policy, en)
            .await;
        let compat = self.is_compat_mode(msg.chat.id).await;
        let _ = self
            .tg
            .deliver_rich_card(
                msg.chat.id,
                &html,
                Some(&rich_html),
                None,
                None,
                &SendOptions {
                    topic_id: msg.message_thread_id,
                    reply_markup: Some(kb),
                    ephemeral_user_id: msg.from.as_ref().map(|u| u.id),
                    ..Default::default()
                },
                compat,
            )
            .await;
    }

    pub(crate) async fn handle_display_callback(
        &self,
        cb: &TgCallbackQuery,
        m: &TgMessage,
        action: &str,
    ) {
        let en = self.is_en().await;
        if action == "close" {
            let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        }
        let mut policy = match bridge_webui::display_policy(self.store.as_ref()).await {
            Ok(v) => v,
            Err(_) => {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Could not read display settings"
                        } else {
                            "读取展示配置失败"
                        }),
                        true,
                    )
                    .await;
                return;
            }
        };

        let (scope, toast) = if let Some(s) = action.strip_prefix("scope:") {
            let next_scope = if s == "global" {
                DisplayScope::Global
            } else {
                DisplayScope::Chat
            };
            (next_scope, None)
        } else if let Some(mode) = action.strip_prefix("chat:") {
            if !matches!(mode, "auto" | "compatible" | "enhanced" | "inherit") {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                return;
            }
            if let Some(chats) = policy.get_mut("chats").and_then(|v| v.as_object_mut()) {
                if mode == "inherit" {
                    chats.remove(&m.chat.id.to_string());
                } else {
                    chats.insert(m.chat.id.to_string(), serde_json::json!(mode));
                }
            }
            policy["revision"] = serde_json::json!(Utc::now().timestamp_millis().to_string());
            if bridge_webui::save_display_policy(self.store.as_ref(), &policy)
                .await
                .is_err()
            {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Failed to save display settings"
                        } else {
                            "展示设置保存失败"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let msg = if en {
                format!("Current chat set to: {}", mode_name(mode, true))
            } else {
                format!("当前会话已切换为：{}", mode_name(mode, false))
            };
            (DisplayScope::Chat, Some(msg))
        } else if let Some(mode) = action.strip_prefix("global:") {
            if !matches!(mode, "auto" | "compatible" | "enhanced") {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                return;
            }
            policy["global"] = serde_json::json!(mode);
            policy["revision"] = serde_json::json!(Utc::now().timestamp_millis().to_string());
            if bridge_webui::save_display_policy(self.store.as_ref(), &policy)
                .await
                .is_err()
            {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Failed to save display settings"
                        } else {
                            "展示设置保存失败"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let msg = if en {
                format!("Global default set to: {}", mode_name(mode, true))
            } else {
                format!("全局默认已切换为：{}", mode_name(mode, false))
            };
            (DisplayScope::Global, Some(msg))
        } else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };

        let (html, rich_html, kb) = self
            .render_display_card(m.chat.id, scope, &policy, en)
            .await;
        let card_ref = m.card_ref(Some(cb.from.id));
        let compat = self.is_compat_mode(m.chat.id).await;
        let _ = self
            .tg
            .deliver_rich_card_ref(
                m.chat.id,
                &html,
                Some(&rich_html),
                None,
                Some(&card_ref),
                &SendOptions {
                    topic_id: m.message_thread_id,
                    reply_markup: Some(kb),
                    ..Default::default()
                },
                compat,
            )
            .await;
        let _ = self
            .tg
            .answer_callback_query(&cb.id, toast.as_deref(), false)
            .await;
    }
}
