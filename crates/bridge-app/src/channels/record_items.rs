use super::*;

impl Bridge {
    pub(crate) async fn legacy_media(&self, cb: &TgCallbackQuery, data: &str) -> Result<()> {
        let msg = cb.message.as_ref().context("no Telegram message")?;
        let binding = self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await?
            .context("unbound")?;
        ensure!(binding.enabled, "disabled");
        let mut parts = data.split(':');
        let action = parts.next().context("missing operation")?;
        let id = parts.next().context("missing id")?;
        ensure!(id.parse::<u64>().is_ok_and(|v| v > 0), "invalid ID");
        let remote = if matches!(action, "chr" | "chrf") {
            let link = self
                .store
                .find_link_by_tg(msg.chat.id, id.parse()?)
                .await?
                .context("unknown message")?;
            ensure!(
                link.wx_conversation_id == binding.wxid
                    && link.tg_topic_id == msg.message_thread_id,
                "stale reply"
            );
            link.wx_msg_id
        } else {
            id.into()
        };
        let row_id = self
            .store
            .find_inbox_id(&binding.wxid, &remote)
            .await?
            .context("message expired")?;
        if action == "wch" {
            return self.channel_download(cb, row_id).await;
        }
        let path = parts.next().context("missing path")?;
        let row = self
            .store
            .get_inbox_message(row_id)
            .await?
            .context("record expired")?;
        ensure!(row.revoke_status.as_deref() != Some("revoked"), "revoked");
        let xml = bridge_webui::extract_source_xml(row.source.as_deref()).context("missing XML")?;
        let app = bridge_core::parse_app_msg(&xml).context("missing record")?;
        let record = bridge_webui::select_transcript(&app.record_item, path)
            .context("invalid record path")?;
        if matches!(action, "chrf" | "chrfw") {
            let item = parts.next().context("missing item")?;
            let att = record
                .attachments
                .iter()
                .find(|a| a.id == item)
                .context("missing attachment")?;
            let src_json = row
                .source
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
            let raw_msg_id = src_json
                .as_ref()
                .and_then(|v| v.get("MsgId").and_then(|x| x.as_i64()))
                .unwrap_or(0);
            let new_msg_id = row.remote_id.as_deref().map(str::trim).unwrap_or("");
            let parent_ctx = if !row.wxid.is_empty() && (raw_msg_id != 0 || !new_msg_id.is_empty())
            {
                Some((row.wxid.as_str(), raw_msg_id, new_msg_id))
            } else {
                None
            };
            return self
                .download_record_item_with_parent(cb, att, parent_ctx)
                .await;
        }
        let msg_display = bridge_webui::v6_setting(self.store.as_ref(), "MESSAGE_DISPLAY")
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let compat = self.compatible_display(msg.chat.id).await || !self.cfg.rich_messages_enabled;
        let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
        let display_opt = (!msg_display.trim().is_empty()).then_some(msg_display.as_str());
        let emoji_enabled_cfg = bridge_webui::v6_setting(
            self.store.as_ref(),
            "WECHAT_CUSTOM_EMOJI_ENABLED",
        )
        .await
        .ok()
        .flatten()
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
        .unwrap_or(true);
        let use_custom = self
            .effective_custom_emoji_for_chat(msg.chat.id, !compat && emoji_enabled_cfg)
            .await;
        let fallback_links = self.resolve_emoji_fallback_links().await;
        // Helper to build attachment & nested-record buttons excluding inline-embedded rich IDs
        // (`v6:TelegramRecordMessage.ts:183`).
        let build_record_kb = |embedded: &std::collections::HashSet<String>| {
            let record_ref = &record;
            let conv = row.wxid.clone();
            let interactions = &self.interactions;
            let embedded = embedded.clone();
            async move {
                let mut kb_rows: Vec<Vec<telegram::InlineButton>> = Vec::new();
                let downloadable_atts: Vec<_> = record_ref
                    .attachments
                    .iter()
                    .filter(|a| {
                        !embedded.contains(&a.id)
                            && (a.kind == "image"
                                || a.kind == "emoji"
                                || a.kind == "video"
                                || a.kind == "file")
                    })
                    .take(50)
                    .collect();
                let en = bridge_core::is_default_language_en();
                if !downloadable_atts.is_empty() {
                    let mut inter = interactions.lock().await;
                    let many = downloadable_atts.len() > 1;
                    for (idx, att) in downloadable_atts.iter().enumerate() {
                        let seq = idx + 1;
                        let label = match att.kind.as_str() {
                            "image" => {
                                if many {
                                    if en {
                                        format!("📥 Download image {seq}")
                                    } else {
                                        format!("📥 下载图片 {seq}")
                                    }
                                } else {
                                    bridge_core::i18n_text(en, "📥 下载图片", "📥 Download image")
                                        .into()
                                }
                            }
                            "emoji" => {
                                if many {
                                    if en {
                                        format!("📥 Download sticker {seq}")
                                    } else {
                                        format!("📥 下载表情 {seq}")
                                    }
                                } else {
                                    bridge_core::i18n_text(en, "📥 下载表情", "📥 Download sticker")
                                        .into()
                                }
                            }
                            "video" => {
                                if many {
                                    if en {
                                        format!("📥 Download video {seq}")
                                    } else {
                                        format!("📥 下载视频 {seq}")
                                    }
                                } else {
                                    bridge_core::i18n_text(en, "📥 下载视频", "📥 Download video")
                                        .into()
                                }
                            }
                            _ => {
                                let short: String = att.file_name.trim().chars().take(24).collect();
                                if !short.is_empty() {
                                    if en {
                                        format!("📥 Download file {short}")
                                    } else {
                                        format!("📥 下载文件 {short}")
                                    }
                                } else if many {
                                    if en {
                                        format!("📥 Download file {seq}")
                                    } else {
                                        format!("📥 下载文件 {seq}")
                                    }
                                } else {
                                    bridge_core::i18n_text(en, "📥 下载文件", "📥 Download file")
                                        .into()
                                }
                            }
                        };
                        let atok = inter.register_callback(
                            crate::interactions::PendingCallbackAction::RecordAttachment {
                                att: (*att).clone(),
                                conversation: conv.clone(),
                            },
                        );
                        kb_rows.push(vec![
                            telegram::InlineButton::callback(label, format!("chrna:{atok}"))
                                .with_style("primary"),
                        ]);
                    }
                }
                if !record_ref.nested_records.is_empty() {
                    let mut inter = interactions.lock().await;
                    for nr in record_ref.nested_records.iter().take(6) {
                        let ntok = inter.register_callback(
                            crate::interactions::PendingCallbackAction::NestedRecord {
                                title: nr.title.clone(),
                                raw_xml: nr.raw_xml.clone(),
                                conversation: conv.clone(),
                            },
                        );
                        let short: String = nr.title.chars().take(22).collect();
                        kb_rows.push(vec![
                            telegram::InlineButton::callback(
                                format!(
                                    "{}{} · {short}",
                                    telegram::bot_ui_prefix("📂 "),
                                    bridge_core::i18n_text(en, "展开聊天记录", "Expand chat history")
                                ),
                                format!("chrn:{ntok}"),
                            )
                            .with_style("primary"),
                        ]);
                    }
                }
                (!kb_rows.is_empty()).then_some(telegram::InlineKeyboardMarkup { rows: kb_rows })
            }
        };
        if !compat
            && !self.tg.is_rich_rejected(msg.chat.id)
            && record.entries.len() <= 150
            && bridge_core::try_render_record_rich_html_with_display(
                &record,
                &std::collections::HashSet::new(),
                None,
                display_opt,
            )
            .is_some()
        {
            let mut rich_attachments = Vec::new();
            let mut embedded_ids = std::collections::HashSet::new();
            let mut total_bytes = 0usize;
            if let Some(wxid) = self.active_wxid().await {
                for att in record
                    .attachments
                    .iter()
                    .filter(|a| matches!(a.kind.as_str(), "image" | "emoji"))
                    .take(12)
                {
                    if rich_attachments.len() >= 6 {
                        break;
                    }
                    if att.data_len > 5 * 1024 * 1024 {
                        continue;
                    }
                    // Handle `att.kind == "emoji"` FIRST so personal WeChat `datatype=37`
                    // emojis with HTTP `cdnurlstring` + `aeskey` reach `download_emoji_full`.
                    let raw = if att.kind == "emoji" {
                        let cdn_res = if !att.cdn_key.is_empty()
                            && !att.cdn_url.is_empty()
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
                                .ok(),
                        }
                    } else if !att.tp_url.is_empty() {
                        self.wx
                            .download_tp_media(&att.tp_url, &att.auth_key, &att.cdn_key, false)
                            .await
                            .ok()
                    } else if !att.cdn_key.is_empty() && !att.cdn_url.is_empty() {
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
                    } else {
                        None
                    };
                    let jpg_res = raw.as_deref().filter(|b| !b.is_empty()).and_then(|raw_bytes| {
                        if att.kind == "emoji" {
                            bridge_media::prepare_record_preview_jpeg_bounded(raw_bytes, 512).ok()
                        } else {
                            bridge_media::prepare_record_preview_jpeg(raw_bytes).ok()
                        }
                    });
                    if let Some(jpg) = jpg_res
                        && jpg.len() <= 3 * 1024 * 1024
                        && total_bytes.saturating_add(jpg.len()) <= 12 * 1024 * 1024
                    {
                        total_bytes += jpg.len();
                        embedded_ids.insert(att.id.clone());
                        rich_attachments.push(telegram::RichMediaAttachment {
                            id: att.id.clone(),
                            file_name: format!("rec_{}.jpg", att.id),
                            bytes: jpg,
                        });
                    }
                }
            }
            if let Some(rich_raw) = bridge_core::try_render_record_rich_html_with_display(
                &record,
                &embedded_ids,
                None,
                display_opt,
            ) {
                let rich_html = bridge_core::render_wechat_emoji_html_with_fallback(
                    &rich_raw,
                    use_custom,
                    fallback_links,
                    None,
                );
                if rich_html.encode_utf16().count() <= 32_768 {
                    let rich_kb = build_record_kb(&embedded_ids).await;
                    let rich_opts = SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        reply_markup: rich_kb,
                        raw_wechat_content: true,
                        ..Default::default()
                    };
                    let send_res = self
                        .tg
                        .send_rich_message(msg.chat.id, &rich_html, &rich_attachments, &rich_opts)
                        .await;
                    match send_res {
                        Ok(_) => return Ok(()),
                        Err(ref e) if telegram::is_rich_rejected_err(e) => {
                            self.tg.reject_rich(msg.chat.id);
                        }
                        Err(telegram::TelegramError::Api { code: 400, .. })
                            if rich_html.contains("<tg-time") =>
                        {
                            let no_time = bridge_core::strip_tg_time_tags(&rich_html);
                            if self
                                .tg
                                .send_rich_message(
                                    msg.chat.id,
                                    &no_time,
                                    &rich_attachments,
                                    &rich_opts,
                                )
                                .await
                                .is_ok()
                            {
                                return Ok(());
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
        }
        let kb = build_record_kb(&std::collections::HashSet::new()).await;
        let html_raw = bridge_core::render_record_compat_html_with_display(&record, display_opt);
        let html = bridge_core::render_wechat_emoji_html_with_fallback(
            &html_raw,
            use_custom,
            fallback_links,
            None,
        );
        let parts = bridge_core::split_telegram_html(&html, 4096);
        let last_idx = parts.len().saturating_sub(1);
        for (i, part) in parts.into_iter().enumerate() {
            let send_opts = SendOptions {
                topic_id: msg.message_thread_id,
                reply_to_message_id: Some(msg.message_id),
                reply_markup: if i == last_idx { kb.clone() } else { None },
                raw_wechat_content: true,
                ..Default::default()
            };
            match self.tg.send_message(msg.chat.id, &part, &send_opts).await {
                Ok(sent_m) => {
                    if self.tg.observe_custom_emoji_result(msg.chat.id, &part, &sent_m) {
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                        let fb = bridge_core::render_wechat_emoji_fallback_html(&part, fallback_links);
                        let safe_fb = if bridge_core::visible_utf16_len(&fb) > 4096 {
                            bridge_core::strip_telegram_custom_emoji(&part)
                        } else {
                            fb
                        };
                        let _ = self
                            .tg
                            .edit_message_text(msg.chat.id, sent_m.message_id, &safe_fb, &send_opts)
                            .await;
                    }
                }
                Err(ref err)
                    if telegram::is_custom_emoji_rejected_err(err)
                        && part.contains("<tg-emoji") =>
                {
                    self.tg.mark_custom_emoji_rejected(msg.chat.id);
                    let cache_json = self.tg.export_custom_emoji_cache().to_string();
                    let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    let fb = bridge_core::render_wechat_emoji_fallback_html(&part, fallback_links);
                    let safe_fb = if bridge_core::visible_utf16_len(&fb) > 4096 {
                        bridge_core::strip_telegram_custom_emoji(&part)
                    } else {
                        fb
                    };
                    match self.tg.send_message(msg.chat.id, &safe_fb, &send_opts).await {
                        Ok(_) => {}
                        Err(telegram::TelegramError::Api { code: 400, .. })
                            if safe_fb.contains("<tg-time") =>
                        {
                            let no_time = bridge_core::strip_tg_time_tags(&safe_fb);
                            self.tg.send_message(msg.chat.id, &no_time, &send_opts).await?;
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(telegram::TelegramError::Api { code: 400, .. })
                    if part.contains("<tg-time") =>
                {
                    let no_time = bridge_core::strip_tg_time_tags(&part);
                    self.tg.send_message(msg.chat.id, &no_time, &send_opts).await?;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    pub(crate) async fn record_attachment(
        &self,
        cb: &TgCallbackQuery,
        row_id: i64,
        n: usize,
    ) -> Result<()> {
        let msg = cb.message.as_ref().context("missing callback")?;
        let row = self
            .store
            .get_inbox_message(row_id)
            .await?
            .context("missing message")?;
        let binding = self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await?
            .context("unbound")?;
        ensure!(binding.enabled && binding.wxid == row.wxid, "stale binding");
        let xml = bridge_webui::extract_source_xml(row.source.as_deref()).context("missing XML")?;
        let app = bridge_core::parse_app_msg(&xml).context("missing record")?;
        let record = bridge_core::parse_chat_record_top_level(&app.record_item);
        let att = record.attachments.get(n).context("missing attachment")?;
        let parent_msg_id = row
            .source
            .as_deref()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .and_then(|v| {
                v.get("MsgId")
                    .or_else(|| v.get("NewMsgId"))
                    .and_then(|x| x.as_i64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
            })
            .or_else(|| row.remote_id.as_deref().and_then(|s| s.parse::<i64>().ok()))
            .unwrap_or(0);
        self.download_record_item_with_parent(
            cb,
            att,
            Some((row.wxid.as_str(), parent_msg_id, row.remote_id.as_deref().unwrap_or(""))),
        )
        .await
    }

    pub(crate) async fn download_record_item(
        &self,
        cb: &TgCallbackQuery,
        att: &bridge_core::RecordAttachmentRef,
    ) -> Result<()> {
        self.download_record_item_with_parent(cb, att, None).await
    }

    pub(super) async fn fallback_record_item_bytes(
        &self,
        wxid: &str,
        att: &bridge_core::RecordAttachmentRef,
        parent_ctx: Option<(&str, i64, &str)>,
    ) -> Result<Vec<u8>> {
        let Some((conv, msg_id, new_msg_id)) = parent_ctx else {
            bail!("missing parent context for chunk fallback");
        };
        if att.kind == "image" && msg_id != 0 {
            for to_wxid in [conv, wxid] {
                if to_wxid.is_empty() {
                    continue;
                }
                if let Ok(bytes) = self
                    .wx
                    .download_image(wxid, to_wxid, msg_id, att.data_len)
                    .await
                    && !bytes.is_empty()
                {
                    return Ok(bytes);
                }
            }
        }
        if att.kind == "file" {
            let attach_id = if !att.data_id.is_empty() {
                att.data_id.as_str()
            } else {
                att.cdn_url.as_str()
            };
            if !attach_id.is_empty() {
                let mut buf = Vec::new();
                if self
                    .wx
                    .stream_attachment_with_meta(
                        wxid,
                        conv,
                        new_msg_id,
                        attach_id,
                        att.data_len,
                        &mut buf,
                    )
                    .await
                    .is_ok()
                    && !buf.is_empty()
                {
                    return Ok(buf);
                }
            }
        }
        bail!("record item chunk fallback failed")
    }

    pub(super) async fn fallback_record_item_to_file(
        &self,
        wxid: &str,
        att: &bridge_core::RecordAttachmentRef,
        parent_ctx: Option<(&str, i64, &str)>,
        dest_path: &std::path::Path,
        progress: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    ) -> Result<u64> {
        let Some((conv, msg_id, new_msg_id)) = parent_ctx else {
            bail!("missing parent context for chunk fallback");
        };
        if att.kind == "file" {
            let attach_id = if !att.data_id.is_empty() {
                att.data_id.as_str()
            } else {
                att.cdn_url.as_str()
            };
            if !attach_id.is_empty() {
                let file = tokio::fs::File::create(dest_path).await?;
                let res = if let Some(counter) = &progress {
                    let mut counting =
                        crate::transfer_progress::CountingWriter::new(file, std::sync::Arc::clone(counter));
                    self.wx
                        .stream_attachment_with_meta(
                            wxid,
                            conv,
                            new_msg_id,
                            attach_id,
                            att.data_len,
                            &mut counting,
                        )
                        .await
                } else {
                    let mut file = file;
                    self.wx
                        .stream_attachment_with_meta(
                            wxid,
                            conv,
                            new_msg_id,
                            attach_id,
                            att.data_len,
                            &mut file,
                        )
                        .await
                };
                if res.is_ok() {
                    let len = tokio::fs::metadata(dest_path).await?.len();
                    if len > 0 {
                        return Ok(len);
                    }
                }
            }
        }
        if att.kind == "image" && msg_id != 0 {
            let bytes = self
                .fallback_record_item_bytes(wxid, att, Some((conv, msg_id, new_msg_id)))
                .await?;
            tokio::fs::write(dest_path, &bytes).await?;
            if let Some(counter) = &progress {
                counter.store(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
            }
            return Ok(bytes.len() as u64);
        }
        bail!("record item file chunk fallback failed")
    }

    pub(super) async fn download_record_item_with_parent(
        &self,
        cb: &TgCallbackQuery,
        att: &bridge_core::RecordAttachmentRef,
        parent_ctx: Option<(&str, i64, &str)>,
    ) -> Result<()> {
        use crate::transfer_progress::{
            CountingReader, ProgressPollerGuard, TransferProgressTracker,
            build_transfer_progress_html, calc_percent, format_transfer_bytes,
        };
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};

        let msg = cb.message.as_ref().context("missing callback")?;
        const BOT_API_LIMIT: u64 = 45 * 1024 * 1024;
        const MTPROTO_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
        let max_allowed = if self.bot_mtproto.is_some() {
            MTPROTO_LIMIT
        } else {
            BOT_API_LIMIT
        };
        ensure!(att.data_len <= max_allowed, "attachment too large");
        let en = bridge_core::is_default_language_en();
        let wxid = self.active_wxid().await.context("offline")?;
        let _ = self
            .tg
            .answer_callback_query(
                &cb.id,
                Some(bridge_core::i18n_text(
                    en,
                    "正在下载附件…",
                    "Downloading attachment…",
                )),
                false,
            )
            .await;
        let kind = match att.kind.as_str() {
            "image" | "emoji" => 2,
            "video" => 4,
            _ => 8,
        };
        let display_name = if att.file_name.trim().is_empty() {
            bridge_core::i18n_text(en, "合并消息附件", "Forwarded attachment")
        } else {
            att.file_name.as_str()
        };
        let prefix_html = if att.data_len > 0 {
            format!(
                "<b>{}</b> ({})",
                bridge_core::escape_html(display_name),
                bridge_core::escape_html(&format_transfer_bytes(att.data_len))
            )
        } else {
            format!("<b>{}</b>", bridge_core::escape_html(display_name))
        };
        let status_opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
            disable_notification: true,
            ..Default::default()
        };
        let tracker = TransferProgressTracker::new_standalone(
            self.tg.clone(),
            msg.chat.id,
            status_opts,
            "record-item",
        );

        let transfer_res: Result<()> = async {
            // Large (>45 MiB) record attachments stream to disk and upload via Bot MTProto (`v6` parity).
            if att.data_len > BOT_API_LIMIT {
                let bot_mtp = self.bot_mtproto.as_ref().context("MTProto offline")?;
                let tmp_path =
                    std::env::temp_dir().join(format!("wx-rec-{}", uuid::Uuid::new_v4()));
                struct TempCleanup(std::path::PathBuf);
                impl Drop for TempCleanup {
                    fn drop(&mut self) {
                        let _ = std::fs::remove_file(&self.0);
                    }
                }
                let _cleanup = TempCleanup(tmp_path.clone());
                let dl_bytes = Arc::new(AtomicU64::new(0));
                let total_dl = att.data_len;
                let prefix_dl = prefix_html.clone();
                let dl_poller = ProgressPollerGuard::spawn(
                    tracker.clone(),
                    Arc::clone(&dl_bytes),
                    Duration::from_millis(500),
                    move |done| {
                        let pct = calc_percent(done, total_dl);
                        let html = build_transfer_progress_html(
                            Some(&prefix_dl),
                            bridge_core::i18n_text(en, "正在从微信下载…", "Downloading from WeChat…"),
                            Some(pct),
                            done,
                            (total_dl > 0).then_some(total_dl),
                            None,
                        );
                        Some(("wx-download", Some(pct), html, None))
                    },
                );
                let written_res: Result<u64> = if !att.tp_url.is_empty() {
                    dl_bytes.store(0, Ordering::Relaxed);
                    match self
                        .wx
                        .download_tp_media_to_file_with_progress(
                            &att.tp_url,
                            &att.auth_key,
                            &att.cdn_key,
                            false,
                            &tmp_path,
                            Some(Arc::clone(&dl_bytes)),
                        )
                        .await
                    {
                        Ok(n) if n > 0 => Ok(n),
                        _ => {
                            dl_bytes.store(0, Ordering::Relaxed);
                            match self
                                .wx
                                .cdn_download_record_item_to_file_with_progress(
                                    &wxid,
                                    kind,
                                    &att.cdn_key,
                                    &att.cdn_url,
                                    &att.data_id,
                                    att.data_len,
                                    &att.full_md5,
                                    &tmp_path,
                                    max_allowed,
                                    Some(Arc::clone(&dl_bytes)),
                                )
                                .await
                            {
                                Ok(n) if n > 0 => Ok(n),
                                Err(cdn_err) => {
                                    dl_bytes.store(0, Ordering::Relaxed);
                                    self.fallback_record_item_to_file(
                                        &wxid,
                                        att,
                                        parent_ctx,
                                        &tmp_path,
                                        Some(Arc::clone(&dl_bytes)),
                                    )
                                    .await
                                    .map_err(|_| cdn_err)
                                }
                                Ok(_) => Err(anyhow::anyhow!("empty record item")),
                            }
                        }
                    }
                } else {
                    dl_bytes.store(0, Ordering::Relaxed);
                    match self
                        .wx
                        .cdn_download_record_item_to_file_with_progress(
                            &wxid,
                            kind,
                            &att.cdn_key,
                            &att.cdn_url,
                            &att.data_id,
                            att.data_len,
                            &att.full_md5,
                            &tmp_path,
                            max_allowed,
                            Some(Arc::clone(&dl_bytes)),
                        )
                        .await
                    {
                        Ok(n) if n > 0 => Ok(n),
                        Err(cdn_err) => {
                            dl_bytes.store(0, Ordering::Relaxed);
                            self.fallback_record_item_to_file(
                                &wxid,
                                att,
                                parent_ctx,
                                &tmp_path,
                                Some(Arc::clone(&dl_bytes)),
                            )
                            .await
                            .map_err(|_| cdn_err)
                        }
                        Ok(_) => Err(anyhow::anyhow!("empty record item")),
                    }
                };
                dl_poller.stop().await;
                let written = written_res?;
                ensure!(written > 0 && written <= max_allowed, "invalid length");

                tracker.update(
                    "tg-upload",
                    Some(0),
                    build_transfer_progress_html(
                        Some(&prefix_html),
                        bridge_core::i18n_text(en, "正在上传到 Telegram…", "Uploading to Telegram…"),
                        Some(0),
                        0,
                        Some(written),
                        None,
                    ),
                    None,
                    false,
                );
                let ul_bytes = Arc::new(AtomicU64::new(0));
                let prefix_ul = prefix_html.clone();
                let ul_poller = ProgressPollerGuard::spawn(
                    tracker.clone(),
                    Arc::clone(&ul_bytes),
                    Duration::from_millis(500),
                    move |done| {
                        let pct = calc_percent(done, written);
                        let html = build_transfer_progress_html(
                            Some(&prefix_ul),
                            bridge_core::i18n_text(
                                en,
                                "正在上传到 Telegram…",
                                "Uploading to Telegram…",
                            ),
                            Some(pct),
                            done,
                            Some(written),
                            None,
                        );
                        Some(("tg-upload", Some(pct), html, None))
                    },
                );
                let upload_res = if att.kind == "video" {
                    let (width, height, duration) =
                        match self.media.probe_video_info_from_file(&tmp_path).await {
                            Some((w, h, d)) => (Some(w), Some(h), d),
                            None => (None, None, None),
                        };
                    let thumb = self
                        .media
                        .extract_video_thumbnail_jpeg_from_file(&tmp_path)
                        .await
                        .ok()
                        .and_then(|raw| bridge_media::prepare_video_thumb_jpeg(&raw));
                    let file = tokio::fs::File::open(&tmp_path).await?;
                    bot_mtp
                        .send_large_stream_with_video_meta(
                            msg.chat.id,
                            msg.message_thread_id.map(|id| id as i32),
                            Some(msg.message_id as i32),
                            &att.file_name,
                            CountingReader::new(file, ul_bytes),
                            written as usize,
                            None,
                            false,
                            duration,
                            width,
                            height,
                            thumb,
                        )
                        .await
                } else {
                    let file = tokio::fs::File::open(&tmp_path).await?;
                    bot_mtp
                        .send_large_stream(
                            msg.chat.id,
                            msg.message_thread_id.map(|id| id as i32),
                            Some(msg.message_id as i32),
                            &att.file_name,
                            CountingReader::new(file, ul_bytes),
                            written as usize,
                            None,
                            false,
                        )
                        .await
                };
                ul_poller.stop().await;
                upload_res?;
                return Ok(());
            }

            let mut bytes_opt: Option<Vec<u8>> = None;
            // Stream medium attachments (>= 2 MiB, non-emoji) to temp file for real-time download progress.
            if att.kind != "emoji" && att.data_len >= 2 * 1024 * 1024 {
                let tmp_path =
                    std::env::temp_dir().join(format!("wx-rec-mid-{}", uuid::Uuid::new_v4()));
                let dl_bytes = Arc::new(AtomicU64::new(0));
                let total_dl = att.data_len;
                let prefix_dl = prefix_html.clone();
                let dl_poller = ProgressPollerGuard::spawn(
                    tracker.clone(),
                    Arc::clone(&dl_bytes),
                    Duration::from_millis(500),
                    move |done| {
                        let pct = calc_percent(done, total_dl);
                        let html = build_transfer_progress_html(
                            Some(&prefix_dl),
                            bridge_core::i18n_text(en, "正在从微信下载…", "Downloading from WeChat…"),
                            Some(pct),
                            done,
                            Some(total_dl),
                            None,
                        );
                        Some(("wx-download", Some(pct), html, None))
                    },
                );
                let mut streamed = false;
                if !att.tp_url.is_empty() {
                    dl_bytes.store(0, Ordering::Relaxed);
                    if let Ok(n) = self
                        .wx
                        .download_tp_media_to_file_with_progress(
                            &att.tp_url,
                            &att.auth_key,
                            &att.cdn_key,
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
                if !streamed {
                    dl_bytes.store(0, Ordering::Relaxed);
                    if let Ok(n) = self
                        .wx
                        .cdn_download_record_item_to_file_with_progress(
                            &wxid,
                            kind,
                            &att.cdn_key,
                            &att.cdn_url,
                            &att.data_id,
                            att.data_len,
                            &att.full_md5,
                            &tmp_path,
                            max_allowed,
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
                    bytes_opt = Some(b);
                }
                let _ = tokio::fs::remove_file(&tmp_path).await;
            }

            let bytes = if let Some(b) = bytes_opt {
                b
            } else if att.kind == "emoji" {
                let mut res = Vec::new();
                if !att.cdn_url.is_empty()
                    && !att.cdn_key.is_empty()
                    && !att.cdn_url.starts_with("http://")
                    && !att.cdn_url.starts_with("https://")
                    && let Ok(b) = self
                        .wx
                        .cdn_download_record_item(
                            &wxid,
                            kind,
                            &att.cdn_key,
                            &att.cdn_url,
                            &att.data_id,
                            att.data_len,
                            &att.full_md5,
                        )
                        .await
                    && wechat_pad::aes128::has_plain_image_magic(&b)
                {
                    res = b;
                }
                if res.is_empty() {
                    res = self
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
                        .await?;
                }
                res
            } else if !att.tp_url.is_empty() {
                match self
                    .wx
                    .download_tp_media(&att.tp_url, &att.auth_key, &att.cdn_key, false)
                    .await
                {
                    Ok(b) if !b.is_empty() => b,
                    _ => {
                        match self
                            .wx
                            .cdn_download_record_item(
                                &wxid,
                                kind,
                                &att.cdn_key,
                                &att.cdn_url,
                                &att.data_id,
                                att.data_len,
                                &att.full_md5,
                            )
                            .await
                        {
                            Ok(b) if !b.is_empty() => b,
                            Err(cdn_err) => self
                                .fallback_record_item_bytes(&wxid, att, parent_ctx)
                                .await
                                .map_err(|_| cdn_err)?,
                            Ok(_) => bail!("empty record item"),
                        }
                    }
                }
            } else {
                match self
                    .wx
                    .cdn_download_record_item(
                        &wxid,
                        kind,
                        &att.cdn_key,
                        &att.cdn_url,
                        &att.data_id,
                        att.data_len,
                        &att.full_md5,
                    )
                    .await
                {
                    Ok(b) if !b.is_empty() => b,
                    Err(cdn_err) => self
                        .fallback_record_item_bytes(&wxid, att, parent_ctx)
                        .await
                        .map_err(|_| cdn_err)?,
                    Ok(_) => bail!("empty record item"),
                }
            };
            ensure!(
                !bytes.is_empty() && (bytes.len() as u64) <= max_allowed,
                "invalid length"
            );
            let reply_opts = SendOptions {
                topic_id: msg.message_thread_id,
                reply_to_message_id: Some(msg.message_id),
                ..Default::default()
            };
            let upload_total = bytes.len() as u64;
            if upload_total > BOT_API_LIMIT {
                let bot_mtp = self.bot_mtproto.as_ref().context("MTProto offline")?;
                tracker.update(
                    "tg-upload",
                    Some(0),
                    build_transfer_progress_html(
                        Some(&prefix_html),
                        bridge_core::i18n_text(en, "正在上传到 Telegram…", "Uploading to Telegram…"),
                        Some(0),
                        0,
                        Some(upload_total),
                        None,
                    ),
                    None,
                    false,
                );
                let ul_bytes = Arc::new(AtomicU64::new(0));
                let prefix_ul = prefix_html.clone();
                let ul_poller = ProgressPollerGuard::spawn(
                    tracker.clone(),
                    Arc::clone(&ul_bytes),
                    Duration::from_millis(500),
                    move |done| {
                        let pct = calc_percent(done, upload_total);
                        let html = build_transfer_progress_html(
                            Some(&prefix_ul),
                            bridge_core::i18n_text(
                                en,
                                "正在上传到 Telegram…",
                                "Uploading to Telegram…",
                            ),
                            Some(pct),
                            done,
                            Some(upload_total),
                            None,
                        );
                        Some(("tg-upload", Some(pct), html, None))
                    },
                );
                let upload_res = if att.kind == "video" {
                    let (width, height, duration) = match self.media.probe_video_info(&bytes).await {
                        Some((w, h, d)) => (Some(w), Some(h), d),
                        None => (None, None, None),
                    };
                    let thumb = self
                        .media
                        .extract_video_thumbnail_jpeg(&bytes)
                        .await
                        .ok()
                        .and_then(|raw| bridge_media::prepare_video_thumb_jpeg(&raw));
                    let tmp_path = std::env::temp_dir()
                        .join(format!("wx-rec-vid-{}.mp4", uuid::Uuid::new_v4()));
                    let written = bytes.len();
                    tokio::fs::write(&tmp_path, &bytes).await?;
                    let file = tokio::fs::File::open(&tmp_path).await?;
                    let res = bot_mtp
                        .send_large_stream_with_video_meta(
                            msg.chat.id,
                            msg.message_thread_id.map(|id| id as i32),
                            Some(msg.message_id as i32),
                            &att.file_name,
                            CountingReader::new(file, ul_bytes),
                            written,
                            None,
                            false,
                            duration,
                            width,
                            height,
                            thumb,
                        )
                        .await;
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    res
                } else {
                    bot_mtp
                        .send_large_stream(
                            msg.chat.id,
                            msg.message_thread_id.map(|id| id as i32),
                            Some(msg.message_id as i32),
                            &att.file_name,
                            CountingReader::new(std::io::Cursor::new(bytes), ul_bytes),
                            upload_total as usize,
                            None,
                            false,
                        )
                        .await
                };
                ul_poller.stop().await;
                upload_res?;
                return Ok(());
            }
            tracker.update(
                "tg-upload",
                None,
                build_transfer_progress_html(
                    Some(&prefix_html),
                    bridge_core::i18n_text(en, "正在上传到 Telegram…", "Uploading to Telegram…"),
                    None,
                    0,
                    Some(upload_total),
                    None,
                ),
                None,
                false,
            );
            match att.kind.as_str() {
                "emoji" => {
                    if let Some(png) = bridge_media::prepare_static_sticker_png(&bytes) {
                        self.tg
                            .send_photo(msg.chat.id, "emoji.png", png, None, &reply_opts)
                            .await?;
                    } else if bytes.starts_with(b"GIF8") {
                        self.tg
                            .send_animation(msg.chat.id, "emoji.gif", bytes, None, &reply_opts)
                            .await?;
                    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                        if let Ok(gif) = self.media.animated_webp_to_gif(&bytes).await && !gif.is_empty() {
                            self.tg
                                .send_animation(msg.chat.id, "emoji.gif", gif, None, &reply_opts)
                                .await?;
                        } else {
                            self.tg
                                .send_sticker(msg.chat.id, "emoji.webp", bytes, &reply_opts)
                                .await?;
                        }
                    } else {
                        self.tg
                            .send_photo(msg.chat.id, &att.file_name, bytes, None, &reply_opts)
                            .await?;
                    }
                }
                "image" => {
                    if bytes.starts_with(b"GIF8") {
                        self.tg
                            .send_animation(msg.chat.id, &att.file_name, bytes, None, &reply_opts)
                            .await?;
                    } else if bytes.len() <= 5 * 1024 * 1024 {
                        self.tg
                            .send_photo(msg.chat.id, &att.file_name, bytes, None, &reply_opts)
                            .await?;
                    } else {
                        self.tg
                            .send_document(msg.chat.id, &att.file_name, bytes, None, &reply_opts)
                            .await?;
                    }
                }
                "video" => {
                    let (width, height, duration) = match self.media.probe_video_info(&bytes).await {
                        Some((w, h, d)) => (Some(w), Some(h), d),
                        None => (None, None, None),
                    };
                    let raw_thumb = self
                        .media
                        .extract_video_thumbnail_jpeg(&bytes)
                        .await
                        .ok();
                    let cover = raw_thumb
                        .as_deref()
                        .and_then(bridge_media::prepare_video_cover_jpeg);
                    let thumb = raw_thumb
                        .as_deref()
                        .and_then(bridge_media::prepare_video_thumb_jpeg);
                    self.tg
                        .send_video_full(
                            msg.chat.id,
                            &att.file_name,
                            bytes,
                            duration,
                            width,
                            height,
                            thumb,
                            cover,
                            None,
                            &reply_opts,
                        )
                        .await?;
                }
                _ => {
                    self.tg
                        .send_document(msg.chat.id, &att.file_name, bytes, None, &reply_opts)
                        .await?;
                }
            }
            Ok(())
        }
        .await;

        match transfer_res {
            Ok(()) => {
                let _ = tracker.finish_success().await;
                Ok(())
            }
            Err(err) => {
                let err_short: String = err.to_string().chars().take(160).collect();
                let err_html = format!(
                    "{prefix_html}\n{}{}",
                    bridge_core::i18n_text(en, "下载失败：", "Download failed: "),
                    bridge_core::escape_html(&err_short)
                );
                tracker.finish_failure(&err_html, None).await;
                Err(err)
            }
        }
    }

}

