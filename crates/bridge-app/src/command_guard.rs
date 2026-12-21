use crate::bridge::Bridge;
use crate::interactions::{InteractionStore, PendingCallbackAction, PendingTextPrompt};
use anyhow::{Result, ensure};
use bridge_core::{Binding, InboxMessage, MessageLink};
use bridge_webui::WebUiEvent;
use sha2::{Digest, Sha256};
use telegram::{SendOptions, TgMessage};

impl PendingTextPrompt {
    pub(crate) fn applies_to(&self, binding: &Binding) -> bool {
        match self {
            Self::SolitaireJoinCustom { to_wxid, .. } => &binding.wxid == to_wxid,
            Self::BlacklistAdd { .. }
            | Self::BlacklistSearch { .. }
            | Self::BlacklistEditNote { .. }
            | Self::BlacklistEditName { .. } => true,
        }
    }
}

impl InteractionStore {
    fn invalidate_binding(&mut self, b: &Binding, keep_dir_token: Option<&str>) {
        let scope = (b.tg_chat_id, b.tg_topic_id);
        self.pending_mentions.remove(&scope);
        self.group_sessions.retain(|_, s| !s.matches_route(scope));
        self.clear_pending_prompt(&scope);
        self.latest_solitaire.remove(&scope);
        self.command_prompts.remove(&scope);
        self.command_cards.retain(|_, card| !card.is_scope(scope));
        self.directories.retain(|tok, state| {
            keep_dir_token == Some(tok.as_str())
                || (state.scope.chat_id, state.scope.thread_id) != scope
        });
        self.callbacks.retain(|_, action| match action {
            PendingCallbackAction::SolitaireJoin { to_wxid, .. } => *to_wxid != b.wxid,
            PendingCallbackAction::QuitGroupConfirm { room_wxid, .. } => *room_wxid != b.wxid,
            PendingCallbackAction::DeleteFriendConfirm { wxid, .. } => *wxid != b.wxid,
            PendingCallbackAction::RedPacket { conversation, .. } => *conversation != b.wxid,
            PendingCallbackAction::VoiceTranscript { talker, .. } => *talker != b.wxid,
            PendingCallbackAction::MediaRetry { conversation, .. } => *conversation != b.wxid,
            _ => true,
        });
    }
}

pub(crate) fn toggle_key(b: &Binding) -> String {
    let bytes = Sha256::digest(format!("{}:{:?}:{}", b.tg_chat_id, b.tg_topic_id, b.wxid));
    format!("{bytes:x}")[..20].to_string()
}

impl Bridge {
    /// All callers already hold the routing write lock. Expire both ends on a move.
    pub(crate) async fn bind_route(&self, b: &Binding) -> Result<()> {
        self.bind_route_preserving_directory(b, None).await
    }

    pub(crate) async fn bind_route_preserving_directory(
        &self,
        b: &Binding,
        keep_dir_token: Option<&str>,
    ) -> Result<()> {
        let prev = self.store.get_binding_by_wxid(&b.wxid).await?;
        let dest = self
            .store
            .get_binding_by_tg(b.tg_chat_id, b.tg_topic_id)
            .await?;
        self.store.upsert_binding(b).await?;
        let mut state = self.interactions.lock().await;
        if let Some(old) = prev {
            state.invalidate_binding(&old, keep_dir_token);
        }
        if let Some(old) = dest {
            state.invalidate_binding(&old, keep_dir_token);
        }
        state.invalidate_binding(b, keep_dir_token);
        Ok(())
    }
    pub(crate) async fn forget_route(&self, b: &Binding) {
        self.interactions.lock().await.invalidate_binding(b, None);
        if b.tg_topic_id.is_some()
            && let Some(account) = self.active_wxid().await
        {
            let intent_key = format!("topic-intent:{account}:{}:{}", b.tg_chat_id, b.wxid);
            let _ = self.store.set_kv(&intent_key, "").await;
        }
    }
    pub(crate) async fn bound_target(&self, m: &TgMessage, expected: &str) -> bool {
        matches!(self.store.get_binding_by_tg(m.chat.id,m.message_thread_id).await,Ok(Some(b)) if b.wxid==expected)
    }
    pub(crate) async fn revoke_owned(
        &self,
        m: &TgMessage,
        wxid: &str,
        link: &MessageLink,
        en: bool,
    ) -> Result<()> {
        ensure!(
            self.active_wxid().await.as_deref() == Some(wxid)
                && link.tg_chat_id == m.chat.id
                && link.tg_topic_id == m.message_thread_id
                && m.real_reply()
                    .is_some_and(|r| r.message_id == link.tg_message_id)
                && self.bound_target(m, &link.wx_conversation_id).await,
            if en {
                "Original message does not belong to the active account or binding; revocation cancelled."
            } else {
                "原消息不属于当前账号或绑定，已取消撤回。"
            }
        );
        ensure!(
            link.wx_sender_id == wxid,
            if en {
                "Cannot revoke messages sent by others"
            } else {
                "无法撤回他人发送的消息"
            }
        );
        let Some(id) = link.wx_client_msg_id.filter(|id| *id > 0) else {
            anyhow::bail!(if en {
                "Missing WeChat receipt; revocation was not requested."
            } else {
                "缺少微信回执，未发起撤回。"
            })
        };
        ensure!(
            link.wx_msg_id.parse::<u64>().is_ok_and(|id| id > 0),
            if en {
                "Invalid WeChat message ID."
            } else {
                "微信消息 ID 无效。"
            }
        );
        let request = format!("revoke:{wxid}:{}", link.wx_msg_id);
        ensure!(
            matches!(
                self.store
                    .reserve_send(&request, &link.wx_conversation_id)
                    .await?,
                bridge_storage::SendReservation::Fresh
            ),
            if en {
                "Revocation was already requested for this message. Please check the result first."
            } else {
                "该消息已发起撤回，请先核对结果。"
            }
        );
        self.wx
            .revoke_msg(
                wxid,
                &link.wx_conversation_id,
                &link.wx_msg_id,
                id,
                link.created_at,
            )
            .await?;
        // Match `v6:TelegramBotClient.ts:3862-3863`: Telegram `/revoke` sends a single
        // `"撤回请求已发送"` reply (handled by the caller) instead of posting an extra
        // `"消息已撤回"` notice; WebUI-initiated revokes handle their own Telegram notice.
        let revoke_tg_status = "synced";
        self.store.complete_send(&request, "revoked").await?;
        if let Some(id) = self
            .store
            .find_inbox_id(&link.wx_conversation_id, &link.wx_msg_id)
            .await?
            && let Some(mut row) = self.store.get_inbox_message(id).await?
        {
            let now = chrono::Utc::now().timestamp();
            row.revoke_status = Some("revoked".into());
            row.revoked_at = Some(now);
            row.revoke_telegram_status = Some(revoke_tg_status.into());
            self.store.insert_inbox_message(&row).await?;
            if let Some(ref wui) = self.webui_state {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(row.clone()),
                });
            }
            let notice_remote = format!("revoke:{}", link.wx_msg_id);
            if self
                .store
                .get_inbox_by_remote(&link.wx_conversation_id, &notice_remote)
                .await
                .ok()
                .flatten()
                .is_none()
            {
                let reply_name = row
                    .sender_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or(row.sender_id.as_deref())
                    .unwrap_or(wxid)
                    .chars()
                    .take(200)
                    .collect::<String>();
                let preview = {
                    let b = row.body.trim();
                    if !b.is_empty() {
                        b.chars().take(500).collect::<String>()
                    } else {
                        match row.msg_type.as_deref() {
                            Some("image") => bridge_core::i18n_text(en, "[图片]", "[Image]").into(),
                            Some("video") => bridge_core::i18n_text(en, "[视频]", "[Video]").into(),
                            Some("voice") => bridge_core::i18n_text(en, "[语音]", "[Voice]").into(),
                            Some("audio") => bridge_core::i18n_text(en, "[音频]", "[Audio]").into(),
                            Some("emoji" | "sticker") => {
                                bridge_core::i18n_text(en, "[表情]", "[Sticker]").into()
                            }
                            Some("file") => bridge_core::i18n_text(en, "[文件]", "[File]").into(),
                            Some("link" | "official_account" | "article") => {
                                bridge_core::i18n_text(en, "[链接]", "[Link]").into()
                            }
                            Some("chat_histroy") => {
                                bridge_core::i18n_text(en, "[聊天记录]", "[Chat History]").into()
                            }
                            Some("location") => {
                                bridge_core::i18n_text(en, "[位置]", "[Location]").into()
                            }
                            Some("red_packet") => {
                                bridge_core::i18n_text(en, "[红包]", "[Red Packet]").into()
                            }
                            Some("transfer") => {
                                bridge_core::i18n_text(en, "[转账]", "[Transfer]").into()
                            }
                            _ => bridge_core::i18n_text(en, "[消息]", "[Message]").into(),
                        }
                    }
                };
                let mut notice = InboxMessage {
                    id: 0,
                    request_id: None,
                    wxid: link.wx_conversation_id.clone(),
                    remote_id: Some(notice_remote),
                    sender_id: Some(wxid.to_string()),
                    sender_name: row.sender_name.clone(),
                    body: bridge_core::i18n_text(en, "你撤回了一条消息", "You recalled a message")
                        .into(),
                    direction: "outgoing".into(),
                    msg_type: Some("revoke_notice".into()),
                    status: "submitted".into(),
                    timestamp: now,
                    attachment_id: None,
                    telegram_status: Some("excluded".into()),
                    source: None,
                    details: Some(
                        serde_json::json!({
                            "replyTo": {
                                "id": row.id,
                                "remoteId": link.wx_msg_id,
                                "wxId": link.wx_conversation_id,
                                "name": reply_name,
                                "preview": preview,
                            }
                        })
                        .to_string(),
                    ),
                    body_format: None,
                    hidden: 0,
                    revoke_status: None,
                    revoked_at: None,
                    revoke_telegram_status: None,
                };
                if let Ok(nid) = self.store.insert_inbox_message(&notice).await {
                    notice.id = nid;
                    if let Some(ref wui) = self.webui_state {
                        wui.publish_event(WebUiEvent::Message {
                            message: Box::new(notice),
                        });
                    }
                }
            }
        }
        Ok(())
    }
    pub(crate) async fn stale_command(&self, msg: &TgMessage) {
        let en = self.is_en().await;
        let _ = self
            .tg
            .send_message(
                msg.chat.id,
                bridge_core::i18n_text(
                    en,
                    "原操作与当前绑定不一致，已取消。",
                    "Action cancelled because the binding has changed.",
                ),
                &SendOptions {
                    topic_id: msg.message_thread_id,
                    ..Default::default()
                },
            )
            .await;
    }
}
