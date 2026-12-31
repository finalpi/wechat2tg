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
    messages: Vec<TgMessage>,
}

struct PendingForwardBatch {
    created_at: Instant,
    binding: Binding,
    wxid: String,
    messages: Vec<TgMessage>,
    raw_deleted: bool,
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
/// `<a href="https://wx.invalid">Sender</a>` prefix (Telegram normalizes it to `https://wx.invalid/`).
/// Uses UTF-16 offsets per Telegram Bot API.
pub(crate) fn extract_wx_invalid_sender_prefix(
    text: &str,
    entities: Option<&[TgMessageEntity]>,
) -> Option<(String, String)> {
    let entities = entities?;
    let ent = entities.iter().find(|e| {
        e.kind == "text_link"
            && e.offset <= 4
            && e.length > 0
            && e.url.as_deref().is_some_and(|u| {
                let norm = u.trim().trim_end_matches('/');
                norm.eq_ignore_ascii_case("https://wx.invalid")
                    || norm.eq_ignore_ascii_case("http://wx.invalid")
            })
    })?;
    let target_start = ent.offset;
    let target_end = ent.offset + ent.length;
    let mut utf16_pos = 0usize;
    let mut start_byte = (target_start == 0).then_some(0usize);
    let mut end_byte = None;
    for (byte_idx, ch) in text.char_indices() {
        if utf16_pos == target_start && start_byte.is_none() {
            start_byte = Some(byte_idx);
        }
        if utf16_pos == target_end {
            end_byte = Some(byte_idx);
            break;
        }
        utf16_pos += ch.len_utf16();
    }
    if utf16_pos == target_end && end_byte.is_none() {
        end_byte = Some(text.len());
    }
    let (start, end) = (start_byte?, end_byte?);
    let sender = text[start..end].trim();
    if sender.is_empty() {
        return None;
    }
    // Strip the sender header line (including optional member badge/separator before the first newline).
    let after = &text[end..];
    let rest = if let Some(nl) = after.find('\n') {
        let between = after[..nl].trim();
        if between.is_empty() || between.starts_with('·') || between.starts_with(':') || between.starts_with('：') {
            after[nl + 1..].to_string()
        } else {
            after.trim_start_matches([':', '：', ' ', '\t']).to_string()
        }
    } else {
        after.trim_start_matches([':', '：', ' ', '\t']).to_string()
    };
    Some((sender.to_string(), rest))
}

fn strip_leading_sender_line(text: &str, sender: &str) -> String {
    let s = sender.trim();
    if s.is_empty() {
        return text.to_string();
    }
    if let Some((first, rest)) = text.split_once('\n') {
        let first_clean = first.trim().trim_start_matches('👤').trim();
        if first_clean == s
            || first_clean.strip_prefix(s).is_some_and(|tail| {
                let t = tail.trim();
                t.is_empty() || t == ":" || t == "：" || t.starts_with('·')
            })
        {
            return rest.to_string();
        }
    }
    text.to_string()
}

fn derive_merged_title_from_senders(senders: &[String], en: bool) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for s in senders {
        let t = s.trim();
        if !t.is_empty() && !unique.contains(&t) {
            unique.push(t);
        }
    }
    match unique.as_slice() {
        [] => if en { "Chat History".into() } else { "聊天记录".into() },
        [a] => if en { format!("{a}'s Chat History") } else { format!("{a}的聊天记录") },
        [a, b] => if en {
            format!("Chat History for {a} and {b}")
        } else {
            format!("{a}和{b}的聊天记录")
        },
        _ => if en { "Group Chat History".into() } else { "群聊的聊天记录".into() },
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForwardOriginCheck {
    BridgeOrigin,
    CheckChat { chat_id: i64, message_id: Option<i64> },
    Unrelated,
}

fn classify_tg_forward_origin(msg: &TgMessage, bot_id: i64, owner_id: i64) -> ForwardOriginCheck {
    if !msg.is_forwarded() {
        return ForwardOriginCheck::Unrelated;
    }
    let owner_names_match = |candidate: &str| -> bool {
        let cand = candidate.trim();
        if cand.is_empty() {
            return false;
        }
        if let Some(from) = msg.from.as_ref() {
            if let Some(full) = super::tg_inbound::format_tg_user_display_name(from)
                && full.trim() == cand
            {
                return true;
            }
            if from.first_name.trim() == cand {
                return true;
            }
        }
        false
    };

    if let Some(origin) = msg.forward_origin.as_ref() {
        return match origin {
            telegram::TgMessageOrigin::User { sender_user, .. } => {
                if sender_user.id == bot_id || (owner_id > 0 && sender_user.id == owner_id) {
                    ForwardOriginCheck::BridgeOrigin
                } else {
                    ForwardOriginCheck::Unrelated
                }
            }
            telegram::TgMessageOrigin::HiddenUser {
                sender_user_name, ..
            } => {
                if owner_names_match(sender_user_name) {
                    ForwardOriginCheck::BridgeOrigin
                } else {
                    ForwardOriginCheck::Unrelated
                }
            }
            telegram::TgMessageOrigin::Channel {
                chat, message_id, ..
            } => ForwardOriginCheck::CheckChat {
                chat_id: chat.id,
                message_id: (*message_id).filter(|id| *id > 0),
            },
            telegram::TgMessageOrigin::Chat { sender_chat, .. } => ForwardOriginCheck::CheckChat {
                chat_id: sender_chat.id,
                message_id: None,
            },
        };
    }

    if let Some(chat) = msg.forward_from_chat.as_ref() {
        return ForwardOriginCheck::CheckChat {
            chat_id: chat.id,
            message_id: msg.forward_from_message_id.filter(|id| *id > 0),
        };
    }
    if let Some(u) = msg.forward_from.as_ref() {
        return if u.id == bot_id || (owner_id > 0 && u.id == owner_id) {
            ForwardOriginCheck::BridgeOrigin
        } else {
            ForwardOriginCheck::Unrelated
        };
    }
    if let Some(name) = msg.forward_sender_name.as_deref() {
        return if owner_names_match(name) {
            ForwardOriginCheck::BridgeOrigin
        } else {
            ForwardOriginCheck::Unrelated
        };
    }
    ForwardOriginCheck::Unrelated
}

impl Bridge {
    /// Returns `true` only when a forwarded Telegram message actually originates from a
    /// WeChat-bridged conversation (our bot, the owner's own messages, a tracked `message_link`,
    /// or a bound Telegram chat / managed forum). Messages forwarded from unrelated Telegram
    /// channels, groups, or third-party users return `false` so they bypass the WeChat
    /// merge-forward confirmation pipeline and send normally.
    pub(super) async fn is_wechat_bridge_forward_origin(&self, msg: &TgMessage) -> bool {
        match classify_tg_forward_origin(msg, self.bot_id, self.owner_id()) {
            ForwardOriginCheck::BridgeOrigin => true,
            ForwardOriginCheck::Unrelated => false,
            ForwardOriginCheck::CheckChat {
                chat_id,
                message_id,
            } => {
                if let Some(mid) = message_id
                    && self
                        .store
                        .find_link_by_tg(chat_id, mid)
                        .await
                        .ok()
                        .flatten()
                        .is_some()
                {
                    return true;
                }
                if self
                    .store
                    .get_binding_by_tg(chat_id, None)
                    .await
                    .ok()
                    .flatten()
                    .is_some()
                {
                    return true;
                }
                self.store
                    .managed_forum_ids()
                    .await
                    .ok()
                    .is_some_and(|ids| ids.contains(&chat_id))
            }
        }
    }

    /// Buffers owner-forwarded Telegram messages in a bound chat/topic for a short debounce
    /// window (`950ms`). Single forwards execute immediately (with zero-upload WeChat fast-paths);
    /// multi-message forwards display a confirmation card (`Merged` / `One by One` / `Cancel`).
    pub(super) async fn enqueue_tg_forward(
        self: &Arc<Self>,
        msg: TgMessage,
        binding: Binding,
        wxid: String,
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
            self.deliver_single_forwarded_tg_message(msg, batch.binding, batch.wxid, false)
                .await;
            return;
        }

        // Multiple forwarded messages: immediately assemble a local preview ChatRecord (no media
        // uploads yet), send a Rich confirmation preview card matching normal group chat-record
        // styling, and delete the raw forwarded bubbles right away so the chat stays tidy.
        let batch_id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let en = self.is_en().await;
        let preview_record = self
            .build_preview_tg_chat_record(&batch.wxid, &batch.messages, en)
            .await;
        let summary = summarize_tg_batch(&batch.messages, en);
        let hint = if en {
            "Choose how to forward to WeChat:"
        } else {
            "请选择发送到微信的方式："
        };
        let footer_note = if en {
            format!("{summary} · Choose how to forward to WeChat")
        } else {
            format!("{summary} · 请选择发送到微信的方式")
        };
        let markup = InlineKeyboardMarkup {
            rows: vec![
                vec![
                    InlineButton::callback(
                        if en {
                            "📦 Merge & Forward"
                        } else {
                            "📦 合并转发"
                        },
                        format!("tgfwd:m:{batch_id}"),
                    )
                    .with_style("primary"),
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

        let raw_msg_ids: Vec<(i64, i64)> = batch
            .messages
            .iter()
            .map(|m| (m.chat.id, m.message_id))
            .collect();

        {
            let mut mgr = self.tg_forwards.lock().await;
            mgr.prune_expired();
            mgr.pending.insert(
                batch_id.clone(),
                PendingForwardBatch {
                    created_at: Instant::now(),
                    binding: batch.binding,
                    wxid: batch.wxid,
                    messages: batch.messages,
                    raw_deleted: false,
                },
            );
        }

        let preview_sent = if let Some(ref record) = preview_record {
            self.send_tg_chat_record_card(
                scope.0,
                scope.1,
                record,
                None,
                Some(&footer_note),
                Some(&markup),
                Some(&markup),
            )
            .await
            .is_some()
        } else {
            let fallback_html = format!("{summary}\n<i>{hint}</i>");
            self.tg
                .send_message(
                    scope.0,
                    &fallback_html,
                    &SendOptions {
                        topic_id: scope.1,
                        reply_markup: Some(markup),
                        ..Default::default()
                    },
                )
                .await
                .is_ok()
        };

        if preview_sent {
            for (cid, mid) in raw_msg_ids {
                let _ = self.tg.delete_message(cid, mid).await;
            }
            let mut mgr = self.tg_forwards.lock().await;
            if let Some(pending) = mgr.pending.get_mut(&batch_id) {
                pending.raw_deleted = true;
            }
        }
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
            if let Some(m) = cb.message.as_ref()
                && self.tg.delete_message(m.chat.id, m.message_id).await.is_err()
            {
                let _ = self
                    .tg
                    .edit_message_reply_markup(m.chat.id, m.message_id, None)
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
            if let Some(m) = cb.message.as_ref()
                && self.tg.delete_message(m.chat.id, m.message_id).await.is_err()
            {
                let _ = self
                    .tg
                    .edit_message_reply_markup(m.chat.id, m.message_id, None)
                    .await;
            }
            if !batch.raw_deleted {
                for raw in &batch.messages {
                    let _ = self.tg.delete_message(raw.chat.id, raw.message_id).await;
                }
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
        // Clear buttons immediately (works on both Rich and compat cards, preventing double-clicks).
        if let Some(m) = cb.message.as_ref() {
            let _ = self
                .tg
                .edit_message_reply_markup(m.chat.id, m.message_id, None)
                .await;
        }

        let outcome_html = if op == "m" {
            match self
                .execute_merged_tg_forward(&batch, cb.message.as_ref(), en)
                .await
            {
                Ok(true) => {
                    // Confirm card and raw forwarded messages were cleanly replaced by
                    // a unified Rich Telegram chat-record card; nothing left to post.
                    return;
                }
                Ok(false) => {
                    if en {
                        format!("✅ Merged & forwarded <b>{count}</b> messages to WeChat.")
                    } else {
                        format!("✅ 已合并转发 <b>{count}</b> 条消息到微信。")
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
            let raw_deleted = batch.raw_deleted;
            for msg in batch.messages {
                self.deliver_single_forwarded_tg_message(
                    msg,
                    batch.binding.clone(),
                    batch.wxid.clone(),
                    raw_deleted,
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
            let chat_id = m.chat.id;
            let topic_id = m.message_thread_id;
            let _ = self.tg.delete_message(chat_id, m.message_id).await;
            let _ = self
                .tg
                .send_message(
                    chat_id,
                    &outcome_html,
                    &SendOptions {
                        topic_id,
                        ..Default::default()
                    },
                )
                .await;
        }
    }

    async fn resolve_self_nickname(&self, self_wxid: &str) -> String {
        if let Ok(Some(sess)) = self.store.get_session().await
            && !sess.nickname.trim().is_empty()
        {
            return sess.nickname;
        }
        if let Ok(Some(c)) = self.store.get_contact(self_wxid).await {
            let dn = c.display_name();
            if !dn.trim().is_empty() {
                return dn.to_string();
            }
        }
        self_wxid.to_string()
    }

    async fn resolve_forwarded_wechat_inbox_with_recent(
        &self,
        msg: &TgMessage,
        extracted_sender: Option<&str>,
        clean_text: Option<&str>,
        recent_cache: Option<&[InboxMessage]>,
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

        // Tier 2: Message was forwarded from our own bot OR from the owner (e.g. owner's own TG replies
        // forwarded from another bound group).
        let fwd_uid = msg.forward_origin_user_id();
        let owner_id = self.owner_id();
        let eligible_origin = fwd_uid == Some(self.bot_id)
            || (owner_id > 0 && fwd_uid == Some(owner_id))
            || matches!(
                msg.forward_origin.as_ref(),
                Some(telegram::TgMessageOrigin::HiddenUser { .. })
            );
        if !eligible_origin {
            return None;
        }
        let fwd_ts = msg.forward_origin_date().unwrap_or(0);
        if fwd_ts <= 0 {
            return None;
        }

        let owned_recent;
        let recent: &[InboxMessage] = if let Some(slice) = recent_cache {
            slice
        } else {
            let latest = self.store.latest_inbox_id().await.ok()?;
            if latest <= 0 {
                return None;
            }
            owned_recent = self
                .store
                .list_inbox_after(latest.saturating_sub(300), 300)
                .await
                .ok()?;
            &owned_recent
        };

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

        // 2d. Text -> check `chat_histroy` first (picking closest timestamp match so nested
        // forwards of multiple chat histories always resolve to the exact record), then exact
        // `text` / `quote` body match (recovers authentic WeChat sender even when `sender_streak`
        // hid the prefix!).
        if let Some(text) = clean_text
            .or(msg.text.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if fwd_uid == Some(self.bot_id)
                && let Some(best_record) = recent
                    .iter()
                    .filter(|row| {
                        matches!(
                            row.msg_type.as_deref(),
                            Some("chat_histroy" | "chat_history")
                        ) && (row.timestamp - fwd_ts).abs() <= 180
                    })
                    .filter(|row| {
                        let title = row.body.trim();
                        (!title.is_empty() && text.contains(title))
                            || text.contains("聊天记录")
                            || text.contains("Chat History")
                    })
                    .min_by_key(|row| (row.timestamp - fwd_ts).abs())
            {
                return Some(best_record.clone());
            }
            for row in recent.iter().rev() {
                if !matches!(row.msg_type.as_deref(), Some("text" | "quote") | None) {
                    continue;
                }
                if (row.timestamp - fwd_ts).abs() > 180 {
                    continue;
                }
                let rb = row.body.trim();
                if rb.is_empty() {
                    continue;
                }
                if rb == text
                    || row
                        .sender_name
                        .as_deref()
                        .is_some_and(|sn| strip_leading_sender_line(text, sn).trim() == rb)
                {
                    return Some(row.clone());
                }
            }
        }

        None
    }

    /// Tries to resolve a forwarded Telegram message back to its original WeChat `InboxMessage`
    /// so we can reuse WeChat CDN credentials (zero upload) and restore authentic sender names.
    async fn resolve_forwarded_wechat_inbox(
        &self,
        msg: &TgMessage,
        extracted_sender: Option<&str>,
    ) -> Option<InboxMessage> {
        self.resolve_forwarded_wechat_inbox_with_recent(msg, extracted_sender, None, None)
            .await
    }

    async fn deliver_single_forwarded_tg_message(
        self: &Arc<Self>,
        msg: TgMessage,
        binding: Binding,
        wxid: String,
        raw_already_deleted: bool,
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
                    let wrapped_xml = format!("<msg>{appmsg}</msg>");
                    let inbox_row_id = self
                        .record_tg_forwarded_inbox(
                            &wxid,
                            &binding.wxid,
                            &receipt,
                            "chat_histroy",
                            title,
                            49,
                            19,
                            Some(&wrapped_xml),
                        )
                        .await;
                    let self_name = self.resolve_self_nickname(&wxid).await;
                    let en = self.is_en().await;
                    if self
                        .post_unified_tg_record_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            &binding.wxid,
                            &wxid,
                            &self_name,
                            &receipt,
                            &wrapped_xml,
                            inbox_row_id,
                            en,
                        )
                        .await
                        && !raw_already_deleted
                    {
                        let _ = self.tg.delete_message(msg.chat.id, msg.message_id).await;
                    }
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

        // Default: strip synthetic `https://wx.invalid` sender prefix on forwarded text/caption
        // before handing to the standard Telegram -> WeChat delivery path.
        let mut clean_msg = msg;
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
        self.dispatch_bound_telegram_message(clean_msg, binding, wxid, true)
            .await;
    }

    async fn execute_merged_tg_forward(
        &self,
        batch: &PendingForwardBatch,
        confirm_msg: Option<&TgMessage>,
        en: bool,
    ) -> Result<bool> {
        let self_name = self.resolve_self_nickname(&batch.wxid).await;
        let latest = self.store.latest_inbox_id().await.unwrap_or(0);
        let recent_cache = if latest > 0 {
            self.store
                .list_inbox_after(latest.saturating_sub(300), 300)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut items = Vec::with_capacity(batch.messages.len());
        let mut matched_convs: Vec<String> = Vec::new();
        let mut resolved_senders: Vec<String> = Vec::new();
        let mut last_bot_sender: Option<String> = None;

        for (idx, msg) in batch.messages.iter().enumerate() {
            let (mut built, sender_used, matched_conv) = self
                .build_tg_record_dataitems(
                    &batch.wxid,
                    &self_name,
                    msg,
                    idx,
                    en,
                    &recent_cache,
                    last_bot_sender.as_deref(),
                )
                .await;
            if msg.forward_origin_user_id() == Some(self.bot_id) && !sender_used.is_empty() {
                last_bot_sender = Some(sender_used.clone());
            } else if msg.forward_origin_user_id() != Some(self.bot_id) {
                last_bot_sender = None;
            }
            if !sender_used.is_empty() {
                resolved_senders.push(sender_used);
            }
            if let Some(conv) = matched_conv {
                matched_convs.push(conv);
            }
            items.append(&mut built);
        }
        if items.is_empty() {
            anyhow::bail!("no forwardable items in batch");
        }

        let title = if let Some(first_conv) = matched_convs.first()
            && matched_convs.iter().all(|c| c == first_conv)
        {
            if first_conv.ends_with("@chatroom") || first_conv.ends_with("@im.chatroom") {
                if en {
                    "Group Chat History".to_string()
                } else {
                    "群聊的聊天记录".to_string()
                }
            } else {
                let peer_name = if let Ok(Some(c)) = self.store.get_contact(first_conv).await {
                    let dn = c.display_name();
                    if !dn.trim().is_empty() {
                        dn.to_string()
                    } else {
                        first_conv.clone()
                    }
                } else {
                    first_conv.clone()
                };
                if en {
                    format!("Chat History for {self_name} and {peer_name}")
                } else {
                    format!("{self_name}和{peer_name}的聊天记录")
                }
            }
        } else {
            derive_merged_title_from_senders(&resolved_senders, en)
        };

        let appmsg = assemble_merged_appmsg(&title, &items);

        self.unarchive_if_needed(&batch.binding).await;
        let conv_lock = self.conversation_send_lock(&batch.binding.wxid).await;
        let _guard = conv_lock.lock().await;
        let receipt = self
            .wx
            .send_app_xml(&batch.wxid, &batch.binding.wxid, &appmsg, 19)
            .await?;

        let wrapped_xml = format!("<msg>{appmsg}</msg>");
        let inbox_row_id = self
            .record_tg_forwarded_inbox(
                &batch.wxid,
                &batch.binding.wxid,
                &receipt,
                "chat_histroy",
                title,
                49,
                19,
                Some(&wrapped_xml),
            )
            .await;

        let target_chat = confirm_msg
            .map(|m| m.chat.id)
            .or_else(|| batch.messages.first().map(|m| m.chat.id))
            .unwrap_or(batch.binding.tg_chat_id);
        let target_topic = confirm_msg
            .and_then(|m| m.message_thread_id)
            .or(batch.binding.tg_topic_id);

        // Replace the N raw forwarded messages + temporary confirmation prompt with ONE
        // clean, linked Telegram Chat History Card so the chat stays tidy and the card can
        // be expanded, downloaded, recalled, or forwarded again as a nested record.
        let posted = self
            .post_unified_tg_record_card(
                target_chat,
                target_topic,
                &batch.binding.wxid,
                &batch.wxid,
                &self_name,
                &receipt,
                &wrapped_xml,
                inbox_row_id,
                en,
            )
            .await;

        if posted {
            if !batch.raw_deleted {
                for m in &batch.messages {
                    let _ = self.tg.delete_message(m.chat.id, m.message_id).await;
                }
            }
            if let Some(cm) = confirm_msg {
                let _ = self.tg.delete_message(cm.chat.id, cm.message_id).await;
            }
            return Ok(true);
        }

        Ok(false)
    }

    /// Builds a lightweight local `ChatRecord` preview during confirmation (zero media uploads)
    /// so the user immediately sees the merged card styling before choosing Merge vs One-by-One.
    async fn build_preview_tg_chat_record(
        &self,
        wxid: &str,
        messages: &[TgMessage],
        en: bool,
    ) -> Option<bridge_core::ChatRecord> {
        let self_name = self.resolve_self_nickname(wxid).await;
        let latest = self.store.latest_inbox_id().await.unwrap_or(0);
        let recent_cache = if latest > 0 {
            self.store
                .list_inbox_after(latest.saturating_sub(300), 300)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let esc = escape_html;
        let mut items_xml = String::new();
        let mut item_count = 0usize;
        let mut matched_convs: Vec<String> = Vec::new();
        let mut resolved_senders: Vec<String> = Vec::new();
        let mut last_bot_sender: Option<String> = None;

        for (idx, msg) in messages.iter().enumerate() {
            let fwd_uid = msg.forward_origin_user_id();
            let from_our_bot = fwd_uid == Some(self.bot_id);
            let from_owner = self.owner_id() > 0 && fwd_uid == Some(self.owner_id());
            let extracted_text = msg
                .text
                .as_deref()
                .and_then(|t| extract_wx_invalid_sender_prefix(t, msg.entities.as_deref()));
            let extracted_caption = msg
                .caption
                .as_deref()
                .and_then(|c| extract_wx_invalid_sender_prefix(c, msg.caption_entities.as_deref()));
            let extracted_sender = extracted_text
                .as_ref()
                .or(extracted_caption.as_ref())
                .map(|(s, _)| s.as_str());
            let clean_text_hint = extracted_text
                .as_ref()
                .map(|(_, rest)| rest.as_str())
                .or(msg.text.as_deref());

            let matched_inbox = self
                .resolve_forwarded_wechat_inbox_with_recent(
                    msg,
                    extracted_sender,
                    clean_text_hint,
                    Some(&recent_cache),
                )
                .await;
            if let Some(ref orig) = matched_inbox {
                matched_convs.push(orig.wxid.clone());
            }

            let sender = extracted_sender
                .map(str::to_string)
                .or_else(|| {
                    matched_inbox.as_ref().and_then(|r| {
                        if r.direction == "outgoing" {
                            Some(self_name.clone())
                        } else {
                            r.sender_name
                                .clone()
                                .filter(|s| !s.trim().is_empty())
                        }
                    })
                })
                .or_else(|| from_owner.then(|| self_name.clone()))
                .or_else(|| {
                    if from_our_bot {
                        last_bot_sender.clone()
                    } else {
                        msg.forward_origin_sender_name()
                    }
                })
                .unwrap_or_else(|| if en { "User".into() } else { "好友".into() });

            if from_our_bot && !sender.is_empty() {
                last_bot_sender = Some(sender.clone());
            } else if !from_our_bot {
                last_bot_sender = None;
            }
            if !sender.is_empty() {
                resolved_senders.push(sender.clone());
            }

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

            let body = if let Some(ref orig) = matched_inbox
                && matches!(
                    orig.msg_type.as_deref(),
                    Some("chat_histroy" | "chat_history")
                )
            {
                let nested_title = orig.body.trim();
                if !nested_title.is_empty() {
                    nested_title.to_string()
                } else if en {
                    "[Chat History]".into()
                } else {
                    "[聊天记录]".into()
                }
            } else if msg.photo.is_some() {
                let cap = extracted_caption
                    .map(|(_, rest)| rest)
                    .or_else(|| {
                        msg.caption
                            .as_deref()
                            .map(|c| strip_leading_sender_line(c, &sender))
                    })
                    .unwrap_or_default();
                let tag = if en { "[Image]" } else { "[图片]" };
                if cap.trim().is_empty() {
                    tag.into()
                } else {
                    format!("{tag} {}", cap.trim())
                }
            } else if let Some(doc) = msg.document.as_ref() {
                let fname = doc
                    .file_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("file");
                format!("{}{fname}", if en { "[File] " } else { "[文件] " })
            } else if msg.video.is_some() || msg.video_note.is_some() || msg.animation.is_some() {
                if en { "[Video]".into() } else { "[视频]".into() }
            } else if let Some(loc) = msg.location.as_ref() {
                let title = msg
                    .venue
                    .as_ref()
                    .map(|v| v.title.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("");
                if !title.is_empty() {
                    format!("{}{title}", if en { "[Location] " } else { "[位置] " })
                } else {
                    format!(
                        "{}({:.4}, {:.4})",
                        if en { "[Location] " } else { "[位置] " },
                        loc.latitude,
                        loc.longitude
                    )
                }
            } else {
                let clean = extracted_text
                    .map(|(_, rest)| rest)
                    .or_else(|| {
                        msg.text
                            .as_deref()
                            .map(|t| strip_leading_sender_line(t, &sender))
                    })
                    .unwrap_or_default();
                let trimmed = clean.trim();
                if !trimmed.is_empty() {
                    trimmed.to_string()
                } else if en {
                    "[Message]".into()
                } else {
                    "[消息]".into()
                }
            };

            items_xml.push_str(&format!(
                "<dataitem datatype=\"1\" dataid=\"prev_{idx}\"><datadesc>{}</datadesc>{meta_xml}</dataitem>",
                esc(&body)
            ));
            item_count += 1;
        }

        if item_count == 0 {
            return None;
        }

        let title = if let Some(first_conv) = matched_convs.first()
            && matched_convs.iter().all(|c| c == first_conv)
        {
            if first_conv.ends_with("@chatroom") || first_conv.ends_with("@im.chatroom") {
                if en {
                    "Group Chat History".to_string()
                } else {
                    "群聊的聊天记录".to_string()
                }
            } else {
                let peer_name = if let Ok(Some(c)) = self.store.get_contact(first_conv).await {
                    let dn = c.display_name();
                    if !dn.trim().is_empty() {
                        dn.to_string()
                    } else {
                        first_conv.clone()
                    }
                } else {
                    first_conv.clone()
                };
                if en {
                    format!("Chat History for {self_name} and {peer_name}")
                } else {
                    format!("{self_name}和{peer_name}的聊天记录")
                }
            }
        } else {
            derive_merged_title_from_senders(&resolved_senders, en)
        };

        let recordinfo = format!(
            "<recordinfo><title>{}</title><datalist count=\"{item_count}\">{items_xml}</datalist></recordinfo>",
            esc(&title)
        );
        Some(bridge_core::parse_chat_record_top_level(&recordinfo))
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_unified_tg_record_card(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        wx_conv_id: &str,
        self_wxid: &str,
        self_name: &str,
        receipt: &wechat_pad::SendReceipt,
        wrapped_xml: &str,
        inbox_row_id: Option<i64>,
        en: bool,
    ) -> bool {
        let Some(parsed_app) = bridge_core::parse_app_msg(wrapped_xml) else {
            return false;
        };
        if parsed_app.record_item.trim().is_empty() {
            return false;
        }
        let record = bridge_core::parse_chat_record_top_level(&parsed_app.record_item);
        let forwarder_html = format!("<a href=\"https://wx.invalid\">{}</a>", escape_html(self_name));

        let build_buttons = |embedded_ids: &HashSet<String>| -> Option<InlineKeyboardMarkup> {
            let row_id = inbox_row_id?;
            let mut rows: Vec<Vec<InlineButton>> = Vec::new();
            let candidates: Vec<(usize, &bridge_core::RecordAttachmentRef)> = record
                .attachments
                .iter()
                .enumerate()
                .filter(|(_, att)| !embedded_ids.contains(&att.id))
                .take(50)
                .collect();
            let mut totals: HashMap<&str, usize> = HashMap::new();
            for (_, att) in &candidates {
                *totals.entry(att.kind.as_str()).or_insert(0) += 1;
            }
            let mut seen: HashMap<&str, usize> = HashMap::new();
            for (idx, att) in candidates {
                let seq = {
                    let c = seen.entry(att.kind.as_str()).or_insert(0);
                    *c += 1;
                    *c
                };
                let many = totals.get(att.kind.as_str()).copied().unwrap_or(0) > 1;
                let label = match att.kind.as_str() {
                    "image" => {
                        if many {
                            if en { format!("📥 Download Image {seq}") } else { format!("📥 下载图片 {seq}") }
                        } else if en {
                            "📥 Download Image".into()
                        } else {
                            "📥 下载图片".into()
                        }
                    }
                    "emoji" => {
                        if many {
                            if en { format!("📥 Download Sticker {seq}") } else { format!("📥 下载表情 {seq}") }
                        } else if en {
                            "📥 Download Sticker".into()
                        } else {
                            "📥 下载表情".into()
                        }
                    }
                    "video" => {
                        if many {
                            if en { format!("📥 Download Video {seq}") } else { format!("📥 下载视频 {seq}") }
                        } else if en {
                            "📥 Download Video".into()
                        } else {
                            "📥 下载视频".into()
                        }
                    }
                    _ => {
                        let short: String = att.file_name.trim().chars().take(24).collect();
                        if !short.is_empty() {
                            if en { format!("📥 Download File {short}") } else { format!("📥 下载文件 {short}") }
                        } else if many {
                            if en { format!("📥 Download File {seq}") } else { format!("📥 下载文件 {seq}") }
                        } else if en {
                            "📥 Download File".into()
                        } else {
                            "📥 下载文件".into()
                        }
                    }
                };
                rows.push(vec![
                    InlineButton::callback(label, format!("record:{row_id}:{idx}"))
                        .with_style("primary"),
                ]);
            }
            for (idx, nr) in record.nested_records.iter().take(6).enumerate() {
                let short: String = nr.title.chars().take(22).collect();
                let label = if en {
                    format!(
                        "{}Expand chat history · {short}",
                        telegram::bot_ui_prefix("📂 ")
                    )
                } else {
                    format!(
                        "{}展开聊天记录 · {short}",
                        telegram::bot_ui_prefix("📂 ")
                    )
                };
                rows.push(vec![
                    InlineButton::callback(label, format!("chrn:row:{row_id}:{idx}"))
                        .with_style("primary"),
                ]);
            }
            (!rows.is_empty()).then_some(InlineKeyboardMarkup { rows })
        };

        let compat = self.compatible_display(chat_id).await || !self.cfg.rich_messages_enabled;
        let allow_rich = !compat
            && !self.tg.is_rich_rejected(chat_id)
            && record.entries.len() <= 150;

        // Pre-download up to 6 small inline image/emoji previews (identical to `wechat_inbound.rs`)
        // so Rich chat-record cards display photos inline just like normal incoming group records.
        let mut rich_attachments: Vec<RichMediaAttachment> = Vec::new();
        let mut embedded_ids: HashSet<String> = HashSet::new();
        if allow_rich {
            let mut total_preview_bytes = 0usize;
            for att in record
                .attachments
                .iter()
                .filter(|a| matches!(a.kind.as_str(), "image" | "emoji"))
                .take(12)
            {
                if rich_attachments.len() >= 6 {
                    break;
                }
                if att.data_len > 5 * 1024 * 1024 || att.cdn_url.is_empty() || att.cdn_key.is_empty() {
                    continue;
                }
                let raw_opt = self
                    .wx
                    .cdn_download_record_image(
                        self_wxid,
                        &att.cdn_key,
                        &att.cdn_url,
                        &att.data_id,
                        att.data_len,
                        &att.full_md5,
                    )
                    .await
                    .ok()
                    .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024);
                let jpeg_res = raw_opt.as_deref().and_then(|raw_img| {
                    if att.kind == "emoji" {
                        bridge_media::prepare_record_preview_jpeg_bounded(raw_img, 512).ok()
                    } else {
                        prepare_record_preview_jpeg(raw_img).ok()
                    }
                });
                if let Some(jpeg) = jpeg_res
                    && jpeg.len() <= 3 * 1024 * 1024
                    && total_preview_bytes + jpeg.len() <= 12 * 1024 * 1024
                {
                    total_preview_bytes += jpeg.len();
                    embedded_ids.insert(att.id.clone());
                    rich_attachments.push(RichMediaAttachment {
                        id: att.id.clone(),
                        file_name: format!("img_{}.jpg", att.id),
                        bytes: jpeg,
                    });
                }
            }
        }

        let rich_markup = build_buttons(&embedded_ids);
        let fallback_markup = build_buttons(&HashSet::new());

        let first_sent_id = self
            .send_tg_chat_record_card_with_media(
                chat_id,
                topic_id,
                &record,
                Some(&forwarder_html),
                None,
                rich_markup.as_ref(),
                fallback_markup.as_ref(),
                &embedded_ids,
                &rich_attachments,
            )
            .await;

        if let Some(tg_message_id) = first_sent_id
            && !receipt.new_msg_id.is_empty()
        {
            let link = MessageLink {
                wx_msg_id: receipt.new_msg_id.clone(),
                wx_conversation_id: wx_conv_id.to_string(),
                wx_sender_id: self_wxid.to_string(),
                wx_client_msg_id: receipt
                    .client_msg_id
                    .filter(|id| *id > 0)
                    .or_else(|| (receipt.msg_id > 0).then_some(receipt.msg_id)),
                tg_chat_id: chat_id,
                tg_topic_id: topic_id,
                tg_message_id,
                created_at: Utc::now().timestamp(),
            };
            let _ = self.store.save_message_link(&link).await;
        }
        first_sent_id.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_tg_chat_record_card(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        record: &bridge_core::ChatRecord,
        forwarder_html: Option<&str>,
        footer_note: Option<&str>,
        rich_markup: Option<&InlineKeyboardMarkup>,
        fallback_markup: Option<&InlineKeyboardMarkup>,
    ) -> Option<i64> {
        self.send_tg_chat_record_card_with_media(
            chat_id,
            topic_id,
            record,
            forwarder_html,
            footer_note,
            rich_markup,
            fallback_markup,
            &HashSet::new(),
            &[],
        )
        .await
    }

    /// Sends a `ChatRecord` using the exact same Rich HTML (`sendRichMessage`) + Compatibility HTML
    /// fallback chain as incoming WeChat group chat records (`wechat_inbound.rs` + `outbox_delivery.rs`).
    #[allow(clippy::too_many_arguments)]
    async fn send_tg_chat_record_card_with_media(
        &self,
        chat_id: i64,
        topic_id: Option<i64>,
        record: &bridge_core::ChatRecord,
        forwarder_html: Option<&str>,
        footer_note: Option<&str>,
        rich_markup: Option<&InlineKeyboardMarkup>,
        fallback_markup: Option<&InlineKeyboardMarkup>,
        embedded_ids: &HashSet<String>,
        rich_attachments: &[RichMediaAttachment],
    ) -> Option<i64> {
        let msg_display = bridge_webui::v6_setting(self.store.as_ref(), "MESSAGE_DISPLAY")
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let display_opt = (!msg_display.trim().is_empty()).then_some(msg_display.as_str());
        let compat = self.compatible_display(chat_id).await || !self.cfg.rich_messages_enabled;
        let allow_rich = !compat
            && !self.tg.is_rich_rejected(chat_id)
            && record.entries.len() <= 150;

        if allow_rich
            && let Some(mut rich_html) = bridge_core::try_render_record_rich_html_with_display(
                record,
                embedded_ids,
                forwarder_html,
                display_opt,
            )
            .filter(|h| h.len() <= 32_000 && bridge_core::visible_utf16_len(h) <= 32_768)
        {
            if let Some(note) = footer_note.map(str::trim).filter(|s| !s.is_empty()) {
                rich_html.push_str(&format!("\n<hr/>\n<footer>{note}</footer>"));
            }
            let rich_opts = SendOptions {
                topic_id,
                reply_markup: rich_markup.cloned(),
                ..Default::default()
            };
            match self
                .tg
                .send_rich_message(chat_id, &rich_html, rich_attachments, &rich_opts)
                .await
            {
                Ok(sent) if sent.message_id > 0 => return Some(sent.message_id),
                Ok(_) => return None,
                Err(ref err) if telegram::is_rich_rejected_err(err) => {
                    self.tg.reject_rich(chat_id);
                }
                Err(TelegramError::Api { code: 400, .. }) if rich_html.contains("<tg-time") => {
                    let stripped = bridge_core::strip_tg_time_tags(&rich_html);
                    if let Ok(sent) = self
                        .tg
                        .send_rich_message(chat_id, &stripped, rich_attachments, &rich_opts)
                        .await
                        && sent.message_id > 0
                    {
                        return Some(sent.message_id);
                    }
                }
                Err(_) => {}
            }
        }

        // Compatibility fallback: `<blockquote expandable>` split safely across 4000-char chunks.
        let mut compat_html = if matches!(msg_display.trim(), "" | "#[identity]#[br]#[body]") {
            if let Some(fwd) = forwarder_html {
                bridge_core::render_record_compat_html_with_forwarder(record, fwd)
            } else {
                bridge_core::render_record_compat_html(record)
            }
        } else {
            bridge_core::render_record_compat_html_with_display(record, display_opt)
        };
        if let Some(note) = footer_note.map(str::trim).filter(|s| !s.is_empty()) {
            compat_html.push_str(&format!("\n<i>{note}</i>"));
        }

        let chunks = bridge_core::split_telegram_html(&compat_html, 4000);
        if chunks.is_empty() {
            return None;
        }
        let last_idx = chunks.len() - 1;
        let mut first_sent_id: Option<i64> = None;
        for (i, chunk) in chunks.into_iter().enumerate() {
            let reply_markup = if i == last_idx {
                fallback_markup.cloned()
            } else {
                None
            };
            match self
                .tg
                .send_message(
                    chat_id,
                    &chunk,
                    &SendOptions {
                        topic_id,
                        reply_markup,
                        ..Default::default()
                    },
                )
                .await
            {
                Ok(sent) => {
                    if first_sent_id.is_none() && sent.message_id > 0 {
                        first_sent_id = Some(sent.message_id);
                    }
                }
                Err(_) => return first_sent_id,
            }
        }
        first_sent_id
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_tg_record_dataitems(
        &self,
        wxid: &str,
        self_name: &str,
        msg: &TgMessage,
        idx: usize,
        en: bool,
        recent_cache: &[InboxMessage],
        last_bot_sender: Option<&str>,
    ) -> (Vec<PreparedRecordItem>, String, Option<String>) {
        let esc = escape_html;
        let fwd_uid = msg.forward_origin_user_id();
        let from_our_bot = fwd_uid == Some(self.bot_id);
        let from_owner = self.owner_id() > 0 && fwd_uid == Some(self.owner_id());
        let extracted_text = msg
            .text
            .as_deref()
            .and_then(|t| extract_wx_invalid_sender_prefix(t, msg.entities.as_deref()));
        let extracted_caption = msg
            .caption
            .as_deref()
            .and_then(|c| extract_wx_invalid_sender_prefix(c, msg.caption_entities.as_deref()));
        let extracted_sender = extracted_text
            .as_ref()
            .or(extracted_caption.as_ref())
            .map(|(s, _)| s.as_str());
        let clean_text_hint = extracted_text
            .as_ref()
            .map(|(_, rest)| rest.as_str())
            .or(msg.text.as_deref());

        let matched_inbox = self
            .resolve_forwarded_wechat_inbox_with_recent(
                msg,
                extracted_sender,
                clean_text_hint,
                Some(recent_cache),
            )
            .await;
        let matched_conv = matched_inbox.as_ref().map(|r| r.wxid.clone());

        let sender = extracted_sender
            .map(str::to_string)
            .or_else(|| {
                matched_inbox.as_ref().and_then(|r| {
                    if r.direction == "outgoing" {
                        Some(self_name.to_string())
                    } else {
                        r.sender_name
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                    }
                })
            })
            .or_else(|| from_owner.then(|| self_name.to_string()))
            .or_else(|| {
                if from_our_bot {
                    last_bot_sender.map(str::to_string)
                } else {
                    msg.forward_origin_sender_name()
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
                        return (out, sender, matched_conv);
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
                        return (out, sender, matched_conv);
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
                        return (out, sender, matched_conv);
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
                        return (out, sender, matched_conv);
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

        // Emit text body or media caption if present (stripping any leftover sender header line).
        let clean_text = if let Some((_, rest)) = extracted_text {
            Some(rest)
        } else {
            msg.text
                .as_deref()
                .map(|t| strip_leading_sender_line(t, &sender))
        };
        let clean_caption = if let Some((_, rest)) = extracted_caption {
            Some(rest)
        } else {
            msg.caption
                .as_deref()
                .map(|c| strip_leading_sender_line(c, &sender))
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

        (out, sender, matched_conv)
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
    ) -> Option<i64> {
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
            return Some(id);
        }
        None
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
            url: Some("https://wx.invalid/".into()),
            custom_emoji_id: None,
        }];
        let res = extract_wx_invalid_sender_prefix(text, Some(&entities));
        assert_eq!(res, Some(("张三🎉".into(), "你好世界".into())));

        let plain = strip_leading_sender_line("熊子涵\n你太吊了 膜拜", "熊子涵");
        assert_eq!(plain, "你太吊了 膜拜");

        assert_eq!(
            derive_merged_title_from_senders(&["我".into(), "熊子涵".into()], false),
            "我和熊子涵的聊天记录"
        );
        assert_eq!(
            derive_merged_title_from_senders(&["A".into(), "B".into(), "C".into()], false),
            "群聊的聊天记录"
        );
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

    #[test]
    fn classifies_unrelated_channel_and_user_forwards_outside_bridge() {
        let bot_id = 1001;
        let owner_id = 2002;

        let channel_msg: TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 10, "date": 100,
            "chat": {"id": -100999, "type": "supergroup"},
            "from": {"id": owner_id, "is_bot": false, "first_name": "ShadowHeart"},
            "forward_origin": {
                "type": "channel",
                "date": 90,
                "chat": {"id": -100888, "type": "channel", "title": "Tech News"},
                "message_id": 55
            },
            "text": "news post"
        }))
        .unwrap();
        assert_eq!(
            classify_tg_forward_origin(&channel_msg, bot_id, owner_id),
            ForwardOriginCheck::CheckChat {
                chat_id: -100888,
                message_id: Some(55)
            }
        );

        let third_party_user: TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 11, "date": 100,
            "chat": {"id": -100999, "type": "supergroup"},
            "from": {"id": owner_id, "is_bot": false, "first_name": "ShadowHeart"},
            "forward_origin": {
                "type": "user",
                "date": 90,
                "sender_user": {"id": 9999, "is_bot": false, "first_name": "Stranger"}
            },
            "text": "hello"
        }))
        .unwrap();
        assert_eq!(
            classify_tg_forward_origin(&third_party_user, bot_id, owner_id),
            ForwardOriginCheck::Unrelated
        );

        let bot_origin: TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 12, "date": 100,
            "chat": {"id": -100999, "type": "supergroup"},
            "from": {"id": owner_id, "is_bot": false, "first_name": "ShadowHeart"},
            "forward_origin": {
                "type": "user",
                "date": 90,
                "sender_user": {"id": bot_id, "is_bot": true, "first_name": "Wechat"}
            },
            "text": "wechat msg"
        }))
        .unwrap();
        assert_eq!(
            classify_tg_forward_origin(&bot_origin, bot_id, owner_id),
            ForwardOriginCheck::BridgeOrigin
        );

        let owner_hidden: TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 13, "date": 100,
            "chat": {"id": -100999, "type": "supergroup"},
            "from": {"id": owner_id, "is_bot": false, "first_name": "ShadowHeart"},
            "forward_origin": {
                "type": "hidden_user",
                "date": 90,
                "sender_user_name": "ShadowHeart"
            },
            "text": "my own msg"
        }))
        .unwrap();
        assert_eq!(
            classify_tg_forward_origin(&owner_hidden, bot_id, owner_id),
            ForwardOriginCheck::BridgeOrigin
        );

        let stranger_hidden: TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 14, "date": 100,
            "chat": {"id": -100999, "type": "supergroup"},
            "from": {"id": owner_id, "is_bot": false, "first_name": "ShadowHeart"},
            "forward_origin": {
                "type": "hidden_user",
                "date": 90,
                "sender_user_name": "Someone Else"
            },
            "text": "stranger msg"
        }))
        .unwrap();
        assert_eq!(
            classify_tg_forward_origin(&stranger_hidden, bot_id, owner_id),
            ForwardOriginCheck::Unrelated
        );
    }
}
