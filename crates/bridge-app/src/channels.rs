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
        let record = bridge_core::parse_chat_record(&app.record_item);
        let att = record.attachments.get(n).context("missing attachment")?;
        self.download_record_item(cb, att).await
    }

    async fn download_record_item(
        &self,
        cb: &TgCallbackQuery,
        att: &bridge_core::RecordAttachmentRef,
    ) -> Result<()> {
        let msg = cb.message.as_ref().context("missing callback")?;
        ensure!(att.data_len <= 45 * 1024 * 1024, "attachment too large");
        let wxid = self.active_wxid().await.context("offline")?;
        let _ = self
            .tg
            .answer_callback_query(&cb.id, Some("正在下载附件…"), false)
            .await;
        let kind = match att.kind.as_str() {
            "image" => 2,
            "video" => 4,
            _ => 8,
        };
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
        ensure!(
            !bytes.is_empty() && bytes.len() <= 45 * 1024 * 1024,
            "invalid length"
        );
        let reply_opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
            ..Default::default()
        };
        match att.kind.as_str() {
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
                self.tg
                    .send_video(msg.chat.id, &att.file_name, bytes, None, None, &reply_opts)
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
        // Rebuild formatted HTML caption from stored XML so progress & final editMessageMedia
        // never strip <b>author</b> · <code>duration</code> or <blockquote expandable> (v6 parity).
        let base_caption_html = {
            let mut lines = Vec::new();
            let author = feed.nickname.trim();
            let dur_badge = if feed.duration_sec > 0 {
                let m = feed.duration_sec / 60;
                let s = feed.duration_sec % 60;
                format!("<code>{m}:{s:02}</code>")
            } else {
                String::new()
            };
            if !author.is_empty() && !dur_badge.is_empty() {
                lines.push(format!("<b>{}</b> · {dur_badge}", bridge_core::escape_html(author)));
            } else if !author.is_empty() {
                lines.push(format!("<b>{}</b>", bridge_core::escape_html(author)));
            } else if !dur_badge.is_empty() {
                lines.push(dur_badge);
            }
            let desc = feed.description.trim();
            if !desc.is_empty() {
                if desc.chars().count() > 140 {
                    lines.push(format!(
                        "<blockquote expandable>{}</blockquote>",
                        bridge_core::escape_html(desc)
                    ));
                } else {
                    lines.push(bridge_core::escape_html(desc));
                }
            }
            if lines.is_empty() {
                bridge_core::escape_html(
                    msg.caption
                        .as_deref()
                        .or(msg.text.as_deref())
                        .unwrap_or(""),
                )
            } else {
                lines.join("\n")
            }
        };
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
            .redirect(reqwest::redirect::Policy::none())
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
        let media = &detail["Data"]["media"][0];
        let mut link = media["url"].as_str().context("missing URL")?.to_owned();
        if let Some(token) = media["urlToken"]
            .as_str()
            .filter(|v| !v.is_empty() && !link.contains(*v))
        {
            link.push(if link.contains('?') { '&' } else { '?' });
            link.push_str(token.trim_start_matches(['?', '&']));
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
        let mut resp = http.get(url).send().await?.error_for_status()?;
        let mut bytes = Vec::new();
        let max = if self.bot_mtproto.is_some() { 512 } else { 45 } * 1024 * 1024;
        while let Some(chunk) = resp.chunk().await? {
            ensure!(bytes.len() + chunk.len() <= max, "video too large");
            bytes.extend_from_slice(&chunk);
        }
        if bytes.get(4..8) != Some(b"ftyp") {
            let key = media["decodeKey"]
                .as_u64()
                .or_else(|| media["decodeKey"].as_str()?.parse().ok())
                .context("missing decode key")?;
            decode_prefix(&mut bytes, key);
        }
        ensure!(bytes.get(4..8) == Some(b"ftyp"), "invalid MP4");
        update_progress("⏳ 正在上传到 Telegram…").await;
        let duration = media["videoPlayLen"].as_u64().map(|n| n as u32);
        let final_caption = (!base_caption_html.is_empty()).then_some(base_caption_html.clone());
        let opts = SendOptions {
            topic_id: msg.message_thread_id,
            reply_to_message_id: Some(msg.message_id),
            raw_wechat_content: true,
            ..Default::default()
        };
        if bytes.len() > 45 * 1024 * 1024 {
            self.bot_mtproto
                .as_ref()
                .context("MTProto offline")?
                .send_large_file(
                    msg.chat.id,
                    msg.message_thread_id.map(|id| id as i32),
                    Some(msg.message_id as i32),
                    "channels.mp4",
                    bytes,
                    final_caption.as_deref(),
                    false,
                )
                .await?;
            let _ = self
                .tg
                .edit_message_reply_markup(msg.chat.id, msg.message_id, None)
                .await;
        } else if is_photo_card {
            // Exact `origin/v6` UX: replace cover preview in-place via `editMessageMedia`
            // with `show_caption_above_media: true`, clearing the resolve button.
            if self
                .tg
                .edit_message_media_video(
                    msg.chat.id,
                    msg.message_id,
                    "channels.mp4",
                    bytes.clone(),
                    duration,
                    final_caption.as_deref(),
                    &SendOptions {
                        raw_wechat_content: true,
                        ..Default::default()
                    },
                )
                .await
                .is_err()
            {
                self.tg
                    .send_video(
                        msg.chat.id,
                        "channels.mp4",
                        bytes,
                        duration,
                        final_caption.as_deref(),
                        &opts,
                    )
                    .await?;
                let _ = self
                    .tg
                    .edit_message_reply_markup(msg.chat.id, msg.message_id, None)
                    .await;
            }
        } else {
            self.tg
                .send_video(
                    msg.chat.id,
                    "channels.mp4",
                    bytes,
                    duration,
                    final_caption.as_deref(),
                    &opts,
                )
                .await?;
            let _ = self
                .tg
                .edit_message_reply_markup(msg.chat.id, msg.message_id, None)
                .await;
        }
        Ok(())
    }
}

/// Only fetch official article images from the WeChat image CDN.
pub(crate) async fn cover(raw: &str) -> Option<Vec<u8>> {
    let mut url = reqwest::Url::parse(raw).ok()?;
    let host = url.host_str()?;
    if !matches!(url.scheme(), "https" | "http")
        || !(host.ends_with(".qpic.cn") || host.ends_with(".qlogo.cn"))
    {
        return None;
    }
    url.set_scheme("https").ok()?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .ok()?;
    let mut response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if data.len() + chunk.len() > 4 * 1024 * 1024 {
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
