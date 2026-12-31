use super::*;

impl Bridge {
    pub async fn sync_once(self: &Arc<Self>) {
        let Some(wxid) = self.active_wxid().await else {
            return;
        };
        match self.wx.sync_messages(&wxid).await {
            Ok(resp) if resp.code == 0 && resp.success => {
                self.sync_failures
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                self.offline_alerted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                crate::notify::wechat_online(true);
                if let Some(msgs) = resp.data.and_then(|d| d.add_msgs) {
                    self.handle_raw_wechat_batch(&wxid, msgs).await;
                }
            }
            Ok(resp)
                if matches!(resp.code, -13 | -100)
                    || resp.message.contains("退出")
                    || resp.message.contains("下线")
                    || resp.message.contains("重新登录")
                    || resp.message.contains("未登录") =>
            {
                // Verify with heartbeat before declaring session lost (`v6` parity).
                if self.wx.heartbeat_alive(&wxid).await.unwrap_or(false) {
                    debug!(code = resp.code, "Sync returned auth-like error while HeartBeat is alive; keeping session online");
                    return;
                }
                let reason = format!("Sync code {}: {}", resp.code, resp.message);
                self.handle_wechat_session_loss(&wxid, &reason).await;
            }
            Ok(resp) => {
                let n = self
                    .sync_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                debug!(code = resp.code, msg = %resp.message, failures = n, "WeChat Sync non-zero response");
                if n >= 10 {
                    let en = self.is_en().await;
                    let reason = if en {
                        format!("Consecutive sync errors ({n}): {}", resp.message)
                    } else {
                        format!("Sync 连续异常({n}): {}", resp.message)
                    };
                    self.handle_wechat_session_loss(&wxid, &reason).await;
                }
            }
            Err(err) => {
                let n = self
                    .sync_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                warn!(%err, failures = n, "WeChat Sync HTTP call failed");
                if n >= 10 {
                    let reason = if self.is_en().await {
                        "Consecutive sync request failures"
                    } else {
                        "Sync 连续请求失败"
                    };
                    self.handle_wechat_session_loss(&wxid, reason).await;
                }
            }
        }
    }

    pub async fn handle_raw_wechat_batch(&self, wxid: &str, msgs: Vec<RawAddMsg>) {
        for raw in msgs {
            // Skip WeChat internal status-notify / read-receipt / sync-op / HandOff / silent VoIP control messages (`v6:message-visibility.ts`).
            if matches!(raw.msg_type, 51 | 52 | 53 | 9999)
                || is_control_wechat_message(raw.msg_type, &raw.content.string)
            {
                continue;
            }
            if self.active_wxid.read().await.as_deref() != Some(wxid) {
                return;
            }
            if !self.mark_seen(&raw).await {
                continue;
            }
            let mut msg = normalize_add_msg(wxid, &raw);
            if msg.new_msg_id.is_empty() || msg.new_msg_id == "0" {
                msg.new_msg_id = format!(
                    "local:{}:{}:{}",
                    msg.conversation_id, msg.msg_id, msg.create_time
                );
            }
            let mention_detection =
                detect_wechat_self_mention(raw.msg_source.as_deref(), wxid);
            if let Err(err) = self
                .process_wechat_message(wxid, msg, mention_detection)
                .await
            {
                let mut seen = self.recent_ids.lock().await;
                let key = Self::seen_key(&raw);
                seen.0.remove(&key);
                seen.1.retain(|k| k != &key);
                error!(new_msg_id = %raw.new_msg_id, %err, "failed to process inbound WeChat message");
            }
        }
    }

    pub(super) fn seen_key(raw: &RawAddMsg) -> String {
        if raw.new_msg_id != "0" && !raw.new_msg_id.is_empty() {
            raw.new_msg_id.clone()
        } else {
            format!(
                "{}:{}:{}:{}",
                raw.msg_id, raw.from_user_name.string, raw.to_user_name.string, raw.create_time
            )
        }
    }

    pub(super) async fn mark_seen(&self, raw: &RawAddMsg) -> bool {
        let key = Self::seen_key(raw);
        let mut guard = self.recent_ids.lock().await;
        if guard.0.contains(&key) {
            return false;
        }
        guard.0.insert(key.clone());
        guard.1.push_back(key);
        while guard.1.len() > MAX_RECENT_IDS {
            if let Some(old) = guard.1.pop_front() {
                guard.0.remove(&old);
            }
        }
        true
    }

    pub(super) fn dispatch_automation(
        &self,
        wui: &Arc<WebUiState>,
        ev: bridge_automation::V6Event,
        self_wxid: &str,
    ) {
        let wui_bg = Arc::clone(wui);
        let exec = WechatAutomationExecutor {
            tg: self.tg.clone(),
            bot_id: self.bot_id,
            wx: self.wx.clone(),
            store: Arc::clone(&self.store),
            webui_state: Arc::clone(wui),
            self_wxid: self_wxid.to_string(),
        };
        tokio::spawn(async move {
            wui_bg.hydrate_automation().await;
            let store_bg = Arc::clone(&wui_bg.store);
            let auto_bg = Arc::clone(&wui_bg.automation);
            wui_bg
                .automation
                .receive_event(ev, &exec, move |raw_json| {
                    let s = Arc::clone(&store_bg);
                    let a = Arc::clone(&auto_bg);
                    async move {
                        if let Err(err) = s.set_app_setting("automations", &raw_json).await {
                            warn!(%err, "failed to persist automation state to DB");
                        }
                        a.write_mirror_file(&crate::config::storage_root().join("automations.json"));
                    }
                })
                .await;
        });
    }

    pub(super) async fn process_wechat_message(
        &self,
        self_wxid: &str,
        msg: CanonicalMessage,
        mention_detection: SelfMentionDetection,
    ) -> Result<()> {
        // Ignore empty-label internal protocol messages (e.g. MsgType 10002 functionmsg / red-dot)
        if matches!(&msg.content, MessageContent::Unsupported { label, .. } if label.trim().is_empty())
        {
            return Ok(());
        }
        if let MessageContent::Revoke { target_msg_id, .. } = &msg.content
            && !target_msg_id.is_empty()
            && target_msg_id != "0"
        {
            self.store
                .cancel_pending_message(&msg.conversation_id, target_msg_id)
                .await?;
            if let Some(ref wui) = self.webui_state
                && let Ok(Some(orig)) = self
                    .store
                    .get_inbox_by_remote(&msg.conversation_id, target_msg_id)
                    .await
            {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(orig),
                });
            }
        }
        // Per-conversation echo barrier: wait for any in-flight TG->WeChat send on this
        // conversation to persist its receipt before checking `message_links` / `inbox`.
        if msg.is_self && !msg.conversation_id.is_empty() {
            let lock = self.conversation_send_lock(&msg.conversation_id).await;
            let _barrier = lock.lock().await;
        }
        // Backlog is valid. Replayed callbacks already delivered before restart
        // must not replay automation, interactive actions or Telegram delivery.
        if !msg.new_msg_id.is_empty()
            && msg.new_msg_id != "0"
            && let Some(link) = self.store.find_link_by_wx_msg_id(&msg.new_msg_id).await?
            && link.wx_conversation_id == msg.conversation_id
        {
            return Ok(());
        }
        if let MessageContent::Revoke { target_msg_id, .. } = &msg.content
            && !target_msg_id.is_empty()
        {
            // Suppress duplicate Telegram/inbox recall notice when `/revoke` or WebUI revoke
            // already delivered the Telegram recall notice for `target_msg_id` (`v6` parity).
            let already_synced = self
                .store
                .get_inbox_by_remote(&msg.conversation_id, target_msg_id)
                .await?
                .is_some_and(|t| t.revoke_telegram_status.as_deref() == Some("synced"));
            let notice_exists = self
                .store
                .get_inbox_by_remote(&msg.conversation_id, &format!("revoke:{target_msg_id}"))
                .await?
                .is_some();
            if already_synced || notice_exists {
                return Ok(());
            }
        }
        if let Some(row) = self
            .store
            .get_inbox_by_remote(&msg.conversation_id, &msg.new_msg_id)
            .await?
            && (row.revoke_status.as_deref() == Some("revoked")
                || matches!(
                    row.telegram_status.as_deref(),
                    Some(
                        "synced"
                            | "unknown"
                            | "queued"
                            | "syncing"
                            | "pending"
                            | "failed"
                            | "skipped"
                            | "excluded"
                    )
                ))
        {
            return Ok(());
        }
        let rt_cfg = self.runtime_cfg.read().await.clone();
        let en = rt_cfg.language.starts_with("en");
        // Historical startup cutoff (`v6:WechatClient.ts:599-602`): do not forward pre-login WeChat replay bursts
        // to Telegram, while still recording them in WebUI inbox as `excluded`.
        let login_cutoff = self
            .wechat_connected_at
            .load(std::sync::atomic::Ordering::Relaxed);
        if msg.create_time > 0
            && msg.create_time < login_cutoff - 5
            && !matches!(msg.content, MessageContent::FriendRequest { .. })
        {
            let sender_display = self.resolve_sender_name(self_wxid, &msg).await;
            let _ = self
                .record_inbox_message_with_status(
                    self_wxid,
                    &msg,
                    &sender_display,
                    msg.is_self,
                    None,
                    "excluded",
                )
                .await;
            return Ok(());
        }
        // Reconcile pending transfer receipts (pay_sub_type == 3) even when `self_message=false`,
        // strictly verifying own receipt + conversation + amount + transactionId + payer (`v6:TransferService.ts`).
        if let MessageContent::Transfer {
            pay_sub_type: 3,
            transfer_id,
            transaction_id,
            fee_desc,
            pay_memo,
            invalid_time,
            payer_username,
            receiver_username,
        } = &msg.content
        {
            let parsed_receipt = bridge_core::ParsedTransfer {
                transfer_id: transfer_id.clone(),
                transaction_id: transaction_id.clone(),
                fee_desc: fee_desc.clone(),
                pay_memo: pay_memo.clone(),
                pay_sub_type: 3,
                invalid_time: invalid_time.clone(),
                payer_username: payer_username.clone(),
                receiver_username: receiver_username.clone(),
            };
            let is_own_receipt = msg.is_self
                && msg.sender_id == self_wxid
                && receiver_username.trim() == self_wxid
                && parsed_receipt.is_received_receipt();
            if is_own_receipt {
                let tid_trim = transfer_id.trim();
                let tf_key = format!("tf-state:{self_wxid}:{tid_trim}");
                let existing_state = self
                    .store
                    .get_kv(&tf_key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
                let fee_norm = fee_desc.trim().replace('￥', "¥");
                let receipt_payer = if !payer_username.trim().is_empty() {
                    payer_username.trim()
                } else if !msg.is_room {
                    msg.conversation_id.as_str()
                } else {
                    ""
                };
                let matches_existing = existing_state.as_ref().is_none_or(|st| {
                    let stored_conv = st
                        .get("conversation")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let stored_tx = st
                        .get("transactionId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let stored_payer = st.get("payer").and_then(|v| v.as_str()).unwrap_or("");
                    let stored_fee = st
                        .get("feeDesc")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .replace('￥', "¥");
                    (stored_conv.is_empty() || stored_conv == msg.conversation_id)
                        && (stored_tx.is_empty() || stored_tx == transaction_id.trim())
                        && (stored_payer.is_empty()
                            || receipt_payer.is_empty()
                            || stored_payer == receipt_payer)
                        && (stored_fee.is_empty() || stored_fee == fee_norm)
                });
                if matches_existing {
                    let mut state = existing_state.unwrap_or_else(|| serde_json::json!({}));
                    let summary = if fee_norm.is_empty() {
                        if en { "✅ Received" } else { "✅ 已收款" }.to_string()
                    } else if en {
                        format!("✅ Received {fee_norm}")
                    } else {
                        format!("✅ 已收款 {fee_norm}")
                    };
                    let mut target_tg = match (
                        state.get("chatId").and_then(|v| v.as_i64()),
                        state.get("msgId").and_then(|v| v.as_i64()),
                    ) {
                        (Some(cid), Some(mid)) if mid > 0 => Some((cid, mid)),
                        _ => None,
                    };
                    if target_tg.is_none()
                        && let Some(orig_wx_id) = state
                            .get("wxMsgId")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                        && let Ok(Some(link)) = self.store.find_link_by_wx_msg_id(orig_wx_id).await
                    {
                        target_tg = Some((link.tg_chat_id, link.tg_message_id));
                        state["chatId"] = serde_json::json!(link.tg_chat_id);
                        state["msgId"] = serde_json::json!(link.tg_message_id);
                    }
                    state["status"] = serde_json::json!("received");
                    state["detail"] = serde_json::json!(summary);
                    if !fee_norm.is_empty() {
                        state["feeDesc"] = serde_json::json!(fee_norm);
                    }
                    let _ = self.store.set_kv(&tf_key, &state.to_string()).await;
                    if self.is_telegram_ready()
                        && let Some((cid, mid)) = target_tg
                    {
                        let cb_data = if 7 + tid_trim.len() <= 64 {
                            format!("tfs:kv:{tid_trim}")
                        } else {
                            let st_tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::StatusAlert {
                                    text: summary.clone(),
                                },
                            );
                            format!("tfs:{st_tok}")
                        };
                        let _ = self
                            .tg
                            .edit_message_reply_markup(
                                cid,
                                mid,
                                Some(&InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(&summary, cb_data),
                                ])),
                            )
                            .await;
                    }
                    let reserve_key = format!("transfer:{self_wxid}:{tid_trim}");
                    let _ = self.store.reserve_send(&reserve_key, &msg.conversation_id).await;
                    let _ = self.store.complete_send(&reserve_key, "received").await;
                }
            }
        }
        // Intercept inbound "New Friend Added" system notices even when `self_message=false`
        // (matching `v6:WechatFriendRemarkService.ts`), sending a profile card + `[✏️ 修改备注]`.
        if !msg.is_room
            && (!msg.conversation_id.contains('@') || msg.conversation_id.ends_with("@openim"))
            && !msg.conversation_id.starts_with("gh_")
            && msg.conversation_id != "app"
            && !msg.conversation_id.ends_with("@app")
            && msg.conversation_id != "filehelper"
            && msg.conversation_id != self_wxid
        {
            let maybe_notice = match &msg.content {
                MessageContent::Text { text } | MessageContent::Pat { text } => {
                    is_new_friend_added_notice(text).then(|| text.trim().to_string())
                }
                _ => None,
            };
            if let Some(notice_text) = maybe_notice
                && self
                    .is_official_account(self_wxid, &msg.conversation_id, false)
                    .await
                    == Some(false)
            {
                let sender_display = self.resolve_sender_name(self_wxid, &msg).await;
                let blacklisted = self
                    .store
                    .list_blacklist()
                    .await
                    .map(|bl| bl.iter().any(|e| e.wxid == msg.conversation_id))
                    .unwrap_or(false);
                if blacklisted {
                    let _ = self
                        .record_inbox_message_with_status(
                            self_wxid,
                            &msg,
                            &sender_display,
                            false,
                            None,
                            "excluded",
                        )
                        .await;
                    return Ok(());
                }
                let notice_inbox_id = self
                    .record_inbox_message(self_wxid, &msg, &sender_display, false, None)
                    .await;
                let existing = self.store.get_binding_by_wxid(&msg.conversation_id).await.ok().flatten();
                let auto_create = self.auto_create_group_enabled().await;
                let resolved_binding = if let Some(b) = existing {
                    Some(b)
                } else if auto_create {
                    self.resolve_or_create_binding(self_wxid, &msg, Some(false), &rt_cfg)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                };
                let target_route = match resolved_binding {
                    Some(b) if b.enabled => {
                        self.unarchive_if_needed(&b).await;
                        Some((b.tg_chat_id, b.tg_topic_id))
                    }
                    Some(_) => None,
                    None if auto_create => {
                        let owner_chat = if self.owner_id() != 0 {
                            self.owner_id()
                        } else {
                            rt_cfg.chat_id
                        };
                        (owner_chat != 0).then_some((owner_chat, None))
                    }
                    None => None,
                };
                if self.is_telegram_ready()
                    && let Some((target_chat, target_topic)) = target_route
                {
                    let sent = self
                        .send_new_friend_card(
                            target_chat,
                            target_topic,
                            self_wxid,
                            &msg.conversation_id,
                            &notice_text,
                        )
                        .await;
                    if sent
                        && let Some(row_id) = notice_inbox_id
                        && let Ok(Some(mut row)) = self.store.get_inbox_message(row_id).await
                    {
                        row.telegram_status = Some("synced".into());
                        let _ = self.store.insert_inbox_message(&row).await;
                        if let Some(ref wui) = self.webui_state {
                            wui.publish_event(WebUiEvent::Message {
                                message: Box::new(row),
                            });
                        }
                    }
                }
                return Ok(());
            }
        }
        if msg.conversation_id.is_empty() {
            return Ok(());
        }
        let is_own_solitaire = matches!(msg.content, MessageContent::Solitaire { .. });
        let skip_self_tg = msg.is_self && !rt_cfg.self_message && !is_own_solitaire;
        // `v6:WechatClient.ts:650-653` unconditionally excludes `filehelper` from Telegram forwarding.
        let skip_filehelper_tg = msg.conversation_id == "filehelper";
        if skip_self_tg || skip_filehelper_tg {
            // Still persist mobile self-messages & filehelper entries to WebUI inbox (`excluded`), matching `v6`.
            let sender_display = self.resolve_sender_name(self_wxid, &msg).await;
            let _ = self
                .record_inbox_message_with_status(
                    self_wxid,
                    &msg,
                    &sender_display,
                    msg.is_self,
                    None,
                    "excluded",
                )
                .await;
            return Ok(());
        }

        // Friend verification requests (MsgType=37, conversation_id="fmessage"):
        // Always persist to KV and notify WebUI so standalone WebUI users can accept/dismiss
        // friend requests, and also send an interactive Accept card to Telegram when connected.
        if let MessageContent::FriendRequest {
            from_username,
            from_nickname,
            content,
            encrypt_username,
            ticket,
            scene,
            ..
        } = &msg.content
        {
            let token = self.interactions.lock().await.register_callback(
                PendingCallbackAction::FriendRequest {
                    from_username: from_username.clone(),
                    encrypt_username: encrypt_username.clone(),
                    ticket: ticket.clone(),
                    scene: *scene,
                    nickname: from_nickname.clone(),
                },
            );
            let fr_json = serde_json::json!({
                "token": token,
                "fromUsername": from_username,
                "encryptUsername": encrypt_username,
                "ticket": ticket,
                "scene": scene,
                "nickname": from_nickname,
                "content": content.trim(),
                "createdAt": Utc::now().timestamp(),
            });
            let _ = self
                .store
                .set_kv(&format!("fr-pending:{token}"), &fr_json.to_string())
                .await;
            if let Some(ref wui) = self.webui_state {
                wui.publish_event(WebUiEvent::Contacts);
            }
            let owner_chat = if self.owner_id() != 0 {
                self.owner_id()
            } else {
                rt_cfg.chat_id
            };
            if self.is_telegram_ready() && owner_chat != 0 {
                let hello = if content.trim().is_empty() {
                    "—"
                } else {
                    content.trim()
                };
                let html = if en {
                    format!(
                        "👋 <b>{}</b> wants to add you as a friend\n\n<blockquote>{}</blockquote>",
                        escape_html(from_nickname),
                        escape_html(hello)
                    )
                } else {
                    format!(
                        "👋 <b>{}</b> 请求添加您为好友\n\n<blockquote>{}</blockquote>",
                        escape_html(from_nickname),
                        escape_html(hello)
                    )
                };
                let kb = InlineKeyboardMarkup::single_row(vec![
                    InlineButton::callback(
                        if en { "✅ Accept" } else { "✅ 接受" },
                        format!("fr:{token}"),
                    )
                    .with_style("success"),
                ]);
                let _ = self
                    .tg
                    .send_message(
                        owner_chat,
                        &html,
                        &SendOptions {
                            reply_markup: Some(kb),
                            ..Default::default()
                        },
                    )
                    .await;
            }
            return Ok(());
        }

        // Safely cache private @openim contact info without ever breaking group @openim messages
        // or wiping any existing stored remark/alias/avatar.
        if !msg.is_room && msg.sender_id.ends_with("@openim") {
            let push_nick =
                extract_openim_push_nick(msg.push_content.as_deref()).unwrap_or_default();
            let existing = self.store.get_contact(&msg.sender_id).await.ok().flatten();
            let nickname = if !push_nick.is_empty() {
                push_nick
            } else {
                existing
                    .as_ref()
                    .map(|c| c.nickname.clone())
                    .unwrap_or_default()
            };
            let remark = existing
                .as_ref()
                .map(|c| c.remark.clone())
                .unwrap_or_default();
            let alias = existing
                .as_ref()
                .map(|c| c.alias.clone())
                .unwrap_or_default();
            let avatar_url = existing
                .as_ref()
                .map(|c| c.avatar_url.clone())
                .unwrap_or_default();
            let _ = self
                .store
                .upsert_contact(&Contact {
                    wxid: msg.sender_id.clone(),
                    nickname,
                    remark,
                    alias,
                    avatar_url,
                    verify_flag: Some(0),
                    kind: ContactKind::Enterprise,
                    updated_at: Utc::now().timestamp(),
                })
                .await;
        }

        let sender_display = self.resolve_sender_name(self_wxid, &msg).await;

        // Exact v6 official-account filtering (`WechatClient.ts:654-666` &
        // `docs/official-account-classification.md`):
        // Uses server `VerifyFlag` (`(flag & 8) != 0`), NEVER username prefix guessing.
        // Returns 3-state `Option<bool>`: `Some(true)` = official, `Some(false)` = personal/enterprise/room,
        // `None` = unknown (VerifyFlag unavailable).
        let mut official = self
            .is_official_account(self_wxid, &msg.conversation_id, msg.is_room)
            .await;

        // Preserve legacy `@app` service-notice aggregation outside topic modes (`v6:WechatClient.ts:672`)
        // BEFORE blacklist check so blacklisting `"app"` reliably catches folded `@app` notices.
        let full_forum_enabled = self
            .forum_for(official != Some(false), msg.is_room, &rt_cfg.forum_topics_mode)
            .is_some();
        let mut msg = msg;
        if msg.conversation_id.contains("@app") && !(full_forum_enabled && official != Some(false))
        {
            msg.conversation_id = "app".into();
            official = Some(true);
        }

        // Evaluate Automation rules BEFORE blacklist / official / Telegram filtering (`v6:WechatClient.ts:612`)
        // so muted/blacklisted rooms and direct chats remain silent in Telegram while JS automation scripts still execute.
        if !msg.is_self
            && !msg.conversation_id.is_empty()
            && msg.create_time >= login_cutoff - 30
            && let Some(wui) = &self.webui_state
        {
            let v6_event = match &msg.content {
                MessageContent::Text { text } => Some(bridge_automation::V6Event {
                    id: msg.new_msg_id.clone(),
                    source: "wechat".into(),
                    account_id: self_wxid.to_string(),
                    group_id: msg.conversation_id.clone(),
                    topic_id: None,
                    event_type: "message.received".into(),
                    text: text.clone(),
                    sender: bridge_automation::V6Sender {
                        id: msg.sender_id.clone(),
                        name: sender_display.clone(),
                    },
                    timestamp: msg.create_time * 1000,
                    is_self: false,
                    solitaire: None,
                    webhook: None,
                }),
                MessageContent::Solitaire {
                    raw_text, raw_xml, ..
                } if msg.is_room => {
                    let native = bridge_core::parse_native_solitaire(raw_xml, self_wxid);
                    Some(bridge_automation::V6Event {
                        id: msg.new_msg_id.clone(),
                        source: "wechat".into(),
                        account_id: self_wxid.to_string(),
                        group_id: msg.conversation_id.clone(),
                        topic_id: None,
                        event_type: "solitaire.received".into(),
                        text: raw_text.clone(),
                        sender: bridge_automation::V6Sender {
                            id: msg.sender_id.clone(),
                            name: sender_display.clone(),
                        },
                        timestamp: msg.create_time * 1000,
                        is_self: false,
                        solitaire: Some(bridge_automation::V6SolitaireInfo {
                            id: native.id.clone(),
                            title: raw_text.clone(),
                            message_id: msg.new_msg_id.clone(),
                            entry_count: native.entry_count,
                            joined: Some(native.joined),
                        }),
                        webhook: None,
                    })
                }
                _ => None,
            };
            if let Some(ev) = v6_event {
                self.dispatch_automation(wui, ev, self_wxid);
            }
        }

        // Check blacklist by conversation_id only (matching v6: never hide group messages just
        // because one sender is blacklisted privately), and record into WebUI inbox with
        // `telegram_status = "excluded"` BEFORE stopping Telegram delivery!
        let is_blacklisted = self
            .store
            .list_blacklist()
            .await
            .map(|bl| bl.iter().any(|e| e.wxid == msg.conversation_id))
            .unwrap_or(false);
        if is_blacklisted {
            let _ = self
                .record_inbox_message_with_status(
                    self_wxid,
                    &msg,
                    &sender_display,
                    false,
                    None,
                    "excluded",
                )
                .await;
            return Ok(());
        }

        // When `receivePublicAccount=false`, BOTH confirmed official AND unknown accounts are blocked;
        // persist to WebUI inbox with `telegram_status = "excluded"` (not stuck in `pending`).
        let skip_official = (official != Some(false) && !rt_cfg.receive_public_account)
            || (official == Some(true)
                && rt_cfg.only_receive_official_notify
                && !msg.raw_content.contains("<notify_msg"));

        // Always record into shared WebUI `inbox` table and push live SSE event
        // (works identically whether or not a Telegram binding exists).
        let inbox_row_id = if skip_official {
            self.record_inbox_message_with_status(
                self_wxid,
                &msg,
                &sender_display,
                false,
                None,
                "excluded",
            )
            .await
        } else {
            self.record_inbox_message(self_wxid, &msg, &sender_display, false, None)
                .await
        };

        // Ensure unsaved WeChat rooms (and uncached DM contacts) get their real title & avatar
        // hydrated even in standalone WebUI mode when Telegram bridging is disabled.
        self.spawn_hydrate_inbound_conversation_meta_if_missing(
            self_wxid,
            &msg.conversation_id,
            msg.is_room,
        )
        .await;

        if skip_official {
            debug!(
                conv = %msg.conversation_id,
                ?official,
                "skipping official/unclassified account message per receivePublicAccount/onlyReceiveOfficialNotify"
            );
            return Ok(());
        }

        // In standalone WebUI/MCP mode (or while Telegram is reconnecting), inbox persistence,
        // live SSE events, and WeChat-side automations have already completed above.
        // Background-cache inbound media locally when `WEBUI_AUTO_CACHE_MEDIA` is enabled so
        // images/stickers/voice/small files remain viewable even after WeChat CDN expires.
        if !self.is_telegram_ready() {
            if let Some(row_id) = inbox_row_id {
                self.spawn_standalone_media_cache_if_enabled(self_wxid, &msg, row_id)
                    .await;
            }
            return Ok(());
        }

        let Some(binding) = self
            .resolve_or_create_binding(self_wxid, &msg, official, &rt_cfg)
            .await?
        else {
            debug!(conv = %msg.conversation_id, "no Telegram binding for conversation; skipping");
            return Ok(());
        };
        if !binding.enabled {
            if let Some(id) = inbox_row_id
                && let Ok(Some(mut row)) = self.store.get_inbox_message(id).await
            {
                row.telegram_status = Some("excluded".into());
                let _ = self.store.insert_inbox_message(&row).await;
            }
            return Ok(());
        }

        if !matches!(msg.content, MessageContent::Revoke { .. }) {
            self.unarchive_if_needed(&binding).await;
        }
        // Resolve Telegram native reply target up-front so sender-streak collapse knows
        // whether this message is a native reply (and inbound WeChat revokes reply natively
        // without destroying the original saved Telegram message, matching `v6:telegram-recall.ts`).
        let mut target_tg_chat_id = binding.tg_chat_id;
        let mut target_tg_topic_id = binding.tg_topic_id;
        let mut reply_to_tg = None;
        match &msg.content {
            MessageContent::Quote { refer_msg_id, .. } if !refer_msg_id.is_empty() => {
                if let Ok(Some(link)) = self.store.find_link_by_wx_msg_id(refer_msg_id).await
                    && link.tg_chat_id == binding.tg_chat_id
                    && link.tg_topic_id == binding.tg_topic_id
                {
                    reply_to_tg = Some(link.tg_message_id);
                }
            }
            MessageContent::Revoke { target_msg_id, .. } if !target_msg_id.is_empty() => {
                if let Ok(Some(link)) = self.store.find_link_by_wx_msg_id(target_msg_id).await
                    && link.wx_conversation_id == msg.conversation_id
                {
                    // Follow the original delivered chat/topic if the route was folded/extracted since delivery (`v6` parity).
                    target_tg_chat_id = link.tg_chat_id;
                    target_tg_topic_id = link.tg_topic_id;
                    reply_to_tg = Some(link.tg_message_id);
                }
            }
            _ => {}
        }

        let sender_label = self
            .sender_label_with_meta(
                msg.is_room,
                official == Some(true),
                msg.is_self,
                &sender_display,
                &binding.title,
                &msg.sender_id,
            )
            .await;
        let raw_prefix = sender_label.prefix;
        // Match `v6:TelegramSenderStreak`: evaluate and update consecutive sender collapsing at
        // actual Telegram delivery time (not ingest time), exclude rich/card payloads (`ChatRecord`,
        // `OfficialArticles`), and reset streak on headerless/boundary payloads (`Sticker`,
        // `FriendCard`, `Location`, `Pat`, `Revoke`).
        // Also never collapse the 1-on-1 fallback self tag when `CONTACT_MESSAGE_GROUP` is empty
        // (Issue #95), otherwise switching from self to peer loses the sender boundary.
        let resets_streak = matches!(
            msg.content,
            MessageContent::Sticker { .. }
                | MessageContent::FriendCard { .. }
                | MessageContent::Location { .. }
                | MessageContent::Pat { .. }
                | MessageContent::Revoke { .. }
        );
        let has_sender_prefix = !raw_prefix.is_empty();
        let streak_collapsible = has_sender_prefix
            && !resets_streak
            && !matches!(
                msg.content,
                MessageContent::FriendRequest { .. }
                    | MessageContent::ChatRecord { .. }
                    | MessageContent::OfficialArticles { .. }
                    | MessageContent::File { .. }
            );
        // For 1-on-1 DMs with default empty `CONTACT_MESSAGE_GROUP`, peer messages omit the header
        // when chatting from Telegram (right vs left), EXCEPT immediately after a Bot-side self
        // message (`self_fallback`), where `outbox_delivery` prepends `switch_prefix` so the
        // speaker switch is unmistakable.
        let switch_prefix = if !msg.is_room
            && official != Some(true)
            && !msg.is_self
            && raw_prefix.is_empty()
            && !resets_streak
        {
            let peer_name = if !sender_display.trim().is_empty()
                && sender_display.trim() != msg.sender_id
            {
                sender_display.trim()
            } else {
                binding.title.trim()
            };
            if peer_name.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<a href="{}">{}</a>"#,
                    bridge_core::SENDER_LINK_URL,
                    escape_html(peer_name)
                )
            }
        } else {
            String::new()
        };
        let streak_meta = bridge_core::DeliveryStreakMeta {
            sender_id: msg.sender_id.clone(),
            prefix: raw_prefix.clone(),
            collapsible: streak_collapsible,
            resets: resets_streak,
            has_header: has_sender_prefix && !resets_streak,
            self_fallback: sender_label.is_fallback_self_tag && !resets_streak,
            switch_prefix,
        };
        let prefix = raw_prefix;
        let self_mention_names = if msg.is_room
            && (mention_detection.mentioned_self || mention_detection.mentioned_all)
        {
            self.resolve_self_mention_names(self_wxid, &msg.conversation_id)
                .await
        } else {
            Vec::new()
        };
        let owner_for_mention = self.owner_id();
        let link_mentions = |escaped_body: String| -> String {
            if msg.is_room && (mention_detection.mentioned_self || mention_detection.mentioned_all)
            {
                let name_refs: Vec<&str> = self_mention_names.iter().map(String::as_str).collect();
                link_wechat_self_mentions_html(
                    &escaped_body,
                    owner_for_mention,
                    &name_refs,
                    &mention_detection,
                )
            } else {
                escaped_body
            }
        };
        let template = self
            .template("MESSAGE_DISPLAY", "#[identity]#[br]#[body]")
            .await;
        let with_prefix = |body: &str| {
            crate::templates::body(
                if template.trim().is_empty() {
                    "#[identity]#[br]#[body]"
                } else {
                    &template
                },
                &prefix,
                body,
                &sender_display,
            )
        };
        let payload = match &msg.content {
            MessageContent::Text { text } => {
                let body = link_mentions(escape_html(text));
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&body),
                    buttons: Vec::new(),
                    enable_link_preview: contains_http_url(text),
                    raw_wechat_content: true,
                }
            }
            MessageContent::Solitaire {
                title, raw_text, ..
            } => {
                let mut buttons = Vec::new();
                if !msg.new_msg_id.trim().is_empty() && msg.new_msg_id.trim().parse::<u64>().is_ok()
                {
                    let mut guard = self.interactions.lock().await;
                    let tok = guard.register_callback(PendingCallbackAction::SolitaireJoin {
                        to_wxid: msg.conversation_id.clone(),
                        new_msg_id: msg.new_msg_id.clone(),
                        title: title.clone(),
                    });
                    guard.latest_solitaire.insert(
                        (binding.tg_chat_id, binding.tg_topic_id),
                        (
                            msg.conversation_id.clone(),
                            msg.new_msg_id.clone(),
                            title.clone(),
                        ),
                    );
                    buttons.push(vec![
                        OutboxButton {
                            text: if en { "🙋 Join solitaire" } else { "🙋 参与接龙" }.into(),
                            callback_data: Some(format!("sl:{tok}")),
                            url: None,
                            copy_text: None,
                            style: Some("primary".into()),
                        },
                        OutboxButton {
                            text: if en { "✏️ Custom" } else { "✏️ 自定义" }.into(),
                            callback_data: Some(format!("slc:{tok}")),
                            url: None,
                            copy_text: None,
                            style: None,
                        },
                    ]);
                }
                let body = link_mentions(escape_html(raw_text));
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&body),
                    buttons,
                    enable_link_preview: false,
                    raw_wechat_content: true,
                }
            }
            MessageContent::Quote {
                text,
                refer_sender_id,
                refer_sender_name,
                refer_content,
                ..
            } => {
                let reply_html = link_mentions(escape_html(text));
                let body = if reply_to_tg.is_some() {
                    reply_html
                } else {
                    let is_self_refer = !refer_sender_id.trim().is_empty()
                        && refer_sender_id.trim() == self_wxid;
                    let resolved_refer = if is_self_refer && !msg.is_room {
                        if en { "Me" } else { "我" }.to_string()
                    } else if msg.is_room
                        || !self
                            .template("CONTACT_MESSAGE_GROUP", "")
                            .await
                            .trim()
                            .is_empty()
                    {
                        self.resolve_quote_sender_name(&msg, refer_sender_id, refer_sender_name)
                            .await
                    } else {
                        String::new()
                    };
                    let custom_quote = self
                        .format_quote_display(&resolved_refer, refer_content, &reply_html)
                        .await;
                    if let Some(rendered) = custom_quote {
                        rendered
                    } else {
                        let q = format_quote_html(&resolved_refer, &escape_html(refer_content));
                        format!("{q}\n{reply_html}")
                    }
                };
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&body),
                    buttons: Vec::new(),
                    enable_link_preview: contains_http_url(text)
                        || contains_http_url(refer_content),
                    raw_wechat_content: true,
                }
            }
            MessageContent::ChatRecord { record, .. } => {
                // Pre-check rich/compat & size limits BEFORE downloading inline previews + enforce
                // v6 budgets (<=150 rows, <=30k rich HTML, max 6 embedded from up to 12 candidates,
                // 512px emoji / 1280px photo, <=3 MiB per preview, <=12 MiB total).
                let display_opt = (!template.trim().is_empty()).then_some(template.as_str());
                let prefix_opt = (!prefix.is_empty()).then_some(prefix.as_str());
                let allow_rich_previews = self.cfg.rich_messages_enabled
                    && !self.compatible_display(binding.tg_chat_id).await
                    && !self.tg.is_rich_rejected(binding.tg_chat_id)
                    && record.entries.len() <= 150
                    && bridge_core::try_render_record_rich_html_with_display(
                        record,
                        &HashSet::new(),
                        prefix_opt,
                        display_opt,
                    )
                    .is_some();
                let mut inline_photos = Vec::new();
                let mut embedded_ids = HashSet::new();
                if allow_rich_previews {
                    let mut total_preview_bytes = 0usize;
                    for att in record
                        .attachments
                        .iter()
                        .filter(|a| a.kind == "image" || a.kind == "emoji")
                        .take(12)
                    {
                        if inline_photos.len() >= 6 || total_preview_bytes >= 12 * 1024 * 1024 {
                            break;
                        }
                        let raw_opt = if att.kind == "emoji" {
                            let cdn_res = if !att.cdn_url.is_empty()
                                && !att.cdn_key.is_empty()
                                && !att.cdn_url.starts_with("http://")
                                && !att.cdn_url.starts_with("https://")
                            {
                                self.wx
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
                                    .filter(|b| {
                                        !b.is_empty()
                                            && b.len() <= 5 * 1024 * 1024
                                            && wechat_pad::aes128::has_plain_image_magic(b)
                                    })
                            } else {
                                None
                            };
                            match cdn_res {
                                Some(b) => Some(b),
                                None => self
                                    .wx
                                    .download_emoji_candidates(
                                        self_wxid,
                                        &att.full_md5,
                                        &att.cdn_url,
                                        &att.encrypt_url,
                                        &att.cdn_key,
                                        &att.tp_url,
                                        &att.auth_key,
                                        &att.extern_url,
                                        &att.thumb_url,
                                    )
                                    .await
                                    .ok()
                                    .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024),
                            }
                        } else {
                            self.wx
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
                                .filter(|b| !b.is_empty() && b.len() <= 5 * 1024 * 1024)
                        };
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
                            inline_photos.push(InlinePhotoPayload {
                                id: att.id.clone(),
                                file_name: format!("img_{}.jpg", att.id),
                                data_b64: B64.encode(&jpeg),
                            });
                        }
                    }
                }
                let rich_html_opt = if allow_rich_previews {
                    bridge_core::try_render_record_rich_html_with_display(
                        record,
                        &embedded_ids,
                        prefix_opt,
                        display_opt,
                    )
                    .filter(|h| h.len() <= 32_000 && bridge_core::visible_utf16_len(h) <= 32_768)
                } else {
                    None
                };
                let rich_html = rich_html_opt.clone().unwrap_or_default();
                let compat_html = if matches!(template.trim(), "" | "#[identity]#[br]#[body]") {
                    bridge_core::render_record_compat_html_with_forwarder(record, &prefix)
                } else {
                    with_prefix(&bridge_core::render_record_compat_html_with_display(
                        record,
                        display_opt,
                    ))
                };
                let build_record_buttons = |hide_embedded: bool| -> Vec<Vec<OutboxButton>> {
                    let Some(row) = inbox_row_id else {
                        return Vec::new();
                    };
                    let candidates: Vec<(usize, &bridge_core::RecordAttachmentRef)> = record
                        .attachments
                        .iter()
                        .enumerate()
                        .filter(|(_, att)| !(hide_embedded && embedded_ids.contains(&att.id)))
                        .take(50)
                        .collect();
                    let mut totals: HashMap<&str, usize> = HashMap::new();
                    for (_, att) in &candidates {
                        *totals.entry(att.kind.as_str()).or_insert(0) += 1;
                    }
                    let mut seen: HashMap<&str, usize> = HashMap::new();
                    candidates
                        .into_iter()
                        .map(|(n, att)| {
                            let seq = {
                                let c = seen.entry(att.kind.as_str()).or_insert(0);
                                *c += 1;
                                *c
                            };
                            let many = totals.get(att.kind.as_str()).copied().unwrap_or(0) > 1;
                            let label = match att.kind.as_str() {
                                "image" => {
                                    if many {
                                        if en {
                                            format!("📥 Download Image {seq}")
                                        } else {
                                            format!("📥 下载图片 {seq}")
                                        }
                                    } else if en {
                                        "📥 Download Image".into()
                                    } else {
                                        "📥 下载图片".into()
                                    }
                                }
                                "emoji" => {
                                    if many {
                                        if en {
                                            format!("📥 Download Sticker {seq}")
                                        } else {
                                            format!("📥 下载表情 {seq}")
                                        }
                                    } else if en {
                                        "📥 Download Sticker".into()
                                    } else {
                                        "📥 下载表情".into()
                                    }
                                }
                                "video" => {
                                    if many {
                                        if en {
                                            format!("📥 Download Video {seq}")
                                        } else {
                                            format!("📥 下载视频 {seq}")
                                        }
                                    } else if en {
                                        "📥 Download Video".into()
                                    } else {
                                        "📥 下载视频".into()
                                    }
                                }
                                _ => {
                                    let short: String =
                                        att.file_name.trim().chars().take(24).collect();
                                    if !short.is_empty() {
                                        if en {
                                            format!("📥 Download File {short}")
                                        } else {
                                            format!("📥 下载文件 {short}")
                                        }
                                    } else if many {
                                        if en {
                                            format!("📥 Download File {seq}")
                                        } else {
                                            format!("📥 下载文件 {seq}")
                                        }
                                    } else if en {
                                        "📥 Download File".into()
                                    } else {
                                        "📥 下载文件".into()
                                    }
                                }
                            };
                            vec![OutboxButton {
                                text: label,
                                callback_data: Some(format!("record:{row}:{n}")),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]
                        })
                        .collect()
                };
                let mut nested_btns = Vec::new();
                if !record.nested_records.is_empty() {
                    let mut inter = self.interactions.lock().await;
                    for (idx, nr) in record.nested_records.iter().take(6).enumerate() {
                        let cb_data = if let Some(row_id) = inbox_row_id {
                            format!("chrn:row:{row_id}:{idx}")
                        } else {
                            let tok = inter.register_callback(PendingCallbackAction::NestedRecord {
                                title: nr.title.clone(),
                                raw_xml: nr.raw_xml.clone(),
                                conversation: msg.conversation_id.clone(),
                            });
                            format!("chrn:{tok}")
                        };
                        let short: String = nr.title.chars().take(22).collect();
                        nested_btns.push(vec![OutboxButton {
                            text: if en {
                                format!(
                                    "{}Expand chat history · {short}",
                                    telegram::bot_ui_prefix("📂 ")
                                )
                            } else {
                                format!(
                                    "{}展开聊天记录 · {short}",
                                    telegram::bot_ui_prefix("📂 ")
                                )
                            },
                            callback_data: Some(cb_data),
                            url: None,
                            copy_text: None,
                            style: Some("primary".into()),
                        }]);
                    }
                }
                let hide_embedded = self.cfg.rich_messages_enabled
                    && !rich_html.is_empty()
                    && !inline_photos.is_empty();
                let mut buttons = build_record_buttons(hide_embedded);
                let mut fallback_buttons = build_record_buttons(false);
                buttons.extend(nested_btns.iter().cloned());
                fallback_buttons.extend(nested_btns);
                TelegramDeliveryPayload::RichRecord {
                    buttons,
                    fallback_buttons,
                    rich_html,
                    compat_html,
                    inline_photos,
                }
            }
            MessageContent::Image {
                aes_key,
                cdn_url,
                hd_url,
                thumb_url,
                hd_length,
                tp_url,
                tp_mid_url,
                tp_thumb_url,
                tp_thumb_aes_key,
                tp_auth_key,
                length,
                ..
            } => {
                let mut downloaded: Result<Vec<u8>> = Err(anyhow::anyhow!("not downloaded yet"));
                // 1. WeCom / Enterprise `tp*` fallback chain: HD (when !compression) -> Mid -> Thumb (`v6` parity).
                if !tp_auth_key.is_empty() {
                    let mut tp_candidates: Vec<(&str, &str)> = Vec::new();
                    if !rt_cfg.compression && !tp_url.is_empty() {
                        tp_candidates.push((tp_url.as_str(), aes_key.as_str()));
                    }
                    if !tp_mid_url.is_empty() {
                        tp_candidates.push((tp_mid_url.as_str(), aes_key.as_str()));
                    }
                    if rt_cfg.compression && !tp_url.is_empty() {
                        tp_candidates.push((tp_url.as_str(), aes_key.as_str()));
                    }
                    if !tp_thumb_url.is_empty() {
                        let thumb_key = if !tp_thumb_aes_key.is_empty() {
                            tp_thumb_aes_key.as_str()
                        } else {
                            aes_key.as_str()
                        };
                        tp_candidates.push((tp_thumb_url.as_str(), thumb_key));
                    }
                    for (u, k) in tp_candidates {
                        if let Ok(b) = self.wx.download_tp_media(u, tp_auth_key, k, false).await
                            && !b.is_empty()
                        {
                            downloaded = Ok(b);
                            break;
                        }
                    }
                }
                // 2. Standard CDN fallback chain: HD (when !compression) -> Mid -> Thumb (`v6` parity).
                if downloaded.is_err() && !aes_key.is_empty() {
                    let mut cdn_candidates: Vec<&str> = Vec::new();
                    if !rt_cfg.compression && !hd_url.is_empty() {
                        cdn_candidates.push(hd_url.as_str());
                    }
                    if !cdn_url.is_empty() {
                        cdn_candidates.push(cdn_url.as_str());
                    }
                    if rt_cfg.compression && !hd_url.is_empty() {
                        cdn_candidates.push(hd_url.as_str());
                    }
                    if !thumb_url.is_empty() {
                        cdn_candidates.push(thumb_url.as_str());
                    }
                    for u in cdn_candidates {
                        if let Ok(b) = self.wx.cdn_download_image(self_wxid, aes_key, u).await
                            && !b.is_empty()
                        {
                            downloaded = Ok(b);
                            break;
                        }
                    }
                }
                // 3. Pad `/Tools/DownloadImg` fallback with matching length (HD vs mid).
                if downloaded.is_err() {
                    let dl_to = if !msg.is_room && !msg.is_self {
                        self_wxid
                    } else {
                        &msg.conversation_id
                    };
                    let want_hd = !rt_cfg.compression && *hd_length > 0 && *hd_length >= *length;
                    let dl_len = if want_hd { *hd_length } else { *length };
                    downloaded = self
                        .wx
                        .download_image(self_wxid, dl_to, msg.msg_id, dl_len)
                        .await;
                    if let Err(ref err) = downloaded
                        && err.to_string().contains("(-13)")
                        && let Ok(reauth) = self.wx.twice_auto_auth(self_wxid).await
                        && reauth.code == 0
                        && reauth.success
                    {
                        debug!(wxid = %self_wxid, "recovered -13 session via TwiceAutoAuth, retrying image download");
                        downloaded = self
                            .wx
                            .download_image(self_wxid, dl_to, msg.msg_id, dl_len)
                            .await;
                    }
                    if downloaded.is_err() && want_hd && *length > 0 && *length != dl_len {
                        downloaded = self
                            .wx
                            .download_image(self_wxid, dl_to, msg.msg_id, *length)
                            .await;
                    }
                    if downloaded.is_err() && dl_to != msg.conversation_id {
                        downloaded = self
                            .wx
                            .download_image(self_wxid, &msg.conversation_id, msg.msg_id, *length)
                            .await;
                    }
                    if downloaded.is_err() && dl_to != self_wxid {
                        downloaded = self
                            .wx
                            .download_image(self_wxid, self_wxid, msg.msg_id, *length)
                            .await;
                    }
                }
                if downloaded.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                    downloaded = self
                        .wx
                        .cdn_download_media(self_wxid, 2, aes_key, cdn_url, *length, "")
                        .await;
                }
                match downloaded {
                    Ok(bytes) if !bytes.is_empty() => {
                        self.attach_media_to_inbox(inbox_row_id, &bytes).await;
                        let (data_b64, spool_id) = encode_or_spool_outbox_media(&bytes).await;
                        TelegramDeliveryPayload::Photo {
                            caption_html: (!prefix.is_empty()).then_some(prefix),
                            file_name: format!("{}.jpg", msg.new_msg_id),
                            data_b64,
                            spool_id,
                            buttons: Vec::new(),
                        }
                    }
                    Err(err) => {
                        warn!(%err, msg_id = msg.msg_id, len = *length, "failed to download WeChat image");
                        let cb_key = if let Some(row_id) = inbox_row_id {
                            format!("wmr:row:{row_id}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::MediaRetry {
                                    conversation: msg.conversation_id.clone(),
                                    kind: "image".into(),
                                    raw_msg_id: msg.msg_id,
                                    raw_xml: msg.raw_content.clone(),
                                    prefix_html: prefix.clone(),
                                },
                            );
                            format!("wmr:{tok}")
                        };
                        placeholder_document_payload(
                            format!("{}.jpg", msg.new_msg_id),
                            with_prefix(if en {
                                "[Image]\nDownload failed. Tap the button below to retry."
                            } else {
                                "[图片]\n下载失败，可点击下方按钮重试。"
                            }),
                            vec![vec![OutboxButton {
                                text: if en { "🔄 Retry Download" } else { "🔄 重试下载" }.into(),
                                callback_data: Some(cb_key),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]],
                        )
                    }
                    Ok(_) => TelegramDeliveryPayload::HtmlText {
                        html: with_prefix(if en { "[Image]" } else { "[图片]" }),
                        buttons: Vec::new(),
                        enable_link_preview: false,
                        raw_wechat_content: false,
                    },
                }
            }
            MessageContent::Voice {
                duration_ms,
                buf_id,
                length,
                ..
            } => {
                // Register manual `🎙 微信语音转文字` inline button (v6 WechatVoiceButton parity).
                // When `auto_transcript` is enabled, we also kick off async transcription right after
                // voice delivery so audio arrives immediately without a 20s stall!
                let mut voice_buttons = Vec::new();
                if !msg.new_msg_id.is_empty() && msg.new_msg_id.parse::<i64>().is_ok_and(|v| v > 0)
                {
                    let cb_data = if let Some(row_id) = inbox_row_id {
                        // Deterministic DB row ID survives bridge restarts (`v6` parity).
                        format!("wvt:{row_id}")
                    } else {
                        let tok = self.interactions.lock().await.register_callback(
                            PendingCallbackAction::VoiceTranscript {
                                talker: msg.conversation_id.clone(),
                                new_msg_id: msg.new_msg_id.clone(),
                                inbox_row_id,
                            },
                        );
                        format!("wvt:{tok}")
                    };
                    voice_buttons.push(vec![OutboxButton {
                        text: if en {
                            "🎙 WeChat Voice to Text"
                        } else {
                            "🎙 微信语音转文字"
                        }
                        .into(),
                        callback_data: Some(cb_data),
                        url: None,
                        copy_text: None,
                        style: Some("primary".into()),
                    }]);
                }
                let auto_talker = (rt_cfg.auto_transcript && !msg.new_msg_id.is_empty())
                    .then(|| msg.conversation_id.clone());
                let voice_from = if !msg.sender_id.is_empty() {
                    msg.sender_id.as_str()
                } else {
                    msg.conversation_id.as_str()
                };
                let mut dl_res = self
                    .wx
                    .download_voice(self_wxid, voice_from, msg.msg_id, buf_id, *length)
                    .await;
                if !matches!(&dl_res, Ok(b) if !b.is_empty()) && voice_from != msg.conversation_id {
                    dl_res = self
                        .wx
                        .download_voice(self_wxid, &msg.conversation_id, msg.msg_id, buf_id, *length)
                        .await;
                }
                match dl_res {
                    Ok(raw_voice) if !raw_voice.is_empty() => {
                        match self.media.wechat_voice_to_ogg(&raw_voice).await {
                            Ok(ogg) => {
                                self.attach_media_to_inbox(inbox_row_id, &ogg).await;
                                TelegramDeliveryPayload::Voice {
                                    caption_html: (!prefix.is_empty()).then_some(prefix),
                                    file_name: format!("{}.ogg", msg.new_msg_id),
                                    duration_sec: Some((*duration_ms / 1000).max(1)),
                                    data_b64: B64.encode(&ogg),
                                    buttons: voice_buttons,
                                    auto_transcript_talker: auto_talker,
                                    auto_transcript_inbox_id: inbox_row_id,
                                }
                            }
                            Err(err) => {
                                warn!(%err, "failed to transcode WeChat voice to OGG");
                                let retry_cb = if let Some(row_id) = inbox_row_id {
                                    format!("wmr:row:{row_id}")
                                } else {
                                    let tok = self.interactions.lock().await.register_callback(
                                        PendingCallbackAction::MediaRetry {
                                            conversation: msg.conversation_id.clone(),
                                            kind: "voice".into(),
                                            raw_msg_id: msg.msg_id,
                                            raw_xml: msg.raw_content.clone(),
                                            prefix_html: prefix.clone(),
                                        },
                                    );
                                    format!("wmr:{tok}")
                                };
                                let mut btns = voice_buttons;
                                btns.push(vec![OutboxButton {
                                    text: if en { "🔄 Retry Download" } else { "🔄 重试下载" }
                                        .into(),
                                    callback_data: Some(retry_cb),
                                    url: None,
                                    copy_text: None,
                                    style: Some("primary".into()),
                                }]);
                                let dur = (*duration_ms / 1000).max(1);
                                placeholder_document_payload(
                                    format!("{}.ogg", msg.new_msg_id),
                                    with_prefix(&if en {
                                        format!(
                                            "[Voice] {dur}\"\nDownload failed. Tap the button below to retry."
                                        )
                                    } else {
                                        format!(
                                            "[语音] {dur}\"\n下载失败，可点击下方按钮重试。"
                                        )
                                    }),
                                    btns,
                                )
                            }
                        }
                    }
                    _ => {
                        let retry_cb = if let Some(row_id) = inbox_row_id {
                            format!("wmr:row:{row_id}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::MediaRetry {
                                    conversation: msg.conversation_id.clone(),
                                    kind: "voice".into(),
                                    raw_msg_id: msg.msg_id,
                                    raw_xml: msg.raw_content.clone(),
                                    prefix_html: prefix.clone(),
                                },
                            );
                            format!("wmr:{tok}")
                        };
                        let mut btns = voice_buttons;
                        btns.push(vec![OutboxButton {
                            text: if en { "🔄 Retry Download" } else { "🔄 重试下载" }.into(),
                            callback_data: Some(retry_cb),
                            url: None,
                            copy_text: None,
                            style: Some("primary".into()),
                        }]);
                        let dur = (*duration_ms / 1000).max(1);
                        placeholder_document_payload(
                            format!("{}.ogg", msg.new_msg_id),
                            with_prefix(&if en {
                                format!(
                                    "[Voice] {dur}\"\nDownload failed. Tap the button below to retry."
                                )
                            } else {
                                format!("[语音] {dur}\"\n下载失败，可点击下方按钮重试。")
                            }),
                            btns,
                        )
                    }
                }
            }
            MessageContent::Video {
                duration_sec,
                length,
                width,
                height,
                thumb_b64,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                ..
            } => {
                let mut downloaded: Result<Vec<u8>> = Err(anyhow::anyhow!("not downloaded yet"));
                if !tp_url.is_empty() && !tp_auth_key.is_empty() {
                    downloaded = self
                        .wx
                        .download_tp_media(tp_url, tp_auth_key, aes_key, false)
                        .await;
                }
                if downloaded.is_err() {
                    let dl_to = if !msg.is_room && !msg.is_self {
                        self_wxid
                    } else {
                        &msg.conversation_id
                    };
                    downloaded = self
                        .wx
                        .download_video(self_wxid, dl_to, msg.msg_id, *length)
                        .await;
                    if downloaded.is_err() && dl_to != msg.conversation_id {
                        downloaded = self
                            .wx
                            .download_video(self_wxid, &msg.conversation_id, msg.msg_id, *length)
                            .await;
                    }
                }
                if downloaded.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                    downloaded = self
                        .wx
                        .cdn_download_media(self_wxid, 4, aes_key, cdn_url, *length, "")
                        .await;
                }
                match downloaded {
                    Ok(bytes) if !bytes.is_empty() => {
                        self.attach_media_to_inbox(inbox_row_id, &bytes).await;
                        let (probed_w, probed_h, probed_dur) =
                            match self.media.probe_video_info(&bytes).await {
                                Some((w, h, d)) => (Some(w), Some(h), d),
                                None => (None, None, None),
                            };
                        // Prefer WeChat XML `cdnthumbwidth`/`cdnthumbheight` over raw container dims for rotated portrait videos (`v6` parity).
                        let final_w = (*width > 0).then_some(*width).or(probed_w);
                        let final_h = (*height > 0).then_some(*height).or(probed_h);
                        let final_dur = (*duration_sec > 0)
                            .then_some(*duration_sec)
                            .or(probed_dur);
                        let raw_thumb = (!thumb_b64.is_empty())
                            .then(|| B64.decode(thumb_b64).ok())
                            .flatten()
                            .filter(|b| !b.is_empty());
                        // Prefer WeChat inline thumb (`v6:VideoCover.ts`) before spawning ffmpeg.
                        let cover_jpeg = match raw_thumb
                            .as_deref()
                            .and_then(bridge_media::prepare_video_cover_jpeg)
                        {
                            Some(hd) => Some(hd),
                            None => self
                                .media
                                .extract_video_cover_jpeg(&bytes)
                                .await
                                .ok()
                                .or_else(|| raw_thumb.clone()),
                        };
                        let thumb_jpeg = cover_jpeg
                            .as_deref()
                            .or(raw_thumb.as_deref())
                            .and_then(bridge_media::prepare_video_thumb_jpeg);
                        if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                            && self.bot_mtproto.is_some()
                            && let Ok(sid) = Ok::<String, anyhow::Error>(uuid::Uuid::new_v4().to_string())
                            && let Ok(path) = spool_path(&sid)
                            && tokio::fs::create_dir_all(path.parent().unwrap()).await.is_ok()
                            && tokio::fs::write(&path, &bytes).await.is_ok()
                        {
                            TelegramDeliveryPayload::SpoolVideo {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{}.mp4", msg.new_msg_id),
                                spool_id: sid,
                                duration_sec: final_dur,
                                width: final_w,
                                height: final_h,
                                thumb_b64: thumb_jpeg.or(cover_jpeg).map(|t| B64.encode(t)),
                            }
                        } else {
                            let (data_b64, spool_id) = encode_or_spool_outbox_media(&bytes).await;
                            TelegramDeliveryPayload::Video {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{}.mp4", msg.new_msg_id),
                                duration_sec: final_dur,
                                width: final_w,
                                height: final_h,
                                thumb_b64: thumb_jpeg.map(|t| B64.encode(t)),
                                cover_b64: cover_jpeg.map(|c| B64.encode(c)),
                                data_b64,
                                spool_id,
                            }
                        }
                    }
                    _ => {
                        let cb_key = if let Some(row_id) = inbox_row_id {
                            format!("wmr:row:{row_id}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::MediaRetry {
                                    conversation: msg.conversation_id.clone(),
                                    kind: "video".into(),
                                    raw_msg_id: msg.msg_id,
                                    raw_xml: msg.raw_content.clone(),
                                    prefix_html: prefix.clone(),
                                },
                            );
                            format!("wmr:{tok}")
                        };
                        let retry_buttons = vec![vec![OutboxButton {
                            text: if en { "🔄 Retry Download" } else { "🔄 重试下载" }.into(),
                            callback_data: Some(cb_key),
                            url: None,
                            copy_text: None,
                            style: Some("primary".into()),
                        }]];
                        let retry_caption = with_prefix(&if en {
                            format!(
                                "[Video] {duration_sec}s\nDownload failed. Tap the button below to retry."
                            )
                        } else {
                            format!("[视频] {duration_sec}s\n下载失败，可点击下方按钮重试。")
                        });
                        let raw_thumb = (!thumb_b64.is_empty())
                            .then(|| B64.decode(thumb_b64).ok())
                            .flatten()
                            .filter(|b| !b.is_empty());
                        if let Some(tb) = raw_thumb {
                            let (data_b64, spool_id) = encode_or_spool_outbox_media(&tb).await;
                            TelegramDeliveryPayload::Photo {
                                caption_html: Some(retry_caption),
                                file_name: format!("{}.jpg", msg.new_msg_id),
                                data_b64,
                                spool_id,
                                buttons: retry_buttons,
                            }
                        } else {
                            placeholder_document_payload(
                                format!("{}.mp4", msg.new_msg_id),
                                retry_caption,
                                retry_buttons,
                            )
                        }
                    }
                }
            }
            MessageContent::File {
                title,
                attach_id,
                total_len,
                aes_key,
                cdn_url,
                tp_url,
                tp_auth_key,
                ..
            } => {
                let display_title = if title.trim().is_empty() {
                    if en { "Untitled file" } else { "未命名文件" }
                } else {
                    title.trim()
                };
                let auto_small_enabled = bridge_webui::v6_setting(
                    self.store.as_ref(),
                    "AUTO_DOWNLOAD_SMALL_FILE",
                )
                .await
                .ok()
                .flatten()
                .map(|v| {
                    let t = v.trim();
                    !t.eq_ignore_ascii_case("false") && t != "0"
                })
                .unwrap_or(true);
                let auto_small_max_bytes = bridge_webui::v6_setting(
                    self.store.as_ref(),
                    "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB",
                )
                .await
                .ok()
                .flatten()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(35)
                .clamp(1, 45)
                .saturating_mul(1024 * 1024);

                let size_str = format_byte_size(*total_len);
                let size_label = if en { "Size: " } else { "大小：" };
                let tok_val = if let Some(row_id) = inbox_row_id {
                    format!("row:{row_id}")
                } else {
                    self.interactions.lock().await.register_callback(
                        PendingCallbackAction::FileDownload {
                            conversation: msg.conversation_id.clone(),
                            raw_msg_id: msg.msg_id,
                            new_msg_id: msg.new_msg_id.clone(),
                            title: display_title.to_string(),
                            attach_id: attach_id.clone(),
                            total_len: *total_len,
                            aes_key: aes_key.clone(),
                            cdn_url: cdn_url.clone(),
                            tp_url: tp_url.clone(),
                            tp_auth_key: tp_auth_key.clone(),
                            xml: msg.raw_content.clone(),
                            prefix_html: prefix.clone(),
                        },
                    )
                };

                if auto_small_enabled && *total_len > 0 && *total_len <= auto_small_max_bytes {
                    let card_header = format!(
                        "{}<b>{}</b>\n{size_label}<code>{}</code>\n",
                        telegram::bot_ui_prefix("📄 "),
                        escape_html(display_title),
                        escape_html(&size_str),
                    );
                    let stage_label = if en {
                        "Downloading from WeChat..."
                    } else {
                        "正在从微信下载…"
                    };
                    let progress_body = crate::transfer_progress::build_transfer_progress_html(
                        Some(&card_header),
                        stage_label,
                        Some(0),
                        0,
                        Some(*total_len),
                        None,
                    );
                    placeholder_document_payload_with_auto_download(
                        display_title,
                        with_prefix(&progress_body),
                        vec![vec![OutboxButton {
                            text: if en {
                                "⏳ Downloading 0%"
                            } else {
                                "⏳ 下载中 0%"
                            }
                            .into(),
                            callback_data: Some("noop".into()),
                            url: None,
                            copy_text: None,
                            style: None,
                        }]],
                        Some(tok_val),
                    )
                } else {
                    let cb_key = format!("wfd:{tok_val}");
                    let card_body = format!(
                        "{}<b>{}</b>\n{size_label}<code>{}</code>",
                        telegram::bot_ui_prefix("📄 "),
                        escape_html(display_title),
                        escape_html(&size_str)
                    );
                    placeholder_document_payload(
                        display_title,
                        with_prefix(&card_body),
                        vec![vec![OutboxButton {
                            text: if en {
                                "📥 Download File"
                            } else {
                                "📥 下载文件"
                            }
                            .into(),
                            callback_data: Some(cb_key),
                            url: None,
                            copy_text: None,
                            style: Some("primary".into()),
                        }]],
                    )
                }
            }
            MessageContent::Sticker {
                md5,
                cdn_url,
                encrypt_url,
                aes_key,
                width,
                height,
                xml,
                tp_url,
                tp_auth_key,
                extern_url,
                thumb_url,
            } => {
                match self
                    .wx
                    .download_emoji_candidates(
                        self_wxid,
                        md5,
                        cdn_url,
                        encrypt_url,
                        aes_key,
                        tp_url,
                        tp_auth_key,
                        extern_url,
                        thumb_url,
                    )
                    .await
                {
                    Ok(bytes) if !bytes.is_empty() => {
                        if let Some(att_id) =
                            self.attach_media_to_inbox(inbox_row_id, &bytes).await
                        {
                            let xml_len = bridge_core::parse_sticker_xml(xml)
                                .map(|p| p.len)
                                .unwrap_or(0);
                            let _ = bridge_webui::record_cached_sticker(
                                self.store.as_ref(),
                                bridge_webui::StickerRecordParams {
                                    md5,
                                    total_len: if xml_len > 0 { xml_len } else { bytes.len() },
                                    attachment_id: &att_id,
                                    bytes: &bytes,
                                    width: *width,
                                    height: *height,
                                    label: None,
                                    favorite: None,
                                    source: "wechat",
                                    wechat_md5_verified: !md5.trim().is_empty(),
                                },
                            )
                            .await;
                        }
                        let stem = if md5.is_empty() { &msg.new_msg_id } else { md5 };
                        let is_gif = bytes.starts_with(b"GIF8");
                        let is_webp = bytes.len() >= 12
                            && &bytes[0..4] == b"RIFF"
                            && &bytes[8..12] == b"WEBP";
                        // Match v6 (`TelegramMedia.ts`): proven static stickers (PNG, JPEG,
                        // single-frame GIF, static WebP) render as white-background PNG Photos;
                        // animated GIF/WebP render via sendAnimation so group sender headers
                        // appear cleanly above them (`show_caption_above_media`).
                        if let Some(static_png) = prepare_static_sticker_png(&bytes) {
                            let (data_b64, spool_id) =
                                encode_or_spool_outbox_media(&static_png).await;
                            TelegramDeliveryPayload::Photo {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{stem}.png"),
                                data_b64,
                                spool_id,
                                buttons: Vec::new(),
                            }
                        } else if is_gif {
                            let (data_b64, spool_id) = encode_or_spool_outbox_media(&bytes).await;
                            TelegramDeliveryPayload::Animation {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{stem}.gif"),
                                data_b64,
                                spool_id,
                            }
                        } else if is_webp {
                            if let Ok(gif) = self.media.animated_webp_to_gif(&bytes).await
                                && !gif.is_empty()
                            {
                                let (data_b64, spool_id) = encode_or_spool_outbox_media(&gif).await;
                                TelegramDeliveryPayload::Animation {
                                    caption_html: (!prefix.is_empty()).then_some(prefix),
                                    file_name: format!("{stem}.gif"),
                                    data_b64,
                                    spool_id,
                                }
                            } else {
                                TelegramDeliveryPayload::Sticker {
                                    file_name: format!("{stem}.webp"),
                                    data_b64: B64.encode(&bytes),
                                }
                            }
                        } else {
                            let ext = if bytes.starts_with(b"\x89PNG") {
                                "png"
                            } else {
                                "jpg"
                            };
                            let (data_b64, spool_id) = encode_or_spool_outbox_media(&bytes).await;
                            TelegramDeliveryPayload::Photo {
                                caption_html: (!prefix.is_empty()).then_some(prefix),
                                file_name: format!("{stem}.{ext}"),
                                data_b64,
                                spool_id,
                                buttons: Vec::new(),
                            }
                        }
                    }
                    _ => {
                        let cb_key = if let Some(row_id) = inbox_row_id {
                            format!("wmr:row:{row_id}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::MediaRetry {
                                    conversation: msg.conversation_id.clone(),
                                    kind: "emoji".into(),
                                    raw_msg_id: msg.msg_id,
                                    raw_xml: msg.raw_content.clone(),
                                    prefix_html: prefix.clone(),
                                },
                            );
                            format!("wmr:{tok}")
                        };
                        placeholder_document_payload(
                            format!("{}.png", msg.new_msg_id),
                            with_prefix(if en {
                                "[Sticker]\nDownload failed. Tap the button below to retry."
                            } else {
                                "[表情]\n下载失败，可点击下方按钮重试。"
                            }),
                            vec![vec![OutboxButton {
                                text: if en { "🔄 Retry Download" } else { "🔄 重试下载" }.into(),
                                callback_data: Some(cb_key),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]],
                        )
                    }
                }
            }
            MessageContent::Location {
                wgs84_lat,
                wgs84_lon,
                poi_name,
                label,
                ..
            } => {
                let poi = poi_name.trim();
                let addr = label.trim();
                let coords = format!("{wgs84_lat:.6}, {wgs84_lon:.6}");
                let (title, address) = if poi.is_empty() && addr.is_empty() {
                    // Empty POI & address -> deliver via native sendLocation (`v6` parity).
                    (String::new(), String::new())
                } else {
                    let base_title = if !poi.is_empty() { poi } else { addr };
                    // Match v6: strip HTML tags from formatted sender prefix for Venue card title.
                    let plain_prefix = strip_html_for_plain(&prefix);
                    let venue_sender = if !plain_prefix.is_empty() {
                        plain_prefix
                    } else {
                        sender_display.trim().to_string()
                    };
                    let title = if msg.is_room && has_sender_prefix && !venue_sender.is_empty() {
                        format!("{venue_sender} · {base_title}")
                    } else {
                        base_title.to_string()
                    };
                    let address = if !addr.is_empty() {
                        addr.to_string()
                    } else {
                        coords.clone()
                    };
                    (title, address)
                };
                let mut row = Vec::new();
                if !poi.is_empty() {
                    row.push(OutboxButton {
                        text: if en { "📋 Copy Name" } else { "📋 复制地名" }.into(),
                        callback_data: None,
                        url: None,
                        copy_text: Some(clip_utf8(poi, 256)),
                        style: None,
                    });
                }
                if !addr.is_empty() && addr != poi {
                    row.push(OutboxButton {
                        text: if en { "📋 Copy Address" } else { "📋 复制地址" }.into(),
                        callback_data: None,
                        url: None,
                        copy_text: Some(clip_utf8(addr, 256)),
                        style: None,
                    });
                }
                if row.is_empty() {
                    row.push(OutboxButton {
                        text: if en { "📋 Copy Coordinates" } else { "📋 复制坐标" }.into(),
                        callback_data: None,
                        url: None,
                        copy_text: Some(clip_utf8(&coords, 256)),
                        style: None,
                    });
                }
                TelegramDeliveryPayload::Venue {
                    latitude: *wgs84_lat,
                    longitude: *wgs84_lon,
                    title,
                    address,
                    buttons: vec![row],
                }
            }
            MessageContent::Link {
                title,
                description,
                url,
                cover_url,
            } => {
                // Match `v6:src/webui/articles.ts:articleText`; for WeChat articles (`mp.weixin.qq.com`),
                // proactively resolve a Telegraph Instant View link so Telegram shows a native preview.
                let desc = if description.trim().is_empty() {
                    String::new()
                } else {
                    format!("\n<blockquote>{}</blockquote>", escape_html(description.trim()))
                };
                if crate::channels::telegraph::is_wechat_article_url(url) {
                    let article_item = bridge_core::OfficialArticleItem {
                        title: title.clone(),
                        digest: description.clone(),
                        url: url.clone(),
                        cover_url: cover_url.clone(),
                    };
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(12),
                        self.resolve_article_telegraph_preview(&article_item, &sender_display),
                    )
                    .await
                    {
                        Ok(Ok(page)) => {
                            let label = if !title.trim().is_empty() {
                                title.trim()
                            } else if !page.title.trim().is_empty() {
                                page.title.trim()
                            } else {
                                url.trim()
                            };
                            TelegramDeliveryPayload::HtmlText {
                                html: with_prefix(&format!(
                                    "<a href=\"{}\">{}</a>{desc}",
                                    escape_html(&page.url),
                                    escape_html(label)
                                )),
                                buttons: vec![vec![OutboxButton {
                                    text: if en {
                                        "🔗 Open WeChat Original"
                                    } else {
                                        "🔗 打开微信原文"
                                    }
                                    .into(),
                                    callback_data: None,
                                    url: Some(url.trim().to_string()),
                                    copy_text: None,
                                    style: None,
                                }]],
                                enable_link_preview: true,
                                raw_wechat_content: true,
                            }
                        }
                        other => {
                            match other {
                                Ok(Err(err)) => {
                                    warn!(%err, "failed to auto-publish Telegraph preview for link article; falling back to button");
                                }
                                Err(_) => {
                                    warn!("timed out auto-publishing Telegraph preview for link article; falling back to button");
                                }
                                Ok(Ok(_)) => {}
                            }
                            let label = if title.trim().is_empty() {
                                url.as_str()
                            } else {
                                title.as_str()
                            };
                            let title_html = format!(
                                "<a href=\"{}\">{}</a>",
                                escape_html(url.trim()),
                                escape_html(label)
                            );
                            let cb_data = if let Some(row_id) = inbox_row_id {
                                format!("wap:{row_id}:0")
                            } else {
                                let tok = self.interactions.lock().await.register_callback(
                                    PendingCallbackAction::ArticlePreview {
                                        conversation: msg.conversation_id.clone(),
                                        url: url.trim().to_string(),
                                        title: title.clone(),
                                        digest: description.clone(),
                                        cover_url: cover_url.clone(),
                                        fallback_author: sender_display.clone(),
                                    },
                                );
                                format!("wap:tok:{tok}")
                            };
                            TelegramDeliveryPayload::HtmlText {
                                html: with_prefix(&format!("{title_html}{desc}")),
                                buttons: vec![vec![
                                    OutboxButton {
                                        text: if en { "⚡ Instant View" } else { "⚡ 即时预览" }
                                            .into(),
                                        callback_data: Some(cb_data),
                                        url: None,
                                        copy_text: None,
                                        style: Some("primary".into()),
                                    },
                                    OutboxButton {
                                        text: if en { "🔗 WeChat Original" } else { "🔗 微信原文" }
                                            .into(),
                                        callback_data: None,
                                        url: Some(url.trim().to_string()),
                                        copy_text: None,
                                        style: None,
                                    },
                                ]],
                                enable_link_preview: true,
                                raw_wechat_content: true,
                            }
                        }
                    }
                } else {
                    let label = if title.trim().is_empty() {
                        url.as_str()
                    } else {
                        title.as_str()
                    };
                    let title_html = if starts_with_http_url(url) {
                        format!(
                            "<a href=\"{}\">{}</a>",
                            escape_html(url.trim()),
                            escape_html(label)
                        )
                    } else {
                        escape_html(label)
                    };
                    TelegramDeliveryPayload::HtmlText {
                        html: with_prefix(&format!("{title_html}{desc}")),
                        buttons: Vec::new(),
                        enable_link_preview: true,
                        raw_wechat_content: true,
                    }
                }
            }
            MessageContent::OfficialArticles { articles } => {
                let shown: Vec<&bridge_core::OfficialArticleItem> = articles.iter().take(20).collect();
                // Single WeChat article push: directly render a native Telegram Instant View
                // preview via Telegraph, falling back cleanly to the rich card + retry button.
                let single_instant_view = if shown.len() == 1
                    && crate::channels::telegraph::is_wechat_article_url(&shown[0].url)
                {
                    let article = shown[0];
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(12),
                        self.resolve_article_telegraph_preview(article, &sender_display),
                    )
                    .await
                    {
                        Ok(Ok(page)) => {
                            let label = if !article.title.trim().is_empty() {
                                article.title.trim()
                            } else if !page.title.trim().is_empty() {
                                page.title.trim()
                            } else {
                                article.url.trim()
                            };
                            let desc = if article.digest.trim().is_empty() {
                                String::new()
                            } else {
                                format!(
                                    "\n<blockquote>{}</blockquote>",
                                    escape_html(article.digest.trim())
                                )
                            };
                            Some(TelegramDeliveryPayload::HtmlText {
                                html: with_prefix(&format!(
                                    "<a href=\"{}\">{}</a>{desc}",
                                    escape_html(&page.url),
                                    escape_html(label)
                                )),
                                buttons: vec![vec![OutboxButton {
                                    text: if en {
                                        "🔗 Open WeChat Original"
                                    } else {
                                        "🔗 打开微信原文"
                                    }
                                    .into(),
                                    callback_data: None,
                                    url: Some(article.url.trim().to_string()),
                                    copy_text: None,
                                    style: None,
                                }]],
                                enable_link_preview: true,
                                raw_wechat_content: true,
                            })
                        }
                        Ok(Err(err)) => {
                            warn!(%err, "failed to auto-publish Telegraph preview for official article; falling back to card");
                            None
                        }
                        Err(_) => {
                            warn!("timed out auto-publishing Telegraph preview for official article; falling back to card");
                            None
                        }
                    }
                } else {
                    None
                };

                if let Some(payload) = single_instant_view {
                    payload
                } else {
                    let previewable: Vec<(usize, &bridge_core::OfficialArticleItem)> = shown
                        .iter()
                        .enumerate()
                        .filter(|(_, a)| crate::channels::telegraph::is_wechat_article_url(&a.url))
                        .take(8)
                        .map(|(idx, a)| (idx, *a))
                        .collect();
                    let mut article_buttons: Vec<Vec<OutboxButton>> = Vec::new();
                    if shown.len() == 1
                        && let Some((orig_idx, article)) = previewable.first()
                    {
                        let cb_data = if let Some(row_id) = inbox_row_id {
                            format!("wap:{row_id}:{orig_idx}")
                        } else {
                            let tok = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::ArticlePreview {
                                    conversation: msg.conversation_id.clone(),
                                    url: article.url.trim().to_string(),
                                    title: article.title.clone(),
                                    digest: article.digest.clone(),
                                    cover_url: article.cover_url.clone(),
                                    fallback_author: sender_display.clone(),
                                },
                            );
                            format!("wap:tok:{tok}")
                        };
                        article_buttons.push(vec![
                            OutboxButton {
                                text: if en { "⚡ Instant View" } else { "⚡ 即时预览" }.into(),
                                callback_data: Some(cb_data),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            },
                            OutboxButton {
                                text: if en { "🔗 WeChat Original" } else { "🔗 微信原文" }.into(),
                                callback_data: None,
                                url: Some(article.url.trim().to_string()),
                                copy_text: None,
                                style: None,
                            },
                        ]);
                    } else if !previewable.is_empty() {
                        let max_title_chars = if previewable.len() <= 3 { 18 } else { 10 };
                        let mut flat: Vec<OutboxButton> = Vec::with_capacity(previewable.len());
                        for (pos, (orig_idx, article)) in previewable.iter().enumerate() {
                            let cb_data = if let Some(row_id) = inbox_row_id {
                                format!("wap:{row_id}:{orig_idx}")
                            } else {
                                let tok = self.interactions.lock().await.register_callback(
                                    PendingCallbackAction::ArticlePreview {
                                        conversation: msg.conversation_id.clone(),
                                        url: article.url.trim().to_string(),
                                        title: article.title.clone(),
                                        digest: article.digest.clone(),
                                        cover_url: article.cover_url.clone(),
                                        fallback_author: sender_display.clone(),
                                    },
                                );
                                format!("wap:tok:{tok}")
                            };
                            let cleaned: String = article
                                .title
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ");
                            let short_title = if cleaned.is_empty() {
                                if en {
                                    format!("Article #{}", orig_idx + 1)
                                } else {
                                    format!("第 {} 篇", orig_idx + 1)
                                }
                            } else {
                                let mut chars = cleaned.chars();
                                let head: String = chars.by_ref().take(max_title_chars).collect();
                                if chars.next().is_some() {
                                    format!("{head}…")
                                } else {
                                    head
                                }
                            };
                            flat.push(OutboxButton {
                                text: format!("⚡ {}. {}", orig_idx + 1, short_title),
                                callback_data: Some(cb_data),
                                url: None,
                                copy_text: None,
                                style: (pos == 0).then(|| "primary".into()),
                            });
                        }
                        if flat.len() <= 3 {
                            for b in flat {
                                article_buttons.push(vec![b]);
                            }
                        } else {
                            for chunk in flat.chunks(2) {
                                article_buttons.push(chunk.to_vec());
                            }
                        }
                    }

                    let compat_blocks: Vec<String> = shown
                        .iter()
                        .map(|a| {
                            let label = if a.title.trim().is_empty() {
                                a.url.as_str()
                            } else {
                                a.title.as_str()
                            };
                            let head = if starts_with_http_url(&a.url) {
                                format!(
                                    "<a href=\"{}\">{}</a>",
                                    escape_html(a.url.trim()),
                                    escape_html(label)
                                )
                            } else {
                                escape_html(label)
                            };
                            if a.digest.trim().is_empty() {
                                head
                            } else {
                                format!(
                                    "{head}\n<blockquote>{}</blockquote>",
                                    escape_html(a.digest.trim())
                                )
                            }
                        })
                        .collect();
                    let compat_html = with_prefix(&compat_blocks.join("\n\n"));
                    let mut rich_blocks: Vec<serde_json::Value> = Vec::new();
                    let mut inline_photos = Vec::new();
                    if self.cfg.rich_messages_enabled
                        && !self.compatible_display(binding.tg_chat_id).await
                        && !self.tg.is_rich_rejected(binding.tg_chat_id)
                    {
                        let mut pending = tokio::task::JoinSet::new();
                        for (idx, article) in shown.iter().take(10).enumerate() {
                            let url = article.cover_url.clone();
                            pending
                                .spawn(async move { (idx, crate::channels::article_cover(&url).await) });
                        }
                        while let Some(result) = pending.join_next().await {
                            let Ok((idx, Some(bytes))) = result else {
                                continue;
                            };
                            inline_photos.push(InlinePhotoPayload {
                                id: format!("article_cover_{idx}"),
                                file_name: format!("article-{idx}.jpg"),
                                data_b64: B64.encode(bytes),
                            });
                        }
                        let has_photo = |idx: usize| {
                            let expected = format!("article_cover_{idx}");
                            inline_photos.iter().any(|p| p.id == expected)
                        };
                        // Exact `origin/v6:src/util/TelegramArticleMessage.ts` Bot API 10.1+ Rich JSON schema:
                        // `RichText = string | { type: "url", text, url } | RichText[]`
                        // `Photo = { type: "photo", photo: { type: "photo", media: "attach://article_cover_N" }, caption: { text: RichText } }`
                        // `Collage = { type: "collage", blocks: Photo[] }`
                        let build_title_node =
                            |article: &bridge_core::OfficialArticleItem| -> serde_json::Value {
                                let label = if article.title.trim().is_empty() {
                                    article.url.as_str()
                                } else {
                                    article.title.as_str()
                                };
                                if starts_with_http_url(&article.url) {
                                    serde_json::json!({
                                        "type": "url",
                                        "text": label,
                                        "url": article.url.trim()
                                    })
                                } else {
                                    serde_json::json!(label)
                                }
                            };
                        let build_photo_block = |idx: usize| -> serde_json::Value {
                            let article = shown[idx];
                            let title_node = build_title_node(article);
                            let caption_text = if article.digest.trim().is_empty() {
                                title_node
                            } else {
                                serde_json::json!([title_node, "\n", article.digest.trim()])
                            };
                            serde_json::json!({
                                "type": "photo",
                                "photo": {
                                    "type": "photo",
                                    "media": format!("attach://article_cover_{idx}")
                                },
                                "caption": {
                                    "text": caption_text
                                }
                            })
                        };
                        if !inline_photos.is_empty() {
                            if !prefix.is_empty() {
                                let plain_prefix = strip_html_for_plain(&prefix);
                                let label_src = if !plain_prefix.is_empty() {
                                    plain_prefix
                                } else {
                                    sender_display.trim().to_string()
                                };
                                if !label_src.is_empty() {
                                    let clipped_sender: String =
                                        label_src.chars().take(200).collect();
                                    rich_blocks.push(serde_json::json!({
                                        "type": "paragraph",
                                        "text": clipped_sender
                                    }));
                                }
                            }
                            let mut collage: Vec<serde_json::Value> = Vec::new();
                            let flush_collage =
                                |blocks: &mut Vec<serde_json::Value>,
                                 col: &mut Vec<serde_json::Value>| {
                                    if col.len() == 1 {
                                        blocks.push(col.remove(0));
                                    } else if !col.is_empty() {
                                        blocks.push(serde_json::json!({
                                            "type": "collage",
                                            "blocks": std::mem::take(col)
                                        }));
                                    }
                                };
                            for (i, article) in shown.iter().enumerate() {
                                if i == 0 || !has_photo(i) {
                                    flush_collage(&mut rich_blocks, &mut collage);
                                    if has_photo(i) {
                                        rich_blocks.push(build_photo_block(i));
                                    } else {
                                        rich_blocks.push(serde_json::json!({
                                            "type": "paragraph",
                                            "text": build_title_node(article)
                                        }));
                                        if !article.digest.trim().is_empty() {
                                            rich_blocks.push(serde_json::json!({
                                                "type": "paragraph",
                                                "text": article.digest.trim()
                                            }));
                                        }
                                    }
                                } else {
                                    collage.push(build_photo_block(i));
                                }
                            }
                            flush_collage(&mut rich_blocks, &mut collage);
                        }
                    }
                    if !inline_photos.is_empty() && !rich_blocks.is_empty() {
                        let blocks_json = serde_json::json!({
                            "blocks": rich_blocks,
                            "skip_entity_detection": true
                        })
                        .to_string();
                        TelegramDeliveryPayload::RichRecord {
                            rich_html: blocks_json,
                            compat_html,
                            inline_photos,
                            buttons: article_buttons,
                            fallback_buttons: Vec::new(),
                        }
                    } else {
                        TelegramDeliveryPayload::HtmlText {
                            html: compat_html,
                            buttons: article_buttons,
                            enable_link_preview: true,
                            raw_wechat_content: true,
                        }
                    }
                }
            }
            MessageContent::MiniApp {
                app_name,
                title,
                description,
                web_url,
            } => {
                let mp = ParsedMiniProgram {
                    app_name: app_name.clone(),
                    title: title.clone(),
                    description: description.clone(),
                    web_url: web_url.clone(),
                    ..Default::default()
                };
                let card_html = render_mini_program_html(&mp);
                let buttons = match web_url {
                    Some(u) => vec![vec![OutboxButton {
                        text: if en { "🔗 Open Page" } else { "🔗 打开页面" }.into(),
                        callback_data: None,
                        url: Some(u.clone()),
                        copy_text: None,
                        style: Some("primary".into()),
                    }]],
                    None => Vec::new(),
                };
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&card_html),
                    buttons,
                    enable_link_preview: web_url.is_some(),
                    raw_wechat_content: true,
                }
            }
            MessageContent::Channels {
                nickname,
                description,
                cover_url,
                object_id,
                duration_sec,
                is_live,
            } => {
                let can_resolve = !(*is_live) && !object_id.trim().is_empty();
                let buttons = if can_resolve {
                    inbox_row_id
                        .map(|id| {
                            vec![vec![OutboxButton {
                                text: if en { "▶️ Parse Video" } else { "▶️ 解析视频" }.into(),
                                callback_data: Some(format!("channel:{id}")),
                                url: None,
                                copy_text: None,
                                style: Some("primary".into()),
                            }]]
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let body = bridge_core::format_channels_body_html_ex(
                    nickname,
                    description,
                    *duration_sec,
                    *is_live,
                    true,
                    920,
                );
                let caption = with_prefix(if body.is_empty() {
                    if en { "[Channels]" } else { "[视频号]" }
                } else {
                    &body
                });
                if !cover_url.is_empty()
                    && let Some(bytes) = crate::channels::cover(cover_url).await
                    && !bytes.is_empty()
                {
                    let (data_b64, spool_id) = encode_or_spool_outbox_media(&bytes).await;
                    TelegramDeliveryPayload::Photo {
                        caption_html: Some(caption),
                        file_name: format!("ch_{}.jpg", msg.new_msg_id),
                        data_b64,
                        spool_id,
                        buttons,
                    }
                } else if can_resolve {
                    placeholder_document_payload(
                        format!("ch_{}.mp4", msg.new_msg_id),
                        caption,
                        buttons,
                    )
                } else {
                    TelegramDeliveryPayload::HtmlText {
                        html: caption,
                        buttons,
                        enable_link_preview: false,
                        raw_wechat_content: true,
                    }
                }
            }
            MessageContent::RedPacket {
                send_id,
                native_url,
                wishing,
                title,
                scene_id,
                is_wecom,
                cover_url,
                xml,
            } => {
                // MsgType 10000 plain red-packet notice (`收到红包，请在手机上查看`) carries empty xml & send_id (`v6:WechatRedPacket.ts:108-109`).
                if xml.trim().is_empty() && send_id.trim().is_empty() {
                    let notice = if !title.trim().is_empty() {
                        title.trim()
                    } else if en {
                        "Received a red packet. Please view it in WeChat."
                    } else {
                        "收到红包，请在微信客户端查看。"
                    };
                    let rp_line = format!("{}{}", telegram::bot_ui_prefix("🧧 "), escape_html(notice));
                    TelegramDeliveryPayload::HtmlText {
                        html: with_prefix(&rp_line),
                        buttons: Vec::new(),
                        enable_link_preview: false,
                        raw_wechat_content: true,
                    }
                } else {
                    let wishing_text = if !wishing.is_empty() {
                        wishing.as_str()
                    } else if !title.is_empty() {
                        title.as_str()
                    } else if en {
                        "WeChat Red Packet"
                    } else {
                        "微信红包"
                    };
                    let is_wecom_rp = *is_wecom || scene_id.trim() == "1005";
                    // Self-sent red packets are only claimable in normal WeChat groups (`@chatroom`), not `@im.chatroom` or 1-on-1 (`v6` parity).
                    let claimable_by_xml = bridge_core::parse_red_packet_xml(xml)
                        .is_some_and(|rp| rp.is_claimable());
                    let has_receive_url = native_url
                        .trim()
                        .starts_with("wxpay://c2cbizmessagehandler/hongbao/receivehongbao");
                    let can_claim_rp = (!msg.is_self || msg.conversation_id.ends_with("@chatroom"))
                        && !is_wecom_rp
                        && !send_id.trim().is_empty()
                        && has_receive_url
                        && claimable_by_xml;
                    let buttons = if can_claim_rp {
                        let cb_data = if let Some(row_id) = inbox_row_id {
                            format!("rp:row:{row_id}")
                        } else {
                            let token = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::RedPacket {
                                    xml: xml.clone(),
                                    send_id: send_id.clone(),
                                    conversation: msg.conversation_id.clone(),
                                    scene_id: scene_id.clone(),
                                },
                            );
                            format!("rp:{token}")
                        };
                        vec![vec![OutboxButton {
                            text: if en {
                                "🧧 Open Red Packet"
                            } else {
                                "🧧 拆红包"
                            }
                            .into(),
                            callback_data: Some(cb_data),
                            url: None,
                            copy_text: None,
                            style: Some("danger".into()),
                        }]]
                    } else {
                        Vec::new()
                    };
                    let note = if is_wecom_rp {
                        if en {
                            "\nWeCom group red packets cannot be claimed here. Please open in WeChat."
                        } else {
                            "\n企微群红包暂不支持代领，请在微信领取"
                        }
                    } else {
                        ""
                    };
                    let rp_line = format!(
                        "{}<b>{}</b>{note}",
                        telegram::bot_ui_prefix("🧧 "),
                        escape_html(wishing_text)
                    );
                    let caption = with_prefix(&rp_line);
                    let normalized_cover = if bridge_core::visible_utf16_len(&caption) <= 1024
                        && let Some(cover) = cover_url
                    {
                        crate::channels::red_packet_cover(cover).await
                    } else {
                        None
                    };
                    if let Some(jpeg) = normalized_cover {
                        let (data_b64, spool_id) = encode_or_spool_outbox_media(&jpeg).await;
                        TelegramDeliveryPayload::Photo {
                            caption_html: Some(caption),
                            file_name: format!("rp_{}.jpg", msg.new_msg_id),
                            data_b64,
                            spool_id,
                            buttons,
                        }
                    } else {
                        TelegramDeliveryPayload::HtmlText {
                            html: caption,
                            buttons,
                            enable_link_preview: false,
                            raw_wechat_content: true,
                        }
                    }
                }
            }
            MessageContent::Transfer {
                transfer_id,
                transaction_id,
                fee_desc,
                pay_memo,
                pay_sub_type,
                invalid_time,
                payer_username,
                receiver_username,
            } => {
                // Unparseable 49/2000 transfer fallback (`v6:TransferMessage.ts`).
                let fee_norm = fee_desc.trim().replace('￥', "¥");
                if fee_norm.is_empty() && *pay_sub_type == 0 {
                    let fallback = if en {
                        format!(
                            "{}<b>Transfer</b>\n<i>Please view details in WeChat (this message lacks safe transfer fields).</i>",
                            telegram::bot_ui_prefix("💰 ")
                        )
                    } else {
                        format!(
                            "{}<b>转账</b>\n<i>请在微信查看详情（当前消息缺少可安全操作的转账信息）。</i>",
                            telegram::bot_ui_prefix("💰 ")
                        )
                    };
                    TelegramDeliveryPayload::HtmlText {
                        html: with_prefix(&fallback),
                        buttons: Vec::new(),
                        enable_link_preview: false,
                        raw_wechat_content: true,
                    }
                } else {
                // Exact parity with `v6:src/util/WechatTransfer.ts` & `TransferMessage.ts`:
                // require strict 10-digit invalidTime, identifier regexes, explicit receiver == self,
                // envelope-consistent payer, and unexpired timestamp before offering claim button.
                let parsed_tf = bridge_core::ParsedTransfer {
                    transfer_id: transfer_id.clone(),
                    transaction_id: transaction_id.clone(),
                    fee_desc: fee_desc.clone(),
                    pay_memo: pay_memo.clone(),
                    pay_sub_type: *pay_sub_type,
                    invalid_time: invalid_time.clone(),
                    payer_username: payer_username.clone(),
                    receiver_username: receiver_username.clone(),
                };
                let is_explicit_receiver = !receiver_username.trim().is_empty()
                    && receiver_username.trim() == self_wxid;
                let is_expired = parsed_tf.is_expired(Utc::now().timestamp());
                let envelope_payer = if msg.is_room {
                    msg.sender_id.as_str()
                } else {
                    msg.conversation_id.as_str()
                };
                let payer_matches_envelope = payer_username.trim().is_empty()
                    || payer_username.trim() == envelope_payer;
                let label = if parsed_tf.is_received_receipt() {
                    if en { "Transfer Receipt" } else { "收款通知" }
                } else if !parsed_tf.is_claimable() {
                    if en { "View in WeChat" } else { "请在微信查看" }
                } else if msg.is_self {
                    if en { "Transfer Sent" } else { "已转出" }
                } else if msg.is_room && !is_explicit_receiver {
                    if en { "Group Transfer" } else { "群内转账" }
                } else if en {
                    "Transfer Received"
                } else {
                    "收到转账"
                };
                let mut text = if !fee_norm.is_empty() {
                    format!(
                        "{}<b>{label}</b>  <code>{}</code>",
                        telegram::bot_ui_prefix("💰 "),
                        escape_html(&fee_norm)
                    )
                } else {
                    format!("{}<b>{label}</b>", telegram::bot_ui_prefix("💰 "))
                };
                if !pay_memo.is_empty() {
                    text.push_str(&format!("\n<i>{}</i>", escape_html(pay_memo)));
                }
                let mut buttons = Vec::new();
                if parsed_tf.is_claimable()
                    && !msg.is_self
                    && is_explicit_receiver
                    && payer_matches_envelope
                    && !is_expired
                {
                    let payer = if !payer_username.trim().is_empty() {
                        payer_username.trim().to_string()
                    } else {
                        envelope_payer.to_string()
                    };
                    if !payer.is_empty() && payer != self_wxid {
                        // Persist pending transfer state immediately so mobile WeChat receipt
                        // (`pay_sub_type == 3`) can reconcile & edit this Telegram card even before any button click.
                        let tf_key = format!("tf-state:{self_wxid}:{}", transfer_id.trim());
                        let _ = self
                            .store
                            .set_kv(
                                &tf_key,
                                &serde_json::json!({
                                    "status": "pending",
                                    "wxMsgId": msg.new_msg_id,
                                    "conversation": msg.conversation_id,
                                    "chatId": target_tg_chat_id,
                                    "payer": payer,
                                    "transactionId": transaction_id.trim(),
                                    "feeDesc": fee_norm,
                                })
                                .to_string(),
                            )
                            .await;
                        let cb_data = if let Some(row_id) = inbox_row_id {
                            format!("tr:row:{row_id}")
                        } else {
                            let token = self.interactions.lock().await.register_callback(
                                PendingCallbackAction::Transfer {
                                    payer,
                                    transfer_id: transfer_id.clone(),
                                    transaction_id: transaction_id.clone(),
                                    invalid_time: invalid_time.clone(),
                                    fee_desc: fee_norm.clone(),
                                },
                            );
                            format!("tr:{token}")
                        };
                        let btn_text = if fee_norm.is_empty() {
                            if en {
                                "✅ Accept Transfer"
                            } else {
                                "✅ 接收转账"
                            }
                            .into()
                        } else if en {
                            format!("✅ Accept Transfer {fee_norm}")
                        } else {
                            format!("✅ 接收转账 {fee_norm}")
                        };
                        buttons.push(vec![OutboxButton {
                            text: btn_text,
                            callback_data: Some(cb_data),
                            url: None,
                            copy_text: None,
                            style: Some("success".into()),
                        }]);
                    }
                }
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&text),
                    buttons,
                    enable_link_preview: false,
                    raw_wechat_content: true,
                }
                }
            }
            MessageContent::FriendCard {
                username,
                nickname,
                alias,
                province,
                city,
                avatar_url,
                antispam_ticket,
                scene,
            } => {
                let mut lines = vec![if en {
                    format!("Recommended contact: <b>{}</b>", escape_html(nickname))
                } else {
                    format!("推荐联系人：<b>{}</b>", escape_html(nickname))
                }];
                if !alias.is_empty() {
                    lines.push(if en {
                        format!("WeChat ID: <code>{}</code>", escape_html(alias))
                    } else {
                        format!("微信号：<code>{}</code>", escape_html(alias))
                    });
                }
                let region = format!("{province} {city}").trim().to_string();
                if !region.is_empty() {
                    lines.push(if en {
                        format!("Region: {}", escape_html(&region))
                    } else {
                        format!("地区：{}", escape_html(&region))
                    });
                }
                let buttons = if !username.trim().is_empty() {
                    let cb_data = if let Some(row_id) = inbox_row_id {
                        format!("af:row:{row_id}")
                    } else {
                        let token = self.interactions.lock().await.register_callback(
                            PendingCallbackAction::AddFriendCard {
                                username: username.clone(),
                                antispam_ticket: antispam_ticket.clone(),
                                scene: *scene,
                            },
                        );
                        format!("af:{token}")
                    };
                    vec![vec![OutboxButton {
                        text: if en { "➕ Add Friend" } else { "➕ 添加为好友" }.into(),
                        callback_data: Some(cb_data),
                        url: None,
                        copy_text: None,
                        style: Some("success".into()),
                    }]]
                } else {
                    Vec::new()
                };
                let caption = with_prefix(&lines.join("\n"));
                if bridge_core::visible_utf16_len(&caption) <= 1024
                    && !avatar_url.trim().is_empty()
                    && let Ok(bytes) = self.wx.download_url_bytes(avatar_url).await
                    && !bytes.is_empty()
                {
                    let (data_b64, spool_id) = encode_or_spool_outbox_media(&bytes).await;
                    TelegramDeliveryPayload::Photo {
                        caption_html: Some(caption),
                        file_name: "head.png".into(),
                        data_b64,
                        spool_id,
                        buttons,
                    }
                } else {
                    TelegramDeliveryPayload::HtmlText {
                        html: caption,
                        buttons,
                        enable_link_preview: false,
                        raw_wechat_content: true,
                    }
                }
            }
            MessageContent::FriendRequest {
                from_username,
                from_nickname,
                content,
                encrypt_username,
                ticket,
                scene,
                ..
            } => {
                let token = self.interactions.lock().await.register_callback(
                    PendingCallbackAction::FriendRequest {
                        from_username: from_username.clone(),
                        encrypt_username: encrypt_username.clone(),
                        ticket: ticket.clone(),
                        scene: *scene,
                        nickname: from_nickname.clone(),
                    },
                );
                let hello = if content.trim().is_empty() {
                    "—"
                } else {
                    content.trim()
                };
                let text = if en {
                    format!(
                        "👋 <b>{}</b> wants to add you as a friend\n\n<blockquote>{}</blockquote>",
                        escape_html(from_nickname),
                        escape_html(hello)
                    )
                } else {
                    format!(
                        "👋 <b>{}</b> 请求添加您为好友\n\n<blockquote>{}</blockquote>",
                        escape_html(from_nickname),
                        escape_html(hello)
                    )
                };
                TelegramDeliveryPayload::HtmlText {
                    html: text,
                    buttons: vec![vec![OutboxButton {
                        text: if en { "✅ Accept" } else { "✅ 接受" }.into(),
                        callback_data: Some(format!("fr:{token}")),
                        url: None,
                        copy_text: None,
                        style: Some("success".into()),
                    }]],
                    enable_link_preview: false,
                    raw_wechat_content: false,
                }
            }
            MessageContent::Pat { text } => {
                let resolved = if let Some((tpl, from_u, patted_u)) =
                    bridge_core::parse_pat_details_xml(&msg.raw_content)
                {
                    let from_name = self
                        .resolve_pat_name(&msg.conversation_id, &from_u, self_wxid)
                        .await;
                    let patted_name = self
                        .resolve_pat_name(&msg.conversation_id, &patted_u, self_wxid)
                        .await;
                    tpl.replace(&format!("${{{from_u}}}"), &from_name)
                        .replace(&format!("${{{patted_u}}}"), &patted_name)
                } else {
                    text.clone()
                };
                TelegramDeliveryPayload::HtmlText {
                    html: format!("<i>{}</i>", escape_html(&resolved)),
                    buttons: Vec::new(),
                    enable_link_preview: false,
                    raw_wechat_content: true,
                }
            }
            MessageContent::CallStatus { text } => {
                let body = if text.trim().is_empty() {
                    if en { "[Video/Voice Call]" } else { "[视频/语音]" }.to_string()
                } else if en {
                    format!("[Video/Voice Call] {}", escape_html(text.trim()))
                } else {
                    format!("[视频/语音] {}", escape_html(text.trim()))
                };
                TelegramDeliveryPayload::HtmlText {
                    html: with_prefix(&body),
                    buttons: Vec::new(),
                    enable_link_preview: false,
                    raw_wechat_content: false,
                }
            }
            MessageContent::Revoke {
                target_msg_id,
                replace_text,
            } => {
                let text = if replace_text.trim().is_empty() {
                    if en {
                        "Message recalled"
                    } else {
                        "消息已撤回"
                    }
                } else {
                    replace_text.trim()
                };
                TelegramDeliveryPayload::RecallEdit {
                    target_wx_msg_id: target_msg_id.clone(),
                    fallback_text: text.to_string(),
                    is_room: msg.is_room,
                    en,
                }
            }
            MessageContent::Unsupported { label, .. } => TelegramDeliveryPayload::HtmlText {
                html: with_prefix(&escape_html(label)),
                buttons: Vec::new(),
                enable_link_preview: false,
                raw_wechat_content: true,
            },
        };

        let dedup_key = match &msg.content {
            MessageContent::Revoke { target_msg_id, .. } if !target_msg_id.is_empty() => {
                // Prefix `"recall:"` activates the SQL `"recall"` lane barrier so recall notices
                // wait for earlier media uploads in the same chat and preserve original routes.
                format!("recall:{target_tg_chat_id}:{target_msg_id}")
            }
            _ => format!("wx2tg:{target_tg_chat_id}:{}", msg.new_msg_id),
        };
        let envelope = bridge_core::OutboxPayloadEnvelope {
            payload,
            streak: Some(streak_meta),
        };
        let item = NewOutboxItem {
            dedup_key,
            wx_msg_id: msg.new_msg_id,
            wx_conversation_id: msg.conversation_id,
            tg_chat_id: target_tg_chat_id,
            tg_topic_id: target_tg_topic_id,
            reply_to_tg_msg_id: reply_to_tg,
            payload_json: serde_json::to_string(&envelope)?,
        };
        let queued = self.store.enqueue_outbox(&item).await;
        if !matches!(&queued, Ok(Some(_)))
            && let Some(spool_id) = envelope.payload.spool_id()
            && let Ok(path) = spool_path(spool_id)
        {
            let _ = tokio::fs::remove_file(path).await;
        }
        queued?;
        Ok(())
    }

    pub(super) async fn attach_media_to_inbox(
        &self,
        inbox_id: Option<i64>,
        bytes: &[u8],
    ) -> Option<String> {
        let id = inbox_id?;
        if let Ok(Some(mut row)) = self.store.get_inbox_message(id).await {
            let kind = row.msg_type.as_deref().unwrap_or("file");
            let name = if kind == "file" {
                row.body.as_str()
            } else {
                ""
            };
            let att_id =
                match bridge_webui::cache_telegram_media(self.store.as_ref(), bytes, name, kind)
                    .await
                {
                    Ok(id) => id,
                    Err(error) => {
                        warn!(%error,"could not persist inbound media");
                        return None;
                    }
                };
            row.attachment_id = Some(att_id.clone());
            let _ = self.store.insert_inbox_message(&row).await;
            if let Some(wui) = &self.webui_state {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(row),
                });
            }
            return Some(att_id);
        }
        None
    }

    /// Background-caches inbound images, stickers, voice notes (transcoded to OGG), and small files
    /// into `webui-media/` when running in standalone WebUI mode (`!is_telegram_ready()`), governed
    /// by `WEBUI_AUTO_CACHE_MEDIA` (default `true`) and bounded by `WEBUI_MEDIA_CACHE_RETENTION_DAYS`
    /// / `WEBUI_MEDIA_CACHE_MAX_MB` hourly cleanup.
    async fn spawn_standalone_media_cache_if_enabled(
        &self,
        self_wxid: &str,
        msg: &CanonicalMessage,
        row_id: i64,
    ) {
        let enabled = bridge_webui::v6_setting(self.store.as_ref(), "WEBUI_AUTO_CACHE_MEDIA")
            .await
            .ok()
            .flatten()
            .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off"))
            .unwrap_or(true);
        if !enabled {
            return;
        }
        let cacheable = match &msg.content {
            MessageContent::Image { .. }
            | MessageContent::Sticker { .. }
            | MessageContent::Voice { .. } => true,
            MessageContent::File { total_len, .. } => {
                let small_ok =
                    bridge_webui::v6_setting(self.store.as_ref(), "AUTO_DOWNLOAD_SMALL_FILE")
                        .await
                        .ok()
                        .flatten()
                        .map(|v| {
                            !matches!(
                                v.trim().to_ascii_lowercase().as_str(),
                                "0" | "false" | "no" | "off"
                            )
                        })
                        .unwrap_or(true);
                let max_mb: u64 = bridge_webui::v6_setting(
                    self.store.as_ref(),
                    "AUTO_DOWNLOAD_SMALL_FILE_MAX_MB",
                )
                .await
                .ok()
                .flatten()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(35)
                .clamp(1, 45);
                small_ok && *total_len > 0 && *total_len <= max_mb * 1024 * 1024
            }
            _ => false,
        };
        if !cacheable {
            return;
        }

        static CACHE_SEM: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> =
            std::sync::OnceLock::new();
        let sem = Arc::clone(CACHE_SEM.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(4))));
        let wx = self.wx.clone();
        let store = Arc::clone(&self.store);
        let media = self.media.clone();
        let wui = self.webui_state.clone();
        let self_wxid = self_wxid.to_string();
        let msg = msg.clone();
        tokio::spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            let downloaded: Option<(Vec<u8>, String, &'static str)> = match &msg.content {
                MessageContent::Image {
                    aes_key,
                    cdn_url,
                    hd_url,
                    thumb_url,
                    hd_length,
                    tp_url,
                    tp_mid_url,
                    tp_thumb_url,
                    tp_thumb_aes_key,
                    tp_auth_key,
                    length,
                    ..
                } => {
                    let mut raw: Option<Vec<u8>> = None;
                    if !tp_auth_key.is_empty() {
                        for (u, k) in [
                            (tp_url.as_str(), aes_key.as_str()),
                            (tp_mid_url.as_str(), aes_key.as_str()),
                            (
                                tp_thumb_url.as_str(),
                                if tp_thumb_aes_key.is_empty() {
                                    aes_key.as_str()
                                } else {
                                    tp_thumb_aes_key.as_str()
                                },
                            ),
                        ] {
                            if !u.is_empty()
                                && let Ok(b) = wx.download_tp_media(u, tp_auth_key, k, false).await
                                && !b.is_empty()
                            {
                                raw = Some(b);
                                break;
                            }
                        }
                    }
                    if raw.is_none() && !aes_key.is_empty() {
                        for u in [hd_url.as_str(), cdn_url.as_str(), thumb_url.as_str()] {
                            if !u.is_empty() {
                                if let Ok(b) = wx.cdn_download_image(&self_wxid, aes_key, u).await
                                    && !b.is_empty()
                                {
                                    raw = Some(b);
                                    break;
                                }
                                if let Ok(b) = wx
                                    .cdn_download_media(
                                        &self_wxid,
                                        2,
                                        aes_key,
                                        u,
                                        (*hd_length).max(*length),
                                        "",
                                    )
                                    .await
                                    && !b.is_empty()
                                {
                                    raw = Some(b);
                                    break;
                                }
                            }
                        }
                    }
                    if raw.is_none() && msg.msg_id > 0 {
                        let target_len = (*hd_length).max(*length);
                        if let Ok(b) = wx
                            .download_image(
                                &self_wxid,
                                &msg.conversation_id,
                                msg.msg_id,
                                target_len,
                            )
                            .await
                            && !b.is_empty()
                        {
                            raw = Some(b);
                        }
                    }
                    raw.map(|b| (b, format!("image-{row_id}.jpg"), "image"))
                }
                MessageContent::Sticker {
                    md5,
                    cdn_url,
                    encrypt_url,
                    aes_key,
                    tp_url,
                    tp_auth_key,
                    extern_url,
                    thumb_url,
                    ..
                } => wx
                    .download_emoji_candidates(
                        &self_wxid,
                        md5,
                        cdn_url,
                        encrypt_url,
                        aes_key,
                        tp_url,
                        tp_auth_key,
                        extern_url,
                        thumb_url,
                    )
                    .await
                    .ok()
                    .filter(|b| !b.is_empty())
                    .map(|b| (b, format!("emoji-{row_id}.gif"), "emoji")),
                MessageContent::Voice {
                    buf_id, length, ..
                } => {
                    let from_user = if !msg.sender_id.trim().is_empty() {
                        msg.sender_id.as_str()
                    } else {
                        msg.conversation_id.as_str()
                    };
                    let raw = match wx
                        .download_voice(&self_wxid, from_user, msg.msg_id, buf_id, *length)
                        .await
                    {
                        Ok(b) if !b.is_empty() => Some(b),
                        _ if from_user != msg.conversation_id.as_str() => wx
                            .download_voice(
                                &self_wxid,
                                &msg.conversation_id,
                                msg.msg_id,
                                buf_id,
                                *length,
                            )
                            .await
                            .ok()
                            .filter(|b| !b.is_empty()),
                        _ => None,
                    };
                    if let Some(raw_voice) = raw
                        && let Ok(ogg) = media.wechat_voice_to_ogg(&raw_voice).await
                        && !ogg.is_empty()
                    {
                        Some((ogg, format!("voice-{row_id}.ogg"), "voice"))
                    } else {
                        None
                    }
                }
                MessageContent::File {
                    title,
                    attach_id,
                    total_len,
                    cdn_url,
                    aes_key,
                    xml,
                    tp_url,
                    tp_auth_key,
                    ..
                } => {
                    let mut raw: Option<Vec<u8>> = None;
                    if !tp_url.is_empty()
                        && let Ok(b) = wx.download_tp_media(tp_url, tp_auth_key, aes_key, false).await
                        && !b.is_empty()
                    {
                        raw = Some(b);
                    }
                    let file_xml = if !xml.trim().is_empty() {
                        xml.as_str()
                    } else {
                        msg.raw_content.as_str()
                    };
                    if raw.is_none()
                        && (!attach_id.is_empty() || !msg.new_msg_id.is_empty())
                        && let Ok(b) = wx
                            .download_file_v6(
                                &self_wxid,
                                &msg.conversation_id,
                                msg.msg_id,
                                &msg.new_msg_id,
                                file_xml,
                                attach_id,
                                *total_len,
                            )
                            .await
                        && !b.is_empty()
                    {
                        raw = Some(b);
                    }
                    if raw.is_none()
                        && !aes_key.is_empty()
                        && !cdn_url.is_empty()
                        && let Ok(b) = wx
                            .cdn_download_media(&self_wxid, 8, aes_key, cdn_url, *total_len, "")
                            .await
                        && !b.is_empty()
                    {
                        raw = Some(b);
                    }
                    let fname = if title.trim().is_empty() {
                        format!("file-{row_id}.bin")
                    } else {
                        title.trim().to_string()
                    };
                    raw.map(|b| (b, fname, "file"))
                }
                _ => None,
            };

            let Some((bytes, name, kind)) = downloaded else {
                return;
            };
            if let Ok(att_id) =
                bridge_webui::cache_telegram_media(store.as_ref(), &bytes, &name, kind).await
                && let Ok(Some(mut row)) = store.get_inbox_message(row_id).await
            {
                row.attachment_id = Some(att_id);
                let _ = store.insert_inbox_message(&row).await;
                if let Some(wui) = wui {
                    wui.publish_event(WebUiEvent::Message {
                        message: Box::new(row),
                    });
                }
            }
        });
    }

    /// Background-hydrates `rooms` / `contacts` metadata on the first message from an unsaved
    /// WeChat group or uncached contact so WebUI displays real names & avatars immediately even
    /// without Telegram bindings (`standalone-webui` / unbound chats).
    pub(super) async fn spawn_hydrate_inbound_conversation_meta_if_missing(
        &self,
        self_wxid: &str,
        conv_id: &str,
        is_room: bool,
    ) {
        let conv = conv_id.trim();
        if self_wxid.trim().is_empty() || conv.is_empty() || conv == "app" || conv == "filehelper" {
            return;
        }
        let needs_hydrate = if is_room {
            match self.store.get_room(conv).await.ok().flatten() {
                None => true,
                Some(r) => {
                    r.name.trim().is_empty()
                        && r.remark.trim().is_empty()
                        && r.avatar_url.trim().is_empty()
                }
            }
        } else {
            self.store.get_contact(conv).await.ok().flatten().is_none()
        };
        if !needs_hydrate {
            return;
        }

        static INBOUND_META_COOLDOWN: std::sync::OnceLock<
            std::sync::Mutex<HashMap<String, std::time::Instant>>,
        > = std::sync::OnceLock::new();
        {
            let map = INBOUND_META_COOLDOWN.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
            let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
            let now = std::time::Instant::now();
            if guard.len() > 1000 {
                guard.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(600));
            }
            if guard
                .get(conv)
                .is_some_and(|ts| now.duration_since(*ts) < Duration::from_secs(60))
            {
                return;
            }
            guard.insert(conv.to_string(), now);
        }

        let wx = self.wx.clone();
        let store = Arc::clone(&self.store);
        let wui = self.webui_state.clone();
        let self_wxid = self_wxid.to_string();
        let target = conv.to_string();
        tokio::spawn(async move {
            let ids = vec![target.clone()];
            if let Ok(Ok((contacts, rooms, official_exts))) = tokio::time::timeout(
                Duration::from_secs(8),
                wx.get_contact_details_with_ext(&self_wxid, &ids),
            )
            .await
            {
                let mut changed = false;
                if !contacts.is_empty() && store.upsert_contacts_batch(&contacts).await.is_ok() {
                    changed = true;
                }
                if !rooms.is_empty() && store.upsert_rooms_batch(&rooms).await.is_ok() {
                    changed = true;
                }
                for (official_wxid, ext) in official_exts {
                    if let Some(st) = ext.service_type {
                        let _ = store
                            .set_app_setting(
                                &format!("official-service-type:{official_wxid}"),
                                &st.to_string(),
                            )
                            .await;
                    }
                    if let Some(menu) = ext.menu_json {
                        let _ = store
                            .set_app_setting(&format!("official-menu:{official_wxid}"), &menu)
                            .await;
                    }
                }
                if changed && let Some(wui) = wui {
                    wui.publish_event(WebUiEvent::Contacts);
                }
            }
        });
    }

    pub(super) async fn record_inbox_message(
        &self,
        self_wxid: &str,
        msg: &CanonicalMessage,
        sender_name: &str,
        outgoing: bool,
        attachment_id: Option<String>,
    ) -> Option<i64> {
        self.record_inbox_message_with_status(
            self_wxid,
            msg,
            sender_name,
            outgoing,
            attachment_id,
            "skipped",
        )
        .await
    }

    pub(super) async fn record_inbox_message_with_status(
        &self,
        self_wxid: &str,
        msg: &CanonicalMessage,
        sender_name: &str,
        outgoing: bool,
        attachment_id: Option<String>,
        telegram_status: &str,
    ) -> Option<i64> {
        let en = self.is_en().await;
        let (msg_type, body, mut details_val) = match &msg.content {
            MessageContent::Text { text } => ("text", text.clone(), None),
            MessageContent::Quote {
                text,
                refer_msg_id,
                refer_sender_name,
                refer_content,
                ..
            } => (
                "quote",
                text.clone(),
                Some(serde_json::json!({
                    "replyTo": {
                        "remoteId": refer_msg_id,
                        "name": refer_sender_name,
                        "preview": refer_content,
                    }
                })),
            ),
            MessageContent::Image { .. } => ("image", String::new(), None),
            MessageContent::Voice { duration_ms, .. } => {
                let dur = (*duration_ms / 1000).max(1);
                (
                    "voice",
                    String::new(),
                    Some(serde_json::json!({
                        "title": if en { format!("Voice {dur}\"") } else { format!("语音 {dur}\"") }
                    })),
                )
            }
            MessageContent::Video { duration_sec, .. } => (
                "video",
                String::new(),
                Some(serde_json::json!({
                    "title": if en {
                        format!("Video {duration_sec}s")
                    } else {
                        format!("视频 {duration_sec}s")
                    }
                })),
            ),
            MessageContent::ChatRecord { record, .. } => {
                let title = record
                    .title
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| if en { "Chat History" } else { "聊天记录" }.into());
                (
                    "chat_histroy",
                    title.clone(),
                    Some(serde_json::json!({ "title": title })),
                )
            }
            MessageContent::Channels {
                nickname,
                description,
                ..
            } => (
                "video_channel",
                if !description.is_empty() {
                    description.clone()
                } else {
                    nickname.clone()
                },
                Some(serde_json::json!({ "title": nickname, "description": description })),
            ),
            MessageContent::File {
                title, total_len, ..
            } => (
                "file",
                title.clone(),
                Some(serde_json::json!({ "title": title, "size": total_len })),
            ),
            MessageContent::Location {
                poi_name, label, ..
            } => (
                "location",
                if !poi_name.is_empty() {
                    poi_name.clone()
                } else {
                    label.clone()
                },
                Some(serde_json::json!({ "title": poi_name, "description": label })),
            ),
            MessageContent::MiniApp {
                app_name,
                title,
                description,
                web_url,
            } => (
                "miniapp",
                title.clone(),
                Some(serde_json::json!({
                    "title": title,
                    "description": if !description.is_empty() { description } else { app_name },
                    "url": web_url,
                })),
            ),
            MessageContent::RedPacket {
                wishing,
                title,
                native_url,
                scene_id,
                is_wecom,
                cover_url,
                ..
            } => {
                let rp_title = if !wishing.trim().is_empty() {
                    wishing.trim()
                } else if !title.trim().is_empty() {
                    title.trim()
                } else if en {
                    "WeChat Red Packet"
                } else {
                    "微信红包"
                };
                let can_open =
                    !native_url.trim().is_empty() && !*is_wecom && scene_id.trim() != "1005";
                let rp_obj = serde_json::json!({
                    "title": rp_title,
                    "canOpen": can_open,
                });
                let _ = cover_url;
                (
                    "red_packet",
                    rp_title.to_string(),
                    Some(serde_json::json!({ "redPacket": rp_obj })),
                )
            }
            MessageContent::Transfer {
                fee_desc, pay_memo, ..
            } => (
                "transfer",
                fee_desc.clone(),
                Some(serde_json::json!({ "title": fee_desc, "description": pay_memo })),
            ),
            MessageContent::Link {
                title,
                description,
                url,
                cover_url,
            } => {
                let mut obj = serde_json::json!({
                    "title": title,
                    "description": description,
                    "url": url,
                });
                if !cover_url.trim().is_empty()
                    && let Some(map) = obj.as_object_mut()
                {
                    map.insert("coverUrl".into(), serde_json::json!(cover_url.trim()));
                }
                ("link", title.clone(), Some(obj))
            }
            MessageContent::OfficialArticles { articles } => {
                let first_title = articles
                    .first()
                    .map(|a| a.title.clone())
                    .unwrap_or_else(|| {
                        if en {
                            "[Official Account Article]"
                        } else {
                            "[公众号文章]"
                        }
                        .into()
                    });
                let mapped: Vec<serde_json::Value> = articles
                    .iter()
                    .map(|a| {
                        serde_json::json!({
                            "title": a.title,
                            "description": a.digest,
                            "url": a.url,
                        })
                    })
                    .collect();
                (
                    "link",
                    first_title,
                    Some(serde_json::json!({ "articles": mapped })),
                )
            }
            MessageContent::Sticker { .. } => ("emoji", String::new(), None),
            MessageContent::Revoke {
                target_msg_id,
                replace_text,
            } => {
                let reply_to = if !target_msg_id.is_empty() {
                    let orig = if let Ok(Some(orig_id)) = self
                        .store
                        .find_inbox_id(&msg.conversation_id, target_msg_id)
                        .await
                    {
                        self.store.get_inbox_message(orig_id).await.ok().flatten()
                    } else {
                        None
                    };
                    if let Some(orig) = orig {
                        let reply_name = orig
                            .sender_name
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .or(orig.sender_id.as_deref())
                            .unwrap_or(sender_name)
                            .chars()
                            .take(200)
                            .collect::<String>();
                        let preview = {
                            let b = orig.body.trim();
                            if !b.is_empty() {
                                b.chars().take(500).collect::<String>()
                            } else {
                                match orig.msg_type.as_deref() {
                                    Some("image") => if en { "[Image]" } else { "[图片]" }.into(),
                                    Some("video") => if en { "[Video]" } else { "[视频]" }.into(),
                                    Some("voice") => if en { "[Voice]" } else { "[语音]" }.into(),
                                    Some("audio") => if en { "[Audio]" } else { "[音频]" }.into(),
                                    Some("emoji" | "sticker") => {
                                        if en { "[Sticker]" } else { "[表情]" }.into()
                                    }
                                    Some("file") => if en { "[File]" } else { "[文件]" }.into(),
                                    Some("link" | "official_account" | "article") => {
                                        if en { "[Link]" } else { "[链接]" }.into()
                                    }
                                    Some("chat_histroy") => {
                                        if en { "[Chat History]" } else { "[聊天记录]" }.into()
                                    }
                                    Some("location") => {
                                        if en { "[Location]" } else { "[位置]" }.into()
                                    }
                                    Some("red_packet") => {
                                        if en { "[Red Packet]" } else { "[红包]" }.into()
                                    }
                                    Some("transfer") => {
                                        if en { "[Transfer]" } else { "[转账]" }.into()
                                    }
                                    _ => if en { "[Message]" } else { "[消息]" }.into(),
                                }
                            }
                        };
                        Some(serde_json::json!({
                            "replyTo": {
                                "id": orig.id,
                                "remoteId": target_msg_id,
                                "wxId": msg.conversation_id,
                                "name": reply_name,
                                "preview": preview,
                            }
                        }))
                    } else {
                        Some(serde_json::json!({
                            "replyTo": {
                                "remoteId": target_msg_id,
                                "wxId": msg.conversation_id,
                                "name": sender_name,
                                "preview": if en { "[Message]" } else { "[消息]" },
                            }
                        }))
                    }
                } else {
                    None
                };
                ("revoke_notice", replace_text.clone(), reply_to)
            }
            MessageContent::FriendCard {
                username,
                nickname,
                alias,
                province,
                city,
                avatar_url,
                ..
            } => {
                let title = if !nickname.trim().is_empty() {
                    nickname.trim().to_string()
                } else if !alias.trim().is_empty() {
                    alias.trim().to_string()
                } else if !username.trim().is_empty() {
                    username.trim().to_string()
                } else if en {
                    "Contact Card".into()
                } else {
                    "个人名片".into()
                };
                let mut obj = serde_json::json!({
                    "title": title,
                    "wxId": username,
                });
                if let Some(map) = obj.as_object_mut() {
                    if !alias.trim().is_empty() {
                        map.insert("alias".into(), serde_json::json!(alias.trim()));
                    }
                    if !province.trim().is_empty() {
                        map.insert("province".into(), serde_json::json!(province.trim()));
                    }
                    if !city.trim().is_empty() {
                        map.insert("city".into(), serde_json::json!(city.trim()));
                    }
                    if !avatar_url.trim().is_empty() {
                        map.insert("avatarUrl".into(), serde_json::json!(avatar_url.trim()));
                    }
                }
                ("contact", title, Some(obj))
            }
            MessageContent::FriendRequest {
                from_username,
                from_nickname,
                content,
                ..
            } => {
                let who = if !from_nickname.trim().is_empty() {
                    from_nickname.trim()
                } else {
                    from_username.trim()
                };
                let text = if content.trim().is_empty() {
                    if en {
                        format!("[Friend Request] {who}")
                    } else {
                        format!("[好友请求] {who}")
                    }
                } else if en {
                    format!("[Friend Request] {who}: {}", content.trim())
                } else {
                    format!("[好友请求] {who}：{}", content.trim())
                };
                ("system", text, None)
            }
            MessageContent::Solitaire {
                title, raw_text, ..
            } => (
                "solitaire",
                if !raw_text.trim().is_empty() {
                    raw_text.clone()
                } else {
                    title.clone()
                },
                Some(serde_json::json!({ "title": title })),
            ),
            MessageContent::CallStatus { text } => ("voip", text.clone(), None),
            MessageContent::Pat { text } => ("system", text.clone(), None),
            MessageContent::Unsupported { label, .. } => ("system", label.clone(), None),
        };
        if msg.is_room
            && let Some(src) = msg.msg_source.as_deref().filter(|s| !s.trim().is_empty())
        {
            let det = bridge_core::detect_wechat_self_mention(Some(src), self_wxid);
            if !det.at_user_list.is_empty() {
                let member_ids: Vec<String> = det
                    .at_user_list
                    .into_iter()
                    .filter(|id| !id.eq_ignore_ascii_case("notify@all"))
                    .collect();
                let mut obj = details_val
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                obj.insert(
                    "mentions".into(),
                    serde_json::json!({
                        "memberIds": member_ids,
                        "all": det.mentioned_all,
                        "mentionsMe": det.mentioned_self || det.mentioned_all,
                    }),
                );
                details_val = Some(serde_json::Value::Object(obj));
            }
        }
        let raw_to_username = if msg.is_self || msg.is_room {
            msg.conversation_id.as_str()
        } else {
            self_wxid
        };
        let mut source_obj = serde_json::json!({
            "MsgId": msg.msg_id.to_string(),
            "NewMsgId": msg.new_msg_id,
            "FromUserName": msg.sender_id,
            "ToUserName": raw_to_username,
            "SelfWxid": self_wxid,
            "CreateTime": msg.create_time,
            "xml": msg.raw_content,
        });
        if let Some(src) = msg.msg_source.as_deref().filter(|s| !s.trim().is_empty())
            && let Some(map) = source_obj.as_object_mut()
        {
            map.insert("MsgSource".into(), serde_json::json!(src));
        }
        let source_json = source_obj.to_string();
        let inbox_remote_id = match &msg.content {
            MessageContent::Revoke { target_msg_id, .. } if !target_msg_id.is_empty() => {
                Some(format!("revoke:{target_msg_id}"))
            }
            _ => Some(msg.new_msg_id.clone()),
        };
        let mut row = InboxMessage {
            id: 0,
            request_id: None,
            wxid: msg.conversation_id.clone(),
            remote_id: inbox_remote_id,
            sender_id: Some(msg.sender_id.clone()),
            sender_name: Some(sender_name.to_string()),
            body,
            direction: if outgoing || msg.is_self {
                "outgoing".into()
            } else {
                "incoming".into()
            },
            msg_type: Some(msg_type.into()),
            status: if outgoing || msg.is_self {
                "submitted".into()
            } else {
                "received".into()
            },
            timestamp: if msg.create_time > 0 {
                msg.create_time
            } else {
                Utc::now().timestamp()
            },
            attachment_id,
            telegram_status: Some(
                if matches!(msg.content, MessageContent::Revoke { .. }) {
                    "excluded".into()
                } else {
                    telegram_status.into()
                },
            ),
            source: Some(source_json),
            details: details_val.map(|v| v.to_string()),
            body_format: None,
            hidden: 0,
            revoke_status: None,
            revoked_at: None,
            revoke_telegram_status: None,
        };
        if let Ok(id) = self.store.insert_inbox_message(&row).await {
            row.id = id;
            if let Some(wui) = &self.webui_state {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(row),
                });
            }
            Some(id)
        } else {
            None
        }
    }

    pub(super) async fn send_new_friend_card(
        &self,
        target_chat: i64,
        topic_id: Option<i64>,
        self_wxid: &str,
        friend_wxid: &str,
        notice_text: &str,
    ) -> bool {
        let profile = self
            .wx
            .get_contact_profile(self_wxid, friend_wxid)
            .await
            .ok()
            .flatten();
        if let Ok((contacts, _)) = self
            .wx
            .get_contact_details(self_wxid, &[friend_wxid.to_string()])
            .await
            && let Some(fresh) = contacts.into_iter().next()
        {
            let _ = self.store.upsert_contact(&fresh).await;
        }
        let contact = self.store.get_contact(friend_wxid).await.ok().flatten();
        let name = contact
            .as_ref()
            .map(|c| c.display_name().to_string())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                profile
                    .as_ref()
                    .map(|p| p.nickname.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| friend_wxid.to_string());
        let en = self.is_en().await;
        let sex_tag = match profile.as_ref().map(|p| p.sex).unwrap_or(0) {
            1 => if en { " · Male" } else { " · 男" },
            2 => if en { " · Female" } else { " · 女" },
            _ => "",
        };
        let mut lines = vec![
            format!("<b>{}</b>{sex_tag}", escape_html(&name)),
            format!(
                "{}{}",
                telegram::bot_ui_prefix("✅ "),
                escape_html(notice_text)
            ),
        ];
        let mut meta = Vec::new();
        let mut has_alias = false;
        if let Some(ref p) = profile {
            if !p.nickname.trim().is_empty() && p.nickname.trim() != name {
                meta.push(if en {
                    format!("Nickname: {}", escape_html(p.nickname.trim()))
                } else {
                    format!("昵称：{}", escape_html(p.nickname.trim()))
                });
            }
            if !p.alias.trim().is_empty() {
                has_alias = true;
                meta.push(if en {
                    format!("WeChat ID: <code>{}</code>", escape_html(p.alias.trim()))
                } else {
                    format!("微信号：<code>{}</code>", escape_html(p.alias.trim()))
                });
            }
            if !p.region.trim().is_empty() {
                meta.push(if en {
                    format!("Region: {}", escape_html(p.region.trim()))
                } else {
                    format!("地区：{}", escape_html(p.region.trim()))
                });
            }
            if !p.signature.trim().is_empty() {
                let sig: String = p.signature.trim().chars().take(140).collect();
                let suffix = if p.signature.trim().chars().count() > 140 { "…" } else { "" };
                meta.push(if en {
                    format!("Bio: {}{suffix}", escape_html(&sig))
                } else {
                    format!("签名：{}{suffix}", escape_html(&sig))
                });
            }
        }
        if !has_alias && !friend_wxid.trim().is_empty() && !friend_wxid.contains('@') {
            meta.push(if en {
                format!("WeChat ID: <code>{}</code>", escape_html(friend_wxid.trim()))
            } else {
                format!("微信号：<code>{}</code>", escape_html(friend_wxid.trim()))
            });
        }
        if !meta.is_empty() {
            lines.push(String::new());
            lines.extend(meta);
        }
        let html = lines.join("\n");
        let reply_markup = if !friend_wxid.trim().is_empty()
            && (!friend_wxid.contains('@') || friend_wxid.ends_with("@openim"))
            && format!("rmk:{friend_wxid}").len() <= 64
        {
            Some(InlineKeyboardMarkup::single_row(vec![
                InlineButton::callback(
                    if en { "✏️ Edit Remark" } else { "✏️ 修改备注" },
                    format!("rmk:{friend_wxid}"),
                )
                .with_style("primary"),
            ]))
        } else {
            None
        };
        let opts = SendOptions {
            topic_id,
            reply_markup,
            raw_wechat_content: true,
            ..Default::default()
        };
        let avatar_url = contact
            .as_ref()
            .map(|c| c.avatar_url.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                profile
                    .as_ref()
                    .map(|p| p.avatar_url.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        if !avatar_url.is_empty() && bridge_core::visible_utf16_len(&html) <= 1024 {
            let big_url = large_wechat_avatar_url(&avatar_url);
            let avatar_bytes = match self.wx.download_url_bytes(&big_url).await {
                Ok(b) if !b.is_empty() => Ok(b),
                _ if big_url != avatar_url => self.wx.download_url_bytes(&avatar_url).await,
                err => err,
            };
            if let Ok(bytes) = avatar_bytes
                && !bytes.is_empty()
                && bytes.len() <= 5 * 1024 * 1024
                && self
                    .tg
                    .send_photo(target_chat, "friend.jpg", bytes, Some(&html), &opts)
                    .await
                    .is_ok()
            {
                return true;
            }
        }
        self.tg.send_message(target_chat, &html, &opts).await.is_ok()
    }

}

