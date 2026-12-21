use super::*;

impl Bridge {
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
        let en = bridge_core::is_default_language_en();
        let wxid = self.active_wxid().await.context("offline")?;
        let _ = self
            .tg
            .answer_callback_query(
                &cb.id,
                Some(bridge_core::i18n_text(
                    en,
                    "正在解析视频号…",
                    "Resolving Channels post…",
                )),
                false,
            )
            .await;
        let is_media_card = msg.photo.is_some()
            || msg.document.is_some()
            || msg.video.is_some()
            || msg.animation.is_some();
        let is_visual_media =
            msg.photo.is_some() || msg.video.is_some() || msg.animation.is_some();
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
                if is_media_card {
                    match tg
                        .edit_message_caption_with_pos(
                            chat_id,
                            message_id,
                            &cap,
                            &opts,
                            is_visual_media,
                        )
                        .await
                    {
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
                                    .edit_message_caption_with_pos(
                                        chat_id,
                                        message_id,
                                        &cap_fb,
                                        &opts,
                                        is_visual_media,
                                    )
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
                                .edit_message_caption_with_pos(
                                    chat_id,
                                    message_id,
                                    &cap_fb,
                                    &opts,
                                    is_visual_media,
                                )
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
        update_progress(bridge_core::i18n_text(
            en,
            "⏳ 正在获取视频号链接…",
            "⏳ Fetching Channels media URL…",
        ))
        .await;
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
            ensure!(
                !images.is_empty(),
                bridge_core::i18n_text(en, "视频号图片下载失败", "Failed to download Channels image")
            );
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
                let edit_opts = SendOptions {
                    raw_wechat_content: true,
                    ..Default::default()
                };
                let edited_in_place = if is_media_card {
                    match self
                        .tg
                        .edit_message_media_photo(
                            msg.chat.id,
                            msg.message_id,
                            "channels.jpg",
                            img.clone(),
                            cap_res,
                            &edit_opts,
                        )
                        .await
                    {
                        Ok(val) => {
                            if let Some(c) = cap_res
                                && let Ok(m) = serde_json::from_value::<telegram::TgMessage>(val)
                                && self.tg.observe_custom_emoji_result(msg.chat.id, c, &m)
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
                                            msg.message_id,
                                            fb,
                                            &edit_opts,
                                        )
                                        .await;
                                }
                            }
                            true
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
                                .edit_message_media_photo(
                                    msg.chat.id,
                                    msg.message_id,
                                    "channels.jpg",
                                    img.clone(),
                                    cap_res_fb,
                                    &edit_opts,
                                )
                                .await
                                .is_ok()
                        }
                        Err(_) => false,
                    }
                } else {
                    false
                };
                if edited_in_place {
                    return Ok(());
                }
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
            if is_media_card {
                match self
                    .tg
                    .edit_message_caption_with_pos(
                        msg.chat.id,
                        msg.message_id,
                        &base_caption_html,
                        &restore_opts,
                        is_visual_media,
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
                                .edit_message_caption_with_pos(
                                    msg.chat.id,
                                    msg.message_id,
                                    &base_caption_fb,
                                    &restore_opts,
                                    is_visual_media,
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
                            .edit_message_caption_with_pos(
                                msg.chat.id,
                                msg.message_id,
                                &base_caption_fb,
                                &restore_opts,
                                is_visual_media,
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

        use crate::transfer_progress::{
            CountingReader, ProgressPollerGuard, TransferProgressTracker,
            build_transfer_progress_html, calc_percent,
        };
        use std::sync::Arc;
        use std::sync::atomic::AtomicU64;

        let card_prefix = {
            let base = if self.tg.is_custom_emoji_rejected(msg.chat.id) {
                base_caption_fb.as_str()
            } else {
                base_caption_html.as_str()
            };
            if base.is_empty() {
                String::new()
            } else {
                format!("{base}\n")
            }
        };
        let card_prefix_opt = (!card_prefix.is_empty()).then_some(card_prefix.as_str());
        let tracker = TransferProgressTracker::new_existing_with_pos(
            self.tg.clone(),
            msg.chat.id,
            msg.message_id,
            is_media_card,
            is_visual_media,
            true,
            "channels-video",
        );
        tracker.update(
            "channels-download",
            Some(0),
            build_transfer_progress_html(
                card_prefix_opt,
                bridge_core::i18n_text(
                    en,
                    "正在下载并解密视频…",
                    "Downloading and decrypting video…",
                ),
                Some(0),
                0,
                None,
                None,
            ),
            None,
            true,
        );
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
        {
            use tokio::io::AsyncWriteExt;
            let mut file = tokio::fs::File::create(&tmp_path).await?;
            while let Some(chunk) = resp.chunk().await? {
                ensure!(written + chunk.len() <= max, "video too large");
                file.write_all(&chunk).await?;
                written += chunk.len();
                if total_size > 0 {
                    let pct = calc_percent(written as u64, total_size as u64);
                    let html = build_transfer_progress_html(
                        card_prefix_opt,
                        bridge_core::i18n_text(en, "正在下载视频…", "Downloading video…"),
                        Some(pct),
                        written as u64,
                        Some(total_size as u64),
                        None,
                    );
                    tracker.update("channels-download", Some(pct), html, None, false);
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
        tracker.update(
            "tg-upload",
            if written > 48 * 1024 * 1024 {
                Some(0)
            } else {
                None
            },
            build_transfer_progress_html(
                card_prefix_opt,
                bridge_core::i18n_text(en, "正在上传到 Telegram…", "Uploading to Telegram…"),
                if written > 48 * 1024 * 1024 {
                    Some(0)
                } else {
                    None
                },
                0,
                Some(written as u64),
                None,
            ),
            None,
            false,
        );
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
            if is_media_card {
                match self
                    .tg
                    .edit_message_caption_with_pos(
                        msg.chat.id,
                        msg.message_id,
                        &base_caption_html,
                        &restore_opts,
                        is_visual_media,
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
                                .edit_message_caption_with_pos(
                                    msg.chat.id,
                                    msg.message_id,
                                    &base_caption_fb,
                                    &restore_opts,
                                    is_visual_media,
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
                            .edit_message_caption_with_pos(
                                msg.chat.id,
                                msg.message_id,
                                &base_caption_fb,
                                &restore_opts,
                                is_visual_media,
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
            let bot_mtp = self.bot_mtproto.as_ref().context("MTProto offline")?;
            let file = tokio::fs::File::open(&tmp_path).await?;
            let upload_total = written as u64;
            let ul_bytes = Arc::new(AtomicU64::new(0));
            let ul_prefix = card_prefix.clone();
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
                        (!ul_prefix.is_empty()).then_some(ul_prefix.as_str()),
                        bridge_core::i18n_text(en, "正在上传到 Telegram…", "Uploading to Telegram…"),
                        Some(pct),
                        done,
                        Some(upload_total),
                        None,
                    );
                    Some(("tg-upload", Some(pct), html, None))
                },
            );
            let edited_res = if is_media_card {
                Some(
                    bot_mtp
                        .edit_large_stream_checked(
                            msg.chat.id,
                            msg.message_id as i32,
                            "channels.mp4",
                            CountingReader::new(file, Arc::clone(&ul_bytes)),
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
                        .await,
                )
            } else {
                None
            };
            match edited_res {
                Some(Ok(emoji_stripped)) => {
                    ul_poller.stop().await;
                    tracker.stop_without_delete().await;
                    let _ = self
                        .tg
                        .edit_message_reply_markup(msg.chat.id, msg.message_id, None)
                        .await;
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
                }
                _ => {
                    ul_bytes.store(0, std::sync::atomic::Ordering::Relaxed);
                    let file2 = tokio::fs::File::open(&tmp_path).await?;
                    let upload_res = bot_mtp
                        .send_large_stream_checked(
                            msg.chat.id,
                            msg.message_thread_id.map(|id| id as i32),
                            Some(msg.message_id as i32),
                            "channels.mp4",
                            CountingReader::new(file2, ul_bytes),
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
                        .await;
                    ul_poller.stop().await;
                    tracker.stop_without_delete().await;
                    let (sent_mid, emoji_stripped) = upload_res?;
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
                }
            }
        } else if is_media_card {
            tracker.stop_without_delete().await;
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
            tracker.stop_without_delete().await;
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
        let en = bridge_core::is_default_language_en();
        let retry_kb = telegram::InlineKeyboardMarkup::single_row(vec![
            telegram::InlineButton::callback(
                bridge_core::i18n_text(en, "🔄 重试解析视频", "🔄 Retry resolving video"),
                retry_cb,
            )
            .with_style("primary"),
        ]);
        let reason = err.to_string();
        let err_line = if reason.trim().is_empty() {
            bridge_core::i18n_text(
                en,
                "解析失败：原消息已过期或接口不可用",
                "Failed to resolve: original message expired or API unavailable",
            )
            .to_string()
        } else {
            format!(
                "{}{}",
                bridge_core::i18n_text(en, "解析失败: ", "Failed to resolve: "),
                bridge_core::escape_html(reason.trim())
            )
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
                .unwrap_or("")
                .split("\n\nFailed to resolve")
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
        let is_media_card = m.photo.is_some()
            || m.document.is_some()
            || m.video.is_some()
            || m.animation.is_some();
        let is_visual_media = m.photo.is_some() || m.video.is_some() || m.animation.is_some();
        let edited = if is_media_card {
            match self
                .tg
                .edit_message_caption_with_pos(
                    m.chat.id,
                    m.message_id,
                    &cap,
                    &opts,
                    is_visual_media,
                )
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
                            .edit_message_caption_with_pos(
                                m.chat.id,
                                m.message_id,
                                &cap_fb,
                                &opts,
                                is_visual_media,
                            )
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
                        .edit_message_caption_with_pos(
                            m.chat.id,
                            m.message_id,
                            &cap_fb,
                            &opts,
                            is_visual_media,
                        )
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

pub(super) fn select_channels_download_target(
    media: &serde_json::Value,
    max_bytes: u64,
) -> Option<bridge_core::SelectedChannelsTarget> {
    bridge_core::select_channels_download_target(media, max_bytes)
}

