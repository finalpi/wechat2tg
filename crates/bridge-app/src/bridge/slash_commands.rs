use super::*;

impl Bridge {
    pub(super) async fn handle_command(self: &Arc<Self>, msg: &TgMessage, raw: &str) {
        let mut parts = raw.trim().splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").split('@').next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        let opts = SendOptions {
            topic_id: msg.message_thread_id,
            ..Default::default()
        };

        let _route_guard = if matches!(
            cmd,
            "/revoke"
                | "/join"
                | "/solitaire"
                | "/rename"
                | "/remark"
                | "/nick"
                | "/announce"
                | "/at"
                | "/invite"
                | "/group"
                | "/message"
                | "/forward"
                | "/forwardothers"
                | "/quitgroup"
        ) {
            Some(self.group_create_lock.read().await)
        } else {
            None
        };
        let reply_text = match cmd {
            "/start" | "/help" => {
                if cmd == "/start" && self.welcome(msg).await {
                    return;
                }
                crate::commands::welcome::help_for(&self.runtime_cfg.read().await.language)
            }
            "/collect" | "/收藏表情" => {
                let text = match self.collect_reply(msg).await {
                    Ok(Some(t)) => t,
                    Ok(None) => return,
                    Err(e) => crate::commands::collection::sanitize_collection_error(&e),
                };
                let target_id = msg.real_reply().map(|r| r.message_id).unwrap_or(msg.message_id);
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        &text,
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_to_message_id: Some(target_id),
                            disable_link_preview: Some(true),
                            ..Default::default()
                        },
                    )
                    .await;
                return;
            }
            "/cancel" => {
                let (removed_at, removed_cmd, removed_prompt) = {
                    let mut g = self.interactions.lock().await;
                    if msg.chat.kind == "private" && msg.chat.id == self.owner_id() {
                        g.tg_auth_state = None;
                    }
                    let pending_at = g
                        .pending_mentions
                        .remove(&(msg.chat.id, msg.message_thread_id));
                    let cmd_prompt = g
                        .command_prompts
                        .remove(&(msg.chat.id, msg.message_thread_id));
                    g.command_cards.retain(|_, card| !card.belongs_to(msg));
                    let text_prompt = g
                        .take_pending_prompt(&(msg.chat.id, msg.message_thread_id));
                    (pending_at, cmd_prompt, text_prompt)
                };
                if let Some(ref at) = removed_at
                    && let Some(ref panel_ref) = at.panel_ref
                {
                    let _ = self.tg.delete_card_by_ref(panel_ref).await;
                }
                if let Some(ref cp) = removed_cmd
                    && let Some(ref panel_ref) = cp.panel_ref
                {
                    self.show_group_panel_card_ref(
                        msg.chat.id,
                        msg.message_thread_id,
                        Some(panel_ref),
                        None,
                    )
                    .await;
                    return;
                }
                if let Some(
                    PendingTextPrompt::BlacklistAdd { panel_msg_id }
                    | PendingTextPrompt::BlacklistSearch { panel_msg_id }
                    | PendingTextPrompt::BlacklistEditNote { panel_msg_id, .. }
                    | PendingTextPrompt::BlacklistEditName { panel_msg_id, .. },
                ) = removed_prompt
                {
                    self.show_blacklist_card(msg.chat.id, msg.message_thread_id, panel_msg_id)
                        .await;
                    return;
                }
                if removed_at.is_some() {
                    "已取消 @ 群成员。".into()
                } else if let Some(cp) = removed_cmd {
                    match cp.command.as_str() {
                        "/remark" => "已取消修改备注。".into(),
                        "/nick" => "已取消修改群内昵称。".into(),
                        "/follow" => "已取消扫码关注。".into(),
                        _ => "已取消当前操作。".into(),
                    }
                } else {
                    "已取消当前操作。".into()
                }
            }
            "/settings" => {
                let cfg = self.runtime_cfg.read().await.clone();
                let (html, rich_html, kb) = render_settings_card(&cfg);
                let compat =
                    self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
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
                return;
            }
            "/sync" => {
                self.handle_sync_command(msg, arg).await;
                return;
            }
            "/info" | "/member" => {
                if self.active_wxid().await.is_none() {
                    let en = self.is_en().await;
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please log in to WeChat first."
                            } else {
                                "请先登录微信"
                            },
                            &opts,
                        )
                        .await;
                    return;
                }
                let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                else {
                    let en = self.is_en().await;
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "This chat or topic is not bound to any WeChat contact or group."
                            } else {
                                "当前群组或话题没有绑定微信联系人或微信群。"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                if b.is_room {
                    self.show_directory_page(
                        msg.chat.id,
                        msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                        msg.message_thread_id,
                        DirectoryKind::Gm,
                        arg,
                        1,
                        None,
                        self.is_compat_mode(msg.chat.id).await,
                        Some(b.wxid),
                        Some(b.title),
                        None,
                    )
                    .await;
                } else {
                    self.show_contact_detail_card(
                        msg.chat.id,
                        msg.message_thread_id,
                        &b.wxid,
                        Some(&b.title),
                        None,
                        None,
                        None,
                    )
                    .await;
                }
                return;
            }
            "/members" => {
                if self.active_wxid().await.is_none() {
                    let en = self.is_en().await;
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please log in to WeChat first."
                            } else {
                                "请先登录微信"
                            },
                            &opts,
                        )
                        .await;
                    return;
                }
                let user_id = msg.from.as_ref().map(|u| u.id).unwrap_or(0);
                let compat = self.is_compat_mode(msg.chat.id).await;
                // Bare `/members` inside a bound WeChat group lists that group's members;
                // `/members <query>` switches to cross-group picker (`DirectoryKind::Gr`, matching `v6`).
                if arg.trim().is_empty()
                    && msg.chat.id < 0
                    && let Ok(Some(b)) = self
                        .store
                        .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                        .await
                    && b.is_room
                {
                    self.show_directory_page(
                        msg.chat.id,
                        user_id,
                        msg.message_thread_id,
                        DirectoryKind::Gm,
                        arg,
                        1,
                        None,
                        compat,
                        Some(b.wxid),
                        Some(b.title),
                        None,
                    )
                    .await;
                } else {
                    let q = arg.trim();
                    let matched_rooms = if !q.is_empty() {
                        self.store.list_rooms(Some(q), 20).await.unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    if !q.is_empty() && matched_rooms.is_empty() {
                        let q_low = q.to_ascii_lowercase();
                        let all_rooms = self.store.list_rooms(None, 500).await.unwrap_or_default();
                        let mut lines: Vec<String> = Vec::new();
                        for r in all_rooms {
                            if lines.len() >= 30 {
                                break;
                            }
                            let members = self
                                .store
                                .list_room_members(&r.chatroom_id)
                                .await
                                .unwrap_or_default();
                            for m in members {
                                let best = m.best_name();
                                if best.to_ascii_lowercase().contains(&q_low)
                                    || m.nickname.to_ascii_lowercase().contains(&q_low)
                                    || m.wxid.to_ascii_lowercase().contains(&q_low)
                                {
                                    lines.push(format!(
                                        "• <b>{}</b> (<code>{}</code>) — {}",
                                        escape_html(best),
                                        escape_html(&m.wxid),
                                        escape_html(r.display_name()),
                                    ));
                                    if lines.len() >= 30 {
                                        break;
                                    }
                                }
                            }
                        }
                        if !lines.is_empty() {
                            let html = format!(
                                "<b>跨群成员搜索</b>（<code>{}</code>，共 {} 条）\n\n{}",
                                escape_html(q),
                                lines.len(),
                                lines.join("\n")
                            );
                            let _ = self
                                .tg
                                .deliver_rich_card_ref(
                                    msg.chat.id,
                                    &html,
                                    None,
                                    None,
                                    None,
                                    &opts,
                                    compat,
                                )
                                .await;
                            return;
                        }
                    }
                    self.show_directory_page(
                        msg.chat.id,
                        user_id,
                        msg.message_thread_id,
                        DirectoryKind::Gr,
                        arg,
                        1,
                        None,
                        compat,
                        None,
                        None,
                        None,
                    )
                    .await;
                }
                return;
            }
            "/group" => {
                if !arg.is_empty() {
                    let (sub, rest) = arg
                        .split_once(char::is_whitespace)
                        .map(|(a, b)| (a.trim(), b.trim()))
                        .unwrap_or((arg.trim(), ""));
                    match sub.to_ascii_lowercase().as_str() {
                        "invite" | "邀请" => {
                            self.run_extra(msg, "/invite", rest, false).await;
                            return;
                        }
                        "announce" | "公告" => {
                            self.run_extra(msg, "/announce", rest, false).await;
                            return;
                        }
                        "remark" | "备注" => {
                            self.run_extra(msg, "/remark", rest, false).await;
                            return;
                        }
                        "name" | "rename" | "群名" => {
                            self.run_extra(msg, "/rename", rest, false).await;
                            return;
                        }
                        "nick" | "群昵称" => {
                            self.run_extra(msg, "/nick", rest, false).await;
                            return;
                        }
                        "quit" | "退群" | "退出" => {
                            if let Ok(Some(b)) = self
                                .store
                                .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                                .await
                                && b.is_room
                            {
                                let qg_token = self.interactions.lock().await.register_callback(
                                    PendingCallbackAction::QuitGroupConfirm {
                                        room_wxid: b.wxid.clone(),
                                        title: b.title.clone(),
                                    },
                                );
                                let kb = InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        "⚠️ 确认退出群聊",
                                        format!("qg:{qg_token}"),
                                    )
                                    .with_style("danger"),
                                    InlineButton::callback("取消", "gm:cancel"),
                                ]);
                                let html = format!(
                                    "<b>⚠️ 确认退出微信群聊？</b>\n\n目标群聊：<b>{}</b>\n微信群 ID：<code>{}</code>\n\n<i>退出后将无法再接收该群消息且不可撤销；本地绑定关系会同步解除，Telegram 已有历史记录不会被删除。</i>",
                                    escape_html(&b.title),
                                    escape_html(&b.wxid)
                                );
                                let compat = self.compatible_display(msg.chat.id).await
                                    || !self.cfg.rich_messages_enabled;
                                let _ = self
                                    .tg
                                    .deliver_rich_card(
                                        msg.chat.id,
                                        &html,
                                        None,
                                        None,
                                        None,
                                        &SendOptions {
                                            topic_id: msg.message_thread_id,
                                            reply_markup: Some(kb),
                                            ..Default::default()
                                        },
                                        compat,
                                    )
                                    .await;
                                return;
                            }
                            let _ = self
                                .tg
                                .send_message(msg.chat.id, "当前会话尚未绑定微信群。", &opts)
                                .await;
                            return;
                        }
                        _ => {}
                    }
                }
                self.show_group_panel_card(msg.chat.id, msg.message_thread_id, None, None)
                    .await;
                return;
            }
            "/message" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                if msg.chat.id >= 0 {
                    if en {
                        "Only supported in groups"
                    } else {
                        "仅支持群组中使用"
                    }
                    .into()
                } else if let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                {
                    let (html, rich_html, kb) = render_receive_status_card(
                        b.enabled,
                        &crate::commands::guard::toggle_key(&b),
                        en,
                    );
                    let compat = self.compatible_display(msg.chat.id).await
                        || !self.cfg.rich_messages_enabled;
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
                    return;
                } else {
                    if en {
                        "This group is not bound yet"
                    } else {
                        "该群组暂未绑定"
                    }
                    .into()
                }
            }
            "/forward" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                if msg.chat.id >= 0 {
                    if en {
                        "Only supported in groups"
                    } else {
                        "仅支持群组中使用"
                    }
                    .into()
                } else if let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                {
                    let (html, rich_html, kb) = render_forward_status_card(
                        b.forward_others,
                        &crate::commands::guard::toggle_key(&b),
                        en,
                    );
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
                    return;
                } else {
                    if en {
                        "This group is not bound yet"
                    } else {
                        "该群组暂未绑定"
                    }
                    .into()
                }
            }
            "/display" => {
                let en = self
                    .runtime_cfg
                    .read()
                    .await
                    .language
                    .starts_with("en");
                let mut policy = match bridge_webui::display_policy(self.store.as_ref()).await {
                    Ok(v) => v,
                    Err(_) => {
                        let err_msg = if en {
                            "Could not read display settings; no changes were made."
                        } else {
                            "无法读取展示配置，未作更改。"
                        };
                        let _ = self.tg.send_message(msg.chat.id, err_msg, &opts).await;
                        return;
                    }
                };
                let usage = "/display auto | compatible | enhanced | inherit\n/display global auto | compatible | enhanced | inherit";
                let tokens: Vec<&str> = arg.split_whitespace().collect();
                if !tokens.is_empty() {
                    let is_global = tokens[0].eq_ignore_ascii_case("global");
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
                        let _ = self.tg.send_message(msg.chat.id, usage, &opts).await;
                        return;
                    }
                    if is_global {
                        policy["global"] = serde_json::json!(mode.as_str());
                    } else if let Some(chats) =
                        policy.get_mut("chats").and_then(|v| v.as_object_mut())
                    {
                        if mode == "inherit" {
                            chats.remove(&msg.chat.id.to_string());
                        } else {
                            chats.insert(msg.chat.id.to_string(), serde_json::json!(mode));
                        }
                    }
                    policy["revision"] =
                        serde_json::json!(Utc::now().timestamp_millis().to_string());
                    if bridge_webui::save_display_policy(self.store.as_ref(), &policy)
                        .await
                        .is_err()
                    {
                        let err_msg = if en {
                            "Could not save display settings. Previous settings remain active."
                        } else {
                            "展示设置保存失败，仍使用原设置。"
                        };
                        let _ = self.tg.send_message(msg.chat.id, err_msg, &opts).await;
                        return;
                    }
                }
                let effective_mode = self.resolve_display_mode(msg.chat.id).await.as_str();
                let rich = self.cfg.rich_messages_enabled
                    && !self.compatible_display(msg.chat.id).await
                    && !self.tg.is_rich_rejected(msg.chat.id);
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
                    (Some(true), true) => "Premium",
                    (Some(true), false) => "Premium",
                    (Some(false), true) => "non-Premium",
                    (Some(false), false) => "非会员",
                    (None, true) => "unknown",
                    (None, false) => "未知",
                };
                let emoji_enabled_cfg = bridge_webui::v6_setting(
                    self.store.as_ref(),
                    "WECHAT_CUSTOM_EMOJI_ENABLED",
                )
                .await
                .ok()
                .flatten()
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
                .unwrap_or(true);
                let emoji_label = if !emoji_enabled_cfg
                    || self.compatible_display(msg.chat.id).await
                    || self.tg.is_custom_emoji_rejected(msg.chat.id)
                {
                    if en { "unsupported" } else { "当前不支持" }
                } else if self.tg.is_custom_emoji_confirmed(msg.chat.id) {
                    if en { "supported" } else { "已确认支持" }
                } else if en {
                    "unknown"
                } else {
                    "尚未确认"
                };
                let text = if en {
                    format!(
                        "Display mode: {effective_mode}\nConfigured owner: {owner_label}\nCustom emoji capability: {emoji_label}\nRich layout: {}\nAuto enables rich layouts and ephemeral prompts with automatic fallback on rejection; custom emoji adapts to delivery results. Client versions cannot be detected.\n{usage}",
                        if rich { "enabled" } else { "compatible" }
                    )
                } else {
                    format!(
                        "当前会话展示：{effective_mode}\n已绑定主人：{owner_label}\n原生表情能力：{emoji_label}\n富媒体布局：{}\n自动模式默认启用富媒体布局与群内临时卡片（不支持时自动回退）；原生表情按实际发送结果动态识别。手动关闭与 compatible 优先。无法识别接收端版本。\n{usage}",
                        if rich { "增强" } else { "兼容" }
                    )
                };
                let _ = self.tg.send_message(msg.chat.id, &text, &opts).await;
                return;
            }
            "/relogin" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let candidate_wxid = match self.active_wxid().await {
                    Some(w) => Some(w),
                    None => self
                        .store
                        .get_session()
                        .await
                        .ok()
                        .flatten()
                        .map(|s| s.wxid)
                        .filter(|s| !s.trim().is_empty()),
                };
                if let Some(wxid) = candidate_wxid {
                    match self.wx.twice_auto_auth(&wxid).await {
                        Ok(r) if self.verify_reauth_live(&wxid, &r).await => {
                            *self.active_wxid.write().await = Some(wxid.clone());
                            self.wechat_connected_at.store(
                                Utc::now().timestamp(),
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            crate::notify::wechat_online(true);
                            if let Some(ref wui) = self.webui_state {
                                wui.publish_event(WebUiEvent::StatusChanged {
                                    wechat_logged_in: true,
                                });
                            }
                            let _ = self.wx.enable_auto_heartbeat(&wxid).await;
                            self.send_wechat_login_ready_card(msg.chat.id).await;
                            return;
                        }
                        _ => {
                            *self.active_wxid.write().await = None;
                            let _ = self.store.clear_session().await;
                            crate::notify::wechat_online(false);
                            if let Some(ref wui) = self.webui_state {
                                wui.publish_event(WebUiEvent::StatusChanged {
                                    wechat_logged_in: false,
                                });
                            }
                            let fallback_msg = if en {
                                "Secondary login failed. Clearing stale session and requesting a fresh QR code…"
                            } else {
                                "二次登录失败，正在清理旧会话并重新获取登录二维码…"
                            };
                            let _ = self
                                .tg
                                .send_message(msg.chat.id, fallback_msg, &opts)
                                .await;
                            self.cancel_active_qr_login().await;
                            if let Err(e) = self.start_qr_login(msg.chat.id).await {
                                if en {
                                    format!(
                                        "Failed to fetch login QR code: {}",
                                        escape_html(&e.to_string())
                                    )
                                } else {
                                    format!("获取登录二维码失败：{}", escape_html(&e.to_string()))
                                }
                            } else {
                                return;
                            }
                        }
                    }
                } else if let Err(e) = self.start_qr_login(msg.chat.id).await {
                    if en {
                        format!(
                            "Failed to fetch login QR code: {}",
                            escape_html(&e.to_string())
                        )
                    } else {
                        format!("获取登录二维码失败：{}", escape_html(&e.to_string()))
                    }
                } else {
                    return;
                }
            }
            "/orphans" => {
                if arg.is_empty() {
                    self.show_orphans_card(msg.chat.id, None).await;
                    return;
                }
                self.orphan_groups(msg, arg)
                    .await
                    .unwrap_or_else(|e| escape_html(&e.to_string()))
            }
            "/quit" | "/unbind" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let delete = cmd == "/quit" || arg.eq_ignore_ascii_case("delete");
                if delete {
                    let user_ok = match &self.user_mtproto {
                        Some(u) => u.is_authorized().await,
                        None => false,
                    };
                    if !user_ok {
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                if en {
                                    "Please log in to user bot first"
                                } else {
                                    "请先登录 user bot"
                                },
                                &opts,
                            )
                            .await;
                        return;
                    }
                }
                if msg.chat.id >= 0 {
                    if en {
                        "Only supported in groups"
                    } else {
                        "仅支持群组中使用"
                    }
                    .into()
                } else {
                    match self.unbind_chat(msg, delete).await {
                        Ok(Some(reply)) => reply,
                        Ok(None) => return,
                        Err(e) => if en {
                            format!("Unbind failed: {}", escape_html(&e.to_string()))
                        } else {
                            format!("未完成解绑：{}", escape_html(&e.to_string()))
                        },
                    }
                }
            }
            "/popout" | "/fold" => {
                if arg.is_empty() {
                    let is_fold = cmd == "/fold";
                    let card = if !is_fold {
                        if let Some(tid) = msg.message_thread_id {
                            self.render_topic_switch_card(msg.chat.id, tid).await
                        } else {
                            None
                        }
                    } else if msg.chat.id < 0 && msg.message_thread_id.is_none() {
                        self.render_standalone_switch_card(msg.chat.id).await
                    } else {
                        None
                    };
                    if let Some((html, rich_html, kb)) = card {
                        let compat = self.compatible_display(msg.chat.id).await
                            || !self.cfg.rich_messages_enabled;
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
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await;
                        return;
                    }
                    if is_fold {
                        if msg.chat.id < 0 && msg.message_thread_id.is_none() {
                            "当前群尚未绑定微信会话。".into()
                        } else {
                            "请在已绑定的独立群内使用 /fold 将该群收进话题；或在话题内使用 /popout 提取为独立群。".into()
                        }
                    } else if msg.message_thread_id.is_some() {
                        "当前话题尚未绑定微信会话。".into()
                    } else {
                        "请在话题群的具体话题内使用 /popout 将该会话提取为独立群；或在独立群内使用 /fold 收入话题。".into()
                    }
                } else {
                    self.switch_route(msg, cmd == "/fold", arg)
                        .await
                        .unwrap_or_else(|e| format!("切换未完成：{}", escape_html(&e.to_string())))
                }
            }
            "/add" | "/follow" | "/location" | "/creategroup" | "/remark" | "/nick" | "/at" => {
                self.run_extra(msg, cmd, arg, false).await;
                return;
            }
            "/invite" | "/rename" | "/announce" | "/quitgroup" => {
                if self.active_wxid().await.is_none() {
                    if self.is_en().await {
                        "Please log in to WeChat first".into()
                    } else {
                        "请先登录微信".into()
                    }
                } else {
                    match self
                        .store
                        .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                    {
                        None => {
                            "请在已绑定的微信群或好友聊天中使用 /group（创建新群请使用 /creategroup）。"
                                .into()
                        }
                        Some(b) if !b.is_room => {
                            self.show_group_panel_card(
                                msg.chat.id,
                                msg.message_thread_id,
                                None,
                                None,
                            )
                            .await;
                            return;
                        }
                        Some(b)
                            if cmd == "/quitgroup"
                                && (b.wxid.ends_with("@chatroom")
                                    || b.wxid.ends_with("@im.chatroom")) =>
                        {
                            let token = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::QuitGroupConfirm {
                                    room_wxid: b.wxid.clone(),
                                    title: b.title.clone(),
                                },
                            );
                            let kb = InlineKeyboardMarkup::single_row(vec![
                                InlineButton::callback("⚠️ 确认退出群聊", format!("qg:{token}"))
                                    .with_style("danger"),
                                InlineButton::callback("取消", "gm:cancel"),
                            ]);
                            let confirm_html = format!(
                                "<b>⚠️ 确认退出微信群聊？</b>\n\n目标群聊：<b>{}</b>\n微信群 ID：<code>{}</code>\n\n<i>退出后将无法再接收该群消息且不可撤销；本地绑定关系会同步解除，Telegram 已有历史记录不会被删除。</i>",
                                escape_html(&b.title),
                                escape_html(&b.wxid)
                            );
                            let compat = self.is_compat_mode(msg.chat.id).await;
                            let _ = self
                                .tg
                                .deliver_rich_card_ref(
                                    msg.chat.id,
                                    &confirm_html,
                                    None,
                                    None,
                                    None,
                                    &SendOptions {
                                        topic_id: msg.message_thread_id,
                                        reply_markup: Some(kb),
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                            return;
                        }
                        Some(_) if cmd == "/quitgroup" => "当前会话尚未绑定微信群。".into(),
                        Some(_) => {
                            self.run_extra(msg, cmd, arg, false).await;
                            return;
                        }
                    }
                }
            }
            "/solitaire" => {
                let en = self.is_en().await;
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en { "WeChat is not logged in." } else { "微信未登录。" },
                            &opts,
                        )
                        .await;
                    return;
                };
                let parts_vec: Vec<&str> = arg.split('|').map(str::trim).collect();
                let title = parts_vec.first().copied().unwrap_or("");
                let first = parts_vec.get(1).copied().unwrap_or("");
                let tail = if parts_vec.len() > 2 {
                    let joined = parts_vec[2..].join(" | ");
                    (!joined.trim().is_empty()).then_some(joined)
                } else {
                    None
                };
                if title.is_empty() || first.is_empty() {
                    if en {
                        "Usage: /solitaire Title | First entry | Footer"
                    } else {
                        "用法：/solitaire 标题 | 首条 | 尾注"
                    }
                    .into()
                } else if let Ok(Some(b)) = self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                    && b.is_room
                {
                    match self
                        .wx
                        .send_solitaire_create(&wxid, &b.wxid, title, first, tail.as_deref())
                        .await
                    {
                        wechat_pad::SolitaireOutcome::Joined {
                            title: updated_title,
                            new_msg_id,
                        } => {
                            if let Some(updated) = updated_title {
                                self.send_solitaire_update(
                                    msg.chat.id,
                                    msg.message_thread_id,
                                    &b.wxid,
                                    &updated,
                                    new_msg_id.as_deref().unwrap_or(""),
                                )
                                .await;
                                return;
                            }
                            if en {
                                format!("Started solitaire \"<b>{}</b>\".", escape_html(title))
                            } else {
                                format!("已发起接龙「<b>{}</b>」。", escape_html(title))
                            }
                        }
                        wechat_pad::SolitaireOutcome::Rejected { reason } => {
                            if en {
                                format!("Rejected by WeChat: {}", escape_html(&reason))
                            } else {
                                format!("微信没有接受：{}", escape_html(&reason))
                            }
                        }
                        wechat_pad::SolitaireOutcome::Unknown => if en {
                            "No confirmation from WeChat. Please check in the WeChat client."
                        } else {
                            "没收到微信确认，请到微信看一眼。"
                        }
                        .into(),
                    }
                } else {
                    if en {
                        "This command can only be used inside a bound WeChat group chat."
                    } else {
                        "只能在已绑定微信群的群里发起。"
                    }
                    .into()
                }
            }
            "/join" => {
                let en = self.is_en().await;
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en { "WeChat is not logged in." } else { "微信未登录。" },
                            &opts,
                        )
                        .await;
                    return;
                };
                let target = {
                    let mut inter = self.interactions.lock().await;
                    let scope_key = (msg.chat.id, msg.message_thread_id);
                    if !arg.trim().is_empty() {
                        if let Some(PendingTextPrompt::SolitaireJoinCustom {
                            to_wxid,
                            new_msg_id,
                            title,
                        }) = inter.take_pending_prompt(&scope_key)
                        {
                            Some((to_wxid, new_msg_id, title))
                        } else {
                            inter.latest_solitaire.get(&scope_key).cloned()
                        }
                    } else if inter.is_pending_prompt_fresh(&scope_key)
                        && let Some(PendingTextPrompt::SolitaireJoinCustom {
                            to_wxid,
                            new_msg_id,
                            title,
                        }) = inter.pending_prompts.get(&scope_key)
                    {
                        Some((to_wxid.clone(), new_msg_id.clone(), title.clone()))
                    } else {
                        inter.latest_solitaire.get(&scope_key).cloned()
                    }
                };
                let Some((to_wxid, new_msg_id, title)) = target else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "No active solitaire found in this chat. Tap the button on a solitaire message first."
                            } else {
                                "还没找到可参与的接龙，请先在接龙消息上点按钮。"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                if !self.bound_target(msg, &to_wxid).await {
                    self.stale_command(msg).await;
                    return;
                }
                if arg.is_empty() {
                    self.interactions.lock().await.set_pending_prompt(
                        (msg.chat.id, msg.message_thread_id),
                        PendingTextPrompt::SolitaireJoinCustom {
                            to_wxid,
                            new_msg_id,
                            title,
                        },
                    );
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Send your solitaire entry to submit."
                            } else {
                                "请输入接龙内容，发送即提交。"
                            },
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                reply_to_message_id: Some(msg.message_id),
                                reply_markup: Some(prompt_cancel_markup(en)),
                                ..Default::default()
                            },
                        )
                        .await;
                    return;
                }
                let entry = arg.to_string();
                if entry.trim().is_empty() {
                    if en { "Entry cannot be empty." } else { "内容不能为空。" }.into()
                } else {
                    match self
                        .wx
                        .send_solitaire_join(&wxid, &to_wxid, &entry, &new_msg_id)
                        .await
                    {
                        wechat_pad::SolitaireOutcome::Joined {
                            title: updated_title,
                            new_msg_id: updated_id,
                        } => {
                            if let Some(updated) = updated_title {
                                self.send_solitaire_update(
                                    msg.chat.id,
                                    msg.message_thread_id,
                                    &to_wxid,
                                    &updated,
                                    updated_id.as_deref().unwrap_or(&new_msg_id),
                                )
                                .await;
                                return;
                            }
                            if en {
                                format!(
                                    "Joined solitaire \"{}\": <b>{}</b>",
                                    escape_html(&title),
                                    escape_html(&entry)
                                )
                            } else {
                                format!(
                                    "已参与接龙「{}」：<b>{}</b>",
                                    escape_html(&title),
                                    escape_html(&entry)
                                )
                            }
                        }
                        wechat_pad::SolitaireOutcome::Rejected { reason } => {
                            if en {
                                format!("Rejected by WeChat: {}", escape_html(&reason))
                            } else {
                                format!("微信没有接受：{}", escape_html(&reason))
                            }
                        }
                        wechat_pad::SolitaireOutcome::Unknown => if en {
                            "No confirmation from WeChat. Please check in the WeChat client."
                        } else {
                            "没收到微信确认，请到微信看一眼。"
                        }
                        .into(),
                    }
                }
            }
            "/revoke" => {
                let en = self.is_en().await;
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please log in to WeChat first"
                            } else {
                                "请先登录微信"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                let Some(reply) = msg.real_reply() else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please reply to the message you want to revoke"
                            } else {
                                "请回复需要撤回的消息"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                match self
                    .store
                    .find_link_by_tg(msg.chat.id, reply.message_id)
                    .await
                {
                    Ok(Some(link)) => match self.revoke_owned(msg, &wxid, &link, en).await {
                        Ok(()) => if en {
                            "Revoke request sent"
                        } else {
                            "撤回请求已发送"
                        }
                        .into(),
                        Err(e) => if en {
                            format!("Revoke failed: {}", escape_html(&e.to_string()))
                        } else {
                            format!("撤回失败：{}", escape_html(&e.to_string()))
                        },
                    },
                    _ => if en { "Revoke failed" } else { "撤回失败" }.into(),
                }
            }
            "/logout" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Please log in to WeChat first"
                            } else {
                                "请先登录微信"
                            },
                            &opts,
                        )
                        .await;
                    return;
                };
                self.cancel_active_qr_login().await;
                let logout_res = self.wx.logout(&wxid).await;
                let _ = self.store.set_kv("wx-signed-out", "1").await;
                let _ = self.store.clear_session().await;
                *self.active_wxid.write().await = None;
                crate::notify::wechat_online(false);
                if let Some(ref wui) = self.webui_state {
                    wui.publish_event(WebUiEvent::StatusChanged {
                        wechat_logged_in: false,
                    });
                }
                *self.interactions.lock().await = InteractionStore::default();
                match logout_res {
                    Ok(()) => if en {
                        "Logout successful"
                    } else {
                        "退出登录成功"
                    }
                    .into(),
                    Err(e) => if en {
                        format!(
                            "Local WeChat session cleared (server notice: {}). Run /login to sign in again.",
                            escape_html(&e.to_string())
                        )
                    } else {
                        format!(
                            "已清理本地微信会话（服务端提示：{}）。如需重新登录请执行 /login。",
                            escape_html(&e.to_string())
                        )
                    },
                }
            }
            "/ai" => {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let compat =
                    self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
                let is_managed_forum = msg.chat.is_forum == Some(true)
                    || self
                        .store
                        .managed_forum_ids()
                        .await
                        .unwrap_or_default()
                        .contains(&msg.chat.id);
                if is_managed_forum {
                    let topic_bound = msg.message_thread_id.is_some()
                        && matches!(
                            self.store
                                .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                                .await,
                            Ok(Some(_))
                        );
                    if !topic_bound {
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                if en {
                                    "Please use /ai inside a bound topic."
                                } else {
                                    "请在已绑定的话题中使用 /ai。"
                                },
                                &opts,
                            )
                            .await;
                        return;
                    }
                }
                if arg.is_empty() || arg.eq_ignore_ascii_case("help") {
                    let html = if en {
                        [
                            "<b>AI</b>",
                            "<code>/ai status</code>",
                            "/ai [extra instruction]  Generate reply suggestions from the current chat context",
                            "/ai -n &lt;count&gt; [extra instruction]  Specify context message count for this request",
                            "/ai context &lt;count&gt;  Save default context message count",
                            "",
                            "<i>Configure in .env: AI_API_KEY, AI_API_URL, AI_MODEL, AI_CONTEXT_LIMIT</i>",
                        ]
                        .join("\n")
                    } else {
                        [
                            "<b>AI</b>",
                            "<code>/ai status</code>",
                            "/ai [额外要求]  根据当前聊天上下文生成回复建议",
                            "/ai -n &lt;条数&gt; [额外要求]  指定本次使用的上下文消息条数",
                            "/ai context &lt;条数&gt;  保存默认上下文消息条数",
                            "",
                            "<i>配置项请写入 .env：AI_API_KEY、AI_API_URL、AI_MODEL、AI_CONTEXT_LIMIT</i>",
                        ]
                        .join("\n")
                    };
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            &html,
                            None,
                            None,
                            None,
                            &opts,
                            compat,
                        )
                        .await;
                    return;
                }
                if arg.eq_ignore_ascii_case("status") {
                    let api_url = bridge_webui::v6_setting(self.store.as_ref(), "AI_API_URL")
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let api_key = bridge_webui::v6_setting(self.store.as_ref(), "AI_API_KEY")
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let model = bridge_webui::v6_setting(self.store.as_ref(), "AI_MODEL")
                        .await
                        .ok()
                        .flatten()
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or_else(|| "gpt-4o-mini".into());
                    let ctx_limit = self.effective_ai_context_limit().await;
                    let unset = if en { "Not configured" } else { "未配置" };
                    let configured = if en { "Configured" } else { "已配置" };
                    let html = [
                        "<b>AI Status</b>".to_string(),
                        format!(
                            "API Key：<code>{}</code>",
                            if api_key.trim().is_empty() { unset } else { configured }
                        ),
                        format!(
                            "API URL：<code>{}</code>",
                            escape_html(if api_url.trim().is_empty() {
                                unset
                            } else {
                                api_url.trim()
                            })
                        ),
                        format!("Model：<code>{}</code>", escape_html(model.trim())),
                        format!("Context：<code>{ctx_limit}</code>"),
                    ]
                    .join("\n");
                    let _ = self
                        .tg
                        .deliver_rich_card_ref(
                            msg.chat.id,
                            &html,
                            None,
                            None,
                            None,
                            &opts,
                            compat,
                        )
                        .await;
                    return;
                }
                let (limit, arg) = match self.ai_args(arg, en).await {
                    Ok((0, count)) => {
                        let saved_msg = if en {
                            format!("Default AI context message count saved as {count}")
                        } else {
                            format!("AI 默认上下文消息条数已保存为 {count}")
                        };
                        let _ = self.tg.send_message(msg.chat.id, &saved_msg, &opts).await;
                        return;
                    }
                    Ok(parsed) => parsed,
                    Err(e) => {
                        let _ = self
                            .tg
                            .send_message(msg.chat.id, &escape_html(&e.to_string()), &opts)
                            .await;
                        return;
                    }
                };
                let api_url = bridge_webui::v6_setting(self.store.as_ref(), "AI_API_URL")
                    .await
                    .ok()
                    .flatten()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_default();
                let api_key = bridge_webui::v6_setting(self.store.as_ref(), "AI_API_KEY")
                    .await
                    .ok()
                    .flatten()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_default();
                let model = bridge_webui::v6_setting(self.store.as_ref(), "AI_MODEL")
                    .await
                    .ok()
                    .flatten()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| "gpt-4o-mini".into());
                if api_url.trim().is_empty() || api_key.trim().is_empty() {
                    if en {
                        "AI is not configured. Please set AI_API_KEY and AI_API_URL in WebUI Settings or .env first"
                    } else {
                        "AI 未配置，请先在 WebUI「设置 → AI 与语音」或 .env 中配置 AI_API_KEY 和 AI_API_URL"
                    }
                    .into()
                } else {
                    let history = if let Ok(Some(b)) = self
                        .store
                        .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                        .await
                    {
                        let fetch_limit = (limit.saturating_mul(3)).clamp(1, 600);
                        let rows = self
                            .store
                            .list_inbox_messages(&b.wxid, None, fetch_limit)
                            .await
                            .unwrap_or_default();
                        let mut filtered: Vec<String> = rows
                            .into_iter()
                            .filter(|m| !m.body.trim_start().starts_with('/'))
                            .filter_map(|m| {
                                let who = if m.direction == "outgoing" {
                                    if en { "Me" } else { "我" }
                                } else {
                                    m.sender_name.as_deref().unwrap_or(&m.direction)
                                };
                                let trimmed = m.body.trim();
                                let content = if !trimmed.is_empty() {
                                    trimmed.chars().take(1000).collect::<String>()
                                } else {
                                    match m.msg_type.as_deref().unwrap_or("") {
                                        "image" => "[图片]".to_string(),
                                        "voice" => "[语音]".to_string(),
                                        "video" => "[视频]".to_string(),
                                        "emoji" => "[表情]".to_string(),
                                        "file" => "[文件]".to_string(),
                                        "location" => "[位置]".to_string(),
                                        "link" => "[链接]".to_string(),
                                        "red_packet" => "[红包]".to_string(),
                                        "transfer" => "[转账]".to_string(),
                                        "channels" => "[视频号]".to_string(),
                                        "mini_app" => "[小程序]".to_string(),
                                        _ => return None,
                                    }
                                };
                                Some(format!("{who}: {content}"))
                            })
                            .collect();
                        let keep = (limit as usize).max(1);
                        if filtered.len() > keep {
                            filtered = filtered.split_off(filtered.len() - keep);
                        }
                        filtered.join("\n")
                    } else {
                        String::new()
                    };
                    let sys_prompt = if en {
                        "You are a concise, natural chat reply assistant. Match the style of 'Me' in the chat history."
                    } else {
                        "你是一个简洁、自然的中文聊天回复助手，请尽量贴合聊天记录中「我」的说话风格。"
                    };
                    let user_prompt = if !history.is_empty() && arg.is_empty() {
                        if en {
                            format!(
                                "Based on the recent chat history below, give 3 short, natural replies I can send directly, one per line without numbering or quotes:\n\n{history}"
                            )
                        } else {
                            format!(
                                "以下是最近的微信聊天记录，请模仿「我」的语气给出 3 条自然、简短可直接发送的回复建议，每条单独一行，不要带编号或引号：\n\n{history}"
                            )
                        }
                    } else if !history.is_empty() {
                        if en {
                            format!(
                                "{arg}\n\nBased on the recent chat history below, give 3 replies I can send directly, one per line without numbering or quotes:\n{history}"
                            )
                        } else {
                            format!(
                                "{arg}\n\n以下是最近聊天记录，请给出 3 条可直接发送的回复建议，每条单独一行，不要带编号或引号：\n{history}"
                            )
                        }
                    } else {
                        arg.to_string()
                    };
                    let placeholder = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Generating reply suggestions..."
                            } else {
                                "正在生成回复建议..."
                            },
                            &opts,
                        )
                        .await
                        .ok()
                        .map(|m| m.message_id);
                    let clean_url = api_url.trim().trim_end_matches('/');
                    let endpoint = if clean_url.ends_with("/chat/completions") {
                        clean_url.to_string()
                    } else {
                        format!("{clean_url}/chat/completions")
                    };
                    let http = reqwest::Client::builder()
                        .timeout(Duration::from_secs(60))
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .unwrap_or_default();
                    let ai_result: Result<serde_json::Value> = async {
                        let send_req = |use_completion_tokens: bool| {
                            let mut payload = serde_json::json!({
                                "model": model,
                                "temperature": 0.7,
                                "messages": [
                                    { "role": "system", "content": sys_prompt },
                                    { "role": "user", "content": user_prompt }
                                ]
                            });
                            if use_completion_tokens {
                                payload["max_completion_tokens"] = serde_json::json!(800);
                            } else {
                                payload["max_tokens"] = serde_json::json!(800);
                            }
                            http.post(&endpoint)
                                .bearer_auth(api_key.trim())
                                .json(&payload)
                                .send()
                        };
                        let mut resp = send_req(false).await?;
                        if resp.status().as_u16() == 400 {
                            let err_body = read_bounded_body(resp, 1024 * 1024).await?;
                            if err_body.contains("max_completion_tokens")
                                || err_body.contains("max_tokens")
                            {
                                resp = send_req(true).await?;
                            } else {
                                anyhow::bail!(
                                    "HTTP 400: {}",
                                    err_body.chars().take(240).collect::<String>()
                                );
                            }
                        }
                        let status = resp.status();
                        let raw_body = read_bounded_body(resp, 1024 * 1024).await?;
                        if !status.is_success() {
                            anyhow::bail!(
                                "HTTP {}: {}",
                                status.as_u16(),
                                raw_body.chars().take(240).collect::<String>()
                            );
                        }
                        Ok(serde_json::from_str::<serde_json::Value>(&raw_body)?)
                    }
                    .await;
                    let final_html = match ai_result {
                        Ok(v) => {
                            let content_val = v.pointer("/choices/0/message/content");
                            let reply_owned = if let Some(s) = content_val.and_then(|c| c.as_str()) {
                                s.trim().to_string()
                            } else if let Some(arr) = content_val.and_then(|c| c.as_array()) {
                                arr.iter()
                                    .filter_map(|p| {
                                        p.get("text")
                                            .and_then(|t| t.as_str())
                                            .or_else(|| p.as_str())
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n")
                                    .trim()
                                    .to_string()
                            } else {
                                String::new()
                            };
                            let reply = reply_owned.as_str();
                            if reply.is_empty() {
                                if en {
                                    "AI returned empty content."
                                } else {
                                    "AI 未返回文本内容。"
                                }
                                .into()
                            } else {
                                let lines: Vec<String> = reply
                                    .lines()
                                    .map(clean_ai_suggestion)
                                    .filter(|l| !l.is_empty())
                                    .map(|l| format!("<code>{}</code>", escape_html(&l)))
                                    .collect();
                                if lines.is_empty() {
                                    escape_html(reply)
                                } else {
                                    lines.join("\n")
                                }
                            }
                        }
                        Err(e) => {
                            if en {
                                format!("AI reply generation failed: {}", escape_html(&e.to_string()))
                            } else {
                                format!("AI 回复建议生成失败: {}", escape_html(&e.to_string()))
                            }
                        }
                    };
                    let edited = if let Some(pid) = placeholder {
                        self.tg
                            .edit_message_text(msg.chat.id, pid, &final_html, &SendOptions::default())
                            .await
                            .is_ok()
                    } else {
                        false
                    };
                    if !edited {
                        let _ = self.tg.send_message(msg.chat.id, &final_html, &opts).await;
                    }
                    return;
                }
            }
            "/blacklist" => {
                let mut sub = arg.splitn(2, char::is_whitespace);
                let action = sub.next().unwrap_or("").to_ascii_lowercase();
                let rest_arg = sub.next().unwrap_or("").trim();
                match action.as_str() {
                    "add" | "+" if !rest_arg.is_empty() => {
                        let (target, note) = rest_arg
                            .split_once(char::is_whitespace)
                            .map(|(a, b)| (a.trim(), b.trim()))
                            .unwrap_or((rest_arg, ""));
                        // Search cached contacts/rooms/bindings first so `/blacklist add 张三` never writes raw display name as wxid!
                        let exact_id = is_likely_raw_wxid(target);
                        let mut matches: Vec<(String, String, i32)> = Vec::new();
                        if !exact_id {
                            let mut seen_ids = std::collections::HashSet::new();
                            if let Ok(rooms) = self.store.list_rooms(Some(target), 20).await {
                                for r in rooms {
                                    if seen_ids.insert(r.chatroom_id.clone()) {
                                        matches.push((r.chatroom_id.clone(), r.display_name().to_string(), 1));
                                    }
                                }
                            }
                            if let Ok(contacts) = self.store.list_contacts(Some(target), 20).await {
                                for c in contacts {
                                    if c.wxid.ends_with("@chatroom") || c.wxid.ends_with("@im.chatroom") {
                                        continue;
                                    }
                                    if seen_ids.insert(c.wxid.clone()) {
                                        let kind = crate::commands::classify_blacklist_kind(
                                            &c.wxid,
                                            c.verify_flag,
                                        );
                                        matches.push((c.wxid.clone(), c.display_name().to_string(), kind));
                                    }
                                }
                            }
                            let q_low = target.to_ascii_lowercase();
                            if let Ok(bindings) = self.store.list_bindings().await {
                                for b in bindings {
                                    if seen_ids.contains(&b.wxid) {
                                        continue;
                                    }
                                    let name = if b.title.trim().is_empty() {
                                        b.wxid.clone()
                                    } else {
                                        b.title.trim().to_string()
                                    };
                                    if b.wxid.to_ascii_lowercase().contains(&q_low)
                                        || name.to_ascii_lowercase().contains(&q_low)
                                    {
                                        seen_ids.insert(b.wxid.clone());
                                        let kind = if b.is_room {
                                            1
                                        } else {
                                            crate::commands::classify_blacklist_kind(&b.wxid, None)
                                        };
                                        matches.push((b.wxid, name, kind));
                                    }
                                }
                            }
                        }
                        if !exact_id && !matches.is_empty() {
                            let note_str: String = note.chars().take(200).collect();
                            let sess_tok = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                            {
                                let mut inter = self.interactions.lock().await;
                                inter.blacklist_pick_sessions.insert(
                                    sess_tok.clone(),
                                    crate::interactions::BlacklistCandidateSession {
                                        query: target.to_string(),
                                        note: note_str,
                                        candidates: matches,
                                        include_research: false,
                                        created: std::time::Instant::now(),
                                    },
                                );
                            }
                            self.show_blacklist_candidate_picker(
                                msg.chat.id,
                                msg.message_thread_id,
                                &sess_tok,
                                1,
                                None,
                            )
                            .await;
                            return;
                        }
                        let (resolved_wxid, resolved_title, resolved_kind) =
                            if let Some((id, name, kind)) = matches.into_iter().next() {
                                (id, name, kind)
                            } else if exact_id {
                                let is_room = target.ends_with("@chatroom")
                                    || target.ends_with("@im.chatroom");
                                let (title, _) = self.conversation_meta(target, is_room).await;
                                let verify_flag = self
                                    .store
                                    .get_contact(target)
                                    .await
                                    .ok()
                                    .flatten()
                                    .and_then(|c| c.verify_flag);
                                let kind =
                                    crate::commands::classify_blacklist_kind(target, verify_flag);
                                (target.to_string(), title, kind)
                            } else {
                                let _ = self
                                    .tg
                                    .send_message(
                                        msg.chat.id,
                                        &format!(
                                            "未在通讯录中找到匹配「<b>{}</b>」的联系人或群聊，请先发送 /sync 同步或直接传入微信 ID。",
                                            escape_html(target)
                                        ),
                                        &opts,
                                    )
                                    .await;
                                return;
                            };
                        let now = Utc::now().timestamp_millis();
                        let _ = self
                            .store
                            .upsert_blacklist(&BlacklistEntry {
                                wxid: resolved_wxid.clone(),
                                name: resolved_title,
                                kind: resolved_kind,
                                note: note.chars().take(200).collect(),
                                source: "telegram".into(),
                                created_at: now,
                                updated_at: now,
                            })
                            .await;
                        if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&resolved_wxid).await
                            && b.enabled
                        {
                            b.enabled = false;
                            b.updated_at = Utc::now().timestamp();
                            let _ = self.store.update_binding(&b).await;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, None)
                            .await;
                        return;
                    }
                    "del" | "delete" | "rm" | "remove" | "-" if !rest_arg.is_empty() => {
                        self.sync_disabled_bindings_into_blacklist().await;
                        let target = rest_arg;
                        let all = self.store.list_blacklist().await.unwrap_or_default();
                        let q_low = target.to_ascii_lowercase();
                        let exact = all.iter().find(|e| e.wxid == target);
                        let resolved = if let Some(entry) = exact {
                            Some(entry.wxid.clone())
                        } else {
                            let hits: Vec<&BlacklistEntry> = all
                                .iter()
                                .filter(|e| {
                                    e.wxid.to_ascii_lowercase().contains(&q_low)
                                        || e.name.to_ascii_lowercase().contains(&q_low)
                                })
                                .collect();
                            if hits.len() > 1 {
                                let mut kb_rows: Vec<Vec<InlineButton>> = {
                                    let mut inter = self.interactions.lock().await;
                                    hits.into_iter()
                                        .take(8)
                                        .map(|e| {
                                            let tok = inter.register_blacklist_target(&e.wxid);
                                            let label = if e.name.trim().is_empty() {
                                                e.wxid.as_str()
                                            } else {
                                                e.name.as_str()
                                            };
                                            vec![InlineButton::callback(
                                                format!(
                                                    "🔓 移出 {}",
                                                    label.chars().take(20).collect::<String>()
                                                ),
                                                format!("bl:rm:{tok}"),
                                            )]
                                        })
                                        .collect()
                                };
                                kb_rows.push(vec![InlineButton::callback("‹ 返回列表", "bl:list")]);
                                let html = format!(
                                    "<b>移出黑名单</b>\n\n找到多条匹配 <code>{}</code> 的黑名单记录，请点击要移出的条目：",
                                    escape_html(target)
                                );
                                let compat = self.is_compat_mode(msg.chat.id).await;
                                let _ = self
                                    .tg
                                    .deliver_rich_card(
                                        msg.chat.id,
                                        &html,
                                        None,
                                        None,
                                        None,
                                        &SendOptions {
                                            topic_id: msg.message_thread_id,
                                            reply_markup: Some(InlineKeyboardMarkup {
                                                rows: kb_rows,
                                            }),
                                            ..Default::default()
                                        },
                                        compat,
                                    )
                                    .await;
                                return;
                            }
                            hits.first().map(|e| e.wxid.clone())
                        };
                        let Some(resolved) = resolved else {
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    &format!(
                                        "黑名单中未找到匹配「<b>{}</b>」的记录。",
                                        escape_html(target)
                                    ),
                                    &opts,
                                )
                                .await;
                            return;
                        };
                        let _ = self.store.delete_blacklist(&resolved).await;
                        if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&resolved).await
                            && !b.enabled
                        {
                            b.enabled = true;
                            b.updated_at = Utc::now().timestamp();
                            let _ = self.store.update_binding(&b).await;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, None)
                            .await;
                        return;
                    }
                    "" if msg.chat.id < 0 => {
                        self.show_blacklist_current_chat_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            None,
                        )
                        .await;
                        return;
                    }
                    q if !q.is_empty() => {
                        {
                            let mut guard = self.interactions.lock().await;
                            let st = guard
                                .blacklist_views
                                .entry((msg.chat.id, msg.message_thread_id))
                                .or_default();
                            st.filter = "all".into();
                            st.query = arg.trim().to_string();
                            st.page = 1;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, None)
                            .await;
                        return;
                    }
                    _ => {
                        {
                            let mut guard = self.interactions.lock().await;
                            let st = guard
                                .blacklist_views
                                .entry((msg.chat.id, msg.message_thread_id))
                                .or_default();
                            st.query.clear();
                            st.page = 1;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, None)
                            .await;
                        return;
                    }
                }
            }
            "/moments" | "/savemoments" => {
                let _guard = self.group_create_lock.read().await;
                match Box::pin(self.moments_command(msg, cmd, arg)).await {
                    Ok(value) if value.is_empty() => return,
                    Ok(value) => value,
                    Err(e) => escape_html(&e.to_string()),
                }
            }
            "/qrcode" | "/getqr" => {
                let en = self.is_en().await;
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en { "Please log in to WeChat first" } else { "请先登录微信" },
                            &opts,
                        )
                        .await;
                    return;
                };
                match self.wx.get_user_qrcode(&wxid, 0).await {
                    Ok(bytes) if !bytes.is_empty() => {
                        let _ = self
                            .tg
                            .send_photo(
                                msg.chat.id,
                                "wechat_qr.png",
                                bytes,
                                Some(if en {
                                    "<b>My WeChat QR Code</b>"
                                } else {
                                    "<b>我的微信二维码名片</b>"
                                }),
                                &opts,
                            )
                            .await;
                        return;
                    }
                    Ok(_) | Err(_) => if en {
                        "❌ Failed to fetch WeChat QR code. Please try again later."
                    } else {
                        "❌ 获取微信二维码失败，请稍后重试"
                    }
                    .into(),
                }
            }
            "/flogin" => {
                // The v6 compatibility hook initializes the private owner, but
                // does not start a second, independent file-helper receiver.
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                if msg.chat.kind == "private" && self.owner_id() == 0 {
                    self.claim_owner(msg.chat.id).await;
                }
                if msg.chat.kind != "private" || msg.chat.id != self.owner_id() {
                    if en {
                        "This command cannot be used in groups."
                    } else {
                        "该命令无法在群组中使用"
                    }
                    .into()
                } else {
                    let current = self.runtime_cfg.read().await.clone();
                    match self.store.get_v6_bot_config().await {
                        Ok(None) => match self.store.save_v6_bot_config(&current).await {
                            Ok(()) => if en {
                                "Owner settings saved. Files are received with the WeChat session; no separate File Transfer login is needed."
                            } else {
                                "已保存主人设置。文件随微信会话接收，无需单独登录文件传输助手。"
                            }
                            .into(),
                            Err(_) => if en {
                                "Failed to save owner settings. Please check the database."
                            } else {
                                "无法保存主人设置，请检查数据库。"
                            }
                            .into(),
                        },
                        Ok(Some(mut prior)) if prior.chat_id == 0 => {
                            prior.chat_id = self.owner_id();
                            prior.bot_id = self.bot_id;
                            if self.store.save_v6_bot_config(&prior).await.is_ok() {
                                if en { "Owner settings saved." } else { "已保存主人设置。" }.into()
                            } else {
                                if en { "Failed to save owner settings." } else { "无法保存主人设置。" }.into()
                            }
                        }
                        Ok(Some(_)) => if en {
                            "Files are received with the WeChat session; no separate File Transfer login is needed."
                        } else {
                            "文件随微信会话接收，无需单独登录文件传输助手。"
                        }
                        .into(),
                        Err(_) => if en {
                            "Failed to read owner settings."
                        } else {
                            "无法读取主人设置。"
                        }
                        .into(),
                    }
                }
            }
            "/login" => {
                let force = matches!(
                    arg.trim().to_ascii_lowercase().as_str(),
                    "force" | "-f" | "--force"
                );
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                if msg.chat.kind == "private" && self.owner_id() == 0 {
                    self.claim_owner(msg.chat.id).await;
                }
                self.refresh_mini_app_menu(msg.chat.id).await;
                if !force
                    && let Some(wxid) = self.active_wxid().await
                    && self.wx.heartbeat_alive(&wxid).await.unwrap_or(false)
                {
                    return self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "Already logged in. If the session is offline, send /relogin to reconnect or /login force to scan a new QR code."
                            } else {
                                "已登录，请勿重复登录。如实际已掉线无法发消息，请发送 /relogin 重连，或发送 /login force 强制重新扫码。"
                            },
                            &opts,
                        )
                        .await
                        .map(|_| ())
                        .unwrap_or(());
                }
                if force {
                    // Reset WeChat session BEFORE checking Telegram User MTProto login so `/login force` always clears stale WeChat auth (`v6` parity).
                    self.cancel_active_qr_login().await;
                    *self.active_wxid.write().await = None;
                    let _ = self.store.clear_session().await;
                }
                if let Some(u) = &self.user_mtproto
                    && !u.is_authorized().await
                {
                    self.start_interactive_tg_login(msg.chat.id, true).await;
                    return;
                }
                if let Err(err) = self.start_qr_login(msg.chat.id).await {
                    if en {
                        format!(
                            "Failed to fetch login QR code: {}",
                            escape_html(&err.to_string())
                        )
                    } else {
                        format!("获取登录二维码失败：{}", escape_html(&err.to_string()))
                    }
                } else {
                    return;
                }
            }
            "/status" => {
                let wx = self.active_wxid().await.unwrap_or_else(|| "未登录".into());
                let bindings = self
                    .store
                    .list_bindings()
                    .await
                    .map(|v| v.len())
                    .unwrap_or(0);
                let bot_mtp_status = match &self.bot_mtproto {
                    Some(b) => match b.ensure_ready().await {
                        Ok(()) => "已连接（支持 2GB 大文件与撤回同步）".to_string(),
                        Err(_) => "未授权".to_string(),
                    },
                    None => "未启用（未配置 TG_API_ID / TG_API_HASH）".to_string(),
                };
                let user_mtp_status = match &self.user_mtproto {
                    Some(u) if u.is_authorized().await => {
                        u.me_summary().await.unwrap_or_else(|| "已登录".to_string())
                    }
                    Some(_) => "未登录（使用 /tglogin +手机号 登录）".to_string(),
                    None => "未启用（未配置 TG_API_ID / TG_API_HASH）".to_string(),
                };
                format!(
                    "<b>运行状态</b>\n\
                     • 微信账号：<code>{}</code>\n\
                     • Bot MTProto：{}\n\
                     • User MTProto：{}\n\
                     • 已绑定会话：<b>{}</b>\n\
                     • 自动建群：{} | 富文本模式：{}",
                    escape_html(&wx),
                    escape_html(&bot_mtp_status),
                    escape_html(&user_mtp_status),
                    bindings,
                    if self.cfg.auto_create_group {
                        "开启"
                    } else {
                        "关闭"
                    },
                    if self.cfg.rich_messages_enabled {
                        "开启"
                    } else {
                        "兼容"
                    }
                )
            }
            "/tglogin" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH，无法启用 Telegram User MTProto。".into(),
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/tglogin +8613800138000</code>".into()
                    } else {
                        match u.request_login_code(arg).await {
                            Ok(UserAuthStep::CodeSent { phone }) => format!(
                                "验证码已发送至 <code>{}</code>，请在 Telegram 客户端查收后执行：<code>/tgcode 验证码</code>",
                                escape_html(&phone)
                            ),
                            Ok(_) => "已登录。".into(),
                            Err(e) => format!("发送验证码失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/tgcode" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH。".into(),
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/tgcode 12345</code>".into()
                    } else {
                        match u.submit_code(arg).await {
                            Ok(UserAuthStep::SignedIn {
                                user_id,
                                display_name,
                            }) => {
                                if self.cfg.auto_organize_folder {
                                    let um = u.clone();
                                    let bid = self.bot_id;
                                    let buname = self.bot_username.clone();
                                    tokio::spawn(async move {
                                        let _ =
                                            um.ensure_primary_folder(bid, buname.as_deref()).await;
                                    });
                                }
                                format!(
                                    "Telegram User MTProto 登录成功：<b>{}</b> (<code>{}</code>)",
                                    escape_html(&display_name),
                                    user_id
                                )
                            }
                            Ok(UserAuthStep::PasswordRequired { hint }) => format!(
                                "账号已开启两步验证{}，请执行：<code>/tg2fa 你的密码</code>",
                                hint.map(|h| format!("（提示：{}）", escape_html(&h)))
                                    .unwrap_or_default()
                            ),
                            Ok(_) => "请继续完成登录。".into(),
                            Err(e) => format!("验证码验证失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/tg2fa" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH。".into(),
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/tg2fa 你的两步验证密码</code>".into()
                    } else {
                        match u.submit_2fa_password(arg).await {
                            Ok(UserAuthStep::SignedIn {
                                user_id,
                                display_name,
                            }) => {
                                if self.cfg.auto_organize_folder {
                                    let um = u.clone();
                                    let bid = self.bot_id;
                                    let buname = self.bot_username.clone();
                                    tokio::spawn(async move {
                                        let _ =
                                            um.ensure_primary_folder(bid, buname.as_deref()).await;
                                    });
                                }
                                format!(
                                    "Telegram User MTProto 登录成功：<b>{}</b> (<code>{}</code>)",
                                    escape_html(&display_name),
                                    user_id
                                )
                            }
                            Ok(_) => "验证完成。".into(),
                            Err(e) => format!("两步验证失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/tglogout" => match &self.user_mtproto {
                None => "未启用 Telegram User MTProto。".into(),
                Some(u) => match u.sign_out().await {
                    Ok(()) => "已退出并清除 Telegram User MTProto 会话。".into(),
                    Err(e) => format!("退出失败：{}", escape_html(&e.to_string())),
                },
            },
            "/createtggroup" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH，无法自动建群。".into(),
                Some(u) if !u.is_authorized().await => {
                    "请先使用 /tglogin 登录 Telegram 个人账号。".into()
                }
                Some(u) => {
                    if arg.is_empty() {
                        "用法：<code>/createtggroup wxid_xxx</code> 或 <code>/createtggroup 123@chatroom</code>".into()
                    } else {
                        let _guard = self.group_create_lock.write().await;
                        if !matches!(self.store.get_binding_by_wxid(arg).await, Ok(None)) {
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    "目标已绑定或无法确认原绑定，未重复建群。",
                                    &opts,
                                )
                                .await;
                            return;
                        }
                        let is_room = arg.ends_with("@chatroom");
                        let (title, avatar_url) = self.conversation_meta(arg, is_room).await;
                        match u
                            .create_bound_group(
                                &title,
                                self.owner_id(),
                                self.bot_id,
                                self.bot_username.as_deref(),
                            )
                            .await
                        {
                            Ok(chat_id) => {
                                let binding = Binding {
                                    wxid: arg.to_string(),
                                    tg_chat_id: chat_id,
                                    tg_topic_id: None,
                                    title: title.clone(),
                                    is_room,
                                    enabled: true,
                                    forward_others: false,
                                    avatar_hash: String::new(),
                                    updated_at: Utc::now().timestamp(),
                                };
                                if self.bind_route(&binding).await.is_err() {
                                    let _ = self
                                        .tg
                                        .send_message(
                                            msg.chat.id,
                                            "群组已创建，但保存绑定失败，请先核对绑定。",
                                            &opts,
                                        )
                                        .await;
                                    return;
                                }
                                if self.cfg.auto_organize_folder {
                                    let _ = u.add_chat_to_folder(chat_id).await;
                                }
                                if self.cfg.auto_sync_group_meta {
                                    self.spawn_sync_group_avatar(
                                        u.clone(),
                                        binding.clone(),
                                        avatar_url,
                                    )
                                    .await;
                                }
                                let jump_kb =
                                    self.build_chat_jump_url(chat_id, None).await.map(|url| {
                                        InlineKeyboardMarkup::single_row(vec![
                                            InlineButton::url("🚀 打开群组", url)
                                                .with_style("primary"),
                                        ])
                                    });
                                let html = format!(
                                    "<b>创建群组成功</b>\n\n<b>{}</b>（<code>{}</code>）",
                                    escape_html(&title),
                                    escape_html(arg),
                                );
                                let _ = self
                                    .tg
                                    .send_message(
                                        msg.chat.id,
                                        &html,
                                        &SendOptions {
                                            topic_id: msg.message_thread_id,
                                            reply_markup: jump_kb,
                                            ..Default::default()
                                        },
                                    )
                                    .await;
                                return;
                            }
                            Err(e) => format!("创建群组失败：{}", escape_html(&e.to_string())),
                        }
                    }
                }
            },
            "/forum" if arg.split_whitespace().next() == Some("migrate") => self
                .migrate_routes(msg, arg)
                .await
                .unwrap_or_else(|err| escape_html(&err.to_string())),
            "/forum" => {
                let compat =
                    self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
                if arg.is_empty() && msg.chat.id < 0 {
                    let context_card = if let Some(tid) = msg.message_thread_id {
                        self.render_topic_switch_card(msg.chat.id, tid).await
                    } else {
                        self.render_standalone_switch_card(msg.chat.id).await
                    };
                    if let Some((html, rich_html, kb)) = context_card {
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
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await;
                        return;
                    }
                }
                if !arg.is_empty() {
                    let lower = arg.to_ascii_lowercase();
                    if let Some(next_mode) = match lower.as_str() {
                        "on" | "official" | "official_only" => Some("official_only"),
                        "off" => Some("off"),
                        "categorized" => Some("categorized"),
                        "unified" => Some("unified"),
                        _ => None,
                    } && let Err(e) = self.change_forum_mode(next_mode).await
                    {
                        let _ = self
                            .tg
                            .send_message(msg.chat.id, &escape_html(&e.to_string()), &opts)
                            .await;
                        return;
                    }
                }
                let (html, rich_html, kb) = self.render_forum_mode_card().await;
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
                return;
            }
            "/createforum" => match &self.user_mtproto {
                None => "未配置 TG_API_ID / TG_API_HASH。".into(),
                Some(u) if !u.is_authorized().await => {
                    "请先使用 /tglogin 登录 Telegram 个人账号。".into()
                }
                Some(u) => {
                    let title = if arg.is_empty() {
                        "WeChat Official Accounts"
                    } else {
                        arg
                    };
                    match u
                        .create_official_forum(title, self.bot_id, self.bot_username.as_deref())
                        .await
                    {
                        Ok(chat_id) => {
                            let _ = self.store.save_official_forum_chat_id(chat_id).await;
                            let _ = self
                                .store
                                .set_kv("forum:official", &chat_id.to_string())
                                .await;
                            format!(
                                "已创建 Forum 超级群 <b>{}</b> (<code>{}</code>) 并授予机器人管理员权限。",
                                escape_html(title),
                                chat_id
                            )
                        }
                        Err(e) => format!("创建 Forum 失败：{}", escape_html(&e.to_string())),
                    }
                }
            },
            "/forwardothers" => {
                match self
                    .store
                    .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                    .await
                {
                    Ok(Some(mut b)) => {
                        let enable = match arg.to_ascii_lowercase().as_str() {
                            "on" | "1" | "true" => true,
                            "off" | "0" | "false" => false,
                            _ => {
                                let status = if b.forward_others { "开启" } else { "关闭" };
                                let _ = self
                                    .tg
                                    .send_message(
                                        msg.chat.id,
                                        &format!("当前群转发他人消息：<b>{status}</b>\n用法：<code>/forwardothers on</code> 或 <code>/forwardothers off</code>"),
                                        &opts,
                                    )
                                    .await;
                                return;
                            }
                        };
                        b.forward_others = enable;
                        b.updated_at = Utc::now().timestamp();
                        if self.store.update_binding(&b).await.is_err() {
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    "绑定已改变或保存失败，请重新检查。",
                                    &opts,
                                )
                                .await;
                            return;
                        }
                        format!(
                            "已{}转发本群他人消息到微信 <code>{}</code>",
                            if enable { "开启" } else { "关闭" },
                            escape_html(&b.wxid)
                        )
                    }
                    _ => "当前会话尚未绑定微信对象。".into(),
                }
            }
            "/user" => {
                let compat = self.is_compat_mode(msg.chat.id).await;
                self.show_directory_page(
                    msg.chat.id,
                    msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                    msg.message_thread_id,
                    DirectoryKind::Us,
                    arg,
                    1,
                    None,
                    compat,
                    None,
                    None,
                    None,
                )
                .await;
                return;
            }
            "/contacts" => {
                let compat = self.is_compat_mode(msg.chat.id).await;
                let en = self.is_en().await;
                if arg.is_empty()
                    && msg.chat.id < 0
                    && let Ok(Some(b)) = self
                        .store
                        .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
                        .await
                    && !b.is_room
                {
                    if self.active_wxid().await.is_none() {
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                if en {
                                    "Please log in to WeChat first."
                                } else {
                                    "请先登录微信"
                                },
                                &opts,
                            )
                            .await;
                        return;
                    }
                    let back_token = self
                        .interactions
                        .lock()
                        .await
                        .render_directory(
                            DirectoryScope {
                                chat_id: msg.chat.id,
                                user_id: msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                                thread_id: msg.message_thread_id,
                                account_id: self.active_wxid().await,
                            },
                            DirectoryKind::Ct,
                            "",
                            1,
                            true,
                            &[],
                            None,
                            None,
                            None,
                            None,
                            compat,
                            en,
                        )
                        .state
                        .token;
                    self.show_contact_detail_card(
                        msg.chat.id,
                        msg.message_thread_id,
                        &b.wxid,
                        Some(&b.title),
                        None,
                        Some(&back_token),
                        None,
                    )
                    .await;
                    return;
                }
                self.show_directory_page(
                    msg.chat.id,
                    msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                    msg.message_thread_id,
                    DirectoryKind::Ct,
                    arg,
                    1,
                    None,
                    compat,
                    None,
                    None,
                    None,
                )
                .await;
                return;
            }
            "/official" => {
                let compat = self.is_compat_mode(msg.chat.id).await;
                self.show_directory_page(
                    msg.chat.id,
                    msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                    msg.message_thread_id,
                    DirectoryKind::Of,
                    arg,
                    1,
                    None,
                    compat,
                    None,
                    None,
                    None,
                )
                .await;
                return;
            }
            "/rooms" | "/room" => {
                let compat = self.is_compat_mode(msg.chat.id).await;
                self.show_directory_page(
                    msg.chat.id,
                    msg.from.as_ref().map(|u| u.id).unwrap_or(0),
                    msg.message_thread_id,
                    DirectoryKind::Ro,
                    arg,
                    1,
                    None,
                    compat,
                    None,
                    None,
                    None,
                )
                .await;
                return;
            }
            "/bind" => {
                let _guard = self.group_create_lock.write().await;
                let is_managed_forum_general = msg.message_thread_id.is_none()
                    && (msg.chat.is_forum == Some(true)
                        || self
                            .store
                            .managed_forum_ids()
                            .await
                            .map(|ids| ids.contains(&msg.chat.id))
                            .unwrap_or(false));
                if msg.chat.id >= 0 || is_managed_forum_general {
                    "请在目标群或具体话题内绑定。".into()
                } else if arg.is_empty() || arg.split_whitespace().count() != 1 {
                    "用法：<code>/bind wxid_xxx</code> 或 <code>/bind 12345@chatroom</code>".into()
                } else {
                    let is_room = arg.ends_with("@chatroom") || arg.ends_with("@im.chatroom");
                    let (title, avatar_url) = self.conversation_meta(arg, is_room).await;
                    let binding = Binding {
                        wxid: arg.to_string(),
                        tg_chat_id: msg.chat.id,
                        tg_topic_id: msg.message_thread_id,
                        title: title.clone(),
                        is_room,
                        enabled: true,
                        forward_others: false,
                        avatar_hash: String::new(),
                        updated_at: Utc::now().timestamp(),
                    };
                    match self.bind_route(&binding).await {
                        Ok(()) => {
                            self.sync_telegram_binding_metadata_opts(
                                &binding,
                                &title,
                                &avatar_url,
                                false,
                                true,
                            )
                            .await;
                            format!(
                                "已将当前会话绑定到 <b>{}</b> (<code>{}</code>)",
                                escape_html(&title),
                                escape_html(arg)
                            )
                        }
                        Err(e) => format!("绑定失败：{}", escape_html(&e.to_string())),
                    }
                }
            }
            _ => return,
        };

        let _ = self.tg.send_message(msg.chat.id, &reply_text, &opts).await;
    }

    /// Sends the updated solitaire list as a fresh formatted card with `[🙋 参与接龙, ✏️ 自定义]`
    /// buttons (exact mirror of `v6` `TelegramBotClient.sendSolitaireUpdate`).
    pub(super) async fn send_solitaire_update(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        to_wxid: &str,
        updated_title: &str,
        new_msg_id: &str,
    ) {
        let html = format_solitaire_html(updated_title);
        let reply_markup = if !new_msg_id.trim().is_empty()
            && new_msg_id.trim().parse::<u64>().is_ok()
        {
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            let mut guard = self.interactions.lock().await;
            let short_title = updated_title
                .lines()
                .nth(1)
                .unwrap_or(updated_title)
                .trim()
                .to_string();
            let tok = guard.register_callback(PendingCallbackAction::SolitaireJoin {
                to_wxid: to_wxid.to_string(),
                new_msg_id: new_msg_id.to_string(),
                title: short_title.clone(),
            });
            guard.latest_solitaire.insert(
                (chat_id, topic_id),
                (to_wxid.to_string(), new_msg_id.to_string(), short_title),
            );
            Some(InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(
                    if en { "🙋 Join solitaire" } else { "🙋 参与接龙" },
                    format!("sl:{tok}"),
                )
                .with_style("primary"),
                InlineButton::callback(
                    if en { "✏️ Custom" } else { "✏️ 自定义" },
                    format!("slc:{tok}"),
                ),
            ]))
        } else {
            None
        };
        let compat = self.compatible_display(chat_id).await || !self.cfg.rich_messages_enabled;
        let _ = self
            .tg
            .deliver_rich_card_ref(
                chat_id,
                &html,
                None,
                None,
                None,
                &SendOptions {
                    topic_id,
                    reply_markup,
                    raw_wechat_content: true,
                    ..Default::default()
                },
                compat,
            )
            .await;
    }

}

