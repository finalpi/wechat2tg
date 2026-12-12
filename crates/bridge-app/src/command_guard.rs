use crate::bridge::Bridge;
use crate::interactions::{InteractionStore, PendingCallbackAction, PendingTextPrompt};
use anyhow::{Result, ensure};
use bridge_core::{Binding, MessageLink};
use sha2::{Digest, Sha256};
use telegram::{SendOptions, TgMessage};

impl PendingTextPrompt {
    pub(crate) fn applies_to(&self, binding: &Binding) -> bool {
        match self {
            Self::SolitaireJoinCustom { to_wxid, .. } => {
                binding.is_room && &binding.wxid == to_wxid
            }
            Self::BlacklistAdd { .. }
            | Self::BlacklistSearch { .. }
            | Self::BlacklistEditNote { .. }
            | Self::BlacklistEditName { .. } => true,
        }
    }
}

impl InteractionStore {
    fn invalidate_binding(&mut self, b: &Binding) {
        let scope = (b.tg_chat_id, b.tg_topic_id);
        self.pending_mentions.remove(&scope);
        self.group_sessions.retain(|_, s| !s.matches_route(scope));
        self.pending_prompts.remove(&scope);
        self.latest_solitaire.remove(&scope);
        self.command_prompts.remove(&scope);
        self.command_cards.retain(|_, card| !card.is_scope(scope));
        self.directories
            .retain(|_, state| (state.scope.chat_id, state.scope.thread_id) != scope);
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
        let prev = self.store.get_binding_by_wxid(&b.wxid).await?;
        let dest = self
            .store
            .get_binding_by_tg(b.tg_chat_id, b.tg_topic_id)
            .await?;
        self.store.upsert_binding(b).await?;
        let mut state = self.interactions.lock().await;
        if let Some(old) = prev {
            state.invalidate_binding(&old);
        }
        if let Some(old) = dest {
            state.invalidate_binding(&old);
        }
        state.invalidate_binding(b);
        Ok(())
    }
    pub(crate) async fn forget_route(&self, b: &Binding) {
        self.interactions.lock().await.invalidate_binding(b);
    }
    pub(crate) async fn bound_target(&self, m: &TgMessage, expected: &str) -> bool {
        matches!(self.store.get_binding_by_tg(m.chat.id,m.message_thread_id).await,Ok(Some(b)) if b.wxid==expected)
    }
    pub(crate) async fn revoke_owned(
        &self,
        m: &TgMessage,
        wxid: &str,
        link: &MessageLink,
    ) -> Result<()> {
        ensure!(
            self.active_wxid().await.as_deref() == Some(wxid)
                && link.wx_sender_id == wxid
                && link.tg_chat_id == m.chat.id
                && link.tg_topic_id == m.message_thread_id
                && m.real_reply()
                    .is_some_and(|r| r.message_id == link.tg_message_id)
                && self.bound_target(m, &link.wx_conversation_id).await,
            "原消息不属于当前账号或绑定，已取消撤回。"
        );
        let Some(id) = link.wx_client_msg_id.filter(|id| *id > 0) else {
            anyhow::bail!("缺少微信回执，未发起撤回。")
        };
        ensure!(
            link.wx_msg_id.parse::<u64>().is_ok_and(|id| id > 0),
            "微信消息 ID 无效。"
        );
        let request = format!("revoke:{wxid}:{}", link.wx_msg_id);
        ensure!(
            matches!(
                self.store
                    .reserve_send(&request, &link.wx_conversation_id)
                    .await?,
                bridge_storage::SendReservation::Fresh
            ),
            "该消息已发起撤回，请先核对结果。"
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
        let marked = self
            .tg
            .mark_revoked_in_topic(m.chat.id, m.message_thread_id, link.tg_message_id, None)
            .await;
        self.store.complete_send(&request, "revoked").await?;
        if let Some(id) = self
            .store
            .find_inbox_id(&link.wx_conversation_id, &link.wx_msg_id)
            .await?
            && let Some(mut row) = self.store.get_inbox_message(id).await?
        {
            row.revoke_status = Some("revoked".into());
            row.revoked_at = Some(chrono::Utc::now().timestamp());
            row.revoke_telegram_status = Some(if marked { "synced" } else { "failed" }.into());
            self.store.insert_inbox_message(&row).await?;
        }
        Ok(())
    }
    pub(crate) async fn stale_command(&self, msg: &TgMessage) {
        let _ = self
            .tg
            .send_message(
                msg.chat.id,
                "原操作与当前绑定不一致，已取消。",
                &SendOptions {
                    topic_id: msg.message_thread_id,
                    ..Default::default()
                },
            )
            .await;
    }
}
