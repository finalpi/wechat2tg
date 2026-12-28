use super::*;

impl Bridge {
    pub async fn handle_callback_query(self: &Arc<Self>, cb: TgCallbackQuery) {
        let data = cb.data.as_deref().unwrap_or("");
        let en = self.is_en().await;
        let owner_id = self.owner_id();
        let unbound_private_onboarding = owner_id <= 0
            && data.starts_with("ob:")
            && cb
                .message
                .as_ref()
                .is_some_and(|m| m.chat.kind == "private" && m.chat.id == cb.from.id);
        if !unbound_private_onboarding && (owner_id <= 0 || cb.from.id != owner_id) {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en { "Unauthorized" } else { "无权限" }),
                    true,
                )
                .await;
            return;
        }
        {
            let mut inter = self.interactions.lock().await;
            inter.owner_is_premium = Some(cb.from.is_premium.unwrap_or(false));
            inter.prune_callbacks();
        }
        if let Some(key) = data.strip_prefix("num-") {
            self.handle_tg_auth_numpad(&cb, key).await;
            return;
        }
        if let Some(op) = data.strip_prefix("mom:") {
            Box::pin(self.moment_action(&cb, op)).await;
            return;
        }
        if let Some(op) = data.strip_prefix("tgfwd:") {
            Box::pin(self.handle_tg_forward_callback(&cb, op)).await;
            return;
        }
        let msg = cb.message.as_ref();
        if data == "pc:cancel" {
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            let Some(m) = msg else {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(if en { "Cancelled" } else { "已取消" }), false)
                    .await;
                return;
            };
            let scope = (m.chat.id, m.message_thread_id);
            let (removed_auth, removed_at, removed_cmd, removed_prompt) = {
                let mut g = self.interactions.lock().await;
                let auth = if m.chat.kind == "private" && m.chat.id == self.owner_id() {
                    g.tg_auth_state.take()
                } else {
                    None
                };
                let pending_at = g.pending_mentions.remove(&scope);
                let cmd_prompt = g.command_prompts.remove(&scope);
                g.command_cards.retain(|_, card| !card.is_scope(scope));
                let text_prompt = g.take_pending_prompt(&scope);
                (auth, pending_at, cmd_prompt, text_prompt)
            };
            if let Some(ref at) = removed_at
                && let Some(ref panel_ref) = at.panel_ref
            {
                let _ = self.tg.delete_card_by_ref(panel_ref).await;
            }
            if let Some(ref cp) = removed_cmd
                && let Some(ref panel_ref) = cp.panel_ref
            {
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(if en { "Cancelled" } else { "已取消" }), false)
                    .await;
                self.show_group_panel_card_ref(
                    m.chat.id,
                    m.message_thread_id,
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
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(if en { "Cancelled" } else { "已取消" }), false)
                    .await;
                self.show_blacklist_card(
                    m.chat.id,
                    m.message_thread_id,
                    panel_msg_id.or(Some(m.message_id)),
                )
                .await;
                return;
            }
            let status_text = if removed_auth.is_some() {
                if en { "Telegram login cancelled." } else { "已取消 Telegram 登录。" }
            } else if removed_at.is_some() {
                if en { "Cancelled @ mention." } else { "已取消 @ 群成员。" }
            } else if matches!(removed_prompt, Some(PendingTextPrompt::SolitaireJoinCustom { .. })) {
                if en { "Solitaire entry cancelled." } else { "已取消接龙输入。" }
            } else if let Some(cp) = removed_cmd {
                match cp.command.as_str() {
                    "/remark" => if en { "Remark edit cancelled." } else { "已取消修改备注。" },
                    "/nick" => if en { "Nickname edit cancelled." } else { "已取消修改群内昵称。" },
                    "/announce" => if en { "Announcement edit cancelled." } else { "已取消修改群公告。" },
                    "/rename" => if en { "Group rename cancelled." } else { "已取消修改群名。" },
                    "/follow" => if en { "Official follow cancelled." } else { "已取消扫码关注。" },
                    _ => if en { "Cancelled." } else { "已取消当前操作。" },
                }
            } else if en {
                "Cancelled."
            } else {
                "已取消当前操作。"
            };
            let fallback_html = format!("<i>{}</i>", escape_html(status_text));
            let _ = self
                .tg
                .dismiss_rich_card(m, Some(cb.from.id), Some(&fallback_html))
                .await;
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(status_text), false)
                .await;
            return;
        }
        if data == "gm:cancel" {
            if let Some(m) = msg {
                let mut inter = self.interactions.lock().await;
                inter.command_prompts.remove(&(m.chat.id, m.message_thread_id));
                inter.clear_pending_prompt(&(m.chat.id, m.message_thread_id));
                drop(inter);
                let is_bound = m.chat.id < 0
                    && self
                        .store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some();
                if is_bound {
                    let card_ref = m.card_ref(Some(cb.from.id));
                    self.show_group_panel_card_ref(
                        m.chat.id,
                        m.message_thread_id,
                        Some(&card_ref),
                        None,
                    )
                    .await;
                } else {
                    let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
                }
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(if en { "Cancelled" } else { "已取消" }), false)
                .await;
            return;
        }
        if data == "ga:c" {
            if let Some(m) = msg {
                let _ = self
                    .tg
                    .edit_message_text(
                        m.chat.id,
                        m.message_id,
                        if en {
                            "<i>Operation cancelled.</i>"
                        } else {
                            "<i>已取消操作。</i>"
                        },
                        &SendOptions::default(),
                    )
                    .await;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(if en { "Cancelled" } else { "已取消" }), false)
                .await;
            return;
        }
        if matches!(
            data.split(':').next(),
            Some(
                "ga" | "rpc"
                    | "rpx"
                    | "wof"
                    | "wofc"
                    | "atm"
                    | "atp"
                    | "ata"
                    | "atg"
                    | "atd"
                    | "atr"
                    | "us"
                    | "of"
                    | "ro"
            )
        ) || matches!(data, "message" | "forward")
            || (data.starts_with("gm:") && data.matches(':').count() == 1)
        {
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "This card has expired. Please reopen the menu. For transfers or red packets, verify status in WeChat first."
                    } else {
                        "旧卡片已失效，请重新打开相应菜单。涉及转账、红包请先在微信确认状态。"
                    }),
                    true,
                )
                .await;
            return;
        }
        if let Some(tok) = data.strip_prefix("chrna:") {
            let action = self.interactions.lock().await.callbacks.get(tok).cloned();
            if let Some(PendingCallbackAction::RecordAttachment { att, conversation }) = action {
                let Some(m) = msg else {
                    return;
                };
                let bound_ok = self
                    .store
                    .get_binding_by_tg(m.chat.id, m.message_thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.enabled && b.wxid == conversation);
                if !bound_ok {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Current chat binding has changed."
                            } else {
                                "当前绑定已更改。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let service = self.clone();
                let cb_owned = cb.clone();
                tokio::spawn(async move {
                    if let Err(err) = service.download_record_item(&cb_owned, &att).await {
                        let err_msg = if en {
                            format!("Attachment download failed: {}", clip_utf8(&err.to_string(), 140))
                        } else {
                            format!("附件下载失败：{}", clip_utf8(&err.to_string(), 140))
                        };
                        let _ = service
                            .tg
                            .answer_callback_query(&cb_owned.id, Some(&err_msg), true)
                            .await;
                    }
                });
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Attachment record has expired. Please view it in WeChat."
                    } else {
                        "附件记录已过期，请在微信查看。"
                    }),
                    true,
                )
                .await;
            return;
        }
        if let Some(tok) = data.strip_prefix("chrn:") {
            let action = if let Some(rest) = tok.strip_prefix("row:")
                && let Some((row_s, idx_s)) = rest.split_once(':')
                && let (Ok(row_id), Ok(idx)) = (row_s.parse::<i64>(), idx_s.parse::<usize>())
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                && let Some(app) = bridge_core::parse_app_msg(&raw_xml)
            {
                let top = bridge_core::parse_chat_record_top_level(&app.record_item);
                top.nested_records
                    .get(idx)
                    .map(|nr| PendingCallbackAction::NestedRecord {
                        title: nr.title.clone(),
                        raw_xml: nr.raw_xml.clone(),
                        conversation: row.wxid,
                    })
            } else {
                self.interactions.lock().await.callbacks.get(tok).cloned()
            };
            if let Some(PendingCallbackAction::NestedRecord {
                title,
                raw_xml,
                conversation,
            }) = action
            {
                let Some(m) = msg else {
                    return;
                };
                if !conversation.is_empty() {
                    let bound_ok = self
                        .store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|b| b.enabled && b.wxid == conversation);
                    if !bound_ok {
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "Current chat binding has changed."
                                } else {
                                    "当前绑定已更改。"
                                }),
                                true,
                            )
                            .await;
                        return;
                    }
                }
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                let parsed = bridge_core::parse_chat_record_top_level(&raw_xml);
                let build_chrn_kb = |embedded: &std::collections::HashSet<String>| {
                    let parsed_ref = &parsed;
                    let conv = conversation.clone();
                    let interactions = &self.interactions;
                    let embedded = embedded.clone();
                    async move {
                        let mut rows: Vec<Vec<InlineButton>> = Vec::new();
                        let remaining: Vec<_> = parsed_ref
                            .attachments
                            .iter()
                            .filter(|a| !embedded.contains(&a.id))
                            .take(20)
                            .collect();
                        if !remaining.is_empty() {
                            let mut totals: HashMap<&str, usize> = HashMap::new();
                            for att in &remaining {
                                *totals.entry(att.kind.as_str()).or_insert(0) += 1;
                            }
                            let mut seen: HashMap<&str, usize> = HashMap::new();
                            let mut inter = interactions.lock().await;
                            for att in remaining {
                                let seq = {
                                    let c = seen.entry(att.kind.as_str()).or_insert(0);
                                    *c += 1;
                                    *c
                                };
                                let many = totals.get(att.kind.as_str()).copied().unwrap_or(0) > 1;
                                let label = match att.kind.as_str() {
                                    "image" => if many {
                                        if en {
                                            format!("📥 Download Image {seq}")
                                        } else {
                                            format!("📥 下载图片 {seq}")
                                        }
                                    } else if en {
                                        "📥 Download Image".into()
                                    } else {
                                        "📥 下载图片".into()
                                    },
                                    "emoji" => if many {
                                        if en {
                                            format!("📥 Download Sticker {seq}")
                                        } else {
                                            format!("📥 下载表情 {seq}")
                                        }
                                    } else if en {
                                        "📥 Download Sticker".into()
                                    } else {
                                        "📥 下载表情".into()
                                    },
                                    "video" => if many {
                                        if en {
                                            format!("📥 Download Video {seq}")
                                        } else {
                                            format!("📥 下载视频 {seq}")
                                        }
                                    } else if en {
                                        "📥 Download Video".into()
                                    } else {
                                        "📥 下载视频".into()
                                    },
                                    _ => {
                                        let short: String =
                                            att.file_name.trim().chars().take(24).collect();
                                        if !short.is_empty() {
                                            if en {
                                                format!("📥 Download File {short}")
                                            } else {
                                                format!("📥 下载文件 {short}")
                                            }
                                        } else if many {
                                            if en {
                                                format!("📥 Download File {seq}")
                                            } else {
                                                format!("📥 下载文件 {seq}")
                                            }
                                        } else if en {
                                            "📥 Download File".into()
                                        } else {
                                            "📥 下载文件".into()
                                        }
                                    }
                                };
                                let atok = inter.register_callback(PendingCallbackAction::RecordAttachment {
                                    att: att.clone(),
                                    conversation: conv.clone(),
                                });
                                rows.push(vec![
                                    InlineButton::callback(label, format!("chrna:{atok}"))
                                        .with_style("primary"),
                                ]);
                            }
                        }
                        if !parsed_ref.nested_records.is_empty() {
                            let mut inter = interactions.lock().await;
                            for nr in parsed_ref.nested_records.iter().take(6) {
                                let ntok = inter.register_callback(PendingCallbackAction::NestedRecord {
                                    title: nr.title.clone(),
                                    raw_xml: nr.raw_xml.clone(),
                                    conversation: conv.clone(),
                                });
                                let short: String = nr.title.chars().take(22).collect();
                                rows.push(vec![
                                    InlineButton::callback(
                                        if en {
                                            format!(
                                                "{}Expand chat history · {short}",
                                                telegram::bot_ui_prefix("📂 ")
                                            )
                                        } else {
                                            format!(
                                                "{}展开聊天记录 · {short}",
                                                telegram::bot_ui_prefix("📂 ")
                                            )
                                        },
                                        format!("chrn:{ntok}"),
                                    )
                                    .with_style("primary"),
                                ]);
                            }
                        }
                        (!rows.is_empty()).then_some(InlineKeyboardMarkup { rows })
                    }
                };
                let compat = self.compatible_display(m.chat.id).await;
                let display_tpl = self
                    .template("MESSAGE_DISPLAY", "#[identity]#[br]#[body]")
                    .await;
                let display_opt = (!display_tpl.trim().is_empty()).then_some(display_tpl.as_str());
                let emoji_enabled_cfg = bridge_webui::v6_setting(
                    self.store.as_ref(),
                    "WECHAT_CUSTOM_EMOJI_ENABLED",
                )
                .await
                .ok()
                .flatten()
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
                .unwrap_or(true);
                let use_custom_emoji = self
                    .effective_custom_emoji_for_chat(m.chat.id, !compat && emoji_enabled_cfg)
                    .await;
                let fallback_links = self.resolve_emoji_fallback_links().await;
                let use_rich = self.cfg.rich_messages_enabled
                    && !compat
                    && !self.tg.is_rich_rejected(m.chat.id)
                    && parsed.entries.len() <= 150
                    && bridge_core::try_render_record_rich_html_with_display(
                        &parsed,
                        &std::collections::HashSet::new(),
                        None,
                        display_opt,
                    )
                    .is_some();
                let mut embedded_ids = std::collections::HashSet::new();
                let mut rich_attachments: Vec<RichMediaAttachment> = Vec::new();
                if use_rich
                    && let Some(wxid) = self.active_wxid().await
                {
                    let mut total_bytes = 0usize;
                    for att in parsed
                        .attachments
                        .iter()
                        .filter(|a| a.kind == "image" || a.kind == "emoji")
                        .take(12)
                    {
                        if rich_attachments.len() >= 6 || total_bytes >= 12 * 1024 * 1024 {
                            break;
                        }
                        let raw_opt = if att.kind == "emoji" {
                            let cdn_res = if !att.cdn_url.is_empty()
                                && !att.cdn_key.is_empty()
                                && !att.cdn_url.starts_with("http://")
                                && !att.cdn_url.starts_with("https://")
                            {
                                self.wx
                                    .cdn_download_record_image(
                                        &wxid,
                                        &att.cdn_key,
                                        &att.cdn_url,
                                        &att.data_id,
                                        att.data_len,
                                        &att.full_md5,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| {
                                        !b.is_empty()
                                            && b.len() <= 5 * 1024 * 1024
                                            && wechat_pad::aes128::has_plain_image_magic(b)
                                    })
                            } else {
                                None
                            };
                            match cdn_res {
                                Some(b) => Some(b),
                                None => self
                                    .wx
                                    .download_emoji_candidates(
                                        &wxid,
                                        &att.full_md5,
                                        &att.cdn_url,
                                        &att.encrypt_url,
                                        &att.cdn_key,
                                        &att.tp_url,
                                        &att.auth_key,
                                        &att.extern_url,
                                        &att.thumb_url,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024),
                            }
                        } else {
                            self.wx
                                .cdn_download_record_image(
                                    &wxid,
                                    &att.cdn_key,
                                    &att.cdn_url,
                                    &att.data_id,
                                    att.data_len,
                                    &att.full_md5,
                                )
                                .await
                                .ok()
                                .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024)
                        };
                        let jpeg_res = raw_opt.as_deref().and_then(|raw_img| {
                            if att.kind == "emoji" {
                                bridge_media::prepare_record_preview_jpeg_bounded(raw_img, 512).ok()
                            } else {
                                prepare_record_preview_jpeg(raw_img).ok()
                            }
                        });
                        if let Some(jpeg) = jpeg_res
                            && jpeg.len() <= 3 * 1024 * 1024
                            && total_bytes + jpeg.len() <= 12 * 1024 * 1024
                        {
                            total_bytes += jpeg.len();
                            embedded_ids.insert(att.id.clone());
                            rich_attachments.push(RichMediaAttachment {
                                id: att.id.clone(),
                                file_name: format!("img_{}.jpg", att.id),
                                bytes: jpeg,
                            });
                        }
                    }
                }
                let mut sent_rich = false;
                if use_rich
                    && let Some(rich_raw) = bridge_core::try_render_record_rich_html_with_display(
                        &parsed,
                        &embedded_ids,
                        None,
                        display_opt,
                    )
                    .filter(|h| h.len() <= 32_000)
                {
                    let rich_html = bridge_core::render_wechat_emoji_html_with_fallback(
                        &rich_raw,
                        use_custom_emoji,
                        fallback_links,
                        None,
                    );
                    if bridge_core::visible_utf16_len(&rich_html) <= 32_768 {
                        let rich_kb = build_chrn_kb(&embedded_ids).await;
                        let rich_opts = SendOptions {
                            topic_id: m.message_thread_id,
                            reply_to_message_id: Some(m.message_id),
                            reply_markup: rich_kb,
                            raw_wechat_content: true,
                            ..Default::default()
                        };
                        match self
                            .tg
                            .send_rich_message(m.chat.id, &rich_html, &rich_attachments, &rich_opts)
                            .await
                        {
                            Ok(_) => sent_rich = true,
                            Err(ref err) if telegram::is_rich_rejected_err(err) => {
                                self.tg.reject_rich(m.chat.id);
                            }
                            Err(TelegramError::Api { code: 400, .. })
                                if rich_html.contains("<tg-time") =>
                            {
                                let no_time = bridge_core::strip_tg_time_tags(&rich_html);
                                if self
                                    .tg
                                    .send_rich_message(
                                        m.chat.id,
                                        &no_time,
                                        &rich_attachments,
                                        &rich_opts,
                                    )
                                    .await
                                    .is_ok()
                                {
                                    sent_rich = true;
                                }
                            }
                            Err(_) => {}
                        }
                    }
                }
                if !sent_rich {
                    let kb = build_chrn_kb(&std::collections::HashSet::new()).await;
                    let raw_compat = format!(
                        "<b>{}{}</b>\n\n{}",
                        telegram::bot_ui_prefix("📂 "),
                        escape_html(&title),
                        bridge_core::render_record_compat_html_with_display(&parsed, display_opt)
                    );
                    let rendered = bridge_core::render_wechat_emoji_html_with_fallback(
                        &raw_compat,
                        use_custom_emoji,
                        fallback_links,
                        None,
                    );
                    let parts = bridge_core::split_telegram_html(&rendered, 4096);
                    let last_idx = parts.len().saturating_sub(1);
                    for (i, part) in parts.into_iter().enumerate() {
                        let part_opts = SendOptions {
                            topic_id: m.message_thread_id,
                            reply_to_message_id: Some(m.message_id),
                            reply_markup: if i == last_idx { kb.clone() } else { None },
                            raw_wechat_content: true,
                            ..Default::default()
                        };
                        match self.tg.send_message(m.chat.id, &part, &part_opts).await {
                            Ok(sent_m) => {
                                if self.tg.observe_custom_emoji_result(m.chat.id, &part, &sent_m) {
                                    let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                    let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                    let fb = bridge_core::render_wechat_emoji_fallback_html(
                                        &part,
                                        fallback_links,
                                    );
                                    let safe_fb = if bridge_core::visible_utf16_len(&fb) > 4096 {
                                        bridge_core::strip_telegram_custom_emoji(&part)
                                    } else {
                                        fb
                                    };
                                    let _ = self
                                        .tg
                                        .edit_message_text(m.chat.id, sent_m.message_id, &safe_fb, &part_opts)
                                        .await;
                                }
                            }
                            Err(ref err)
                                if telegram::is_custom_emoji_rejected_err(err)
                                    && part.contains("<tg-emoji") =>
                            {
                                self.tg.mark_custom_emoji_rejected(m.chat.id);
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = bridge_core::render_wechat_emoji_fallback_html(
                                    &part,
                                    fallback_links,
                                );
                                let safe_fb = if bridge_core::visible_utf16_len(&fb) > 4096 {
                                    bridge_core::strip_telegram_custom_emoji(&part)
                                } else {
                                    fb
                                };
                                match self.tg.send_message(m.chat.id, &safe_fb, &part_opts).await {
                                    Ok(_) => {}
                                    Err(TelegramError::Api { code: 400, .. })
                                        if safe_fb.contains("<tg-time") =>
                                    {
                                        let no_time = bridge_core::strip_tg_time_tags(&safe_fb);
                                        let _ = self
                                            .tg
                                            .send_message(m.chat.id, &no_time, &part_opts)
                                            .await;
                                    }
                                    Err(_) => {}
                                }
                            }
                            Err(TelegramError::Api { code: 400, .. })
                                if part.contains("<tg-time") =>
                            {
                                let no_time = bridge_core::strip_tg_time_tags(&part);
                                let _ = self.tg.send_message(m.chat.id, &no_time, &part_opts).await;
                            }
                            Err(_) => {}
                        }
                    }
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Nested chat history has expired. Please view it in WeChat."
                    } else {
                        "嵌套聊天记录已过期，请在微信查看。"
                    }),
                    true,
                )
                .await;
            return;
        }
        if let Some(tok) = data.strip_prefix("wfd:") {
            let en = self.is_en().await;
            let action = self.resolve_wechat_file_download_action(tok, en).await;
            if let Some(PendingCallbackAction::FileDownload {
                conversation,
                raw_msg_id,
                new_msg_id,
                title,
                attach_id,
                total_len,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                xml,
                prefix_html,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "WeChat is not logged in"
                            } else {
                                "微信未登录"
                            }),
                            true,
                        )
                        .await;
                    return;
                };
                let Some(m) = cb.message.clone() else {
                    return;
                };
                let bound_ok = self
                    .store
                    .get_binding_by_tg(m.chat.id, m.message_thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.wxid == conversation);
                if !bound_ok {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Current chat binding has changed."
                            } else {
                                "当前绑定已更改。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Downloading file..."
                        } else {
                            "正在下载文件…"
                        }),
                        false,
                    )
                    .await;
                let busy_kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                    if en {
                        "⏳ Downloading..."
                    } else {
                        "⏳ 正在下载…"
                    },
                    "noop",
                )]);
                let _ = self
                    .tg
                    .edit_message_reply_markup(m.chat.id, m.message_id, Some(&busy_kb))
                    .await;
                self.spawn_wechat_file_download(WechatFileDownloadJob {
                    chat_id: m.chat.id,
                    msg_id: m.message_id,
                    topic_id: m.message_thread_id,
                    is_media_card: tg_message_has_media(&m),
                    is_visual_media: tg_message_is_visual_media(&m),
                    skip_initial_edit: false,
                    en,
                    wxid,
                    tok: tok.to_string(),
                    conversation,
                    raw_msg_id,
                    new_msg_id,
                    title,
                    attach_id,
                    total_len,
                    aes_key,
                    cdn_url,
                    tp_url,
                    tp_auth_key,
                    xml,
                    prefix_html,
                });
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Original file record has expired. Please view it in WeChat."
                    } else {
                        "原文件下载记录已过期，请在微信查看。"
                    }),
                    true,
                )
                .await;
            return;
        }
        if let Some(wx_msg_id) = data.strip_prefix("wch:") {
            let resolved_row = {
                let _guard = self.group_create_lock.read().await;
                if let Some(m) = cb.message.as_ref()
                    && wx_msg_id.parse::<u64>().is_ok_and(|v| v > 0)
                    && let Ok(Some(binding)) = self
                        .store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                {
                    self.store
                        .find_inbox_id(&binding.wxid, wx_msg_id)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                }
            };
            let Some(row_id) = resolved_row else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Original record not found or current binding has changed. Please open the original chat to view."
                        } else {
                            "旧卡片找不到原记录，或当前绑定已变更。请打开原聊天查看。"
                        }),
                        true,
                    )
                    .await;
                return;
            };
            let service = self.clone();
            let retry_cb = format!("wch:{wx_msg_id}");
            tokio::spawn(async move {
                if let Err(err) = service.channel_download(&cb, row_id).await
                    && let Some(m) = cb.message
                {
                    service
                        .restore_channel_error_card(&m, row_id, &retry_cb, &err)
                        .await;
                }
            });
            return;
        }
        if matches!(
            data.split(':').next(),
            Some("chr" | "chrw" | "chrf" | "chrfw")
        ) {
            let _guard = self.group_create_lock.read().await;
            if self.legacy_media(&cb, data).await.is_err() {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Original record not found or current binding has changed. Please open the original chat to view."
                        } else {
                            "旧卡片找不到原记录，或当前绑定已变更。请打开原聊天查看。"
                        }),
                        true,
                    )
                    .await;
            }
            return;
        }
        if let Some((row, n)) = data.strip_prefix("record:").and_then(|s| s.split_once(':'))
            && let (Ok(row), Ok(n)) = (row.parse::<i64>(), n.parse::<usize>())
        {
            let service = self.clone();
            tokio::spawn(async move {
                if service.record_attachment(&cb, row, n).await.is_err() {
                    let expired_msg = if en {
                        "Attachment expired or exceeds transfer limit. Please view it in WeChat."
                    } else {
                        "附件失效或超过传输限制，请在微信查看。"
                    };
                    let _ = service
                        .tg
                        .answer_callback_query(&cb.id, Some(expired_msg), true)
                        .await;
                    if let Some(m) = cb.message {
                        let _ = service
                            .tg
                            .send_message(
                                m.chat.id,
                                expired_msg,
                                &SendOptions {
                                    topic_id: m.message_thread_id,
                                    reply_to_message_id: Some(m.message_id),
                                    ..Default::default()
                                },
                            )
                            .await;
                    }
                }
            });
            return;
        }
        if let Some(id) = data
            .strip_prefix("channel:")
            .and_then(|s| s.parse::<i64>().ok())
        {
            let service = self.clone();
            let retry_cb = format!("channel:{id}");
            tokio::spawn(async move {
                if let Err(err) = service.channel_download(&cb, id).await
                    && let Some(m) = cb.message
                {
                    service
                        .restore_channel_error_card(&m, id, &retry_cb, &err)
                        .await;
                }
            });
            return;
        }

        // Media download failure retry (`wmr:row:<inbox_id>` or `wmr:<token>`)
        if let Some(tok) = data.strip_prefix("wmr:") {
            let mut row_id_opt = None;
            let mut sender_id_opt: Option<String> = None;
            let mut is_self_row = false;
            let action = if let Some(row_str) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_str.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
            {
                row_id_opt = Some(row_id);
                sender_id_opt = row.sender_id.clone();
                is_self_row = row.direction == "outgoing";
                let src_val = row
                    .source
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                let raw_xml = bridge_webui::extract_source_xml(row.source.as_deref())
                    .unwrap_or_default();
                let raw_msg_id = src_val
                    .as_ref()
                    .and_then(|v| v.get("MsgId"))
                    .and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v.as_i64()))
                    .unwrap_or(0);
                let kind = row.msg_type.clone().unwrap_or_default();
                let is_room = row.wxid.ends_with("@chatroom") || row.wxid.ends_with("@im.chatroom");
                let prefix_html = if is_room
                    && let Some(sn) = row.sender_name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    format!("<a href=\"https://wx.invalid\">{}</a>", escape_html(sn))
                } else {
                    String::new()
                };
                Some(PendingCallbackAction::MediaRetry {
                    conversation: row.wxid,
                    kind,
                    raw_msg_id,
                    raw_xml,
                    prefix_html,
                })
            } else {
                self.interactions.lock().await.callbacks.get(tok).cloned()
            };
            if let Some(PendingCallbackAction::MediaRetry {
                conversation,
                kind,
                raw_msg_id,
                raw_xml,
                prefix_html,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "WeChat is not logged in"
                            } else {
                                "微信未登录"
                            }),
                            true,
                        )
                        .await;
                    return;
                };
                let Some(m) = cb.message.as_ref().cloned() else {
                    return;
                };
                let bound_ok = self
                    .store
                    .get_binding_by_tg(m.chat.id, m.message_thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.wxid == conversation);
                if !bound_ok {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Current chat binding has changed."
                            } else {
                                "当前绑定已更改。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let active_key = format!("{}:{}", m.chat.id, m.message_id);
                {
                    let mut inter = self.interactions.lock().await;
                    if !inter.wmr_active.insert(active_key.clone()) {
                        drop(inter);
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "Retrying download, please wait..."
                                } else {
                                    "正在重试下载中，请稍候…"
                                }),
                                false,
                            )
                            .await;
                        return;
                    }
                }
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Retrying download..."
                        } else {
                            "正在重试下载…"
                        }),
                        false,
                    )
                    .await;
                let busy_kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                    if en {
                        "⏳ Retrying download..."
                    } else {
                        "⏳ 正在重试下载…"
                    },
                    "noop",
                )]);
                let _ = self
                    .tg
                    .edit_message_reply_markup(m.chat.id, m.message_id, Some(&busy_kb))
                    .await;
                let service = self.clone();
                let tok_owned = tok.to_string();
                let remaining_kb = remaining_markup_without_prefix(m.reply_markup.as_ref(), "wmr:");
                tokio::spawn(async move {
                    let chat_id = m.chat.id;
                    let msg_id = m.message_id;
                    let topic_id = m.message_thread_id;
                    let is_media_card = tg_message_has_media(&m);
                    let is_visual_media = tg_message_is_visual_media(&m);
                    let is_room =
                        conversation.ends_with("@chatroom") || conversation.ends_with("@im.chatroom");
                    let cap = (!prefix_html.is_empty()).then_some(prefix_html.as_str());
                    let edit_opts = SendOptions {
                        raw_wechat_content: true,
                        ..Default::default()
                    };
                    // Last-resort send options if in-place editMessageMedia is unavailable (e.g. legacy text card).
                    let send_opts = SendOptions {
                        topic_id,
                        reply_to_message_id: None,
                        raw_wechat_content: true,
                        ..Default::default()
                    };
                    let compression = service.runtime_cfg.read().await.compression;
                    let mut sent_mid: Option<i64> = None;
                    let mut replaced_in_place = false;
                    let mut downloaded_for_inbox: Option<Vec<u8>> = None;
                    match kind.as_str() {
                        "image" => {
                            let tp_hd = extract_xml_attr_simple(&raw_xml, "tphdurl").unwrap_or_default();
                            let tp_mid = extract_xml_attr_simple(&raw_xml, "tpurl").unwrap_or_default();
                            let tp_thumb = extract_xml_attr_simple(&raw_xml, "tpthumburl").unwrap_or_default();
                            let tp_thumb_aes = extract_xml_attr_simple(&raw_xml, "tpthumbaeskey").unwrap_or_default();
                            let tp_auth_key = extract_xml_attr_simple(&raw_xml, "tpauthkey").unwrap_or_default();
                            let aes_key = extract_xml_attr_simple(&raw_xml, "aeskey").unwrap_or_default();
                            let hd_url = extract_xml_attr_simple(&raw_xml, "cdnbigimgurl").unwrap_or_default();
                            let mid_url = extract_xml_attr_simple(&raw_xml, "cdnmidimgurl").unwrap_or_default();
                            let thumb_url = extract_xml_attr_simple(&raw_xml, "cdnthumburl").unwrap_or_default();
                            let length: u64 = extract_xml_attr_simple(&raw_xml, "length")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let hd_length: u64 = extract_xml_attr_simple(&raw_xml, "hdlength")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let mut bytes: Option<Vec<u8>> = None;
                            if !tp_auth_key.is_empty() {
                                let mut tp_cands: Vec<(&str, &str)> = Vec::new();
                                if !compression && !tp_hd.is_empty() {
                                    tp_cands.push((tp_hd.as_str(), aes_key.as_str()));
                                }
                                if !tp_mid.is_empty() {
                                    tp_cands.push((tp_mid.as_str(), aes_key.as_str()));
                                }
                                if compression && !tp_hd.is_empty() {
                                    tp_cands.push((tp_hd.as_str(), aes_key.as_str()));
                                }
                                if !tp_thumb.is_empty() {
                                    let k = if tp_thumb_aes.is_empty() {
                                        aes_key.as_str()
                                    } else {
                                        tp_thumb_aes.as_str()
                                    };
                                    tp_cands.push((tp_thumb.as_str(), k));
                                }
                                for (u, k) in tp_cands {
                                    if let Ok(b) = service
                                        .wx
                                        .download_tp_media(u, &tp_auth_key, k, false)
                                        .await
                                        && !b.is_empty()
                                    {
                                        bytes = Some(b);
                                        break;
                                    }
                                }
                            }
                            if bytes.is_none() && !aes_key.is_empty() {
                                let mut cdn_cands: Vec<&str> = Vec::new();
                                if !compression && !hd_url.is_empty() {
                                    cdn_cands.push(hd_url.as_str());
                                }
                                if !mid_url.is_empty() {
                                    cdn_cands.push(mid_url.as_str());
                                }
                                if compression && !hd_url.is_empty() {
                                    cdn_cands.push(hd_url.as_str());
                                }
                                if !thumb_url.is_empty() {
                                    cdn_cands.push(thumb_url.as_str());
                                }
                                for u in cdn_cands {
                                    if let Ok(b) = service.wx.cdn_download_image(&wxid, &aes_key, u).await
                                        && !b.is_empty()
                                    {
                                        bytes = Some(b);
                                        break;
                                    }
                                }
                            }
                            if bytes.is_none() {
                                let dl_to = if !is_room && !is_self_row {
                                    wxid.as_str()
                                } else {
                                    conversation.as_str()
                                };
                                let want_hd = !compression && hd_length > 0 && hd_length >= length;
                                let dl_len = if want_hd { hd_length } else { length };
                                let mut r = service.wx.download_image(&wxid, dl_to, raw_msg_id, dl_len).await;
                                if let Err(ref err) = r
                                    && err.to_string().contains("(-13)")
                                    && let Ok(reauth) = service.wx.twice_auto_auth(&wxid).await
                                    && reauth.code == 0
                                    && reauth.success
                                {
                                    r = service.wx.download_image(&wxid, dl_to, raw_msg_id, dl_len).await;
                                }
                                if r.is_err() && want_hd && length > 0 && length != dl_len {
                                    r = service.wx.download_image(&wxid, dl_to, raw_msg_id, length).await;
                                }
                                if r.is_err() && dl_to != conversation {
                                    r = service
                                        .wx
                                        .download_image(&wxid, &conversation, raw_msg_id, length)
                                        .await;
                                }
                                if r.is_err() && dl_to != wxid {
                                    r = service.wx.download_image(&wxid, &wxid, raw_msg_id, length).await;
                                }
                                bytes = r.ok().filter(|b| !b.is_empty());
                            }
                            if bytes.is_none() && !aes_key.is_empty() && !mid_url.is_empty() {
                                bytes = service
                                    .wx
                                    .cdn_download_media(&wxid, 2, &aes_key, &mid_url, length, "")
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                            }
                            if let Some(b) = bytes {
                                downloaded_for_inbox = Some(b.clone());
                                if b.len() > BOT_API_UPLOAD_SAFE_BYTES
                                    && let Some(bot_mtp) = &service.bot_mtproto
                                {
                                    if is_media_card
                                        && bot_mtp
                                            .edit_large_stream_checked(
                                                chat_id,
                                                msg_id as i32,
                                                "retry.jpg",
                                                std::io::Cursor::new(b.clone()),
                                                b.len(),
                                                cap,
                                                None,
                                                false,
                                                false,
                                                None,
                                                None,
                                                None,
                                                None,
                                            )
                                            .await
                                            .is_ok()
                                    {
                                        replaced_in_place = true;
                                        let _ = service
                                            .tg
                                            .edit_message_reply_markup(chat_id, msg_id, None)
                                            .await;
                                        sent_mid = Some(msg_id);
                                    } else {
                                        sent_mid = bot_mtp
                                            .send_large_file(
                                                chat_id,
                                                topic_id.map(|v| v as i32),
                                                None,
                                                "retry.jpg",
                                                b,
                                                cap,
                                                false,
                                            )
                                            .await
                                            .ok()
                                            .map(i64::from);
                                    }
                                } else if b.len() > 5 * 1024 * 1024 {
                                    if is_media_card
                                        && service
                                            .tg
                                            .edit_message_media_document(
                                                chat_id,
                                                msg_id,
                                                "retry.jpg",
                                                b.clone(),
                                                cap,
                                                &edit_opts,
                                            )
                                            .await
                                            .is_ok()
                                    {
                                        replaced_in_place = true;
                                        sent_mid = Some(msg_id);
                                    } else {
                                        sent_mid = service
                                            .tg
                                            .send_document(chat_id, "retry.jpg", b, cap, &send_opts)
                                            .await
                                            .ok()
                                            .map(|x| x.message_id);
                                    }
                                } else if is_media_card
                                    && service
                                        .tg
                                        .edit_message_media_photo(
                                            chat_id,
                                            msg_id,
                                            "retry.jpg",
                                            b.clone(),
                                            cap,
                                            &edit_opts,
                                        )
                                        .await
                                        .is_ok()
                                {
                                    replaced_in_place = true;
                                    sent_mid = Some(msg_id);
                                } else {
                                    sent_mid = service
                                        .tg
                                        .send_photo(chat_id, "retry.jpg", b, cap, &send_opts)
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                }
                            }
                        }
                        "voice" => {
                            let buf_id = extract_xml_attr_simple(&raw_xml, "bufid").unwrap_or_default();
                            let vlen: u64 = extract_xml_attr_simple(&raw_xml, "length")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let dur_ms: u32 = extract_xml_attr_simple(&raw_xml, "voicelength")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let voice_from = sender_id_opt
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .or_else(|| extract_xml_attr_simple(&raw_xml, "fromusername"))
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| conversation.clone());
                            let mut raw_voice = service
                                .wx
                                .download_voice(&wxid, &voice_from, raw_msg_id, &buf_id, vlen)
                                .await
                                .ok()
                                .filter(|b| !b.is_empty());
                            if raw_voice.is_none() && voice_from != conversation {
                                raw_voice = service
                                    .wx
                                    .download_voice(&wxid, &conversation, raw_msg_id, &buf_id, vlen)
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                            }
                            if let Some(rv) = raw_voice
                                && let Ok(ogg) = service.media.wechat_voice_to_ogg(&rv).await
                                && !ogg.is_empty()
                            {
                                downloaded_for_inbox = Some(ogg.clone());
                                let dur_sec = (dur_ms / 1000).max(1);
                                let voice_markup = row_id_opt.map(|rid| {
                                    InlineKeyboardMarkup::single_row(vec![
                                        InlineButton::callback(
                                            if en {
                                                "🎙 WeChat Voice to Text"
                                            } else {
                                                "🎙 微信语音转文字"
                                            },
                                            format!("wvt:{rid}"),
                                        )
                                        .with_style("primary"),
                                    ])
                                });
                                let edited_in_place = if is_media_card
                                    && let Some(bot_mtp) = &service.bot_mtproto
                                {
                                    let cb_btns = row_id_opt.map(|rid| {
                                        vec![(
                                            if en {
                                                "🎙 WeChat Voice to Text"
                                            } else {
                                                "🎙 微信语音转文字"
                                            }
                                            .to_string(),
                                            format!("wvt:{rid}"),
                                        )]
                                    });
                                    match bot_mtp
                                        .edit_large_voice_checked(
                                            chat_id,
                                            msg_id as i32,
                                            "voice.ogg",
                                            ogg.clone(),
                                            dur_sec,
                                            cap,
                                            cb_btns,
                                        )
                                        .await
                                    {
                                        Ok(_) => {
                                            let _ = service
                                                .tg
                                                .edit_message_reply_markup(
                                                    chat_id,
                                                    msg_id,
                                                    voice_markup.as_ref(),
                                                )
                                                .await;
                                            true
                                        }
                                        Err(e) => {
                                            warn!(%e, chat_id, msg_id, "in-place MTProto voice edit failed; falling back to sendVoice");
                                            false
                                        }
                                    }
                                } else {
                                    false
                                };
                                if edited_in_place {
                                    replaced_in_place = true;
                                    sent_mid = Some(msg_id);
                                } else {
                                    let voice_opts = SendOptions {
                                        topic_id,
                                        reply_to_message_id: None,
                                        raw_wechat_content: true,
                                        reply_markup: voice_markup,
                                        ..Default::default()
                                    };
                                    sent_mid = service
                                        .tg
                                        .send_voice(
                                            chat_id,
                                            "voice.ogg",
                                            ogg,
                                            Some(dur_sec),
                                            cap,
                                            &voice_opts,
                                        )
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                }
                            }
                        }
                        "video" => {
                            let tp_url = extract_xml_attr_simple(&raw_xml, "tpvideourl")
                                .filter(|s| !s.is_empty())
                                .or_else(|| extract_xml_attr_simple(&raw_xml, "tpurl"))
                                .unwrap_or_default();
                            let tp_auth_key = extract_xml_attr_simple(&raw_xml, "tpauthkey").unwrap_or_default();
                            let aes_key = extract_xml_attr_simple(&raw_xml, "aeskey").unwrap_or_default();
                            let cdn_url = extract_xml_attr_simple(&raw_xml, "cdnvideourl").unwrap_or_default();
                            let vlen: u64 = extract_xml_attr_simple(&raw_xml, "length")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let mut bytes = None;
                            if !tp_url.is_empty() && !tp_auth_key.is_empty() {
                                bytes = service
                                    .wx
                                    .download_tp_media(&tp_url, &tp_auth_key, &aes_key, false)
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                            }
                            if bytes.is_none() {
                                let dl_to = if !is_room && !is_self_row {
                                    wxid.as_str()
                                } else {
                                    conversation.as_str()
                                };
                                bytes = service
                                    .wx
                                    .download_video(&wxid, dl_to, raw_msg_id, vlen)
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                                if bytes.is_none() && dl_to != conversation {
                                    bytes = service
                                        .wx
                                        .download_video(&wxid, &conversation, raw_msg_id, vlen)
                                        .await
                                        .ok()
                                        .filter(|b| !b.is_empty());
                                }
                            }
                            if bytes.is_none() && !aes_key.is_empty() && !cdn_url.is_empty() {
                                bytes = service
                                    .wx
                                    .cdn_download_media(&wxid, 4, &aes_key, &cdn_url, vlen, "")
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty());
                            }
                            if let Some(b) = bytes {
                                downloaded_for_inbox = Some(b.clone());
                                let xml_w = extract_xml_attr_simple(&raw_xml, "cdnthumbwidth")
                                    .and_then(|s| s.parse::<u32>().ok())
                                    .filter(|&v| v > 0);
                                let xml_h = extract_xml_attr_simple(&raw_xml, "cdnthumbheight")
                                    .and_then(|s| s.parse::<u32>().ok())
                                    .filter(|&v| v > 0);
                                let xml_dur = extract_xml_attr_simple(&raw_xml, "playlength")
                                    .and_then(|s| s.parse::<u32>().ok())
                                    .filter(|&v| v > 0);
                                let (pw, ph, pd) = match service.media.probe_video_info(&b).await {
                                    Some((w, h, d)) => (xml_w.or(Some(w)), xml_h.or(Some(h)), xml_dur.or(d)),
                                    None => (xml_w, xml_h, xml_dur),
                                };
                                let cover = service.media.extract_video_cover_jpeg(&b).await.ok();
                                let thumb = cover
                                    .as_deref()
                                    .and_then(bridge_media::prepare_video_thumb_jpeg);
                                if b.len() > BOT_API_UPLOAD_SAFE_BYTES
                                    && let Some(bot_mtp) = &service.bot_mtproto
                                {
                                    use crate::transfer_progress::{
                                        CountingReader, ProgressPollerGuard,
                                        TransferProgressTracker, build_transfer_progress_html,
                                        calc_percent,
                                    };
                                    use std::sync::atomic::AtomicU64;

                                    let tmp = std::env::temp_dir().join(format!(
                                        "wx-wmr-vid-{}.mp4",
                                        uuid::Uuid::new_v4()
                                    ));
                                    if tokio::fs::write(&tmp, &b).await.is_ok()
                                        && let Ok(file) = tokio::fs::File::open(&tmp).await
                                    {
                                        let upload_total = b.len() as u64;
                                        let tracker = TransferProgressTracker::new_existing_with_pos(
                                            service.tg.clone(),
                                            chat_id,
                                            msg_id,
                                            is_media_card,
                                            is_visual_media,
                                            true,
                                            "wmr-video",
                                        );
                                        let ul_bytes = Arc::new(AtomicU64::new(0));
                                        let ul_poller = ProgressPollerGuard::spawn(
                                            tracker.clone(),
                                            Arc::clone(&ul_bytes),
                                            Duration::from_millis(500),
                                            move |done| {
                                                if done >= upload_total {
                                                    return None;
                                                }
                                                let pct = calc_percent(done, upload_total);
                                                let html = build_transfer_progress_html(
                                                    None,
                                                    if en {
                                                        "Uploading to Telegram..."
                                                    } else {
                                                        "正在上传到 Telegram…"
                                                    },
                                                    Some(pct),
                                                    done,
                                                    Some(upload_total),
                                                    Some("retry.mp4"),
                                                );
                                                Some(("tg-upload", Some(pct), html, None))
                                            },
                                        );
                                        let thumb_for_mtp = thumb.or(cover);
                                        let edited_ok = if is_media_card {
                                            bot_mtp
                                                .edit_large_stream_checked(
                                                    chat_id,
                                                    msg_id as i32,
                                                    "retry.mp4",
                                                    CountingReader::new(file, Arc::clone(&ul_bytes)),
                                                    b.len(),
                                                    cap,
                                                    None,
                                                    false,
                                                    true,
                                                    pd,
                                                    pw,
                                                    ph,
                                                    thumb_for_mtp.clone(),
                                                )
                                                .await
                                                .is_ok()
                                        } else {
                                            false
                                        };
                                        if edited_ok {
                                            ul_poller.stop().await;
                                            tracker.stop_without_delete().await;
                                            let _ = service
                                                .tg
                                                .edit_message_reply_markup(chat_id, msg_id, None)
                                                .await;
                                            replaced_in_place = true;
                                            sent_mid = Some(msg_id);
                                        } else if let Ok(file2) = tokio::fs::File::open(&tmp).await {
                                            ul_bytes.store(0, std::sync::atomic::Ordering::Relaxed);
                                            sent_mid = bot_mtp
                                                .send_large_stream_with_video_meta(
                                                    chat_id,
                                                    topic_id.map(|v| v as i32),
                                                    None,
                                                    "retry.mp4",
                                                    CountingReader::new(file2, ul_bytes),
                                                    b.len(),
                                                    cap,
                                                    false,
                                                    pd,
                                                    pw,
                                                    ph,
                                                    thumb_for_mtp,
                                                )
                                                .await
                                                .ok()
                                                .map(i64::from);
                                            ul_poller.stop().await;
                                            tracker.stop_without_delete().await;
                                        } else {
                                            ul_poller.stop().await;
                                            tracker.stop_without_delete().await;
                                        }
                                    }
                                    let _ = tokio::fs::remove_file(&tmp).await;
                                } else if is_media_card
                                    && service
                                        .tg
                                        .edit_message_media_video_full(
                                            chat_id,
                                            msg_id,
                                            "retry.mp4",
                                            b.clone(),
                                            pd,
                                            pw,
                                            ph,
                                            thumb.clone(),
                                            cover.clone(),
                                            cap,
                                            &edit_opts,
                                        )
                                        .await
                                        .is_ok()
                                {
                                    replaced_in_place = true;
                                    sent_mid = Some(msg_id);
                                } else {
                                    sent_mid = service
                                        .tg
                                        .send_video_full(
                                            chat_id, "retry.mp4", b, pd, pw, ph, thumb, cover, cap,
                                            &send_opts,
                                        )
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                }
                            }
                        }
                        "emoji" => {
                            let parsed = bridge_core::parse_sticker_xml(&raw_xml);
                            let bytes = if let Some(ref p) = parsed {
                                service
                                    .wx
                                    .download_emoji_candidates(
                                        &wxid,
                                        &p.md5,
                                        &p.cdn_url,
                                        &p.encrypt_url,
                                        &p.aes_key,
                                        &p.tp_url,
                                        &p.auth_key,
                                        &p.extern_url,
                                        &p.thumb_url,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty())
                            } else {
                                None
                            };
                            if let Some(b) = bytes {
                                downloaded_for_inbox = Some(b.clone());
                                if let Some(png) = prepare_static_sticker_png(&b) {
                                    if is_media_card
                                        && service
                                            .tg
                                            .edit_message_media_photo(
                                                chat_id,
                                                msg_id,
                                                "emoji.png",
                                                png.clone(),
                                                cap,
                                                &edit_opts,
                                            )
                                            .await
                                            .is_ok()
                                    {
                                        replaced_in_place = true;
                                        sent_mid = Some(msg_id);
                                    } else {
                                        sent_mid = service
                                            .tg
                                            .send_photo(chat_id, "emoji.png", png, cap, &send_opts)
                                            .await
                                            .ok()
                                            .map(|x| x.message_id);
                                    }
                                } else if b.starts_with(b"GIF8") {
                                    if is_media_card
                                        && service
                                            .tg
                                            .edit_message_media_animation(
                                                chat_id,
                                                msg_id,
                                                "emoji.gif",
                                                b.clone(),
                                                cap,
                                                &edit_opts,
                                            )
                                            .await
                                            .is_ok()
                                    {
                                        replaced_in_place = true;
                                        sent_mid = Some(msg_id);
                                    } else {
                                        sent_mid = service
                                            .tg
                                            .send_animation(
                                                chat_id, "emoji.gif", b, cap, &send_opts,
                                            )
                                            .await
                                            .ok()
                                            .map(|x| x.message_id);
                                    }
                                } else if b.len() >= 12
                                    && &b[0..4] == b"RIFF"
                                    && &b[8..12] == b"WEBP"
                                {
                                    if let Ok(gif) = service.media.animated_webp_to_gif(&b).await
                                        && !gif.is_empty()
                                    {
                                        if is_media_card
                                            && service
                                                .tg
                                                .edit_message_media_animation(
                                                    chat_id,
                                                    msg_id,
                                                    "emoji.gif",
                                                    gif.clone(),
                                                    cap,
                                                    &edit_opts,
                                                )
                                                .await
                                                .is_ok()
                                        {
                                            replaced_in_place = true;
                                            sent_mid = Some(msg_id);
                                        } else {
                                            sent_mid = service
                                                .tg
                                                .send_animation(
                                                    chat_id, "emoji.gif", gif, cap, &send_opts,
                                                )
                                                .await
                                                .ok()
                                                .map(|x| x.message_id);
                                        }
                                    } else {
                                        sent_mid = service
                                            .tg
                                            .send_sticker(chat_id, "emoji.webp", b, &send_opts)
                                            .await
                                            .ok()
                                            .map(|x| x.message_id);
                                    }
                                } else if is_media_card
                                    && service
                                        .tg
                                        .edit_message_media_photo(
                                            chat_id,
                                            msg_id,
                                            "emoji.png",
                                            b.clone(),
                                            cap,
                                            &edit_opts,
                                        )
                                        .await
                                        .is_ok()
                                {
                                    replaced_in_place = true;
                                    sent_mid = Some(msg_id);
                                } else {
                                    sent_mid = service
                                        .tg
                                        .send_photo(chat_id, "emoji.png", b, cap, &send_opts)
                                        .await
                                        .ok()
                                        .map(|x| x.message_id);
                                }
                            }
                        }
                        _ => {}
                    }
                    service.interactions.lock().await.wmr_active.remove(&active_key);
                    if let Some(new_mid) = sent_mid {
                        if let Some(ref b) = downloaded_for_inbox {
                            service.attach_media_to_inbox(row_id_opt, b).await;
                        }
                        if !tok_owned.starts_with("row:") {
                            service.interactions.lock().await.callbacks.remove(&tok_owned);
                        }
                        if !replaced_in_place {
                            if let Ok(Some(mut link)) =
                                service.store.find_link_by_tg(chat_id, msg_id).await
                            {
                                link.tg_message_id = new_mid;
                                let _ = service.store.save_message_link(&link).await;
                            }
                            if service.tg.delete_message(chat_id, msg_id).await.is_err() {
                                let _ = service
                                    .tg
                                    .edit_message_reply_markup(chat_id, msg_id, Some(&remaining_kb))
                                    .await;
                            }
                        }
                    } else {
                        let mut retry_rows = remaining_kb.rows;
                        retry_rows.push(vec![
                            InlineButton::callback(
                                if en {
                                    "🔄 Retry Download"
                                } else {
                                    "🔄 重试下载"
                                },
                                format!("wmr:{tok_owned}"),
                            )
                            .with_style("primary"),
                        ]);
                        let retry_kb = InlineKeyboardMarkup { rows: retry_rows };
                        let kind_label = match kind.as_str() {
                            "image" => if en { "[Image]" } else { "[图片]" },
                            "voice" => if en { "[Voice]" } else { "[语音]" },
                            "video" => if en { "[Video]" } else { "[视频]" },
                            "emoji" => if en { "[Sticker]" } else { "[表情]" },
                            _ => if en { "[Media]" } else { "[媒体]" },
                        };
                        let fail_tail = if en {
                            "Retry download failed. Please view it in WeChat or try again later."
                        } else {
                            "重试下载失败，请在微信客户端查看或稍后再试。"
                        };
                        let err_html = if prefix_html.is_empty() {
                            format!("{kind_label}\n{fail_tail}")
                        } else {
                            format!("{prefix_html}\n{kind_label}\n{fail_tail}")
                        };
                        let err_opts = SendOptions {
                            reply_markup: Some(retry_kb.clone()),
                            raw_wechat_content: true,
                            ..Default::default()
                        };
                        let edit_res = if is_media_card {
                            service
                                .tg
                                .edit_message_caption_with_pos(
                                    chat_id,
                                    msg_id,
                                    &err_html,
                                    &err_opts,
                                    is_visual_media,
                                )
                                .await
                        } else {
                            service
                                .tg
                                .edit_message_text(chat_id, msg_id, &err_html, &err_opts)
                                .await
                        };
                        if edit_res.is_err() {
                            let _ = service
                                .tg
                                .edit_message_reply_markup(chat_id, msg_id, Some(&retry_kb))
                                .await;
                        }
                    }
                });
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Original media download record has expired"
                    } else {
                        "原媒体下载记录已过期"
                    }),
                    true,
                )
                .await;
            return;
        }

        // Clickable Red Packet & Transfer status alert callbacks (`rps:<kv:id|tok>` / `tfs:<kv:id|tok>`)
        if let Some((prefix, status_key)) = data
            .strip_prefix("rps:")
            .map(|k| ("rps", k))
            .or_else(|| data.strip_prefix("tfs:").map(|k| ("tfs", k)))
        {
            let mut resolved = self
                .interactions
                .lock()
                .await
                .callbacks
                .get(status_key)
                .and_then(|act| match act {
                    PendingCallbackAction::StatusAlert { text } => Some(text.clone()),
                    _ => None,
                });
            if resolved.is_none()
                && let Some(item_id) = status_key.strip_prefix("kv:")
            {
                let wxid_opt = match self.active_wxid().await {
                    Some(w) => Some(w),
                    None => self
                        .store
                        .get_kv("account-owner")
                        .await
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty()),
                };
                if let Some(wxid) = wxid_opt {
                    let kv_key = if prefix == "rps" {
                        format!("rp-state:{wxid}:{item_id}")
                    } else {
                        format!("tf-state:{wxid}:{item_id}")
                    };
                    if let Ok(Some(raw)) = self.store.get_kv(&kv_key).await
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
                    {
                        let detail = val
                            .get("detail")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .or_else(|| {
                                val.get("status")
                                    .and_then(|v| v.as_str())
                                    .map(|st| match st {
                                        "received" => {
                                            let fee = val
                                                .get("feeDesc")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("");
                                            if fee.is_empty() {
                                                if en { "✅ Received" } else { "✅ 已收款" }
                                                    .to_string()
                                            } else if en {
                                                format!("✅ Received {fee}")
                                            } else {
                                                format!("✅ 已收款 {fee}")
                                            }
                                        }
                                        "unknown" => if en {
                                            "Status unconfirmed. Please check in WeChat."
                                        } else {
                                            "结果待核实，请在微信客户端查看。"
                                        }
                                        .to_string(),
                                        "unavailable" => if en {
                                            "Current protocol does not support direct transfer acceptance. Please check in WeChat."
                                        } else {
                                            "当前协议不支持直接收款，请在微信客户端查看。"
                                        }
                                        .to_string(),
                                        "failed" => if en {
                                            "Receive failed. Please check in WeChat."
                                        } else {
                                            "接收失败，请在微信客户端查看。"
                                        }
                                        .to_string(),
                                        other => other.to_string(),
                                    })
                            });
                        resolved = detail;
                    }
                }
            }
            let final_text = resolved.unwrap_or_else(|| {
                // Never echo raw hex callback tokens to the user after expiry/restart!
                let looks_like_token = status_key.starts_with("kv:")
                    || (!status_key.is_empty()
                        && status_key.len() <= 32
                        && status_key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
                if looks_like_token || status_key.trim().is_empty() {
                    if prefix == "rps" {
                        if en {
                            "Red packet status expired. Please check in WeChat."
                        } else {
                            "红包状态已过期，请在微信客户端查看。"
                        }
                        .to_string()
                    } else if en {
                        "Transfer status expired. Please check in WeChat.".to_string()
                    } else {
                        "转账状态已过期，请在微信客户端查看。".to_string()
                    }
                } else {
                    status_key.to_string()
                }
            });
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(&final_text), true)
                .await;
            return;
        }

        let kind = data.split(':').next().unwrap_or("");
        let _route_guard = if matches!(
            kind,
            "sl" | "sj"
                | "slc"
                | "sjc"
                | "gm"
                | "op"
                | "tr"
                | "af"
                | "fr"
                | "wvt"
                | "forward"
                | "message"
                | "bl"
        ) {
            Some(self.group_create_lock.read().await)
        } else {
            None
        };
        // 1. Settings (`st:` / `cfg:` / `lang:switch`), `/message`, `/forward`, and Delete Friend (`df:`/`dfc:`)
        if self.handle_v6_toggle_callback(&cb, data).await {
            return;
        }
        // 1b. Paginated directory callbacks (`dl:<token>:...`)
        if data.starts_with("dl:") {
            self.handle_directory_callback(&cb, data).await;
            return;
        }
        // 1c. Forum mode card callbacks (`fm:...`)
        if data.starts_with("fm:") {
            self.handle_forum_callback(&cb, data).await;
            return;
        }
        // 1d. Blacklist interactive card callbacks (`bl:...`)
        if data.starts_with("bl:") {
            self.handle_blacklist_callback(&cb, data).await;
            return;
        }
        // 1e. Orphan group scan/archive/delete callbacks (`orp:...`)
        if data.starts_with("orp:") {
            self.handle_orphans_callback(&cb, data).await;
            return;
        }

        // 1f. WeChat Official Account Telegraph Instant View preview (`wap:<row_id>:<idx>` or `wap:tok:<tok>`)
        if let Some(rest) = data.strip_prefix("wap:") {
            let Some(m) = msg else {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                return;
            };
            let resolved: Option<(String, bridge_core::OfficialArticleItem, String, String)> =
                if let Some(tok) = rest.strip_prefix("tok:") {
                    match self.interactions.lock().await.callbacks.get(tok).cloned() {
                        Some(PendingCallbackAction::ArticlePreview {
                            conversation,
                            url,
                            title,
                            digest,
                            cover_url,
                            fallback_author,
                        }) => Some((
                            conversation,
                            bridge_core::OfficialArticleItem {
                                title,
                                digest,
                                url,
                                cover_url,
                            },
                            fallback_author,
                            format!("tok:{tok}"),
                        )),
                        _ => None,
                    }
                } else if let Some((row_s, idx_s)) = rest.split_once(':')
                    && let (Ok(row_id), Ok(idx)) = (row_s.parse::<i64>(), idx_s.parse::<usize>())
                    && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                    && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                {
                    let articles = bridge_core::parse_official_articles_xml(&raw_xml);
                    let picked = articles.get(idx).cloned().or_else(|| {
                        if idx == 0 {
                            bridge_core::parse_app_msg(&raw_xml).and_then(|app| {
                                (!app.url.trim().is_empty()).then_some(
                                    bridge_core::OfficialArticleItem {
                                        title: app.title,
                                        digest: app.des,
                                        url: app.url,
                                        cover_url: app.thumb_url,
                                    },
                                )
                            })
                        } else {
                            None
                        }
                    });
                    let fallback_author = row.sender_name.unwrap_or_default();
                    picked.map(|item| {
                        (row.wxid, item, fallback_author, format!("row:{row_id}:{idx}"))
                    })
                } else {
                    None
                };
            let Some((conversation, article, fallback_author, dedup_key)) = resolved else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "This article preview button has expired. Please open the WeChat original directly."
                        } else {
                            "该文章预览按钮已失效，请直接打开微信原文。"
                        }),
                        true,
                    )
                    .await;
                return;
            };
            if m.chat.id < 0
                && !conversation.is_empty()
                && self
                    .store
                    .get_binding_by_tg(m.chat.id, m.message_thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.wxid != conversation)
            {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Current chat binding has changed."
                        } else {
                            "当前绑定已更改。"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            {
                let mut inter = self.interactions.lock().await;
                if !inter.wap_active.insert(dedup_key.clone()) {
                    drop(inter);
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Generating Instant View, please wait..."
                            } else {
                                "正在生成即时预览，请稍候…"
                            }),
                            false,
                        )
                        .await;
                    return;
                }
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "⚡ Generating Instant View..."
                    } else {
                        "⚡ 正在生成即时预览…"
                    }),
                    false,
                )
                .await;
            let service = self.clone();
            let chat_id = m.chat.id;
            let msg_id = m.message_id;
            let topic_id = m.message_thread_id;
            tokio::spawn(async move {
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(20),
                    service.resolve_article_telegraph_preview(&article, &fallback_author),
                )
                .await;
                service.interactions.lock().await.wap_active.remove(&dedup_key);
                let orig_btn = InlineKeyboardMarkup::single_row(vec![InlineButton::url(
                    if en {
                        "🔗 View WeChat Original"
                    } else {
                        "🔗 查看微信原文"
                    },
                    article.url.trim(),
                )]);
                match result {
                    Ok(Ok(page)) => {
                        let author_badge = if page.author.trim().is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", escape_html(page.author.trim()))
                        };
                        let display_title = if !article.title.trim().is_empty() {
                            article.title.trim()
                        } else {
                            page.title.trim()
                        };
                        let html = if en {
                            format!(
                                "⚡ <b>Instant View</b>{author_badge}\n<a href=\"{}\">{}</a>",
                                escape_html(&page.url),
                                escape_html(display_title),
                            )
                        } else {
                            format!(
                                "⚡ <b>即时预览</b>{author_badge}\n<a href=\"{}\">{}</a>",
                                escape_html(&page.url),
                                escape_html(display_title),
                            )
                        };
                        let opts = SendOptions {
                            topic_id,
                            reply_to_message_id: Some(msg_id),
                            disable_link_preview: Some(false),
                            raw_wechat_content: true,
                            reply_markup: Some(orig_btn),
                            ..Default::default()
                        };
                        if let Err(err) = service.tg.send_message(chat_id, &html, &opts).await {
                            warn!(%err, chat_id, msg_id, "failed to send Telegraph Instant View reply");
                        }
                    }
                    other => {
                        let reason = match other {
                            Ok(Err(err)) => clip_utf8(&err.to_string(), 80),
                            Err(_) => if en { "Fetch timed out" } else { "抓取超时" }.to_string(),
                            Ok(Ok(_)) => String::new(),
                        };
                        warn!(%reason, chat_id, msg_id, "Telegraph article preview callback failed");
                        let html = if en {
                            format!(
                                "⚠️ Unable to generate Instant View ({}). Please open the WeChat original directly.",
                                escape_html(&reason)
                            )
                        } else {
                            format!(
                                "⚠️ 暂无法生成即时预览（{}），请直接打开微信原文。",
                                escape_html(&reason)
                            )
                        };
                        let opts = SendOptions {
                            topic_id,
                            reply_to_message_id: Some(msg_id),
                            disable_link_preview: Some(true),
                            reply_markup: Some(orig_btn),
                            ..Default::default()
                        };
                        let _ = service.tg.send_message(chat_id, &html, &opts).await;
                    }
                }
            });
            return;
        }

        // 2. WeChat native Voice-to-Text (`wvt:<inbox_row_id_or_token>`)
        if let Some(tok) = data.strip_prefix("wvt:") {
            let mut resolved = if let Ok(row_id) = tok.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(remote_id) = row.remote_id.filter(|s| !s.is_empty())
            {
                Some((row.wxid, remote_id, Some(row_id)))
            } else if let Some(PendingCallbackAction::VoiceTranscript {
                talker,
                new_msg_id,
                inbox_row_id,
            }) = self.interactions.lock().await.callbacks.get(tok).cloned()
            {
                Some((talker, new_msg_id, inbox_row_id))
            } else {
                None
            };
            // Legacy 32-hex `wvt:<hash>` fallback: resolve via current Telegram message link -> inbox row.
            if resolved.is_none()
                && let Some(m) = cb.message.as_ref()
                && let Ok(Some(link)) = self.store.find_link_by_tg(m.chat.id, m.message_id).await
                && !link.wx_msg_id.is_empty()
            {
                let row_id = self
                    .store
                    .find_inbox_id(&link.wx_conversation_id, &link.wx_msg_id)
                    .await
                    .ok()
                    .flatten();
                resolved = Some((link.wx_conversation_id, link.wx_msg_id, row_id));
            }
            if let Some((talker, new_msg_id, inbox_row_id)) = resolved {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "WeChat is not logged in"
                            } else {
                                "微信未登录"
                            }),
                            true,
                        )
                        .await;
                    return;
                };
                if let Some(m) = cb.message.as_ref() {
                    let bound_ok = self
                        .store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|b| b.wxid == talker);
                    if !bound_ok {
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "Current chat binding has changed."
                                } else {
                                    "当前绑定已更改。"
                                }),
                                true,
                            )
                            .await;
                        return;
                    }
                    let dedup_key = format!("{talker}:{new_msg_id}");
                    {
                        let mut inter = self.interactions.lock().await;
                        inter
                            .wvt_recent
                            .retain(|_, ts| ts.elapsed() < Duration::from_secs(600));
                        if inter.wvt_recent.contains_key(&dedup_key) {
                            drop(inter);
                            let _ = self
                                .tg
                                .answer_callback_query(
                                    &cb.id,
                                    Some(if en {
                                        "This voice message is already being transcribed or has been transcribed. Please wait."
                                    } else {
                                        "正在识别或已转写过该语音，请稍候。"
                                    }),
                                    false,
                                )
                                .await;
                            return;
                        }
                        inter
                            .wvt_recent
                            .insert(dedup_key.clone(), std::time::Instant::now());
                    }
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Transcribing via WeChat voice recognition..."
                            } else {
                                "正在使用微信语音识别…"
                            }),
                            false,
                        )
                        .await;
                    // Preserve any non-`wvt:` inline buttons on this message when clearing the button.
                    let remaining_kb = remaining_markup_without_prefix(m.reply_markup.as_ref(), "wvt:");
                    let orig_cap_html =
                        rebuild_voice_caption_html(m.caption.as_deref(), m.caption_entities.as_deref());
                    let service = self.clone();
                    let chat_id = m.chat.id;
                    let msg_id = m.message_id;
                    let topic_id = m.message_thread_id;
                    let retry_cb = format!("wvt:{tok}");
                    let busy_kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                        if en {
                            "⏳ Transcribing..."
                        } else {
                            "⏳ 正在识别…"
                        },
                        "noop",
                    )]);
                    let _ = service
                        .tg
                        .edit_message_reply_markup(chat_id, msg_id, Some(&busy_kb))
                        .await;
                    tokio::spawn(async move {
                        let provider = bridge_webui::v6_setting(
                            service.store.as_ref(),
                            "VOICE_TRANSCRIPT_PROVIDER",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "auto".into())
                        .trim()
                        .to_ascii_lowercase();
                        let tencent_id = bridge_webui::v6_setting(
                            service.store.as_ref(),
                            "TENCENT_SECRET_ID",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        let tencent_key = bridge_webui::v6_setting(
                            service.store.as_ref(),
                            "TENCENT_SECRET_KEY",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        let has_tencent =
                            !tencent_id.trim().is_empty() && !tencent_key.trim().is_empty();

                        let mut result: anyhow::Result<String> =
                            Err(anyhow::anyhow!("no transcript provider"));
                        if (provider == "tencent" || (provider == "auto" && has_tencent))
                            && let Some(id) = inbox_row_id
                            && let Ok(Some(row)) = service.store.get_inbox_message(id).await
                            && let Some((audio_bytes, fmt)) =
                                load_cached_voice_audio(row.attachment_id.as_deref()).await
                        {
                            result = crate::tencent_asr::transcribe_tencent_asr(
                                tencent_id.trim(),
                                tencent_key.trim(),
                                &audio_bytes,
                                fmt,
                            )
                            .await;
                        }
                        if result.is_err() && provider != "tencent" {
                            result = service.wx.voice_to_text(&wxid, &talker, &new_msg_id).await;
                        }

                        match result {
                            Ok(text) if !text.trim().is_empty() => {
                                let cleaned = text.trim();
                                let escaped = escape_html(cleaned);
                                let next_cap = if orig_cap_html.trim().is_empty() {
                                    escaped.clone()
                                } else if orig_cap_html.trim().ends_with(&escaped) {
                                    orig_cap_html.trim().to_string()
                                } else {
                                    format!("{}\n{}", orig_cap_html.trim(), escaped)
                                };
                                let edited = if bridge_core::visible_utf16_len(&next_cap) <= 1024 {
                                    match service
                                        .tg
                                        .edit_message_caption_with_pos(
                                            chat_id,
                                            msg_id,
                                            &next_cap,
                                            &SendOptions {
                                                reply_markup: Some(remaining_kb.clone()),
                                                raw_wechat_content: true,
                                                ..Default::default()
                                            },
                                            false,
                                        )
                                        .await
                                    {
                                        Ok(_) => true,
                                        Err(err)
                                            if err
                                                .to_string()
                                                .to_ascii_lowercase()
                                                .contains("message is not modified") =>
                                        {
                                            let _ = service
                                                .tg
                                                .edit_message_reply_markup(
                                                    chat_id,
                                                    msg_id,
                                                    Some(&remaining_kb),
                                                )
                                                .await;
                                            true
                                        }
                                        Err(err) => {
                                            warn!(%err, chat_id, msg_id, "manual voice transcript edit_message_caption failed");
                                            false
                                        }
                                    }
                                } else {
                                    false
                                };
                                if !edited {
                                    let opts = SendOptions {
                                        topic_id,
                                        reply_to_message_id: Some(msg_id),
                                        reply_markup: None,
                                        disable_link_preview: Some(true),
                                        raw_wechat_content: true,
                                        ..Default::default()
                                    };
                                    let _ = service
                                        .tg
                                        .send_message(chat_id, &escape_html(cleaned), &opts)
                                        .await;
                                    let _ = service
                                        .tg
                                        .edit_message_reply_markup(chat_id, msg_id, Some(&remaining_kb))
                                        .await;
                                }
                                if let Some(id) = inbox_row_id
                                    && let Ok(Some(mut row)) =
                                        service.store.get_inbox_message(id).await
                                {
                                    row.body = cleaned.to_string();
                                    let _ = service.store.insert_inbox_message(&row).await;
                                    if let Some(ref wui) = service.webui_state {
                                        wui.publish_event(WebUiEvent::Message {
                                            message: Box::new(row),
                                        });
                                    }
                                }
                            }
                            Ok(_) | Err(_) => {
                                // Allow immediate retry after failure.
                                service.interactions.lock().await.wvt_recent.remove(&dedup_key);
                                let mut retry_rows = remaining_kb.rows;
                                retry_rows.push(vec![
                                    InlineButton::callback(
                                        if en {
                                            "🔄 Transcription failed · Tap to retry"
                                        } else {
                                            "🔄 转写未完成 · 点击重试"
                                        },
                                        retry_cb,
                                    )
                                    .with_style("primary"),
                                ]);
                                let retry_kb = InlineKeyboardMarkup { rows: retry_rows };
                                let _ = service
                                    .tg
                                    .edit_message_reply_markup(chat_id, msg_id, Some(&retry_kb))
                                    .await;
                            }
                        }
                    });
                }
            } else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Original voice record has expired. Please view it in WeChat."
                        } else {
                            "原语音记录已过期，请在微信查看。"
                        }),
                        true,
                    )
                    .await;
            }
            return;
        }

        // 3. Red Packet open (`rp:<token>` / `rp:row:<id>` / `rpo:<token>`) via exact v6 `/TenPay/AutoHongBao`
        if let Some(tok) = data
            .strip_prefix("rp:")
            .or_else(|| data.strip_prefix("rpo:"))
        {
            // Peek before removing so offline/wrong-binding clicks don't destroy the token!
            let action = if let Some(row_s) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_s.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                && let Some(rp) = bridge_core::parse_red_packet_xml(&raw_xml)
                && rp.is_claimable()
            {
                Some(PendingCallbackAction::RedPacket {
                    xml: raw_xml,
                    send_id: rp.send_id,
                    conversation: row.wxid,
                    scene_id: rp.scene_id,
                })
            } else {
                self.interactions.lock().await.callbacks.get(tok).cloned()
            };
            if let Some(PendingCallbackAction::RedPacket {
                xml,
                send_id,
                conversation,
                scene_id,
                ..
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "WeChat is not logged in"
                            } else {
                                "微信未登录"
                            }),
                            true,
                        )
                        .await;
                    return;
                };
                let allowed = if let Some(m) = msg {
                    let _g = self.group_create_lock.read().await;
                    self.store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|b| b.wxid == conversation)
                } else {
                    false
                };
                if !allowed {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Current chat binding has changed."
                            } else {
                                "当前绑定已更改。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                if send_id.is_empty() {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Invalid red packet parameters. Please view in WeChat."
                            } else {
                                "红包参数无效，请在微信查看。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let rp_state_key = format!("rp-state:{wxid}:{send_id}");
                let already_v6_claimed = self
                    .store
                    .get_v6_red_packet_state(&wxid, &send_id)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .is_some_and(|v| v.get("state").and_then(|s| s.as_str()) != Some("ready"));
                if already_v6_claimed {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Please check claim status in WeChat; do not resubmit."
                            } else {
                                "请在微信核对领取状态，不能重复提交。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let inflight_key = format!("{wxid}:{send_id}");
                {
                    let mut inter = self.interactions.lock().await;
                    if !inter.rp_in_flight.insert(inflight_key.clone()) {
                        drop(inter);
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "Opening red packet, please wait..."
                                } else {
                                    "正在拆红包中，请稍候…"
                                }),
                                false,
                            )
                            .await;
                        return;
                    }
                }
                // Strictly single-attempt idempotent key (`v6:RedPacketService.ts` — NEVER mint `:try{N}` retries).
                let request = format!("packet:{wxid}:{send_id}");
                if !matches!(
                    self.store.reserve_send(&request, &conversation).await,
                    Ok(bridge_storage::SendReservation::Fresh)
                ) {
                    self.interactions.lock().await.rp_in_flight.remove(&inflight_key);
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Please check claim status in WeChat; do not resubmit."
                            } else {
                                "请在微信核对领取状态，不能重复提交。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                // Resolve real wx_msg_id (`remoteId`) from Telegram link & persist `'opening'`
                // state BEFORE calling Pad so a crash mid-open can never allow duplicate claims.
                let rp_remote_id = if let Some(m) = msg {
                    self.store
                        .find_link_by_tg(m.chat.id, m.message_id)
                        .await
                        .ok()
                        .flatten()
                        .map(|l| l.wx_msg_id)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let opening_kv = serde_json::json!({
                    "state": "opening",
                    "canOpen": false,
                    "conversation": conversation,
                    "remoteId": rp_remote_id,
                    "updatedAt": Utc::now().timestamp_millis(),
                });
                let _ = self.store.set_kv(&rp_state_key, &opening_kv.to_string()).await;
                let _ = self
                    .store
                    .upsert_v6_red_packet_state(
                        &wxid,
                        &send_id,
                        &conversation,
                        &rp_remote_id,
                        self.owner_id(),
                        "opening",
                        None,
                        None,
                    )
                    .await;
                // Acknowledge callback immediately so Telegram doesn't time out during the 1-2s delay.
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Opening red packet..."
                        } else {
                            "正在拆红包..."
                        }),
                        false,
                    )
                    .await;
                let jitter_ms = 1000 + (Utc::now().timestamp_subsec_millis() as u64 % 1500);
                tokio::time::sleep(Duration::from_millis(jitter_ms)).await;
                let outcome = self
                    .wx
                    .open_hong_bao(&wxid, &xml, &conversation, &send_id, &scene_id)
                    .await;
                self.interactions.lock().await.rp_in_flight.remove(&inflight_key);
                let btn_label = outcome.button_text();
                let detail_text = outcome.result_text();
                let (v6_state, v6_amount, v6_reason) = match &outcome {
                    wechat_pad::RedPacketOpenOutcome::Received { amount_fen } => {
                        ("received", Some(*amount_fen), None)
                    }
                    wechat_pad::RedPacketOpenOutcome::Unavailable { reason } => {
                        ("unavailable", None, Some(*reason))
                    }
                    wechat_pad::RedPacketOpenOutcome::Unknown => ("unknown", None, None),
                };
                let _ = self.store.complete_send(&request, &btn_label).await;
                let rp_state_val = serde_json::json!({
                    "state": v6_state,
                    "canOpen": false,
                    "amountFen": v6_amount,
                    "reason": v6_reason,
                    "conversation": conversation,
                    "remoteId": rp_remote_id,
                    "status": btn_label,
                    "detail": detail_text,
                    "updatedAt": Utc::now().timestamp_millis(),
                });
                let _ = self.store.set_kv(&rp_state_key, &rp_state_val.to_string()).await;
                let _ = self
                    .store
                    .upsert_v6_red_packet_state(
                        &wxid,
                        &send_id,
                        &conversation,
                        &rp_remote_id,
                        self.owner_id(),
                        v6_state,
                        v6_amount,
                        v6_reason,
                    )
                    .await;
                if !tok.starts_with("row:") {
                    self.interactions.lock().await.callbacks.remove(tok);
                }
                if let Some(m) = msg {
                    let mut rows = remaining_markup_without_prefixes(
                        m.reply_markup.as_ref(),
                        &["rp:", "rpo:", "rps:"],
                    )
                    .rows;
                    let cb_data = if 7 + send_id.len() <= 64 {
                        format!("rps:kv:{send_id}")
                    } else {
                        let st_tok = self.interactions.lock().await.register_callback(
                            PendingCallbackAction::StatusAlert {
                                text: detail_text,
                            },
                        );
                        format!("rps:{st_tok}")
                    };
                    rows.push(vec![InlineButton::callback(btn_label, cb_data)]);
                    let _ = self
                        .tg
                        .edit_message_reply_markup(
                            m.chat.id,
                            m.message_id,
                            Some(&InlineKeyboardMarkup { rows }),
                        )
                        .await;
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Red packet already handled or expired. Please view in WeChat."
                    } else {
                        "红包已处理或已失效，请在微信查看。"
                    }),
                    true,
                )
                .await;
            return;
        }

        // 3a. Business Card add friend (`af:<token>`)
        if let Some(tok) = data.strip_prefix("af:") {
            let Some(source) = msg else {
                return;
            };
            let link = self
                .store
                .find_link_by_tg(source.chat.id, source.message_id)
                .await
                .ok()
                .flatten();
            let binding = self
                .store
                .get_binding_by_tg(source.chat.id, source.message_thread_id)
                .await
                .ok()
                .flatten();
            if !matches!((link,binding),(Some(link),Some(b)) if link.tg_topic_id==source.message_thread_id && link.wx_conversation_id==b.wxid)
            {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Original contact card unavailable or binding changed."
                        } else {
                            "原名片不可用或绑定已改变。"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let action = if let Some(row_s) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_s.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                && let Some(card) = bridge_core::parse_friend_card_xml(&raw_xml)
            {
                Some(PendingCallbackAction::AddFriendCard {
                    username: card.username,
                    antispam_ticket: card.antispam_ticket,
                    scene: card.scene,
                })
            } else {
                self.interactions.lock().await.callbacks.remove(tok)
            };
            let en = self.is_en().await;
            if let Some(PendingCallbackAction::AddFriendCard {
                username,
                antispam_ticket,
                scene,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en { "Please log in to WeChat first" } else { "微信未登录" }),
                            true,
                        )
                        .await;
                    return;
                };
                let greeting = if en { "Hello" } else { "你好" };
                match self
                    .wx
                    .send_friend_request(&wxid, &username, &antispam_ticket, scene, greeting)
                    .await
                {
                    Ok(()) => {
                        if let Some(m) = msg {
                            let _ = self
                                .tg
                                .edit_message_reply_markup(m.chat.id, m.message_id, None)
                                .await;
                        }
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "✅ Friend request sent"
                                } else {
                                    "✅ 好友请求已发送"
                                }),
                                true,
                            )
                            .await;
                    }
                    Err(e) => {
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(&if en {
                                    format!("❌ Failed to add friend: {e}")
                                } else {
                                    format!("❌ 添加好友失败：{e}")
                                }),
                                true,
                            )
                            .await;
                    }
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "No such user found"
                    } else {
                        "❌ 名片已处理或已过期"
                    }),
                    true,
                )
                .await;
            return;
        }

        // 3. Friend Request accept (`fr:<token>`)
        if let Some(tok) = data.strip_prefix("fr:") {
            if !msg.is_some_and(|m| m.chat.id == self.owner_id() && m.chat.kind == "private") {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Please handle friend requests in a private chat with the bot."
                        } else {
                            "请在机器人私聊中处理好友请求。"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let fr_kv_key = format!("fr-pending:{tok}");
            let action = match self.interactions.lock().await.callbacks.remove(tok) {
                Some(a) => Some(a),
                None => self
                    .store
                    .get_kv(&fr_kv_key)
                    .await
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .map(|v| PendingCallbackAction::FriendRequest {
                        from_username: v
                            .get("fromUsername")
                            .or_else(|| v.get("from_username"))
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        encrypt_username: v
                            .get("encryptUsername")
                            .or_else(|| v.get("encrypt_username"))
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        ticket: v
                            .get("ticket")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        scene: v.get("scene").and_then(|x| x.as_i64()).unwrap_or(3) as i32,
                        nickname: v
                            .get("nickname")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                    }),
            };
            if let Some(PendingCallbackAction::FriendRequest {
                from_username,
                encrypt_username,
                ticket,
                scene,
                nickname,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "WeChat is not logged in"
                            } else {
                                "微信未登录"
                            }),
                            true,
                        )
                        .await;
                    return;
                };
                match self
                    .wx
                    .pass_friend_verify(&wxid, &encrypt_username, &ticket, scene)
                    .await
                {
                    Ok(()) => {
                        let _ = self.store.set_kv(&fr_kv_key, "").await;
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "Friend request accepted"
                                } else {
                                    "已通过好友请求"
                                }),
                                false,
                            )
                            .await;
                        if let Some(m) = msg {
                            let profile = if !from_username.trim().is_empty() {
                                self.wx
                                    .get_contact_profile(&wxid, &from_username)
                                    .await
                                    .ok()
                                    .flatten()
                            } else {
                                None
                            };
                            let contact = if !from_username.trim().is_empty() {
                                if let Ok((contacts, _)) = self
                                    .wx
                                    .get_contact_details(&wxid, std::slice::from_ref(&from_username))
                                    .await
                                    && let Some(fresh) = contacts.into_iter().next()
                                {
                                    let _ = self.store.upsert_contact(&fresh).await;
                                    Some(fresh)
                                } else {
                                    self.store.get_contact(&from_username).await.ok().flatten()
                                }
                            } else {
                                None
                            };
                            let display_name = contact
                                .as_ref()
                                .map(|c| c.display_name().to_string())
                                .filter(|s| !s.trim().is_empty())
                                .or_else(|| {
                                    profile
                                        .as_ref()
                                        .map(|p| p.nickname.trim().to_string())
                                        .filter(|s| !s.is_empty())
                                })
                                .or_else(|| {
                                    let n = nickname.trim();
                                    (!n.is_empty()).then(|| n.to_string())
                                })
                                .unwrap_or_else(|| {
                                    if !from_username.trim().is_empty() {
                                        from_username.trim().to_string()
                                    } else if en {
                                        "New Friend".to_string()
                                    } else {
                                        "新好友".to_string()
                                    }
                                });
                            let sex_tag = match profile.as_ref().map(|p| p.sex).unwrap_or(0) {
                                1 => if en { " · Male" } else { " · 男" },
                                2 => if en { " · Female" } else { " · 女" },
                                _ => "",
                            };
                            let mut meta = Vec::new();
                            if let Some(c) = contact.as_ref() {
                                if !c.remark.trim().is_empty()
                                    && !c.nickname.trim().is_empty()
                                    && c.remark.trim() != c.nickname.trim()
                                {
                                    meta.push(if en {
                                        format!("Nickname: {}", escape_html(c.nickname.trim()))
                                    } else {
                                        format!("昵称：{}", escape_html(c.nickname.trim()))
                                    });
                                }
                                let id_val = if !c.alias.trim().is_empty() {
                                    c.alias.trim()
                                } else if let Some(a) = profile
                                    .as_ref()
                                    .map(|p| p.alias.trim())
                                    .filter(|s| !s.is_empty())
                                {
                                    a
                                } else if !from_username.trim().is_empty()
                                    && !from_username.contains('@')
                                {
                                    from_username.trim()
                                } else {
                                    ""
                                };
                                if !id_val.is_empty() {
                                    meta.push(if en {
                                        format!("WeChat ID: <code>{}</code>", escape_html(id_val))
                                    } else {
                                        format!("微信号：<code>{}</code>", escape_html(id_val))
                                    });
                                }
                            } else if !from_username.trim().is_empty()
                                && !from_username.contains('@')
                            {
                                meta.push(if en {
                                    format!(
                                        "WeChat ID: <code>{}</code>",
                                        escape_html(from_username.trim())
                                    )
                                } else {
                                    format!(
                                        "微信号：<code>{}</code>",
                                        escape_html(from_username.trim())
                                    )
                                });
                            }
                            if let Some(p) = profile.as_ref() {
                                if !p.region.trim().is_empty() {
                                    meta.push(if en {
                                        format!("Region: {}", escape_html(p.region.trim()))
                                    } else {
                                        format!("地区：{}", escape_html(p.region.trim()))
                                    });
                                }
                                if !p.signature.trim().is_empty() {
                                    let sig: String = p.signature.trim().chars().take(140).collect();
                                    let suffix = if p.signature.trim().chars().count() > 140 {
                                        "…"
                                    } else {
                                        ""
                                    };
                                    meta.push(if en {
                                        format!("Bio: {}{suffix}", escape_html(&sig))
                                    } else {
                                        format!("签名：{}{suffix}", escape_html(&sig))
                                    });
                                }
                            }
                            let mut card_lines = vec![
                                format!("<b>{}</b>{sex_tag}", escape_html(&display_name)),
                                if en {
                                    format!(
                                        "{}Friend request accepted. You can start chatting now",
                                        telegram::bot_ui_prefix("✅ ")
                                    )
                                } else {
                                    format!(
                                        "{}已通过好友验证，现在可以开始聊天了",
                                        telegram::bot_ui_prefix("✅ ")
                                    )
                                },
                            ];
                            if !meta.is_empty() {
                                card_lines.push(String::new());
                                card_lines.extend(meta);
                            }
                            let card_html = card_lines.join("\n");
                            let target_wxid = from_username.trim();
                            let remark_cb = if !target_wxid.is_empty()
                                && (!target_wxid.contains('@')
                                    || target_wxid.ends_with("@openim"))
                                && format!("rmk:{target_wxid}").len() <= 64
                            {
                                Some(format!("rmk:{target_wxid}"))
                            } else {
                                None
                            };
                            let reply_markup = remark_cb.map(|cb_data| {
                                InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        if en {
                                            "✏️ Edit Remark"
                                        } else {
                                            "✏️ 修改备注"
                                        },
                                        cb_data,
                                    )
                                    .with_style("primary"),
                                ])
                            });
                            let card_opts = SendOptions {
                                topic_id: m.message_thread_id,
                                reply_markup,
                                raw_wechat_content: true,
                                ..Default::default()
                            };
                            let avatar_url = contact
                                .as_ref()
                                .map(|c| c.avatar_url.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .or_else(|| {
                                    profile
                                        .as_ref()
                                        .map(|p| p.avatar_url.trim().to_string())
                                        .filter(|s| !s.is_empty())
                                })
                                .unwrap_or_default();
                            let mut sent_photo = false;
                            if !avatar_url.is_empty()
                                && bridge_core::visible_utf16_len(&card_html) <= 1024
                                && let Ok(bytes) = self.wx.download_url_bytes(&avatar_url).await
                                && !bytes.is_empty()
                                && bytes.len() <= 5 * 1024 * 1024
                            {
                                sent_photo = self
                                    .tg
                                    .send_photo(
                                        m.chat.id,
                                        "friend-card.jpg",
                                        bytes,
                                        Some(&card_html),
                                        &card_opts,
                                    )
                                    .await
                                    .is_ok();
                            }
                            if !sent_photo {
                                let _ = self
                                    .tg
                                    .send_message(m.chat.id, &card_html, &card_opts)
                                    .await;
                            }
                            let _ = self.tg.delete_message(m.chat.id, m.message_id).await;
                        }
                    }
                    Err(e) => {
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "Failed to accept friend request"
                                } else {
                                    "通过好友请求失败"
                                }),
                                false,
                            )
                            .await;
                        if let Some(m) = msg {
                            let err_msg = if en {
                                format!(
                                    "Failed to accept friend request: {}",
                                    escape_html(&e.to_string())
                                )
                            } else {
                                format!("通过好友请求失败：{}", escape_html(&e.to_string()))
                            };
                            let _ = self
                                .tg
                                .send_message(
                                    m.chat.id,
                                    &err_msg,
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        ..Default::default()
                                    },
                                )
                                .await;
                        }
                    }
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Friend request already handled or expired"
                    } else {
                        "好友请求已处理或已过期"
                    }),
                    true,
                )
                .await;
            if let Some(m) = msg {
                let _ = self.tg.delete_message(m.chat.id, m.message_id).await;
            }
            return;
        }

        // 3a. Friend remark quick button from New Friend Card (`rmk:<wxid>`)
        if let Some(target_wxid) = data.strip_prefix("rmk:") {
            let target_wxid = target_wxid.trim();
            let Some(m) = msg else {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                return;
            };
            let allowed_chat = (m.chat.id == self.owner_id() && m.chat.kind == "private")
                || (m.chat.id < 0
                    && matches!(
                        self.store.get_binding_by_tg(m.chat.id, m.message_thread_id).await,
                        Ok(Some(b)) if b.wxid == target_wxid
                    ));
            if !allowed_chat {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Please edit remarks in a private chat with the bot or the friend's bound chat."
                        } else {
                            "请在机器人私聊或对应好友群中修改备注。"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let Some(account) = self.active_wxid().await else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "WeChat is not logged in"
                        } else {
                            "微信未登录"
                        }),
                        true,
                    )
                    .await;
                return;
            };
            if target_wxid.is_empty() {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Invalid friend ID"
                        } else {
                            "无效的好友 ID"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let scope = (m.chat.id, m.message_thread_id);
            {
                let mut state = self.interactions.lock().await;
                state.clear_pending_prompt(&scope);
                state.pending_mentions.remove(&scope);
                state.command_prompts.insert(
                    scope,
                    crate::commands::extra::CommandPrompt {
                        command: "/remark".into(),
                        subject: Some(target_wxid.to_string()),
                        account,
                        binding: None,
                        created: std::time::Instant::now(),
                        panel_ref: None,
                    },
                );
            }
            let display = self
                .store
                .get_contact(target_wxid)
                .await
                .ok()
                .flatten()
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| target_wxid.to_string());
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Please enter the new remark"
                    } else {
                        "请输入新备注"
                    }),
                    false,
                )
                .await;
            let prompt_msg = if en {
                format!(
                    "Send the new remark for <b>{}</b> (send <code>-</code> to clear).",
                    escape_html(&display)
                )
            } else {
                format!(
                    "请直接发送给 <b>{}</b> 设置的新备注（发送 <code>-</code> 清空备注）。",
                    escape_html(&display)
                )
            };
            let _ = self
                .tg
                .send_message(
                    m.chat.id,
                    &prompt_msg,
                    &SendOptions {
                        topic_id: m.message_thread_id,
                        reply_to_message_id: Some(m.message_id),
                        reply_markup: Some(prompt_cancel_markup(en)),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }

        // 3b. Transfer accept (`tr:<token>` / `tr:row:<id>` / legacy `tfo:<token>`)
        if let Some(tok) = data
            .strip_prefix("tr:")
            .or_else(|| data.strip_prefix("tfo:"))
        {
            let active_wxid_opt = self.active_wxid().await;
            // Peek before removing so offline/wrong-binding clicks don't destroy the token!
            let (action, receiver_mismatch) = if let Some(row_s) = tok.strip_prefix("row:")
                && let Ok(row_id) = row_s.parse::<i64>()
                && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
                && let Some(raw_xml) = bridge_webui::extract_source_xml(row.source.as_deref())
                && let Some(tf) = bridge_core::parse_transfer_xml(&raw_xml)
                && tf.is_claimable()
            {
                let envelope_payer = if row.wxid.ends_with("@chatroom") {
                    row.sender_id.as_deref().unwrap_or("")
                } else {
                    row.wxid.as_str()
                };
                let payer = if !tf.payer_username.trim().is_empty() {
                    if !envelope_payer.is_empty() && tf.payer_username.trim() != envelope_payer {
                        String::new()
                    } else {
                        tf.payer_username.trim().to_string()
                    }
                } else {
                    envelope_payer.to_string()
                };
                let recv_mismatch = active_wxid_opt.as_deref().is_some_and(|w| {
                    tf.receiver_username.trim().is_empty()
                        || tf.receiver_username.trim() != w
                        || payer == w
                });
                let act = (!payer.is_empty()).then_some(PendingCallbackAction::Transfer {
                    payer,
                    transfer_id: tf.transfer_id,
                    transaction_id: tf.transaction_id,
                    invalid_time: tf.invalid_time,
                    fee_desc: tf.fee_desc.trim().replace('￥', "¥"),
                });
                (act, recv_mismatch)
            } else {
                (
                    self.interactions.lock().await.callbacks.get(tok).cloned(),
                    false,
                )
            };
            if let Some(PendingCallbackAction::Transfer {
                payer,
                transfer_id,
                transaction_id,
                invalid_time,
                fee_desc,
            }) = action
            {
                let Some(wxid) = active_wxid_opt else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "WeChat is not logged in"
                            } else {
                                "微信未登录"
                            }),
                            true,
                        )
                        .await;
                    return;
                };
                if receiver_mismatch || payer == wxid {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Please verify the original transfer in WeChat."
                            } else {
                                "请在微信核对原转账。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let fee_norm = fee_desc.trim().replace('￥', "¥");
                let inv = invalid_time.trim();
                let expired = inv.len() != 10
                    || !inv.bytes().all(|b| b.is_ascii_digit())
                    || inv.parse::<i64>().map(|exp| exp <= Utc::now().timestamp()).unwrap_or(true);
                if expired {
                    if !tok.starts_with("row:") {
                        self.interactions.lock().await.callbacks.remove(tok);
                    }
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "This transfer has expired"
                            } else {
                                "该转账已过期"
                            }),
                            true,
                        )
                        .await;
                    if let Some(m) = msg {
                        let tf_key = format!("tf-state:{wxid}:{transfer_id}");
                        let mut state = self
                            .store
                            .get_kv(&tf_key)
                            .await
                            .ok()
                            .flatten()
                            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                            .filter(|v| v.is_object())
                            .unwrap_or_else(|| serde_json::json!({}));
                        if state.get("status").and_then(|v| v.as_str()) != Some("received") {
                            let expired_detail = if en {
                                "This transfer has expired. Please view in WeChat"
                            } else {
                                "该转账已过期，请在微信查看"
                            };
                            state["status"] = serde_json::json!("expired");
                            state["detail"] = serde_json::json!(expired_detail);
                            state["chatId"] = serde_json::json!(m.chat.id);
                            state["msgId"] = serde_json::json!(m.message_id);
                            state["feeDesc"] = serde_json::json!(fee_norm);
                            state["updatedAt"] = serde_json::json!(Utc::now().timestamp_millis());
                            let _ = self.store.set_kv(&tf_key, &state.to_string()).await;
                            let mut rows = remaining_markup_without_prefixes(
                                m.reply_markup.as_ref(),
                                &["tr:", "tfo:", "tfs:"],
                            )
                            .rows;
                            let cb_data = if !transfer_id.is_empty() && 7 + transfer_id.len() <= 64 {
                                format!("tfs:kv:{transfer_id}")
                            } else {
                                let st_tok = self.interactions.lock().await.register_callback(
                                    PendingCallbackAction::StatusAlert {
                                        text: expired_detail.into(),
                                    },
                                );
                                format!("tfs:{st_tok}")
                            };
                            rows.push(vec![InlineButton::callback(
                                if en {
                                    "Failed · View in WeChat"
                                } else {
                                    "接收失败 · 请在微信查看"
                                },
                                cb_data,
                            )]);
                            let _ = self
                                .tg
                                .edit_message_reply_markup(
                                    m.chat.id,
                                    m.message_id,
                                    Some(&InlineKeyboardMarkup { rows }),
                                )
                                .await;
                        }
                    }
                    return;
                }
                let allowed = if let Some(m) = msg {
                    let link = self
                        .store
                        .find_link_by_tg(m.chat.id, m.message_id)
                        .await
                        .ok()
                        .flatten();
                    self.store
                        .get_binding_by_tg(m.chat.id, m.message_thread_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|b| link.is_some_and(|l| l.wx_conversation_id == b.wxid))
                } else {
                    false
                };
                if !allowed {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Please verify the original transfer in WeChat."
                            } else {
                                "请在微信核对原转账。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let request = format!("transfer:{wxid}:{transfer_id}");
                if transfer_id.is_empty()
                    || !matches!(
                        self.store.reserve_send(&request, &transaction_id).await,
                        Ok(bridge_storage::SendReservation::Fresh)
                    )
                {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Please verify transfer status in WeChat; do not resubmit."
                            } else {
                                "请在微信核对转账状态，不能重复提交。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                if !tok.starts_with("row:") {
                    self.interactions.lock().await.callbacks.remove(tok);
                }
                let tf_key = format!("tf-state:{wxid}:{transfer_id}");
                let outcome = self
                    .wx
                    .confirm_transfer(&wxid, &payer, &transfer_id, &transaction_id, &invalid_time)
                    .await;
                let (status_str, alert_msg, btn_label) = match outcome {
                    wechat_pad::TransferSubmitOutcome::SubmittedPendingReceipt => (
                        "unknown",
                        if en {
                            "Transfer acceptance submitted; awaiting WeChat confirmation. Please check WeChat."
                        } else {
                            "收款请求已提交，结果待微信回执确认，请以微信客户端为准。"
                        },
                        if en {
                            "Pending · View in WeChat"
                        } else {
                            "结果待核实 · 请在微信查看"
                        },
                    ),
                    wechat_pad::TransferSubmitOutcome::Unavailable(reason) => {
                        warn!(%reason, "confirm_transfer unavailable on current protocol");
                        (
                            "unavailable",
                            if en {
                                "Current protocol does not support direct transfer acceptance. Please check in WeChat."
                            } else {
                                "当前协议不支持直接收款，请在微信客户端查看。"
                            },
                            if en { "View in WeChat" } else { "请在微信查看" },
                        )
                    }
                    wechat_pad::TransferSubmitOutcome::Failed(reason) => {
                        warn!(%reason, "confirm_transfer rejected");
                        (
                            "failed",
                            if en {
                                "Receive failed. Please check in WeChat."
                            } else {
                                "接收失败，请在微信客户端查看。"
                            },
                            if en {
                                "Failed · View in WeChat"
                            } else {
                                "接收失败 · 请在微信查看"
                            },
                        )
                    }
                    wechat_pad::TransferSubmitOutcome::Unknown => {
                        warn!("confirm_transfer outcome unknown");
                        (
                            "unknown",
                            if en {
                                "Status unconfirmed. Please check in WeChat."
                            } else {
                                "结果待核实，请在微信客户端查看。"
                            },
                            if en {
                                "Pending · View in WeChat"
                            } else {
                                "结果待核实 · 请在微信查看"
                            },
                        )
                    }
                };
                // Re-read `tf-state` before writing so an in-flight `pay_sub_type == 3` receipt
                // that already marked `status == "received"` is never clobbered.
                let latest_state = self
                    .store
                    .get_kv(&tf_key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .filter(|v| v.is_object());
                if latest_state
                    .as_ref()
                    .and_then(|s| s.get("status").and_then(|v| v.as_str()))
                    == Some("received")
                {
                    let _ = self.store.complete_send(&request, "received").await;
                    let detail = latest_state
                        .as_ref()
                        .and_then(|s| s.get("detail").and_then(|v| v.as_str()))
                        .unwrap_or(if en { "✅ Received" } else { "✅ 已收款" });
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some(detail), true)
                        .await;
                    return;
                }
                let _ = self.store.complete_send(&request, status_str).await;
                let _ = self
                    .tg
                    .answer_callback_query(&cb.id, Some(alert_msg), true)
                    .await;
                if let Some(m) = msg {
                    let mut state = latest_state.unwrap_or_else(|| serde_json::json!({}));
                    state["status"] = serde_json::json!(status_str);
                    state["detail"] = serde_json::json!(alert_msg);
                    state["chatId"] = serde_json::json!(m.chat.id);
                    state["msgId"] = serde_json::json!(m.message_id);
                    state["payer"] = serde_json::json!(payer);
                    state["transactionId"] = serde_json::json!(transaction_id);
                    state["feeDesc"] = serde_json::json!(fee_norm);
                    state["updatedAt"] = serde_json::json!(Utc::now().timestamp_millis());
                    let _ = self.store.set_kv(&tf_key, &state.to_string()).await;
                    let mut rows = remaining_markup_without_prefixes(
                        m.reply_markup.as_ref(),
                        &["tr:", "tfo:", "tfs:"],
                    )
                    .rows;
                    let cb_data = if 7 + transfer_id.len() <= 64 {
                        format!("tfs:kv:{transfer_id}")
                    } else {
                        let st_tok = self.interactions.lock().await.register_callback(
                            PendingCallbackAction::StatusAlert {
                                text: alert_msg.into(),
                            },
                        );
                        format!("tfs:{st_tok}")
                    };
                    rows.push(vec![InlineButton::callback(btn_label, cb_data)]);
                    let _ = self
                        .tg
                        .edit_message_reply_markup(
                            m.chat.id,
                            m.message_id,
                            Some(&InlineKeyboardMarkup { rows }),
                        )
                        .await;
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Transfer already handled or expired"
                    } else {
                        "转账操作已处理或已过期"
                    }),
                    false,
                )
                .await;
            return;
        }

        // 3c. Quit WeChat group confirm (`qg:<token>`)
        if let Some(tok) = data.strip_prefix("qg:") {
            let action = self.interactions.lock().await.callbacks.get(tok).cloned();
            if let Some(PendingCallbackAction::QuitGroupConfirm { room_wxid, title }) = action {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "WeChat is not logged in"
                            } else {
                                "微信未登录"
                            }),
                            true,
                        )
                        .await;
                    return;
                };
                let _guard = self.group_create_lock.write().await;
                let Some(m) = msg else { return };
                if !matches!(self.store.get_binding_by_tg(m.chat.id,m.message_thread_id).await, Ok(Some(b)) if b.is_room && b.wxid==room_wxid)
                {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Group binding has changed; please retry"
                            } else {
                                "群绑定已改变，请重新操作"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                self.interactions.lock().await.callbacks.remove(tok);
                match self.wx.quit_chatroom(&wxid, &room_wxid).await {
                    Ok(()) => {
                        if let Ok(Some(current)) = self.store.get_binding_by_wxid(&room_wxid).await
                        {
                            self.forget_route(&current).await;
                        }
                        let _ = self.store.delete_room(&room_wxid).await;
                        if let Some(ref wui) = self.webui_state {
                            wui.publish_event(WebUiEvent::Contacts);
                        }
                        if !matches!(self.store.delete_binding(&room_wxid).await, Ok(true)) {
                            let _ = self
                                .tg
                                .answer_callback_query(
                                    &cb.id,
                                    Some(if en {
                                        "Left the WeChat group, but local unbind failed. Please check bindings."
                                    } else {
                                        "微信已退群，但本地解绑失败，请核对绑定。"
                                    }),
                                    true,
                                )
                                .await;
                            return;
                        }
                        let _ = self
                            .tg
                            .answer_callback_query(
                                &cb.id,
                                Some(if en {
                                    "Left WeChat group and unbound"
                                } else {
                                    "已退出微信群并解除绑定"
                                }),
                                false,
                            )
                            .await;
                        if let Some(m) = msg {
                            let card_ref = m.card_ref(Some(cb.from.id));
                            let compat = self.is_compat_mode(m.chat.id).await;
                            let done_html = if en {
                                format!(
                                    "<b>✅ Left WeChat Group</b>\n\nGroup: <code>{}</code> (<code>{}</code>)\n\n<i>Local group cache cleared and binding removed. Telegram message history was not deleted.</i>",
                                    escape_html(&title),
                                    escape_html(&room_wxid)
                                )
                            } else {
                                format!(
                                    "<b>✅ 已退出微信群聊</b>\n\n群聊：<code>{}</code> (<code>{}</code>)\n\n<i>已清理本地群缓存并解除绑定，Telegram 历史消息未删除。</i>",
                                    escape_html(&title),
                                    escape_html(&room_wxid)
                                )
                            };
                            let _ = self
                                .tg
                                .deliver_rich_card_ref(
                                    m.chat.id,
                                    &done_html,
                                    None,
                                    None,
                                    Some(&card_ref),
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                        }
                    }
                    Err(e) => {
                        let alert = if en {
                            format!("Failed to leave group: {e}")
                        } else {
                            format!("退群失败：{e}")
                        };
                        let _ = self
                            .tg
                            .answer_callback_query(&cb.id, Some(&alert), true)
                            .await;
                        if let Some(m) = msg {
                            let card_ref = m.card_ref(Some(cb.from.id));
                            let compat = self.is_compat_mode(m.chat.id).await;
                            let err_html = if en {
                                format!(
                                    "<b>❌ Failed to Leave Group</b>\n\n{}",
                                    escape_html(&e.to_string())
                                )
                            } else {
                                format!(
                                    "<b>❌ 退出群聊失败</b>\n\n{}",
                                    escape_html(&e.to_string())
                                )
                            };
                            let _ = self
                                .tg
                                .deliver_rich_card_ref(
                                    m.chat.id,
                                    &err_html,
                                    None,
                                    None,
                                    Some(&card_ref),
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                            InlineButton::callback(
                                                if en {
                                                    "Back to Group Panel"
                                                } else {
                                                    "返回群管理"
                                                },
                                                "gm:cancel",
                                            ),
                                        ])),
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                        }
                    }
                }
                return;
            }
        }

        // 3d. Solitaire join (`sl:<token>` / legacy `sj:`) & custom join (`slc:<token>` / legacy `sjc:`)
        if let Some(tok) = data
            .strip_prefix("sl:")
            .or_else(|| data.strip_prefix("sj:"))
        {
            let en = self.is_en().await;
            let action = self.interactions.lock().await.callbacks.get(tok).cloned();
            if let Some(PendingCallbackAction::SolitaireJoin {
                to_wxid,
                new_msg_id,
                title,
            }) = action
            {
                let Some(wxid) = self.active_wxid().await else {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en { "WeChat is not logged in" } else { "微信未登录" }),
                            true,
                        )
                        .await;
                    return;
                };
                let Some(source) = msg else {
                    return;
                };
                if !self.bound_target(source, &to_wxid).await {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "This solitaire belongs to a different binding."
                            } else {
                                "接龙所属会话已改变，未参与"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let entry =
                    resolve_self_solitaire_entry(self.store.as_ref(), &wxid, &to_wxid).await;
                if entry.trim().is_empty() {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "Could not resolve your WeChat nickname; cancelled before sending."
                            } else {
                                "没取到你的微信昵称，已在发送前停下。"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                match self
                    .wx
                    .send_solitaire_join(&wxid, &to_wxid, &entry, &new_msg_id)
                    .await
                {
                    wechat_pad::SolitaireOutcome::Joined {
                        title: updated_title,
                        new_msg_id: updated_id,
                    } => {
                        if let Some(m) = msg {
                            if let Some(updated) = updated_title {
                                self.send_solitaire_update(
                                    m.chat.id,
                                    m.message_thread_id,
                                    &to_wxid,
                                    &updated,
                                    updated_id.as_deref().unwrap_or(&new_msg_id),
                                )
                                .await;
                            } else {
                                let joined_msg = if en {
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
                                };
                                let _ = self
                                    .tg
                                    .send_message(
                                        m.chat.id,
                                        &joined_msg,
                                        &SendOptions {
                                            topic_id: m.message_thread_id,
                                            ..Default::default()
                                        },
                                    )
                                    .await;
                            }
                        }
                    }
                    wechat_pad::SolitaireOutcome::Rejected { reason } => {
                        if let Some(m) = msg {
                            let rej_msg = if en {
                                format!("Rejected by WeChat: {}", escape_html(&reason))
                            } else {
                                format!("微信没有接受：{}", escape_html(&reason))
                            };
                            let _ = self
                                .tg
                                .send_message(
                                    m.chat.id,
                                    &rej_msg,
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        ..Default::default()
                                    },
                                )
                                .await;
                        }
                    }
                    wechat_pad::SolitaireOutcome::Unknown => {
                        if let Some(m) = msg {
                            let _ = self
                                .tg
                                .send_message(
                                    m.chat.id,
                                    if en {
                                        "No confirmation from WeChat. Please check in the WeChat client."
                                    } else {
                                        "没收到微信确认，请到微信看一眼。"
                                    },
                                    &SendOptions {
                                        topic_id: m.message_thread_id,
                                        ..Default::default()
                                    },
                                )
                                .await;
                        }
                    }
                }
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "This button has expired. Please tap the button on the solitaire message again."
                    } else {
                        "这个按钮过期了，请重新点接龙消息上的按钮。"
                    }),
                    true,
                )
                .await;
            return;
        }
        if let Some(tok) = data
            .strip_prefix("slc:")
            .or_else(|| data.strip_prefix("sjc:"))
        {
            let en = self.is_en().await;
            let action = self.interactions.lock().await.callbacks.get(tok).cloned();
            if let (
                Some(PendingCallbackAction::SolitaireJoin {
                    to_wxid,
                    new_msg_id,
                    title,
                }),
                Some(m),
            ) = (action, msg)
            {
                if !self.bound_target(m, &to_wxid).await {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en {
                                "This solitaire belongs to a different binding."
                            } else {
                                "接龙所属会话已改变，未参与"
                            }),
                            true,
                        )
                        .await;
                    return;
                }
                self.interactions.lock().await.set_pending_prompt(
                    (m.chat.id, m.message_thread_id),
                    PendingTextPrompt::SolitaireJoinCustom {
                        to_wxid,
                        new_msg_id,
                        title: title.clone(),
                    },
                );
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                let _ = self
                    .tg
                    .send_message(
                        m.chat.id,
                        if en {
                            "Send your solitaire entry to submit."
                        } else {
                            "请输入接龙内容，发送即提交。"
                        },
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_to_message_id: Some(m.message_id),
                            reply_markup: Some(prompt_cancel_markup(en)),
                            ..Default::default()
                        },
                    )
                    .await;
                return;
            }
            let _ = self
                .tg
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "This button has expired. Please tap the button on the solitaire message again."
                    } else {
                        "这个按钮过期了，请重新点接龙消息上的按钮。"
                    }),
                    true,
                )
                .await;
            return;
        }

        // 4. Group management prompts (`gm:at|refresh|rename|remark|nick|announce|quit|fremark:<room_wxid>`)
        if let Some(rest) = data.strip_prefix("gm:")
            && let Some((action, token)) = rest.split_once(':')
            && let Some(m) = msg
        {
            let Some(binding) = self.resolve_group_session(token, m).await else {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Group menu expired or binding changed. Please send /group again."
                        } else {
                            "群管理菜单已过期或绑定已变化，请重新发送 /group。"
                        }),
                        true,
                    )
                    .await;
                return;
            };
            if action == "cancel" {
                {
                    let mut inter = self.interactions.lock().await;
                    inter.command_prompts.remove(&(m.chat.id, m.message_thread_id));
                    inter.clear_pending_prompt(&(m.chat.id, m.message_thread_id));
                }
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Cancelled" } else { "已取消" }),
                        false,
                    )
                    .await;
                let card_ref = m.card_ref(Some(cb.from.id));
                self.show_group_panel_card_ref(
                    m.chat.id,
                    m.message_thread_id,
                    Some(&card_ref),
                    None,
                )
                .await;
                return;
            }
            if binding.is_room == (action == "fremark") {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "This operation is not supported in this chat"
                        } else {
                            "当前会话不支持此操作"
                        }),
                        true,
                    )
                    .await;
                return;
            }
            let room_wxid = binding.wxid.as_str();
            if action == "at" || action == "invite" {
                let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
                let edit_ref = (action == "invite").then(|| m.card_ref(Some(cb.from.id)));
                self.run_extra_with_ref(
                    m,
                    if action == "at" { "/at" } else { "/invite" },
                    "",
                    false,
                    edit_ref.as_ref(),
                )
                .await;
                return;
            }
            if action == "refresh" {
                let Some(account) = self.active_wxid().await else {
                    let en = self.is_en().await;
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en { "Please log in to WeChat first" } else { "请先登录微信" }),
                            true,
                        )
                        .await;
                    return;
                };
                let mut updated = false;
                if let Ok((_, rooms)) = self
                    .wx
                    .get_contact_details(&account, &[room_wxid.to_string()])
                    .await
                    && let Some(room) = rooms.iter().find(|r| r.chatroom_id == room_wxid)
                {
                    updated = self.store.upsert_room(room).await.is_ok();
                    if let Ok(Some(mut binding)) =
                        self.store.get_binding_by_tg(m.chat.id, m.message_thread_id).await
                    {
                        let formatted = self
                            .group_title(true, &room.name, &room.remark, &room.chatroom_id)
                            .await;
                        if !formatted.trim().is_empty() && binding.title != formatted {
                            binding.title = formatted;
                            binding.updated_at = Utc::now().timestamp();
                            let _ = self.store.update_binding(&binding).await;
                        }
                    }
                }
                let member_count = if let Ok((members, _)) = self
                    .wx
                    .get_chatroom_members_with_avatars(&account, room_wxid)
                    .await
                {
                    let cnt = members.len();
                    if self.store.upsert_room_members(&members).await.is_ok() {
                        Some(cnt)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let status = if let Some(cnt) = member_count {
                    if en {
                        format!("<i>Synced latest group info from WeChat ({cnt} members)</i>")
                    } else {
                        format!("<i>已从微信同步最新群信息（群成员 {cnt} 人）</i>")
                    }
                } else if updated {
                    if en {
                        "<i>Group info refreshed</i>"
                    } else {
                        "<i>已刷新群信息</i>"
                    }
                    .to_string()
                } else if en {
                    "<i>Some group info could not be refreshed; cached data may still be shown.</i>"
                        .to_string()
                } else {
                    "<i>部分群信息未能刷新，可能仍显示缓存。</i>".to_string()
                };
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Refreshed" } else { "已刷新" }),
                        false,
                    )
                    .await;
                self.show_group_panel_card(
                    m.chat.id,
                    m.message_thread_id,
                    Some(m.message_id),
                    Some(&status),
                )
                .await;
                return;
            }
            if action == "quit" {
                let title = self
                    .store
                    .get_room(room_wxid)
                    .await
                    .ok()
                    .flatten()
                    .map(|r| r.display_name().to_string())
                    .unwrap_or_else(|| room_wxid.to_string());
                let qg_token = self.interactions.lock().await.register_callback(
                    PendingCallbackAction::QuitGroupConfirm {
                        room_wxid: room_wxid.into(),
                        title: title.clone(),
                    },
                );
                let kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback(
                        if en {
                            "⚠️ Confirm Quit Group"
                        } else {
                            "⚠️ 确认退出群聊"
                        },
                        format!("qg:{qg_token}"),
                    )
                    .with_style("danger"),
                    InlineButton::callback(
                        if en {
                            "❌ Cancel & Back"
                        } else {
                            "❌ 取消并返回"
                        },
                        format!("gm:cancel:{token}"),
                    ),
                ]);
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Please confirm leaving the group"
                        } else {
                            "请再次确认退出群聊"
                        }),
                        false,
                    )
                    .await;
                let confirm_html = if en {
                    format!(
                        "<b>⚠️ Confirm leaving WeChat group?</b>\n\nTarget group: <b>{}</b>\nWeChat group ID: <code>{}</code>\n\n<i>After leaving, you will no longer receive messages from this group and this cannot be undone. The local binding will be removed, while existing Telegram history will remain.</i>",
                        escape_html(&title),
                        escape_html(room_wxid)
                    )
                } else {
                    format!(
                        "<b>⚠️ 确认退出微信群聊？</b>\n\n目标群聊：<b>{}</b>\n微信群 ID：<code>{}</code>\n\n<i>退出后将无法再接收该群消息且不可撤销；本地绑定关系会同步解除，Telegram 已有历史记录不会被删除。</i>",
                        escape_html(&title),
                        escape_html(room_wxid)
                    )
                };
                let card_ref = m.card_ref(Some(cb.from.id));
                let compat =
                    self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
                let _ = self
                    .tg
                    .deliver_rich_card_ref(
                        m.chat.id,
                        &confirm_html,
                        None,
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
                return;
            }
            let Some(account) = self.active_wxid().await else {
                let en = self.is_en().await;
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en { "Please log in to WeChat first" } else { "请先登录微信" }),
                        true,
                    )
                    .await;
                return;
            };
            if matches!(action, "rename" | "announce") {
                let live_meta = self.wx.get_chatroom_meta(&account, room_wxid).await.ok();
                if let Some(ref meta) = live_meta
                    && !meta.owner_wxid.trim().is_empty()
                {
                    let _ = self
                        .store
                        .set_kv(&format!("room-owner:{room_wxid}"), meta.owner_wxid.trim())
                        .await;
                }
                let cached_owner = self
                    .store
                    .get_kv(&format!("room-owner:{room_wxid}"))
                    .await
                    .ok()
                    .flatten();
                let live_owner_known = live_meta
                    .as_ref()
                    .is_some_and(|meta| !meta.owner_wxid.trim().is_empty());
                let is_admin = live_meta
                    .as_ref()
                    .is_some_and(|meta| meta.is_admin || meta.owner_wxid == account)
                    || (!live_owner_known
                        && cached_owner.as_deref() == Some(account.as_str()));
                if !is_admin {
                    let alert = if action == "rename" {
                        if en {
                            "Permission denied: only group owner or admins can rename the group"
                        } else {
                            "权限不足：仅群主或群管理员可以修改群名称"
                        }
                    } else if en {
                        "Permission denied: only group owner or admins can edit the announcement"
                    } else {
                        "权限不足：仅群主或群管理员可以修改群公告"
                    };
                    let _ = self
                        .tg
                        .answer_callback_query(&cb.id, Some(alert), true)
                        .await;
                    return;
                }
            }
            let (command, prompt_title, prompt_body) = match action {
                "remark" => (
                    "/remark",
                    if en {
                        "✏️ Edit Group Remark"
                    } else {
                        "✏️ 修改群备注"
                    },
                    if en {
                        "Send the new group remark (send <code>-</code> to clear; visible only to you)."
                    } else {
                        "请直接发送新的群备注（发送 <code>-</code> 清空，仅自己可见）。"
                    },
                ),
                "fremark" => (
                    "/remark",
                    if en {
                        "✏️ Edit Friend Remark"
                    } else {
                        "✏️ 修改好友备注"
                    },
                    if en {
                        "Send the new friend remark (send <code>-</code> to clear)."
                    } else {
                        "请直接发送新的好友备注（发送 <code>-</code> 清空备注）。"
                    },
                ),
                "nick" => (
                    "/nick",
                    if en {
                        "🪪 Edit My Group Nickname"
                    } else {
                        "🪪 修改我的群昵称"
                    },
                    if en {
                        "Send your new nickname in this group (send <code>-</code> to clear)."
                    } else {
                        "请直接发送你在本群内的新昵称（发送 <code>-</code> 清空自定义昵称）。"
                    },
                ),
                "rename" => (
                    "/rename",
                    if en {
                        "🏷 Edit Group Name"
                    } else {
                        "🏷 修改群实际名称"
                    },
                    if en {
                        "Send the new WeChat group name (group owner/admins only)."
                    } else {
                        "请直接发送新的微信群实际名称（仅群主/管理员可操作）。"
                    },
                ),
                "announce" => (
                    "/announce",
                    if en {
                        "📢 Edit Group Announcement"
                    } else {
                        "📢 修改群公告"
                    },
                    if en {
                        "Send the new group announcement (send <code>-</code> to clear; group owner/admins only)."
                    } else {
                        "请直接发送新的群公告内容（发送 <code>-</code> 清空，仅群主/管理员可操作）。"
                    },
                ),
                _ => {
                    let _ = self
                        .tg
                        .answer_callback_query(
                            &cb.id,
                            Some(if en { "Unknown action" } else { "未知操作" }),
                            true,
                        )
                        .await;
                    return;
                }
            };
            let card_ref = m.card_ref(Some(cb.from.id));
            let target_label = if !binding.title.trim().is_empty() {
                binding.title.trim().to_string()
            } else {
                room_wxid.to_string()
            };
            let scope = (m.chat.id, m.message_thread_id);
            {
                let mut state = self.interactions.lock().await;
                state.clear_pending_prompt(&scope);
                state.pending_mentions.remove(&scope);
                state.command_prompts.insert(
                    scope,
                    crate::commands::extra::CommandPrompt {
                        command: command.into(),
                        subject: None,
                        account,
                        binding: Some(binding.wxid.clone()),
                        created: std::time::Instant::now(),
                        panel_ref: Some(card_ref.clone()),
                    },
                );
            }
            let prompt_html = if en {
                format!(
                    "<b>{prompt_title}</b>\n\n{prompt_body}\n\n<i>Target {}: {}</i>",
                    if binding.is_room { "group" } else { "friend" },
                    escape_html(&target_label)
                )
            } else {
                format!(
                    "<b>{prompt_title}</b>\n\n{prompt_body}\n\n<i>目标{}：{}</i>",
                    if binding.is_room { "群" } else { "好友" },
                    escape_html(&target_label)
                )
            };
            let kb = InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(
                    if en {
                        "❌ Cancel & Back"
                    } else {
                        "❌ 取消并返回"
                    },
                    format!("gm:cancel:{token}"),
                )
                .with_style("danger"),
            ]);
            let compat =
                self.compatible_display(m.chat.id).await || !self.cfg.rich_messages_enabled;
            let _ = self
                .tg
                .deliver_rich_card_ref(
                    m.chat.id,
                    &prompt_html,
                    None,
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
                .answer_callback_query(
                    &cb.id,
                    Some(if en {
                        "Send the new content in the input box"
                    } else {
                        "请在输入框发送新内容"
                    }),
                    false,
                )
                .await;
            return;
        }

        if let Some(rest) = data.strip_prefix("op:") {
            Box::pin(self.handle_card(&cb, rest)).await;
            return;
        }
        if let Some(tok) = data.strip_prefix("atx:") {
            if self
                .interactions
                .lock()
                .await
                .callbacks
                .remove(tok)
                .is_none()
            {
                let _ = self
                    .tg
                    .answer_callback_query(
                        &cb.id,
                        Some(if en {
                            "Original action has expired."
                        } else {
                            "原操作已失效。"
                        }),
                        false,
                    )
                    .await;
                return;
            }
            if let Some(m) = msg {
                let _ = self.tg.dismiss_rich_card(m, Some(cb.from.id), None).await;
            }
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(if en { "Cancelled" } else { "已取消" }), false)
                .await;
            return;
        }

        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
    }

}

/// Filters out inline buttons whose `callback_data` starts with `prefix`, preserving all other buttons.
pub(super) fn remaining_markup_without_prefix(
    raw: Option<&serde_json::Value>,
    prefix: &str,
) -> InlineKeyboardMarkup {
    remaining_markup_without_prefixes(raw, &[prefix])
}

/// Filters out inline buttons whose `callback_data` starts with any prefix in `prefixes`,
/// preserving all unrelated buttons.
pub(super) fn remaining_markup_without_prefixes(
    raw: Option<&serde_json::Value>,
    prefixes: &[&str],
) -> InlineKeyboardMarkup {
    let mut rows = Vec::new();
    let Some(kb) = raw.and_then(|v| v.get("inline_keyboard")).and_then(|v| v.as_array()) else {
        return InlineKeyboardMarkup { rows };
    };
    for row in kb {
        let Some(btns) = row.as_array() else {
            continue;
        };
        let mut kept = Vec::new();
        for btn in btns {
            let cb = btn.get("callback_data").and_then(|v| v.as_str());
            if cb.is_some_and(|c| prefixes.iter().any(|p| c.starts_with(p))) {
                continue;
            }
            let Some(text) = btn.get("text").and_then(|v| v.as_str()) else {
                continue;
            };
            let style = btn.get("style").and_then(|v| v.as_str());
            let parsed = if let Some(c) = cb {
                let b = InlineButton::callback(text, c);
                if let Some(s) = style {
                    b.with_style(s)
                } else {
                    b
                }
            } else if let Some(u) = btn.get("url").and_then(|v| v.as_str()) {
                let b = InlineButton::url(text, u);
                if let Some(s) = style {
                    b.with_style(s)
                } else {
                    b
                }
            } else if let Some(ct) = btn
                .get("copy_text")
                .and_then(|v| v.get("text"))
                .and_then(|v| v.as_str())
            {
                let b = InlineButton::copy_text(text, ct);
                if let Some(s) = style {
                    b.with_style(s)
                } else {
                    b
                }
            } else {
                continue;
            };
            kept.push(parsed);
        }
        if !kept.is_empty() {
            rows.push(kept);
        }
    }
    InlineKeyboardMarkup { rows }
}

fn rebuild_voice_caption_html(
    caption: Option<&str>,
    entities: Option<&[telegram::TgMessageEntity]>,
) -> String {
    let raw = caption.unwrap_or("").trim();
    if raw.is_empty() {
        return String::new();
    }
    if let Some(ent) = entities
        .unwrap_or(&[])
        .iter()
        .find(|e| e.kind == "text_link" && e.offset == 0 && e.length > 0 && e.url.is_some())
        && let Some(url) = ent.url.as_deref()
    {
        let mut utf16 = 0usize;
        let mut split_byte = None;
        for (idx, ch) in raw.char_indices() {
            if utf16 == ent.length {
                split_byte = Some(idx);
                break;
            }
            utf16 += ch.len_utf16();
            if utf16 == ent.length {
                split_byte = Some(idx + ch.len_utf8());
                break;
            }
        }
        if let Some(cut) = split_byte {
            let head = &raw[..cut];
            let tail = &raw[cut..];
            return format!(
                "<a href=\"{}\">{}</a>{}",
                escape_html(url),
                escape_html(head),
                escape_html(tail)
            );
        }
    }
    escape_html(raw)
}

async fn load_cached_voice_audio(attachment_id: Option<&str>) -> Option<(Vec<u8>, &'static str)> {
    let att_id = attachment_id?.trim();
    if att_id.len() != 36
        || !att_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'-')
        || uuid::Uuid::parse_str(att_id).is_err()
    {
        return None;
    }
    let storage_root = std::env::var("STORAGE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("storage"));
    let path = storage_root.join("webui-media").join(att_id);
    let bytes = tokio::fs::read(&path).await.ok()?;
    if bytes.is_empty() {
        return None;
    }
    let fmt = if bytes.starts_with(b"OggS") {
        "ogg-opus"
    } else if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
    {
        "mp3"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        "wav"
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        "m4a"
    } else {
        "ogg-opus"
    };
    Some((bytes, fmt))
}

struct WechatFileDownloadJob {
    chat_id: i64,
    msg_id: i64,
    topic_id: Option<i64>,
    is_media_card: bool,
    is_visual_media: bool,
    skip_initial_edit: bool,
    en: bool,
    wxid: String,
    tok: String,
    conversation: String,
    raw_msg_id: i64,
    new_msg_id: String,
    title: String,
    attach_id: String,
    total_len: u64,
    aes_key: String,
    cdn_url: String,
    tp_url: String,
    tp_auth_key: String,
    xml: String,
    prefix_html: String,
}

impl Bridge {
    async fn resolve_wechat_file_download_action(
        &self,
        tok: &str,
        en: bool,
    ) -> Option<PendingCallbackAction> {
        if let Some(row_str) = tok.strip_prefix("row:")
            && let Ok(row_id) = row_str.parse::<i64>()
            && let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
        {
            let src_val = row
                .source
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
            let raw_xml = bridge_webui::extract_source_xml(row.source.as_deref()).unwrap_or_default();
            let parsed = bridge_core::parse_app_msg(&raw_xml).unwrap_or_default();
            let raw_msg_id = src_val
                .as_ref()
                .and_then(|v| v.get("MsgId"))
                .and_then(|v| {
                    v.as_str()
                        .and_then(|s| s.parse::<i64>().ok())
                        .or_else(|| v.as_i64())
                })
                .unwrap_or(0);
            let new_msg_id = row
                .remote_id
                .clone()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    src_val
                        .as_ref()
                        .and_then(|v| v.get("NewMsgId").and_then(|s| s.as_str()))
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let title = if !parsed.title.trim().is_empty() {
                parsed.title.trim().to_string()
            } else if !row.body.trim().is_empty() {
                row.body.trim().to_string()
            } else if en {
                "Untitled file".to_string()
            } else {
                "未命名文件".to_string()
            };
            let is_room = row.wxid.ends_with("@chatroom") || row.wxid.ends_with("@im.chatroom");
            let self_wxid = self.active_wxid().await.unwrap_or_default();
            let is_official = self
                .is_official_account(&self_wxid, &row.wxid, is_room)
                .await
                == Some(true);
            let is_self = row.direction == "outgoing";
            let sender_name = row.sender_name.as_deref().unwrap_or("").trim();
            let sender_id = row.sender_id.as_deref().unwrap_or(&row.wxid);
            let topic_title = self
                .store
                .get_binding_by_wxid(&row.wxid)
                .await
                .ok()
                .flatten()
                .map(|b| b.title)
                .unwrap_or_default();
            let prefix_html = self
                .sender_label_with_meta(
                    is_room,
                    is_official,
                    is_self,
                    sender_name,
                    &topic_title,
                    sender_id,
                )
                .await
                .prefix;
            Some(PendingCallbackAction::FileDownload {
                conversation: row.wxid,
                raw_msg_id,
                new_msg_id,
                title,
                attach_id: parsed.attach_id,
                total_len: parsed.total_len,
                aes_key: parsed.aes_key,
                cdn_url: parsed.cdn_attach_url,
                tp_url: parsed.tp_url,
                tp_auth_key: parsed.tp_auth_key,
                xml: raw_xml,
                prefix_html,
            })
        } else {
            self.interactions.lock().await.callbacks.get(tok).cloned()
        }
    }

    pub(super) async fn trigger_auto_wechat_file_download(
        self: &Arc<Self>,
        chat_id: i64,
        msg_id: i64,
        topic_id: Option<i64>,
        tok: String,
        prefix_html_override: Option<String>,
    ) {
        let en = self.is_en().await;
        let wxid_opt = self.active_wxid().await;
        let action_opt = self.resolve_wechat_file_download_action(&tok, en).await;
        if let (
            Some(wxid),
            Some(PendingCallbackAction::FileDownload {
                conversation,
                raw_msg_id,
                new_msg_id,
                title,
                attach_id,
                total_len,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                xml,
                mut prefix_html,
            }),
        ) = (wxid_opt, action_opt)
        {
            if let Some(override_prefix) = prefix_html_override.filter(|s| !s.is_empty()) {
                prefix_html = override_prefix;
            }
            self.spawn_wechat_file_download(WechatFileDownloadJob {
                chat_id,
                msg_id,
                topic_id,
                is_media_card: true,
                is_visual_media: false,
                skip_initial_edit: true,
                en,
                wxid,
                tok,
                conversation,
                raw_msg_id,
                new_msg_id,
                title,
                attach_id,
                total_len,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                xml,
                prefix_html,
            });
            return;
        }
        // If WeChat is offline or the record disappeared before auto-download started,
        // swap the spinner button back to a manual download button so the card is never stuck.
        let fallback_kb = InlineKeyboardMarkup::single_row(vec![
            InlineButton::callback(
                if en {
                    "📥 Download File"
                } else {
                    "📥 下载文件"
                },
                format!("wfd:{tok}"),
            )
            .with_style("primary"),
        ]);
        let _ = self
            .tg
            .edit_message_reply_markup(chat_id, msg_id, Some(&fallback_kb))
            .await;
    }

    fn spawn_wechat_file_download(self: &Arc<Self>, job: WechatFileDownloadJob) {
        let service = self.clone();
        tokio::spawn(async move {
            use crate::transfer_progress::{
                CountingReader, CountingWriter, ProgressPollerGuard, TransferProgressTracker,
                build_transfer_progress_html, calc_percent,
            };
            use std::sync::atomic::{AtomicU64, Ordering};

            let WechatFileDownloadJob {
                chat_id,
                msg_id,
                topic_id,
                is_media_card,
                is_visual_media,
                skip_initial_edit,
                en,
                wxid,
                tok: tok_owned,
                conversation,
                raw_msg_id,
                new_msg_id,
                title,
                attach_id,
                total_len,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                xml,
                prefix_html,
            } = job;

            let size_label = if en { "Size: " } else { "大小：" };
            let dl_stage_label = if en {
                "Downloading from WeChat..."
            } else {
                "正在从微信下载…"
            };
            let ul_stage_label = if en {
                "Uploading to Telegram..."
            } else {
                "正在上传到 Telegram…"
            };
            let file_name = if title.trim().is_empty() {
                format!("{new_msg_id}.bin")
            } else {
                title.clone()
            };
            let size_str = format_byte_size(total_len);
            let card_header_html = if prefix_html.is_empty() {
                format!(
                    "{}<b>{}</b>\n{size_label}<code>{}</code>\n",
                    telegram::bot_ui_prefix("📄 "),
                    escape_html(&file_name),
                    escape_html(&size_str),
                )
            } else {
                format!(
                    "{prefix_html}\n{}<b>{}</b>\n{size_label}<code>{}</code>\n",
                    telegram::bot_ui_prefix("📄 "),
                    escape_html(&file_name),
                    escape_html(&size_str),
                )
            };
            let tracker = TransferProgressTracker::new_existing_with_pos(
                service.tg.clone(),
                chat_id,
                msg_id,
                is_media_card,
                is_visual_media,
                true,
                "wx-to-tg-file",
            );
            if !skip_initial_edit {
                let init_kb = InlineKeyboardMarkup::single_row(vec![InlineButton::callback(
                    if total_len > 0 {
                        if en {
                            "⏳ Downloading 0%"
                        } else {
                            "⏳ 下载中 0%"
                        }
                    } else if en {
                        "⏳ Downloading..."
                    } else {
                        "⏳ 正在下载…"
                    },
                    "noop",
                )]);
                tracker.update(
                    "wx-download",
                    (total_len > 0).then_some(0),
                    build_transfer_progress_html(
                        Some(&card_header_html),
                        dl_stage_label,
                        (total_len > 0).then_some(0),
                        0,
                        (total_len > 0).then_some(total_len),
                        None,
                    ),
                    Some(init_kb),
                    true,
                );
            }
            let cap = (!prefix_html.is_empty()).then_some(prefix_html.as_str());
            let edit_opts = SendOptions {
                raw_wechat_content: true,
                ..Default::default()
            };
            // Last-resort send options if in-place editMessageMedia is unavailable (e.g. legacy text card).
            let send_opts = SendOptions {
                topic_id,
                reply_to_message_id: None,
                raw_wechat_content: true,
                ..Default::default()
            };
            let mut fail_reason = String::new();
            let mut replaced_in_place = false;
            let delivered_mid: Option<i64> = if total_len > BOT_API_UPLOAD_SAFE_BYTES as u64 {
                if let Some(bot_mtp) = &service.bot_mtproto
                    && total_len <= 2 * 1024 * 1024 * 1024
                    && let Ok(path) = spool_path(&uuid::Uuid::new_v4().to_string())
                {
                    let _ = tokio::fs::create_dir_all(path.parent().unwrap()).await;
                    let dl_bytes = Arc::new(AtomicU64::new(0));
                    let header_dl = card_header_html.clone();
                    let dl_poller = ProgressPollerGuard::spawn(
                        tracker.clone(),
                        Arc::clone(&dl_bytes),
                        Duration::from_millis(500),
                        move |done| {
                            if done == 0 {
                                return None;
                            }
                            let pct = calc_percent(done, total_len);
                            let html = build_transfer_progress_html(
                                Some(&header_dl),
                                dl_stage_label,
                                Some(pct),
                                done,
                                Some(total_len),
                                None,
                            );
                            let kb = InlineKeyboardMarkup::single_row(vec![
                                InlineButton::callback(
                                    if en {
                                        format!("⏳ Downloading {pct}%")
                                    } else {
                                        format!("⏳ 下载中 {pct}%")
                                    },
                                    "noop",
                                ),
                            ]);
                            Some(("wx-download", Some(pct), html, Some(kb)))
                        },
                    );
                    let mut streamed = false;
                    if !tp_url.is_empty() && !tp_auth_key.is_empty() {
                        dl_bytes.store(0, Ordering::Relaxed);
                        match service
                            .wx
                            .download_tp_media_to_file_with_progress(
                                &tp_url,
                                &tp_auth_key,
                                &aes_key,
                                false,
                                &path,
                                Some(Arc::clone(&dl_bytes)),
                            )
                            .await
                        {
                            Ok(n) if n > 0 => streamed = true,
                            Err(e) => fail_reason = e.to_string(),
                            _ => {}
                        }
                    }
                    if !streamed && !xml.trim().is_empty() {
                        dl_bytes.store(0, Ordering::Relaxed);
                        match service
                            .wx
                            .download_file_message_to_file_with_progress(
                                &wxid,
                                &conversation,
                                raw_msg_id,
                                &new_msg_id,
                                &xml,
                                &path,
                                Some(Arc::clone(&dl_bytes)),
                            )
                            .await
                        {
                            Ok(n) if n > 0 => streamed = true,
                            Err(e) => fail_reason = e.to_string(),
                            _ => {}
                        }
                    }
                    if !streamed {
                        dl_bytes.store(0, Ordering::Relaxed);
                        let _ = tokio::fs::remove_file(&path).await;
                        if let Ok(f) = tokio::fs::File::create_new(&path).await {
                            let mut counting_f = CountingWriter::new(f, Arc::clone(&dl_bytes));
                            let parsed_app = bridge_core::parse_app_msg(&xml);
                            let app_id = parsed_app
                                .as_ref()
                                .map(|a| a.app_id.as_str())
                                .unwrap_or("");
                            let effective_msg_id = if new_msg_id.is_empty() || new_msg_id == "0" {
                                parsed_app
                                    .as_ref()
                                    .map(|a| a.overwrite_new_msg_id.as_str())
                                    .unwrap_or("")
                            } else {
                                new_msg_id.as_str()
                            };
                            match service
                                .wx
                                .stream_attachment_with_appid(
                                    &wxid,
                                    app_id,
                                    &conversation,
                                    effective_msg_id,
                                    &attach_id,
                                    total_len,
                                    &mut counting_f,
                                )
                                .await
                            {
                                Ok(_) => streamed = true,
                                Err(e) => fail_reason = e.to_string(),
                            }
                        }
                    }
                    dl_poller.stop().await;
                    let sent_id = if streamed
                        && let Ok(f) = tokio::fs::File::open(&path).await
                        && let Ok(meta) = f.metadata().await
                        && meta.len() > 0
                    {
                        let upload_total = meta.len();
                        let uploading_kb = InlineKeyboardMarkup::single_row(vec![
                            InlineButton::callback(
                                if en {
                                    "⏳ Uploading 0%"
                                } else {
                                    "⏳ 上传中 0%"
                                },
                                "noop",
                            ),
                        ]);
                        tracker.update(
                            "tg-upload",
                            Some(0),
                            build_transfer_progress_html(
                                Some(&card_header_html),
                                ul_stage_label,
                                Some(0),
                                0,
                                Some(upload_total),
                                None,
                            ),
                            Some(uploading_kb),
                            false,
                        );
                        let ul_bytes = Arc::new(AtomicU64::new(0));
                        let header_ul = card_header_html.clone();
                        let ul_poller = ProgressPollerGuard::spawn(
                            tracker.clone(),
                            Arc::clone(&ul_bytes),
                            Duration::from_millis(500),
                            move |done| {
                                if done >= upload_total {
                                    return None;
                                }
                                let pct = calc_percent(done, upload_total);
                                let html = build_transfer_progress_html(
                                    Some(&header_ul),
                                    ul_stage_label,
                                    Some(pct),
                                    done,
                                    Some(upload_total),
                                    None,
                                );
                                let kb = InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        if en {
                                            format!("⏳ Uploading {pct}%")
                                        } else {
                                            format!("⏳ 上传中 {pct}%")
                                        },
                                        "noop",
                                    ),
                                ]);
                                Some(("tg-upload", Some(pct), html, Some(kb)))
                            },
                        );
                        let edited_ok = if is_media_card {
                            match bot_mtp
                                .edit_large_stream_checked(
                                    chat_id,
                                    msg_id as i32,
                                    &file_name,
                                    CountingReader::new(f, Arc::clone(&ul_bytes)),
                                    upload_total as usize,
                                    cap,
                                    None,
                                    false,
                                    false,
                                    None,
                                    None,
                                    None,
                                    None,
                                )
                                .await
                            {
                                Ok(_) => {
                                    replaced_in_place = true;
                                    true
                                }
                                Err(e) => {
                                    warn!(%e, chat_id, msg_id, "in-place MTProto file edit failed; falling back to send");
                                    fail_reason = e.to_string();
                                    false
                                }
                            }
                        } else {
                            false
                        };
                        if edited_ok {
                            ul_poller.stop().await;
                            tracker.stop_without_delete().await;
                            let _ = service
                                .tg
                                .edit_message_reply_markup(chat_id, msg_id, None)
                                .await;
                            Some(msg_id)
                        } else if let Ok(f2) = tokio::fs::File::open(&path).await {
                            ul_bytes.store(0, Ordering::Relaxed);
                            let upload_res = bot_mtp
                                .send_large_stream(
                                    chat_id,
                                    topic_id.map(|v| v as i32),
                                    None,
                                    &file_name,
                                    CountingReader::new(f2, ul_bytes),
                                    upload_total as usize,
                                    cap,
                                    false,
                                )
                                .await;
                            ul_poller.stop().await;
                            match upload_res {
                                Ok(id) => Some(i64::from(id)),
                                Err(e) => {
                                    fail_reason = e.to_string();
                                    None
                                }
                            }
                        } else {
                            ul_poller.stop().await;
                            None
                        }
                    } else {
                        None
                    };
                    let _ = tokio::fs::remove_file(&path).await;
                    sent_id
                } else {
                    fail_reason = if total_len > 2 * 1024 * 1024 * 1024 {
                        if en {
                            "File exceeds the 2 GiB limit"
                        } else {
                            "文件超过 2 GiB 上限"
                        }
                        .into()
                    } else if en {
                        "Files over 45 MiB require Bot MTProto to upload".into()
                    } else {
                        "超过 45 MiB 需启用 Bot MTProto 才能上传".into()
                    };
                    None
                }
            } else {
                let mut downloaded: Result<Vec<u8>> = Err(anyhow::anyhow!("not downloaded"));
                // Stream files >= 512 KiB to disk so download progress bar updates live.
                if total_len >= 512 * 1024
                    && let Ok(tmp_path) = spool_path(&uuid::Uuid::new_v4().to_string())
                {
                    let _ = tokio::fs::create_dir_all(tmp_path.parent().unwrap()).await;
                    let dl_bytes = Arc::new(AtomicU64::new(0));
                    let header_dl = card_header_html.clone();
                    let dl_poller = ProgressPollerGuard::spawn(
                        tracker.clone(),
                        Arc::clone(&dl_bytes),
                        Duration::from_millis(500),
                        move |done| {
                            if done == 0 {
                                return None;
                            }
                            let pct = calc_percent(done, total_len);
                            let html = build_transfer_progress_html(
                                Some(&header_dl),
                                dl_stage_label,
                                Some(pct),
                                done,
                                Some(total_len),
                                None,
                            );
                            let kb = InlineKeyboardMarkup::single_row(vec![
                                InlineButton::callback(
                                    if en {
                                        format!("⏳ Downloading {pct}%")
                                    } else {
                                        format!("⏳ 下载中 {pct}%")
                                    },
                                    "noop",
                                ),
                            ]);
                            Some(("wx-download", Some(pct), html, Some(kb)))
                        },
                    );
                    let mut streamed = false;
                    if !tp_url.is_empty() && !tp_auth_key.is_empty() {
                        dl_bytes.store(0, Ordering::Relaxed);
                        if let Ok(n) = service
                            .wx
                            .download_tp_media_to_file_with_progress(
                                &tp_url,
                                &tp_auth_key,
                                &aes_key,
                                false,
                                &tmp_path,
                                Some(Arc::clone(&dl_bytes)),
                            )
                            .await
                            && n > 0
                        {
                            streamed = true;
                        }
                    }
                    if !streamed && !xml.trim().is_empty() {
                        dl_bytes.store(0, Ordering::Relaxed);
                        if let Ok(n) = service
                            .wx
                            .download_file_message_to_file_with_progress(
                                &wxid,
                                &conversation,
                                raw_msg_id,
                                &new_msg_id,
                                &xml,
                                &tmp_path,
                                Some(Arc::clone(&dl_bytes)),
                            )
                            .await
                            && n > 0
                        {
                            streamed = true;
                        }
                    }
                    dl_poller.stop().await;
                    if streamed
                        && let Ok(b) = tokio::fs::read(&tmp_path).await
                        && !b.is_empty()
                    {
                        downloaded = Ok(b);
                    }
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                }
                if downloaded.is_err() && !tp_url.is_empty() && !tp_auth_key.is_empty() {
                    downloaded = service
                        .wx
                        .download_tp_media(&tp_url, &tp_auth_key, &aes_key, false)
                        .await;
                }
                if downloaded.is_err() {
                    downloaded = service
                        .wx
                        .download_file_v6(
                            &wxid,
                            &conversation,
                            raw_msg_id,
                            &new_msg_id,
                            &xml,
                            &attach_id,
                            total_len,
                        )
                        .await;
                }
                if downloaded.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                    downloaded = service
                        .wx
                        .cdn_download_media(&wxid, 8, &aes_key, &cdn_url, total_len, "")
                        .await;
                }
                if downloaded.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                    downloaded = service
                        .wx
                        .cdn_download_media(&wxid, 5, &aes_key, &cdn_url, total_len, "")
                        .await;
                }
                match downloaded {
                    Ok(bytes) if !bytes.is_empty() => {
                        if let Ok(Some(row)) = service
                            .store
                            .get_inbox_by_remote(&conversation, &new_msg_id)
                            .await
                        {
                            service.attach_media_to_inbox(Some(row.id), &bytes).await;
                        }
                        let upload_total = bytes.len() as u64;
                        // Route >45 MiB files through Bot MTProto even when XML `totallen == 0` (`v6` parity).
                        if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES {
                            if let Some(bot_mtp) = &service.bot_mtproto {
                                let uploading_kb = InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        if en {
                                            "⏳ Uploading 0%"
                                        } else {
                                            "⏳ 上传中 0%"
                                        },
                                        "noop",
                                    ),
                                ]);
                                tracker.update(
                                    "tg-upload",
                                    Some(0),
                                    build_transfer_progress_html(
                                        Some(&card_header_html),
                                        ul_stage_label,
                                        Some(0),
                                        0,
                                        Some(upload_total),
                                        None,
                                    ),
                                    Some(uploading_kb),
                                    false,
                                );
                                let ul_bytes = Arc::new(AtomicU64::new(0));
                                let header_ul = card_header_html.clone();
                                let ul_poller = ProgressPollerGuard::spawn(
                                    tracker.clone(),
                                    Arc::clone(&ul_bytes),
                                    Duration::from_millis(500),
                                    move |done| {
                                        if done >= upload_total {
                                            return None;
                                        }
                                        let pct = calc_percent(done, upload_total);
                                        let html = build_transfer_progress_html(
                                            Some(&header_ul),
                                            ul_stage_label,
                                            Some(pct),
                                            done,
                                            Some(upload_total),
                                            None,
                                        );
                                        let kb = InlineKeyboardMarkup::single_row(vec![
                                            InlineButton::callback(
                                                if en {
                                                    format!("⏳ Uploading {pct}%")
                                                } else {
                                                    format!("⏳ 上传中 {pct}%")
                                                },
                                                "noop",
                                            ),
                                        ]);
                                        Some(("tg-upload", Some(pct), html, Some(kb)))
                                    },
                                );
                                let edited_ok = if is_media_card {
                                    match bot_mtp
                                        .edit_large_stream_checked(
                                            chat_id,
                                            msg_id as i32,
                                            &file_name,
                                            CountingReader::new(
                                                std::io::Cursor::new(bytes.clone()),
                                                Arc::clone(&ul_bytes),
                                            ),
                                            upload_total as usize,
                                            cap,
                                            None,
                                            false,
                                            false,
                                            None,
                                            None,
                                            None,
                                            None,
                                        )
                                        .await
                                    {
                                        Ok(_) => {
                                            replaced_in_place = true;
                                            true
                                        }
                                        Err(e) => {
                                            warn!(%e, chat_id, msg_id, "in-place MTProto file edit failed; falling back to send");
                                            fail_reason = e.to_string();
                                            false
                                        }
                                    }
                                } else {
                                    false
                                };
                                if edited_ok {
                                    ul_poller.stop().await;
                                    tracker.stop_without_delete().await;
                                    let _ = service
                                        .tg
                                        .edit_message_reply_markup(chat_id, msg_id, None)
                                        .await;
                                    Some(msg_id)
                                } else {
                                    ul_bytes.store(0, Ordering::Relaxed);
                                    let upload_res = bot_mtp
                                        .send_large_stream(
                                            chat_id,
                                            topic_id.map(|v| v as i32),
                                            None,
                                            &file_name,
                                            CountingReader::new(
                                                std::io::Cursor::new(bytes),
                                                ul_bytes,
                                            ),
                                            upload_total as usize,
                                            cap,
                                            false,
                                        )
                                        .await;
                                    ul_poller.stop().await;
                                    match upload_res {
                                        Ok(id) => Some(i64::from(id)),
                                        Err(e) => {
                                            fail_reason = e.to_string();
                                            None
                                        }
                                    }
                                }
                            } else {
                                fail_reason = if en {
                                    "Files over 45 MiB require Bot MTProto to upload"
                                } else {
                                    "超过 45 MiB 需启用 Bot MTProto 才能上传"
                                }
                                .into();
                                None
                            }
                        } else {
                            if upload_total >= 1024 * 1024 || !skip_initial_edit {
                                let uploading_kb = InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        if en {
                                            "⏳ Uploading to Telegram..."
                                        } else {
                                            "⏳ 正在上传到 Telegram…"
                                        },
                                        "noop",
                                    ),
                                ]);
                                tracker.update(
                                    "tg-upload",
                                    None,
                                    build_transfer_progress_html(
                                        Some(&card_header_html),
                                        ul_stage_label,
                                        None,
                                        0,
                                        Some(upload_total),
                                        None,
                                    ),
                                    Some(uploading_kb),
                                    upload_total >= 1024 * 1024,
                                );
                            }
                            tracker.stop_without_delete().await;
                            let edited_ok = if is_media_card {
                                match service
                                    .tg
                                    .edit_message_media_document(
                                        chat_id,
                                        msg_id,
                                        &file_name,
                                        bytes.clone(),
                                        cap,
                                        &edit_opts,
                                    )
                                    .await
                                {
                                    Ok(_) => {
                                        replaced_in_place = true;
                                        true
                                    }
                                    Err(e) => {
                                        warn!(%e, chat_id, msg_id, "in-place editMessageMedia document failed; falling back to send");
                                        fail_reason = e.to_string();
                                        false
                                    }
                                }
                            } else {
                                false
                            };
                            if edited_ok {
                                Some(msg_id)
                            } else {
                                match service
                                    .tg
                                    .send_document(chat_id, &file_name, bytes, cap, &send_opts)
                                    .await
                                {
                                    Ok(sent_m) => Some(sent_m.message_id),
                                    Err(e) => {
                                        fail_reason = e.to_string();
                                        None
                                    }
                                }
                            }
                        }
                    }
                    Ok(_) => {
                        fail_reason = if en {
                            "Downloaded file is empty"
                        } else {
                            "下载内容为空"
                        }
                        .into();
                        None
                    }
                    Err(e) => {
                        fail_reason = e.to_string();
                        None
                    }
                }
            };
            if let Some(new_mid) = delivered_mid {
                if !tok_owned.starts_with("row:") {
                    service.interactions.lock().await.callbacks.remove(&tok_owned);
                }
                if replaced_in_place {
                    tracker.stop_without_delete().await;
                } else {
                    if let Ok(Some(mut orig_link)) =
                        service.store.find_link_by_tg(chat_id, msg_id).await
                    {
                        orig_link.tg_message_id = new_mid;
                        let _ = service.store.save_message_link(&orig_link).await;
                    }
                    if !tracker.finish_success().await {
                        let empty_kb = InlineKeyboardMarkup { rows: Vec::new() };
                        let done_html = format!(
                            "{card_header_html}\n{}",
                            if en {
                                "✅ File sent"
                            } else {
                                "✅ 文件已发送"
                            }
                        );
                        let done_opts = SendOptions {
                            reply_markup: Some(empty_kb),
                            raw_wechat_content: true,
                            ..Default::default()
                        };
                        if is_media_card {
                            let _ = service
                                .tg
                                .edit_message_caption_with_pos(
                                    chat_id,
                                    msg_id,
                                    &done_html,
                                    &done_opts,
                                    is_visual_media,
                                )
                                .await;
                        } else {
                            let _ = service
                                .tg
                                .edit_message_text(chat_id, msg_id, &done_html, &done_opts)
                                .await;
                        }
                    }
                }
            } else {
                tracker.stop_without_delete().await;
                let retry_kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback(
                        if en {
                            "🔄 Retry Download"
                        } else {
                            "🔄 重试下载"
                        },
                        format!("wfd:{tok_owned}"),
                    )
                    .with_style("primary"),
                ]);
                let size_str = format_byte_size(total_len);
                let err_line = if fail_reason.trim().is_empty() {
                    if en {
                        "Download failed. Please view it in WeChat or retry later.".to_string()
                    } else {
                        "下载失败，请在微信客户端查看或稍后重试。".to_string()
                    }
                } else {
                    let prefix = if en {
                        "Download failed: "
                    } else {
                        "下载失败："
                    };
                    format!(
                        "{prefix}{}",
                        escape_html(&fail_reason.trim().chars().take(120).collect::<String>())
                    )
                };
                let head = if prefix_html.is_empty() {
                    format!(
                        "{}<b>{}</b>\n{size_label}<code>{}</code>\n\n<i>{}</i>",
                        telegram::bot_ui_prefix("📄 "),
                        escape_html(&file_name),
                        escape_html(&size_str),
                        err_line
                    )
                } else {
                    format!(
                        "{prefix_html}\n{}<b>{}</b>\n{size_label}<code>{}</code>\n\n<i>{}</i>",
                        telegram::bot_ui_prefix("📄 "),
                        escape_html(&file_name),
                        escape_html(&size_str),
                        err_line
                    )
                };
                let edit_opts = SendOptions {
                    reply_markup: Some(retry_kb.clone()),
                    raw_wechat_content: true,
                    ..Default::default()
                };
                let edit_res = if is_media_card {
                    service
                        .tg
                        .edit_message_caption_with_pos(
                            chat_id,
                            msg_id,
                            &head,
                            &edit_opts,
                            is_visual_media,
                        )
                        .await
                } else {
                    service
                        .tg
                        .edit_message_text(chat_id, msg_id, &head, &edit_opts)
                        .await
                };
                if edit_res.is_err() {
                    let _ = service
                        .tg
                        .edit_message_reply_markup(chat_id, msg_id, Some(&retry_kb))
                        .await;
                }
            }
        });
    }
}

#[cfg(test)]
mod voice_caption_tests {
    use super::*;

    #[test]
    fn rebuild_voice_caption_preserves_sender_link_and_utf16_emoji() {
        let ent = vec![telegram::TgMessageEntity {
            kind: "text_link".into(),
            offset: 0,
            length: 5, // "小"(1) + "号"(1) + " "(1) + "🎙"(2) = 5 UTF-16 code units
            url: Some("https://wx.invalid".into()),
            custom_emoji_id: None,
        }];
        let html = rebuild_voice_caption_html(Some("小号 🎙\n旧字幕"), Some(&ent));
        assert_eq!(html, "<a href=\"https://wx.invalid\">小号 🎙</a>\n旧字幕");

        let plain = rebuild_voice_caption_html(Some("a < b"), None);
        assert_eq!(plain, "a &lt; b");
    }
}

