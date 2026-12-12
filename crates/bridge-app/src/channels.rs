use crate::bridge::Bridge;
use anyhow::{Context, Result, ensure};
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
        let html = bridge_core::render_record_compat_html(&record);
        self.tg.answer_callback_query(&cb.id, None, false).await?;
        for part in bridge_core::split_telegram_html(&html, 4096) {
            self.tg
                .send_message(
                    msg.chat.id,
                    &part,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        raw_wechat_content: true,
                        ..Default::default()
                    },
                )
                .await?;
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
        self.download_record_item(cb, att).await
    }

    pub(crate) async fn download_record_item(
        &self,
        cb: &TgCallbackQuery,
        att: &bridge_core::RecordAttachmentRef,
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
                        let bytes = self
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
                            .await?;
                        tokio::fs::write(&tmp_path, &bytes).await?;
                        bytes.len() as u64
                    }
                }
            } else {
                let bytes = self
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
                    .await?;
                tokio::fs::write(&tmp_path, &bytes).await?;
                bytes.len() as u64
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
                        true,
                    )
                    .await?;
            }
            return Ok(());
        }
        let bytes = if att.kind == "emoji" {
            let mut res = Vec::new();
            if !att.cdn_url.is_empty() && !att.cdn_key.is_empty()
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
            {
                res = b;
            }
            if res.is_empty() {
                res = self
                    .wx
                    .download_emoji_full(
                        &wxid,
                        &att.full_md5,
                        &att.cdn_url,
                        &att.encrypt_url,
                        &att.cdn_key,
                        &att.tp_url,
                        &att.auth_key,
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
                    self.wx
                        .cdn_download_record_item(
                            &wxid,
                            kind,
                            &att.cdn_key,
                            &att.cdn_url,
                            &att.data_id,
                            att.data_len,
                            &att.full_md5,
                        )
                        .await?
                }
            }
        } else {
            self.wx
                .cdn_download_record_item(
                    &wxid,
                    kind,
                    &att.cdn_key,
                    &att.cdn_url,
                    &att.data_id,
                    att.data_len,
                    &att.full_md5,
                )
                .await?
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
                        true,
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
                let thumb = self
                    .media
                    .extract_video_thumbnail_jpeg(&bytes)
                    .await
                    .ok()
                    .and_then(|raw| bridge_media::prepare_video_thumb_jpeg(&raw));
                self.tg
                    .send_video_full(
                        msg.chat.id,
                        &att.file_name,
                        bytes,
                        duration,
                        width,
                        height,
                        thumb.clone(),
                        thumb,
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
        let sender_header_html = if binding.is_room {
            row.sender_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    format!(
                        "<a href=\"{}\">{}</a>",
                        bridge_core::SENDER_LINK_URL,
                        bridge_core::escape_html(s)
                    )
                })
        } else {
            None
        };
        let build_channels_caption = |include_dur: bool| -> String {
            let mut lines = Vec::new();
            if let Some(ref sh) = sender_header_html {
                lines.push(sh.clone());
            }
            let author = feed.nickname.trim();
            let dur_badge = if include_dur && feed.duration_sec > 0 {
                let h = feed.duration_sec / 3600;
                let m = (feed.duration_sec % 3600) / 60;
                let s = feed.duration_sec % 60;
                if h > 0 {
                    format!("<code>{h}:{m:02}:{s:02}</code>")
                } else {
                    format!("<code>{m}:{s:02}</code>")
                }
            } else {
                String::new()
            };
            if !author.is_empty() && !dur_badge.is_empty() {
                lines.push(format!(
                    "<b>{}</b> · {dur_badge}",
                    bridge_core::escape_html(author)
                ));
            } else if !author.is_empty() {
                lines.push(format!("<b>{}</b>", bridge_core::escape_html(author)));
            } else if !dur_badge.is_empty() {
                lines.push(dur_badge);
            }
            let desc = feed.description.trim();
            if !desc.is_empty() {
                let clipped: String = desc.chars().take(650).collect();
                let line_count = clipped.lines().count();
                if clipped.chars().count() > 140 || line_count > 3 {
                    lines.push(format!(
                        "<blockquote expandable>{}</blockquote>",
                        bridge_core::escape_html(&clipped)
                    ));
                } else {
                    lines.push(bridge_core::escape_html(&clipped));
                }
            }
            let joined = lines.join("\n");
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
        let base_caption_html = build_channels_caption(true);
        let resolved_caption_html = build_channels_caption(false);
        let update_progress = |stage: &str| {
            let tg = self.tg.clone();
            let chat_id = msg.chat.id;
            let message_id = msg.message_id;
            let cap = if base_caption_html.is_empty() {
                stage.to_string()
            } else {
                format!("{base_caption_html}\n\n{stage}")
            };
            async move {
                let opts = SendOptions {
                    raw_wechat_content: true,
                    ..Default::default()
                };
                if is_photo_card {
                    let _ = tg.edit_message_caption(chat_id, message_id, &cap, &opts).await;
                } else {
                    let _ = tg.edit_message_text(chat_id, message_id, &cap, &opts).await;
                }
            }
        };
        update_progress("⏳ 正在获取视频号链接…").await;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .timeout(Duration::from_secs(120))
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
            if images.len() == 1 {
                self.tg
                    .send_photo(
                        msg.chat.id,
                        "channels.jpg",
                        images.remove(0),
                        (!resolved_caption_html.is_empty()).then_some(resolved_caption_html.as_str()),
                        &opts,
                    )
                    .await?;
            } else {
                self.tg.send_photo_album(msg.chat.id, images, &opts).await?;
            }
            if is_photo_card {
                let _ = self
                    .tg
                    .edit_message_caption(
                        msg.chat.id,
                        msg.message_id,
                        &resolved_caption_html,
                        &SendOptions {
                            raw_wechat_content: true,
                            ..Default::default()
                        },
                    )
                    .await;
            } else {
                let _ = self
                    .tg
                    .edit_message_text(
                        msg.chat.id,
                        msg.message_id,
                        &resolved_caption_html,
                        &SendOptions {
                            raw_wechat_content: true,
                            ..Default::default()
                        },
                    )
                    .await;
            }
            return Ok(());
        }
        let mut link = media["url"].as_str().context("missing URL")?.to_owned();
        if let Some(token) = media["urlToken"]
            .as_str()
            .filter(|v| !v.is_empty() && !link.contains(*v))
        {
            link.push(if link.contains('?') { '&' } else { '?' });
            link.push_str(token.trim_start_matches(['?', '&']));
        }
        let max = if self.bot_mtproto.is_some() { 512 } else { 45 } * 1024 * 1024;
        // Prefer an H.264 spec fitting the Telegram upload limit (matching `v6:WechatChannels.ts` `specs` plural).
        if let Some(specs) = media
            .get("specs")
            .or_else(|| media.get("spec"))
            .and_then(|v| v.as_array())
        {
            let best_flag = specs
                .iter()
                .filter_map(|s| {
                    let flag = s.get("fileFormat").and_then(|v| v.as_str())?;
                    let size = s.get("fileSize").and_then(|v| v.as_u64()).unwrap_or(0);
                    let bitrate = s.get("videoBitrate").and_then(|v| v.as_u64()).unwrap_or(0);
                    let is_h264 = flag.to_ascii_lowercase().contains("h264")
                        || s.get("codingFormat")
                            .and_then(|v| v.as_str())
                            .is_some_and(|c| c.to_ascii_lowercase().contains("h264"));
                    (size == 0 || (size as usize) <= max).then_some((is_h264, bitrate, flag))
                })
                .max_by_key(|(h264, br, _)| (*h264, *br))
                .map(|(_, _, f)| f);
            if let Some(flag) = best_flag
                && !link.contains("X-snsvideoflag=")
            {
                link.push(if link.contains('?') { '&' } else { '?' });
                link.push_str("X-snsvideoflag=");
                link.push_str(flag);
            }
        }
        let url = reqwest::Url::parse(&link)?;
        let host = url.host_str().unwrap_or_default();
        ensure!(
            matches!(url.scheme(), "https" | "http")
                && ["qq.com", "qpic.cn", "qlogo.cn", "wechat.com"]
                    .iter()
                    .any(|h| host == *h || host.ends_with(&format!(".{h}"))),
            "invalid media host"
        );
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
        let mut resp = http.get(url).send().await?.error_for_status()?;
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
            if prefix.get(4..8) != Some(b"ftyp") {
                let key = media["decodeKey"]
                    .as_u64()
                    .or_else(|| media["decodeKey"].as_str()?.parse().ok())
                    .context("missing decode key")?;
                decode_prefix(&mut prefix, key);
                ensure!(prefix.get(4..8) == Some(b"ftyp"), "invalid MP4");
                file.seek(std::io::SeekFrom::Start(0)).await?;
                file.write_all(&prefix).await?;
                file.flush().await?;
            }
        }
        update_progress("⏳ 正在上传到 Telegram…").await;
        let duration = media["videoPlayLen"].as_u64().map(|n| n as u32);
        let width = media["width"]
            .as_u64()
            .or_else(|| media["width"].as_f64().map(|v| v as u64))
            .map(|n| n as u32)
            .filter(|&n| n > 0);
        let height = media["height"]
            .as_u64()
            .or_else(|| media["height"].as_f64().map(|v| v as u64))
            .map(|n| n as u32)
            .filter(|&n| n > 0);
        let cover_bytes = if !feed.cover_url.is_empty() {
            cover(&feed.cover_url).await
        } else {
            None
        };
        let final_caption =
            (!resolved_caption_html.is_empty()).then_some(resolved_caption_html.clone());
        let opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
            raw_wechat_content: true,
            ..Default::default()
        };
        if written > 45 * 1024 * 1024 {
            let file = tokio::fs::File::open(&tmp_path).await?;
            let sent_mid = self
                .bot_mtproto
                .as_ref()
                .context("MTProto offline")?
                .send_large_stream_with_video_meta(
                    msg.chat.id,
                    msg.message_thread_id.map(|id| id as i32),
                    Some(msg.message_id as i32),
                    "channels.mp4",
                    file,
                    written,
                    final_caption.as_deref(),
                    false,
                    duration,
                    width,
                    height,
                    cover_bytes.clone(),
                )
                .await?;
            if sent_mid > 0
                && let Ok(Some(mut orig_link)) =
                    self.store.find_link_by_tg(msg.chat.id, msg.message_id).await
            {
                orig_link.tg_message_id = sent_mid as i64;
                orig_link.created_at = chrono::Utc::now().timestamp();
                let _ = self.store.save_message_link(&orig_link).await;
            }
            // Clear "⏳ 正在上传到 Telegram…" from original cover card and remove the button (`v6` parity).
            let restore_opts = SendOptions {
                raw_wechat_content: true,
                ..Default::default()
            };
            if is_photo_card {
                let _ = self
                    .tg
                    .edit_message_caption(
                        msg.chat.id,
                        msg.message_id,
                        &resolved_caption_html,
                        &restore_opts,
                    )
                    .await;
            } else {
                let _ = self
                    .tg
                    .edit_message_text(
                        msg.chat.id,
                        msg.message_id,
                        &resolved_caption_html,
                        &restore_opts,
                    )
                    .await;
            }
        } else if is_photo_card {
            let bytes = tokio::fs::read(&tmp_path).await?;
            // Exact `origin/v6` UX: replace cover preview in-place via `editMessageMedia`
            // with `width`/`height`/`thumbnail`/`cover` and `show_caption_above_media: true`.
            if self
                .tg
                .edit_message_media_video_full(
                    msg.chat.id,
                    msg.message_id,
                    "channels.mp4",
                    bytes.clone(),
                    duration,
                    width,
                    height,
                    cover_bytes.clone(),
                    cover_bytes.clone(),
                    final_caption.as_deref(),
                    &SendOptions {
                        raw_wechat_content: true,
                        ..Default::default()
                    },
                )
                .await
                .is_err()
            {
                let sent = self
                    .tg
                    .send_video_full(
                        msg.chat.id,
                        "channels.mp4",
                        bytes,
                        duration,
                        width,
                        height,
                        cover_bytes.clone(),
                        cover_bytes,
                        final_caption.as_deref(),
                        &opts,
                    )
                    .await?;
                if sent.message_id > 0
                    && let Ok(Some(mut orig_link)) =
                        self.store.find_link_by_tg(msg.chat.id, msg.message_id).await
                {
                    orig_link.tg_message_id = sent.message_id;
                    orig_link.created_at = chrono::Utc::now().timestamp();
                    let _ = self.store.save_message_link(&orig_link).await;
                }
                let _ = self
                    .tg
                    .edit_message_reply_markup(msg.chat.id, msg.message_id, None)
                    .await;
            }
        } else {
            let bytes = tokio::fs::read(&tmp_path).await?;
            let sent = self
                .tg
                .send_video_full(
                    msg.chat.id,
                    "channels.mp4",
                    bytes,
                    duration,
                    width,
                    height,
                    cover_bytes.clone(),
                    cover_bytes,
                    final_caption.as_deref(),
                    &opts,
                )
                .await?;
            if sent.message_id > 0
                && let Ok(Some(mut orig_link)) =
                    self.store.find_link_by_tg(msg.chat.id, msg.message_id).await
            {
                orig_link.tg_message_id = sent.message_id;
                orig_link.created_at = chrono::Utc::now().timestamp();
                let _ = self.store.save_message_link(&orig_link).await;
            }
            let _ = self
                .tg
                .edit_message_reply_markup(msg.chat.id, msg.message_id, None)
                .await;
        }
        Ok(())
    }
}

/// Only fetch official article / Channels cover images from allowed WeChat image CDNs (up to 15 MiB).
pub(crate) async fn cover(raw: &str) -> Option<Vec<u8>> {
    let mut url = reqwest::Url::parse(raw).ok()?;
    let host = url.host_str()?;
    let allowed = ["qpic.cn", "qlogo.cn", "qq.com", "wechat.com"]
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")));
    if !matches!(url.scheme(), "https" | "http") || !allowed {
        return None;
    }
    url.set_scheme("https").ok()?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(6))
        .build()
        .ok()?;
    let mut response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if data.len() + chunk.len() > 15 * 1024 * 1024 {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || {
        let reader = image::ImageReader::new(std::io::Cursor::new(&data))
            .with_guessed_format()
            .ok()?;
        let (w, h) = reader.into_dimensions().ok()?;
        if u64::from(w) * u64::from(h) > 12_000_000 {
            return None;
        }
        bridge_media::prepare_record_preview_jpeg(&data).ok()
    })
    .await
    .ok()
    .flatten()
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
