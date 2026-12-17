use super::*;

pub(super) struct WechatAutomationExecutor {
    pub(super) tg: TelegramClient,
    pub(super) bot_id: i64,
    pub(super) wx: WechatPadClient,
    pub(super) store: Arc<dyn BridgeStore>,
    pub(super) webui_state: Arc<WebUiState>,
    pub(super) self_wxid: String,
}

impl WechatAutomationExecutor {
    async fn record_and_mirror_wechat_send(
        &self,
        target_wxid: &str,
        new_msg_id: String,
        text: &str,
        request_id: Option<String>,
    ) {
        let mut msg_row = bridge_core::InboxMessage {
            id: 0,
            request_id,
            wxid: target_wxid.to_string(),
            remote_id: Some(new_msg_id.clone()),
            sender_id: Some(self.self_wxid.clone()),
            sender_name: Some("我".into()),
            body: text.to_string(),
            direction: "outgoing".into(),
            msg_type: Some("text".into()),
            status: "submitted".into(),
            timestamp: Utc::now().timestamp(),
            attachment_id: None,
            telegram_status: None,
            source: None,
            details: None,
            body_format: None,
            hidden: 0,
            revoke_status: None,
            revoked_at: None,
            revoke_telegram_status: None,
        };
        if let Ok(id) = self.store.insert_inbox_message(&msg_row).await
            && id > 0
        {
            msg_row.id = id;
            self.webui_state.publish_event(WebUiEvent::Message {
                message: Box::new(msg_row),
            });
        }
        if self.tg.is_enabled()
            && self.bot_id > 0
            && let Ok(Some(binding)) = self.store.get_binding_by_wxid(target_wxid).await
            && binding.enabled
        {
            let payload = bridge_core::OutboxPayloadEnvelope {
                payload: TelegramDeliveryPayload::HtmlText {
                    html: escape_html(text),
                    buttons: Vec::new(),
                    enable_link_preview: contains_http_url(text),
                    raw_wechat_content: true,
                },
                streak: Some(bridge_core::DeliveryStreakMeta {
                    resets: true,
                    ..Default::default()
                }),
            };
            if let Ok(payload_json) = serde_json::to_string(&payload) {
                let item = NewOutboxItem {
                    dedup_key: format!("wx2tg:{}:{}", binding.tg_chat_id, new_msg_id),
                    wx_msg_id: new_msg_id,
                    wx_conversation_id: target_wxid.to_string(),
                    tg_chat_id: binding.tg_chat_id,
                    tg_topic_id: binding.tg_topic_id,
                    reply_to_tg_msg_id: None,
                    payload_json,
                };
                let _ = self.store.enqueue_outbox(&item).await;
            }
        }
    }

    async fn telegram(
        &self,
        account: &str,
        group: &str,
        topic: Option<&str>,
        reply_to: Option<i64>,
        text: &str,
    ) -> bridge_automation::ActionOutcome {
        use bridge_automation::ActionOutcome;
        if !self.tg.is_enabled() || self.bot_id == 0 {
            return ActionOutcome::Rejected("telegramOffline".into());
        }
        let chat = group.parse::<i64>().unwrap_or_default();
        let thread = topic.and_then(|s| s.parse::<i64>().ok());
        if account != self.bot_id.to_string()
            || chat >= 0
            || topic.is_some() != thread.is_some()
            || !matches!(
                self.store.get_binding_by_tg(chat, thread).await,
                Ok(Some(_))
            )
        {
            return ActionOutcome::Rejected("unknownTarget".into());
        }
        match self
            .tg
            .send_message(
                chat,
                &escape_html(text),
                &SendOptions {
                    topic_id: thread,
                    reply_to_message_id: reply_to,
                    raw_wechat_content: true,
                    ..Default::default()
                },
            )
            .await
        {
            Ok(_) => ActionOutcome::Success,
            // HTTP 408 (Request Timeout) and 429 (Too Many Requests) are ambiguous/transient, not permanent rejections (`v6` parity).
            Err(TelegramError::Api {
                code: 408 | 429,
                ..
            }) => ActionOutcome::Unknown,
            Err(TelegramError::Api {
                code: 400..=499,
                description,
            }) => ActionOutcome::Rejected(description),
            Err(_) => ActionOutcome::Unknown,
        }
    }
}

#[async_trait::async_trait]
impl bridge_automation::AutomationExecutor for WechatAutomationExecutor {
    async fn execute(
        &self,
        action: &bridge_automation::PlannedAction,
        event: &bridge_automation::V6Event,
        request_id: &str,
    ) -> bridge_automation::ActionOutcome {
        match action {
            bridge_automation::PlannedAction::Reply { text } => {
                if event.source == "telegram" {
                    let reply_id = event.id.parse::<i64>().ok().filter(|&id| id > 0);
                    return self
                        .telegram(
                            &event.account_id,
                            &event.group_id,
                            event.topic_id.as_deref(),
                            reply_id,
                            text,
                        )
                        .await;
                }
                if self.self_wxid.is_empty() || !self.webui_state.is_wechat_online(true) {
                    return bridge_automation::ActionOutcome::Rejected("wechatOffline".into());
                }
                if event.source != "wechat" || event.account_id != self.self_wxid {
                    return bridge_automation::ActionOutcome::Rejected("accountMismatch".into());
                }
                let req_id = request_id.to_string();
                match self.store.reserve_send(&req_id, &event.group_id).await {
                    Ok(bridge_storage::SendReservation::Fresh) => {}
                    Ok(bridge_storage::SendReservation::Completed(tag)) => {
                        if tag == "rejected" {
                            return bridge_automation::ActionOutcome::Rejected("rejected".into());
                        }
                        return bridge_automation::ActionOutcome::Success;
                    }
                    Ok(
                        bridge_storage::SendReservation::Pending
                        | bridge_storage::SendReservation::Conflict,
                    )
                    | Err(_) => {
                        return bridge_automation::ActionOutcome::Unknown;
                    }
                }
                match self
                    .wx
                    .send_text(&self.self_wxid, &event.group_id, text, "")
                    .await
                {
                    Ok(receipt) if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" => {
                        let _ = self.store.complete_send(&req_id, &receipt.new_msg_id).await;
                        self.record_and_mirror_wechat_send(
                            &event.group_id,
                            receipt.new_msg_id,
                            text,
                            Some(req_id),
                        )
                        .await;
                        bridge_automation::ActionOutcome::Success
                    }
                    Ok(_) => bridge_automation::ActionOutcome::Unknown,
                    Err(e) => {
                        let s = e.to_string();
                        warn!(group = %event.group_id, %e, "automation reply failed");
                        if is_definite_wechat_send_rejection(&e) {
                            let _ = self.store.complete_send(&req_id, "rejected").await;
                            bridge_automation::ActionOutcome::Rejected(s)
                        } else {
                            bridge_automation::ActionOutcome::Unknown
                        }
                    }
                }
            }
            bridge_automation::PlannedAction::Send { target, text } => {
                if target.source == "telegram" {
                    return self
                        .telegram(
                            &target.account_id,
                            &target.group_id,
                            target.topic_id.as_deref(),
                            None,
                            text,
                        )
                        .await;
                }
                if self.self_wxid.is_empty() || !self.webui_state.is_wechat_online(true) {
                    return bridge_automation::ActionOutcome::Rejected("wechatOffline".into());
                }
                if target.source != "wechat" || target.account_id != self.self_wxid {
                    return bridge_automation::ActionOutcome::Rejected("targetUnsupported".into());
                }
                let req_id = request_id.to_string();
                match self.store.reserve_send(&req_id, &target.group_id).await {
                    Ok(bridge_storage::SendReservation::Fresh) => {}
                    Ok(bridge_storage::SendReservation::Completed(tag)) => {
                        if tag == "rejected" {
                            return bridge_automation::ActionOutcome::Rejected("rejected".into());
                        }
                        return bridge_automation::ActionOutcome::Success;
                    }
                    Ok(
                        bridge_storage::SendReservation::Pending
                        | bridge_storage::SendReservation::Conflict,
                    )
                    | Err(_) => {
                        return bridge_automation::ActionOutcome::Unknown;
                    }
                }
                match self
                    .wx
                    .send_text(&self.self_wxid, &target.group_id, text, "")
                    .await
                {
                    Ok(receipt) if !receipt.new_msg_id.is_empty() && receipt.new_msg_id != "0" => {
                        let _ = self.store.complete_send(&req_id, &receipt.new_msg_id).await;
                        self.record_and_mirror_wechat_send(
                            &target.group_id,
                            receipt.new_msg_id,
                            text,
                            Some(req_id),
                        )
                        .await;
                        bridge_automation::ActionOutcome::Success
                    }
                    Ok(_) => bridge_automation::ActionOutcome::Unknown,
                    Err(e) => {
                        let s = e.to_string();
                        warn!(group = %target.group_id, %e, "automation send failed");
                        if is_definite_wechat_send_rejection(&e) {
                            let _ = self.store.complete_send(&req_id, "rejected").await;
                            bridge_automation::ActionOutcome::Rejected(s)
                        } else {
                            bridge_automation::ActionOutcome::Unknown
                        }
                    }
                }
            }
            bridge_automation::PlannedAction::SolitaireJoin { entry, .. } => {
                if self.self_wxid.is_empty() || !self.webui_state.is_wechat_online(true) {
                    return bridge_automation::ActionOutcome::Rejected("wechatOffline".into());
                }
                if event.source != "wechat"
                    || event.account_id != self.self_wxid
                    || !(event.group_id.ends_with("@chatroom")
                        || event.group_id.ends_with("@im.chatroom"))
                {
                    return bridge_automation::ActionOutcome::Rejected(
                        "invalidSolitaireScope".into(),
                    );
                }
                let Some(ref sol) = event.solitaire else {
                    return bridge_automation::ActionOutcome::Rejected(
                        "missingSolitaireEvent".into(),
                    );
                };
                let resolved_entry = match entry.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    Some(e) => e.to_string(),
                    None => {
                        resolve_self_solitaire_entry(
                            self.store.as_ref(),
                            &self.self_wxid,
                            &event.group_id,
                        )
                        .await
                    }
                };
                if resolved_entry.trim().is_empty() {
                    return bridge_automation::ActionOutcome::Rejected(
                        "emptySolitaireEntry".into(),
                    );
                }
                match self
                    .wx
                    .send_solitaire_join(
                        &self.self_wxid,
                        &event.group_id,
                        &resolved_entry,
                        &sol.message_id,
                    )
                    .await
                {
                    wechat_pad::SolitaireOutcome::Joined { .. } => {
                        info!(
                            group = %event.group_id,
                            entry = %resolved_entry,
                            "automation auto-joined WeChat solitaire"
                        );
                        bridge_automation::ActionOutcome::Success
                    }
                    wechat_pad::SolitaireOutcome::Rejected { reason } => {
                        warn!(group = %event.group_id, %reason, "automation solitaire join rejected");
                        bridge_automation::ActionOutcome::Rejected(reason)
                    }
                    wechat_pad::SolitaireOutcome::Unknown => {
                        warn!(group = %event.group_id, "automation solitaire join outcome unknown");
                        bridge_automation::ActionOutcome::Unknown
                    }
                }
            }
            bridge_automation::PlannedAction::SolitaireCreate { title, entry, tail } => {
                if self.self_wxid.is_empty() || !self.webui_state.is_wechat_online(true) {
                    return bridge_automation::ActionOutcome::Rejected("wechatOffline".into());
                }
                if event.source != "wechat"
                    || event.account_id != self.self_wxid
                    || !(event.group_id.ends_with("@chatroom")
                        || event.group_id.ends_with("@im.chatroom"))
                {
                    return bridge_automation::ActionOutcome::Rejected(
                        "invalidSolitaireScope".into(),
                    );
                }
                match self
                    .wx
                    .send_solitaire_create(
                        &self.self_wxid,
                        &event.group_id,
                        title,
                        entry,
                        tail.as_deref(),
                    )
                    .await
                {
                    wechat_pad::SolitaireOutcome::Joined { .. } => {
                        bridge_automation::ActionOutcome::Success
                    }
                    wechat_pad::SolitaireOutcome::Rejected { reason } => {
                        bridge_automation::ActionOutcome::Rejected(reason)
                    }
                    wechat_pad::SolitaireOutcome::Unknown => {
                        bridge_automation::ActionOutcome::Unknown
                    }
                }
            }
            bridge_automation::PlannedAction::WebhookPost { url, body, headers } => {
                bridge_webui::execute_outbound_webhook(url, body, headers).await
            }
        }
    }

    async fn verify_scope(&self, scope: &bridge_automation::V6Scope) -> bool {
        if scope.source == "telegram" {
            if scope.account_id != self.bot_id.to_string() {
                return false;
            }
            let Ok(chat) = scope.group_id.parse::<i64>() else {
                return false;
            };
            if chat >= 0 {
                return false;
            }
            let thread = match scope.topic_id.as_deref() {
                Some(t) => match t.parse::<i64>() {
                    Ok(v) if v > 0 => Some(v),
                    _ => return false,
                },
                None => None,
            };
            return matches!(
                self.store.get_binding_by_tg(chat, thread).await,
                Ok(Some(b)) if b.enabled
            );
        }
        if scope.source == "wechat" {
            if self.self_wxid.is_empty() || scope.account_id != self.self_wxid {
                return false;
            }
            if scope.group_id == "filehelper" {
                return true;
            }
            if matches!(
                self.store.get_binding_by_wxid(&scope.group_id).await,
                Ok(Some(b)) if b.enabled
            ) {
                return true;
            }
            if scope.group_id.ends_with("@chatroom") || scope.group_id.ends_with("@im.chatroom") {
                return matches!(self.store.get_room(&scope.group_id).await, Ok(Some(_)));
            }
            return matches!(self.store.get_contact(&scope.group_id).await, Ok(Some(_)));
        }
        false
    }
}

pub(super) async fn resolve_self_solitaire_entry(
    store: &dyn BridgeStore,
    self_wxid: &str,
    room_wxid: &str,
) -> String {
    if (room_wxid.ends_with("@chatroom") || room_wxid.ends_with("@im.chatroom"))
        && let Ok(Some(member)) = store.get_room_member(room_wxid, self_wxid).await
    {
        let name = member.best_name().trim();
        if !name.is_empty() && name != self_wxid {
            return name.to_string();
        }
    }
    if let Ok(Some(session)) = store.get_session().await {
        let nick = session.nickname.trim();
        if !nick.is_empty() {
            return nick.to_string();
        }
    }
    if let Ok(Some(contact)) = store.get_contact(self_wxid).await {
        let name = contact.display_name().trim();
        if !name.is_empty() && name != self_wxid {
            return name.to_string();
        }
    }
    String::new()
}

