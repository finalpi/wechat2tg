use super::*;

const MAX_RECALL_MEDIA_CACHE: usize = 1000;

struct InFlightDeliveryGuard {
    map: InFlightDeliveryMap,
    key: (String, String),
    notify: Arc<tokio::sync::Notify>,
}

impl Drop for InFlightDeliveryGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.map.lock()
            && guard
                .get(&self.key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.notify))
        {
            guard.remove(&self.key);
        }
        self.notify.notify_waiters();
    }
}

fn extract_tg_spoiler_media(msg: &telegram::TgMessage) -> Option<(&'static str, String)> {
    if let Some(best) = msg.photo.as_deref().and_then(|p| p.last())
        && !best.file_id.is_empty()
    {
        return Some(("photo", best.file_id.clone()));
    }
    if let Some(video) = msg.video.as_ref()
        && !video.file_id.is_empty()
    {
        return Some(("video", video.file_id.clone()));
    }
    if let Some(anim) = msg.animation.as_ref()
        && !anim.file_id.is_empty()
    {
        return Some(("animation", anim.file_id.clone()));
    }
    None
}

impl Bridge {
    fn track_in_flight_delivery(&self, item: &OutboxItem) -> Option<InFlightDeliveryGuard> {
        if item.dedup_key.starts_with("recall:")
            || item.wx_msg_id.is_empty()
            || item.wx_msg_id == "0"
        {
            return None;
        }
        let key = (item.wx_conversation_id.clone(), item.wx_msg_id.clone());
        let notify = Arc::new(tokio::sync::Notify::new());
        if let Ok(mut guard) = self.in_flight_wx_deliveries.lock() {
            guard.insert(key.clone(), Arc::clone(&notify));
        }
        Some(InFlightDeliveryGuard {
            map: Arc::clone(&self.in_flight_wx_deliveries),
            key,
            notify,
        })
    }

    async fn wait_in_flight_delivery(&self, wx_conv_id: &str, wx_msg_id: &str) {
        if wx_conv_id.is_empty() || wx_msg_id.is_empty() || wx_msg_id == "0" {
            return;
        }
        let notified = {
            let Ok(guard) = self.in_flight_wx_deliveries.lock() else {
                return;
            };
            guard
                .get(&(wx_conv_id.to_string(), wx_msg_id.to_string()))
                .map(|n| Arc::clone(n).notified_owned())
        };
        if let Some(fut) = notified {
            let _ = tokio::time::timeout(Duration::from_secs(15), fut).await;
        }
    }

    fn remember_recall_media(&self, chat_id: i64, msg: &telegram::TgMessage) {
        if msg.message_id <= 0 {
            return;
        }
        let Some((kind, file_id)) = extract_tg_spoiler_media(msg) else {
            return;
        };
        let Ok(mut cache) = self.recall_media_cache.lock() else {
            return;
        };
        let key = (chat_id, msg.message_id);
        cache.retain(|(k, _)| *k != key);
        if cache.len() >= MAX_RECALL_MEDIA_CACHE {
            cache.pop_front();
        }
        cache.push_back((key, (kind.to_string(), file_id)));
    }

    fn lookup_recall_media(&self, chat_id: i64, msg_id: i64) -> Option<(String, String)> {
        let cache = self.recall_media_cache.lock().ok()?;
        cache
            .iter()
            .rev()
            .find(|((c, m), _)| *c == chat_id && *m == msg_id)
            .map(|(_, v)| v.clone())
    }

    /// Processes due outbox items with persistent retry & backoff.
    pub async fn drain_outbox_once(self: &Arc<Self>, pool: &mut tokio::task::JoinSet<()>) {
        while let Some(result) = pool.try_join_next() {
            if let Err(e) = result {
                error!(%e,"delivery worker failed");
            }
        }
        let available = 8usize.saturating_sub(pool.len());
        if available == 0 {
            return;
        }
        let now = Utc::now().timestamp();
        let items = match self.store.claim_due_outbox(now, available as i64).await {
            Ok(list) => list,
            Err(err) => {
                error!(%err, "failed to claim due outbox items");
                return;
            }
        };
        for item in items {
            let bridge = Arc::clone(self);
            pool.spawn(async move { bridge.send_claimed(item).await });
        }
    }

    pub(super) async fn recover_dead_topic(&self, item: &mut OutboxItem, err_desc: &str) -> bool {
        let Some(old_tid) = item.tg_topic_id else {
            return false;
        };
        let _guard = self.group_create_lock.write().await;
        let Ok(Some(mut binding)) = self
            .store
            .get_binding_by_tg(item.tg_chat_id, Some(old_tid))
            .await
        else {
            return false;
        };
        if binding.wxid != item.wx_conversation_id {
            return false;
        }
        let lower = err_desc.to_ascii_lowercase();
        let forum_deleted = lower.contains("chat not found")
            || lower.contains("bot was kicked")
            || lower.contains("bot is not a member")
            || lower.contains("group chat was deactivated")
            || (lower.contains("supergroup") && lower.contains("deactivated"))
            || lower.contains("channel_invalid")
            || lower.contains("channel_private")
            || lower.contains("chat_id_invalid");
        let rt_mode = self.runtime_cfg.read().await.forum_topics_mode.clone();
        let old_chat_id = item.tg_chat_id;
        // Prefer the dead forum's exact stored category (`forum:*` / `official_forum_chat_id` / `active-topic:{wxid}`)
        // before falling back to live `is_official_account` classification (`v6:ChatForumService.ts:347-370`).
        let mut stored_cat: Option<&'static str> = None;
        for key in ["official", "room", "contact", "unified"] {
            if let Ok(Some(v)) = self.store.get_kv(&format!("forum:{key}")).await
                && v.trim().parse::<i64>().ok() == Some(old_chat_id)
            {
                stored_cat = Some(key);
                break;
            }
        }
        if stored_cat.is_none()
            && self
                .store
                .get_official_forum_chat_id()
                .await
                .ok()
                .flatten()
                == Some(old_chat_id)
        {
            stored_cat = Some("official");
        }
        if stored_cat.is_none()
            && let Ok(Some(active_cat)) = self
                .store
                .get_kv(&format!("active-topic:{}", binding.wxid))
                .await
        {
            stored_cat = match active_cat.trim() {
                "official" => Some("official"),
                "room" => Some("room"),
                "contact" => Some("contact"),
                "unified" => Some("unified"),
                _ => None,
            };
        }
        let official = if stored_cat == Some("official")
            || binding.wxid == "app"
            || binding.wxid.ends_with("@app")
        {
            true
        } else if binding.is_room || binding.wxid.ends_with("@openim") {
            false
        } else {
            let cached = self
                .store
                .get_contact(&binding.wxid)
                .await
                .ok()
                .flatten()
                .and_then(|c| is_official_verify_flag(c.verify_flag));
            if let Some(f) = cached {
                f
            } else if let Some(wx) = self.active_wxid().await {
                self.is_official_account(&wx, &binding.wxid, false).await == Some(true)
            } else {
                false
            }
        };
        let cat = stored_cat
            .or_else(|| self.forum_for(official, binding.is_room, &rt_mode))
            .unwrap_or(if official { "official" } else { "unified" });
        if forum_deleted {
            // Respect explicitly pinned `*_FORUM_CHAT_ID` settings: never silently replace a user-pinned forum.
            let env_key = format!(
                "{}_FORUM_CHAT_ID",
                if cat == "official" {
                    "OFFICIAL_ACCOUNT".to_string()
                } else {
                    cat.to_uppercase()
                }
            );
            let pinned_id = bridge_webui::v6_setting(self.store.as_ref(), &env_key)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .or_else(|| (cat == "unified").then_some(self.cfg.tg_forum_chat_id).flatten());
            if pinned_id == Some(old_chat_id) {
                warn!(
                    chat_id = old_chat_id,
                    env_key = %env_key,
                    "configured pinned forum chat is unreachable; refusing to silently replace it"
                );
                return false;
            }
            for key in ["contact", "room", "official", "unified"] {
                let kv_key = format!("forum:{key}");
                if let Ok(Some(v)) = self.store.get_kv(&kv_key).await
                    && v.parse::<i64>().ok() == Some(item.tg_chat_id)
                {
                    let _ = self.store.set_kv(&kv_key, "").await;
                }
            }
            if self
                .store
                .get_official_forum_chat_id()
                .await
                .ok()
                .flatten()
                == Some(item.tg_chat_id)
            {
                let _ = self.store.save_official_forum_chat_id(0).await;
            }
        }
        if let Some(account) = self.active_wxid().await {
            let intent_key = format!("topic-intent:{account}:{}:{}", item.tg_chat_id, binding.wxid);
            let _ = self.store.set_kv(&intent_key, "").await;
        }
        let Ok((new_chat, new_topic)) = self.new_topic(cat, &binding.title, &binding.wxid).await
        else {
            return false;
        };
        binding.tg_chat_id = new_chat;
        binding.tg_topic_id = Some(new_topic);
        binding.updated_at = Utc::now().timestamp();
        if self.store.upsert_binding(&binding).await.is_err() {
            return false;
        }
        let _ = self
            .store
            .set_kv(&format!("active-topic:{}", binding.wxid), cat)
            .await;
        if let Ok(raw_b) = serde_json::to_string(&binding) {
            let _ = self
                .store
                .set_kv(&format!("route:{cat}:{}", binding.wxid), &raw_b)
                .await;
        }
        if official {
            let _ = self
                .store
                .upsert_official_topic(&binding.wxid, new_chat, new_topic, &binding.title)
                .await;
        }
        let _ = self
            .store
            .update_outbox_destination(item.id, new_chat, Some(new_topic))
            .await;
        if forum_deleted && new_chat != old_chat_id {
            // Clean up sibling bindings pointing at the deleted forum chat so future messages recreate topics cleanly,
            // while preserving any folded `route:standalone:{wxid}` snapshot for `/orphans` protection & `/popout`.
            if let Ok(all_bindings) = self.store.list_bindings().await {
                for sib in all_bindings {
                    if sib.tg_chat_id == old_chat_id && sib.wxid != binding.wxid {
                        let stand_key = format!("route:standalone:{}", sib.wxid);
                        let prev_stand = self.store.get_kv(&stand_key).await.ok().flatten();
                        let _ = self.store.delete_binding(&sib.wxid).await;
                        let _ = self
                            .store
                            .set_kv(&format!("active-topic:{}", sib.wxid), "")
                            .await;
                        let _ = self
                            .store
                            .set_kv(&format!("route:{cat}:{}", sib.wxid), "")
                            .await;
                        if let Some(account) = self.active_wxid().await {
                            let sib_intent =
                                format!("topic-intent:{account}:{old_chat_id}:{}", sib.wxid);
                            let _ = self.store.set_kv(&sib_intent, "").await;
                        }
                        if let Some(raw) = prev_stand.filter(|s| !s.trim().is_empty()) {
                            let _ = self.store.set_kv(&stand_key, &raw).await;
                        }
                    }
                }
            }
        }
        item.tg_chat_id = new_chat;
        item.tg_topic_id = Some(new_topic);
        item.reply_to_tg_msg_id = None;
        warn!(
            wxid = %binding.wxid,
            old_topic = old_tid,
            new_chat,
            new_topic,
            "recovered deleted/closed Telegram forum topic automatically"
        );
        if forum_deleted && new_chat != old_chat_id {
            let owner = self.owner_id();
            if owner > 0 {
                let en = self.is_en().await;
                let msg_text = if en {
                    format!(
                        "⚠️ Original forum group unavailable (<code>{}</code>). Automatically recreated a new forum group (<code>{}</code>) and migrated <b>{}</b>.",
                        old_chat_id,
                        new_chat,
                        escape_html(&binding.title)
                    )
                } else {
                    format!(
                        "⚠️ 原话题群不可用（<code>{}</code>），已自动重建新话题群（<code>{}</code>）并迁移「<b>{}</b>」。",
                        old_chat_id,
                        new_chat,
                        escape_html(&binding.title)
                    )
                };
                let _ = self
                    .tg
                    .send_message(owner, &msg_text, &SendOptions::default())
                    .await;
            }
        }
        true
    }

    pub(super) async fn send_claimed(self: &Arc<Self>, mut item: OutboxItem) {
        let _in_flight = self.track_in_flight_delivery(&item);
        if !item.dedup_key.starts_with("recall:") {
            self.unarchive_chat_id_if_needed(item.tg_chat_id, item.tg_topic_id.is_some())
                .await;
        }
        let mut outcome = self.deliver_outbox_item(&item).await;
        // If another concurrent item just rebuilt a dead topic/binding, follow the new enabled route once
        // (never rewrite original-route `recall:` items).
        if !item.dedup_key.starts_with("recall:")
            && let Err(TelegramError::Api { code: 409, .. }) = outcome
            && let Ok(Some(fresh)) = self
                .store
                .get_binding_by_wxid(&item.wx_conversation_id)
                .await
            && fresh.enabled
            && (fresh.tg_chat_id != item.tg_chat_id || fresh.tg_topic_id != item.tg_topic_id)
        {
            item.tg_chat_id = fresh.tg_chat_id;
            item.tg_topic_id = fresh.tg_topic_id;
            item.reply_to_tg_msg_id = None;
            let _ = self
                .store
                .update_outbox_destination(item.id, fresh.tg_chat_id, fresh.tg_topic_id)
                .await;
            self.unarchive_chat_id_if_needed(item.tg_chat_id, item.tg_topic_id.is_some())
                .await;
            outcome = self.deliver_outbox_item(&item).await;
        }
        if let Err(TelegramError::Api {
            code: 400 | 403,
            ref description,
        }) = outcome
        {
            let lower = description.to_ascii_lowercase();
            if let Some(tid) = item.tg_topic_id {
                if lower.contains("topic_closed") {
                    if self.tg.reopen_forum_topic(item.tg_chat_id, tid).await.is_ok() {
                        outcome = self.deliver_outbox_item(&item).await;
                    }
                } else if lower.contains("message thread not found")
                    || lower.contains("topic_deleted")
                    || lower.contains("chat not found")
                    || lower.contains("bot was kicked")
                    || lower.contains("bot is not a member")
                    || lower.contains("group chat was deactivated")
                    || (lower.contains("supergroup") && lower.contains("deactivated"))
                    || lower.contains("channel_invalid")
                    || lower.contains("channel_private")
                    || lower.contains("chat_id_invalid")
                {
                    let desc_owned = description.clone();
                    if self.recover_dead_topic(&mut item, &desc_owned).await {
                        outcome = self.deliver_outbox_item(&item).await;
                    }
                }
            } else if item.tg_chat_id < 0
                && (lower.contains("bot was kicked")
                    || lower.contains("bot is not a member")
                    || lower.contains("chat not found")
                    || lower.contains("group chat was deactivated")
                    || (lower.contains("supergroup") && lower.contains("deactivated")))
            {
                let _g = self.group_create_lock.write().await;
                if let Ok(Some(cur)) = self
                    .store
                    .get_binding_by_tg(item.tg_chat_id, None)
                    .await
                    && cur.wxid == item.wx_conversation_id
                {
                    let _ = self.store.delete_binding(&cur.wxid).await;
                    self.forget_route(&cur).await;
                    warn!(
                        wxid = %cur.wxid,
                        chat_id = item.tg_chat_id,
                        "deleted dead standalone Telegram group binding after 403/deactivated"
                    );
                }
            }
        }
        if let Err(err) = outcome {
            crate::notify::telegram_delivery_failure(item.attempts.max(1) as u32);
            let err_msg = err.to_string();
            if err.delivery_uncertain() {
                warn!(
                    outbox_id = item.id,
                    "Telegram delivery unconfirmed; pausing automatic replay"
                );
                self.sender_streak.reset(item.tg_chat_id, item.tg_topic_id);
                if let Err(e) = self.store.mark_outbox_unknown(item.id, &err_msg).await {
                    error!(%e,"could not save uncertain Telegram delivery");
                } else {
                    let target_remote = item
                        .dedup_key
                        .strip_prefix("recall:")
                        .and_then(|rest| rest.rsplit_once(':').map(|(_, id)| id))
                        .filter(|id| !id.is_empty() && *id != "0")
                        .unwrap_or(item.wx_msg_id.as_str());
                    let row_opt = self
                        .store
                        .get_inbox_by_remote(&item.wx_conversation_id, target_remote)
                        .await
                        .ok()
                        .flatten();
                    if let (Some(wui), Some(row)) = (&self.webui_state, &row_opt) {
                        wui.publish_event(WebUiEvent::Message {
                            message: Box::new(row.clone()),
                        });
                    }
                    if let Ok(parsed_payload) =
                        serde_json::from_str::<bridge_core::OutboxPayloadEnvelope>(&item.payload_json)
                            .map(|e| e.payload)
                            .or_else(|_| serde_json::from_str::<TelegramDeliveryPayload>(&item.payload_json))
                    {
                        let spool_meta = match &parsed_payload {
                            TelegramDeliveryPayload::SpoolDocument {
                                spool_id,
                                file_name,
                                ..
                            } => Some((spool_id.as_str(), file_name.as_str(), "wfd:row:")),
                            TelegramDeliveryPayload::SpoolVideo {
                                spool_id,
                                file_name,
                                ..
                            } => Some((spool_id.as_str(), file_name.as_str(), "wmr:row:")),
                            _ => None,
                        };
                        if let Some(sid) = parsed_payload.spool_id()
                            && let Ok(path) = spool_path(sid)
                        {
                            let _ = tokio::fs::remove_file(path).await;
                        }
                        if let Some((_spool_id, file_name, retry_prefix)) = spool_meta
                            && let Some(row) = row_opt
                        {
                            let en = self.is_en().await;
                            let notice_opts = SendOptions {
                                topic_id: item.tg_topic_id,
                                reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        if en { "🔄 Retry Download" } else { "🔄 重试下载" },
                                        format!("{retry_prefix}{}", row.id),
                                    )
                                    .with_style("primary"),
                                ])),
                                ..Default::default()
                            };
                            let notice_caption = if en {
                                format!(
                                    "⚠️ <b>Large file upload status unconfirmed</b> ({}). Please check before deciding whether to retry.",
                                    escape_html(file_name)
                                )
                            } else {
                                format!(
                                    "⚠️ <b>大文件上传状态未确认</b>（{}），请核对后再决定是否重试。",
                                    escape_html(file_name)
                                )
                            };
                            if self
                                .tg
                                .send_document(
                                    item.tg_chat_id,
                                    file_name,
                                    PLACEHOLDER_FILE_BYTES.to_vec(),
                                    Some(&notice_caption),
                                    &notice_opts,
                                )
                                .await
                                .is_err()
                            {
                                let _ = self
                                    .tg
                                    .send_message(item.tg_chat_id, &notice_caption, &notice_opts)
                                    .await;
                            }
                        }
                    }
                }
            } else {
                let live_tg_retries = bridge_webui::v6_setting(self.store.as_ref(), "SEND_TO_TG_MAX_RETRIES")
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .filter(|&v| v >= 0)
                    .unwrap_or(self.cfg.tg_retries);
                let live_tg_delay = bridge_webui::v6_setting(self.store.as_ref(), "SEND_TO_TG_RETRY_DELAY")
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .filter(|&v| v >= 100)
                    .unwrap_or(self.cfg.tg_retry_delay_ms);
                if let Some(delay) = crate::delivery::retry_in(
                    &err,
                    item.attempts,
                    live_tg_retries,
                    live_tg_delay,
                ) {
                    warn!(outbox_id = item.id, attempts = item.attempts, delay, err = %err_msg, "retrying outbox delivery");
                    let _ = self
                        .store
                        .mark_outbox_retry(
                            item.id,
                            Utc::now().timestamp().saturating_add(delay),
                            &err_msg,
                        )
                        .await;
                } else {
                    error!(outbox_id = item.id, attempts = item.attempts, err = %err_msg, "outbox delivery permanently failed");
                    self.sender_streak.reset(item.tg_chat_id, item.tg_topic_id);
                    if self
                    .store
                    .mark_outbox_failed(item.id, &err_msg)
                    .await
                    .is_ok()
                {
                    let target_remote = item
                        .dedup_key
                        .strip_prefix("recall:")
                        .and_then(|rest| rest.rsplit_once(':').map(|(_, id)| id))
                        .filter(|id| !id.is_empty() && *id != "0")
                        .unwrap_or(item.wx_msg_id.as_str());
                    let row_opt = self
                        .store
                        .get_inbox_by_remote(&item.wx_conversation_id, target_remote)
                        .await
                        .ok()
                        .flatten();
                    if let (Some(wui), Some(row)) = (&self.webui_state, &row_opt) {
                        wui.publish_event(WebUiEvent::Message {
                            message: Box::new(row.clone()),
                        });
                    }
                    if let Ok(parsed_payload) =
                        serde_json::from_str::<bridge_core::OutboxPayloadEnvelope>(&item.payload_json)
                            .map(|e| e.payload)
                            .or_else(|_| serde_json::from_str::<TelegramDeliveryPayload>(&item.payload_json))
                    {
                        let spool_meta = match &parsed_payload {
                            TelegramDeliveryPayload::SpoolDocument {
                                spool_id,
                                file_name,
                                ..
                            } => Some((spool_id.as_str(), file_name.as_str(), "wfd:row:")),
                            TelegramDeliveryPayload::SpoolVideo {
                                spool_id,
                                file_name,
                                ..
                            } => Some((spool_id.as_str(), file_name.as_str(), "wmr:row:")),
                            _ => None,
                        };
                        if let Some(sid) = parsed_payload.spool_id()
                            && let Ok(path) = spool_path(sid)
                        {
                            let _ = tokio::fs::remove_file(path).await;
                        }
                        if let Some((_spool_id, file_name, retry_prefix)) = spool_meta
                            && let Some(row) = row_opt
                        {
                            let en = self.is_en().await;
                            let notice_opts = SendOptions {
                                topic_id: item.tg_topic_id,
                                reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                                    InlineButton::callback(
                                        if en { "🔄 Retry Download" } else { "🔄 重试下载" },
                                        format!("{retry_prefix}{}", row.id),
                                    )
                                    .with_style("primary"),
                                ])),
                                ..Default::default()
                            };
                            let notice_caption = if en {
                                format!(
                                    "⚠️ <b>Large file upload failed</b> ({}). Tap the button below to re-download and send.",
                                    escape_html(file_name)
                                )
                            } else {
                                format!(
                                    "⚠️ <b>大文件上传失败</b>（{}），可点击下方按钮重新下载发送。",
                                    escape_html(file_name)
                                )
                            };
                            if self
                                .tg
                                .send_document(
                                    item.tg_chat_id,
                                    file_name,
                                    PLACEHOLDER_FILE_BYTES.to_vec(),
                                    Some(&notice_caption),
                                    &notice_opts,
                                )
                                .await
                                .is_err()
                            {
                                let _ = self
                                    .tg
                                    .send_message(item.tg_chat_id, &notice_caption, &notice_opts)
                                    .await;
                            }
                        }
                    }
                }
                }
            }
        }
    }

    pub(super) async fn deliver_outbox_item(
        self: &Arc<Self>,
        item: &OutboxItem,
    ) -> Result<(), TelegramError> {
        let _route = self.group_create_lock.read().await;
        self.ensure_sending(item).await?;
        if !item.dedup_key.starts_with("recall:")
            && !item.wx_msg_id.is_empty()
            && item.wx_msg_id != "0"
            && self
                .store
                .get_inbox_by_remote(&item.wx_conversation_id, &item.wx_msg_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|row| row.telegram_status.as_deref() == Some("synced"))
        {
            if let Ok(parsed_payload) =
                serde_json::from_str::<bridge_core::OutboxPayloadEnvelope>(&item.payload_json)
                    .map(|e| e.payload)
                    .or_else(|_| serde_json::from_str::<TelegramDeliveryPayload>(&item.payload_json))
                && let Some(spool_id) = parsed_payload.spool_id()
                && let Ok(path) = spool_path(spool_id)
            {
                let _ = tokio::fs::remove_file(path).await;
            }
            let _ = self.store.mark_outbox_sent(item.id).await;
            return Ok(());
        }
        let current = self
            .store
            .get_binding_by_tg(item.tg_chat_id, item.tg_topic_id)
            .await
            .map_err(|_| TelegramError::Preparation("binding lookup failed".into()))?;
        let route_allowed = if item.dedup_key.starts_with("recall:") {
            // Recall notices intentionally follow the original delivered chat/topic even after
            // fold/popout (`v6:TelegramBotClient.ts:1283-1291`), as long as the conversation exists.
            current.is_some_and(|b| b.wxid == item.wx_conversation_id && b.enabled)
                || self
                    .store
                    .get_binding_by_wxid(&item.wx_conversation_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|b| b.enabled)
        } else {
            current.is_some_and(|b| b.wxid == item.wx_conversation_id && b.enabled)
        };
        if !route_allowed {
            return Err(TelegramError::Api {
                code: 409,
                description: "destination changed or disabled".into(),
            });
        }
        let mut envelope: bridge_core::OutboxPayloadEnvelope =
            serde_json::from_str(&item.payload_json).map_err(|e| TelegramError::Api {
                code: 400,
                description: format!("corrupt outbox payload: {e}"),
            })?;
        let compatible = self.compatible_display(item.tg_chat_id).await;
        // For recall notices queued while the original message was still uploading (`'sending'`),
        // dynamically re-resolve `message_links` at delivery time (`v6:TelegramBotClient.ts:1285-1290`)
        // so the recall notice natively replies to the just-delivered Telegram message.
        let resolved_reply_id = if item.reply_to_tg_msg_id.is_some() {
            item.reply_to_tg_msg_id
        } else if let Some(target_msg_id) = item
            .dedup_key
            .strip_prefix("recall:")
            .and_then(|rest| rest.rsplit_once(':').map(|(_, id)| id))
            .filter(|id| !id.is_empty() && *id != "0")
        {
            self.store
                .find_link_by_wx_msg_id(target_msg_id)
                .await
                .ok()
                .flatten()
                .filter(|l| {
                    l.tg_chat_id == item.tg_chat_id
                        && l.tg_topic_id == item.tg_topic_id
                        && l.tg_message_id > 0
                })
                .map(|l| l.tg_message_id)
        } else {
            None
        };
        let delivery_streak = envelope.streak.clone();
        let mut switched_peer_header = false;
        if let Some(ref meta) = delivery_streak {
            if !meta.switch_prefix.is_empty()
                && self
                    .sender_streak
                    .last_was_self_fallback(item.tg_chat_id, item.tg_topic_id)
            {
                envelope.prepend_streak_prefix(&meta.switch_prefix);
                switched_peer_header = true;
            } else if meta.collapsible
                && self.sender_streak.should_collapse(
                    item.tg_chat_id,
                    item.tg_topic_id,
                    &meta.sender_id,
                    &meta.prefix,
                    resolved_reply_id.is_some(),
                    self.runtime_cfg.read().await.collapse_consecutive_sender,
                )
            {
                envelope.strip_streak_prefix(&meta.prefix);
            }
        }
        let payload = envelope.payload;
        let base_opts = SendOptions {
            topic_id: item.tg_topic_id,
            reply_to_message_id: resolved_reply_id,
            reply_markup: None,
            disable_link_preview: Some(true),
            raw_wechat_content: true,
            ..Default::default()
        };

        let emoji_enabled_cfg = bridge_webui::v6_setting(
            self.store.as_ref(),
            "WECHAT_CUSTOM_EMOJI_ENABLED",
        )
        .await
        .ok()
        .flatten()
        .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
        .unwrap_or(true);
        let use_custom_emoji = self
            .effective_custom_emoji_for_chat(item.tg_chat_id, !compatible && emoji_enabled_cfg)
            .await;
        let fallback_links = self.resolve_emoji_fallback_links().await;
        let render_caption_fallback = |c: &str| -> String {
            let fb = bridge_core::render_wechat_emoji_fallback_html(c, fallback_links);
            if bridge_core::visible_utf16_len(&fb) > 1024 {
                bridge_core::strip_telegram_custom_emoji(c)
            } else {
                fb
            }
        };
        let render_caption = |cap: Option<String>| -> Option<String> {
            cap.map(|c| {
                let rendered = bridge_core::render_wechat_emoji_html_with_fallback(
                    &c,
                    use_custom_emoji,
                    fallback_links,
                    Some(1024),
                );
                if rendered.contains("<tg-emoji") && bridge_core::visible_utf16_len(&rendered) > 1024
                {
                    bridge_core::strip_telegram_custom_emoji(&rendered)
                } else {
                    rendered
                }
            })
        };
        let split_long_caption = |cap: Option<String>| -> (Option<String>, Option<String>) {
            match cap {
                Some(c) if bridge_core::visible_utf16_len(&c) > 1024 => (None, Some(c)),
                other => (other, None),
            }
        };

        let mut delivered_path = None;
        let mut in_place_recall_edited = false;
        let mut expected_chat_id = item.tg_chat_id;
        let mut pending_auto_wfd_token: Option<String> = None;
        let sent = match payload {
            TelegramDeliveryPayload::SpoolDocument {
                caption_html,
                file_name,
                spool_id,
            } => {
                let path = spool_path(&spool_id).map_err(|e| TelegramError::Api {
                    code: 400,
                    description: e.to_string(),
                })?;
                let bot = self
                    .bot_mtproto
                    .as_ref()
                    .ok_or_else(|| TelegramError::Preparation("Bot MTProto offline".into()))?;
                let file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|e| TelegramError::Preparation(e.to_string()))?;
                let size = file
                    .metadata()
                    .await
                    .map_err(|e| TelegramError::Preparation(e.to_string()))?
                    .len() as usize;
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let caption_fb = caption_rendered.as_deref().map(render_caption_fallback);
                let (id, emoji_stripped) = bot
                    .send_large_stream_checked(
                        item.tg_chat_id,
                        item.tg_topic_id.map(|n| n as i32),
                        resolved_reply_id.map(|n| n as i32),
                        &file_name,
                        file,
                        size,
                        caption_rendered.as_deref(),
                        caption_fb.as_deref(),
                        false,
                        false,
                        None,
                        None,
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| classify_mtproto_upload_error(&e))?;
                if emoji_stripped {
                    self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                    let cache_json = self.tg.export_custom_emoji_cache().to_string();
                    let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                }
                delivered_path = Some(path);
                let sent_msg = synthetic_tg_message(id, item.tg_chat_id);
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::SpoolVideo {
                caption_html,
                file_name,
                spool_id,
                duration_sec,
                width,
                height,
                thumb_b64,
            } => {
                let path = spool_path(&spool_id).map_err(|e| TelegramError::Api {
                    code: 400,
                    description: e.to_string(),
                })?;
                let bot = self
                    .bot_mtproto
                    .as_ref()
                    .ok_or_else(|| TelegramError::Preparation("Bot MTProto offline".into()))?;
                let file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|e| TelegramError::Preparation(e.to_string()))?;
                let size = file
                    .metadata()
                    .await
                    .map_err(|e| TelegramError::Preparation(e.to_string()))?
                    .len() as usize;
                let thumb = thumb_b64.and_then(|s| B64.decode(s).ok());
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let caption_fb = caption_rendered.as_deref().map(render_caption_fallback);
                let (id, emoji_stripped) = bot
                    .send_large_stream_checked(
                        item.tg_chat_id,
                        item.tg_topic_id.map(|n| n as i32),
                        resolved_reply_id.map(|n| n as i32),
                        &file_name,
                        file,
                        size,
                        caption_rendered.as_deref(),
                        caption_fb.as_deref(),
                        false,
                        true,
                        duration_sec,
                        width,
                        height,
                        thumb,
                    )
                    .await
                    .map_err(|e| classify_mtproto_upload_error(&e))?;
                if emoji_stripped {
                    self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                    let cache_json = self.tg.export_custom_emoji_cache().to_string();
                    let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                }
                delivered_path = Some(path);
                let sent_msg = synthetic_tg_message(id, item.tg_chat_id);
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::HtmlText {
                html,
                buttons,
                enable_link_preview,
                raw_wechat_content,
            } => {
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                opts.disable_link_preview = Some(!enable_link_preview);
                opts.raw_wechat_content = raw_wechat_content;
                self.deliver_text_parts(item, &html, &opts, use_custom_emoji)
                    .await?
            }
            TelegramDeliveryPayload::RichRecord {
                buttons,
                fallback_buttons,
                rich_html,
                compat_html,
                inline_photos,
            } => {
                let mut rich_opts = base_opts.clone();
                rich_opts.reply_markup = outbox_buttons_to_markup(&buttons);
                let mut fallback_opts = base_opts.clone();
                let fb_btns = if fallback_buttons.is_empty() {
                    &buttons
                } else {
                    &fallback_buttons
                };
                fallback_opts.reply_markup = outbox_buttons_to_markup(fb_btns);
                if compat_html.to_ascii_lowercase().contains("<a href=\"http") {
                    fallback_opts.disable_link_preview = Some(false);
                }
                let started = self
                    .store
                    .get_kv(&crate::delivery::checkpoint_key(item.id))
                    .await
                    .map_err(crate::delivery::preparation)?
                    .is_some_and(|s| !s.is_empty());
                if self.cfg.rich_messages_enabled
                    && !rich_html.is_empty()
                    && !compatible
                    && !started
                    && !self.tg.is_rich_rejected(item.tg_chat_id)
                {
                    let attachments: Vec<RichMediaAttachment> = inline_photos
                        .into_iter()
                        .filter_map(|p| {
                            Some(RichMediaAttachment {
                                id: p.id,
                                file_name: p.file_name,
                                bytes: B64.decode(p.data_b64).ok()?,
                            })
                        })
                        .collect();
                    match self
                        .tg
                        .send_rich_message(item.tg_chat_id, &rich_html, &attachments, &rich_opts)
                        .await
                    {
                        Ok(m) => m,
                        Err(ref err) if telegram::is_rich_rejected_err(err) => {
                            self.tg.reject_rich(item.tg_chat_id);
                            self.deliver_text_parts(
                                item,
                                &compat_html,
                                &fallback_opts,
                                use_custom_emoji,
                            )
                            .await?
                        }
                        Err(TelegramError::Api { code: 400, .. })
                            if rich_html.contains("<tg-time") =>
                        {
                            let stripped = bridge_core::strip_tg_time_tags(&rich_html);
                            match self
                                .tg
                                .send_rich_message(
                                    item.tg_chat_id,
                                    &stripped,
                                    &attachments,
                                    &rich_opts,
                                )
                                .await
                            {
                                Ok(m) => m,
                                Err(
                                    TelegramError::RichUnsupported { .. }
                                    | TelegramError::Api { code: 400, .. },
                                ) => {
                                    self.deliver_text_parts(
                                        item,
                                        &compat_html,
                                        &fallback_opts,
                                        use_custom_emoji,
                                    )
                                    .await?
                                }
                                Err(err) => return Err(err),
                            }
                        }
                        Err(
                            TelegramError::RichUnsupported { .. }
                            | TelegramError::Api { code: 400, .. },
                        ) => {
                            self.deliver_text_parts(
                                item,
                                &compat_html,
                                &fallback_opts,
                                use_custom_emoji,
                            )
                            .await?
                        }
                        Err(err) => return Err(err),
                    }
                } else {
                    self.deliver_text_parts(item, &compat_html, &fallback_opts, use_custom_emoji)
                        .await?
                }
            }
            TelegramDeliveryPayload::Photo {
                caption_html,
                file_name,
                data_b64,
                spool_id,
                buttons,
            } => {
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let (bytes, sp_path) =
                    load_outbox_media_bytes(&data_b64, spool_id.as_deref()).await?;
                if sp_path.is_some() {
                    delivered_path = sp_path;
                }
                let sent_msg = if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let caption_fb = caption_rendered.as_deref().map(render_caption_fallback);
                    let (msg_id, emoji_stripped) = bot_mtp
                        .send_large_file_checked(
                            item.tg_chat_id,
                            item.tg_topic_id.map(|v| v as i32),
                            resolved_reply_id.map(|v| v as i32),
                            &file_name,
                            bytes,
                            caption_rendered.as_deref(),
                            caption_fb.as_deref(),
                            false,
                        )
                        .await
                        .map_err(|e| classify_mtproto_upload_error(&e))?;
                    if emoji_stripped {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    }
                    synthetic_tg_message(msg_id, item.tg_chat_id)
                } else if bytes.len() > 5 * 1024 * 1024 {
                    // Photos > 5 MiB exceed Telegram Bot API sendPhoto limits; fall back to sendDocument cleanly.
                    match self
                        .tg
                        .send_document(
                            item.tg_chat_id,
                            &file_name,
                            bytes.clone(),
                            caption_rendered.as_deref(),
                            &opts,
                        )
                        .await
                    {
                        Ok(m) => {
                            if let Some(ref c) = caption_rendered
                                && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                            {
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = render_caption_fallback(c);
                                let _ = self
                                    .tg
                                    .edit_message_caption_with_pos(
                                        item.tg_chat_id,
                                        m.message_id,
                                        &fb,
                                        &opts,
                                        false,
                                    )
                                    .await;
                            }
                            m
                        }
                        Err(ref err)
                            if telegram::is_custom_emoji_rejected_err(err)
                                && caption_rendered
                                    .as_deref()
                                    .is_some_and(|c| c.contains("<tg-emoji")) =>
                        {
                            self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = caption_rendered.as_deref().map(render_caption_fallback);
                            self.tg
                                .send_document(
                                    item.tg_chat_id,
                                    &file_name,
                                    bytes,
                                    fb.as_deref(),
                                    &opts,
                                )
                                .await?
                        }
                        Err(err) => return Err(err),
                    }
                } else {
                    let send_doc_fallback = |bytes: Vec<u8>, caption: Option<String>| {
                        let file_name = &file_name;
                        let opts = &opts;
                        let tg_chat_id = item.tg_chat_id;
                        async move {
                            match self
                                .tg
                                .send_document(
                                    tg_chat_id,
                                    file_name,
                                    bytes.clone(),
                                    caption.as_deref(),
                                    opts,
                                )
                                .await
                            {
                                Ok(m) => {
                                    if let Some(ref c) = caption
                                        && self.tg.observe_custom_emoji_result(tg_chat_id, c, &m)
                                    {
                                        let cache_json =
                                            self.tg.export_custom_emoji_cache().to_string();
                                        let _ = self
                                            .store
                                            .set_kv("telegram-emoji-probe", &cache_json)
                                            .await;
                                        let fb = render_caption_fallback(c);
                                        let _ = self
                                            .tg
                                            .edit_message_caption_with_pos(
                                                tg_chat_id,
                                                m.message_id,
                                                &fb,
                                                opts,
                                                false,
                                            )
                                            .await;
                                    }
                                    Ok(m)
                                }
                                Err(ref err)
                                    if telegram::is_custom_emoji_rejected_err(err)
                                        && caption
                                            .as_deref()
                                            .is_some_and(|c| c.contains("<tg-emoji")) =>
                                {
                                    self.tg.mark_custom_emoji_rejected(tg_chat_id);
                                    let cache_json =
                                        self.tg.export_custom_emoji_cache().to_string();
                                    let _ = self
                                        .store
                                        .set_kv("telegram-emoji-probe", &cache_json)
                                        .await;
                                    let fb = caption.as_deref().map(render_caption_fallback);
                                    self.tg
                                        .send_document(
                                            tg_chat_id,
                                            file_name,
                                            bytes,
                                            fb.as_deref(),
                                            opts,
                                        )
                                        .await
                                }
                                Err(err) => Err(err),
                            }
                        }
                    };
                    match self
                        .tg
                        .send_photo(
                            item.tg_chat_id,
                            &file_name,
                            bytes.clone(),
                            caption_rendered.as_deref(),
                            &opts,
                        )
                        .await
                    {
                        Ok(m) => {
                            if let Some(ref c) = caption_rendered
                                && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                            {
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = render_caption_fallback(c);
                                let _ = self
                                    .tg
                                    .edit_message_caption(item.tg_chat_id, m.message_id, &fb, &opts)
                                    .await;
                            }
                            m
                        }
                        Err(ref err) if telegram::is_photo_rejected_err(err) => {
                            tracing::info!(
                                outbox_id = item.id,
                                file = %file_name,
                                err = %err,
                                "sendPhoto rejected image dimensions/format; falling back to sendDocument"
                            );
                            send_doc_fallback(bytes, caption_rendered.clone()).await?
                        }
                        Err(ref err)
                            if telegram::is_custom_emoji_rejected_err(err)
                                && caption_rendered
                                    .as_deref()
                                    .is_some_and(|c| c.contains("<tg-emoji")) =>
                        {
                            self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = caption_rendered.as_deref().map(render_caption_fallback);
                            match self
                                .tg
                                .send_photo(
                                    item.tg_chat_id,
                                    &file_name,
                                    bytes.clone(),
                                    fb.as_deref(),
                                    &opts,
                                )
                                .await
                            {
                                Ok(m) => m,
                                Err(ref err2) if telegram::is_photo_rejected_err(err2) => {
                                    tracing::info!(
                                        outbox_id = item.id,
                                        file = %file_name,
                                        err = %err2,
                                        "sendPhoto fallback retry rejected image dimensions/format; falling back to sendDocument"
                                    );
                                    send_doc_fallback(bytes, fb).await?
                                }
                                Err(err2) => return Err(err2),
                            }
                        }
                        Err(err) => return Err(err),
                    }
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::Voice {
                caption_html,
                file_name,
                duration_sec,
                data_b64,
                buttons,
                auto_transcript_talker,
                auto_transcript_inbox_id,
            } => {
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let bytes = B64.decode(data_b64).unwrap_or_default();
                let sent_voice = match self
                    .tg
                    .send_voice(
                        item.tg_chat_id,
                        &file_name,
                        bytes.clone(),
                        duration_sec,
                        caption_rendered.as_deref(),
                        &opts,
                    )
                    .await
                {
                    Ok(m) => {
                        if let Some(ref c) = caption_rendered
                            && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                        {
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = render_caption_fallback(c);
                            let _ = self
                                .tg
                                .edit_message_caption_with_pos(
                                    item.tg_chat_id,
                                    m.message_id,
                                    &fb,
                                    &opts,
                                    false,
                                )
                                .await;
                        }
                        m
                    }
                    Err(ref err)
                        if telegram::is_custom_emoji_rejected_err(err)
                            && caption_rendered
                                .as_deref()
                                .is_some_and(|c| c.contains("<tg-emoji")) =>
                    {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                        let fb = caption_rendered.as_deref().map(render_caption_fallback);
                        self.tg
                            .send_voice(
                                item.tg_chat_id,
                                &file_name,
                                bytes.clone(),
                                duration_sec,
                                fb.as_deref(),
                                &opts,
                            )
                            .await?
                    }
                    Err(err) => return Err(err),
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_voice.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                if let Some(talker) = auto_transcript_talker {
                    let dedup_key = format!("{talker}:{}", item.wx_msg_id);
                    let acquired = {
                        let mut inter = self.interactions.lock().await;
                        inter
                            .wvt_recent
                            .retain(|_, ts| ts.elapsed() < Duration::from_secs(600));
                        if inter.wvt_recent.contains_key(&dedup_key) {
                            false
                        } else {
                            inter
                                .wvt_recent
                                .insert(dedup_key.clone(), std::time::Instant::now());
                            true
                        }
                    };
                    if acquired {
                        let tg = self.tg.clone();
                        let wx = self.wx.clone();
                        let wxid_opt = self.active_wxid().await;
                        let new_msg_id = item.wx_msg_id.clone();
                        let store = self.store.clone();
                        let webui = self.webui_state.clone();
                        let interactions = Arc::clone(&self.interactions);
                        let chat_id = item.tg_chat_id;
                        let topic_id = item.tg_topic_id;
                        let voice_msg_id = sent_voice.message_id;
                        let orig_cap_html = caption_rendered.clone().unwrap_or_default();
                        let filtered_buttons: Vec<Vec<bridge_core::OutboxButton>> = buttons
                            .iter()
                            .map(|row| {
                                row.iter()
                                    .filter(|btn| {
                                        !btn.callback_data
                                            .as_deref()
                                            .is_some_and(|cb| cb.starts_with("wvt:"))
                                    })
                                    .cloned()
                                    .collect::<Vec<_>>()
                            })
                            .filter(|row| !row.is_empty())
                            .collect();
                        let remaining_kb = Some(
                            outbox_buttons_to_markup(&filtered_buttons)
                                .unwrap_or(telegram::InlineKeyboardMarkup { rows: Vec::new() }),
                        );
                        let ogg_bytes = bytes;
                        tokio::spawn(async move {
                            let provider = bridge_webui::v6_setting(
                                store.as_ref(),
                                "VOICE_TRANSCRIPT_PROVIDER",
                            )
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "auto".into())
                            .trim()
                            .to_ascii_lowercase();
                            let tencent_id = bridge_webui::v6_setting(
                                store.as_ref(),
                                "TENCENT_SECRET_ID",
                            )
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                            let tencent_key = bridge_webui::v6_setting(
                                store.as_ref(),
                                "TENCENT_SECRET_KEY",
                            )
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                            let has_tencent =
                                !tencent_id.trim().is_empty() && !tencent_key.trim().is_empty();

                            let mut result: anyhow::Result<String> =
                                Err(anyhow::anyhow!("no transcript provider"));
                            if provider == "tencent" || (provider == "auto" && has_tencent) {
                                result = crate::tencent_asr::transcribe_tencent_asr(
                                    tencent_id.trim(),
                                    tencent_key.trim(),
                                    &ogg_bytes,
                                    "ogg-opus",
                                )
                                .await;
                            }
                            if result.is_err()
                                && provider != "tencent"
                                && let Some(ref wxid) = wxid_opt
                                && !new_msg_id.trim().is_empty()
                            {
                                result = wx.voice_to_text(wxid, &talker, &new_msg_id).await;
                            }

                            match result {
                                Ok(text) if !text.trim().is_empty() => {
                                    let cleaned = text.trim();
                                    let next_cap = if orig_cap_html.trim().is_empty() {
                                        escape_html(cleaned)
                                    } else {
                                        format!("{}\n{}", orig_cap_html.trim(), escape_html(cleaned))
                                    };
                                    let edited = if bridge_core::visible_utf16_len(&next_cap) <= 1024 {
                                        match tg
                                            .edit_message_caption_with_pos(
                                                chat_id,
                                                voice_msg_id,
                                                &next_cap,
                                                &SendOptions {
                                                    reply_markup: remaining_kb.clone(),
                                                    raw_wechat_content: true,
                                                    ..Default::default()
                                                },
                                                false,
                                            )
                                            .await
                                        {
                                            Ok(_) => true,
                                            Err(err)
                                                if err
                                                    .to_string()
                                                    .to_ascii_lowercase()
                                                    .contains("message is not modified") =>
                                            {
                                                true
                                            }
                                            Err(err) => {
                                                warn!(%err, chat_id, voice_msg_id, "auto-transcript edit_message_caption failed");
                                                false
                                            }
                                        }
                                    } else {
                                        false
                                    };
                                    if !edited {
                                        let reply_opts = SendOptions {
                                            topic_id,
                                            reply_to_message_id: Some(voice_msg_id),
                                            disable_link_preview: Some(true),
                                            raw_wechat_content: true,
                                            ..Default::default()
                                        };
                                        let _ = tg
                                            .send_message(
                                                chat_id,
                                                &escape_html(cleaned),
                                                &reply_opts,
                                            )
                                            .await;
                                        if let Some(ref kb) = remaining_kb {
                                            let _ = tg
                                                .edit_message_reply_markup(
                                                    chat_id,
                                                    voice_msg_id,
                                                    Some(kb),
                                                )
                                                .await;
                                        }
                                    }
                                    if let Some(id) = auto_transcript_inbox_id
                                        && let Ok(Some(mut row)) =
                                            store.get_inbox_message(id).await
                                    {
                                        row.body = cleaned.to_string();
                                        let _ = store.insert_inbox_message(&row).await;
                                        if let Some(wui) = webui {
                                            wui.publish_event(WebUiEvent::Message {
                                                message: Box::new(row),
                                            });
                                        }
                                    }
                                }
                                Ok(_) => {
                                    interactions.lock().await.wvt_recent.remove(&dedup_key);
                                }
                                Err(err) => {
                                    interactions.lock().await.wvt_recent.remove(&dedup_key);
                                    warn!(%err, provider = %provider, "auto-transcript failed; manual WeChat voice button remains available");
                                }
                            }
                        });
                    }
                }
                sent_voice
            }
            TelegramDeliveryPayload::Video {
                caption_html,
                file_name,
                duration_sec,
                width,
                height,
                thumb_b64,
                cover_b64,
                data_b64,
                spool_id,
            } => {
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let (bytes, sp_path) =
                    load_outbox_media_bytes(&data_b64, spool_id.as_deref()).await?;
                if sp_path.is_some() {
                    delivered_path = sp_path;
                }
                let thumb_bytes = thumb_b64.and_then(|s| B64.decode(s).ok());
                let cover_bytes = cover_b64.and_then(|s| B64.decode(s).ok());
                let sent_msg = if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let tmp_path = std::env::temp_dir()
                        .join(format!("wx-vid-out-{}.mp4", uuid::Uuid::new_v4()));
                    let written = bytes.len();
                    tokio::fs::write(&tmp_path, &bytes)
                        .await
                        .map_err(|e| TelegramError::Preparation(e.to_string()))?;
                    let file = tokio::fs::File::open(&tmp_path)
                        .await
                        .map_err(|e| TelegramError::Preparation(e.to_string()))?;
                    let caption_fb = caption_rendered.as_deref().map(render_caption_fallback);
                    let res = bot_mtp
                        .send_large_stream_checked(
                            item.tg_chat_id,
                            item.tg_topic_id.map(|v| v as i32),
                            resolved_reply_id.map(|v| v as i32),
                            &file_name,
                            file,
                            written,
                            caption_rendered.as_deref(),
                            caption_fb.as_deref(),
                            false,
                            true,
                            duration_sec,
                            width,
                            height,
                            thumb_bytes.clone().or_else(|| cover_bytes.clone()),
                        )
                        .await
                        .map_err(|e| classify_mtproto_upload_error(&e));
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    let (msg_id, emoji_stripped) = res?;
                    if emoji_stripped {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    }
                    synthetic_tg_message(msg_id, item.tg_chat_id)
                } else {
                    match self
                        .tg
                        .send_video_full(
                            item.tg_chat_id,
                            &file_name,
                            bytes.clone(),
                            duration_sec,
                            width,
                            height,
                            thumb_bytes.clone(),
                            cover_bytes.clone(),
                            caption_rendered.as_deref(),
                            &base_opts,
                        )
                        .await
                    {
                        Ok(m) => {
                            if let Some(ref c) = caption_rendered
                                && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                            {
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = render_caption_fallback(c);
                                let _ = self
                                    .tg
                                    .edit_message_caption(
                                        item.tg_chat_id,
                                        m.message_id,
                                        &fb,
                                        &base_opts,
                                    )
                                    .await;
                            }
                            m
                        }
                        Err(ref err)
                            if telegram::is_custom_emoji_rejected_err(err)
                                && caption_rendered
                                    .as_deref()
                                    .is_some_and(|c| c.contains("<tg-emoji")) =>
                        {
                            self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = caption_rendered.as_deref().map(render_caption_fallback);
                            self.tg
                                .send_video_full(
                                    item.tg_chat_id,
                                    &file_name,
                                    bytes,
                                    duration_sec,
                                    width,
                                    height,
                                    thumb_bytes,
                                    cover_bytes,
                                    fb.as_deref(),
                                    &base_opts,
                                )
                                .await?
                        }
                        Err(err) => return Err(err),
                    }
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::Animation {
                caption_html,
                file_name,
                data_b64,
                spool_id,
            } => {
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let (bytes, sp_path) =
                    load_outbox_media_bytes(&data_b64, spool_id.as_deref()).await?;
                if sp_path.is_some() {
                    delivered_path = sp_path;
                }
                let sent_msg = match self
                    .tg
                    .send_animation(
                        item.tg_chat_id,
                        &file_name,
                        bytes.clone(),
                        caption_rendered.as_deref(),
                        &base_opts,
                    )
                    .await
                {
                    Ok(m) => {
                        if let Some(ref c) = caption_rendered
                            && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                        {
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = render_caption_fallback(c);
                            let _ = self
                                .tg
                                .edit_message_caption(item.tg_chat_id, m.message_id, &fb, &base_opts)
                                .await;
                        }
                        m
                    }
                    Err(ref err)
                        if telegram::is_custom_emoji_rejected_err(err)
                            && caption_rendered
                                .as_deref()
                                .is_some_and(|c| c.contains("<tg-emoji")) =>
                    {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                        let fb = caption_rendered.as_deref().map(render_caption_fallback);
                        self.tg
                            .send_animation(
                                item.tg_chat_id,
                                &file_name,
                                bytes,
                                fb.as_deref(),
                                &base_opts,
                            )
                            .await?
                    }
                    Err(err) => return Err(err),
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::Sticker {
                file_name,
                data_b64,
            } => {
                let bytes = B64.decode(data_b64).unwrap_or_default();
                self.tg
                    .send_sticker(item.tg_chat_id, &file_name, bytes, &base_opts)
                    .await?
            }
            TelegramDeliveryPayload::Venue {
                latitude,
                longitude,
                title,
                address,
                buttons,
            } => {
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                if title.trim().is_empty() && address.trim().is_empty() {
                    self.tg
                        .send_location(item.tg_chat_id, latitude, longitude, &opts)
                        .await?
                } else {
                    self.tg
                        .send_venue(
                            item.tg_chat_id,
                            latitude,
                            longitude,
                            &title,
                            &address,
                            &opts,
                        )
                        .await?
                }
            }
            TelegramDeliveryPayload::Document {
                caption_html,
                file_name,
                data_b64,
                spool_id,
                buttons,
                auto_download_wfd_token,
            } => {
                pending_auto_wfd_token = auto_download_wfd_token;
                let mut opts = base_opts.clone();
                opts.reply_markup = outbox_buttons_to_markup(&buttons);
                let (caption_rendered, overflow_caption) =
                    split_long_caption(render_caption(caption_html));
                let (bytes, sp_path) =
                    load_outbox_media_bytes(&data_b64, spool_id.as_deref()).await?;
                if sp_path.is_some() {
                    delivered_path = sp_path;
                }
                let sent_msg = if bytes.len() > BOT_API_UPLOAD_SAFE_BYTES
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let caption_fb = caption_rendered.as_deref().map(render_caption_fallback);
                    let (msg_id, emoji_stripped) = bot_mtp
                        .send_large_file_checked(
                            item.tg_chat_id,
                            item.tg_topic_id.map(|v| v as i32),
                            resolved_reply_id.map(|v| v as i32),
                            &file_name,
                            bytes,
                            caption_rendered.as_deref(),
                            caption_fb.as_deref(),
                            false,
                        )
                        .await
                        .map_err(|e| classify_mtproto_upload_error(&e))?;
                    if emoji_stripped {
                        self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                        let cache_json = self.tg.export_custom_emoji_cache().to_string();
                        let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                    }
                    synthetic_tg_message(msg_id, item.tg_chat_id)
                } else {
                    match self
                        .tg
                        .send_document(
                            item.tg_chat_id,
                            &file_name,
                            bytes.clone(),
                            caption_rendered.as_deref(),
                            &opts,
                        )
                        .await
                    {
                        Ok(m) => {
                            if let Some(ref c) = caption_rendered
                                && self.tg.observe_custom_emoji_result(item.tg_chat_id, c, &m)
                            {
                                let cache_json = self.tg.export_custom_emoji_cache().to_string();
                                let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                                let fb = render_caption_fallback(c);
                                let _ = self
                                    .tg
                                    .edit_message_caption_with_pos(
                                        item.tg_chat_id,
                                        m.message_id,
                                        &fb,
                                        &opts,
                                        false,
                                    )
                                    .await;
                            }
                            m
                        }
                        Err(ref err)
                            if telegram::is_custom_emoji_rejected_err(err)
                                && caption_rendered
                                    .as_deref()
                                    .is_some_and(|c| c.contains("<tg-emoji")) =>
                        {
                            self.tg.mark_custom_emoji_rejected(item.tg_chat_id);
                            let cache_json = self.tg.export_custom_emoji_cache().to_string();
                            let _ = self.store.set_kv("telegram-emoji-probe", &cache_json).await;
                            let fb = caption_rendered.as_deref().map(render_caption_fallback);
                            self.tg
                                .send_document(
                                    item.tg_chat_id,
                                    &file_name,
                                    bytes,
                                    fb.as_deref(),
                                    &opts,
                                )
                                .await?
                        }
                        Err(err) => return Err(err),
                    }
                };
                if let Some(over) = overflow_caption {
                    let mut text_opts = base_opts.clone();
                    text_opts.reply_to_message_id = Some(sent_msg.message_id);
                    let _ = self
                        .deliver_text_parts(item, &over, &text_opts, use_custom_emoji)
                        .await;
                }
                sent_msg
            }
            TelegramDeliveryPayload::RecallEdit {
                target_wx_msg_id,
                fallback_text,
                is_room,
                en,
            } => {
                // If the original message's upload was already in-flight when recall arrived
                // (e.g. a photo recalled within 2 seconds), wait briefly for it to finish
                // saving its `message_links` + `recall_media_cache` before deciding.
                self.wait_in_flight_delivery(&item.wx_conversation_id, &target_wx_msg_id)
                    .await;

                let mut target_chat = item.tg_chat_id;
                let mut target_topic = item.tg_topic_id;
                let mut target_mid = item.reply_to_tg_msg_id;
                if !target_wx_msg_id.is_empty()
                    && target_wx_msg_id != "0"
                    && let Ok(Some(link)) = self.store.find_link_by_wx_msg_id(&target_wx_msg_id).await
                    && link.wx_conversation_id == item.wx_conversation_id
                {
                    target_chat = link.tg_chat_id;
                    target_topic = link.tg_topic_id;
                    target_mid = Some(link.tg_message_id);
                    expected_chat_id = target_chat;
                }

                if self.cfg.telegram_recall_action == "delete" {
                    if let Some(mid) = target_mid
                        && mid > 0
                        && let Err(e) = self.tg.delete_message(target_chat, mid).await
                    {
                        if e.is_retryable() {
                            return Err(e);
                        }
                        let lower = e.to_string().to_ascii_lowercase();
                        if !lower.contains("message to delete not found")
                            && !lower.contains("message_id_invalid")
                        {
                            warn!(
                                err = %e,
                                target_chat,
                                mid,
                                "failed to delete recalled Telegram message (TELEGRAM_RECALL_ACTION=delete)"
                            );
                        }
                    }
                    self.sender_streak.reset(target_chat, target_topic);
                    in_place_recall_edited = true;
                    let receipt_mid = target_mid.filter(|&m| m > 0).unwrap_or(1);
                    serde_json::from_value::<telegram::TgMessage>(serde_json::json!({
                        "message_id": receipt_mid,
                        "date": Utc::now().timestamp(),
                        "chat": { "id": target_chat, "type": "supergroup" }
                    }))
                    .map_err(|e| {
                        TelegramError::Transport(format!("failed to synthesize recall receipt: {e}"))
                    })?
                } else {
                    let orig_row = if !target_wx_msg_id.is_empty() && target_wx_msg_id != "0" {
                        self.store
                            .get_inbox_by_remote(&item.wx_conversation_id, &target_wx_msg_id)
                            .await
                            .ok()
                            .flatten()
                    } else {
                        None
                    };

                    let mut edited_ok = false;
                    if let Some(mid) = target_mid
                        && mid > 0
                        && let Some(ref orig) = orig_row
                    {
                        let orig_type = orig.msg_type.as_deref().unwrap_or("text");
                        let cached_spoiler_media = self.lookup_recall_media(target_chat, mid);
                        let is_uneditable_kind = cached_spoiler_media.is_none()
                            && matches!(orig_type, "emoji" | "sticker" | "location");
                        if !is_uneditable_kind {
                            let sender_name = orig
                                .sender_name
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("undefined"));
                            let body_text = extract_recall_original_text(orig);
                            let edit_opts = SendOptions {
                                topic_id: target_topic,
                                disable_link_preview: Some(true),
                                reply_markup: None,
                                ..Default::default()
                            };
                            let cap_html = format_recall_spoiler_html(
                                is_room,
                                sender_name,
                                &body_text,
                                en,
                                750,
                            );
                            if let Some((media_kind, file_id)) = cached_spoiler_media {
                                // Apply native Telegram media spoiler blur (`has_spoiler: true`) +
                                // unified recall caption in-place for photos, videos, and GIFs.
                                edited_ok = self
                                    .tg
                                    .edit_message_media_spoiler(
                                        target_chat,
                                        mid,
                                        &media_kind,
                                        &file_id,
                                        &cap_html,
                                        &edit_opts,
                                    )
                                    .await
                                    .is_ok()
                                    || self
                                        .tg
                                        .edit_message_caption_with_pos(
                                            target_chat,
                                            mid,
                                            &cap_html,
                                            &edit_opts,
                                            true,
                                        )
                                        .await
                                        .is_ok();
                            } else if matches!(orig_type, "image" | "video" | "animation") {
                                let caption_ok = self
                                    .tg
                                    .edit_message_caption_with_pos(
                                        target_chat,
                                        mid,
                                        &cap_html,
                                        &edit_opts,
                                        true,
                                    )
                                    .await
                                    .is_ok();
                                edited_ok = caption_ok || {
                                    let text_html = format_recall_spoiler_html(
                                        is_room,
                                        sender_name,
                                        &body_text,
                                        en,
                                        3400,
                                    );
                                    self.tg
                                        .edit_message_text(target_chat, mid, &text_html, &edit_opts)
                                        .await
                                        .is_ok()
                                };
                            } else if matches!(orig_type, "voice" | "audio" | "file" | "document") {
                                let caption_ok = self
                                    .tg
                                    .edit_message_caption_with_pos(
                                        target_chat,
                                        mid,
                                        &cap_html,
                                        &edit_opts,
                                        false,
                                    )
                                    .await
                                    .is_ok();
                                edited_ok = caption_ok || {
                                    let text_html = format_recall_spoiler_html(
                                        is_room,
                                        sender_name,
                                        &body_text,
                                        en,
                                        3400,
                                    );
                                    self.tg
                                        .edit_message_text(target_chat, mid, &text_html, &edit_opts)
                                        .await
                                        .is_ok()
                                };
                            } else {
                                let text_html = format_recall_spoiler_html(
                                    is_room,
                                    sender_name,
                                    &body_text,
                                    en,
                                    3400,
                                );
                                edited_ok = self
                                    .tg
                                    .edit_message_text(target_chat, mid, &text_html, &edit_opts)
                                    .await
                                    .is_ok()
                                    || self
                                        .tg
                                        .edit_message_caption_with_pos(
                                            target_chat,
                                            mid,
                                            &cap_html,
                                            &edit_opts,
                                            false,
                                        )
                                        .await
                                        .is_ok();
                            }
                        }
                    }

                    if edited_ok
                        && let Some(mid) = target_mid
                        && let Ok(receipt) = serde_json::from_value::<telegram::TgMessage>(
                            serde_json::json!({
                                "message_id": mid,
                                "date": Utc::now().timestamp(),
                                "chat": { "id": target_chat, "type": "supergroup" }
                            }),
                        )
                    {
                        in_place_recall_edited = true;
                        receipt
                    } else {
                        let mut fb_opts = base_opts.clone();
                        fb_opts.topic_id = target_topic;
                        fb_opts.reply_to_message_id = target_mid;
                        fb_opts.disable_link_preview = Some(true);
                        fb_opts.disable_notification = true;
                        fb_opts.raw_wechat_content = false;
                        let fb_html = format_recall_fallback_html(
                            target_mid.is_some(),
                            &fallback_text,
                            en,
                        );
                        self.tg.send_message(target_chat, &fb_html, &fb_opts).await?
                    }
                }
            }
        };

        if sent.message_id <= 0 || sent.chat.id != expected_chat_id {
            return Err(TelegramError::Transport(
                "missing or mismatched Telegram receipt".into(),
            ));
        }
        self.remember_sticker(&sent).await;
        if !in_place_recall_edited {
            self.remember_recall_media(expected_chat_id, &sent);
        }
        if sent
            .entities
            .iter()
            .chain(sent.caption_entities.iter())
            .flatten()
            .any(|e| e.custom_emoji_id.is_some())
        {
            let _ = self
                .store
                .set_app_setting(
                    "telegram-emoji-confirmed-at",
                    &Utc::now().timestamp_millis().to_string(),
                )
                .await;
        }
        let inbox_row = self
            .store
            .get_inbox_by_remote(&item.wx_conversation_id, &item.wx_msg_id)
            .await
            .ok()
            .flatten();
        let wx_sender_id = inbox_row
            .as_ref()
            .and_then(|r| r.sender_id.clone())
            .unwrap_or_default();
        let src_json = inbox_row
            .as_ref()
            .and_then(|r| r.source.as_deref())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
        let parse_wx_client_id = |v: &serde_json::Value| -> Option<i64> {
            let n = v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))?;
            let normalized = if n < 0 && n >= i64::from(i32::MIN) {
                i64::from((n as i32) as u32)
            } else {
                n
            };
            (normalized > 0).then_some(normalized)
        };
        let wx_client_msg_id = src_json.as_ref().and_then(|v| {
            v.get("ClientMsgId")
                .and_then(parse_wx_client_id)
                .or_else(|| v.get("MsgId").and_then(parse_wx_client_id))
        });
        let raw_created = src_json
            .as_ref()
            .and_then(|v| {
                v.get("CreateTime").and_then(|t| {
                    t.as_i64()
                        .or_else(|| t.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                })
            })
            .filter(|&t| t > 0)
            .or_else(|| inbox_row.as_ref().map(|r| r.timestamp).filter(|&t| t > 0))
            .unwrap_or_else(|| Utc::now().timestamp());
        let created_at = if raw_created > 100_000_000_000 {
            raw_created / 1000
        } else {
            raw_created
        };
        if !in_place_recall_edited {
            self.store
                .save_message_link(&MessageLink {
                    wx_msg_id: item.wx_msg_id.clone(),
                    wx_conversation_id: item.wx_conversation_id.clone(),
                    wx_sender_id,
                    wx_client_msg_id,
                    tg_chat_id: item.tg_chat_id,
                    tg_topic_id: item.tg_topic_id,
                    tg_message_id: sent.message_id,
                    created_at,
                })
                .await
                .map_err(|_| {
                    TelegramError::Transport("failed to persist Telegram message link".into())
                })?;
        }
        self.store
            .mark_outbox_sent(item.id)
            .await
            .map_err(|_| TelegramError::Transport("failed to commit Telegram delivery".into()))?;
        if let Some(ref meta) = delivery_streak {
            if switched_peer_header {
                self.sender_streak.record_with_self_fallback(
                    item.tg_chat_id,
                    item.tg_topic_id,
                    &meta.sender_id,
                    &meta.switch_prefix,
                    false,
                );
            } else if meta.resets {
                self.sender_streak.reset(item.tg_chat_id, item.tg_topic_id);
            } else if meta.has_header {
                self.sender_streak.record_with_self_fallback(
                    item.tg_chat_id,
                    item.tg_topic_id,
                    &meta.sender_id,
                    &meta.prefix,
                    meta.self_fallback,
                );
            } else if !meta.switch_prefix.is_empty() {
                // Headerless peer message in a 1-on-1 DM: clear any stale self-fallback state.
                self.sender_streak.reset(item.tg_chat_id, item.tg_topic_id);
            }
        }
        if let Some(ref wui) = self.webui_state {
            let sse_remote = item
                .dedup_key
                .strip_prefix("recall:")
                .and_then(|rest| rest.rsplit_once(':').map(|(_, id)| id))
                .filter(|id| !id.is_empty() && *id != "0")
                .unwrap_or(item.wx_msg_id.as_str());
            if let Ok(Some(updated_row)) = self
                .store
                .get_inbox_by_remote(&item.wx_conversation_id, sse_remote)
                .await
            {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(updated_row),
                });
            } else if let Some(row) = inbox_row {
                wui.publish_event(WebUiEvent::Message {
                    message: Box::new(row),
                });
            }
        }
        crate::notify::telegram_delivery(true);
        if let Some(path) = delivered_path {
            let _ = tokio::fs::remove_file(path).await;
        }
        if item.payload_json.len() > 4096 {
            let _ = self
                .store
                .set_kv(&crate::delivery::checkpoint_key(item.id), "")
                .await;
        }
        if let Some(tok) = pending_auto_wfd_token
            && sent.message_id > 0
        {
            let prefix_override = delivery_streak
                .as_ref()
                .map(|m| m.prefix.clone())
                .filter(|s| !s.is_empty());
            self.trigger_auto_wechat_file_download(
                item.tg_chat_id,
                sent.message_id,
                item.tg_topic_id,
                tok,
                prefix_override,
            )
            .await;
        }
        Ok(())
    }

}

pub(super) fn outbox_buttons_to_markup(rows: &[Vec<OutboxButton>]) -> Option<InlineKeyboardMarkup> {
    let mapped: Vec<Vec<InlineButton>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .filter_map(|b| {
                    let mut btn = if let Some(ref cb) = b.callback_data {
                        InlineButton::callback(&b.text, cb)
                    } else if let Some(ref u) = b.url {
                        InlineButton::url(&b.text, u)
                    } else {
                        let c = b.copy_text.as_ref()?;
                        InlineButton::copy_text(&b.text, c)
                    };
                    if let Some(ref st) = b.style {
                        btn = btn.with_style(st);
                    }
                    Some(btn)
                })
                .collect()
        })
        .filter(|r: &Vec<InlineButton>| !r.is_empty())
        .collect();
    if mapped.is_empty() {
        None
    } else {
        Some(InlineKeyboardMarkup { rows: mapped })
    }
}

/// Maps Bot MTProto upload/send errors to accurate `TelegramError` variants so deterministic
/// RPC errors (`FLOOD_WAIT`, `TOPIC_CLOSED`, `TOPIC_DELETED`, `CHANNEL_INVALID`, etc.) retry or
/// trigger topic/forum recovery instead of falsely stalling forever in `unknown` quarantine.
pub(super) fn classify_mtproto_upload_error(err: &anyhow::Error) -> TelegramError {
    let desc = err.to_string();
    let upper = desc.to_ascii_uppercase();
    if let Some(pos) = upper.find("FLOOD_WAIT_") {
        let digits: String = upper[pos + "FLOOD_WAIT_".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let wait = digits.parse::<u64>().unwrap_or(5).max(1);
        return TelegramError::RateLimited {
            retry_after_sec: wait,
            description: desc,
        };
    }
    if upper.contains("CHAT_WRITE_FORBIDDEN")
        || upper.contains("USER_BANNED_IN_CHANNEL")
        || upper.contains("CHAT_ADMIN_REQUIRED")
        || upper.contains("CHANNEL_PRIVATE")
        || upper.contains("FORBIDDEN")
    {
        return TelegramError::Api {
            code: 403,
            description: desc,
        };
    }
    if upper.contains("TOPIC_CLOSED")
        || upper.contains("TOPIC_DELETED")
        || upper.contains("MESSAGE_THREAD_NOT_FOUND")
        || upper.contains("CHANNEL_INVALID")
        || upper.contains("PEER_ID_INVALID")
        || upper.contains("CHAT_ID_INVALID")
        || upper.contains("MESSAGE_ID_INVALID")
        || upper.contains("BAD_REQUEST")
    {
        return TelegramError::Api {
            code: 400,
            description: desc,
        };
    }
    if upper.contains("UPLOAD_STREAM")
        || upper.contains("SAVEBIGFILEPART")
        || upper.contains("SAVEFILEPART")
        || upper.contains("INVALID TELEGRAM DIALOG ID")
    {
        return TelegramError::Preparation(desc);
    }
    TelegramError::Transport(desc)
}

fn extract_recall_original_text(orig: &bridge_core::InboxMessage) -> String {
    let body = orig.body.trim();
    if !body.is_empty() {
        return body.to_string();
    }
    if let Some(raw_details) = orig.details.as_deref()
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(raw_details)
    {
        for ptr in [
            "/title",
            "/fileName",
            "/redPacket/title",
            "/videoAccount/description",
        ] {
            if let Some(t) = v.pointer(ptr).and_then(|s| s.as_str()).map(str::trim)
                && !t.is_empty()
            {
                return t.to_string();
            }
        }
    }
    String::new()
}

fn format_recall_spoiler_html(
    is_room: bool,
    sender_name: Option<&str>,
    body: &str,
    en: bool,
    max_body_chars: usize,
) -> String {
    let tag = if en { "Recalled" } else { "已撤回" };
    let header = if is_room
        && let Some(name) = sender_name.map(str::trim).filter(|s| !s.is_empty())
    {
        format!(
            "<a href=\"https://wx.invalid\">{}</a>  <i>· {tag}</i>",
            escape_html(name)
        )
    } else {
        format!("<i>↶ {tag}</i>")
    };
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return header;
    }
    let truncated: String = if trimmed.chars().count() > max_body_chars {
        let mut s: String = trimmed.chars().take(max_body_chars).collect();
        s.push('…');
        s
    } else {
        trimmed.to_string()
    };
    format!("{header}\n<tg-spoiler>{}</tg-spoiler>", escape_html(&truncated))
}

fn format_recall_fallback_html(has_reply_target: bool, fallback_text: &str, en: bool) -> String {
    if has_reply_target {
        if en {
            "<i>↶ Recalled this message</i>".to_string()
        } else {
            "<i>↶ 已撤回该消息</i>".to_string()
        }
    } else {
        let cleaned = fallback_text.trim().replace('"', "");
        let text = if cleaned.is_empty() {
            if en {
                "Message recalled"
            } else {
                "消息已撤回"
            }
        } else {
            cleaned.as_str()
        };
        format!("<i>↶ {}</i>", escape_html(text))
    }
}

#[cfg(test)]
mod recall_tests {
    use super::*;

    #[test]
    fn recall_spoiler_html_formats_room_and_dm_cleanly() {
        let room_html = format_recall_spoiler_html(true, Some("Alice"), "hello <world>", false, 3400);
        assert_eq!(
            room_html,
            "<a href=\"https://wx.invalid\">Alice</a>  <i>· 已撤回</i>\n<tg-spoiler>hello &lt;world&gt;</tg-spoiler>"
        );
        let dm_html = format_recall_spoiler_html(false, Some("Alice"), "hello", false, 3400);
        assert_eq!(dm_html, "<i>↶ 已撤回</i>\n<tg-spoiler>hello</tg-spoiler>");
        let media_only = format_recall_spoiler_html(true, Some("Alice"), "", false, 750);
        assert_eq!(
            media_only,
            "<a href=\"https://wx.invalid\">Alice</a>  <i>· 已撤回</i>"
        );
    }

    #[test]
    fn recall_fallback_html_is_compact_and_strips_quotes() {
        assert_eq!(
            format_recall_fallback_html(true, "\"Alice\" 撤回了一条消息", false),
            "<i>↶ 已撤回该消息</i>"
        );
        assert_eq!(
            format_recall_fallback_html(false, "\"Alice\" 撤回了一条消息", false),
            "<i>↶ Alice 撤回了一条消息</i>"
        );
    }

    #[test]
    fn extract_tg_spoiler_media_handles_photo_video_animation_and_ignores_sticker() {
        let photo_msg: telegram::TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 10,
            "date": 1700000000,
            "chat": { "id": -100, "type": "group" },
            "photo": [
                { "file_id": "small_id", "width": 90, "height": 90 },
                { "file_id": "large_id", "width": 800, "height": 600 }
            ]
        }))
        .unwrap();
        assert_eq!(
            extract_tg_spoiler_media(&photo_msg),
            Some(("photo", "large_id".into()))
        );

        let video_msg: telegram::TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 11,
            "date": 1700000000,
            "chat": { "id": -100, "type": "group" },
            "video": { "file_id": "vid_id", "width": 640, "height": 480, "duration": 5 }
        }))
        .unwrap();
        assert_eq!(
            extract_tg_spoiler_media(&video_msg),
            Some(("video", "vid_id".into()))
        );

        let anim_msg: telegram::TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 12,
            "date": 1700000000,
            "chat": { "id": -100, "type": "group" },
            "animation": { "file_id": "gif_id", "width": 200, "height": 200, "duration": 2 }
        }))
        .unwrap();
        assert_eq!(
            extract_tg_spoiler_media(&anim_msg),
            Some(("animation", "gif_id".into()))
        );

        let sticker_msg: telegram::TgMessage = serde_json::from_value(serde_json::json!({
            "message_id": 13,
            "date": 1700000000,
            "chat": { "id": -100, "type": "group" },
            "sticker": { "file_id": "stk_id", "width": 512, "height": 512 }
        }))
        .unwrap();
        assert_eq!(extract_tg_spoiler_media(&sticker_msg), None);
    }
}


