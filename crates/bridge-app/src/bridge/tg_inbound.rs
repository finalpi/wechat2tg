use super::*;

/// Upper bound on WeChat's server-side revoke window (3 hours for files + 5 min clock skew).
/// Deleting older Telegram history should not spam WeChat `revoke_msg`.
const MAX_WECHAT_REVOKE_WINDOW_SECS: i64 = 11_100;

impl Bridge {
    async fn resolve_deleted_link(
        &self,
        source: MtprotoRole,
        chat_id: Option<i64>,
        msg_id: i32,
    ) -> Option<MessageLink> {
        match chat_id {
            Some(cid) => self
                .store
                .find_link_by_tg(cid, i64::from(msg_id))
                .await
                .ok()
                .flatten(),
            None => {
                // Telegram `UpdateDeleteMessages` (basic groups & private chats) omits `chat_id`.
                // Only Bot MTProto IDs share the Bot-side `tg_message_id` sequence stored in
                // `message_links` (and only arrive when the sender deleted for everyone).
                if source != MtprotoRole::Bot {
                    return None;
                }
                self.store
                    .find_unique_non_channel_link_by_tg_msg(i64::from(msg_id))
                    .await
                    .ok()
                    .flatten()
            }
        }
    }

    pub async fn handle_mtproto_event(&self, event: MtprotoEvent) {
        match event {
            MtprotoEvent::MessagesDeleted {
                source,
                chat_id,
                message_ids,
            } => {
                debug!(
                    ?source,
                    has_chat_id = chat_id.is_some(),
                    count = message_ids.len(),
                    "received Telegram MessagesDeleted event"
                );
                if chat_id.is_none() && source != MtprotoRole::Bot {
                    return;
                }
                let Some(self_wxid) = self.active_wxid().await else {
                    return;
                };
                let now = Utc::now().timestamp();
                for msg_id in message_ids {
                    let Some(link) = self.resolve_deleted_link(source, chat_id, msg_id).await
                    else {
                        continue;
                    };
                    let resolved_chat_id = link.tg_chat_id;
                    if link.wx_sender_id != self_wxid
                        || link.wx_msg_id.is_empty()
                        || !link.wx_msg_id.parse::<u64>().is_ok_and(|id| id > 0)
                        || !self
                            .store
                            .get_binding_by_tg(resolved_chat_id, link.tg_topic_id)
                            .await
                            .ok()
                            .flatten()
                            .is_some_and(|b| b.wxid == link.wx_conversation_id)
                    {
                        continue;
                    }
                    if link.created_at > 0
                        && now.saturating_sub(link.created_at) > MAX_WECHAT_REVOKE_WINDOW_SECS
                    {
                        continue;
                    }
                    let Some(client_msg_id) = link.wx_client_msg_id else {
                        continue;
                    };
                    let revoke_req = format!("revoke:{self_wxid}:{}", link.wx_msg_id);
                    if !matches!(
                        self.store
                            .reserve_send(&revoke_req, &link.wx_conversation_id)
                            .await,
                        Ok(bridge_storage::SendReservation::Fresh)
                    ) {
                        continue;
                    }
                    match self
                        .wx
                        .revoke_msg(
                            &self_wxid,
                            &link.wx_conversation_id,
                            &link.wx_msg_id,
                            client_msg_id,
                            link.created_at,
                        )
                        .await
                    {
                        Ok(()) => {
                            let _ = self.store.complete_send(&revoke_req, "revoked").await;
                            if let Ok(Some(id)) = self
                                .store
                                .find_inbox_id(&link.wx_conversation_id, &link.wx_msg_id)
                                .await
                                && let Ok(Some(mut row)) = self.store.get_inbox_message(id).await
                            {
                                row.revoke_status = Some("revoked".into());
                                row.revoked_at = Some(now);
                                row.revoke_telegram_status = Some("synced".into());
                                if self.store.insert_inbox_message(&row).await.is_ok()
                                    && let Some(ref wui) = self.webui_state
                                {
                                    wui.publish_event(WebUiEvent::Message {
                                        message: Box::new(row),
                                    });
                                }
                            }
                            info!(
                                ?source,
                                wx_msg_id = %link.wx_msg_id,
                                tg_chat_id = resolved_chat_id,
                                tg_msg_id = msg_id,
                                "mirrored Telegram deletion -> WeChat revoke"
                            );
                        }
                        Err(err) => {
                            let _ = self.store.complete_send(&revoke_req, "failed").await;
                            warn!(
                                %err,
                                ?source,
                                wx_msg_id = %link.wx_msg_id,
                                "WeChat revoke failed for deleted Telegram message"
                            );
                        }
                    }
                }
            }
            MtprotoEvent::OtherUserGroupMessage {
                chat_id,
                topic_id,
                message_id,
                sender_user_id,
                sender_name,
                text,
                custom_spans,
                location,
                has_media,
            } => {
                if sender_user_id == self.bot_id || sender_user_id == self.owner_id() {
                    return;
                }
                let _route = self.group_create_lock.read().await;
                let Ok(Some(binding)) = self.store.get_binding_by_tg(chat_id, topic_id).await
                else {
                    return;
                };
                if !binding.forward_others || text.starts_with('/') {
                    return;
                }
                let Some(wxid) = self.active_wxid().await else {
                    return;
                };
                self.unarchive_if_needed(&binding).await;
                self.sender_streak.reset(chat_id, topic_id);
                let send_media_sender_label =
                    self.cfg.telegram_sender_name_prefix && text.trim().is_empty();
                if let Some((lat, lon, title, addr)) = location {
                    if !self
                        .reserve_part(chat_id, i64::from(message_id), &binding.wxid, "location")
                        .await
                    {
                        return;
                    }
                    let en = self.is_en().await;
                    let label_title = title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(if en { "Location" } else { "位置" })
                        .to_string();
                    let label_addr = addr.unwrap_or_default();
                    let conv_lock = self.conversation_send_lock(&binding.wxid).await;
                    let _echo_guard = conv_lock.lock().await;
                    self.maybe_send_media_sender_label(
                        &wxid,
                        &binding.wxid,
                        send_media_sender_label,
                        sender_name.as_deref(),
                    )
                    .await;
                    let send_res = self
                        .wx
                        .share_location(&wxid, &binding.wxid, lat, lon, &label_title, &label_addr)
                        .await;
                    let receipt = send_res.as_ref().cloned().unwrap_or_default();
                    let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
                    crate::notify::wechat_delivery(confirmed);
                    let definite_fail = send_res
                        .as_ref()
                        .err()
                        .is_some_and(is_definite_wechat_send_rejection);
                    self.journal_telegram_with_failure(
                        &binding,
                        i64::from(message_id),
                        &wxid,
                        "location",
                        "location",
                        &label_title,
                        None,
                        &receipt,
                        definite_fail,
                    )
                    .await;
                    drop(_echo_guard);
                    if !confirmed {
                        let notice = match send_res {
                            Err(e) if definite_fail => {
                                if en {
                                    format!(
                                        "❌ Failed to forward member location: {}",
                                        escape_html(&e.to_string())
                                    )
                                } else {
                                    format!(
                                        "❌ 转发群成员位置失败：{}",
                                        escape_html(&e.to_string())
                                    )
                                }
                            }
                            _ => if en {
                                "Location delivery unconfirmed. Please check WeChat before retrying."
                            } else {
                                "位置发送结果未确认，请先在微信中核对，避免重复发送。"
                            }
                            .into(),
                        };
                        let _ = self
                            .tg
                            .send_message(
                                chat_id,
                                &notice,
                                &SendOptions {
                                    topic_id,
                                    reply_to_message_id: Some(i64::from(message_id)),
                                    ..Default::default()
                                },
                            )
                            .await;
                    }
                    return;
                }
                if has_media
                    && let Some(user_mtp) = &self.user_mtproto
                    && self
                        .reserve_part(chat_id, i64::from(message_id), &binding.wxid, "media")
                        .await
                {
                    match user_mtp
                        .download_group_message_media(chat_id, message_id, 50 * 1024 * 1024)
                        .await
                    {
                        Ok(dl) if !dl.bytes.is_empty() => {
                            let conv_lock = self.conversation_send_lock(&binding.wxid).await;
                            let _echo_guard = conv_lock.lock().await;
                            let file_name_for_wx = prefix_media_filename(
                                self.cfg.telegram_sender_name_prefix,
                                false,
                                sender_name.as_deref(),
                                &dl.file_name,
                            );
                            let (journal_kind, attachment, send_res) = match dl.kind.as_str() {
                                "photo" => {
                                    let att = self
                                        .cache_inbound_file(&dl.bytes, &dl.file_name, "image")
                                        .await;
                                    let padded = pad_small_image_for_wechat(&dl.bytes, &dl.file_name)
                                        .unwrap_or(dl.bytes);
                                    self.maybe_send_media_sender_label(
                                        &wxid,
                                        &binding.wxid,
                                        send_media_sender_label,
                                        sender_name.as_deref(),
                                    )
                                    .await;
                                    (
                                        "image",
                                        att,
                                        self.wx.send_image(&wxid, &binding.wxid, &padded).await,
                                    )
                                }
                                "sticker" => {
                                    let ext = dl
                                        .file_name
                                        .rsplit_once('.')
                                        .map(|(_, e)| e)
                                        .filter(|e| !e.is_empty())
                                        .unwrap_or(match dl.mime_type.as_str() {
                                            "video/webm" => "webm",
                                            "application/x-tgsticker" => "tgs",
                                            _ => "webp",
                                        });
                                    match self.media.sticker_to_gif(&dl.bytes, ext).await {
                                        Ok(gif) => {
                                            let att = self
                                                .cache_inbound_file(&gif, "sticker.gif", "image")
                                                .await;
                                            self.maybe_send_media_sender_label(
                                                &wxid,
                                                &binding.wxid,
                                                send_media_sender_label,
                                                sender_name.as_deref(),
                                            )
                                            .await;
                                            (
                                                "emoji",
                                                att,
                                                self.wx
                                                    .send_emoji_bytes(&wxid, &binding.wxid, &gif)
                                                    .await,
                                            )
                                        }
                                        Err(e) => ("emoji", None, Err(e)),
                                    }
                                }
                                "voice" => {
                                    let att = self
                                        .cache_inbound_file(&dl.bytes, &dl.file_name, "voice")
                                        .await;
                                    let res = match self.media.audio_to_silk(&dl.bytes, "ogg").await
                                    {
                                        Ok((silk, dur_ms)) => {
                                            let ms = dur_ms
                                                .max(u64::from(dl.duration_sec.max(1)) * 1000)
                                                .min(u64::from(u32::MAX))
                                                as u32;
                                            self.maybe_send_media_sender_label(
                                                &wxid,
                                                &binding.wxid,
                                                send_media_sender_label,
                                                sender_name.as_deref(),
                                            )
                                            .await;
                                            self.wx
                                                .send_voice(&wxid, &binding.wxid, &silk, ms, 4)
                                                .await
                                        }
                                        Err(silk_err) => {
                                            warn!(%silk_err, "OtherUserGroupMessage SILK encode failed; falling back to MP3");
                                            match self.media.ogg_to_mp3(&dl.bytes).await {
                                                Ok(mp3) => {
                                                    self.maybe_send_media_sender_label(
                                                        &wxid,
                                                        &binding.wxid,
                                                        send_media_sender_label,
                                                        sender_name.as_deref(),
                                                    )
                                                    .await;
                                                    self.wx
                                                        .send_voice(
                                                            &wxid,
                                                            &binding.wxid,
                                                            &mp3,
                                                            dl.duration_sec.max(1) * 1000,
                                                            2,
                                                        )
                                                        .await
                                                }
                                                Err(e) => Err(e),
                                            }
                                        }
                                    };
                                    ("voice", att, res)
                                }
                                "video" => {
                                    let att = self
                                        .cache_inbound_file(&dl.bytes, &dl.file_name, "video")
                                        .await;
                                    let res = if dl.bytes.len() <= 25 * 1024 * 1024 {
                                        let thumb = self
                                            .media
                                            .extract_video_thumbnail_jpeg(&dl.bytes)
                                            .await
                                            .unwrap_or_default();
                                        self.maybe_send_media_sender_label(
                                            &wxid,
                                            &binding.wxid,
                                            send_media_sender_label,
                                            sender_name.as_deref(),
                                        )
                                        .await;
                                        self.wx
                                            .send_video(
                                                &wxid,
                                                &binding.wxid,
                                                &dl.bytes,
                                                &thumb,
                                                dl.duration_sec.max(1),
                                            )
                                            .await
                                    } else {
                                        self.wx
                                            .send_file(
                                                &wxid,
                                                &binding.wxid,
                                                &file_name_for_wx,
                                                dl.bytes,
                                            )
                                            .await
                                    };
                                    ("video", att, res)
                                }
                                "animation" => {
                                    let is_gif = dl.mime_type.eq_ignore_ascii_case("image/gif")
                                        || dl.bytes.starts_with(b"GIF8")
                                        || dl.file_name.to_ascii_lowercase().ends_with(".gif");
                                    if is_gif && dl.bytes.len() <= 1024 * 1024 {
                                        let att = self
                                            .cache_inbound_file(&dl.bytes, &dl.file_name, "image")
                                            .await;
                                        self.maybe_send_media_sender_label(
                                            &wxid,
                                            &binding.wxid,
                                            send_media_sender_label,
                                            sender_name.as_deref(),
                                        )
                                        .await;
                                        (
                                            "emoji",
                                            att,
                                            self.wx
                                                .send_emoji_bytes(&wxid, &binding.wxid, &dl.bytes)
                                                .await,
                                        )
                                    } else if dl.bytes.len() <= 25 * 1024 * 1024 {
                                        let conv_ext = if is_gif { "gif" } else { "mp4" };
                                        match self.media.sticker_to_gif(&dl.bytes, conv_ext).await {
                                            Ok(gif) if !gif.is_empty() && gif.len() <= 1024 * 1024 => {
                                                let att = self
                                                    .cache_inbound_file(&gif, "animation.gif", "image")
                                                    .await;
                                                self.maybe_send_media_sender_label(
                                                    &wxid,
                                                    &binding.wxid,
                                                    send_media_sender_label,
                                                    sender_name.as_deref(),
                                                )
                                                .await;
                                                (
                                                    "emoji",
                                                    att,
                                                    self.wx
                                                        .send_emoji_bytes(&wxid, &binding.wxid, &gif)
                                                        .await,
                                                )
                                            }
                                            _ if is_gif => {
                                                let att = self
                                                    .cache_inbound_file(&dl.bytes, &dl.file_name, "file")
                                                    .await;
                                                let res = self
                                                    .wx
                                                    .send_file(
                                                        &wxid,
                                                        &binding.wxid,
                                                        &file_name_for_wx,
                                                        dl.bytes,
                                                    )
                                                    .await;
                                                ("file", att, res)
                                            }
                                            _ => {
                                                let att = self
                                                    .cache_inbound_file(&dl.bytes, &dl.file_name, "video")
                                                    .await;
                                                let thumb = self
                                                    .media
                                                    .extract_video_thumbnail_jpeg(&dl.bytes)
                                                    .await
                                                    .unwrap_or_default();
                                                self.maybe_send_media_sender_label(
                                                    &wxid,
                                                    &binding.wxid,
                                                    send_media_sender_label,
                                                    sender_name.as_deref(),
                                                )
                                                .await;
                                                let res = self
                                                    .wx
                                                    .send_video(
                                                        &wxid,
                                                        &binding.wxid,
                                                        &dl.bytes,
                                                        &thumb,
                                                        dl.duration_sec.max(1),
                                                    )
                                                    .await;
                                                ("video", att, res)
                                            }
                                        }
                                    } else {
                                        let att = self
                                            .cache_inbound_file(&dl.bytes, &dl.file_name, "file")
                                            .await;
                                        let res = self
                                            .wx
                                            .send_file(
                                                &wxid,
                                                &binding.wxid,
                                                &file_name_for_wx,
                                                dl.bytes,
                                            )
                                            .await;
                                        ("file", att, res)
                                    }
                                }
                                _ => {
                                    let att = self
                                        .cache_inbound_file(&dl.bytes, &dl.file_name, "file")
                                        .await;
                                    (
                                        "file",
                                        att,
                                        self.wx
                                            .send_file(
                                                &wxid,
                                                &binding.wxid,
                                                &file_name_for_wx,
                                                dl.bytes,
                                            )
                                            .await,
                                    )
                                }
                            };
                            let receipt = send_res.as_ref().cloned().unwrap_or_default();
                            let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
                            crate::notify::wechat_delivery(confirmed);
                            let definite_fail = send_res
                                .as_ref()
                                .err()
                                .is_some_and(is_definite_wechat_send_rejection);
                            let journal_body = if matches!(journal_kind, "file" | "audio") {
                                dl.file_name.as_str()
                            } else {
                                ""
                            };
                            self.journal_telegram_with_failure(
                                &binding,
                                i64::from(message_id),
                                &wxid,
                                "media",
                                journal_kind,
                                journal_body,
                                attachment,
                                &receipt,
                                definite_fail,
                            )
                            .await;
                            drop(_echo_guard);
                            if !confirmed {
                                let en = self.is_en().await;
                                let err_text = match send_res {
                                    Err(e) if definite_fail => {
                                        if en {
                                            format!(
                                                "❌ Failed to forward member media: {}",
                                                escape_html(&e.to_string())
                                            )
                                        } else {
                                            format!(
                                                "❌ 转发群成员媒体失败：{}",
                                                escape_html(&e.to_string())
                                            )
                                        }
                                    }
                                    _ => if en {
                                        "WeChat send receipt not received. Please check WeChat before retrying."
                                    } else {
                                        "未拿到微信发送回执，请先在微信核对，避免重复发送。"
                                    }
                                    .into(),
                                };
                                let _ = self
                                    .tg
                                    .send_message(
                                        chat_id,
                                        &err_text,
                                        &SendOptions {
                                            topic_id,
                                            reply_to_message_id: Some(i64::from(message_id)),
                                            ..Default::default()
                                        },
                                    )
                                    .await;
                            }
                        }
                        Err(err) => {
                            warn!(%err, chat_id, message_id, "failed to download OtherUserGroupMessage media");
                            let _ = self
                                .store
                                .complete_send(
                                    &format!("telegram:{}:{chat_id}:{message_id}:media", self.bot_id),
                                    "failed",
                                )
                                .await;
                        }
                        Ok(_) => {
                            let _ = self
                                .store
                                .complete_send(
                                    &format!("telegram:{}:{chat_id}:{message_id}:media", self.bot_id),
                                    "failed",
                                )
                                .await;
                        }
                    }
                }
                if text.trim().is_empty() {
                    return;
                }
                if !self
                    .reserve_part(chat_id, i64::from(message_id), &binding.wxid, "text")
                    .await
                {
                    return;
                }
                let restored = if custom_spans.is_empty() {
                    text
                } else {
                    bridge_core::restore_wechat_aliases(&text, custom_spans)
                };
                let outbound = apply_telegram_sender_prefix(
                    self.cfg.telegram_sender_name_prefix,
                    false,
                    sender_name.as_deref(),
                    &restored,
                    false,
                );
                let conv_lock = self.conversation_send_lock(&binding.wxid).await;
                let _echo_guard = conv_lock.lock().await;
                let send_res = self.wx.send_text(&wxid, &binding.wxid, &outbound, "").await;
                let receipt = send_res.as_ref().cloned().unwrap_or_default();
                let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
                crate::notify::wechat_delivery(confirmed);
                let definite_fail = send_res
                    .as_ref()
                    .err()
                    .is_some_and(is_definite_wechat_send_rejection);
                self.journal_telegram_with_failure(
                    &binding,
                    i64::from(message_id),
                    &wxid,
                    "text",
                    "text",
                    &outbound,
                    None,
                    &receipt,
                    definite_fail,
                )
                .await;
                drop(_echo_guard);
                if !confirmed {
                    let en = self.is_en().await;
                    let err_text = match send_res {
                        Err(e) if definite_fail => {
                            if en {
                                format!("❌ Send failed: {}", escape_html(&e.to_string()))
                            } else {
                                format!("❌ 发送失败：{}", escape_html(&e.to_string()))
                            }
                        }
                        _ => if en {
                            "WeChat send receipt not received. Please check WeChat before retrying."
                        } else {
                            "未拿到微信发送回执，请先在微信核对，避免重复发送。"
                        }
                        .into(),
                    };
                    let _ = self
                        .tg
                        .send_message(
                            chat_id,
                            &err_text,
                            &SendOptions {
                                topic_id,
                                reply_to_message_id: Some(i64::from(message_id)),
                                ..Default::default()
                            },
                        )
                        .await;
                }
            }
        }
    }

    pub(super) async fn send_tg_file(
        &self,
        wxid: &str,
        to: &str,
        msg: &TgMessage,
        name: &str,
        size: u64,
    ) -> Result<wechat_pad::SendReceipt> {
        if size > 1024 * 1024 * 1024 {
            let msg = if self.is_en().await {
                "WeChat file size limit is 1 GiB"
            } else {
                "微信文件上限 1 GiB"
            };
            anyhow::bail!("{msg}");
        }
        let path = spool_path(&uuid::Uuid::new_v4().to_string())?;
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;

        // Use native Telegram reaction (`👀` -> `👌`) + `sendChatAction(upload_document)`
        // instead of posting & deleting a confusing "正在从 Telegram 下载…" progress bubble.
        let _ = self
            .tg
            .set_message_reaction(msg.chat.id, msg.message_id, "👀")
            .await;

        struct ChatActionGuard(tokio::task::JoinHandle<()>);
        impl Drop for ChatActionGuard {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let tg_action = self.tg.clone();
        let action_chat = msg.chat.id;
        let action_topic = msg.message_thread_id;
        let _action_guard = ChatActionGuard(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(4));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let _ = tg_action
                    .send_chat_action(action_chat, action_topic, "upload_document")
                    .await;
            }
        }));

        let result = async {
            self.bot_mtproto
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("MTProto unavailable"))?
                .download_doc_to_with_progress(
                    msg.chat.id,
                    msg.message_id as i32,
                    &path,
                    size,
                    None,
                )
                .await?;
            self.wx
                .send_file_path_with_progress(wxid, to, name, &path, None)
                .await
        }
        .await;

        let _ = tokio::fs::remove_file(path).await;
        match &result {
            Ok(receipt) if receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0) => {
                let _ = self
                    .tg
                    .set_message_reaction(msg.chat.id, msg.message_id, "👌")
                    .await;
            }
            _ => {
                let _ = self
                    .tg
                    .clear_message_reaction(msg.chat.id, msg.message_id)
                    .await;
            }
        }
        result
    }

    pub(super) async fn download_tg_media(
        &self,
        chat_id: i64,
        message_id: i64,
        file_id: &str,
        file_size: Option<u64>,
        fallback_name: &str,
    ) -> Result<(String, Vec<u8>)> {
        if file_size.is_some_and(|s| s > BOT_API_DOWNLOAD_SAFE_BYTES)
            && let Some(bot_mtp) = &self.bot_mtproto
        {
            let bytes = bot_mtp
                .download_message_media(chat_id, message_id as i32)
                .await?;
            return Ok((fallback_name.to_string(), bytes));
        }

        match self.tg.download_file_bytes(file_id).await {
            Ok(res) => Ok(res),
            Err(err) => {
                let desc = err.to_string().to_ascii_lowercase();
                if desc.contains("too big")
                    && let Some(bot_mtp) = &self.bot_mtproto
                {
                    let bytes = bot_mtp
                        .download_message_media(chat_id, message_id as i32)
                        .await?;
                    return Ok((fallback_name.to_string(), bytes));
                }
                Err(anyhow::anyhow!("{err}"))
            }
        }
    }

    /// Handles an incoming Telegram message (commands or bound conversation reply -> WeChat).
    pub(super) async fn restore_entities(
        &self,
        m: &TgMessage,
        text: &str,
        entities: Option<&[telegram::TgMessageEntity]>,
    ) -> String {
        let mut spans: Vec<_> = entities
            .into_iter()
            .flatten()
            .filter(|e| e.kind == "custom_emoji")
            .filter_map(|e| Some((e.offset, e.length, e.custom_emoji_id.clone()?)))
            .collect();
        if spans.is_empty()
            && !m.has_protected_content
            && bridge_core::may_have_pack_emoji(text)
            && let (Some(bot), Some(sender)) = (&self.bot_mtproto, &m.from)
            && let Ok(Ok(found)) = tokio::time::timeout(
                Duration::from_millis(1500),
                bot.custom_spans(m.chat.id, m.message_id as i32, sender.id, text),
            )
            .await
        {
            spans = found;
        }
        bridge_core::restore_wechat_aliases(text, spans)
    }

    pub(crate) async fn resolve_member_mention_name(
        &self,
        room_wxid: &str,
        member_wxid: &str,
        remote_msg_id: Option<&str>,
    ) -> String {
        if let Ok(Some(m)) = self.store.get_room_member(room_wxid, member_wxid).await {
            let best = m.best_name().trim();
            if !best.is_empty() && best != member_wxid {
                return best.to_string();
            }
        }
        if let Ok(Some(c)) = self.store.get_contact(member_wxid).await {
            let best = c.display_name().trim();
            if !best.is_empty() && best != member_wxid {
                return best.to_string();
            }
        }
        if let Some(rid) = remote_msg_id.filter(|s| !s.is_empty() && *s != "0")
            && let Ok(Some(row)) = self.store.get_inbox_by_remote(room_wxid, rid).await
            && let Some(raw_name) = row.sender_name.as_deref()
        {
            let plain = strip_html_for_plain(raw_name);
            let trimmed = plain.trim();
            if !trimmed.is_empty() && trimmed != member_wxid {
                return trimmed.to_string();
            }
        }
        member_wxid.to_string()
    }

    pub async fn handle_telegram_message(self: &Arc<Self>, msg: TgMessage) {
        // Match `v6:TelegramBotClient.ts:240-244`: every incoming Telegram message (including commands)
        // resets the consecutive-sender streak for its chat/topic.
        self.sender_streak.reset(msg.chat.id, msg.message_thread_id);
        // Old commands must never run after a cutover. Ordinary messages have
        // their own durable idempotency key and may be delivered from backlog.
        if msg.date < self.started_at - 30
            && msg.text.as_deref().is_some_and(|t| t.starts_with('/'))
        {
            if msg.from.as_ref().is_some_and(|u| u.id == self.owner_id()) {
                let en = self.is_en().await;
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        if en {
                            "The action before switching was not executed. Please check and resend the command."
                        } else {
                            "切换前的操作未执行，请核对后重新发命令。"
                        },
                        &SendOptions {
                            topic_id: msg.message_thread_id,
                            reply_to_message_id: Some(msg.message_id),
                            ..Default::default()
                        },
                    )
                    .await;
            }
            return;
        }
        if msg.from.as_ref().is_some_and(|u| u.is_bot) {
            return;
        }
        let sender_id = msg.from.as_ref().map(|u| u.id).unwrap_or(0);
        let cmd_text_opt = msg
            .text
            .as_deref()
            .filter(|t| t.starts_with('/'))
            .or_else(|| {
                msg.caption
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| c.starts_with("/follow"))
            });
        // Fresh install without TG_OWNER_ID: only explicit /login or /flogin auto-claims owner;
        // /start and /help remain viewable unbound until the user starts onboarding (`v6` parity).
        let cmd_base = cmd_text_opt
            .and_then(|raw| raw.split_whitespace().next())
            .and_then(|c| c.split('@').next());
        let unbound_private_onboarding_cmd = self.owner_id() == 0
            && msg.chat.kind == "private"
            && msg.chat.id > 0
            && sender_id == msg.chat.id
            && matches!(cmd_base, Some("/start" | "/help"));
        if self.owner_id() == 0
            && msg.chat.kind == "private"
            && msg.chat.id > 0
            && sender_id == msg.chat.id
            && matches!(cmd_base, Some("/login" | "/flogin"))
        {
            self.claim_owner(msg.chat.id).await;
        }
        let is_owner = self.owner_id() > 0 && sender_id == self.owner_id();
        if is_owner
            && let Some(u) = msg.from.as_ref()
        {
            self.interactions.lock().await.owner_is_premium = Some(u.is_premium.unwrap_or(false));
        }
        if let Some(text) = cmd_text_opt {
            if is_owner || unbound_private_onboarding_cmd {
                let command = text.split_whitespace().next().unwrap_or("");
                if let Some((_, name)) = command.split_once('@')
                    && !self
                        .bot_username
                        .as_deref()
                        .is_some_and(|own| own.eq_ignore_ascii_case(name))
                {
                    return;
                }
                if matches!(
                    command.split('@').next(),
                    Some(
                        "/tglogin"
                            | "/tgcode"
                            | "/tg2fa"
                            | "/login"
                            | "/flogin"
                            | "/relogin"
                            | "/logout"
                            | "/tglogout"
                    )
                ) && msg.chat.kind != "private"
                {
                    let en = self.runtime_cfg.read().await.language.starts_with("en");
                    let _ = self
                        .tg
                        .send_message(
                            msg.chat.id,
                            if en {
                                "This command cannot be used in groups"
                            } else {
                                "该命令无法在群组中使用"
                            },
                            &SendOptions {
                                topic_id: msg.message_thread_id,
                                ..Default::default()
                            },
                        )
                        .await;
                    return;
                }
                Box::pin(self.handle_command(&msg, text)).await;
            } else if msg.chat.kind == "private" {
                let en = self.runtime_cfg.read().await.language.starts_with("en");
                let _ = self
                    .tg
                    .send_message(
                        msg.chat.id,
                        if en {
                            "Sorry, you are not authorized to interact with this bot."
                        } else {
                            "抱歉，您无权与此机器人交互。"
                        },
                        &SendOptions::default(),
                    )
                    .await;
            }
            return;
        }

        if !is_owner && msg.chat.kind == "private" {
            let en = self.runtime_cfg.read().await.language.starts_with("en");
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    if en {
                        "Sorry, you are not authorized to interact with this bot."
                    } else {
                        "抱歉，您无权与此机器人交互。"
                    },
                    &SendOptions::default(),
                )
                .await;
            return;
        }

        if is_owner {
            self.remember_sticker(&msg).await;
        }
        // Interactive Telegram User MTProto login (phone / 2FA) in owner DM runs BEFORE binding check!
        if is_owner && msg.date >= self.started_at - 30 && self.handle_tg_auth_text(&msg).await {
            return;
        }
        if is_owner
            && msg.date >= self.started_at - 30
            && Box::pin(self.handle_pending_command(&msg)).await
        {
            return;
        }
        // Handle Blacklist Add / Search pending text prompts BEFORE binding check so owner private chat works!
        if is_owner
            && msg.date >= self.started_at - 30
            && let Some(raw_input) = msg.text.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let bl_prompt = {
                let scope_k = (msg.chat.id, msg.message_thread_id);
                let mut interactions = self.interactions.lock().await;
                if interactions.is_pending_prompt_fresh(&scope_k)
                    && matches!(
                        interactions.pending_prompts.get(&scope_k),
                        Some(
                            PendingTextPrompt::BlacklistAdd { .. }
                                | PendingTextPrompt::BlacklistSearch { .. }
                                | PendingTextPrompt::BlacklistEditNote { .. }
                                | PendingTextPrompt::BlacklistEditName { .. }
                        )
                    )
                {
                    interactions.take_pending_prompt(&scope_k)
                } else {
                    None
                }
            };
            if let Some(prompt) = bl_prompt {
                match prompt {
                    PendingTextPrompt::BlacklistAdd { panel_msg_id } => {
                        let (q_raw, note_raw) = raw_input
                            .split_once('|')
                            .map(|(a, b)| (a.trim(), b.trim()))
                            .unwrap_or((raw_input.trim(), ""));
                        let q = q_raw;
                        let note_str: String = note_raw.chars().take(200).collect();
                        let exact_id = is_likely_raw_wxid(q);
                        let mut matches: Vec<(String, String, i32)> = Vec::new();
                        if !exact_id {
                            let mut seen_ids = std::collections::HashSet::new();
                            if let Ok(rooms) = self.store.list_rooms(Some(q), 20).await {
                                for r in rooms {
                                    if seen_ids.insert(r.chatroom_id.clone()) {
                                        matches.push((r.chatroom_id.clone(), r.display_name().to_string(), 1));
                                    }
                                }
                            }
                            if let Ok(contacts) = self.store.list_contacts(Some(q), 20).await {
                                for c in contacts {
                                    if c.wxid.ends_with("@chatroom") || c.wxid.ends_with("@im.chatroom") {
                                        continue;
                                    }
                                    if seen_ids.insert(c.wxid.clone()) {
                                        let kind = crate::commands::classify_blacklist_kind(
                                            &c.wxid,
                                            c.verify_flag,
                                        );
                                        matches.push((c.wxid.clone(), c.display_name().to_string(), kind));
                                    }
                                }
                            }
                            let q_low = q.to_ascii_lowercase();
                            if let Ok(bindings) = self.store.list_bindings().await {
                                for b in bindings {
                                    if seen_ids.contains(&b.wxid) {
                                        continue;
                                    }
                                    let name = if b.title.trim().is_empty() {
                                        b.wxid.clone()
                                    } else {
                                        b.title.trim().to_string()
                                    };
                                    if b.wxid.to_ascii_lowercase().contains(&q_low)
                                        || name.to_ascii_lowercase().contains(&q_low)
                                    {
                                        seen_ids.insert(b.wxid.clone());
                                        let kind = if b.is_room {
                                            1
                                        } else {
                                            crate::commands::classify_blacklist_kind(&b.wxid, None)
                                        };
                                        matches.push((b.wxid, name, kind));
                                    }
                                }
                            }
                        }
                        if !exact_id && !matches.is_empty() {
                            let sess_tok = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                            {
                                let mut inter = self.interactions.lock().await;
                                inter.blacklist_pick_sessions.insert(
                                    sess_tok.clone(),
                                    crate::interactions::BlacklistCandidateSession {
                                        query: q.to_string(),
                                        note: note_str.clone(),
                                        candidates: matches,
                                        include_research: true,
                                        created: std::time::Instant::now(),
                                    },
                                );
                            }
                            self.show_blacklist_candidate_picker(
                                msg.chat.id,
                                msg.message_thread_id,
                                &sess_tok,
                                1,
                                panel_msg_id,
                            )
                            .await;
                            return;
                        }
                        let (target_wxid, target_title, target_kind) = if let Some((id, name, kind)) =
                            matches.into_iter().next()
                        {
                            (id, name, kind)
                        } else if exact_id {
                            let is_room =
                                q.ends_with("@chatroom") || q.ends_with("@im.chatroom");
                            let (title, _) = self.conversation_meta(q, is_room).await;
                            let verify_flag = self
                                .store
                                .get_contact(q)
                                .await
                                .ok()
                                .flatten()
                                .and_then(|c| c.verify_flag);
                            let kind = crate::commands::classify_blacklist_kind(q, verify_flag);
                            (q.to_string(), title, kind)
                        } else {
                            let en = self.is_en().await;
                            let html = if en {
                                format!(
                                    "<b>Add to Blacklist</b>\n\nNo matching group or contact found for \"<code>{}</code>\".\n\n<i>Send /sync to refresh contacts, browse by category below, or enter a full WeChat ID (e.g. <code>wxid_...</code> / <code>...@chatroom</code>).</i>",
                                    escape_html(q)
                                )
                            } else {
                                format!(
                                    "<b>添加黑名单</b>\n\n未在通讯录中找到匹配「<code>{}</code>」的群聊或联系人。\n\n<i>可先发送 /sync 同步通讯录，或点击下方按分类浏览，也可直接输入完整微信 ID（如 <code>wxid_...</code> / <code>...@chatroom</code>）。</i>",
                                    escape_html(q)
                                )
                            };
                            let kb = InlineKeyboardMarkup {
                                rows: vec![
                                    vec![
                                        InlineButton::callback(
                                            if en { "👥 Browse Groups" } else { "👥 浏览群聊" },
                                            "bl:ab:room:0",
                                        ),
                                        InlineButton::callback(
                                            if en { "👤 Browse Friends" } else { "👤 浏览好友" },
                                            "bl:ab:contact:0",
                                        ),
                                        InlineButton::callback(
                                            if en { "📰 Browse Officials" } else { "📰 浏览公众号" },
                                            "bl:ab:official:0",
                                        ),
                                    ],
                                    vec![
                                        InlineButton::callback(
                                            if en { "Re-enter" } else { "重新输入" },
                                            "bl:add",
                                        ),
                                        InlineButton::callback(
                                            if en { "‹ Back to List" } else { "‹ 返回列表" },
                                            "bl:list",
                                        ),
                                    ],
                                ],
                            };
                            let compat = self.compatible_display(msg.chat.id).await
                                || !self.cfg.rich_messages_enabled;
                            let _ = self
                                .tg
                                .deliver_rich_card(
                                    msg.chat.id,
                                    &html,
                                    None,
                                    None,
                                    panel_msg_id,
                                    &SendOptions {
                                        topic_id: msg.message_thread_id,
                                        reply_markup: Some(kb),
                                        ..Default::default()
                                    },
                                    compat,
                                )
                                .await;
                            return;
                        };
                        let now = Utc::now().timestamp_millis();
                        let _ = self
                            .store
                            .upsert_blacklist(&BlacklistEntry {
                                wxid: target_wxid.clone(),
                                name: target_title,
                                kind: target_kind,
                                note: note_str,
                                source: "telegram".into(),
                                created_at: now,
                                updated_at: now,
                            })
                            .await;
                        if let Ok(Some(mut b)) = self.store.get_binding_by_wxid(&target_wxid).await
                            && b.enabled
                        {
                            b.enabled = false;
                            b.updated_at = Utc::now().timestamp();
                            let _ = self.store.update_binding(&b).await;
                        }
                        self.show_blacklist_detail_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            &target_wxid,
                            panel_msg_id,
                        )
                        .await;
                        return;
                    }
                    PendingTextPrompt::BlacklistSearch { panel_msg_id } => {
                        {
                            let mut guard = self.interactions.lock().await;
                            let st = guard
                                .blacklist_views
                                .entry((msg.chat.id, msg.message_thread_id))
                                .or_default();
                            st.query = if raw_input == "-" {
                                String::new()
                            } else {
                                raw_input.to_string()
                            };
                            st.page = 1;
                        }
                        self.show_blacklist_card(msg.chat.id, msg.message_thread_id, panel_msg_id)
                            .await;
                        return;
                    }
                    PendingTextPrompt::BlacklistEditNote { wxid, panel_msg_id } => {
                        let new_note = if raw_input == "-" {
                            String::new()
                        } else {
                            raw_input.chars().take(200).collect()
                        };
                        if let Ok(list) = self.store.list_blacklist().await
                            && let Some(mut item) = list.into_iter().find(|e| e.wxid == wxid)
                        {
                            item.note = new_note;
                            item.updated_at = Utc::now().timestamp_millis();
                            let _ = self.store.upsert_blacklist(&item).await;
                        }
                        self.show_blacklist_detail_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            &wxid,
                            panel_msg_id,
                        )
                        .await;
                        return;
                    }
                    PendingTextPrompt::BlacklistEditName { wxid, panel_msg_id } => {
                        let new_name: String = raw_input.chars().take(80).collect();
                        if !new_name.is_empty()
                            && let Ok(list) = self.store.list_blacklist().await
                            && let Some(mut item) = list.into_iter().find(|e| e.wxid == wxid)
                        {
                            item.name = new_name;
                            item.updated_at = Utc::now().timestamp_millis();
                            let _ = self.store.upsert_blacklist(&item).await;
                        }
                        self.show_blacklist_detail_card(
                            msg.chat.id,
                            msg.message_thread_id,
                            &wxid,
                            panel_msg_id,
                        )
                        .await;
                        return;
                    }
                    PendingTextPrompt::SolitaireJoinCustom { .. } => {}
                }
            }
        }
        // Evaluate Telegram automation rules BEFORE binding lookup (`v6:TelegramBotClient.ts:269`)
        // so unbound chats/groups also fire matching Telegram automation rules, even while WeChat is offline.
        if msg.from.as_ref().is_none_or(|u| !u.is_bot)
            && msg.date >= self.started_at - 30
            && let (Some(wui), Some(text)) = (&self.webui_state, msg.text.as_ref())
        {
            let account = self.active_wxid().await.unwrap_or_default();
            self.dispatch_automation(
                wui,
                bridge_automation::V6Event {
                    id: msg.message_id.to_string(),
                    source: "telegram".into(),
                    account_id: self.bot_id.to_string(),
                    group_id: msg.chat.id.to_string(),
                    topic_id: msg.message_thread_id.map(|id| id.to_string()),
                    event_type: "message.received".into(),
                    text: text.clone(),
                    sender: bridge_automation::V6Sender {
                        id: sender_id.to_string(),
                        name: msg
                            .from
                            .as_ref()
                            .map(|u| u.first_name.clone())
                            .unwrap_or_default(),
                    },
                    timestamp: msg.date * 1000,
                    is_self: false,
                    solitaire: None,
                    webhook: None,
                },
                &account,
            );
        }
        let _route = self.group_create_lock.read().await;
        let binding = match self
            .store
            .get_binding_by_tg(msg.chat.id, msg.message_thread_id)
            .await
        {
            Ok(Some(b)) => b,
            _ => return,
        };
        if !is_owner && !binding.forward_others {
            return;
        }
        let Some(wxid) = self.active_wxid().await else {
            let en = self.is_en().await;
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    if en {
                        "Please log in to WeChat first"
                    } else {
                        "微信未登录，请先执行 /login。"
                    },
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        };

        // Replies to stale messages must never target the newly bound conversation.
        if let Some(reply) = msg.real_reply()
            && let Ok(Some(link)) = self
                .store
                .find_link_by_tg(msg.chat.id, reply.message_id)
                .await
            && (link.wx_conversation_id != binding.wxid
                || link.tg_topic_id != msg.message_thread_id)
        {
            let en = self.is_en().await;
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    if en {
                        "Original message does not match current binding; sending cancelled."
                    } else {
                        "原消息与当前绑定不一致，已取消发送。"
                    },
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        ..Default::default()
                    },
                )
                .await;
            return;
        }
        // Restore custom Telegram emojis back to WeChat `[xxx]` aliases BEFORE any early-return
        // caption relay or prompt check so captions/prompts always get restored text.
        let mut msg = msg;
        if let Some(text) = msg.text.take() {
            msg.text = Some(
                self.restore_entities(&msg, &text, msg.entities.as_deref())
                    .await,
            );
        }
        if let Some(caption) = msg.caption.take() {
            msg.caption = Some(
                self.restore_entities(&msg, &caption, msg.caption_entities.as_deref())
                    .await,
            );
        }
        // Take pending text prompts BEFORE reserving send_journal so prompt replies never poison send_journal.
        let pending = if is_owner
            && msg
                .text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
        {
            let mut interactions = self.interactions.lock().await;
            interactions.take_pending_prompt(&(msg.chat.id, msg.message_thread_id))
        } else {
            None
        };
        if let (Some(prompt), Some(text)) = (pending, msg.text.as_deref()) {
            if !prompt.applies_to(&binding) {
                self.stale_command(&msg).await;
                return;
            }
            let en = self.is_en().await;
            let reply = match prompt {
                PendingTextPrompt::BlacklistAdd { .. }
                | PendingTextPrompt::BlacklistSearch { .. }
                | PendingTextPrompt::BlacklistEditNote { .. }
                | PendingTextPrompt::BlacklistEditName { .. } => return,
                PendingTextPrompt::SolitaireJoinCustom {
                    to_wxid,
                    new_msg_id,
                    title,
                } => {
                    match self
                        .wx
                        .send_solitaire_join(&wxid, &to_wxid, text.trim(), &new_msg_id)
                        .await
                    {
                        wechat_pad::SolitaireOutcome::Joined {
                            title: updated_title,
                            new_msg_id: updated_id,
                        } => {
                            if let Some(updated) = updated_title {
                                self.send_solitaire_update(
                                    msg.chat.id,
                                    msg.message_thread_id,
                                    &to_wxid,
                                    &updated,
                                    updated_id.as_deref().unwrap_or(&new_msg_id),
                                )
                                .await;
                                return;
                            }
                            if en {
                                format!(
                                    "Joined solitaire \"{}\": <b>{}</b>",
                                    escape_html(&title),
                                    escape_html(text.trim())
                                )
                            } else {
                                format!(
                                    "已参与接龙「{}」：<b>{}</b>",
                                    escape_html(&title),
                                    escape_html(text.trim())
                                )
                            }
                        }
                        wechat_pad::SolitaireOutcome::Rejected { reason } => {
                            if en {
                                format!("WeChat rejected the entry: {}", escape_html(&reason))
                            } else {
                                format!("微信没有接受：{}", escape_html(&reason))
                            }
                        }
                        wechat_pad::SolitaireOutcome::Unknown => {
                            if en {
                                "No confirmation received from WeChat. Please check WeChat.".into()
                            } else {
                                "没收到微信确认，请到微信看一眼。".into()
                            }
                        }
                    }
                }
            };
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &reply,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }
        // Reject >1 GiB video/document locally BEFORE reserving send_journal.
        if let Some(video) = &msg.video
            && let Some(size) = video.file_size
            && size > 1_073_741_824
        {
            let fname = video.file_name.as_deref().unwrap_or("video.mp4");
            let en = self.is_en().await;
            let limit_msg = if en {
                format!(
                    "Video exceeds WeChat's 1GB send limit and cannot be sent\n{}",
                    escape_html(fname)
                )
            } else {
                format!(
                    "视频超过微信 1GB 发送上限，无法发送到微信\n{}",
                    escape_html(fname)
                )
            };
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &limit_msg,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }
        if let Some(doc) = &msg.document
            && let Some(size) = doc.file_size
            && size > 1_073_741_824
        {
            let fname = doc.file_name.as_deref().unwrap_or("file.bin");
            let en = self.is_en().await;
            let limit_msg = if en {
                format!(
                    "File exceeds WeChat's 1GB send limit and cannot be sent\n{}",
                    escape_html(fname)
                )
            } else {
                format!(
                    "文件超过微信 1GB 发送上限，无法发送到微信\n{}",
                    escape_html(fname)
                )
            };
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &limit_msg,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
            return;
        }

        if is_owner
            && msg.is_forwarded()
            && !msg
                .text
                .as_deref()
                .is_some_and(|t| t.trim().starts_with('/'))
            && self.is_wechat_bridge_forward_origin(&msg).await
        {
            self.enqueue_tg_forward(msg, binding, wxid).await;
            return;
        }

        self.dispatch_bound_telegram_message(msg, binding, wxid, is_owner)
            .await;
    }

    pub(super) async fn dispatch_bound_telegram_message(
        self: &Arc<Self>,
        msg: TgMessage,
        binding: Binding,
        wxid: String,
        is_owner: bool,
    ) {
        // The media and its caption are two independent WeChat submissions.
        // Never consume the caption reservation during an MTProto media event.
        let part = crate::journal::part(&msg);
        if !self
            .reserve_part(msg.chat.id, msg.message_id, &binding.wxid, part)
            .await
        {
            if part == "media"
                && self
                    .store
                    .find_inbox_by_request(&format!(
                        "telegram:{}:{}:media",
                        msg.chat.id, msg.message_id
                    ))
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.wxid == binding.wxid)
            {
                self.relay_caption(&msg, &binding, &wxid).await;
            }
            return;
        }
        let send_journal_key = format!("telegram:{}:{}:{}:{part}", self.bot_id, msg.chat.id, msg.message_id);

        // Reset consecutive-sender streak when owner replies from Telegram
        self.sender_streak.reset(msg.chat.id, msg.message_thread_id);

        self.unarchive_if_needed(&binding).await;
        let conv_lock = self.conversation_send_lock(&binding.wxid).await;
        let _echo_guard = conv_lock.lock().await;
        let mut did_mention = false;
        let mut attachment = None;
        let mut media_title: Option<String> = None;
        let mut media_kind_override: Option<&'static str> = None;
        let non_owner_name = if !is_owner {
            msg.from.as_ref().and_then(format_tg_user_display_name)
        } else {
            None
        };
        let send_non_owner_media_label = self.cfg.telegram_sender_name_prefix
            && !is_owner
            && msg.caption.as_deref().map(str::trim).unwrap_or("").is_empty();
        let send_result = if let Some(text) = msg.text.as_deref() {
            // Check pending @ mention selection
            let pending_at = if is_owner {
                let mut g = self.interactions.lock().await;
                let pending = g
                    .pending_mentions
                    .remove(&(msg.chat.id, msg.message_thread_id));
                if let Some(ref p) = pending
                    && let Some(ref tid) = p.ticket_id
                {
                    g.command_cards.remove(tid);
                }
                pending
            } else {
                None
            };
            if let Some(at) = pending_at {
                if at.room_wxid != binding.wxid {
                    let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                    if let Some(panel_ref) = at.panel_ref.as_ref() {
                        let _ = self.tg.delete_card_by_ref(panel_ref).await;
                    }
                    return;
                }
                let prefix = at
                    .at_labels
                    .iter()
                    .map(|n| format!("@{n}\u{2005}"))
                    .collect::<Vec<_>>()
                    .join("");
                let full_text = format!("{prefix}{text}");
                let at_csv = at.at_wxids.join(",");
                did_mention = !at_csv.is_empty();
                let res = self
                    .wx
                    .send_text(&wxid, &binding.wxid, &full_text, &at_csv)
                    .await;
                if let Some(panel_ref) = at.panel_ref.as_ref() {
                    if res.is_ok() {
                        let labels_display = at
                            .at_labels
                            .iter()
                            .map(|n| format!("@{n}"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        let preview: String = text.trim().chars().take(80).collect();
                        let en = self.is_en().await;
                        let done_html = if preview.is_empty() {
                            if en {
                                format!("✅ Sent to <b>{}</b>", escape_html(&labels_display))
                            } else {
                                format!("✅ 已发送给 <b>{}</b>", escape_html(&labels_display))
                            }
                        } else if en {
                            format!(
                                "✅ Sent to <b>{}</b>: {}",
                                escape_html(&labels_display),
                                escape_html(&preview)
                            )
                        } else {
                            format!(
                                "✅ 已发送给 <b>{}</b>：{}",
                                escape_html(&labels_display),
                                escape_html(&preview)
                            )
                        };
                        let compat = self.compatible_display(msg.chat.id).await
                            || !self.cfg.rich_messages_enabled;
                        let _ = self
                            .tg
                            .deliver_rich_card_ref(
                                msg.chat.id,
                                &done_html,
                                None,
                                None,
                                Some(panel_ref),
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    ..Default::default()
                                },
                                compat,
                            )
                            .await;
                    } else {
                        let _ = self.tg.delete_card_by_ref(panel_ref).await;
                    }
                }
                res
            } else if binding.wxid.ends_with("@chatroom")
                && let Some(reply) = msg.real_reply()
                && let Some(rest_at) = text.trim_start().strip_prefix('@')
                && (rest_at.is_empty()
                    || rest_at.starts_with(char::is_whitespace)
                    || rest_at.starts_with('\u{2005}'))
            {
                // Reply-mention shorthand: replying to someone with "@ 收到" or "@"
                let link_opt = self
                    .store
                    .find_link_by_tg(msg.chat.id, reply.message_id)
                    .await
                    .ok()
                    .flatten();
                match link_opt {
                    Some(link) if !link.wx_sender_id.is_empty() && link.wx_sender_id != wxid => {
                        did_mention = true;
                        let body = rest_at.trim();
                        let display = self
                            .resolve_member_mention_name(
                                &binding.wxid,
                                &link.wx_sender_id,
                                Some(&link.wx_msg_id),
                            )
                            .await;
                        let full_text = if body.is_empty() {
                            format!("@{display}\u{2005}")
                        } else {
                            format!("@{display}\u{2005}{body}")
                        };
                        self.wx
                            .send_text(&wxid, &binding.wxid, &full_text, &link.wx_sender_id)
                            .await
                    }
                    Some(link) if link.wx_sender_id == wxid => {
                        let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                        let en = self.is_en().await;
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                if en {
                                    "This message was sent by you; cannot reply-@ yourself."
                                } else {
                                    "这条消息是你自己发的，无法回复 @ 自己。"
                                },
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    reply_to_message_id: Some(msg.message_id),
                                    ..Default::default()
                                },
                            )
                            .await;
                        return;
                    }
                    _ => {
                        let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                        let en = self.is_en().await;
                        let _ = self
                            .tg
                            .send_message(
                                msg.chat.id,
                                if en {
                                    "Could not find the WeChat group member for the replied message. Use @nickname or /at instead."
                                } else {
                                    "未找到被回复消息对应的微信群成员，请改用 @昵称 或 /at 选人。"
                                },
                                &SendOptions {
                                    topic_id: msg.message_thread_id,
                                    reply_to_message_id: Some(msg.message_id),
                                    ..Default::default()
                                },
                            )
                            .await;
                        return;
                    }
                }
            } else if binding.wxid.ends_with("@chatroom") && text.contains('@') {
                // Direct `@所有人` / `@all` / `@成员名` in bound rooms takes precedence over quote
                // (so replying with `@Alice hello` resolves `@Alice` cleanly, matching v6!).
                let mut members = self
                    .store
                    .list_room_members(&binding.wxid)
                    .await
                    .unwrap_or_default();
                if members.is_empty()
                    && let Ok((fetched, _)) = self
                        .wx
                        .get_chatroom_members_with_avatars(&wxid, &binding.wxid)
                        .await
                    && !fetched.is_empty()
                {
                    let _ = self.store.upsert_room_members(&fetched).await;
                    members = fetched;
                }
                let (resolved_text, at_csv) =
                    match resolve_direct_room_mentions_detailed(text, &members, &wxid) {
                        Ok(res) => res,
                        Err(disambig) => {
                            let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                            self.open_at_disambiguation(
                                &msg,
                                &wxid,
                                &binding.wxid,
                                text,
                                disambig.resolved_prefix,
                                disambig.resolved_ids,
                                &disambig.token,
                                disambig.remaining,
                                disambig.candidates,
                            )
                            .await;
                            return;
                        }
                    };
                if !at_csv.is_empty() {
                    did_mention = true;
                    let out_text = apply_telegram_sender_prefix(
                        self.cfg.telegram_sender_name_prefix,
                        is_owner,
                        non_owner_name.as_deref(),
                        &resolved_text,
                        true,
                    );
                    self.wx
                        .send_text(&wxid, &binding.wxid, &out_text, &at_csv)
                        .await
                } else if let Some(reply) = msg.real_reply()
                    && let Ok(Some(link)) = self
                        .store
                        .find_link_by_tg(msg.chat.id, reply.message_id)
                        .await
                    && link.wx_conversation_id == binding.wxid
                    && link.tg_topic_id == msg.message_thread_id
                    && link.wx_msg_id.trim().parse::<u64>().is_ok_and(|n| n > 0)
                {
                    let inbox_row = self
                        .store
                        .get_inbox_by_remote(&binding.wxid, &link.wx_msg_id)
                        .await
                        .ok()
                        .flatten();
                    let orig_type = inbox_row
                        .as_ref()
                        .and_then(|r| r.msg_type.as_deref())
                        .and_then(inbox_msg_type_to_wx_refer_type)
                        .unwrap_or_else(|| infer_tg_reply_wx_type(reply));
                    let refer_display_name = self
                        .resolve_quote_reply_sender_name(&wxid, &binding, &link.wx_sender_id)
                        .await;
                    let refer_chatusr = if link.wx_sender_id.trim().is_empty() {
                        binding.wxid.as_str()
                    } else {
                        link.wx_sender_id.as_str()
                    };
                    let refer_content = if orig_type != 1
                        && let Some(raw_xml) = inbox_row
                            .as_ref()
                            .and_then(|r| bridge_webui::extract_source_xml(r.source.as_deref()))
                    {
                        raw_xml
                    } else if let Some(body) = inbox_row
                        .map(|r| r.body)
                        .filter(|b| !b.trim().is_empty())
                    {
                        body
                    } else {
                        let fallback_msg = if self.is_en().await {
                            "[Message]"
                        } else {
                            "[消息]"
                        };
                        let raw = reply
                            .text
                            .as_deref()
                            .or(reply.caption.as_deref())
                            .unwrap_or(fallback_msg);
                        raw.strip_prefix(&format!("{refer_display_name}:\n"))
                            .or_else(|| raw.strip_prefix(&format!("{refer_display_name}: ")))
                            .unwrap_or(raw)
                            .to_string()
                    };
                    let out_text = apply_telegram_sender_prefix(
                        self.cfg.telegram_sender_name_prefix,
                        is_owner,
                        non_owner_name.as_deref(),
                        text,
                        false,
                    );
                    self.wx
                        .send_quote_reply_typed(
                            &wxid,
                            &binding.wxid,
                            &out_text,
                            orig_type,
                            &link.wx_msg_id,
                            refer_chatusr,
                            &refer_display_name,
                            &refer_content,
                        )
                        .await
                } else {
                    let out_text = apply_telegram_sender_prefix(
                        self.cfg.telegram_sender_name_prefix,
                        is_owner,
                        non_owner_name.as_deref(),
                        text,
                        false,
                    );
                    self.wx.send_text(&wxid, &binding.wxid, &out_text, "").await
                }
            } else if let Some(reply) = msg.real_reply()
                && let Ok(Some(link)) = self
                    .store
                    .find_link_by_tg(msg.chat.id, reply.message_id)
                    .await
                && link.wx_conversation_id == binding.wxid
                && link.tg_topic_id == msg.message_thread_id
                && link.wx_msg_id.trim().parse::<u64>().is_ok_and(|n| n > 0)
            {
                // Native WeChat quote/reply (outer Type 49, inner appmsg type 57)
                let inbox_row = self
                    .store
                    .get_inbox_by_remote(&binding.wxid, &link.wx_msg_id)
                    .await
                    .ok()
                    .flatten();
                let orig_type = inbox_row
                    .as_ref()
                    .and_then(|r| r.msg_type.as_deref())
                    .and_then(inbox_msg_type_to_wx_refer_type)
                    .unwrap_or_else(|| infer_tg_reply_wx_type(reply));
                let refer_display_name = self
                    .resolve_quote_reply_sender_name(&wxid, &binding, &link.wx_sender_id)
                    .await;
                let refer_chatusr = if link.wx_sender_id.trim().is_empty() {
                    binding.wxid.as_str()
                } else {
                    link.wx_sender_id.as_str()
                };
                let refer_content = if orig_type != 1
                    && let Some(raw_xml) = inbox_row
                        .as_ref()
                        .and_then(|r| bridge_webui::extract_source_xml(r.source.as_deref()))
                {
                    raw_xml
                } else if let Some(body) = inbox_row
                    .map(|m| m.body)
                    .filter(|b| !b.trim().is_empty())
                {
                    body
                } else {
                    let fallback_msg = if self.is_en().await {
                        "[Message]"
                    } else {
                        "[消息]"
                    };
                    let raw = reply
                        .text
                        .as_deref()
                        .or(reply.caption.as_deref())
                        .unwrap_or(fallback_msg);
                    if binding.is_room {
                        raw.strip_prefix(&format!("{refer_display_name}:\n"))
                            .or_else(|| raw.strip_prefix(&format!("{refer_display_name}: ")))
                            .unwrap_or(raw)
                            .to_string()
                    } else {
                        raw.to_string()
                    }
                };
                let out_text = apply_telegram_sender_prefix(
                    self.cfg.telegram_sender_name_prefix,
                    is_owner,
                    non_owner_name.as_deref(),
                    text,
                    false,
                );
                self.wx
                    .send_quote_reply_typed(
                        &wxid,
                        &binding.wxid,
                        &out_text,
                        orig_type,
                        &link.wx_msg_id,
                        refer_chatusr,
                        &refer_display_name,
                        &refer_content,
                    )
                    .await
            } else {
                let out_text = apply_telegram_sender_prefix(
                    self.cfg.telegram_sender_name_prefix,
                    is_owner,
                    non_owner_name.as_deref(),
                    text,
                    false,
                );
                self.wx.send_text(&wxid, &binding.wxid, &out_text, "").await
            }
        } else if let Some(contact) = &msg.contact {
            let full_name = match contact.last_name.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(last) => format!("{} {}", contact.first_name, last),
                None => contact.first_name.clone(),
            };
            let card_text = if self.is_en().await {
                format!(
                    "[Contact] {}\nPhone: {}",
                    full_name.trim(),
                    contact.phone_number
                )
            } else {
                format!(
                    "[联系人] {}\n电话: {}",
                    full_name.trim(),
                    contact.phone_number
                )
            };
            let out_text = apply_telegram_sender_prefix(
                self.cfg.telegram_sender_name_prefix,
                is_owner,
                non_owner_name.as_deref(),
                &card_text,
                false,
            );
            self.wx.send_text(&wxid, &binding.wxid, &out_text, "").await
        } else if let Some(venue) = &msg.venue {
            self.maybe_send_media_sender_label(
                &wxid,
                &binding.wxid,
                send_non_owner_media_label,
                non_owner_name.as_deref(),
            )
            .await;
            self.wx
                .share_location(
                    &wxid,
                    &binding.wxid,
                    venue.location.latitude,
                    venue.location.longitude,
                    &venue.title,
                    &venue.address,
                )
                .await
        } else if let Some(loc) = &msg.location {
            self.maybe_send_media_sender_label(
                &wxid,
                &binding.wxid,
                send_non_owner_media_label,
                non_owner_name.as_deref(),
            )
            .await;
            let loc_label = if self.is_en().await { "Location" } else { "位置" };
            self.wx
                .share_location(
                    &wxid,
                    &binding.wxid,
                    loc.latitude,
                    loc.longitude,
                    loc_label,
                    "",
                )
                .await
        } else if let Some(photos) = &msg.photo
            && let Some(best) = photos.last()
        {
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &best.file_id,
                    best.file_size,
                    "photo.jpg",
                )
                .await
            {
                Ok((name, bytes)) => {
                    attachment = self.cache_inbound_file(&bytes, &name, "image").await;
                    let padded = pad_small_image_for_wechat(&bytes, &name).unwrap_or(bytes);
                    self.maybe_send_media_sender_label(
                        &wxid,
                        &binding.wxid,
                        send_non_owner_media_label,
                        non_owner_name.as_deref(),
                    )
                    .await;
                    self.wx.send_image(&wxid, &binding.wxid, &padded).await
                }
                Err(e) => Err(e),
            }
        } else if let Some(voice) = &msg.voice {
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &voice.file_id,
                    voice.file_size,
                    "voice.ogg",
                )
                .await
            {
                Ok((_, ogg)) => {
                    attachment = self.cache_inbound_file(&ogg, "voice.ogg", "voice").await;
                    match self.media.audio_to_silk(&ogg, "ogg").await {
                        Ok((silk, dur_ms)) => {
                            let ms = dur_ms
                                .max(u64::from(voice.duration.max(1)) * 1000)
                                .min(u64::from(u32::MAX)) as u32;
                            self.maybe_send_media_sender_label(
                                &wxid,
                                &binding.wxid,
                                send_non_owner_media_label,
                                non_owner_name.as_deref(),
                            )
                            .await;
                            self.wx.send_voice(&wxid, &binding.wxid, &silk, ms, 4).await
                        }
                        Err(silk_err) => {
                            warn!(%silk_err, "SILK v3 encode failed; falling back to MP3 voice");
                            match self.media.ogg_to_mp3(&ogg).await {
                                Ok(mp3) => {
                                    self.maybe_send_media_sender_label(
                                        &wxid,
                                        &binding.wxid,
                                        send_non_owner_media_label,
                                        non_owner_name.as_deref(),
                                    )
                                    .await;
                                    self.wx
                                        .send_voice(
                                            &wxid,
                                            &binding.wxid,
                                            &mp3,
                                            voice.duration.max(1) * 1000,
                                            2,
                                        )
                                        .await
                                }
                                Err(e) => Err(e),
                            }
                        }
                    }
                }
                Err(e) => Err(e),
            }
        } else if let Some(video) = &msg.video
            && let Some(size) = video.file_size
            && size > 25 * 1024 * 1024
            && self.bot_mtproto.is_some()
        {
            // Videos > 25 MiB exceed WeChat native video limit and fall back to file transfer;
            // 20-25 MiB videos download via MTProto below and send as native WeChat video (`v6` parity).
            let fname = video.file_name.as_deref().unwrap_or("video.mp4");
            let wx_fname = prefix_media_filename(
                self.cfg.telegram_sender_name_prefix,
                is_owner,
                non_owner_name.as_deref(),
                fname,
            );
            self.send_tg_file(&wxid, &binding.wxid, &msg, &wx_fname, size)
                .await
        } else if let Some(video) = &msg.video {
            let fname = video.file_name.as_deref().unwrap_or("video.mp4");
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &video.file_id,
                    video.file_size,
                    fname,
                )
                .await
            {
                Ok((_, bytes)) => {
                    attachment = self.cache_inbound_file(&bytes, fname, "video").await;
                    let thumb = self
                        .media
                        .extract_video_thumbnail_jpeg(&bytes)
                        .await
                        .unwrap_or_default();
                    self.maybe_send_media_sender_label(
                        &wxid,
                        &binding.wxid,
                        send_non_owner_media_label,
                        non_owner_name.as_deref(),
                    )
                    .await;
                    self.wx
                        .send_video(&wxid, &binding.wxid, &bytes, &thumb, video.duration.max(1))
                        .await
                }
                Err(e) => Err(e),
            }
        } else if let Some(anim) = &msg.animation {
            let fname = anim.file_name.as_deref().unwrap_or("anim.mp4");
            let wx_fname = prefix_media_filename(
                self.cfg.telegram_sender_name_prefix,
                is_owner,
                non_owner_name.as_deref(),
                fname,
            );
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &anim.file_id,
                    anim.file_size,
                    fname,
                )
                .await
            {
                Ok((_, bytes)) => {
                    let is_gif = anim
                        .mime_type
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case("image/gif"))
                        || bytes.starts_with(b"GIF8")
                        || fname.to_ascii_lowercase().ends_with(".gif");
                    if is_gif && bytes.len() <= 1024 * 1024 {
                        attachment = self.cache_inbound_file(&bytes, fname, "image").await;
                        self.maybe_send_media_sender_label(
                            &wxid,
                            &binding.wxid,
                            send_non_owner_media_label,
                            non_owner_name.as_deref(),
                        )
                        .await;
                        self.wx.send_emoji_bytes(&wxid, &binding.wxid, &bytes).await
                    } else {
                        let conv_ext = if is_gif { "gif" } else { "mp4" };
                        match self.media.sticker_to_gif(&bytes, conv_ext).await {
                            Ok(gif) if !gif.is_empty() && gif.len() <= 1024 * 1024 => {
                                attachment = self
                                    .cache_inbound_file(&gif, "animation.gif", "image")
                                    .await;
                                self.maybe_send_media_sender_label(
                                    &wxid,
                                    &binding.wxid,
                                    send_non_owner_media_label,
                                    non_owner_name.as_deref(),
                                )
                                .await;
                                self.wx.send_emoji_bytes(&wxid, &binding.wxid, &gif).await
                            }
                            _ if is_gif => {
                                attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                                self.wx
                                    .send_file(&wxid, &binding.wxid, &wx_fname, bytes)
                                    .await
                            }
                            _ => {
                                // Long/large Telegram animations fall back to WeChat video (<=25 MiB) or file (`v6` parity).
                                if bytes.len() <= 25 * 1024 * 1024 {
                                    attachment = self.cache_inbound_file(&bytes, fname, "video").await;
                        media_kind_override = Some("video");
                                    let thumb = self
                                        .media
                                        .extract_video_thumbnail_jpeg(&bytes)
                                        .await
                                        .unwrap_or_default();
                                    let dur = self
                                        .media
                                        .probe_video_info(&bytes)
                                        .await
                                        .and_then(|(_, _, d)| d)
                                        .unwrap_or(1)
                                        .max(1);
                                    self.maybe_send_media_sender_label(
                                        &wxid,
                                        &binding.wxid,
                                        send_non_owner_media_label,
                                        non_owner_name.as_deref(),
                                    )
                                    .await;
                                    self.wx
                                        .send_video(&wxid, &binding.wxid, &bytes, &thumb, dur)
                                        .await
                                } else {
                                    attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                                    self.wx
                                        .send_file(&wxid, &binding.wxid, &wx_fname, bytes)
                                        .await
                                }
                            }
                        }
                    }
                }
                Err(e) => Err(e),
            }
        } else if let Some(sticker) = &msg.sticker {
            let ext = if sticker.is_video {
                "webm"
            } else if sticker.is_animated {
                "tgs"
            } else {
                "webp"
            };
            let fname = format!("sticker.{ext}");
            let safe_uid = sticker
                .file_unique_id
                .as_deref()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 128
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                });
            let cache_path = safe_uid.map(|uid| {
                crate::config::storage_root()
                    .join("save-files")
                    .join(format!("{uid}.gif"))
            });
            let cached_gif = match &cache_path {
                Some(p) => tokio::fs::read(p)
                    .await
                    .ok()
                    .filter(|b| !b.is_empty() && b.len() <= 1024 * 1024),
                None => None,
            };
            if let Some(gif) = cached_gif {
                attachment = self
                    .cache_inbound_file(&gif, "animation.gif", "image")
                    .await;
                self.maybe_send_media_sender_label(
                    &wxid,
                    &binding.wxid,
                    send_non_owner_media_label,
                    non_owner_name.as_deref(),
                )
                .await;
                self.wx.send_emoji_bytes(&wxid, &binding.wxid, &gif).await
            } else {
                match self
                    .download_tg_media(
                        msg.chat.id,
                        msg.message_id,
                        &sticker.file_id,
                        sticker.file_size,
                        &fname,
                    )
                    .await
                {
                    Ok((_, bytes)) => match self.media.sticker_to_gif(&bytes, ext).await {
                        Ok(gif) => {
                            if let Some(ref p) = cache_path
                                && gif.len() <= 1024 * 1024
                            {
                                if let Some(parent) = p.parent() {
                                    let _ = tokio::fs::create_dir_all(parent).await;
                                }
                                let _ = tokio::fs::write(p, &gif).await;
                            }
                            attachment = self
                                .cache_inbound_file(&gif, "animation.gif", "image")
                                .await;
                            self.maybe_send_media_sender_label(
                                &wxid,
                                &binding.wxid,
                                send_non_owner_media_label,
                                non_owner_name.as_deref(),
                            )
                            .await;
                            self.wx.send_emoji_bytes(&wxid, &binding.wxid, &gif).await
                        }
                        Err(_) => {
                            let _ = self.store.complete_send(&send_journal_key, "aborted").await;
                            let en = self.is_en().await;
                            let _ = self
                                .tg
                                .send_message(
                                    msg.chat.id,
                                    if en {
                                        "Failed to convert sticker"
                                    } else {
                                        "表情转换失败"
                                    },
                                    &SendOptions {
                                        topic_id: msg.message_thread_id,
                                        reply_to_message_id: Some(msg.message_id),
                                        ..Default::default()
                                    },
                                )
                                .await;
                            return;
                        }
                    },
                    Err(e) => Err(e),
                }
            }
        } else if let Some(vnote) = &msg.video_note {
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &vnote.file_id,
                    vnote.file_size,
                    "video_note.mp4",
                )
                .await
            {
                Ok((_, bytes)) => {
                    attachment = self
                        .cache_inbound_file(&bytes, "video_note.mp4", "video")
                        .await;
                    let thumb = self
                        .media
                        .extract_video_thumbnail_jpeg(&bytes)
                        .await
                        .unwrap_or_default();
                    self.maybe_send_media_sender_label(
                        &wxid,
                        &binding.wxid,
                        send_non_owner_media_label,
                        non_owner_name.as_deref(),
                    )
                    .await;
                    self.wx
                        .send_video(&wxid, &binding.wxid, &bytes, &thumb, vnote.duration.max(1))
                        .await
                }
                Err(e) => Err(e),
            }
        } else if let Some(audio) = &msg.audio
            && let Some(size) = audio.file_size
            && size > BOT_API_DOWNLOAD_SAFE_BYTES
            && self.bot_mtproto.is_some()
        {
            let fallback = audio
                .file_name
                .clone()
                .or_else(|| audio.title.as_ref().map(|t| format!("{t}.mp3")))
                .unwrap_or_else(|| "audio.mp3".into());
            let wx_fname = prefix_media_filename(
                self.cfg.telegram_sender_name_prefix,
                is_owner,
                non_owner_name.as_deref(),
                &fallback,
            );
            media_title = Some(wx_fname.clone());
            media_kind_override = Some("audio");
            self.send_tg_file(&wxid, &binding.wxid, &msg, &wx_fname, size)
                .await
        } else if let Some(audio) = &msg.audio {
            let fallback = audio
                .file_name
                .clone()
                .or_else(|| audio.title.as_ref().map(|t| format!("{t}.mp3")))
                .unwrap_or_else(|| "audio.mp3".into());
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &audio.file_id,
                    audio.file_size,
                    &fallback,
                )
                .await
            {
                Ok((resolved_name, bytes)) => {
                    let fname = audio.file_name.as_deref().unwrap_or(&resolved_name);
                    let wx_fname = prefix_media_filename(
                        self.cfg.telegram_sender_name_prefix,
                        is_owner,
                        non_owner_name.as_deref(),
                        fname,
                    );
                    media_title = Some(wx_fname.clone());
                    media_kind_override = Some("audio");
                    attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                    self.wx
                        .send_file(&wxid, &binding.wxid, &wx_fname, bytes)
                        .await
                }
                Err(e) => Err(e),
            }
        } else if let Some(doc) = &msg.document
            && let Some(size) = doc.file_size
            && size > BOT_API_DOWNLOAD_SAFE_BYTES
            && self.bot_mtproto.is_some()
        {
            let wx_fname = prefix_media_filename(
                self.cfg.telegram_sender_name_prefix,
                is_owner,
                non_owner_name.as_deref(),
                doc.file_name.as_deref().unwrap_or("file.bin"),
            );
            media_title = Some(wx_fname.clone());
            self.send_tg_file(&wxid, &binding.wxid, &msg, &wx_fname, size)
                .await
        } else if let Some(doc) = &msg.document {
            let fallback_name = doc.file_name.as_deref().unwrap_or("file.bin");
            match self
                .download_tg_media(
                    msg.chat.id,
                    msg.message_id,
                    &doc.file_id,
                    doc.file_size,
                    fallback_name,
                )
                .await
            {
                Ok((resolved_name, bytes)) => {
                    let fname = doc.file_name.as_deref().unwrap_or(&resolved_name);
                    let wx_fname = prefix_media_filename(
                        self.cfg.telegram_sender_name_prefix,
                        is_owner,
                        non_owner_name.as_deref(),
                        fname,
                    );
                    media_title = Some(wx_fname.clone());
                    let ext_lower = fname
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let mime_lower = doc
                        .mime_type
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    // Convert uncompressed image/GIF/MP4 Telegram documents into native WeChat media (`v6` parity).
                    if (matches!(ext_lower.as_str(), "jpg" | "jpeg" | "png" | "bmp" | "webp")
                        || matches!(
                            mime_lower.as_str(),
                            "image/jpeg" | "image/png" | "image/bmp" | "image/x-ms-bmp" | "image/webp"
                        ))
                        && bytes.len() <= 10 * 1024 * 1024
                    {
                        let (img_bytes, img_name) = if matches!(ext_lower.as_str(), "bmp" | "webp")
                            || matches!(
                                mime_lower.as_str(),
                                "image/bmp" | "image/x-ms-bmp" | "image/webp"
                            )
                        {
                            match self.media.convert_image_to_png(&bytes, &ext_lower).await {
                                Ok(png) if !png.is_empty() => (png, "image.png"),
                                _ => (bytes, fname),
                            }
                        } else {
                            (bytes, fname)
                        };
                        attachment = self.cache_inbound_file(&img_bytes, img_name, "image").await;
                        media_kind_override = Some("image");
                        let padded =
                            pad_small_image_for_wechat(&img_bytes, img_name).unwrap_or(img_bytes);
                        self.maybe_send_media_sender_label(
                            &wxid,
                            &binding.wxid,
                            send_non_owner_media_label,
                            non_owner_name.as_deref(),
                        )
                        .await;
                        self.wx.send_image(&wxid, &binding.wxid, &padded).await
                    } else if (ext_lower == "gif" || mime_lower == "image/gif")
                        && bytes.len() <= 5 * 1024 * 1024
                    {
                        if bytes.len() <= 1024 * 1024 {
                            attachment = self.cache_inbound_file(&bytes, fname, "image").await;
                            media_kind_override = Some("emoji");
                            self.maybe_send_media_sender_label(
                                &wxid,
                                &binding.wxid,
                                send_non_owner_media_label,
                                non_owner_name.as_deref(),
                            )
                            .await;
                            self.wx.send_emoji_bytes(&wxid, &binding.wxid, &bytes).await
                        } else if let Ok(gif) = self.media.sticker_to_gif(&bytes, "gif").await
                            && !gif.is_empty()
                            && gif.len() <= 1024 * 1024
                        {
                            attachment = self.cache_inbound_file(&gif, fname, "image").await;
                            media_kind_override = Some("emoji");
                            self.maybe_send_media_sender_label(
                                &wxid,
                                &binding.wxid,
                                send_non_owner_media_label,
                                non_owner_name.as_deref(),
                            )
                            .await;
                            self.wx.send_emoji_bytes(&wxid, &binding.wxid, &gif).await
                        } else {
                            attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                            self.wx
                                .send_file(&wxid, &binding.wxid, &wx_fname, bytes)
                                .await
                        }
                    } else if (ext_lower == "mp4" || mime_lower == "video/mp4")
                        && bytes.len() <= 25 * 1024 * 1024
                    {
                        attachment = self.cache_inbound_file(&bytes, fname, "video").await;
                        media_kind_override = Some("video");
                        let thumb = self
                            .media
                            .extract_video_thumbnail_jpeg(&bytes)
                            .await
                            .unwrap_or_default();
                        let dur = self
                            .media
                            .probe_video_info(&bytes)
                            .await
                            .and_then(|(_, _, d)| d)
                            .unwrap_or(1)
                            .max(1);
                        self.maybe_send_media_sender_label(
                            &wxid,
                            &binding.wxid,
                            send_non_owner_media_label,
                            non_owner_name.as_deref(),
                        )
                        .await;
                        self.wx
                            .send_video(&wxid, &binding.wxid, &bytes, &thumb, dur)
                            .await
                    } else {
                        attachment = self.cache_inbound_file(&bytes, fname, "file").await;
                        self.wx
                            .send_file(&wxid, &binding.wxid, &wx_fname, bytes)
                            .await
                    }
                }
                Err(e) => Err(e),
            }
        } else {
            let _ = self.store.complete_send(&send_journal_key, "aborted").await;
            return;
        };

        let kind = media_kind_override.unwrap_or_else(|| {
            if msg.text.is_some() || msg.contact.is_some() {
                "text"
            } else if msg.photo.is_some() {
                "image"
            } else if msg.voice.is_some() {
                "voice"
            } else if msg.video.is_some() || msg.video_note.is_some() {
                "video"
            } else if msg.location.is_some() || msg.venue.is_some() {
                "location"
            } else if msg.sticker.is_some() || msg.animation.is_some() {
                "emoji"
            } else if msg.audio.is_some() {
                "audio"
            } else {
                "file"
            }
        });
        let mut definite_rejection: Option<String> = None;
        let receipt = match send_result {
            Ok(receipt) => receipt,
            Err(err) => {
                let s = err.to_string();
                let lower = s.to_ascii_lowercase();
                warn!(%err, "Telegram to WeChat submission failed or unconfirmed");
                if is_definite_wechat_send_rejection(&err) {
                    definite_rejection = Some(s.clone());
                }
                if s.contains("(-13)")
                    || s.contains("(-100)")
                    || s.contains("未登录")
                    || s.contains("已离线")
                    || s.contains("重新登录")
                    || lower.contains("session")
                    || lower.contains("token")
                {
                    let b_loss = Arc::clone(self);
                    let w_loss = wxid.clone();
                    let r_loss = s;
                    tokio::spawn(async move {
                        b_loss.handle_wechat_session_loss(&w_loss, &r_loss).await;
                    });
                }
                wechat_pad::SendReceipt::default()
            }
        };
        let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|id| id > 0);
        crate::notify::wechat_delivery(confirmed);
        if confirmed
            && kind == "emoji"
            && let Some(att_id) = attachment.as_deref()
        {
            let _ = bridge_webui::record_cached_sticker_from_attachment(
                self.store.as_ref(),
                att_id,
                "telegram",
                true,
            )
            .await;
        }
        let journal_body = msg
            .text
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(if matches!(kind, "file" | "audio") {
                media_title.as_deref()
            } else {
                None
            })
            .unwrap_or_default();
        self.journal_telegram_with_failure(
            &binding,
            msg.message_id,
            &wxid,
            part,
            kind,
            journal_body,
            attachment,
            &receipt,
            definite_rejection.is_some(),
        )
        .await;
        if !confirmed && definite_rejection.is_some() {
            let _ = self.store.complete_send(&send_journal_key, "failed").await;
        }
        drop(_echo_guard);
        if confirmed && did_mention {
            let _ = self
                .tg
                .set_message_reaction(msg.chat.id, msg.message_id, "👌")
                .await;
        }
        if !confirmed {
            let en = self.is_en().await;
            let err_text = if let Some(reason) = definite_rejection {
                if en {
                    format!("❌ Send failed: {}", escape_html(&reason))
                } else {
                    format!("❌ 发送失败：{}", escape_html(&reason))
                }
            } else if kind == "location" {
                if en {
                    "Location delivery unconfirmed. Please check WeChat before retrying.".into()
                } else {
                    "位置发送结果未确认，请先在微信中核对，避免重复发送。".into()
                }
            } else if en {
                "WeChat send receipt not received. Please check WeChat before retrying.".into()
            } else {
                "未拿到微信发送回执，请先在微信核对，避免重复发送。".into()
            };
            let _ = self
                .tg
                .send_message(
                    msg.chat.id,
                    &err_text,
                    &SendOptions {
                        topic_id: msg.message_thread_id,
                        reply_to_message_id: Some(msg.message_id),
                        ..Default::default()
                    },
                )
                .await;
        }
        if part == "media" {
            self.relay_caption(&msg, &binding, &wxid).await;
        }
    }

    /// Handles `@bot #` (list recent rooms) and `@bot #<index>` (list room members) inline queries.
    pub async fn handle_inline_query(self: &Arc<Self>, iq: TgInlineQuery) {
        let owner_id = self.owner_id();
        if owner_id <= 0 || iq.from.id != owner_id {
            let _ = self.tg.answer_inline_query(&iq.id, &[], 5, true).await;
            return;
        }
        let q = iq.query.trim();
        let mut results: Vec<InlineQueryResultArticle> = Vec::new();

        if let Some(rest) = q.strip_prefix('#') {
            let mut rooms = self.store.list_rooms(None, 50).await.unwrap_or_default();
            // Sort rooms by most recent message activity
            if let Ok(convs) = self.store.list_inbox_conversations(None, 200).await {
                let ts_map: HashMap<String, i64> = convs
                    .into_iter()
                    .map(|c| (c.wxid, c.last_timestamp))
                    .collect();
                rooms.sort_by(|a, b| {
                    let ta = ts_map.get(&a.chatroom_id).copied().unwrap_or(0);
                    let tb = ts_map.get(&b.chatroom_id).copied().unwrap_or(0);
                    tb.cmp(&ta)
                });
            }
            rooms.truncate(30);
            if let Some((idx_part, filter)) =
                rest.split_once(char::is_whitespace).or(Some((rest, "")))
                && let Ok(num) = idx_part.parse::<usize>()
                && num >= 1
                && let Some(room) = rooms.get(num - 1)
            {
                let members = self
                    .store
                    .list_room_members(&room.chatroom_id)
                    .await
                    .unwrap_or_default();
                let filter_lower = filter.trim().to_ascii_lowercase();
                for (i, m) in members.iter().enumerate() {
                    let name = m.best_name();
                    if !filter_lower.is_empty()
                        && !name.to_ascii_lowercase().contains(&filter_lower)
                    {
                        continue;
                    }
                    results.push(InlineQueryResultArticle {
                        id: format!("m_{i}"),
                        title: format!("@{name}"),
                        description: Some(room.display_name().to_string()),
                        message_text_html: format!("@{}", escape_html(name)),
                        reply_markup: None,
                    });
                    if results.len() >= 25 {
                        break;
                    }
                }
            } else {
                let kw = rest.trim().to_ascii_lowercase();
                let en = self.is_en().await;
                for (i, r) in rooms.iter().enumerate() {
                    let title = r.display_name();
                    if !kw.is_empty() && !title.to_ascii_lowercase().contains(&kw) {
                        continue;
                    }
                    results.push(InlineQueryResultArticle {
                        id: format!("r_{i}"),
                        title: format!("#{} {}", i + 1, title),
                        description: Some(if en {
                            format!("{} members", r.member_count)
                        } else {
                            format!("{} 位成员", r.member_count)
                        }),
                        message_text_html: format!("<b>{}</b>", escape_html(title)),
                        reply_markup: Some(InlineKeyboardMarkup::single_row(vec![
                            InlineButton::switch_inline_current(
                                if en { "Select Member" } else { "选择群成员" },
                                format!("#{} ", i + 1),
                            ),
                        ])),
                    });
                    if results.len() >= 20 {
                        break;
                    }
                }
            }
        } else {
            let rooms = self
                .store
                .list_rooms((!q.is_empty()).then_some(q), 15)
                .await
                .unwrap_or_default();
            for (i, r) in rooms.iter().enumerate() {
                results.push(InlineQueryResultArticle {
                    id: format!("q_{i}"),
                    title: r.display_name().to_string(),
                    description: Some(r.chatroom_id.clone()),
                    message_text_html: format!("<b>{}</b>", escape_html(r.display_name())),
                    reply_markup: None,
                });
            }
        }

        let _ = self.tg.answer_inline_query(&iq.id, &results, 5, true).await;
    }

    async fn maybe_send_media_sender_label(
        &self,
        wxid: &str,
        to_wxid: &str,
        enabled: bool,
        sender_name: Option<&str>,
    ) {
        if !enabled {
            return;
        }
        let Some(name) = sender_name.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        if let Err(err) = self
            .wx
            .send_text(wxid, to_wxid, &format!("{name}:"), "")
            .await
        {
            debug!(%err, to_wxid, "best-effort sender label before media failed");
        }
    }
}

pub(crate) fn format_tg_user_display_name(user: &telegram::TgUser) -> Option<String> {
    let mut parts = Vec::with_capacity(2);
    let first = user.first_name.trim();
    if !first.is_empty() {
        parts.push(first);
    }
    if let Some(last) = user.last_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(last);
    }
    if !parts.is_empty() {
        return Some(parts.join(" "));
    }
    user.username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(crate) fn sanitize_media_sender_prefix(sender_name: &str) -> Option<String> {
    let cleaned = sender_name
        .chars()
        .map(|c| match c {
            '\r' | '\n' | '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            _ => c,
        })
        .collect::<String>();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then_some(collapsed)
}

pub(crate) fn prefix_media_filename(
    enabled: bool,
    is_owner: bool,
    sender_name: Option<&str>,
    filename: &str,
) -> String {
    if !enabled || is_owner {
        return filename.to_string();
    }
    let Some(safe) = sender_name.and_then(sanitize_media_sender_prefix) else {
        return filename.to_string();
    };
    let prefix = format!("{safe} - ");
    if filename.starts_with(&prefix) {
        filename.to_string()
    } else {
        format!("{prefix}{filename}")
    }
}

fn should_skip_sender_prefix_for_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    if trimmed.starts_with("@所有人") {
        return true;
    }
    if let Some(head) = trimmed.get(..4)
        && head.eq_ignore_ascii_case("@all")
    {
        let rest = &trimmed[4..];
        if rest.is_empty()
            || rest.starts_with(char::is_whitespace)
            || rest.starts_with('\u{2005}')
        {
            return true;
        }
    }
    false
}

pub(crate) fn apply_telegram_sender_prefix(
    enabled: bool,
    is_owner: bool,
    sender_name: Option<&str>,
    text: &str,
    has_explicit_mention: bool,
) -> String {
    if !enabled
        || is_owner
        || has_explicit_mention
        || text.trim().is_empty()
        || should_skip_sender_prefix_for_text(text)
    {
        return text.to_string();
    }
    let Some(name) = sender_name.map(str::trim).filter(|s| !s.is_empty()) else {
        return text.to_string();
    };
    format!("{name}: {text}")
}

#[cfg(test)]
mod sender_prefix_tests {
    use super::*;
    use telegram::TgUser;

    #[test]
    fn formats_tg_user_display_name_with_username_fallback() {
        let full = TgUser {
            id: 1,
            is_bot: false,
            first_name: "Alice".into(),
            last_name: Some("Smith".into()),
            username: Some("alice".into()),
            is_premium: None,
        };
        assert_eq!(format_tg_user_display_name(&full).as_deref(), Some("Alice Smith"));

        let only_user = TgUser {
            id: 2,
            is_bot: false,
            first_name: "   ".into(),
            last_name: None,
            username: Some("bob_dev".into()),
            is_premium: None,
        };
        assert_eq!(format_tg_user_display_name(&only_user).as_deref(), Some("bob_dev"));
    }

    #[test]
    fn text_prefix_only_applies_to_non_owner_when_enabled() {
        assert_eq!(
            apply_telegram_sender_prefix(false, false, Some("Alice"), "hello", false),
            "hello"
        );
        assert_eq!(
            apply_telegram_sender_prefix(true, true, Some("Owner"), "hello", false),
            "hello"
        );
        assert_eq!(
            apply_telegram_sender_prefix(true, false, Some("Alice"), "hello", false),
            "Alice: hello"
        );
        assert_eq!(
            apply_telegram_sender_prefix(true, false, Some("Alice"), "@all dinner?", false),
            "@all dinner?"
        );
        assert_eq!(
            apply_telegram_sender_prefix(true, false, Some("Alice"), "@所有人 开会了", false),
            "@所有人 开会了"
        );
        assert_eq!(
            apply_telegram_sender_prefix(true, false, Some("Alice"), "@Bob\u{2005}hi", true),
            "@Bob\u{2005}hi"
        );
        // Word starting with @allergy should still be prefixed
        assert_eq!(
            apply_telegram_sender_prefix(true, false, Some("Alice"), "@allergy info", false),
            "Alice: @allergy info"
        );
    }

    #[test]
    fn file_prefix_sanitizes_and_is_idempotent() {
        assert_eq!(
            prefix_media_filename(false, false, Some("Alice"), "report.pdf"),
            "report.pdf"
        );
        assert_eq!(
            prefix_media_filename(true, true, Some("Owner"), "report.pdf"),
            "report.pdf"
        );
        let once = prefix_media_filename(true, false, Some("Alice / Bob:2"), "report.pdf");
        assert_eq!(once, "Alice Bob 2 - report.pdf");
        let twice = prefix_media_filename(true, false, Some("Alice / Bob:2"), &once);
        assert_eq!(twice, "Alice Bob 2 - report.pdf");
    }
}

