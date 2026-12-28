use super::*;
use bridge_webui::{
    PreparedRecordItem, assemble_merged_appmsg, build_clean_file_forward_xml,
    extract_appmsg_fragment, extract_reusable_file_attach_id, extract_source_xml,
    format_record_time, md5_hex,
};
use std::time::Instant;
use telegram::TgMessageEntity;

const FORWARD_DEBOUNCE_MS: u64 = 950;
const FORWARD_BATCH_TTL_SECS: u64 = 600;
const MAX_TG_FORWARD_BATCH: usize = 50;
const MAX_TG_RECORD_UPLOAD_BYTES: usize = 25 * 1024 * 1024 - 1024;
const CDN_REUSE_MAX_AGE_SECS: i64 = 6 * 24 * 3600;

struct CollectingForwardBatch {
    generation: u64,
    binding: Binding,
    wxid: String,
    sender_id: i64,
    messages: Vec<TgMessage>,
}

struct PendingForwardBatch {
    created_at: Instant,
    binding: Binding,
    wxid: String,
    sender_id: i64,
    messages: Vec<TgMessage>,
}

#[derive(Default)]
pub(crate) struct TgForwardManager {
    next_gen: u64,
    collecting: HashMap<(i64, Option<i64>), CollectingForwardBatch>,
    pending: HashMap<String, PendingForwardBatch>,
}

impl TgForwardManager {
    fn prune_expired(&mut self) {
        let now = Instant::now();
        self.pending
            .retain(|_, b| now.duration_since(b.created_at).as_secs() < FORWARD_BATCH_TTL_SECS);
        if self.pending.len() > 64 {
            let mut keys: Vec<(String, Instant)> = self
                .pending
                .iter()
                .map(|(k, v)| (k.clone(), v.created_at))
                .collect();
            keys.sort_by_key(|(_, ts)| *ts);
            let remove_count = keys.len().saturating_sub(64);
            for (k, _) in keys.into_iter().take(remove_count) {
                self.pending.remove(&k);
            }
        }
    }
}

/// Extracts `(sender_name, remaining_body)` when a Telegram message begins with our synthetic
/// `<a href="https://wx.invalid">Sender</a>` prefix. Uses UTF-16 offsets per Telegram Bot API.
pub(crate) fn extract_wx_invalid_sender_prefix(
    text: &str,
    entities: Option<&[TgMessageEntity]>,
) -> Option<(String, String)> {
    let entities = entities?;
    let ent = entities.iter().find(|e| {
        e.kind == "text_link"
            && e.offset == 0
            && e.length > 0
            && e.url.as_deref() == Some("https://wx.invalid")
    })?;
    let mut utf16_pos = 0usize;
    let mut split_byte = None;
    for (byte_idx, ch) in text.char_indices() {
        if utf16_pos == ent.length {
            split_byte = Some(byte_idx);
            break;
        }
        utf16_pos += ch.len_utf16();
    }
    if utf16_pos == ent.length && split_byte.is_none() {
        split_byte = Some(text.len());
    }
    let end = split_byte?;
    let sender = text[..end].trim();
    if sender.is_empty() {
        return None;
    }
    let rest = text[end..]
        .trim_start_matches([':', '：', ' ', '\t'])
        .trim_start_matches('\n')
        .to_string();
    Some((sender.to_string(), rest))
}

fn unescape_xml_attr(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn extract_xml_attr_simple(xml: &str, attr: &str) -> String {
    let needle = format!("{attr}=\"");
    if let Some(start) = xml.find(&needle) {
        let rest = &xml[start + needle.len()..];
        if let Some(end) = rest.find('"') {
            return unescape_xml_attr(&rest[..end]);
        }
    }
    let needle_sq = format!("{attr}='");
    if let Some(start) = xml.find(&needle_sq) {
        let rest = &xml[start + needle_sq.len()..];
        if let Some(end) = rest.find('\'') {
            return unescape_xml_attr(&rest[..end]);
        }
    }
    String::new()
}

fn extract_recordinfo_fragment(xml: &str) -> Option<String> {
    let app = bridge_core::parse_app_msg(xml)?;
    let rec = app.record_item.trim();
    if rec.is_empty() {
        return None;
    }
    if let Some(start) = rec.find("<recordinfo")
        && let Some(end_rel) = rec[start..].rfind("</recordinfo>")
    {
        return Some(rec[start..start + end_rel + "</recordinfo>".len()].to_string());
    }
    Some(rec.to_string())
}

fn is_recent_cdn(ts: i64) -> bool {
    let now = Utc::now().timestamp();
    ts > 0 && now.saturating_sub(ts) < CDN_REUSE_MAX_AGE_SECS
}

fn summarize_tg_batch(messages: &[TgMessage], en: bool) -> String {
    let mut text_n = 0usize;
    let mut img_n = 0usize;
    let mut file_n = 0usize;
    let mut vid_n = 0usize;
    let mut other_n = 0usize;
    for m in messages {
        if m.photo.is_some() {
            img_n += 1;
        } else if m.document.is_some() || m.audio.is_some() {
            file_n += 1;
        } else if m.video.is_some() || m.video_note.is_some() || m.animation.is_some() {
            vid_n += 1;
        } else if m.text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            text_n += 1;
        } else {
            other_n += 1;
        }
    }
    let mut parts = Vec::new();
    if text_n > 0 {
        parts.push(if en {
            format!("{text_n} text")
        } else {
            format!("{text_n} 文字")
        });
    }
    if img_n > 0 {
        parts.push(if en {
            format!("{img_n} photo")
        } else {
            format!("{img_n} 图片")
        });
    }
    if file_n > 0 {
        parts.push(if en {
            format!("{file_n} file")
        } else {
            format!("{file_n} 文件")
        });
    }
    if vid_n > 0 {
        parts.push(if en {
            format!("{vid_n} video")
        } else {
            format!("{vid_n} 视频")
        });
    }
    if other_n > 0 {
        parts.push(if en {
            format!("{other_n} other")
        } else {
            format!("{other_n} 其他")
        });
    }
    let breakdown = parts.join(" · ");
    if en {
        if breakdown.is_empty() {
            format!("📨 Received <b>{}</b> forwarded messages", messages.len())
        } else {
            format!(
                "📨 Received <b>{}</b> forwarded messages ({breakdown})",
                messages.len()
            )
        }
    } else if breakdown.is_empty() {
        format!("📨 收到 <b>{}</b> 条转发消息", messages.len())
    } else {
        format!("📨 收到 <b>{}</b> 条转发消息（{breakdown}）", messages.len())
    }
}

impl Bridge {
    /// Buffers owner-forwarded Telegram messages in a bound chat/topic for a short debounce
    /// window (`950ms`). Single forwards execute immediately (with zero-upload WeChat fast-paths);
    /// multi-message forwards display a confirmation card (`Merged` / `One by One` / `Cancel`).
    pub(super) async fn enqueue_tg_forward(
        self: &Arc<Self>,
        msg: TgMessage,
        binding: Binding,
        wxid: String,
        sender_id: i64,
    ) {
        let scope = (msg.chat.id, msg.message_thread_id);
        let batch_gen = {
            let mut mgr = self.tg_forwards.lock().await;
            mgr.prune_expired();
            mgr.next_gen = mgr.next_gen.wrapping_add(1);
            let batch_gen = mgr.next_gen;
            let entry = mgr
                .collecting
                .entry(scope)
                .or_insert_with(|| CollectingForwardBatch {
                    generation: batch_gen,
                    binding: binding.clone(),
                    wxid: wxid.clone(),
                    sender_id,
                    messages: Vec::new(),
                });
            entry.generation = batch_gen;
            entry.binding = binding;
            entry.wxid = wxid;
            if entry.messages.len() < MAX_TG_FORWARD_BATCH {
                entry.messages.push(msg);
            }
            batch_gen
        };

        let bridge = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(FORWARD_DEBOUNCE_MS)).await;
            let sealed = {
                let mut mgr = bridge.tg_forwards.lock().await;
                if mgr
                    .collecting
                    .get(&scope)
                    .is_some_and(|b| b.generation == batch_gen)
                {
                    mgr.collecting.remove(&scope)
                } else {
                    None
                }
            };
            if let Some(batch) = sealed {
                bridge.finalize_tg_forward_batch(scope, batch).await;
            }
        });
    }

    async fn finalize_tg_forward_batch(
        self: &Arc<Self>,
        scope: (i64, Option<i64>),
        mut batch: CollectingForwardBatch,
    ) {
        if batch.messages.is_empty() {
            return;
        }
        batch.messages.sort_by_key(|m| (m.date, m.message_id));

        // Single forwarded message: deliver directly (using zero-upload WeChat fast-paths when matched).
        if batch.messages.len() == 1 {
            let msg = batch.messages.remove(0);
            self.deliver_single_forwarded_tg_message(
                msg,
                batch.binding,
                batch.wxid,
                batch.sender_id,
            )
            .await;
            return;
        }

        // Multiple forwarded messages: show confirmation card with Merge / One-by-One / Cancel.
        let batch_id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let en = self.is_en().await;
        let summary = summarize_tg_batch(&batch.messages, en);
        let hint = if en {
            "Choose how to forward to WeChat:"
        } else {
            "请选择发送到微信的方式："
        };
        let html = format!("{summary}\n<i>{hint}</i>");
        let markup = InlineKeyboardMarkup {
            inline_keyboard: vec![
                vec![
                    InlineButton::callback(
                        if en {
                            "📦 Merge & Forward"
                        } else {
                            "📦 合并转发"
                        },
                        format!("tgfwd:m:{batch_id}"),
                    ),
                    InlineButton::callback(
                        if en {
                            "📤 Send One by One"
                        } else {
                            "📤 逐条发送"
                        },
                        format!("tgfwd:s:{batch_id}"),
                    ),
                ],
                vec![InlineButton::callback(
                    if en { "❌ Cancel" } else { "❌ 取消" },
                    format!("tgfwd:c:{batch_id}"),
                )],
            ],
        };

        {
            let mut mgr = self.tg_forwards.lock().await;
            mgr.prune_expired();
            mgr.pending.insert(
                batch_id.clone(),
                PendingForwardBatch {
                    created_at: Instant::now(),
                    binding: batch.binding,
                    wxid: batch.wxid,
                    sender_id: batch.sender_id,
                    messages: batch.messages,
                },
            );
        }

        let _ = self
            .tg
            .send_message(
                scope.0,
                &html,
                &SendOptions {
                    topic_id: scope.1,
                    reply_markup: Some(markup),
                    ..Default::default()
                },
            )
            .await;
    }

    /// Handles inline button callbacks for `tgfwd:<op>:<batch_id>`.
    pub(super) async fn handle_tg_forward_callback(
        self: &Arc<Self>,
        cb: &TgCallbackQuery,
        op_and_id: &str,
    ) {
        let en = self.is_en().await;
        let Some((op, batch_id)) = op_and_id.split_once(':') else {
            let _ = self.tg.answer_callback_query(&cb.id, None, false).await;
            return;
        };
        let batch = {
            let mut mgr = self.tg_forwards.lock().await;
            mgr.prune_expired();
            mgr.pending.remove(batch_id)
        };
        let Some(batch) = batch else {
            let expired = if en {
                "This forward request has expired."
            } else {
                "该转发确认已过期，请重新转发。"
            };
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(expired), true)
                .await;
            if let Some(m) = cb.message.as_ref() {
                let _ = self
                    .tg
                    .edit_message_text(
                        m.chat.id,
                        m.message_id,
                        &format!("<i>{}</i>", escape_html(expired)),
                        &SendOptions::default(),
                    )
                    .await;
            }
            return;
        };

        if op == "c" {
            let text = if en {
                "Forwarding cancelled."
            } else {
                "已取消转发。"
            };
            let _ = self
                .tg
                .answer_callback_query(&cb.id, Some(text), false)
                .await;
            if let Some(m) = cb.message.as_ref() {
                let _ = self
                    .tg
                    .edit_message_text(
                        m.chat.id,
                        m.message_id,
                        &format!("<i>{}</i>", escape_html(text)),
                        &SendOptions::default(),
                    )
                    .await;
            }
            return;
        }

        let count = batch.messages.len();
        let working = if op == "m" {
            if en {
                format!("⏳ Merging and forwarding {count} messages…")
            } else {
                format!("⏳ 正在打包并合并转发 {count} 条消息…")
            }
        } else if en {
            format!("⏳ Forwarding {count} messages one by one…")
        } else {
            format!("⏳ 正在逐条发送 {count} 条消息…")
        };
        let _ = self
            .tg
            .answer_callback_query(&cb.id, Some(&working), false)
            .await;
        if let Some(m) = cb.message.as_ref() {
            let _ = self
                .tg
                .edit_message_text(m.chat.id, m.message_id, &working, &SendOptions::default())
                .await;
        }

        let outcome_html = if op == "m" {
            match self.execute_merged_tg_forward(&batch, en).await {
                Ok(n) => {
                    if en {
                        format!("✅ Merged & forwarded <b>{n}</b> messages to WeChat.")
                    } else {
                        format!("✅ 已合并转发 <b>{n}</b> 条消息到微信。")
                    }
                }
                Err(err) => {
                    warn!(%err, "merged TG forward to WeChat failed");
                    if en {
                        format!("❌ Merged forward failed: {}", escape_html(&err.to_string()))
                    } else {
                        format!("❌ 合并转发失败：{}", escape_html(&err.to_string()))
                    }
                }
            }
        } else {
            for msg in batch.messages {
                self.deliver_single_forwarded_tg_message(
                    msg,
                    batch.binding.clone(),
                    batch.wxid.clone(),
                    batch.sender_id,
                )
                .await;
            }
            if en {
                format!("✅ Sent <b>{count}</b> messages to WeChat.")
            } else {
                format!("✅ 已逐条发送 <b>{count}</b> 条消息到微信。")
            }
        };

        if let Some(m) = cb.message.as_ref() {
            let _ = self
                .tg
                .edit_message_text(
                    m.chat.id,
                    m.message_id,
                    &outcome_html,
                    &SendOptions::default(),
                )
                .await;
        }
    }

    /// Tries to resolve a forwarded Telegram message back to its original WeChat `InboxMessage`
    /// so we can reuse WeChat CDN credentials (zero upload) and restore authentic sender names.
    async fn resolve_forwarded_wechat_inbox(
        &self,
        msg: &TgMessage,
        extracted_sender: Option<&str>,
    ) -> Option<InboxMessage> {
        // Tier 1: Exact `(chat_id, message_id)` link lookup when Telegram includes provenance.
        if let Some((orig_chat, orig_mid)) = msg.forward_origin_chat_and_msg()
            && let Ok(Some(link)) = self.store.find_link_by_tg(orig_chat, orig_mid).await
            && let Ok(Some(row)) = self
                .store
                .get_inbox_by_remote(&link.wx_conversation_id, &link.wx_msg_id)
                .await
        {
            return Some(row);
        }

        // Tier 2: Message was forwarded from our own bot in another bound group/topic.
        if msg.forward_origin_user_id() != Some(self.bot_id) {
            return None;
        }
        let fwd_ts = msg.forward_origin_date().unwrap_or(0);
        if fwd_ts <= 0 {
            return None;
        }
        let latest = self.store.latest_inbox_id().await.ok()?;
        if latest <= 0 {
            return None;
        }
        let recent = self
            .store
            .list_inbox_after(latest.saturating_sub(300), 300)
            .await
            .ok()?;

        // 2a. Document -> match recent `file` inbox row by filename + timestamp proximity.
        if let Some(doc) = msg.document.as_ref()
            && let Some(fname) = doc
                .file_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            for row in recent.iter().rev() {
                if row.msg_type.as_deref() != Some("file") {
                    continue;
                }
                if (row.timestamp - fwd_ts).abs() > 180 {
                    continue;
                }
                let title_match = row.body.trim() == fname
                    || row
                        .details
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                        .and_then(|v| v.get("title").and_then(|t| t.as_str()).map(str::to_string))
                        .as_deref()
                        == Some(fname);
                if title_match {
                    return Some(row.clone());
                }
            }
        }

        // 2b. Photo -> match recent `image` inbox row by tight timestamp + optional sender name.
        if msg.photo.is_some() {
            for row in recent.iter().rev() {
                if row.msg_type.as_deref() != Some("image") {
                    continue;
                }
                if (row.timestamp - fwd_ts).abs() > 45 {
                    continue;
                }
                if let Some(expected) = extracted_sender
                    && let Some(sn) = row.sender_name.as_deref()
                    && !sn.trim().is_empty()
                    && sn.trim() != expected
                {
                    continue;
                }
                return Some(row.clone());
            }
        }

        // 2c. Video -> match recent `video` inbox row by timestamp + optional sender name.
        if msg.video.is_some() {
            for row in recent.iter().rev() {
                if row.msg_type.as_deref() != Some("video") {
                    continue;
                }
                if (row.timestamp - fwd_ts).abs() > 90 {
                    continue;
                }
                if let Some(expected) = extracted_sender
                    && let Some(sn) = row.sender_name.as_deref()
                    && !sn.trim().is_empty()
                    && sn.trim() != expected
                {
                    continue;
                }
                return Some(row.clone());
            }
        }

        // 2d. Text -> check if it matches a recent `chat_histroy` rendered card.
        if let Some(text) = msg.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            for row in recent.iter().rev() {
                if !matches!(
                    row.msg_type.as_deref(),
                    Some("chat_histroy" | "chat_history")
                ) {
                    continue;
                }
                if (row.timestamp - fwd_ts).abs() > 180 {
                    continue;
                }
                let title = row.body.trim();
                if (!title.is_empty() && text.contains(title))
                    || text.contains("聊天记录")
                    || text.contains("Chat History")
                {
                    return Some(row.clone());
                }
            }
        }

        None
    }

    async fn deliver_single_forwarded_tg_message(
        self: &Arc<Self>,
        msg: TgMessage,
        binding: Binding,
        wxid: String,
        sender_id: i64,
    ) {
        let extracted = msg
            .text
            .as_deref()
            .and_then(|t| extract_wx_invalid_sender_prefix(t, msg.entities.as_deref()))
            .or_else(|| {
                msg.caption
                    .as_deref()
                    .and_then(|c| extract_wx_invalid_sender_prefix(c, msg.caption_entities.as_deref()))
            });
        let extracted_sender = extracted.as_ref().map(|(s, _)| s.as_str());

        if let Some(orig) = self
            .resolve_forwarded_wechat_inbox(&msg, extracted_sender)
            .await
            && let Some(src_xml) = extract_source_xml(orig.source.as_deref())
        {
            // Fast-path A: Verbatim forward of an existing WeChat merged chat history (`type=19`).
            if matches!(
                orig.msg_type.as_deref(),
                Some("chat_histroy" | "chat_history")
            ) && let Some(appmsg) = extract_appmsg_fragment(&src_xml)
            {
                let conv_lock = self.conversation_send_lock(&binding.wxid).await;
                let _guard = conv_lock.lock().await;
                if let Ok(receipt) = self
                    .wx
                    .send_app_xml(&wxid, &binding.wxid, &appmsg, 19)
                    .await
                {
                    let title = if !orig.body.trim().is_empty() {
                        orig.body.clone()
                    } else {
                        "聊天记录".into()
                    };
                    self.record_tg_forwarded_inbox(
                        &wxid,
                        &binding.wxid,
                        &receipt,
                        "chat_histroy",
                        title,
                        49,
                        19,
                        Some(&format!("<msg>{appmsg}</msg>")),
                    )
                    .await;
                    return;
                }
            }

            // Fast-path B: Zero-upload forward of a recent WeChat file (`SendApp type=6`).
            if orig.msg_type.as_deref() == Some("file")
                && is_recent_cdn(orig.timestamp)
                && let Some(app) = bridge_core::parse_app_msg(&src_xml)
                && let Some(attach_id) = extract_reusable_file_attach_id(&app)
            {
                let title = if !app.title.trim().is_empty() {
                    app.title.clone()
                } else {
                    orig.body.clone()
                };
                if let Some(clean_xml) =
                    build_clean_file_forward_xml(&title, app.total_len, &attach_id, &app.file_ext)
                {
                    let conv_lock = self.conversation_send_lock(&binding.wxid).await;
                    let _guard = conv_lock.lock().await;
                    match self
                        .wx
                        .send_app_xml(&wxid, &binding.wxid, &clean_xml, 6)
                        .await
                    {
                        Ok(receipt) => {
                            self.record_tg_forwarded_inbox(
                                &wxid,
                                &binding.wxid,
                                &receipt,
                                "file",
                                title,
                                49,
                                6,
                                Some(&format!("<msg>{clean_xml}</msg>")),
                            )
                            .await;
                            return;
                        }
                        Err(err) => {
                            debug!(%err, "TG single file zero-upload fast-path rejected; falling back to normal upload");
                        }
                    }
                }
            }
        }

        // Default: strip synthetic `https://wx.invalid` sender prefix on bot-forwarded text/caption
        // before handing to the standard Telegram -> WeChat delivery path.
        let mut clean_msg = msg;
        if clean_msg.forward_origin_user_id() == Some(self.bot_id) {
            if let Some(ref t) = clean_msg.text
                && let Some((_, rest)) =
                    extract_wx_invalid_sender_prefix(t, clean_msg.entities.as_deref())
                && !rest.is_empty()
            {
                clean_msg.text = Some(rest);
            }
            if let Some(ref c) = clean_msg.caption
                && let Some((_, rest)) =
                    extract_wx_invalid_sender_prefix(c, clean_msg.caption_entities.as_deref())
            {
                clean_msg.caption = (!rest.is_empty()).then_some(rest);
            }
        }
        self.dispatch_bound_telegram_message(clean_msg, binding, wxid, sender_id, true)
            .await;
    }

    async fn execute_merged_tg_forward(
        &self,
        batch: &PendingForwardBatch,
        en: bool,
    ) -> Result<usize> {
        let mut items = Vec::with_capacity(batch.messages.len());
        for (idx, msg) in batch.messages.iter().enumerate() {
            let mut built = self
                .build_tg_record_dataitems(&batch.wxid, msg, idx, en)
                .await;
            items.append(&mut built);
        }
        if items.is_empty() {
            anyhow::bail!("no forwardable items in batch");
        }
        let title = if en {
            "Chat History".to_string()
        } else {
            "聊天记录".to_string()
        };
        let appmsg = assemble_merged_appmsg(&title, &items);

        self.unarchive_if_needed(&batch.binding).await;
        let conv_lock = self.conversation_send_lock(&batch.binding.wxid).await;
        let _guard = conv_lock.lock().await;
        let receipt = self
            .wx
            .send_app_xml(&batch.wxid, &batch.binding.wxid, &appmsg, 19)
            .await?;

        self.record_tg_forwarded_inbox(
            &batch.wxid,
            &batch.binding.wxid,
            &receipt,
            "chat_histroy",
            title,
            49,
            19,
            Some(&format!("<msg>{appmsg}</msg>")),
        )
        .await;
        Ok(batch.messages.len())
    }

    async fn build_tg_record_dataitems(
        &self,
        wxid: &str,
        msg: &TgMessage,
        idx: usize,
        en: bool,
    ) -> Vec<PreparedRecordItem> {
        let esc = escape_html;
        let from_our_bot = msg.forward_origin_user_id() == Some(self.bot_id);
        let extracted_text = if from_our_bot {
            msg.text
                .as_deref()
                .and_then(|t| extract_wx_invalid_sender_prefix(t, msg.entities.as_deref()))
        } else {
            None
        };
        let extracted_caption = if from_our_bot {
            msg.caption
                .as_deref()
                .and_then(|c| extract_wx_invalid_sender_prefix(c, msg.caption_entities.as_deref()))
        } else {
            None
        };
        let extracted_sender = extracted_text
            .as_ref()
            .or(extracted_caption.as_ref())
            .map(|(s, _)| s.as_str());

        let matched_inbox = self
            .resolve_forwarded_wechat_inbox(msg, extracted_sender)
            .await;

        let sender = extracted_sender
            .map(str::to_string)
            .or_else(|| {
                matched_inbox
                    .as_ref()
                    .and_then(|r| r.sender_name.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                if !from_our_bot {
                    msg.forward_origin_sender_name()
                } else {
                    None
                }
            })
            .unwrap_or_else(|| if en { "User".into() } else { "好友".into() });

        let ts = msg
            .forward_origin_date()
            .filter(|t| *t > 0)
            .unwrap_or(msg.date);
        let time_str = format_record_time(ts);
        let meta_xml = format!(
            "<sourcename>{}</sourcename><sourcetime>{}</sourcetime><srcMsgCreateTime>{}</srcMsgCreateTime>",
            esc(&sender),
            esc(&time_str),
            ts
        );
        let data_id = format!("tgfwd_{}_{}", msg.message_id, idx);
        let mut out = Vec::new();

        // 1. Reuse recent WeChat CDN credentials directly if matched to an `InboxMessage` (0 bytes uploaded!).
        if let Some(ref orig) = matched_inbox
            && let Some(src_xml) = extract_source_xml(orig.source.as_deref())
        {
            let recent = is_recent_cdn(orig.timestamp);
            match orig.msg_type.as_deref().unwrap_or("") {
                "image" if recent && msg.photo.is_some() => {
                    let aes = extract_xml_attr_simple(&src_xml, "aeskey");
                    let big = extract_xml_attr_simple(&src_xml, "cdnbigimgurl");
                    let mid = extract_xml_attr_simple(&src_xml, "cdnmidimgurl");
                    let data_url = if !big.is_empty() { big } else { mid };
                    if !aes.is_empty() && !data_url.is_empty() {
                        let thumb_url = {
                            let u = extract_xml_attr_simple(&src_xml, "cdnthumburl");
                            if u.is_empty() { data_url.clone() } else { u }
                        };
                        let thumb_key = {
                            let k = extract_xml_attr_simple(&src_xml, "cdnthumbaeskey");
                            if k.is_empty() { aes.clone() } else { k }
                        };
                        let t_len = extract_xml_attr_simple(&src_xml, "cdnthumblength");
                        let t_w = extract_xml_attr_simple(&src_xml, "cdnthumbwidth");
                        let t_h = extract_xml_attr_simple(&src_xml, "cdnthumbheight");
                        let d_len = {
                            let hd = extract_xml_attr_simple(&src_xml, "hdlength");
                            if !hd.is_empty() && hd != "0" {
                                hd
                            } else {
                                extract_xml_attr_simple(&src_xml, "length")
                            }
                        };
                        let md5 = extract_xml_attr_simple(&src_xml, "md5");
                        let item_xml = format!(
                            "<dataitem datatype=\"2\" dataid=\"{}\"><cdnthumburl>{}</cdnthumburl><cdnthumbkey>{}</cdnthumbkey><thumbsize>{}</thumbsize><thumbwidth>{}</thumbwidth><thumbheight>{}</thumbheight><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><datafmt>jpg</datafmt><thumbfiletype>1</thumbfiletype><filetype>2</filetype>{}</dataitem>",
                            esc(&data_id),
                            esc(&thumb_url),
                            esc(&thumb_key),
                            esc(if t_len.is_empty() { "0" } else { &t_len }),
                            esc(if t_w.is_empty() { "100" } else { &t_w }),
                            esc(if t_h.is_empty() { "100" } else { &t_h }),
                            esc(&data_url),
                            esc(&aes),
                            esc(&md5),
                            esc(if d_len.is_empty() { "0" } else { &d_len }),
                            meta_xml,
                        );
                        out.push(PreparedRecordItem {
                            xml: item_xml,
                            summary_line: format!(
                                "{sender}: {}",
                                if en { "[Image]" } else { "[图片]" }
                            ),
                        });
                        return out;
                    }
                }
                "file" if recent && msg.document.is_some() => {
                    if let Some(app) = bridge_core::parse_app_msg(&src_xml)
                        && !app.cdn_attach_url.is_empty()
                        && !app.aes_key.is_empty()
                    {
                        let title = if !app.title.trim().is_empty() {
                            app.title.trim().to_string()
                        } else {
                            orig.body.clone()
                        };
                        let ext = if !app.file_ext.trim().is_empty() {
                            app.file_ext.trim().to_string()
                        } else {
                            title.rsplit_once('.').map(|(_, e)| e).unwrap_or("").to_string()
                        };
                        let item_xml = format!(
                            "<dataitem datatype=\"8\" dataid=\"{}\"><datatitle>{}</datatitle><datafmt>{}</datafmt><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><filetype>5</filetype>{}</dataitem>",
                            esc(&data_id),
                            esc(&title),
                            esc(&ext),
                            esc(&app.cdn_attach_url),
                            esc(&app.aes_key),
                            esc(&app.md5),
                            app.total_len,
                            meta_xml,
                        );
                        out.push(PreparedRecordItem {
                            xml: item_xml,
                            summary_line: format!(
                                "{sender}: {}{title}",
                                if en { "[File]" } else { "[文件]" }
                            ),
                        });
                        return out;
                    }
                }
                "video" if recent && msg.video.is_some() => {
                    let vid_url = extract_xml_attr_simple(&src_xml, "cdnvideourl");
                    let aes = extract_xml_attr_simple(&src_xml, "aeskey");
                    if !vid_url.is_empty() && !aes.is_empty() {
                        let thumb_url = {
                            let u = extract_xml_attr_simple(&src_xml, "cdnthumburl");
                            if u.is_empty() { vid_url.clone() } else { u }
                        };
                        let thumb_key = {
                            let k = extract_xml_attr_simple(&src_xml, "cdnthumbaeskey");
                            if k.is_empty() { aes.clone() } else { k }
                        };
                        let t_len = extract_xml_attr_simple(&src_xml, "cdnthumblength");
                        let t_w = extract_xml_attr_simple(&src_xml, "cdnthumbwidth");
                        let t_h = extract_xml_attr_simple(&src_xml, "cdnthumbheight");
                        let d_len = extract_xml_attr_simple(&src_xml, "length");
                        let play_len = extract_xml_attr_simple(&src_xml, "playlength");
                        let md5 = extract_xml_attr_simple(&src_xml, "md5");
                        let item_xml = format!(
                            "<dataitem datatype=\"4\" dataid=\"{}\"><cdnthumburl>{}</cdnthumburl><cdnthumbkey>{}</cdnthumbkey><thumbsize>{}</thumbsize><thumbwidth>{}</thumbwidth><thumbheight>{}</thumbheight><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><datafmt>mp4</datafmt><duration>{}</duration><thumbfiletype>1</thumbfiletype><filetype>4</filetype>{}</dataitem>",
                            esc(&data_id),
                            esc(&thumb_url),
                            esc(&thumb_key),
                            esc(if t_len.is_empty() { "0" } else { &t_len }),
                            esc(if t_w.is_empty() { "100" } else { &t_w }),
                            esc(if t_h.is_empty() { "120" } else { &t_h }),
                            esc(&vid_url),
                            esc(&aes),
                            esc(&md5),
                            esc(if d_len.is_empty() { "0" } else { &d_len }),
                            esc(if play_len.is_empty() { "1" } else { &play_len }),
                            meta_xml,
                        );
                        out.push(PreparedRecordItem {
                            xml: item_xml,
                            summary_line: format!(
                                "{sender}: {}",
                                if en { "[Video]" } else { "[视频]" }
                            ),
                        });
                        return out;
                    }
                }
                "chat_histroy" | "chat_history" => {
                    if let Some(nested_rec) = extract_recordinfo_fragment(&src_xml) {
                        let nested_title = if !orig.body.trim().is_empty() {
                            orig.body.trim().to_string()
                        } else if en {
                            "Chat History".into()
                        } else {
                            "聊天记录".into()
                        };
                        let item_xml = format!(
                            "<dataitem datatype=\"17\" dataid=\"{}\"><datatitle>{}</datatitle><recordxml>{}</recordxml>{}</dataitem>",
                            esc(&data_id),
                            esc(&nested_title),
                            nested_rec,
                            meta_xml,
                        );
                        out.push(PreparedRecordItem {
                            xml: item_xml,
                            summary_line: format!(
                                "{sender}: {}",
                                if en { "[Chat History]" } else { "[聊天记录]" }
                            ),
                        });
                        return out;
                    }
                }
                _ => {}
            }
        }

        // 2. Otherwise, handle Telegram native media (download + `UploadFileBinary` -> CDN `<dataitem>`).
        let mut handled_media = false;

        if let Some(photos) = msg.photo.as_ref()
            && let Some(best) = photos.iter().max_by_key(|p| p.width * p.height)
            && let Ok((_, bytes)) = self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &best.file_id,
                    best.file_size,
                    "photo.jpg",
                )
                .await
            && !bytes.is_empty()
            && bytes.len() <= MAX_TG_RECORD_UPLOAD_BYTES
        {
            let full_md5 = md5_hex(&bytes);
            if let Ok(uploaded) = self
                .wx
                .upload_file_cdn(wxid, &format!("photo_{}.jpg", msg.message_id), bytes)
                .await
            {
                let item_xml = format!(
                    "<dataitem datatype=\"2\" dataid=\"{}\"><cdnthumburl>{}</cdnthumburl><cdnthumbkey>{}</cdnthumbkey><thumbfullmd5>{}</thumbfullmd5><thumbsize>{}</thumbsize><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><datafmt>jpg</datafmt><thumbfiletype>5</thumbfiletype><filetype>5</filetype>{}</dataitem>",
                    esc(&data_id),
                    esc(&uploaded.cdn_url),
                    esc(&uploaded.cdn_key),
                    esc(&full_md5),
                    uploaded.total_len,
                    esc(&uploaded.cdn_url),
                    esc(&uploaded.cdn_key),
                    esc(&full_md5),
                    uploaded.total_len,
                    meta_xml,
                );
                out.push(PreparedRecordItem {
                    xml: item_xml,
                    summary_line: format!("{sender}: {}", if en { "[Image]" } else { "[图片]" }),
                });
                handled_media = true;
            }
        } else if let Some(doc) = msg.document.as_ref() {
            let fname = doc
                .file_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("file.bin");
            if doc
                .file_size
                .is_none_or(|s| (s as usize) <= MAX_TG_RECORD_UPLOAD_BYTES)
                && let Ok((_, bytes)) = self
                    .download_tg_media(msg.chat.id, msg.message_id, &doc.file_id, doc.file_size, fname)
                    .await
                && !bytes.is_empty()
                && bytes.len() <= MAX_TG_RECORD_UPLOAD_BYTES
            {
                let full_md5 = md5_hex(&bytes);
                let ext = fname.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
                if let Ok(uploaded) = self.wx.upload_file_cdn(wxid, fname, bytes).await {
                    let item_xml = format!(
                        "<dataitem datatype=\"8\" dataid=\"{}\"><datatitle>{}</datatitle><datafmt>{}</datafmt><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><filetype>5</filetype>{}</dataitem>",
                        esc(&data_id),
                        esc(fname),
                        esc(ext),
                        esc(&uploaded.cdn_url),
                        esc(&uploaded.cdn_key),
                        esc(&full_md5),
                        uploaded.total_len,
                        meta_xml,
                    );
                    out.push(PreparedRecordItem {
                        xml: item_xml,
                        summary_line: format!(
                            "{sender}: {}{fname}",
                            if en { "[File]" } else { "[文件]" }
                        ),
                    });
                    handled_media = true;
                }
            }
        } else if let Some(video) = msg.video.as_ref() {
            let fname = video
                .file_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("video.mp4");
            if video
                .file_size
                .is_none_or(|s| (s as usize) <= MAX_TG_RECORD_UPLOAD_BYTES)
                && let Ok((_, bytes)) = self
                    .download_tg_media(
                        msg.chat.id,
                        msg.message_id,
                        &video.file_id,
                        video.file_size,
                        fname,
                    )
                    .await
                && !bytes.is_empty()
                && bytes.len() <= MAX_TG_RECORD_UPLOAD_BYTES
            {
                let full_md5 = md5_hex(&bytes);
                if let Ok(uploaded) = self.wx.upload_file_cdn(wxid, fname, bytes).await {
                    let item_xml = format!(
                        "<dataitem datatype=\"8\" dataid=\"{}\"><datatitle>{}</datatitle><datafmt>mp4</datafmt><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><filetype>5</filetype>{}</dataitem>",
                        esc(&data_id),
                        esc(fname),
                        esc(&uploaded.cdn_url),
                        esc(&uploaded.cdn_key),
                        esc(&full_md5),
                        uploaded.total_len,
                        meta_xml,
                    );
                    out.push(PreparedRecordItem {
                        xml: item_xml,
                        summary_line: format!("{sender}: {}", if en { "[Video]" } else { "[视频]" }),
                    });
                    handled_media = true;
                }
            }
        } else if let Some(loc) = msg.location.as_ref() {
            let (title, addr) = if let Some(v) = msg.venue.as_ref() {
                (v.title.as_str(), v.address.as_str())
            } else {
                (if en { "Location" } else { "位置" }, "")
            };
            let item_xml = format!(
                "<dataitem datatype=\"6\" dataid=\"{}\"><locitem><label>{}</label><poiname>{}</poiname><lng>{}</lng><lat>{}</lat><scale>15</scale></locitem>{}</dataitem>",
                esc(&data_id),
                esc(addr),
                esc(title),
                loc.longitude,
                loc.latitude,
                meta_xml,
            );
            out.push(PreparedRecordItem {
                xml: item_xml,
                summary_line: format!("{sender}: {}{title}", if en { "[Location]" } else { "[位置]" }),
            });
            handled_media = true;
        }

        // Emit text body or media caption if present.
        let clean_text = if let Some((_, rest)) = extracted_text {
            Some(rest)
        } else {
            msg.text.clone()
        };
        let clean_caption = if let Some((_, rest)) = extracted_caption {
            Some(rest)
        } else {
            msg.caption.clone()
        };
        let text_to_emit = if handled_media {
            clean_caption.filter(|s| !s.trim().is_empty())
        } else {
            clean_text
                .or(clean_caption)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    Some(if msg.sticker.is_some() {
                        if en { "[Sticker]".into() } else { "[表情]".into() }
                    } else if msg.voice.is_some() {
                        if en { "[Voice]".into() } else { "[语音]".into() }
                    } else if msg.photo.is_some() {
                        if en { "[Image]".into() } else { "[图片]".into() }
                    } else if msg.video.is_some() {
                        if en { "[Video]".into() } else { "[视频]".into() }
                    } else if let Some(doc) = msg.document.as_ref() {
                        format!(
                            "{}{}",
                            if en { "[File] " } else { "[文件] " },
                            doc.file_name.as_deref().unwrap_or("file")
                        )
                    } else if en {
                        "[Message]".into()
                    } else {
                        "[消息]".into()
                    })
                })
        };

        if let Some(body) = text_to_emit {
            let trimmed = body.trim();
            if !trimmed.is_empty() {
                let text_id = if handled_media {
                    format!("{data_id}_cap")
                } else {
                    data_id
                };
                let item_xml = format!(
                    "<dataitem datatype=\"1\" dataid=\"{}\"><datadesc>{}</datadesc>{}</dataitem>",
                    esc(&text_id),
                    esc(trimmed),
                    meta_xml,
                );
                let preview: String = trimmed.replace('\n', " ").chars().take(60).collect();
                out.push(PreparedRecordItem {
                    xml: item_xml,
                    summary_line: format!("{sender}: {preview}"),
                });
            }
        }

        out
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_tg_forwarded_inbox(
        &self,
        self_wxid: &str,
        target_wxid: &str,
        receipt: &wechat_pad::SendReceipt,
        msg_type: &str,
        body: String,
        wire_type: i32,
        app_type: i32,
        source_xml: Option<&str>,
    ) {
        let ts = if receipt.create_time > 0 {
            receipt.create_time
        } else {
            Utc::now().timestamp()
        };
        let confirmed = !receipt.new_msg_id.is_empty();
        let mut src = serde_json::json!({
            "MsgType": wire_type,
            "AppType": app_type,
            "MsgId": receipt.msg_id.to_string(),
            "CreateTime": ts,
            "FromUserName": self_wxid,
            "ToUserName": target_wxid,
            "NewMsgId": receipt.new_msg_id,
            "origin": "telegram",
        });
        if let Some(xml) = source_xml
            && let Some(obj) = src.as_object_mut()
        {
            obj.insert("xml".into(), serde_json::json!(xml));
        }
        let details = serde_json::json!({
            "origin": "telegram",
            "forwarded": true,
            "title": body,
        });
        let mut inbox = InboxMessage {
            id: 0,
            request_id: None,
            wxid: target_wxid.to_string(),
            remote_id: confirmed.then_some(receipt.new_msg_id.clone()),
            sender_id: Some(self_wxid.to_string()),
            sender_name: None,
            body,
            direction: "outgoing".into(),
            msg_type: Some(msg_type.to_string()),
            status: if confirmed { "submitted" } else { "unknown" }.into(),
            timestamp: ts,
            attachment_id: None,
            telegram_status: Some("synced".into()),
            source: Some(src.to_string()),
            details: Some(details.to_string()),
            body_format: None,
            hidden: 0,
            revoke_status: None,
            revoke_telegram_status: None,
            revoked_at: None,
        };
        if let Ok(id) = self.store.insert_inbox_message(&inbox).await {
            inbox.id = id;
            if let Some(wui) = self.webui_state.as_ref() {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(inbox),
                });
                wui.publish_event(WebUiEvent::Contacts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_wx_invalid_sender_prefix_utf16_safe() {
        let text = "张三🎉\n你好世界";
        let entities = vec![TgMessageEntity {
            kind: "text_link".into(),
            offset: 0,
            // 张 (1) + 三 (1) + 🎉 (2 UTF-16 code units) = 4
            length: 4,
            url: Some("https://wx.invalid".into()),
            custom_emoji_id: None,
        }];
        let res = extract_wx_invalid_sender_prefix(text, Some(&entities));
        assert_eq!(res, Some(("张三🎉".into(), "你好世界".into())));
    }

    #[test]
    fn summarizes_mixed_tg_batch_counts() {
        let m1: TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 1, "date": 100, "chat": {"id": -1, "type": "supergroup"}, "text": "hi"
        }))
        .unwrap();
        let m2: TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 2, "date": 101, "chat": {"id": -1, "type": "supergroup"},
            "photo": [{"file_id": "p1", "width": 100, "height": 100}]
        }))
        .unwrap();
        let summary = summarize_tg_batch(&[m1, m2], false);
        assert!(summary.contains("2"));
        assert!(summary.contains("1 文字"));
        assert!(summary.contains("1 图片"));
    }
}
