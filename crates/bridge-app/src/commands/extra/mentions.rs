use super::*;

impl Bridge {
    /// Opens an ephemeral Bot API 10.2 disambiguation card matching `origin/v6:openAtDisambiguation`
    /// when a direct `@name` in a bound WeChat group matches multiple members.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_at_disambiguation(
        &self,
        msg: &TgMessage,
        account: &str,
        room_wxid: &str,
        original_text: &str,
        resolved_prefix: String,
        resolved_ids: Vec<String>,
        mention_token: &str,
        remaining: String,
        candidates: Vec<(String, String)>,
    ) {
        let en = self.is_en().await;
        let candidates: Vec<(String, String)> = candidates.into_iter().take(12).collect();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let nick_map: BTreeMap<String, String> = self
            .store
            .list_room_members(room_wxid)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|m| !m.nickname.trim().is_empty())
            .map(|m| (m.wxid, m.nickname.trim().to_string()))
            .collect();
        let mut rows = Vec::new();
        let cand_buttons: Vec<InlineButton> = candidates
            .iter()
            .enumerate()
            .map(|(idx, (wxid, name))| {
                let is_dup = candidates.iter().any(|(id, n)| n == name && id != wxid);
                let nick = nick_map.get(wxid).map(String::as_str);
                let label = format_member_label(wxid, name, nick, is_dup, 20);
                button(format!("@{label}"), &token, &idx.to_string())
            })
            .collect();
        rows.extend(cand_buttons.chunks(2).map(|c| c.to_vec()));
        rows.push(vec![
            button(
                if en {
                    "📝 Send as plain text"
                } else {
                    "📝 按原文本直接发送"
                },
                &token,
                "raw",
            )
            .with_style("primary"),
            button(if en { "❌ Cancel" } else { "❌ 取消" }, &token, "cancel")
                .with_style("danger"),
        ]);
        let html = if en {
            format!(
                "Multiple group members match <b>@{}</b>. Please pick who to mention:",
                escape_html(mention_token)
            )
        } else {
            format!(
                "找到多位匹配 <b>@{}</b> 的群成员，请选择要 @ 的人：",
                escape_html(mention_token)
            )
        };
        {
            let mut store = self.interactions.lock().await;
            store
                .command_cards
                .retain(|_, c| c.created.elapsed() < Duration::from_secs(600));
            store.command_cards.insert(
                token.clone(),
                CommandCard {
                    scope: scope(msg),
                    account: account.to_string(),
                    binding: Some(room_wxid.to_string()),
                    created: Instant::now(),
                    action: Action::MentionDisambig {
                        room_wxid: room_wxid.to_string(),
                        original_text: original_text.to_string(),
                        resolved_prefix,
                        resolved_ids,
                        token: mention_token.to_string(),
                        remaining,
                        candidates,
                        source_msg_id: msg.message_id,
                    },
                },
            );
        }
        let user_id = msg
            .from
            .as_ref()
            .filter(|u| !u.is_bot)
            .map(|u| u.id)
            .or_else(|| {
                let owner = self.owner_id();
                (owner > 0).then_some(owner)
            });
        let compat = self.is_compat_mode(msg.chat.id).await;
        if self
            .tg
            .deliver_rich_card_ref(
                msg.chat.id,
                &html,
                None,
                None,
                None,
                &SendOptions {
                    topic_id: msg.message_thread_id,
                    reply_markup: Some(InlineKeyboardMarkup { rows }),
                    ephemeral_user_id: user_id,
                    ..Default::default()
                },
                compat,
            )
            .await
            .is_err()
        {
            self.interactions.lock().await.command_cards.remove(&token);
        }
    }

    pub(super) async fn send_mention(
        &self,
        msg: &TgMessage,
        account: &str,
        room: &str,
        who: &[(String, String)],
        body: &str,
    ) -> Result<()> {
        let en = self.is_en().await;
        ensure!(
            self.current_target(msg).await?.as_deref() == Some(room),
            if en {
                "Group binding changed; message not sent"
            } else {
                "群绑定已改变，消息未发送"
            }
        );
        let prefix = who
            .iter()
            .map(|(_, n)| format!("@{n}\u{2005}"))
            .collect::<String>();
        let csv = who
            .iter()
            .map(|(w, _)| w.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let full_text = format!("{prefix}{body}");
        let conv_lock = self.conversation_send_lock(room).await;
        let _echo_guard = conv_lock.lock().await;
        let receipt = self
            .wx
            .send_text(account, room, &full_text, &csv)
            .await?;
        ensure!(
            !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0",
            if en {
                "No WeChat delivery receipt received. Please check before resending to avoid duplicates."
            } else {
                "未收到微信回执，请先核对，避免重复发送"
            }
        );
        if let Ok(Some(binding)) = self.store.get_binding_by_wxid(room).await {
            self.journal_telegram(
                &binding,
                msg.message_id,
                account,
                "text",
                "text",
                &full_text,
                None,
                &receipt,
            )
            .await;
        } else {
            let client_msg_id = receipt.effective_client_msg_id();
            let _ = self
                .store
                .save_message_link(&bridge_core::MessageLink {
                    wx_msg_id: receipt.new_msg_id,
                    wx_conversation_id: room.into(),
                    wx_sender_id: account.into(),
                    wx_client_msg_id: client_msg_id,
                    tg_chat_id: msg.chat.id,
                    tg_topic_id: msg.message_thread_id,
                    tg_message_id: msg.message_id,
                    created_at: Utc::now().timestamp(),
                })
                .await;
        }
        let _ = self
            .tg
            .set_message_reaction(msg.chat.id, msg.message_id, "👌")
            .await;
        Ok(())
    }

}

