use crate::bridge::Bridge;
use bridge_core::{Binding, InboxMessage, MessageLink};
use bridge_storage::SendReservation;
use bridge_webui::WebUiEvent;
use chrono::Utc;
use telegram::{SendOptions, TgMessage};
use tracing::warn;
use wechat_pad::SendReceipt;

pub(crate) fn part(m: &TgMessage) -> &'static str {
    if m.text.is_some() {
        "text"
    } else if m.location.is_some() || m.venue.is_some() {
        "location"
    } else {
        "media"
    }
}

impl Bridge {
    fn send_key(&self, chat: i64, mid: i64, part: &str) -> String {
        format!("telegram:{}:{chat}:{mid}:{part}", self.bot_id)
    }

    pub(crate) async fn reserve_part(&self, chat: i64, mid: i64, wxid: &str, part: &str) -> bool {
        // The older journal identifies a send by chat/message/part. A stored
        // receipt OR an uncertain submission must suppress a second send.
        let legacy = format!("telegram:{chat}:{mid}:{part}");
        if !matches!(self.store.find_inbox_by_request(&legacy).await, Ok(None)) {
            return false;
        }
        let key = self.send_key(chat, mid, part);
        match self.store.reserve_send(&key, wxid).await {
            Ok(SendReservation::Fresh) => true,
            Err(err) => {
                warn!(%err,"cannot reserve Telegram input");
                false
            }
            _ => false,
        }
    }

    pub(crate) async fn cache_inbound_file(
        &self,
        bytes: &[u8],
        name: &str,
        kind: &str,
    ) -> Option<String> {
        if bytes.is_empty() || bytes.len() > 50 * 1024 * 1024 {
            return None;
        }
        match bridge_webui::cache_telegram_media(self.store.as_ref(), bytes, name, kind).await {
            Ok(id) => Some(id),
            Err(e) => {
                warn!(%e,"unable to retain Telegram attachment");
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn journal_telegram(
        &self,
        binding: &Binding,
        mid: i64,
        account: &str,
        part: &str,
        kind: &str,
        body: &str,
        attachment_id: Option<String>,
        receipt: &SendReceipt,
    ) {
        self.journal_telegram_with_failure(
            binding,
            mid,
            account,
            part,
            kind,
            body,
            attachment_id,
            receipt,
            false,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn journal_telegram_with_failure(
        &self,
        binding: &Binding,
        mid: i64,
        account: &str,
        part: &str,
        kind: &str,
        body: &str,
        attachment_id: Option<String>,
        receipt: &SendReceipt,
        definite_failed: bool,
    ) {
        let id = receipt.new_msg_id.trim();
        let confirmed = id.parse::<u64>().is_ok_and(|n| n != 0);
        let status = if confirmed {
            "submitted"
        } else if definite_failed {
            "failed"
        } else {
            "unknown"
        };
        let timestamp = if receipt.create_time > 0 {
            receipt.create_time
        } else {
            Utc::now().timestamp()
        };
        // v6 exposes a single reply target per Telegram id. Preserve the
        // primary media receipt and journal a caption as a separate text row.
        let caption = part == "text"
            && self
                .store
                .find_inbox_by_request(&format!("telegram:{}:{mid}:media", binding.tg_chat_id))
                .await
                .ok()
                .flatten()
                .is_some_and(|m| m.remote_id.is_some());
        if confirmed
            && !caption
            && let Err(e) = self
                .store
                .save_message_link(&MessageLink {
                    wx_msg_id: id.to_owned(),
                    wx_conversation_id: binding.wxid.clone(),
                    wx_sender_id: account.to_owned(),
                    wx_client_msg_id: receipt.effective_client_msg_id(),
                    tg_chat_id: binding.tg_chat_id,
                    tg_topic_id: binding.tg_topic_id,
                    tg_message_id: mid,
                    created_at: timestamp,
                })
                .await
        {
            warn!(%e,"cannot associate Telegram send with receipt");
        }
        let request_id = format!("telegram:{}:{mid}:{part}", binding.tg_chat_id);
        let mut details = serde_json::json!({"origin":"telegram","clientMsgId":receipt.effective_client_msg_id(),"createTime":timestamp,
            "telegram":{"chatId":binding.tg_chat_id.to_string(),"messageId":mid.to_string(),"part":part,
                         "threadId":binding.tg_topic_id,"conversationWxId":binding.wxid}});
        let mut effective_body = body.to_owned();
        if matches!(kind, "file" | "audio") && !effective_body.trim().is_empty() {
            details["title"] = serde_json::json!(effective_body.trim());
        }
        if let Some(ref att_id) = attachment_id
            && let Ok(Some(meta)) = self.store.get_legacy_media(att_id).await
        {
            if let Some(name) = meta
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if details.get("title").and_then(|v| v.as_str()).is_none_or(|s| s.trim().is_empty()) {
                    details["title"] = serde_json::json!(name);
                }
                if matches!(kind, "file" | "audio") && effective_body.trim().is_empty() {
                    effective_body = name.to_owned();
                }
            }
            if let Some(size) = meta.get("size").and_then(|v| v.as_u64()).filter(|&n| n > 0) {
                details["size"] = serde_json::json!(size);
            }
            if let Some(mime) = meta
                .get("mime")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                details["mime"] = serde_json::json!(mime);
            }
        }
        let mut row = InboxMessage {
            id: 0,
            request_id: Some(request_id),
            wxid: binding.wxid.clone(),
            remote_id: confirmed.then(|| id.to_owned()),
            sender_id: Some(account.into()),
            sender_name: Some(
                if bridge_core::is_default_language_en() {
                    "Me"
                } else {
                    "我"
                }
                .into(),
            ),
            body: effective_body.clone(),
            direction: "outgoing".into(),
            msg_type: Some(kind.into()),
            status: status.into(),
            timestamp,
            attachment_id,
            telegram_status: Some("synced".into()),
            source: Some(serde_json::json!({"origin":"telegram","Content":effective_body}).to_string()),
            details: Some(details.to_string()),
            body_format: None,
            hidden: 0,
            revoke_status: None,
            revoked_at: None,
            revoke_telegram_status: None,
        };
        match self.store.insert_inbox_message(&row).await {
            Ok(id) => {
                row.id = id;
                if let Some(wui) = &self.webui_state {
                    wui.publish_event(WebUiEvent::Message {
                        message: Box::new(row),
                    });
                }
            }
            Err(err) => warn!(%err,"could not retain Telegram journal row"),
        }
        if let Err(e) = self
            .store
            .complete_send(&self.send_key(binding.tg_chat_id, mid, part), status)
            .await
        {
            warn!(%e,"could not finalize Telegram send");
        }
    }

    pub(crate) async fn relay_caption(&self, m: &TgMessage, binding: &Binding, account: &str) {
        let Some(caption) = m.caption.as_deref().filter(|v| !v.trim().is_empty()) else {
            return;
        };
        if !self
            .reserve_part(m.chat.id, m.message_id, &binding.wxid, "text")
            .await
        {
            return;
        }
        let sender_id = m.from.as_ref().map(|u| u.id).unwrap_or(0);
        let is_owner = self.owner_id() > 0 && sender_id == self.owner_id();
        let non_owner_name = if !is_owner {
            m.from
                .as_ref()
                .and_then(crate::bridge::tg_inbound::format_tg_user_display_name)
        } else {
            None
        };
        let mut text = caption.to_string();
        let mut at_list = String::new();
        if binding.wxid.ends_with("@chatroom")
            && let Some((out_text, ids)) = self
                .resolve_direct_room_mentions_for_caption(account, &binding.wxid, &text)
                .await
        {
            text = out_text;
            at_list = ids;
        }
        text = crate::bridge::tg_inbound::apply_telegram_sender_prefix(
            self.cfg.telegram_sender_name_prefix,
            is_owner,
            non_owner_name.as_deref(),
            &text,
            !at_list.is_empty(),
        );
        let conv_lock = self.conversation_send_lock(&binding.wxid).await;
        let _echo_guard = conv_lock.lock().await;
        let send_res = if let Some(reply) = m.real_reply()
            && let Ok(Some(link)) = self.store.find_link_by_tg(m.chat.id, reply.message_id).await
            && link.wx_conversation_id == binding.wxid
            && link.tg_topic_id == m.message_thread_id
            && link.wx_msg_id.trim().parse::<u64>().is_ok_and(|n| n > 0)
        {
            let inbox_row = if let Ok(Some(row_id)) =
                self.store.find_inbox_id(&binding.wxid, &link.wx_msg_id).await
            {
                self.store.get_inbox_message(row_id).await.ok().flatten()
            } else {
                None
            };
            let orig_type = inbox_row
                .as_ref()
                .and_then(|r| r.msg_type.as_deref())
                .map(|t| match t {
                    "text" => 1,
                    "image" => 3,
                    "voice" => 34,
                    "contact" => 42,
                    "video" => 43,
                    "emoji" => 47,
                    "location" => 48,
                    "file" | "link" | "quote" | "chat_histroy" | "video_channel" | "red_packet"
                    | "transfer" | "mini_app" | "miniapp" | "solitaire" => 49,
                    _ => 1,
                })
                .unwrap_or_else(|| {
                    if reply.photo.is_some() {
                        3
                    } else if reply.voice.is_some() {
                        34
                    } else if reply.video.is_some() || reply.video_note.is_some() {
                        43
                    } else if reply.sticker.is_some() {
                        47
                    } else if reply.location.is_some() || reply.venue.is_some() {
                        48
                    } else if reply.document.is_some() {
                        49
                    } else {
                        1
                    }
                });
            let orig_text = if orig_type != 1
                && let Some(raw_xml) = inbox_row
                    .as_ref()
                    .and_then(|r| bridge_webui::extract_source_xml(r.source.as_deref()))
            {
                raw_xml
            } else {
                inbox_row
                    .as_ref()
                    .map(|r| r.body.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or(reply.text.as_deref())
                    .or(reply.caption.as_deref())
                    .unwrap_or("[消息]")
                    .to_string()
            };
            let refer_name = if link.wx_sender_id.is_empty() {
                binding.title.clone()
            } else if link.wx_sender_id == account {
                self.store
                    .get_session()
                    .await
                    .ok()
                    .flatten()
                    .map(|s| s.nickname)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| account.to_string())
            } else {
                self.resolve_display_name(
                    &link.wx_sender_id,
                    binding.is_room.then_some(binding.wxid.as_str()),
                )
                .await
            };
            let refer_chatusr = if link.wx_sender_id.trim().is_empty() {
                binding.wxid.as_str()
            } else {
                link.wx_sender_id.as_str()
            };
            if at_list.is_empty() {
                self.wx
                    .send_quote_reply_typed(
                        account,
                        &binding.wxid,
                        &text,
                        orig_type,
                        &link.wx_msg_id,
                        refer_chatusr,
                        &refer_name,
                        &orig_text,
                    )
                    .await
            } else {
                self.wx.send_text(account, &binding.wxid, &text, &at_list).await
            }
        } else {
            self.wx.send_text(account, &binding.wxid, &text, &at_list).await
        };
        match send_res {
            Ok(receipt) => {
                let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
                crate::notify::wechat_delivery(confirmed);
                self.journal_telegram(
                    binding,
                    m.message_id,
                    account,
                    "text",
                    "text",
                    &text,
                    None,
                    &receipt,
                )
                .await
            }
            Err(err) => {
                crate::notify::wechat_delivery(false);
                let definite_fail = crate::bridge::is_definite_wechat_send_rejection(&err);
                self.journal_telegram_with_failure(
                    binding,
                    m.message_id,
                    account,
                    "text",
                    "text",
                    &text,
                    None,
                    &SendReceipt::default(),
                    definite_fail,
                )
                .await;
                let notice = if definite_fail {
                    format!(
                        "❌ 附件说明发送失败：{}",
                        bridge_core::escape_html(&err.to_string())
                    )
                } else {
                    "附件说明的发送结果未确认，请在微信核对，避免重复发送。".to_string()
                };
                let _ = self
                    .tg
                    .send_message(
                        m.chat.id,
                        &notice,
                        &SendOptions {
                            topic_id: m.message_thread_id,
                            reply_to_message_id: Some(m.message_id),
                            ..Default::default()
                        },
                    )
                    .await;
            }
        }
    }
}
