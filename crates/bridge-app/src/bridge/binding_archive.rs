use super::*;

type InFlightUnarchiveMap = Arc<std::sync::Mutex<HashMap<i64, Arc<tokio::sync::Notify>>>>;

struct InFlightUnarchiveGuard {
    map: InFlightUnarchiveMap,
    chat_id: i64,
    notify: Arc<tokio::sync::Notify>,
}

impl Drop for InFlightUnarchiveGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.map.lock()
            && guard
                .get(&self.chat_id)
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.notify))
        {
            guard.remove(&self.chat_id);
        }
        self.notify.notify_waiters();
    }
}

enum UnarchiveSlot {
    Claimed(InFlightUnarchiveGuard),
    Wait(tokio::sync::futures::OwnedNotified),
    NotArchived,
}

async fn claim_or_wait_unarchive(
    archived: &Mutex<HashSet<i64>>,
    in_flight: &InFlightUnarchiveMap,
    tg_chat_id: i64,
) -> UnarchiveSlot {
    let mut archived_guard = archived.lock().await;
    let mut inflight_guard = in_flight.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(notify) = inflight_guard.get(&tg_chat_id) {
        UnarchiveSlot::Wait(Arc::clone(notify).notified_owned())
    } else if archived_guard.remove(&tg_chat_id) {
        let notify = Arc::new(tokio::sync::Notify::new());
        inflight_guard.insert(tg_chat_id, Arc::clone(&notify));
        UnarchiveSlot::Claimed(InFlightUnarchiveGuard {
            map: Arc::clone(in_flight),
            chat_id: tg_chat_id,
            notify,
        })
    } else {
        UnarchiveSlot::NotArchived
    }
}

impl Bridge {
    /// Authoritative 3-state official-account classifier matching `origin/v6`:
    /// `docs/official-account-classification.md` & `src/service/WechatAccountClassificationService.ts`.
    ///
    /// Rules:
    /// - NEVER guesses from `gh_` or other username prefixes.
    /// - `@chatroom` / `@im.chatroom` and `@openim` are `Some(false)` (no network lookup).
    /// - Legacy aggregated service notice `"app"` is `Some(true)`.
    /// - All other accounts use server `VerifyFlag` bit `0x8` (`(flag & 8) != 0`):
    ///   1. Local DB `contacts.verify_flag` (if non-null)
    ///   2. In-memory `directory_flags` / `completed` cache
    ///   3. `POST /Directory/Query` (`Kind="contact"`) paginated backfill (with TTL/cooldown)
    ///   4. Fallback `POST /Friend/GetContractDetail` (`Data.ContactList[i].VerifyFlag`, with 30s retry cooldown)
    ///   5. If still unavailable => `None` (unknown — NEVER defaulted to `false`!)
    pub(crate) async fn is_official_account(
        &self,
        self_wxid: &str,
        wxid: &str,
        is_room: bool,
    ) -> Option<bool> {
        if wxid.is_empty()
            || is_room
            || wxid.ends_with("@chatroom")
            || wxid.ends_with("@im.chatroom")
            || wxid.ends_with("@openim")
        {
            return Some(false);
        }
        if wxid == "app" {
            return Some(true);
        }

        // 1. Local DB cache (`contacts.verify_flag`)
        if let Ok(Some(c)) = self.store.get_contact(wxid).await
            && let Some(res) = is_official_verify_flag(c.verify_flag)
        {
            return Some(res);
        }

        let now = Utc::now().timestamp();
        let (need_directory, allow_detail) = {
            let mut st = self.classifier_state.lock().await;
            if !self_wxid.is_empty() && st.account != self_wxid {
                st.account = self_wxid.to_string();
                st.directory_next = 0;
                st.directory_offset = 0;
                st.directory_flags.clear();
                st.completed.clear();
            }
            if let Some(&flag) = st.directory_flags.get(wxid) {
                return is_official_verify_flag(Some(flag));
            }
            if let Some(&(Some(flag), _)) = st.completed.get(wxid) {
                return is_official_verify_flag(Some(flag));
            }
            let need_dir = !self_wxid.is_empty() && now >= st.directory_next;
            let allow_det = match st.completed.get(wxid) {
                Some(&(None, at)) => now - at >= 30,
                _ => !self_wxid.is_empty(),
            };
            (need_dir, allow_det)
        };

        // 2. Bulk backfill from `POST /Directory/Query` (single-flight, max 4 pages x 500, 1.5s/page)
        if need_directory {
            let _dir_guard = self.directory_backfill_lock.lock().await;
            let (should_run, mut offset) = {
                let st = self.classifier_state.lock().await;
                if let Some(&flag) = st.directory_flags.get(wxid) {
                    return is_official_verify_flag(Some(flag));
                }
                (
                    Utc::now().timestamp() >= st.directory_next,
                    st.directory_offset,
                )
            };
            if should_run {
                if offset == 0 {
                    self.classifier_state.lock().await.directory_flags.clear();
                }
                let mut failed = false;
                let mut finished = false;
                for _page in 0..4 {
                    match self
                        .wx
                        .query_directory_contacts(
                            self_wxid,
                            500,
                            offset,
                            Duration::from_millis(1500),
                        )
                        .await
                    {
                        Ok(page) => {
                            if !page.flags.is_empty() {
                                let _ = self.store.backfill_contact_verify_flags(&page.flags).await;
                                let mut st = self.classifier_state.lock().await;
                                const MAX_DIRECTORY_FLAGS: usize = 8192;
                                for (id, f) in page.flags {
                                    if !st.directory_flags.contains_key(&id)
                                        && st.directory_flags.len() >= MAX_DIRECTORY_FLAGS
                                    {
                                        break;
                                    }
                                    st.directory_flags.insert(id, f);
                                }
                            }
                            offset += page.raw_count;
                            if page.raw_count == 0 || offset >= page.total {
                                finished = true;
                                break;
                            }
                        }
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
                let done_now = Utc::now().timestamp();
                let mut st = self.classifier_state.lock().await;
                if failed {
                    st.directory_next = done_now + 30;
                } else if finished {
                    st.directory_offset = 0;
                    st.directory_next = done_now + 60;
                } else {
                    st.directory_offset = offset;
                    st.directory_next = done_now + 1;
                }
                if let Some(&flag) = st.directory_flags.get(wxid) {
                    return is_official_verify_flag(Some(flag));
                }
            }
        }

        // 3. Fallback: `POST /Friend/GetContractDetail` with 3.5s foreground timeout & 30s retry cooldown
        if allow_detail {
            let fetched = tokio::time::timeout(
                Duration::from_millis(3500),
                self.wx.get_contact_details(self_wxid, &[wxid.to_string()]),
            )
            .await;
            let now2 = Utc::now().timestamp();
            if let Ok(Ok((contacts, _))) = fetched
                && let Some(c) = contacts.into_iter().next()
            {
                let vf = c.verify_flag;
                let _ = self.store.upsert_contact(&c).await;
                {
                    let mut st = self.classifier_state.lock().await;
                    if st.completed.len() >= 4096 {
                        st.completed.retain(|_, (v, at)| v.is_some() || now2 - *at < 30);
                        if st.completed.len() >= 4096 {
                            let drop_n = st.completed.len() / 2;
                            let victims: Vec<String> =
                                st.completed.keys().take(drop_n).cloned().collect();
                            for v in victims {
                                st.completed.remove(&v);
                            }
                        }
                    }
                    st.completed.insert(wxid.to_string(), (vf, now2));
                }
                return is_official_verify_flag(vf);
            }
            {
                let mut st = self.classifier_state.lock().await;
                if st.completed.len() >= 4096 {
                    st.completed.retain(|_, (v, at)| v.is_some() || now2 - *at < 30);
                    if st.completed.len() >= 4096 {
                        let drop_n = st.completed.len() / 2;
                        let victims: Vec<String> =
                            st.completed.keys().take(drop_n).cloned().collect();
                        for v in victims {
                            st.completed.remove(&v);
                        }
                    }
                }
                st.completed.insert(wxid.to_string(), (None, now2));
            }
        }

        // Unknown (`None`): caller MUST fail closed on filtering and refrain from creating unverified topics/groups.
        None
    }

    /// Auto-creates a Telegram binding for `wxid` when WebUI sends a message in coexist mode
    /// Live-effective `AUTO_CREATE_GROUPS` / `AUTO_CREATE_GROUP` setting (env > DB > startup fallback).
    pub(super) async fn auto_create_group_enabled(&self) -> bool {
        if let Ok(raw) = std::env::var("AUTO_CREATE_GROUP")
            && !raw.trim().is_empty()
        {
            return matches!(raw.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Ok(Some(raw)) =
            bridge_webui::v6_setting(self.store.as_ref(), "AUTO_CREATE_GROUPS").await
        {
            return matches!(raw.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        self.cfg.auto_create_group
    }

    /// with `AUTO_CREATE_GROUPS=true` (`v6` parity).
    pub(crate) async fn ensure_binding_for_wxid_webui(&self, wxid: &str) -> Result<Option<Binding>> {
        if let Some(b) = self.store.get_binding_by_wxid(wxid).await? {
            return Ok(Some(b));
        }
        if !self.auto_create_group_enabled().await {
            return Ok(None);
        }
        let Some(self_wxid) = self.active_wxid().await else {
            return Ok(None);
        };
        let is_room = wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom");
        let official = self.is_official_account(&self_wxid, wxid, is_room).await;
        let rt_cfg = self.runtime_cfg.read().await.clone();
        let synthetic = CanonicalMessage {
            msg_id: 0,
            new_msg_id: String::new(),
            conversation_id: wxid.to_string(),
            sender_id: self_wxid.clone(),
            is_room,
            is_self: true,
            create_time: Utc::now().timestamp(),
            content: MessageContent::Text {
                text: String::new(),
            },
            push_content: None,
            msg_source: None,
            raw_content: String::new(),
        };
        self.resolve_or_create_binding(&self_wxid, &synthetic, official, &rt_cfg)
            .await
    }

    pub(super) async fn resolve_or_create_binding(
        &self,
        self_wxid: &str,
        msg: &CanonicalMessage,
        official: Option<bool>,
        rt_cfg: &BotRuntimeConfig,
    ) -> Result<Option<Binding>> {
        if msg.conversation_id.is_empty() || msg.conversation_id == self_wxid {
            return Ok(None);
        }
        if let Some(b) = self.store.get_binding_by_wxid(&msg.conversation_id).await? {
            return Ok(Some(b));
        }
        let _guard = self.group_create_lock.write().await;
        if let Some(b) = self.store.get_binding_by_wxid(&msg.conversation_id).await? {
            // Existing destinations only move on an explicit /fold or /popout.
            return Ok(Some(b));
        }
        if !self.auto_create_group_enabled().await {
            return Ok(None);
        }
        // Only block auto-recreation on hard conflicts (ambiguous/legacy conflict), NOT ordinary /unbind.
        if self.store.is_binding_conflict(&msg.conversation_id).await? {
            return Ok(None);
        }
        // Only fail closed on unclassified (`official == None`) when the active forum mode
        // depends on official classification (`official_only`/`categorized`). In `off` and
        // `unified` modes (and for `"app"`), routing does not depend on `official` (`v6` parity).
        let mode = self.cfg.forum_mode(&rt_cfg.forum_topics_mode);
        let official_resolved = match official {
            Some(v) => v,
            None if msg.conversation_id == "app" => true,
            None if mode == "off" || mode == "unified" => false,
            None => return Ok(None),
        };
        let prev_standalone = self
            .store
            .get_kv(&format!("route:standalone:{}", msg.conversation_id))
            .await
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Binding>(&raw).ok());
        let (title, avatar_url) = self
            .resolve_fresh_conversation_meta(&msg.conversation_id, msg.is_room)
            .await;
        if let Some(category) = self.forum_for(official_resolved, msg.is_room, &rt_cfg.forum_topics_mode) {
            let (chat, topic) = self
                .new_topic(category, &title, &msg.conversation_id)
                .await?;
            let binding = Binding {
                wxid: msg.conversation_id.clone(),
                tg_chat_id: chat,
                tg_topic_id: Some(topic),
                title: title.clone(),
                is_room: msg.is_room,
                enabled: prev_standalone.as_ref().map(|p| p.enabled).unwrap_or(true),
                forward_others: prev_standalone
                    .as_ref()
                    .map(|p| p.forward_others)
                    .unwrap_or(false),
                avatar_hash: String::new(),
                updated_at: Utc::now().timestamp(),
            };
            self.store.upsert_binding(&binding).await?;
            let _ = self
                .store
                .set_kv(&format!("active-topic:{}", binding.wxid), category)
                .await;
            if let Ok(raw_b) = serde_json::to_string(&binding) {
                let _ = self
                    .store
                    .set_kv(&format!("route:{category}:{}", binding.wxid), &raw_b)
                    .await;
            }
            if official_resolved {
                self.store
                    .upsert_official_topic(&binding.wxid, chat, topic, &title)
                    .await?;
            }
            return Ok(Some(binding));
        }

        // 2. Auto-create dedicated Telegram group via User MTProto (parity with original v6)
        if let Some(user_mtp) = &self.user_mtproto
            && user_mtp.is_authorized().await
        {
            match tokio::time::timeout(
                Duration::from_secs(30),
                user_mtp.create_bound_group(
                    &title,
                    self.owner_id(),
                    self.bot_id,
                    self.bot_username.as_deref(),
                ),
            )
            .await
            {
                Ok(Ok(chat_id)) => {
                    let binding = Binding {
                        wxid: msg.conversation_id.clone(),
                        tg_chat_id: chat_id,
                        tg_topic_id: None,
                        title: title.clone(),
                        is_room: msg.is_room,
                        enabled: true,
                        forward_others: false,
                        avatar_hash: String::new(),
                        updated_at: Utc::now().timestamp(),
                    };
                    self.store.upsert_binding(&binding).await?;

                    // Best-effort folder organization & avatar sync without blocking message delivery.
                    if self.cfg.auto_organize_folder {
                        let um = user_mtp.clone();
                        tokio::spawn(async move {
                            let _ = um.add_chat_to_folder(chat_id).await;
                        });
                    }
                    if self.cfg.auto_sync_group_meta {
                        self.spawn_sync_group_avatar(user_mtp.clone(), binding.clone(), avatar_url)
                            .await;
                    }
                    return Ok(Some(binding));
                }
                Ok(Err(err)) => {
                    warn!(%err, wxid = %msg.conversation_id, "User MTProto auto-create group failed; falling back");
                }
                Err(_) => {
                    user_mtp.disconnect_all_dcs();
                    warn!(wxid = %msg.conversation_id, "User MTProto auto-create group timed out; disconnected stale DCs and falling back");
                }
            }
        }

        // 3. Forum Topic mode via Bot API
        let Some(forum_chat_id) = self.cfg.tg_forum_chat_id else {
            return Ok(None);
        };
        let topic = self.tg.create_forum_topic(forum_chat_id, &title).await?;
        let binding = Binding {
            wxid: msg.conversation_id.clone(),
            tg_chat_id: forum_chat_id,
            tg_topic_id: Some(topic.message_thread_id),
            title,
            is_room: msg.is_room,
            enabled: true,
            forward_others: false,
            avatar_hash: String::new(),
            updated_at: Utc::now().timestamp(),
        };
        self.store.upsert_binding(&binding).await?;
        let fallback_cat = if msg.is_room { "group" } else { "contact" };
        let _ = self
            .store
            .set_kv(&format!("active-topic:{}", binding.wxid), fallback_cat)
            .await;
        let _ = self
            .store
            .set_kv(
                &format!("route:{fallback_cat}:{}", binding.wxid),
                &serde_json::json!({
                    "chatId": forum_chat_id,
                    "topicId": topic.message_thread_id,
                })
                .to_string(),
            )
            .await;
        Ok(Some(binding))
    }

    /// Synchronizes a bound Telegram group's title & full-res JPEG avatar (or Forum Topic title)
    /// from WeChat metadata, honoring `deleteTitleNotices` and `deleteAvatarNotices`.
    pub(crate) async fn sync_telegram_binding_metadata(
        &self,
        binding: &Binding,
        new_title: &str,
        avatar_url: &str,
        force_avatar: bool,
    ) -> bool {
        self.sync_telegram_binding_metadata_opts(binding, new_title, avatar_url, force_avatar, false)
            .await
    }

    pub(crate) async fn sync_telegram_binding_metadata_opts(
        &self,
        binding: &Binding,
        new_title: &str,
        avatar_url: &str,
        force_avatar: bool,
        force_title: bool,
    ) -> bool {
        let mut updated = binding.clone();
        let mut synced_tg = false;
        let rt_cfg = self.runtime_cfg.read().await.clone();
        let clean_title = new_title.trim();

        if let Some(tid) = binding.tg_topic_id {
            if !clean_title.is_empty() && (force_title || clean_title != binding.title) {
                match self
                    .tg
                    .edit_forum_topic(binding.tg_chat_id, tid, clean_title)
                    .await
                {
                    Ok(_) => {
                        synced_tg = true;
                    }
                    Err(err) if err.to_string().contains("TOPIC_NOT_MODIFIED") => {}
                    Err(_) => {}
                }
                if clean_title != binding.title {
                    updated.title = clean_title.to_string();
                    updated.updated_at = Utc::now().timestamp();
                    let _ = self.store.update_binding(&updated).await;
                }
            }
            return synced_tg;
        }

        if binding.tg_chat_id >= 0 {
            return false;
        }
        let Some(user_mtp) = &self.user_mtproto else {
            return false;
        };
        if !user_mtp.is_authorized().await {
            return false;
        }

        // 1. Sync Telegram group title (+ delete title notice if enabled)
        if !clean_title.is_empty() && (force_title || clean_title != binding.title) {
            match user_mtp
                .update_group_title(binding.tg_chat_id, clean_title)
                .await
            {
                Ok(notice_ids) => {
                    synced_tg = true;
                    if clean_title != binding.title {
                        updated.title = clean_title.to_string();
                        updated.updated_at = Utc::now().timestamp();
                        let _ = self.store.update_binding(&updated).await;
                    }
                    if rt_cfg.delete_title_notices {
                        crate::notices::cleanup(
                            self.store.as_ref(),
                            &self.tg,
                            binding,
                            true,
                            &notice_ids,
                        )
                        .await;
                    }
                }
                Err(err) => {
                    warn!(chat_id = binding.tg_chat_id, %err, "sync update_group_title failed");
                }
            }
        }

        // 2. Sync Telegram group avatar (full-res `/0` + RGB JPEG + dHash dedup + notice cleanup)
        let mut url = avatar_url.trim().to_string();
        if url.is_empty()
            && let Some(self_wxid) = self.active_wxid().await
            && let Ok((contacts, rooms)) = self
                .wx
                .get_contact_details(&self_wxid, std::slice::from_ref(&binding.wxid))
                .await
        {
            if let Some(r) = rooms.into_iter().next() {
                url = r.avatar_url.clone();
                let _ = self.store.upsert_room(&r).await;
            } else if let Some(c) = contacts.into_iter().next() {
                url = c.avatar_url.clone();
                let _ = self.store.upsert_contact(&c).await;
            }
        }
        if !url.is_empty() {
            let hi_res = large_wechat_avatar_url(&url);
            let raw = match self.wx.download_url_bytes(&hi_res).await {
                Ok(b) if !b.is_empty() => Some(b),
                _ => self
                    .wx
                    .download_url_bytes(&url)
                    .await
                    .ok()
                    .filter(|b| !b.is_empty()),
            };
            if let Some(raw_bytes) = raw {
                // Compute dHash on raw source bytes before JPEG re-encoding (`v6:GroupAvatar.ts` parity).
                let new_dhash = compute_avatar_dhash(&raw_bytes).unwrap_or_default();
                let mut unchanged = !force_avatar
                    && !new_dhash.is_empty()
                    && !updated.avatar_hash.is_empty()
                    && dhash_distance(&updated.avatar_hash, &new_dhash).is_some_and(|d| d <= 4);
                // Compare directly against Telegram's current group photo to avoid redundant EditPhoto + notices
                // when migrating/re-syncing an unchanged avatar (`v6:GroupAvatar.ts` parity).
                if !unchanged
                    && !force_avatar
                    && let Some(tg_photo) = self.tg.get_chat_photo_bytes(binding.tg_chat_id).await
                    && bridge_media::avatars_similar(&raw_bytes, &tg_photo)
                {
                    unchanged = true;
                    if !new_dhash.is_empty() && updated.avatar_hash != new_dhash {
                        updated.avatar_hash = new_dhash.clone();
                        updated.updated_at = Utc::now().timestamp();
                        let _ = self.store.update_binding(&updated).await;
                    }
                }
                if !unchanged {
                    let jpeg = prepare_group_avatar_jpeg(&raw_bytes).unwrap_or(raw_bytes);
                    match user_mtp.update_group_avatar(binding.tg_chat_id, jpeg).await {
                        Ok(notice_ids) => {
                            synced_tg = true;
                            if !new_dhash.is_empty() {
                                updated.avatar_hash = new_dhash;
                                updated.updated_at = Utc::now().timestamp();
                                let _ = self.store.update_binding(&updated).await;
                            }
                            if binding.is_room || rt_cfg.delete_avatar_notices {
                                crate::notices::cleanup(
                                    self.store.as_ref(),
                                    &self.tg,
                                    binding,
                                    false,
                                    &notice_ids,
                                )
                                .await;
                            }
                        }
                        Err(err) => {
                            warn!(chat_id = binding.tg_chat_id, %err, "sync update_group_avatar failed");
                        }
                    }
                }
            }
        }
        synced_tg
    }

    pub(super) async fn unarchive_chat_id_if_needed(&self, tg_chat_id: i64, is_topic: bool) {
        if is_topic || tg_chat_id >= 0 {
            return;
        }
        // Fast-path in-memory check before touching DB or MTProto: 99%+ of active chats are not archived.
        let tracked = self.archived.lock().await.contains(&tg_chat_id)
            || self
                .in_flight_unarchives
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&tg_chat_id);
        if !tracked {
            return;
        }
        if self
            .store
            .managed_forum_ids()
            .await
            .is_ok_and(|ids| ids.contains(&tg_chat_id))
        {
            return;
        }
        let now_ts = Utc::now().timestamp();
        if self
            .archive_flood_until
            .load(std::sync::atomic::Ordering::Relaxed)
            > now_ts
        {
            return;
        }
        // Always unarchive previously auto-archived chats when they become active, even if
        // `auto_archive` was later toggled off — never drop tracking while User MTProto is offline!
        let Some(user) = &self.user_mtproto else {
            return;
        };
        if !user.is_authorized().await {
            return;
        }
        let _guard = match claim_or_wait_unarchive(
            &self.archived,
            &self.in_flight_unarchives,
            tg_chat_id,
        )
        .await
        {
            UnarchiveSlot::Wait(waiter) => {
                let _ = tokio::time::timeout(Duration::from_secs(10), waiter).await;
                return;
            }
            UnarchiveSlot::NotArchived => return,
            UnarchiveSlot::Claimed(guard) => guard,
        };
        match tokio::time::timeout(
            Duration::from_secs(12),
            user.archive_chats(&[tg_chat_id], false),
        )
        .await
        {
            Ok(Ok(())) => {
                let snapshot = self.archived.lock().await.clone();
                save_auto_archived_state(&snapshot);
                info!(chat_id = tg_chat_id, "auto-unarchived active Telegram chat");
                // Give Telegram's server-side folder state a brief settle window so the
                // subsequent Bot API message triggers normal push notifications instead of
                // racing against the old archived folder (`folder_id = 1`).
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Ok(Err(err)) => {
                if let Some(wait) = crate::commands::parse_flood_wait_secs(&err.to_string()) {
                    let backoff = (wait as i64).saturating_add(10).max(60);
                    self.archive_flood_until.store(
                        Utc::now().timestamp() + backoff,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                }
                self.archived.lock().await.insert(tg_chat_id);
                warn!(chat_id = tg_chat_id, %err, "auto-unarchive failed");
            }
            Err(_) => {
                user.disconnect_all_dcs();
                self.archived.lock().await.insert(tg_chat_id);
                warn!(chat_id = tg_chat_id, "auto-unarchive timed out; continuing message delivery");
            }
        }
    }

    pub(super) async fn unarchive_if_needed(&self, b: &Binding) {
        if b.tg_topic_id.is_some() || !b.enabled {
            return;
        }
        self.unarchive_chat_id_if_needed(b.tg_chat_id, false).await;
    }

    pub async fn run_auto_archive_sweep(&self) {
        if !self.runtime_cfg.read().await.auto_archive {
            return;
        }
        let now_ts = Utc::now().timestamp();
        if self
            .archive_flood_until
            .load(std::sync::atomic::Ordering::Relaxed)
            > now_ts
        {
            return;
        }
        let Some(user) = &self.user_mtproto else {
            return;
        };
        if !user.is_authorized().await {
            return;
        }
        let days = bridge_webui::v6_setting(self.store.as_ref(), "AUTO_ARCHIVE_DAYS")
            .await
            .ok()
            .flatten()
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|n| (1..=36500).contains(n))
            .unwrap_or(7);
        let cutoff = now_ts - days * 86400;
        let dialogs = match user.dialog_snapshots().await {
            Ok(d) => d,
            Err(err) => {
                let s = err.to_string();
                if let Some(wait) = crate::commands::parse_flood_wait_secs(&s) {
                    let backoff = (wait as i64).saturating_add(10).max(60);
                    self.archive_flood_until.store(
                        Utc::now().timestamp() + backoff,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                }
                warn!(%err, "auto-archive sweep failed to list Telegram dialogs");
                return;
            }
        };
        let by_chat: HashMap<i64, _> = dialogs.into_iter().map(|d| (d.chat_id, d)).collect();
        let Ok(bindings) = self.store.list_bindings().await else {
            return;
        };
        // Only exclude managed Forum supergroups (NEVER exclude retired/standalone chats).
        let managed_forums: HashSet<i64> = self
            .store
            .managed_forum_ids()
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
        let bound_chat_ids: HashSet<i64> = bindings.iter().map(|b| b.tg_chat_id).collect();
        let superseded_standalone: HashSet<i64> = {
            let mut set = HashSet::new();
            for b in &bindings {
                if b.tg_topic_id.is_some()
                    && let Ok(Some(raw)) = self
                        .store
                        .get_kv(&format!("route:standalone:{}", b.wxid))
                        .await
                    && let Ok(old_b) = serde_json::from_str::<Binding>(&raw)
                {
                    set.insert(old_b.tg_chat_id);
                }
            }
            set
        };
        const MAX_ARCHIVE_PER_SWEEP: usize = 100;
        let mut archive_candidates: Vec<(i64, i64)> = Vec::new();
        let mut restore = Vec::new();
        let eligible_unarchive_ids: HashSet<i64> = bindings
            .iter()
            .filter(|b| {
                b.tg_topic_id.is_none()
                    && !managed_forums.contains(&b.tg_chat_id)
                    && b.enabled
                    && !superseded_standalone.contains(&b.tg_chat_id)
            })
            .map(|b| b.tg_chat_id)
            .collect();
        // Preserve previously tracked eligible chats that weren't returned in a partial snapshot.
        let mut tracked: HashSet<i64> = self
            .archived
            .lock()
            .await
            .iter()
            .copied()
            .filter(|id| !by_chat.contains_key(id) && eligible_unarchive_ids.contains(id))
            .collect();
        for b in &bindings {
            if b.tg_topic_id.is_some() || managed_forums.contains(&b.tg_chat_id) {
                continue;
            }
            let Some(snap) = by_chat.get(&b.tg_chat_id) else {
                continue;
            };
            // Match `v6:TelegramAutoArchiveService.ts:107-108,470`: rely on Telegram dialog
            // timestamp (`snap.last_message_date`) so muted/blacklisted WebUI rows and
            // `self_message=false` mobile chats never suppress archiving or falsely unarchive.
            let last_active = snap.last_message_date;
            if snap.archived {
                if eligible_unarchive_ids.contains(&b.tg_chat_id) {
                    tracked.insert(b.tg_chat_id);
                    if last_active >= cutoff && restore.len() < MAX_ARCHIVE_PER_SWEEP {
                        restore.push(b.tg_chat_id);
                    }
                }
            } else if !snap.pinned && last_active > 0 && last_active < cutoff {
                archive_candidates.push((last_active, b.tg_chat_id));
            }
        }
        // Sort oldest-inactive first before capping at MAX_ARCHIVE_PER_SWEEP (`v6:TelegramAutoArchiveService.ts:107-112`).
        archive_candidates.sort_by_key(|&(ts, _)| ts);
        let archive: Vec<i64> = archive_candidates
            .into_iter()
            .take(MAX_ARCHIVE_PER_SWEEP)
            .map(|(_, id)| id)
            .collect();
        // Also auto-archive inactive 2-member orphan basic groups (`v6` parity),
        // without adding unbound orphans into `tracked` (`auto-archived-chats.json`).
        let owner_id = self.owner_id();
        let mut orphan_archive = Vec::new();
        let mut orphan_candidates: Vec<_> = by_chat
            .values()
            .filter(|snap| {
                !snap.archived
                    && !snap.pinned
                    && snap.is_active_basic_group
                    && matches!(snap.participants_count, Some(2) | None)
                    && snap.chat_id < 0
                    && snap.chat_id > -1_000_000_000_000
                    && !bound_chat_ids.contains(&snap.chat_id)
                    && !managed_forums.contains(&snap.chat_id)
                    && snap.last_message_date > 0
                    && snap.last_message_date < cutoff
            })
            .collect();
        orphan_candidates.sort_by_key(|snap| snap.last_message_date);
        let orphan_budget = MAX_ARCHIVE_PER_SWEEP.saturating_sub(archive.len());
        for snap in orphan_candidates.into_iter().take(orphan_budget) {
            if archive.len() + orphan_archive.len() >= MAX_ARCHIVE_PER_SWEEP {
                break;
            }
            match user.basic_participants(snap.chat_id).await {
                Ok((ids, _))
                    if ids.len() == 2
                        && ids.contains(&self.bot_id)
                        && ids.contains(&owner_id) =>
                {
                    orphan_archive.push(snap.chat_id);
                }
                Err(err) => {
                    if let Some(wait) = crate::commands::parse_flood_wait_secs(&err.to_string()) {
                        let backoff = (wait as i64).saturating_add(10).max(60);
                        self.archive_flood_until.store(
                            Utc::now().timestamp() + backoff,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        break;
                    }
                }
                _ => {}
            }
        }
        let mut archived_ok = 0usize;
        let mut flood_hit = false;
        for ids in archive.chunks(20) {
            match user.archive_chats(ids, true).await {
                Ok(()) => {
                    archived_ok += ids.len();
                    tracked.extend(ids.iter().copied().filter(|id| eligible_unarchive_ids.contains(id)));
                }
                Err(err) => {
                    let s = err.to_string();
                    warn!(%err, count = ids.len(), "auto-archive batch failed");
                    if let Some(wait) = crate::commands::parse_flood_wait_secs(&s) {
                        let backoff = (wait as i64).saturating_add(10).max(60);
                        self.archive_flood_until.store(
                            Utc::now().timestamp() + backoff,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        flood_hit = true;
                        break;
                    }
                }
            }
        }
        if !flood_hit {
            for ids in orphan_archive.chunks(20) {
                match user.archive_chats(ids, true).await {
                    Ok(()) => archived_ok += ids.len(),
                    Err(err) => {
                        let s = err.to_string();
                        warn!(%err, count = ids.len(), "auto-archive orphan batch failed");
                        if let Some(wait) = crate::commands::parse_flood_wait_secs(&s) {
                            let backoff = (wait as i64).saturating_add(10).max(60);
                            self.archive_flood_until.store(
                                Utc::now().timestamp() + backoff,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            flood_hit = true;
                            break;
                        }
                    }
                }
            }
        }
        let mut unarchived_ok = 0usize;
        if !flood_hit {
            let remaining_budget = MAX_ARCHIVE_PER_SWEEP.saturating_sub(archived_ok);
            for ids in restore
                .iter()
                .take(remaining_budget)
                .copied()
                .collect::<Vec<_>>()
                .chunks(20)
            {
                match user.archive_chats(ids, false).await {
                    Ok(()) => {
                        unarchived_ok += ids.len();
                        for id in ids {
                            tracked.remove(id);
                        }
                    }
                    Err(err) => {
                        let s = err.to_string();
                        warn!(%err, count = ids.len(), "auto-unarchive batch failed");
                        if let Some(wait) = crate::commands::parse_flood_wait_secs(&s) {
                            let backoff = (wait as i64).saturating_add(10).max(60);
                            self.archive_flood_until.store(
                                Utc::now().timestamp() + backoff,
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            break;
                        }
                    }
                }
            }
        }
        if archived_ok > 0 || unarchived_ok > 0 || !tracked.is_empty() {
            info!(
                archived = archived_ok,
                unarchived = unarchived_ok,
                tracked = tracked.len(),
                "auto-archive sweep finished"
            );
        }
        tracked.retain(|id| eligible_unarchive_ids.contains(id));
        save_auto_archived_state(&tracked);
        *self.archived.lock().await = tracked;
        self.archived_initialized
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Downloads the WeChat contact/room avatar (upgrading to `/0` full-res and fetching from
    /// WeChat if uncached), normalizes to RGB JPEG, uploads to Telegram via `EditChatPhoto`,
    /// stores its dHash, and optionally cleans up the service notice.
    pub(crate) async fn spawn_sync_group_avatar(
        &self,
        user_mtp: UserMtprotoClient,
        mut binding: Binding,
        avatar_url: String,
    ) {
        let wx = self.wx.clone();
        let store = Arc::clone(&self.store);
        let tg = self.tg.clone();
        let self_wxid = self.active_wxid().await.unwrap_or_default();
        let delete_notices = binding.is_room || self.runtime_cfg.read().await.delete_avatar_notices;
        let delete_title_notices = self.runtime_cfg.read().await.delete_title_notices;
        let need_title_repair = binding.title.trim().is_empty()
            || binding.title == binding.wxid
            || is_likely_raw_wxid(&binding.title);
        let routes = self.group_create_lock.clone();
        tokio::spawn(async move {
            let mut url = avatar_url;
            let mut repaired_title: Option<String> = None;
            if (url.trim().is_empty() || need_title_repair)
                && !self_wxid.is_empty()
                && let Ok((contacts, rooms)) = wx
                    .get_contact_details(&self_wxid, std::slice::from_ref(&binding.wxid))
                    .await
            {
                if let Some(r) = rooms.into_iter().next() {
                    if url.trim().is_empty() {
                        url = r.avatar_url.clone();
                    }
                    let dn = r.display_name().trim().to_string();
                    if need_title_repair && !dn.is_empty() && dn != binding.wxid && !is_likely_raw_wxid(&dn) {
                        repaired_title = Some(dn);
                    }
                    let _ = store.upsert_room(&r).await;
                } else if let Some(c) = contacts.into_iter().next() {
                    if url.trim().is_empty() {
                        url = c.avatar_url.clone();
                    }
                    let dn = c.display_name().trim().to_string();
                    if need_title_repair && !dn.is_empty() && dn != binding.wxid && !is_likely_raw_wxid(&dn) {
                        repaired_title = Some(dn);
                    }
                    let _ = store.upsert_contact(&c).await;
                }
            }
            if let Some(new_title) = repaired_title
                && binding.tg_topic_id.is_none()
                && binding.tg_chat_id < 0
            {
                let _route = routes.read().await;
                if matches!(
                    store.get_binding_by_tg(binding.tg_chat_id, binding.tg_topic_id).await,
                    Ok(Some(current)) if current.wxid == binding.wxid
                ) && let Ok(notice_ids) = user_mtp
                    .update_group_title(binding.tg_chat_id, &new_title)
                    .await
                {
                    binding.title = new_title;
                    binding.updated_at = Utc::now().timestamp();
                    let _ = store.update_binding(&binding).await;
                    if delete_title_notices {
                        crate::notices::cleanup(store.as_ref(), &tg, &binding, true, &notice_ids)
                            .await;
                    }
                }
            }
            if url.trim().is_empty() {
                return;
            }
            let hi_res = large_wechat_avatar_url(&url);
            let raw = match wx.download_url_bytes(&hi_res).await {
                Ok(b) if !b.is_empty() => b,
                _ => match wx.download_url_bytes(&url).await {
                    Ok(b) if !b.is_empty() => b,
                    Err(err) => {
                        warn!(wxid = %binding.wxid, %err, "failed to download WeChat group avatar");
                        return;
                    }
                    _ => return,
                },
            };
            let new_dhash = compute_avatar_dhash(&raw).unwrap_or_default();
            let unchanged = !new_dhash.is_empty()
                && !binding.avatar_hash.is_empty()
                && dhash_distance(&binding.avatar_hash, &new_dhash).is_some_and(|d| d <= 4);
            if unchanged {
                return;
            }
            if let Some(tg_photo) = tg.get_chat_photo_bytes(binding.tg_chat_id).await
                && bridge_media::avatars_similar(&raw, &tg_photo)
            {
                if !new_dhash.is_empty() && binding.avatar_hash != new_dhash {
                    binding.avatar_hash = new_dhash;
                    let _ = store.update_binding(&binding).await;
                }
                return;
            }
            let jpeg = prepare_group_avatar_jpeg(&raw).unwrap_or(raw);
            let _route = routes.read().await;
            if !matches!(store.get_binding_by_tg(binding.tg_chat_id,binding.tg_topic_id).await,Ok(Some(current)) if current.wxid==binding.wxid)
            {
                return;
            }
            match user_mtp.update_group_avatar(binding.tg_chat_id, jpeg).await {
                Ok(notice_ids) => {
                    if !new_dhash.is_empty() {
                        binding.avatar_hash = new_dhash;
                        let _ = store.update_binding(&binding).await;
                    }
                    if delete_notices {
                        crate::notices::cleanup(store.as_ref(), &tg, &binding, false, &notice_ids)
                            .await;
                    }
                }
                Err(err) => {
                    warn!(chat_id = binding.tg_chat_id, wxid = %binding.wxid, %err, "failed to set Telegram group avatar");
                }
            }
        });
    }

    pub(crate) async fn conversation_meta(&self, wxid: &str, is_room: bool) -> (String, String) {
        if !is_room && wxid == "app" {
            let label = if self.is_en().await {
                "Service Notifications"
            } else {
                "服务通知"
            };
            return (label.to_string(), String::new());
        }
        if is_room {
            match self.store.get_room(wxid).await.ok().flatten() {
                Some(r) => (
                    self.group_title(true, &r.name, &r.remark, r.display_name())
                        .await,
                    r.avatar_url,
                ),
                None => (wxid.to_string(), String::new()),
            }
        } else {
            match self.store.get_contact(wxid).await.ok().flatten() {
                Some(c) => (
                    self.group_title(false, &c.nickname, &c.remark, c.display_name())
                        .await,
                    c.avatar_url,
                ),
                None => (wxid.to_string(), String::new()),
            }
        }
    }

    /// Resolves `(title, avatar_url)` for group/topic creation or raw-wxid repair:
    /// checks local SQLite first, then queries WeChat `get_contact_details` on cache miss or
    /// placeholder raw-wxid title, and for unnamed WeChat rooms synthesizes a WeChat-style
    /// member-list title (e.g. `A、B、C`) rather than falling back to `12345@chatroom`.
    pub(crate) async fn resolve_fresh_conversation_meta(
        &self,
        wxid: &str,
        is_room: bool,
    ) -> (String, String) {
        let (mut title, mut avatar_url) = self.conversation_meta(wxid, is_room).await;
        if !is_room && wxid == "app" {
            return (title, avatar_url);
        }
        let title_missing =
            title.trim().is_empty() || title == wxid || is_likely_raw_wxid(&title);
        let self_wxid = self.active_wxid().await.unwrap_or_default();

        if (title_missing || avatar_url.trim().is_empty()) && !self_wxid.is_empty() {
            let target = vec![wxid.to_string()];
            if let Ok(Ok((contacts, rooms))) = tokio::time::timeout(
                Duration::from_secs(5),
                self.wx.get_contact_details(&self_wxid, &target),
            )
            .await
            {
                if is_room {
                    if let Some(r) = rooms
                        .into_iter()
                        .find(|r| r.chatroom_id == wxid)
                    {
                        let _ = self.store.upsert_room(&r).await;
                        if !r.avatar_url.trim().is_empty() {
                            avatar_url = r.avatar_url.clone();
                        }
                        let candidate = self
                            .group_title(true, &r.name, &r.remark, r.display_name())
                            .await;
                        if !candidate.trim().is_empty()
                            && candidate != wxid
                            && !is_likely_raw_wxid(&candidate)
                        {
                            title = candidate;
                        }
                    } else if let Some(c) = contacts.into_iter().find(|c| c.wxid == wxid) {
                        if !c.avatar_url.trim().is_empty() {
                            avatar_url = c.avatar_url.clone();
                        }
                        let candidate = self
                            .group_title(true, &c.nickname, &c.remark, c.display_name())
                            .await;
                        if !candidate.trim().is_empty()
                            && candidate != wxid
                            && !is_likely_raw_wxid(&candidate)
                        {
                            title = candidate;
                        }
                    }
                } else if let Some(c) = contacts.into_iter().find(|c| c.wxid == wxid) {
                    let _ = self.store.upsert_contact(&c).await;
                    if !c.avatar_url.trim().is_empty() {
                        avatar_url = c.avatar_url.clone();
                    }
                    let candidate = self
                        .group_title(false, &c.nickname, &c.remark, c.display_name())
                        .await;
                    if !candidate.trim().is_empty()
                        && candidate != wxid
                        && !is_likely_raw_wxid(&candidate)
                    {
                        title = candidate;
                    }
                }
            }
        }

        // Unnamed WeChat groups have empty `name`/`remark` until someone sets a group name.
        // Synthesize a clean WeChat-style member-list name instead of raw `12345@chatroom`.
        if is_room && (title.trim().is_empty() || title == wxid || is_likely_raw_wxid(&title)) {
            let mut members = self.store.list_room_members(wxid).await.unwrap_or_default();
            if members.is_empty()
                && !self_wxid.is_empty()
                && let Ok(Ok(fetched)) = tokio::time::timeout(
                    Duration::from_secs(5),
                    self.wx.get_chatroom_members(&self_wxid, wxid),
                )
                .await
                && !fetched.is_empty()
            {
                let _ = self.store.upsert_room_members(&fetched).await;
                members = fetched;
            }
            let mut names: Vec<String> = Vec::new();
            for m in &members {
                let n = m.best_name().trim();
                if !n.is_empty()
                    && n != m.wxid
                    && !is_likely_raw_wxid(n)
                    && !names.iter().any(|existing| existing == n)
                {
                    names.push(n.to_string());
                    if names.len() >= 4 {
                        break;
                    }
                }
            }
            if !names.is_empty() {
                let sep = if self.is_en().await { ", " } else { "、" };
                let joined: String = names.join(sep).chars().take(64).collect();
                let candidate = self.group_title(true, &joined, "", &joined).await;
                if !candidate.trim().is_empty() {
                    title = candidate;
                }
            }
        }

        (title, avatar_url)
    }

    pub(super) async fn resolve_sender_name(&self, self_wxid: &str, msg: &CanonicalMessage) -> String {
        if msg.is_self {
            if msg.is_room
                && let Ok(Some(m)) = self
                    .store
                    .get_room_member(&msg.conversation_id, self_wxid)
                    .await
            {
                let name = m.best_name();
                if !name.is_empty() && name != self_wxid {
                    return name.to_string();
                }
            }
            if let Ok(Some(s)) = self.store.get_session().await
                && !s.nickname.trim().is_empty()
            {
                return s.nickname;
            }
            return if self.is_en().await { "Me" } else { "我" }.into();
        }
        if msg.is_room {
            if let Ok(Some(m)) = self
                .store
                .get_room_member(&msg.conversation_id, &msg.sender_id)
                .await
            {
                let name = m.best_name();
                if !name.is_empty() && name != msg.sender_id {
                    return name.to_string();
                }
            }
            if let Ok(members) = self
                .wx
                .get_chatroom_members(self_wxid, &msg.conversation_id)
                .await
                && !members.is_empty()
            {
                let _ = self.store.upsert_room_members(&members).await;
                if let Some(m) = members.iter().find(|m| m.wxid == msg.sender_id) {
                    let name = m.best_name();
                    if !name.is_empty() && name != msg.sender_id {
                        return name.to_string();
                    }
                }
            }
        }
        if let Ok(Some(c)) = self.store.get_contact(&msg.sender_id).await {
            let name = c.display_name();
            if !name.is_empty() && name != msg.sender_id {
                return name.to_string();
            }
        }
        msg.sender_id.clone()
    }

    pub(super) async fn resolve_quote_sender_name(
        &self,
        msg: &CanonicalMessage,
        refer_sender_id: &str,
        refer_sender_name: &str,
    ) -> String {
        let raw_name = refer_sender_name.trim();
        let raw_id = refer_sender_id.trim();
        if !raw_name.is_empty() && raw_name != raw_id {
            return raw_name.to_string();
        }
        if !raw_id.is_empty() {
            if let Ok(Some(c)) = self.store.get_contact(raw_id).await {
                let name = c.display_name();
                if !name.is_empty() && name != raw_id {
                    return name.to_string();
                }
            }
            if msg.is_room
                && let Ok(Some(m)) = self
                    .store
                    .get_room_member(&msg.conversation_id, raw_id)
                    .await
            {
                let name = m.best_name();
                if !name.is_empty() && name != raw_id {
                    return name.to_string();
                }
            }
        }
        if !raw_name.is_empty() {
            raw_name.to_string()
        } else {
            raw_id.to_string()
        }
    }

    pub(super) async fn resolve_self_mention_names(&self, self_wxid: &str, room_wxid: &str) -> Vec<String> {
        let mut names = Vec::new();
        if let Ok(Some(member)) = self.store.get_room_member(room_wxid, self_wxid).await {
            for candidate in [member.display_name.trim(), member.nickname.trim()] {
                if !candidate.is_empty() && candidate != self_wxid {
                    names.push(candidate.to_string());
                }
            }
        }
        if let Ok(Some(session)) = self.store.get_session().await {
            let nick = session.nickname.trim();
            if !nick.is_empty() && nick != self_wxid {
                names.push(nick.to_string());
            }
        }
        if let Ok(Some(contact)) = self.store.get_contact(self_wxid).await {
            for candidate in [contact.nickname.trim(), contact.remark.trim()] {
                if !candidate.is_empty() && candidate != self_wxid {
                    names.push(candidate.to_string());
                }
            }
        }
        names
    }

    pub(crate) async fn resolve_display_name(
        &self,
        wxid: &str,
        room_wxid: Option<&str>,
    ) -> String {
        if wxid.trim().is_empty() {
            return String::new();
        }
        if let Ok(Some(c)) = self.store.get_contact(wxid).await
            && !c.remark.trim().is_empty()
        {
            return c.remark.trim().to_string();
        }
        if let Some(room) = room_wxid
            && let Ok(Some(m)) = self.store.get_room_member(room, wxid).await
            && !m.best_name().trim().is_empty()
            && m.best_name().trim() != wxid
        {
            return m.best_name().trim().to_string();
        }
        if let Ok(Some(c)) = self.store.get_contact(wxid).await
            && !c.display_name().trim().is_empty()
            && c.display_name().trim() != wxid
        {
            return c.display_name().trim().to_string();
        }
        wxid.to_string()
    }

    pub(super) async fn resolve_quote_reply_sender_name(
        &self,
        self_wxid: &str,
        binding: &Binding,
        sender_wxid: &str,
    ) -> String {
        if sender_wxid.trim().is_empty() {
            return binding.title.clone();
        }
        if sender_wxid == self_wxid {
            if binding.is_room
                && let Ok(Some(m)) = self.store.get_room_member(&binding.wxid, self_wxid).await
                && !m.best_name().trim().is_empty()
                && m.best_name().trim() != self_wxid
            {
                return m.best_name().trim().to_string();
            }
            if let Ok(Some(session)) = self.store.get_session().await
                && !session.nickname.trim().is_empty()
            {
                return session.nickname.trim().to_string();
            }
            return self_wxid.to_string();
        }
        self.resolve_display_name(
            sender_wxid,
            binding.is_room.then_some(binding.wxid.as_str()),
        )
        .await
    }

    pub(crate) async fn resolve_direct_room_mentions_for_caption(
        &self,
        self_wxid: &str,
        room_wxid: &str,
        text: &str,
    ) -> Option<(String, String)> {
        if !text.contains('@')
            || !(room_wxid.ends_with("@chatroom") || room_wxid.ends_with("@im.chatroom"))
        {
            return None;
        }
        let mut members = self
            .store
            .list_room_members(room_wxid)
            .await
            .unwrap_or_default();
        if members.is_empty()
            && let Ok((fetched, _)) = self
                .wx
                .get_chatroom_members_with_avatars(self_wxid, room_wxid)
                .await
            && !fetched.is_empty()
        {
            let _ = self.store.upsert_room_members(&fetched).await;
            members = fetched;
        }
        resolve_direct_room_mentions_detailed(text, &members, self_wxid).ok()
    }

    pub(super) async fn resolve_pat_name(&self, conversation_id: &str, uid: &str, self_wxid: &str) -> String {
        if uid.is_empty() {
            return String::new();
        }
        if uid == self_wxid {
            return if self.is_en().await { "Me" } else { "我" }.into();
        }
        if let Ok(Some(c)) = self.store.get_contact(uid).await
            && !c.remark.trim().is_empty()
        {
            return c.remark.trim().to_string();
        }
        if (conversation_id.ends_with("@chatroom") || conversation_id.ends_with("@im.chatroom"))
            && let Ok(Some(m)) = self.store.get_room_member(conversation_id, uid).await
            && !m.best_name().trim().is_empty()
            && m.best_name().trim() != uid
        {
            return m.best_name().trim().to_string();
        }
        if let Ok(Some(c)) = self.store.get_contact(uid).await
            && !c.display_name().trim().is_empty()
            && c.display_name().trim() != uid
        {
            return c.display_name().trim().to_string();
        }
        uid.to_string()
    }
}

#[cfg(test)]
mod unarchive_barrier_tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_messages_wait_for_in_flight_unarchive_before_proceeding() {
        let archived = Mutex::new(HashSet::from([-1001234567890_i64]));
        let in_flight: InFlightUnarchiveMap = Arc::new(std::sync::Mutex::new(HashMap::new()));

        let guard = match claim_or_wait_unarchive(&archived, &in_flight, -1001234567890).await {
            UnarchiveSlot::Claimed(g) => g,
            _ => panic!("first caller should claim the archived chat"),
        };

        // Second concurrent message must wait rather than race ahead as NotArchived.
        let waiter = match claim_or_wait_unarchive(&archived, &in_flight, -1001234567890).await {
            UnarchiveSlot::Wait(w) => w,
            _ => panic!("second caller must wait for in-flight unarchive"),
        };

        let waiter_task = tokio::spawn(async move {
            waiter.await;
            true
        });

        // While guard is still held, waiter must not have woken yet.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter_task.is_finished());

        // Dropping the guard removes the entry and wakes all waiting messages.
        drop(guard);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), waiter_task)
                .await
                .expect("waiter should wake after unarchive completes")
                .unwrap()
        );
        assert!(in_flight.lock().unwrap().is_empty());

        // Subsequent messages see NotArchived with zero wait.
        assert!(matches!(
            claim_or_wait_unarchive(&archived, &in_flight, -1001234567890).await,
            UnarchiveSlot::NotArchived
        ));
    }
}

