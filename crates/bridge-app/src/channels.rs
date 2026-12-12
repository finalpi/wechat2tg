use crate::bridge::Bridge;
use anyhow::{Context, Result, bail, ensure};
use std::time::Duration;
use telegram::{SendOptions, TgCallbackQuery};

// Pad's Finder protocol uses ISAAC-64 with the first seed word set and
// consumes the result block backwards, in big-endian order.
fn decode_prefix(bytes: &mut [u8], key: u64) {
    if key == 0 {
        return;
    }
    fn mix(state: &mut [u64; 8]) {
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        a = a.wrapping_sub(e);
        f ^= h >> 9;
        h = h.wrapping_add(a);
        b = b.wrapping_sub(f);
        g ^= a << 9;
        a = a.wrapping_add(b);
        c = c.wrapping_sub(g);
        h ^= b >> 23;
        b = b.wrapping_add(c);
        d = d.wrapping_sub(h);
        a ^= c << 15;
        c = c.wrapping_add(d);
        e = e.wrapping_sub(a);
        b ^= d >> 14;
        d = d.wrapping_add(e);
        f = f.wrapping_sub(b);
        c ^= e << 20;
        e = e.wrapping_add(f);
        g = g.wrapping_sub(c);
        d ^= f >> 17;
        f = f.wrapping_add(g);
        h = h.wrapping_sub(d);
        e ^= g << 14;
        g = g.wrapping_add(h);
        *state = [a, b, c, d, e, f, g, h];
    }
    let mut m = [0u64; 256];
    m[0] = key;
    let mut state = [0x9e3779b97f4a7c13u64; 8];
    for _ in 0..4 {
        mix(&mut state);
    }
    for _ in 0..2 {
        for row in m.as_chunks_mut::<8>().0 {
            for (s, value) in state.iter_mut().zip(row.iter()) {
                *s = s.wrapping_add(*value);
            }
            mix(&mut state);
            row.copy_from_slice(&state);
        }
    }
    let (mut a, mut b) = (0u64, 0u64);
    for (index, block) in bytes.chunks_mut(2048).take(64).enumerate() {
        b = b.wrapping_add(index as u64 + 1);
        let mut result = [0u64; 256];
        for i in 0..256 {
            a = match i % 4 {
                0 => !(a ^ (a << 21)),
                1 => a ^ (a >> 5),
                2 => a ^ (a << 12),
                _ => a ^ (a >> 33),
            };
            a = a.wrapping_add(m[(i + 128) & 255]);
            let x = m[i];
            let y = m[((x >> 3) & 255) as usize].wrapping_add(a).wrapping_add(b);
            m[i] = y;
            b = m[((y >> 11) & 255) as usize].wrapping_add(x);
            result[i] = b;
        }
        for (slice, word) in block.chunks_mut(8).zip(result.iter().rev()) {
            for (byte, mask) in slice.iter_mut().zip(word.to_be_bytes()) {
                *byte ^= mask;
            }
        }
    }
}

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
            return self.download_record_item(cb, att).await;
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
                if !downloadable_atts.is_empty() {
                    let mut inter = interactions.lock().await;
                    let many = downloadable_atts.len() > 1;
                    for (idx, att) in downloadable_atts.iter().enumerate() {
                        let seq = idx + 1;
                        let label = match att.kind.as_str() {
                            "image" => {
                                if many {
                                    format!("📥 下载图片 {seq}")
                                } else {
                                    "📥 下载图片".into()
                                }
                            }
                            "emoji" => {
                                if many {
                                    format!("📥 下载表情 {seq}")
                                } else {
                                    "📥 下载表情".into()
                                }
                            }
                            "video" => {
                                if many {
                                    format!("📥 下载视频 {seq}")
                                } else {
                                    "📥 下载视频".into()
                                }
                            }
                            _ => {
                                let short: String = att.file_name.trim().chars().take(24).collect();
                                if !short.is_empty() {
                                    format!("📥 下载文件 {short}")
                                } else if many {
                                    format!("📥 下载文件 {seq}")
                                } else {
                                    "📥 下载文件".into()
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
                                    "{}展开聊天记录 · {short}",
                                    telegram::bot_ui_prefix("📂 ")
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

    async fn fallback_record_item_bytes(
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

    async fn fallback_record_item_to_file(
        &self,
        wxid: &str,
        att: &bridge_core::RecordAttachmentRef,
        parent_ctx: Option<(&str, i64, &str)>,
        dest_path: &std::path::Path,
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
                let mut file = tokio::fs::File::create(dest_path).await?;
                if self
                    .wx
                    .stream_attachment_with_meta(
                        wxid,
                        conv,
                        new_msg_id,
                        attach_id,
                        att.data_len,
                        &mut file,
                    )
                    .await
                    .is_ok()
                {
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
            return Ok(bytes.len() as u64);
        }
        bail!("record item file chunk fallback failed")
    }

    async fn download_record_item_with_parent(
        &self,
        cb: &TgCallbackQuery,
        att: &bridge_core::RecordAttachmentRef,
        parent_ctx: Option<(&str, i64, &str)>,
    ) -> Result<()> {
        let msg = cb.message.as_ref().context("missing callback")?;
        const BOT_API_LIMIT: u64 = 45 * 1024 * 1024;
        const MTPROTO_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
        let max_allowed = if self.bot_mtproto.is_some() {
            MTPROTO_LIMIT
        } else {
            BOT_API_LIMIT
        };
        ensure!(att.data_len <= max_allowed, "attachment too large");
        let wxid = self.active_wxid().await.context("offline")?;
        let _ = self
            .tg
            .answer_callback_query(&cb.id, Some("正在下载附件…"), false)
            .await;
        let kind = match att.kind.as_str() {
            "image" | "emoji" => 2,
            "video" => 4,
            _ => 8,
        };
        // Large (>45 MiB) record attachments stream to disk and upload via Bot MTProto (`v6` parity).
        if att.data_len > BOT_API_LIMIT {
            let bot_mtp = self.bot_mtproto.as_ref().context("MTProto offline")?;
            let tmp_path = std::env::temp_dir().join(format!("wx-rec-{}", uuid::Uuid::new_v4()));
            struct TempCleanup(std::path::PathBuf);
            impl Drop for TempCleanup {
                fn drop(&mut self) {
                    let _ = std::fs::remove_file(&self.0);
                }
            }
            let _cleanup = TempCleanup(tmp_path.clone());
            let written: u64 = if !att.tp_url.is_empty() {
                match self
                    .wx
                    .download_tp_media_to_file(
                        &att.tp_url,
                        &att.auth_key,
                        &att.cdn_key,
                        false,
                        &tmp_path,
                    )
                    .await
                {
                    Ok(n) if n > 0 => n,
                    _ => {
                        match self
                            .wx
                            .cdn_download_record_item_to_file(
                                &wxid,
                                kind,
                                &att.cdn_key,
                                &att.cdn_url,
                                &att.data_id,
                                att.data_len,
                                &att.full_md5,
                                &tmp_path,
                                max_allowed,
                            )
                            .await
                        {
                            Ok(n) if n > 0 => n,
                            Err(cdn_err) => {
                                self.fallback_record_item_to_file(
                                    &wxid,
                                    att,
                                    parent_ctx,
                                    &tmp_path,
                                )
                                .await
                                .map_err(|_| cdn_err)?
                            }
                            Ok(_) => bail!("empty record item"),
                        }
                    }
                }
            } else {
                match self
                    .wx
                    .cdn_download_record_item_to_file(
                        &wxid,
                        kind,
                        &att.cdn_key,
                        &att.cdn_url,
                        &att.data_id,
                        att.data_len,
                        &att.full_md5,
                        &tmp_path,
                        max_allowed,
                    )
                    .await
                {
                    Ok(n) if n > 0 => n,
                    Err(cdn_err) => {
                        self.fallback_record_item_to_file(&wxid, att, parent_ctx, &tmp_path)
                            .await
                            .map_err(|_| cdn_err)?
                    }
                    Ok(_) => bail!("empty record item"),
                }
            };
            ensure!(written > 0 && written <= max_allowed, "invalid length");
            if att.kind == "video" {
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
                        file,
                        written as usize,
                        None,
                        false,
                        duration,
                        width,
                        height,
                        thumb,
                    )
                    .await?;
            } else {
                let file = tokio::fs::File::open(&tmp_path).await?;
                bot_mtp
                    .send_large_stream(
                        msg.chat.id,
                        msg.message_thread_id.map(|id| id as i32),
                        Some(msg.message_id as i32),
                        &att.file_name,
                        file,
                        written as usize,
                        None,
                        false,
                    )
                    .await?;
            }
            return Ok(());
        }
        let bytes = if att.kind == "emoji" {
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
        if (bytes.len() as u64) > BOT_API_LIMIT {
            let bot_mtp = self.bot_mtproto.as_ref().context("MTProto offline")?;
            if att.kind == "video" {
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
                let tmp_path =
                    std::env::temp_dir().join(format!("wx-rec-vid-{}.mp4", uuid::Uuid::new_v4()));
                let written = bytes.len();
                tokio::fs::write(&tmp_path, &bytes).await?;
                let file = tokio::fs::File::open(&tmp_path).await?;
                let res = bot_mtp
                    .send_large_stream_with_video_meta(
                        msg.chat.id,
                        msg.message_thread_id.map(|id| id as i32),
                        Some(msg.message_id as i32),
                        &att.file_name,
                        file,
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
                res?;
            } else {
                bot_mtp
                    .send_large_file(
                        msg.chat.id,
                        msg.message_thread_id.map(|id| id as i32),
                        Some(msg.message_id as i32),
                        &att.file_name,
                        bytes,
                        None,
                        false,
                    )
                    .await?;
            }
            return Ok(());
        }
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
    pub(crate) async fn channel_download(&self, cb: &TgCallbackQuery, row_id: i64) -> Result<()> {
        let msg = cb.message.as_ref().context("missing callback chat")?;
        let row = self
            .store
            .get_inbox_message(row_id)
            .await?
            .context("missing channel")?;
        let binding = self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await?
            .context("unbound")?;
        ensure!(binding.enabled && binding.wxid == row.wxid, "stale binding");
        let xml = bridge_webui::extract_source_xml(row.source.as_deref()).context("missing XML")?;
        let feed = bridge_core::parse_channels_xml(&xml).context("missing XML")?;
        ensure!(!feed.object_id.is_empty(), "missing object");
        let wxid = self.active_wxid().await.context("offline")?;
        let _ = self
            .tg
            .answer_callback_query(&cb.id, Some("正在解析视频号…"), false)
            .await;
        let is_photo_card = msg.photo.is_some();
        let sender_header_html = {
            let sid = row.sender_id.as_deref().unwrap_or("").trim();
            let raw_name = row
                .sender_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(sid);
            let lbl = self
                .sender_label(
                    binding.is_room,
                    false,
                    row.direction == "outgoing",
                    raw_name,
                    &binding.title,
                    sid,
                )
                .await;
            (!lbl.trim().is_empty()).then_some(lbl)
        };
        let build_channels_caption = |is_fallback: bool| -> String {
            let prefix = sender_header_html.as_deref().unwrap_or("");
            let prefix_len = bridge_core::visible_utf16_len(prefix);
            let max_body = 960usize.saturating_sub(prefix_len).max(120);
            let body = bridge_core::format_channels_body_html_ex(
                &feed.nickname,
                &feed.description,
                feed.duration_sec,
                feed.is_live,
                is_fallback,
                max_body,
            );
            let joined = if !prefix.is_empty() && !body.is_empty() {
                format!("{prefix}\n{body}")
            } else if !body.is_empty() {
                body
            } else {
                prefix.to_string()
            };
            if joined.is_empty() {
                bridge_core::escape_html(
                    msg.caption
                        .as_deref()
                        .or(msg.text.as_deref())
                        .unwrap_or(""),
                )
            } else {
                joined
            }
        };
        let compatible = self.compatible_display(msg.chat.id).await;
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
            .effective_custom_emoji_for_chat(msg.chat.id, !compatible && emoji_enabled_cfg)
            .await;
        let fallback_links = self.resolve_emoji_fallback_links().await;
        let render_emoji_cap = |raw: &str| -> String {
            if raw.is_empty() {
                return String::new();
            }
            let rendered = bridge_core::render_wechat_emoji_html_with_fallback(
                raw,
                use_custom_emoji,
                fallback_links,
                Some(1024),
            );
            if rendered.contains("<tg-emoji") && bridge_core::visible_utf16_len(&rendered) > 1024 {
                bridge_core::strip_telegram_custom_emoji(&rendered)
            } else {
                rendered
            }
        };
        let render_emoji_fb = |raw: &str| -> String {
            let fb = bridge_core::render_wechat_emoji_fallback_html(raw, fallback_links);
            if bridge_core::visible_utf16_len(&fb) > 1024 {
                bridge_core::strip_telegram_custom_emoji(raw)
            } else {
                fb
            }
        };
        let base_caption_raw = build_channels_caption(true);
        let resolved_caption_raw = build_channels_caption(false);
        let base_caption_html = render_emoji_cap(&base_caption_raw);
        let base_caption_fb = render_emoji_fb(&base_caption_raw);
        let resolved_caption_html = render_emoji_cap(&resolved_caption_raw);
        let resolved_caption_fb = render_emoji_fb(&resolved_caption_raw);
        let update_progress = |stage: &str| {
            let tg = self.tg.clone();
            let store = self.store.clone();
            let chat_id = msg.chat.id;
            let message_id = msg.message_id;
            let cap = if base_caption_html.is_empty() {
                stage.to_string()
            } else {
                format!("{base_caption_html}\n\n{stage}")
            };
            let cap_fb = if base_caption_fb.is_empty() {
                stage.to_string()
            } else {
                format!("{base_caption_fb}\n\n{stage}")
            };
            async move {
                let opts = SendOptions {
                    raw_wechat_content: true,
                    ..Default::default()
                };
                if is_photo_card {
                    match tg.edit_message_caption(chat_id, message_id, &cap, &opts).await {
                        Ok(val) => {
                            if let Ok(m) = serde_json::from_value::<telegram::TgMessage>(val)
                                && tg.observe_custom_emoji_result(chat_id, &cap, &m)
                            {
                                let _ = store
                                    .set_kv(
                                        "telegram-emoji-probe",
                                        &tg.export_custom_emoji_cache().to_string(),
                                    )
                                    .await;
                                let _ = tg
                                    .edit_message_caption(chat_id, message_id, &cap_fb, &opts)
                                    .await;
                            }
                        }
                        Err(err)
                            if telegram::is_custom_emoji_rejected_err(&err)
                                && cap.contains("<tg-emoji") =>
                        {
                            tg.mark_custom_emoji_rejected(chat_id);
                            let _ = store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            let _ = tg
                                .edit_message_caption(chat_id, message_id, &cap_fb, &opts)
                                .await;
                        }
                        Err(_) => {}
                    }
                } else {
                    match tg.edit_message_text(chat_id, message_id, &cap, &opts).await {
                        Ok(val) => {
                            if let Ok(m) = serde_json::from_value::<telegram::TgMessage>(val)
                                && tg.observe_custom_emoji_result(chat_id, &cap, &m)
                            {
                                let _ = store
                                    .set_kv(
                                        "telegram-emoji-probe",
                                        &tg.export_custom_emoji_cache().to_string(),
                                    )
                                    .await;
                                let _ = tg
                                    .edit_message_text(chat_id, message_id, &cap_fb, &opts)
                                    .await;
                            }
                        }
                        Err(err)
                            if telegram::is_custom_emoji_rejected_err(&err)
                                && cap.contains("<tg-emoji") =>
                        {
                            tg.mark_custom_emoji_rejected(chat_id);
                            let _ = store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            let _ = tg
                                .edit_message_text(chat_id, message_id, &cap_fb, &opts)
                                .await;
                        }
                        Err(_) => {}
                    }
                }
            }
        };
        update_progress("⏳ 正在获取视频号链接…").await;
        let is_allowed_channels_host = |url: &reqwest::Url| -> bool {
            let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
            matches!(url.scheme(), "https" | "http")
                && ["qq.com", "qpic.cn", "qlogo.cn", "wechat.com"]
                    .iter()
                    .any(|h| host == *h || host.ends_with(&format!(".{h}")))
        };
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()?;
        let http_media = reqwest::Client::builder()
            .read_timeout(Duration::from_secs(90))
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() >= 5 {
                    attempt.error("too many redirects")
                } else if !is_allowed_channels_host(attempt.url()) {
                    attempt.error("invalid redirect media host")
                } else {
                    attempt.follow()
                }
            }))
            .build()?;
        let detail: serde_json::Value = http
            .post(format!(
                "{}/Finder/GetCommentDetail",
                self.cfg.wx_server_url.trim_end_matches('/')
            ))
            .json(&serde_json::json!({
                "Wxid": wxid,
                "ObjectId": feed.object_id,
                "ObjectNonceId": feed.object_nonce_id
            }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        ensure!(
            detail.get("Code").and_then(|v| v.as_i64()).unwrap_or(0) == 0,
            "Finder/GetCommentDetail rejected"
        );
        let media_list = detail["Data"]["media"]
            .as_array()
            .or_else(|| detail["Data"]["objectDesc"]["media"].as_array());
        let media = media_list
            .and_then(|arr| arr.first())
            .unwrap_or(&detail["Data"]["media"][0]);
        let media_type = media["mediaType"].as_i64().unwrap_or(4);
        // Handle image-post Channels (`mediaType == 2`) (`v6:WechatChannels.ts` parity).
        if media_type == 2 {
            let items: Vec<&serde_json::Value> = media_list
                .map(|arr| arr.iter().take(9).collect())
                .unwrap_or_else(|| vec![media]);
            let mut images = Vec::new();
            for item in items {
                let mut img_link = match item["url"].as_str().filter(|s| !s.is_empty()) {
                    Some(u) => u.to_owned(),
                    None => continue,
                };
                if let Some(tok) = item["urlToken"]
                    .as_str()
                    .filter(|v| !v.is_empty() && !img_link.contains(*v))
                {
                    img_link.push(if img_link.contains('?') { '&' } else { '?' });
                    img_link.push_str(tok.trim_start_matches(['?', '&']));
                }
                let Ok(img_url) = reqwest::Url::parse(&img_link) else {
                    continue;
                };
                let img_host = img_url.host_str().unwrap_or_default();
                if !matches!(img_url.scheme(), "https" | "http")
                    || !["qq.com", "qpic.cn", "qlogo.cn", "wechat.com"]
                        .iter()
                        .any(|h| img_host == *h || img_host.ends_with(&format!(".{h}")))
                {
                    continue;
                }
                if let Ok(mut r) = http.get(img_url).send().await
                    && r.status().is_success()
                {
                    let mut buf = Vec::new();
                    let mut ok = true;
                    while let Ok(Some(chunk)) = r.chunk().await {
                        if buf.len() + chunk.len() > 15 * 1024 * 1024 {
                            ok = false;
                            break;
                        }
                        buf.extend_from_slice(&chunk);
                    }
                    if ok && !buf.is_empty() {
                        images.push(buf);
                    }
                }
            }
            ensure!(!images.is_empty(), "视频号图片下载失败");
            let opts = SendOptions {
                topic_id: msg.message_thread_id,
                reply_to_message_id: Some(msg.message_id),
                raw_wechat_content: true,
                ..Default::default()
            };
            let cap_res = (!resolved_caption_html.is_empty())
                .then_some(resolved_caption_html.as_str());
            let cap_res_fb =
                (!resolved_caption_fb.is_empty()).then_some(resolved_caption_fb.as_str());
            if images.len() == 1 {
                let img = images.remove(0);
                match self
                    .tg
                    .send_photo(msg.chat.id, "channels.jpg", img.clone(), cap_res, &opts)
                    .await
                {
                    Ok(sent_m) => {
                        if let Some(c) = cap_res
                            && self.tg.observe_custom_emoji_result(msg.chat.id, c, &sent_m)
                        {
                            let _ = self
                                .store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &self.tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            if let Some(fb) = cap_res_fb {
                                let _ = self
                                    .tg
                                    .edit_message_caption(msg.chat.id, sent_m.message_id, fb, &opts)
                                    .await;
                            }
                        }
                    }
                    Err(err)
                        if telegram::is_custom_emoji_rejected_err(&err)
                            && cap_res.is_some_and(|c| c.contains("<tg-emoji")) =>
                    {
                        self.tg.mark_custom_emoji_rejected(msg.chat.id);
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        self.tg
                            .send_photo(msg.chat.id, "channels.jpg", img, cap_res_fb, &opts)
                            .await?;
                    }
                    Err(err) => return Err(err.into()),
                }
            } else {
                match self
                    .tg
                    .send_photo_album_with_caption(msg.chat.id, images.clone(), cap_res, &opts)
                    .await
                {
                    Ok(sent_list) => {
                        if let Some(first_m) = sent_list.first()
                            && let Some(c) = cap_res
                            && self.tg.observe_custom_emoji_result(msg.chat.id, c, first_m)
                        {
                            let _ = self
                                .store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &self.tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            if let Some(fb) = cap_res_fb {
                                let _ = self
                                    .tg
                                    .edit_message_caption(
                                        msg.chat.id,
                                        first_m.message_id,
                                        fb,
                                        &opts,
                                    )
                                    .await;
                            }
                        }
                    }
                    Err(err)
                        if telegram::is_custom_emoji_rejected_err(&err)
                            && cap_res.is_some_and(|c| c.contains("<tg-emoji")) =>
                    {
                        self.tg.mark_custom_emoji_rejected(msg.chat.id);
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        self.tg
                            .send_photo_album_with_caption(msg.chat.id, images, cap_res_fb, &opts)
                            .await?;
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            let restore_opts = SendOptions {
                raw_wechat_content: true,
                ..Default::default()
            };
            if is_photo_card {
                match self
                    .tg
                    .edit_message_caption(
                        msg.chat.id,
                        msg.message_id,
                        &base_caption_html,
                        &restore_opts,
                    )
                    .await
                {
                    Ok(val) => {
                        if let Ok(m) = serde_json::from_value::<telegram::TgMessage>(val)
                            && self
                                .tg
                                .observe_custom_emoji_result(msg.chat.id, &base_caption_html, &m)
                        {
                            let _ = self
                                .store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &self.tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            let _ = self
                                .tg
                                .edit_message_caption(
                                    msg.chat.id,
                                    msg.message_id,
                                    &base_caption_fb,
                                    &restore_opts,
                                )
                                .await;
                        }
                    }
                    Err(err)
                        if telegram::is_custom_emoji_rejected_err(&err)
                            && base_caption_html.contains("<tg-emoji") =>
                    {
                        self.tg.mark_custom_emoji_rejected(msg.chat.id);
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        let _ = self
                            .tg
                            .edit_message_caption(
                                msg.chat.id,
                                msg.message_id,
                                &base_caption_fb,
                                &restore_opts,
                            )
                            .await;
                    }
                    Err(_) => {}
                }
            } else {
                match self
                    .tg
                    .edit_message_text(
                        msg.chat.id,
                        msg.message_id,
                        &base_caption_html,
                        &restore_opts,
                    )
                    .await
                {
                    Ok(val) => {
                        if let Ok(m) = serde_json::from_value::<telegram::TgMessage>(val)
                            && self
                                .tg
                                .observe_custom_emoji_result(msg.chat.id, &base_caption_html, &m)
                        {
                            let _ = self
                                .store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &self.tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            let _ = self
                                .tg
                                .edit_message_text(
                                    msg.chat.id,
                                    msg.message_id,
                                    &base_caption_fb,
                                    &restore_opts,
                                )
                                .await;
                        }
                    }
                    Err(err)
                        if telegram::is_custom_emoji_rejected_err(&err)
                            && base_caption_html.contains("<tg-emoji") =>
                    {
                        self.tg.mark_custom_emoji_rejected(msg.chat.id);
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        let _ = self
                            .tg
                            .edit_message_text(
                                msg.chat.id,
                                msg.message_id,
                                &base_caption_fb,
                                &restore_opts,
                            )
                            .await;
                    }
                    Err(_) => {}
                }
            }
            return Ok(());
        }
        let max = if self.bot_mtproto.is_some() { 512 } else { 48 } * 1024 * 1024;
        let selected = select_channels_download_target(media, max as u64)
            .context("missing URL")?;
        let url = reqwest::Url::parse(&selected.url)?;
        ensure!(is_allowed_channels_host(&url), "invalid media host");
        update_progress("⏳ 正在下载并解密视频…").await;
        // Stream video directly to a temp file to avoid holding 512 MiB in RAM (`v6` parity).
        let tmp_path = std::env::temp_dir().join(format!("wx-channels-{}.mp4", uuid::Uuid::new_v4()));
        struct TempCleanup(std::path::PathBuf);
        impl Drop for TempCleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = TempCleanup(tmp_path.clone());
        let mut resp = http_media.get(url).send().await?.error_for_status()?;
        let total_size = resp.content_length().unwrap_or(0) as usize;
        let mut written: usize = 0;
        let mut last_pct: usize = 0;
        let mut last_tick = std::time::Instant::now();
        {
            use tokio::io::AsyncWriteExt;
            let mut file = tokio::fs::File::create(&tmp_path).await?;
            while let Some(chunk) = resp.chunk().await? {
                ensure!(written + chunk.len() <= max, "video too large");
                file.write_all(&chunk).await?;
                written += chunk.len();
                if total_size > 0 && last_tick.elapsed() >= Duration::from_secs(2) {
                    let pct = ((written * 100) / total_size).min(99);
                    if pct >= last_pct + 15 {
                        last_pct = pct;
                        last_tick = std::time::Instant::now();
                        let filled = (pct / 10).min(10);
                        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(10 - filled));
                        let mb_done = written as f64 / (1024.0 * 1024.0);
                        let mb_all = total_size as f64 / (1024.0 * 1024.0);
                        update_progress(&format!(
                            "⏳ 下载中 <code>[{bar}] {pct}% ({mb_done:.1} / {mb_all:.1} MB)</code>"
                        ))
                        .await;
                    }
                }
            }
            file.flush().await?;
        }
        ensure!(written >= 16, "invalid MP4");
        // Decrypt the first 131,072 bytes (64 * 2048) in-place on disk if obfuscated.
        {
            use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
            let mut file = tokio::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&tmp_path)
                .await?;
            let prefix_len = written.min(64 * 2048);
            let mut prefix = vec![0u8; prefix_len];
            file.read_exact(&mut prefix).await?;
            let has_ftyp = |buf: &[u8]| {
                buf[..buf.len().min(32)]
                    .windows(4)
                    .any(|w| w == b"ftyp")
            };
            if !has_ftyp(&prefix) {
                let key = media["decodeKey"]
                    .as_u64()
                    .or_else(|| media["decodeKey"].as_str()?.parse().ok())
                    .context("missing decode key")?;
                decode_prefix(&mut prefix, key);
                ensure!(has_ftyp(&prefix), "invalid MP4");
                file.seek(std::io::SeekFrom::Start(0)).await?;
                file.write_all(&prefix).await?;
                file.flush().await?;
            }
        }
        update_progress("⏳ 正在上传到 Telegram…").await;
        let duration = selected
            .duration
            .filter(|&d| d > 0)
            .or_else(|| media["videoPlayLen"].as_u64().map(|n| n as u32).filter(|&d| d > 0));
        let width = selected
            .width
            .filter(|&w| w > 0)
            .or_else(|| {
                media["width"]
                    .as_u64()
                    .or_else(|| media["width"].as_f64().map(|v| v as u64))
                    .map(|n| n as u32)
                    .filter(|&n| n > 0)
            });
        let height = selected
            .height
            .filter(|&h| h > 0)
            .or_else(|| {
                media["height"]
                    .as_u64()
                    .or_else(|| media["height"].as_f64().map(|v| v as u64))
                    .map(|n| n as u32)
                    .filter(|&n| n > 0)
            });
        let fresh_cover_url = {
            let base = media["coverUrl"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(|s| (s.trim(), media["coverUrlToken"].as_str().unwrap_or("").trim()))
                .or_else(|| {
                    media["thumbUrl"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| (s.trim(), media["thumbUrlToken"].as_str().unwrap_or("").trim()))
                });
            match base {
                Some((u, tok)) if !tok.is_empty() && !u.contains(tok) => {
                    let clean_tok = tok.trim_start_matches(['?', '&']);
                    if clean_tok.is_empty() {
                        u.to_string()
                    } else if u.contains('?') {
                        let sep = if u.ends_with('?') || u.ends_with('&') {
                            ""
                        } else {
                            "&"
                        };
                        format!("{u}{sep}{clean_tok}")
                    } else {
                        format!("{u}?{clean_tok}")
                    }
                }
                Some((u, _)) => u.to_string(),
                None => feed.cover_url.clone(),
            }
        };
        let raw_cover = if !fresh_cover_url.is_empty() {
            match cover(&fresh_cover_url).await {
                Some(b) => Some(b),
                None if fresh_cover_url != feed.cover_url && !feed.cover_url.is_empty() => {
                    cover(&feed.cover_url).await
                }
                None => None,
            }
        } else {
            None
        };
        let cover_bytes = raw_cover
            .as_deref()
            .and_then(bridge_media::prepare_video_cover_jpeg)
            .or(raw_cover);
        let thumb_bytes = cover_bytes
            .as_deref()
            .and_then(bridge_media::prepare_video_thumb_jpeg);
        let final_caption =
            (!resolved_caption_html.is_empty()).then_some(resolved_caption_html.clone());
        let final_caption_fb =
            (!resolved_caption_fb.is_empty()).then_some(resolved_caption_fb.clone());
        let opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
            raw_wechat_content: true,
            ..Default::default()
        };
        let restore_base_card = async {
            let restore_opts = SendOptions {
                raw_wechat_content: true,
                ..Default::default()
            };
            if is_photo_card {
                match self
                    .tg
                    .edit_message_caption(
                        msg.chat.id,
                        msg.message_id,
                        &base_caption_html,
                        &restore_opts,
                    )
                    .await
                {
                    Ok(val) => {
                        if let Ok(m) = serde_json::from_value::<telegram::TgMessage>(val)
                            && self
                                .tg
                                .observe_custom_emoji_result(msg.chat.id, &base_caption_html, &m)
                        {
                            let _ = self
                                .store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &self.tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            let _ = self
                                .tg
                                .edit_message_caption(
                                    msg.chat.id,
                                    msg.message_id,
                                    &base_caption_fb,
                                    &restore_opts,
                                )
                                .await;
                        }
                    }
                    Err(err)
                        if telegram::is_custom_emoji_rejected_err(&err)
                            && base_caption_html.contains("<tg-emoji") =>
                    {
                        self.tg.mark_custom_emoji_rejected(msg.chat.id);
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        let _ = self
                            .tg
                            .edit_message_caption(
                                msg.chat.id,
                                msg.message_id,
                                &base_caption_fb,
                                &restore_opts,
                            )
                            .await;
                    }
                    Err(_) => {}
                }
            } else {
                match self
                    .tg
                    .edit_message_text(
                        msg.chat.id,
                        msg.message_id,
                        &base_caption_html,
                        &restore_opts,
                    )
                    .await
                {
                    Ok(val) => {
                        if let Ok(m) = serde_json::from_value::<telegram::TgMessage>(val)
                            && self
                                .tg
                                .observe_custom_emoji_result(msg.chat.id, &base_caption_html, &m)
                        {
                            let _ = self
                                .store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &self.tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            let _ = self
                                .tg
                                .edit_message_text(
                                    msg.chat.id,
                                    msg.message_id,
                                    &base_caption_fb,
                                    &restore_opts,
                                )
                                .await;
                        }
                    }
                    Err(err)
                        if telegram::is_custom_emoji_rejected_err(&err)
                            && base_caption_html.contains("<tg-emoji") =>
                    {
                        self.tg.mark_custom_emoji_rejected(msg.chat.id);
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        let _ = self
                            .tg
                            .edit_message_text(
                                msg.chat.id,
                                msg.message_id,
                                &base_caption_fb,
                                &restore_opts,
                            )
                            .await;
                    }
                    Err(_) => {}
                }
            }
        };
        if written > 48 * 1024 * 1024 {
            let file = tokio::fs::File::open(&tmp_path).await?;
            let (sent_mid, emoji_stripped) = self
                .bot_mtproto
                .as_ref()
                .context("MTProto offline")?
                .send_large_stream_checked(
                    msg.chat.id,
                    msg.message_thread_id.map(|id| id as i32),
                    Some(msg.message_id as i32),
                    "channels.mp4",
                    file,
                    written,
                    final_caption.as_deref(),
                    final_caption_fb.as_deref(),
                    false,
                    true,
                    duration,
                    width,
                    height,
                    thumb_bytes.clone(),
                )
                .await?;
            if emoji_stripped {
                self.tg.mark_custom_emoji_rejected(msg.chat.id);
                let _ = self
                    .store
                    .set_kv(
                        "telegram-emoji-probe",
                        &self.tg.export_custom_emoji_cache().to_string(),
                    )
                    .await;
            }
            if sent_mid > 0
                && let Ok(Some(mut orig_link)) =
                    self.store.find_link_by_tg(msg.chat.id, msg.message_id).await
            {
                orig_link.tg_message_id = sent_mid as i64;
                orig_link.created_at = chrono::Utc::now().timestamp();
                let _ = self.store.save_message_link(&orig_link).await;
            }
            restore_base_card.await;
        } else if is_photo_card {
            let bytes = tokio::fs::read(&tmp_path).await?;
            // Exact `origin/v6` UX: replace cover preview in-place via `editMessageMedia`
            // with `width`/`height`/`thumbnail` (<=320px) / `cover` (HD) and `show_caption_above_media: true`.
            let edit_opts = SendOptions {
                raw_wechat_content: true,
                ..Default::default()
            };
            let edit_res = match self
                .tg
                .edit_message_media_video_full(
                    msg.chat.id,
                    msg.message_id,
                    "channels.mp4",
                    bytes.clone(),
                    duration,
                    width,
                    height,
                    thumb_bytes.clone(),
                    cover_bytes.clone(),
                    final_caption.as_deref(),
                    &edit_opts,
                )
                .await
            {
                Ok(val) => {
                    if let Some(c) = final_caption.as_deref()
                        && let Ok(m) = serde_json::from_value::<telegram::TgMessage>(val.clone())
                        && self.tg.observe_custom_emoji_result(msg.chat.id, c, &m)
                    {
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        if let Some(fb) = final_caption_fb.as_deref() {
                            let _ = self
                                .tg
                                .edit_message_caption(msg.chat.id, msg.message_id, fb, &edit_opts)
                                .await;
                        }
                    }
                    Ok(val)
                }
                Err(ref err)
                    if telegram::is_custom_emoji_rejected_err(err)
                        && final_caption.as_deref().is_some_and(|c| c.contains("<tg-emoji")) =>
                {
                    self.tg.mark_custom_emoji_rejected(msg.chat.id);
                    let _ = self
                        .store
                        .set_kv(
                            "telegram-emoji-probe",
                            &self.tg.export_custom_emoji_cache().to_string(),
                        )
                        .await;
                    self.tg
                        .edit_message_media_video_full(
                            msg.chat.id,
                            msg.message_id,
                            "channels.mp4",
                            bytes.clone(),
                            duration,
                            width,
                            height,
                            thumb_bytes.clone(),
                            cover_bytes.clone(),
                            final_caption_fb.as_deref(),
                            &edit_opts,
                        )
                        .await
                }
                Err(err) => Err(err),
            };
            if edit_res.is_err() {
                let sent = match self
                    .tg
                    .send_video_full(
                        msg.chat.id,
                        "channels.mp4",
                        bytes.clone(),
                        duration,
                        width,
                        height,
                        thumb_bytes.clone(),
                        cover_bytes.clone(),
                        final_caption.as_deref(),
                        &opts,
                    )
                    .await
                {
                    Ok(m) => {
                        if let Some(c) = final_caption.as_deref()
                            && self.tg.observe_custom_emoji_result(msg.chat.id, c, &m)
                        {
                            let _ = self
                                .store
                                .set_kv(
                                    "telegram-emoji-probe",
                                    &self.tg.export_custom_emoji_cache().to_string(),
                                )
                                .await;
                            if let Some(fb) = final_caption_fb.as_deref() {
                                let _ = self
                                    .tg
                                    .edit_message_caption(msg.chat.id, m.message_id, fb, &opts)
                                    .await;
                            }
                        }
                        m
                    }
                    Err(ref err)
                        if telegram::is_custom_emoji_rejected_err(err)
                            && final_caption
                                .as_deref()
                                .is_some_and(|c| c.contains("<tg-emoji")) =>
                    {
                        self.tg.mark_custom_emoji_rejected(msg.chat.id);
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        self.tg
                            .send_video_full(
                                msg.chat.id,
                                "channels.mp4",
                                bytes,
                                duration,
                                width,
                                height,
                                thumb_bytes.clone(),
                                cover_bytes,
                                final_caption_fb.as_deref(),
                                &opts,
                            )
                            .await?
                    }
                    Err(err) => return Err(err.into()),
                };
                if sent.message_id > 0
                    && let Ok(Some(mut orig_link)) =
                        self.store.find_link_by_tg(msg.chat.id, msg.message_id).await
                {
                    orig_link.tg_message_id = sent.message_id;
                    orig_link.created_at = chrono::Utc::now().timestamp();
                    let _ = self.store.save_message_link(&orig_link).await;
                }
                restore_base_card.await;
            }
        } else {
            let bytes = tokio::fs::read(&tmp_path).await?;
            let sent = match self
                .tg
                .send_video_full(
                    msg.chat.id,
                    "channels.mp4",
                    bytes.clone(),
                    duration,
                    width,
                    height,
                    thumb_bytes.clone(),
                    cover_bytes.clone(),
                    final_caption.as_deref(),
                    &opts,
                )
                .await
            {
                Ok(m) => {
                    if let Some(c) = final_caption.as_deref()
                        && self.tg.observe_custom_emoji_result(msg.chat.id, c, &m)
                    {
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        if let Some(fb) = final_caption_fb.as_deref() {
                            let _ = self
                                .tg
                                .edit_message_caption(msg.chat.id, m.message_id, fb, &opts)
                                .await;
                        }
                    }
                    m
                }
                Err(ref err)
                    if telegram::is_custom_emoji_rejected_err(err)
                        && final_caption.as_deref().is_some_and(|c| c.contains("<tg-emoji")) =>
                {
                    self.tg.mark_custom_emoji_rejected(msg.chat.id);
                    let _ = self
                        .store
                        .set_kv(
                            "telegram-emoji-probe",
                            &self.tg.export_custom_emoji_cache().to_string(),
                        )
                        .await;
                    self.tg
                        .send_video_full(
                            msg.chat.id,
                            "channels.mp4",
                            bytes,
                            duration,
                            width,
                            height,
                            thumb_bytes,
                            cover_bytes,
                            final_caption_fb.as_deref(),
                            &opts,
                        )
                        .await?
                }
                Err(err) => return Err(err.into()),
            };
            if sent.message_id > 0
                && let Ok(Some(mut orig_link)) =
                    self.store.find_link_by_tg(msg.chat.id, msg.message_id).await
            {
                orig_link.tg_message_id = sent.message_id;
                orig_link.created_at = chrono::Utc::now().timestamp();
                let _ = self.store.save_message_link(&orig_link).await;
            }
            restore_base_card.await;
        }
        Ok(())
    }

    pub(crate) async fn restore_channel_error_card(
        &self,
        m: &telegram::TgMessage,
        row_id: i64,
        retry_cb: &str,
        err: &anyhow::Error,
    ) {
        let retry_kb = telegram::InlineKeyboardMarkup::single_row(vec![
            telegram::InlineButton::callback("🔄 重试解析视频", retry_cb).with_style("primary"),
        ]);
        let reason = err.to_string();
        let err_line = if reason.trim().is_empty() {
            "解析失败：原消息已过期或接口不可用".to_string()
        } else {
            format!("解析失败: {}", bridge_core::escape_html(reason.trim()))
        };
        let rebuilt_base = if let Ok(Some(row)) = self.store.get_inbox_message(row_id).await
            && let Some(xml) = bridge_webui::extract_source_xml(row.source.as_deref())
            && let Some(ch) = bridge_core::parse_channels_xml(&xml)
        {
            let body = bridge_core::format_channels_body_html_ex(
                &ch.nickname,
                &ch.description,
                ch.duration_sec,
                ch.is_live,
                true,
                920,
            );
            if !body.is_empty() {
                let is_room =
                    row.wxid.ends_with("@chatroom") || row.wxid.ends_with("@im.chatroom");
                if is_room
                    && let Some(sn) = row
                        .sender_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    Some(format!(
                        "<a href=\"https://wx.invalid\">{}</a>\n{body}",
                        bridge_core::escape_html(sn)
                    ))
                } else {
                    Some(body)
                }
            } else {
                None
            }
        } else {
            None
        };
        let raw_cap = if let Some(structured) = rebuilt_base {
            format!("{structured}\n\n{err_line}")
        } else {
            let base = m
                .caption
                .as_deref()
                .or(m.text.as_deref())
                .unwrap_or("")
                .split("\n\n⏳ ")
                .next()
                .unwrap_or("")
                .split("\n\n解析失败")
                .next()
                .unwrap_or("");
            if base.is_empty() {
                err_line
            } else {
                format!("{}\n\n{err_line}", bridge_core::escape_html(base))
            }
        };
        let compatible = self.compatible_display(m.chat.id).await;
        let emoji_enabled_cfg =
            bridge_webui::v6_setting(self.store.as_ref(), "WECHAT_CUSTOM_EMOJI_ENABLED")
                .await
                .ok()
                .flatten()
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
                .unwrap_or(true);
        let use_custom_emoji = self
            .effective_custom_emoji_for_chat(m.chat.id, !compatible && emoji_enabled_cfg)
            .await;
        let fallback_links = self.resolve_emoji_fallback_links().await;
        let cap = bridge_core::render_wechat_emoji_html_with_fallback(
            &raw_cap,
            use_custom_emoji,
            fallback_links,
            Some(1024),
        );
        let cap_fb = bridge_core::render_wechat_emoji_fallback_html(&raw_cap, fallback_links);
        let opts = SendOptions {
            reply_markup: Some(retry_kb),
            raw_wechat_content: true,
            ..Default::default()
        };
        let edited = if m.photo.is_some() {
            match self
                .tg
                .edit_message_caption(m.chat.id, m.message_id, &cap, &opts)
                .await
            {
                Ok(val) => {
                    if let Ok(parsed) = serde_json::from_value::<telegram::TgMessage>(val)
                        && self.tg.observe_custom_emoji_result(m.chat.id, &cap, &parsed)
                    {
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        let _ = self
                            .tg
                            .edit_message_caption(m.chat.id, m.message_id, &cap_fb, &opts)
                            .await;
                    }
                    true
                }
                Err(err)
                    if telegram::is_custom_emoji_rejected_err(&err) && cap.contains("<tg-emoji") =>
                {
                    self.tg.mark_custom_emoji_rejected(m.chat.id);
                    let _ = self
                        .store
                        .set_kv(
                            "telegram-emoji-probe",
                            &self.tg.export_custom_emoji_cache().to_string(),
                        )
                        .await;
                    self.tg
                        .edit_message_caption(m.chat.id, m.message_id, &cap_fb, &opts)
                        .await
                        .is_ok()
                }
                Err(_) => false,
            }
        } else {
            match self
                .tg
                .edit_message_text(m.chat.id, m.message_id, &cap, &opts)
                .await
            {
                Ok(val) => {
                    if let Ok(parsed) = serde_json::from_value::<telegram::TgMessage>(val)
                        && self.tg.observe_custom_emoji_result(m.chat.id, &cap, &parsed)
                    {
                        let _ = self
                            .store
                            .set_kv(
                                "telegram-emoji-probe",
                                &self.tg.export_custom_emoji_cache().to_string(),
                            )
                            .await;
                        let _ = self
                            .tg
                            .edit_message_text(m.chat.id, m.message_id, &cap_fb, &opts)
                            .await;
                    }
                    true
                }
                Err(err)
                    if telegram::is_custom_emoji_rejected_err(&err) && cap.contains("<tg-emoji") =>
                {
                    self.tg.mark_custom_emoji_rejected(m.chat.id);
                    let _ = self
                        .store
                        .set_kv(
                            "telegram-emoji-probe",
                            &self.tg.export_custom_emoji_cache().to_string(),
                        )
                        .await;
                    self.tg
                        .edit_message_text(m.chat.id, m.message_id, &cap_fb, &opts)
                        .await
                        .is_ok()
                }
                Err(_) => false,
            }
        };
        if !edited {
            let _ = self
                .tg
                .edit_message_reply_markup(m.chat.id, m.message_id, opts.reply_markup.as_ref())
                .await;
        }
    }
}

struct SelectedChannelsTarget {
    url: String,
    width: Option<u32>,
    height: Option<u32>,
    duration: Option<u32>,
}

fn json_num_f64(v: &serde_json::Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_u64().map(|n| n as f64))
        .or_else(|| v.as_i64().map(|n| n as f64))
        .unwrap_or(0.0)
}

fn estimate_spec_bytes(spec: &serde_json::Value, duration_sec: f64) -> u64 {
    let file_size = spec.get("fileSize").and_then(|v| v.as_u64()).unwrap_or(0);
    if file_size > 0 {
        return file_size;
    }
    let dur_ms = spec.get("durationMs").map(json_num_f64).unwrap_or(0.0);
    let dur = if dur_ms > 0.0 {
        dur_ms / 1000.0
    } else {
        duration_sec
    };
    let v_br = spec.get("videoBitrate").map(json_num_f64).unwrap_or(0.0);
    let br = spec.get("bitRate").map(json_num_f64).unwrap_or(0.0);
    let kbps = if v_br > 0.0 {
        v_br
    } else if br > 0.0 {
        br * 8.0
    } else {
        0.0
    };
    if dur <= 0.0 || kbps <= 0.0 {
        return 0;
    }
    ((kbps * 1000.0 / 8.0) * dur * 1.15).ceil() as u64
}

/// Port of `v6:WechatChannels.ts:selectChannelsDownloadTarget` (H.264 priority, resolution + bitrate
/// scoring, bitrate/duration byte estimation, and spec dimension/duration fallback).
fn select_channels_download_target(
    media: &serde_json::Value,
    max_bytes: u64,
) -> Option<SelectedChannelsTarget> {
    let mut base = media["url"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    if let Some(tok) = media["urlToken"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty() && !base.contains(*v))
    {
        if tok.starts_with('&') || tok.starts_with('?') {
            if base.contains('?') {
                base.push('&');
                base.push_str(tok.trim_start_matches(['?', '&']));
            } else {
                base.push('?');
                base.push_str(tok.trim_start_matches(['?', '&']));
            }
        } else {
            base.push(if base.contains('?') { '&' } else { '?' });
            base.push_str(tok);
        }
    }
    let media_dur = json_num_f64(&media["videoPlayLen"]).round().max(0.0);
    let media_w = json_num_f64(&media["width"]).round().max(0.0) as u32;
    let media_h = json_num_f64(&media["height"]).round().max(0.0) as u32;

    let specs = media
        .get("specs")
        .or_else(|| media.get("spec"))
        .and_then(|v| v.as_array());
    if let Some(arr) = specs {
        let score_spec = |s: &serde_json::Value| -> i128 {
            let w = json_num_f64(&s["width"]).round().max(0.0) as i128;
            let h = json_num_f64(&s["height"]).round().max(0.0) as i128;
            let v_br = json_num_f64(&s["videoBitrate"]).round().max(0.0) as i128;
            let br = json_num_f64(&s["bitRate"]).round().max(0.0) as i128;
            let rate = if v_br > 0 { v_br } else { br };
            let order_bonus = -s.get("levelOrder").and_then(|v| v.as_i64()).unwrap_or(0) as i128;
            w * h * 1000 + rate * 10 + order_bonus
        };
        let mut h264: Vec<&serde_json::Value> = Vec::new();
        let mut h265: Vec<&serde_json::Value> = Vec::new();
        for s in arr {
            if s.get("fileFormat")
                .and_then(|v| v.as_str())
                .is_none_or(|f| f.trim().is_empty())
            {
                continue;
            }
            let coding = s
                .get("codingFormat")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let flag = s
                .get("fileFormat")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if coding == "h264" || (coding.is_empty() && flag.contains("h264")) {
                h264.push(s);
            } else {
                h265.push(s);
            }
        }
        h264.sort_by_key(|s| std::cmp::Reverse(score_spec(s)));
        h265.sort_by_key(|s| std::cmp::Reverse(score_spec(s)));
        fn pick_from<'a>(
            list: &[&'a serde_json::Value],
            media_dur: f64,
            max_bytes: u64,
        ) -> Option<&'a serde_json::Value> {
            if list.is_empty() {
                return None;
            }
            const PREFERRED_BOT_API_MAX: u64 = 48 * 1024 * 1024;
            let preferred_cap = max_bytes.min(PREFERRED_BOT_API_MAX);
            list.iter()
                .copied()
                .find(|s| {
                    let est = estimate_spec_bytes(s, media_dur);
                    est == 0 || est <= preferred_cap
                })
                .or_else(|| {
                    list.iter().copied().find(|s| {
                        let est = estimate_spec_bytes(s, media_dur);
                        est == 0 || est <= max_bytes
                    })
                })
                .or_else(|| list.last().copied())
        }
        if let Some(chosen) =
            pick_from(&h264, media_dur, max_bytes).or_else(|| pick_from(&h265, media_dur, max_bytes))
        {
            let flag = chosen["fileFormat"].as_str().unwrap_or("").trim();
            let url = if !flag.is_empty() && !base.contains("X-snsvideoflag=") {
                if let Ok(mut parsed) = reqwest::Url::parse(&base) {
                    parsed
                        .query_pairs_mut()
                        .append_pair("X-snsvideoflag", flag);
                    parsed.to_string()
                } else {
                    let sep = if base.contains('?') { '&' } else { '?' };
                    format!("{base}{sep}X-snsvideoflag={flag}")
                }
            } else {
                base
            };
            let w = json_num_f64(&chosen["width"]).round().max(0.0) as u32;
            let h = json_num_f64(&chosen["height"]).round().max(0.0) as u32;
            let dur_ms = json_num_f64(&chosen["durationMs"]);
            let dur = if dur_ms > 0.0 {
                (dur_ms / 1000.0).round() as u32
            } else {
                media_dur as u32
            };
            return Some(SelectedChannelsTarget {
                url,
                width: (w > 0).then_some(w).or((media_w > 0).then_some(media_w)),
                height: (h > 0).then_some(h).or((media_h > 0).then_some(media_h)),
                duration: (dur > 0).then_some(dur),
            });
        }
    }

    Some(SelectedChannelsTarget {
        url: base,
        width: (media_w > 0).then_some(media_w),
        height: (media_h > 0).then_some(media_h),
        duration: (media_dur as u32 > 0).then_some(media_dur as u32),
    })
}

fn is_raster_image_magic(data: &[u8]) -> bool {
    if data.len() < 12 {
        return false;
    }
    (data[0] == 0xFF && data[1] == 0xD8)
        || data.starts_with(b"\x89PNG")
        || data.starts_with(b"GIF8")
        || (&data[0..4] == b"RIFF" && &data[8..12] == b"WEBP")
}

fn normalize_article_cover_url(raw: &str) -> Option<reqwest::Url> {
    if raw.len() > 4096 || raw.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return None;
    }
    let mut url = reqwest::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if !matches!(host.as_str(), "mmbiz.qpic.cn" | "mmbiz.qlogo.cn") {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_fragment(None);
    Some(url)
}

fn normalize_channels_cover_url(raw: &str) -> Option<reqwest::Url> {
    if raw.len() > 4096 || raw.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return None;
    }
    let mut url = reqwest::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let allowed = ["qpic.cn", "qlogo.cn", "qq.com", "wechat.com"]
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")));
    if !allowed {
        return None;
    }
    url.set_scheme("https").ok()?;
    url.set_fragment(None);
    Some(url)
}

async fn fetch_cover_bounded(
    raw: &str,
    normalize: fn(&str) -> Option<reqwest::Url>,
    max_bytes: usize,
    max_pixels: u64,
    max_dim: u32,
    quality: u8,
) -> Option<Vec<u8>> {
    let mut url = normalize(raw)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let mut response = None;
    for _hop in 0..4 {
        let resp = client.get(url.clone()).send().await.ok()?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())?;
            let joined = url.join(loc).ok()?;
            url = normalize(joined.as_str())?;
            continue;
        }
        if status != 200 {
            return None;
        }
        response = Some(resp);
        break;
    }
    let mut resp = response?;
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if data.len() + chunk.len() > max_bytes {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    if !is_raster_image_magic(&data) {
        return None;
    }
    tokio::task::spawn_blocking(move || {
        let reader = image::ImageReader::new(std::io::Cursor::new(&data))
            .with_guessed_format()
            .ok()?;
        let (w, h) = reader.into_dimensions().ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        if u64::from(w) * u64::from(h) > max_pixels || w.max(h) > w.min(h).saturating_mul(20) {
            return None;
        }
        let _ = quality;
        bridge_media::prepare_record_preview_jpeg_bounded(&data, max_dim).ok()
    })
    .await
    .ok()
    .flatten()
}

/// Official-account article cover loader matching `v6:ArticleCover.ts` (`mmbiz.qpic.cn` / `mmbiz.qlogo.cn`,
/// ≤4 host-validated redirects, ≤3 MiB, ≤8M pixels, aspect ratio ≤20:1, white-bg JPEG ≤1200px).
pub(crate) async fn article_cover(raw: &str) -> Option<Vec<u8>> {
    fetch_cover_bounded(
        raw,
        normalize_article_cover_url,
        3 * 1024 * 1024,
        8_000_000,
        1200,
        84,
    )
    .await
}

fn normalize_red_packet_cover_url(raw: &str) -> Option<reqwest::Url> {
    let normalized = bridge_core::normalize_red_packet_cover_url(raw)?;
    reqwest::Url::parse(&normalized).ok()
}

/// Red-packet custom cover loader matching `v6:RedPacketCover.ts` (`wx.gtimg.com` /
/// `snssvp(pic[a-z])?.video.qq.com`, ≤4 host-validated redirects, ≤3 MiB, ≤8M px,
/// ≤20:1 aspect ratio, white-bg JPEG ≤1200px).
pub(crate) async fn red_packet_cover(raw: &str) -> Option<Vec<u8>> {
    fetch_cover_bounded(
        raw,
        normalize_red_packet_cover_url,
        3 * 1024 * 1024,
        8_000_000,
        1200,
        84,
    )
    .await
}

/// Channels cover loader from allowed WeChat image CDNs (≤4 host-validated redirects, up to 15 MiB).
pub(crate) async fn cover(raw: &str) -> Option<Vec<u8>> {
    fetch_cover_bounded(
        raw,
        normalize_channels_cover_url,
        15 * 1024 * 1024,
        12_000_000,
        1280,
        86,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_v6_finder_vector() {
        let mut bytes = vec![0; 131073];
        bytes[..16].copy_from_slice(&0x65acb03a52ca15150d24905212201af4u128.to_be_bytes());
        decode_prefix(&mut bytes, 1274370112);
        assert_eq!(
            &bytes[..16],
            &0x000000206674797069736f6d00000200u128.to_be_bytes()
        );
        assert_eq!(bytes[131072], 0);
    }
}
