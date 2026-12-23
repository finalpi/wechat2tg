use super::*;

#[derive(Debug, Deserialize, serde::Serialize, Default)]
pub(super) struct V6SendMentions {
    #[serde(rename = "memberIds", default)]
    pub(super) member_ids: Vec<String>,
    #[serde(default)]
    pub(super) all: bool,
    #[serde(default)]
    pub(super) inline: bool,
}

#[derive(Debug, Deserialize, serde::Serialize, Default)]
pub(super) struct V6SendMessageBody {
    #[serde(rename = "wxId", alias = "wxid")]
    pub(super) wx_id: String,
    pub(super) text: Option<String>,
    pub(super) body: Option<String>,
    #[serde(rename = "requestId")]
    pub(super) request_id: Option<String>,
    #[serde(rename = "attachmentId")]
    pub(super) attachment_id: Option<String>,
    #[serde(default)]
    pub(super) at: String,
    pub(super) mentions: Option<V6SendMentions>,
    #[serde(rename = "replyToId")]
    pub(super) reply_to_id: Option<i64>,
    #[serde(rename = "quoteMsgId")]
    pub(super) quote_msg_id: Option<String>,
    #[serde(rename = "quoteSender")]
    pub(super) quote_sender: Option<String>,
    #[serde(rename = "quoteContent")]
    pub(super) quote_content: Option<String>,
}

pub(super) async fn handle_v6_messages_post(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<V6SendMessageBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if req.wx_id.trim().is_empty() || req.wx_id.chars().count() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Some(rid) = req.request_id.as_deref() else {
        return error(StatusCode::BAD_REQUEST, "invalidRequestId");
    };
    if !is_valid_request_id(rid) {
        return error(StatusCode::BAD_REQUEST, "invalidRequestId");
    }
    let mut response = submit(&state, req).await;
    if response.status().is_success() {
        *response.status_mut() = StatusCode::ACCEPTED;
    }
    response
}

// Reserve before invoking Pad: a crash between Pad and SQLite/PG must not
// cause a subsequent retry to send again. Store only the resulting row ID.
pub(super) async fn submit(state: &WebUiState, req: V6SendMessageBody) -> Response {
    submit_with_options(state, req, false).await
}

pub(super) async fn submit_with_options(
    state: &WebUiState,
    mut req: V6SendMessageBody,
    allow_uncached_official: bool,
) -> Response {
    req.wx_id = req.wx_id.trim().to_owned();
    let raw_text_opt = req.text.take().or_else(|| req.body.take());
    if raw_text_opt.as_deref().is_some_and(|s| s.len() > 20_000) {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "tooLarge");
    }
    // Preserve intentional leading/trailing whitespace in outbound text (`v6:server.ts:668`),
    // checking `.trim().is_empty()` only for emptiness validation.
    req.text = raw_text_opt;
    req.body = None;
    let request_id = req
        .request_id
        .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
        .clone();
    if !is_valid_request_id(&request_id) {
        return error(StatusCode::BAD_REQUEST, "invalidRequestId");
    }
    let text = req
        .text
        .as_deref()
        .or(req.body.as_deref())
        .unwrap_or("");
    let attachment_id = req
        .attachment_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if let Some(ref att) = attachment_id
        && !is_strict_media_uuid(att)
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if req.wx_id.trim().is_empty() || (text.trim().is_empty() && attachment_id.is_none()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidRequest" })),
        )
            .into_response();
    }
    if let Some(ref mut m) = req.mentions {
        let mut deduped: Vec<String> = m
            .member_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        deduped.sort();
        deduped.dedup();
        m.member_ids = deduped;
        m.inline = (m.all || !m.member_ids.is_empty()) && m.inline;
    }
    let raw_input_text = if attachment_id.is_some() && text.trim().is_empty() {
        String::new()
    } else {
        text.to_string()
    };
    let target_wxid = req.wx_id.trim();
    // Check existing requestId replay BEFORE live session / recipient / quote / mention / media checks
    // (`v6:src/webui/messages.ts:778-783`).
    if let Ok(Some(prev)) = state.store.find_inbox_by_request(&request_id).await {
        let prev_details: Value = prev
            .details
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        let prev_text = prev_details
            .get("mentions")
            .and_then(|_| prev_details.get("text").and_then(Value::as_str))
            .unwrap_or(prev.body.as_str());
        let prev_att = prev.attachment_id.as_deref().unwrap_or("").trim();
        let cur_att = attachment_id.as_deref().unwrap_or("").trim();
        let prev_reply_id = prev_details
            .pointer("/replyTo/id")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let cur_reply_id = req.reply_to_id.unwrap_or(0);
        let prev_mentions_all = prev_details
            .pointer("/mentions/all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut prev_mention_ids: Vec<String> = prev_details
            .pointer("/mentions/members")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("wxId").and_then(Value::as_str).map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        prev_mention_ids.sort();
        prev_mention_ids.dedup();
        let prev_mentions_inline = (prev_mentions_all || !prev_mention_ids.is_empty())
            && prev_details
                .pointer("/mentions/inline")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let cur_mentions_all = req.mentions.as_ref().is_some_and(|m| m.all);
        let cur_mention_ids: Vec<String> = req
            .mentions
            .as_ref()
            .map(|m| m.member_ids.clone())
            .unwrap_or_default();
        let cur_mentions_inline = (cur_mentions_all || !cur_mention_ids.is_empty())
            && req.mentions.as_ref().is_some_and(|m| m.inline);
        let same_payload = prev.wxid == target_wxid
            && prev_att == cur_att
            && prev_reply_id == cur_reply_id
            && prev_mentions_all == cur_mentions_all
            && prev_mentions_inline == cur_mentions_inline
            && prev_mention_ids == cur_mention_ids
            && (prev_text == text || (!cur_att.is_empty() && text.trim().is_empty()));
        if !same_payload {
            return error(StatusCode::CONFLICT, "requestConflict");
        }
        // Allow retrying a previously rejected (`status == "failed"`, `remote_id == None`) send!
        if prev.status != "failed" || prev.remote_id.is_some() {
            if prev.hidden == 0 {
                return Json(inbox_to_chat_message(prev)).into_response();
            }
            return error(StatusCode::CONFLICT, "requestAlreadyProcessed");
        }
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let is_room = target_wxid.ends_with("@chatroom") || target_wxid.ends_with("@im.chatroom");
    let mut recipient_known = if is_room {
        state.store.get_room(target_wxid).await.ok().flatten().is_some()
            || state.store.get_contact(target_wxid).await.ok().flatten().is_some()
            || state.store.get_binding_by_wxid(target_wxid).await.ok().flatten().is_some()
            || !state
                .store
                .list_inbox_messages(target_wxid, None, 1)
                .await
                .unwrap_or_default()
                .is_empty()
    } else {
        target_wxid == "filehelper"
            || target_wxid == session.wxid
            || target_wxid.starts_with("gh_")
            || target_wxid.ends_with("@openim")
            || (allow_uncached_official && target_wxid.starts_with("gh_"))
            || state.store.get_contact(target_wxid).await.ok().flatten().is_some()
            || state.store.get_binding_by_wxid(target_wxid).await.ok().flatten().is_some()
            || state.store.is_official_topic_wxid(target_wxid).await.unwrap_or(false)
            || !state
                .store
                .list_inbox_messages(target_wxid, None, 1)
                .await
                .unwrap_or_default()
                .is_empty()
    };
    if !recipient_known
        && let Ok((contacts, rooms)) = state
            .wx
            .get_contact_details(&session.wxid, &[target_wxid.to_string()])
            .await
    {
        if let Some(r) = rooms.into_iter().find(|r| r.chatroom_id == target_wxid) {
            recipient_known = true;
            let _ = state.store.upsert_room(&r).await;
        } else if let Some(c) = contacts.into_iter().find(|c| c.wxid == target_wxid) {
            recipient_known = true;
            let _ = state.store.upsert_contact(&c).await;
        }
    }
    if !recipient_known {
        return error(StatusCode::NOT_FOUND, "recipientMissing");
    }

    let at_csv = if !req.at.trim().is_empty() {
        req.at.clone()
    } else if let Some(ref m) = req.mentions {
        if m.all {
            "notify@all".to_string()
        } else {
            m.member_ids.join(",")
        }
    } else {
        String::new()
    };

    // Disallow unverified raw client quote fields without `replyToId`.
    if req.reply_to_id.is_none()
        && (req.quote_msg_id.is_some()
            || req.quote_sender.is_some()
            || req.quote_content.is_some())
    {
        return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
    }
    let quoting = req.reply_to_id.is_some();
    if text.chars().count() > 4000 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if attachment_id.is_some() {
        if !text.trim().is_empty() {
            return error(StatusCode::BAD_REQUEST, "attachmentTextSeparate");
        }
        if quoting {
            return error(StatusCode::BAD_REQUEST, "quoteTextOnly");
        }
        if !at_csv.is_empty() {
            return error(StatusCode::BAD_REQUEST, "mentionsTextOnly");
        }
    }
    let is_room_target =
        req.wx_id.ends_with("@chatroom") || req.wx_id.ends_with("@im.chatroom");
    if !at_csv.is_empty() {
        if quoting {
            return error(StatusCode::BAD_REQUEST, "quoteMentionsUnsupported");
        }
        if !is_room_target {
            return error(StatusCode::BAD_REQUEST, "mentionsGroupOnly");
        }
        if let Some(m) = req.mentions.as_ref() {
            if m.all && !m.member_ids.is_empty() {
                return error(StatusCode::BAD_REQUEST, "mentionAllExclusive");
            }
            if m.member_ids.len() > 20
                || m.member_ids
                    .iter()
                    .any(|id| id.is_empty() || id.contains(',') || id == "notify@all")
            {
                return error(StatusCode::BAD_REQUEST, "invalidMentions");
            }
        }
    }

    let mut quote_msg_type: i32 = 1;
    let mut quote_msg_id: Option<String> = None;
    let mut quote_sender: Option<String> = None;
    let mut quote_name: Option<String> = None;
    let mut quote_content: Option<String> = None;
    let mut quote_preview: Option<String> = None;
    if let Some(rid) = req.reply_to_id {
        if rid <= 0 {
            return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
        }
        let Ok(Some(target)) = state.store.get_inbox_message(rid).await else {
            return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
        };
        if target.wxid != req.wx_id {
            return error(StatusCode::BAD_REQUEST, "quoteWrongConversation");
        }
        if target.hidden != 0
            || target.revoke_status.as_deref() == Some("revoked")
            || !matches!(target.status.as_str(), "received" | "submitted" | "sent")
            || target.msg_type.as_deref() == Some("revoke_notice")
        {
            return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
        }
        quote_msg_type = match target.msg_type.as_deref() {
            Some("image") => 3,
            Some("voice") => 34,
            Some("video") => 43,
            Some("emoji" | "sticker") => 47,
            Some("location") => 48,
            Some("contact") => 42,
            Some(
                "file" | "audio" | "link" | "quote" | "chat_histroy" | "red_packet" | "transfer"
                | "solitaire" | "miniapp" | "mini_app" | "video_channel",
            ) => 49,
            _ => 1,
        };
        quote_msg_id = target.remote_id;
        quote_name = target.sender_name;
        quote_sender = target.sender_id.filter(|s| !s.trim().is_empty());
        if target.direction == "outgoing"
            && quote_sender
                .as_deref()
                .is_none_or(|s| s.ends_with("@chatroom") || s.ends_with("@im.chatroom"))
        {
            quote_sender = Some(session.wxid.clone());
        } else if is_room_target
            && quote_sender
                .as_deref()
                .is_none_or(|s| s.ends_with("@chatroom") || s.ends_with("@im.chatroom"))
        {
            return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
        }
        // Keep human-readable `quote_preview` separate from raw WeChat XML `quote_content`
        // so AES keys / CDN URLs never leak into `details.replyTo.preview` (`v6:quotes.ts:14-22`).
        let human_preview = if !target.body.trim().is_empty() {
            target.body.trim().chars().take(500).collect::<String>()
        } else {
            format!("[{}]", localized_msg_type_label(target.msg_type.as_deref()))
        };
        quote_preview = Some(human_preview);
        let raw_refer = if quote_msg_type != 1 {
            extract_source_xml(target.source.as_deref()).map(|s| {
                let (_, rest) = bridge_core::split_group_sender(&target.wxid, &s);
                rest.to_string()
            })
        } else {
            None
        };
        quote_content = Some(raw_refer.unwrap_or(target.body));
    }
    if quoting
        && quote_msg_id
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            == 0
    {
        return error(StatusCode::BAD_REQUEST, "quoteUnavailable");
    }
    let mut rendered = String::new();
    let mut mention_members: Vec<Value> = Vec::new();
    if let Some(mentions) = &req.mentions {
        if mentions.all && !mentions.inline {
            rendered.push_str("@所有人\u{2005}");
        }
        let mut refreshed_members = false;
        for id in &mentions.member_ids {
            let mut member_opt = state
                .store
                .get_room_member(&req.wx_id, id)
                .await
                .ok()
                .flatten();
            if member_opt.is_none() && !refreshed_members && req.wx_id.ends_with("@chatroom") {
                refreshed_members = true;
                if let Ok((fetched, avatars)) = state
                    .wx
                    .get_chatroom_members_with_avatars(&session.wxid, &req.wx_id)
                    .await
                    && !fetched.is_empty()
                {
                    if !avatars.is_empty() {
                        state.cache_avatar_urls(avatars).await;
                    }
                    let _ = state.store.upsert_room_members(&fetched).await;
                    member_opt = fetched.into_iter().find(|m| m.wxid == *id);
                }
            }
            let Some(member) = member_opt else {
                return error(StatusCode::BAD_REQUEST, "mentionMemberMissing");
            };
            let best = member.best_name().to_string();
            if !mentions.inline {
                rendered.push_str(&format!("@{best}\u{2005}"));
            }
            mention_members.push(json!({
                "wxId": id,
                "name": best,
                "nickname": member.nickname,
                "displayName": member.display_name,
            }));
        }
    }
    rendered.push_str(text);
    let text = rendered.as_str();
    if text.chars().count() > 4000 {
        return error(StatusCode::BAD_REQUEST, "mentionTextTooLong");
    }
    if let Some(id) = attachment_id.as_deref()
        && resolve_media_file(id).is_none()
    {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    }
    // Pre-read and transcode attachment BEFORE reserving the requestId so local I/O or
    // ffmpeg failures never leave a requestId permanently stuck as `Pending`.
    enum PreparedMediaSend {
        Voice { silk: Vec<u8>, dur_ms: u32 },
        Emoji { bytes: Vec<u8> },
        Image { bytes: Vec<u8> },
        Video { bytes: Vec<u8>, thumb: Vec<u8>, dur_sec: u32 },
        File { name: String, bytes: Vec<u8> },
    }
    let mut sent_msg_type = "text".to_string();
    let mut sent_body = text.to_string();
    let mut att_detail: Option<(String, usize, String)> = None;
    let prepared_media = if let Some(ref att_id) = attachment_id {
        let Some(file_path) = resolve_media_file(att_id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "mediaMissing" })),
            )
                .into_response();
        };
        let bytes = match tokio::fs::read(&file_path).await {
            Ok(b) => b,
            Err(e) => return internal_err(e.into()),
        };
        let meta = read_media_meta(state, att_id).await;
        let orig_name = meta
            .as_ref()
            .and_then(|m| m.get("name").and_then(Value::as_str))
            .unwrap_or(att_id)
            .to_string();
        let meta_kind = meta
            .as_ref()
            .and_then(|m| m.get("kind").and_then(Value::as_str))
            .unwrap_or("");
        let (mime, ext) = detect_mime_and_ext(&bytes, Some(&orig_name));
        att_detail = Some((orig_name.clone(), bytes.len(), mime.to_string()));
        if meta_kind == "voice" {
            sent_msg_type = "voice".into();
            sent_body = String::new();
            let (silk, probed_ms) = match state.media.audio_to_silk(&bytes, ext).await {
                Ok(v) => v,
                Err(e) => return internal_err(e),
            };
            let dur_ms = probed_ms.clamp(1000, 60_000) as u32;
            Some(PreparedMediaSend::Voice { silk, dur_ms })
        } else if mime == "image/gif" || orig_name.to_ascii_lowercase().ends_with(".gif") {
            sent_msg_type = "emoji".into();
            if sent_body.is_empty() {
                sent_body = String::new();
            }
            Some(PreparedMediaSend::Emoji { bytes })
        } else if mime.starts_with("image/") {
            sent_msg_type = "image".into();
            if sent_body.is_empty() {
                sent_body = String::new();
            }
            let send_bytes = if matches!(mime, "image/jpeg" | "image/png") {
                bytes
            } else {
                bridge_media::convert_image_to_png(&bytes).unwrap_or(bytes)
            };
            Some(PreparedMediaSend::Image { bytes: send_bytes })
        } else if meta_kind == "video" || mime.starts_with("video/") {
            let thumb = state
                .media
                .extract_video_thumbnail_jpeg(&bytes)
                .await
                .unwrap_or_default();
            let dur_sec = state
                .media
                .probe_duration_ms(&bytes, ext)
                .await
                .map(|ms| ((ms + 500) / 1000).clamp(1, 3600) as u32)
                .unwrap_or(5);
            sent_msg_type = "video".into();
            Some(PreparedMediaSend::Video {
                bytes,
                thumb,
                dur_sec,
            })
        } else {
            sent_msg_type = if meta_kind == "audio" || mime.starts_with("audio/") {
                "audio".into()
            } else {
                "file".into()
            };
            if sent_body.is_empty() {
                sent_body = orig_name.clone();
            }
            Some(PreparedMediaSend::File {
                name: orig_name,
                bytes,
            })
        }
    } else {
        None
    };

    let signature = fingerprint(&json!([session.wxid, &req]));
    match state.store.reserve_send(&request_id, &signature).await {
        Err(e) => return internal_err(e),
        Ok(SendReservation::Conflict) => return error(StatusCode::CONFLICT, "requestConflict"),
        Ok(SendReservation::Pending) => return error(StatusCode::CONFLICT, "requestPending"),
        Ok(SendReservation::Completed(saved)) => {
            if let Ok(id) = saved.parse::<i64>()
                && let Ok(Some(row)) = state.store.get_inbox_message(id).await
                && row.request_id.as_deref() == Some(request_id.as_str())
                && row.hidden == 0
            {
                return Json(inbox_to_chat_message(row)).into_response();
            }
            return error(StatusCode::CONFLICT, "requestAlreadyProcessed");
        }
        Ok(SendReservation::Fresh) => {}
    }
    let mut emoji_sent_bytes: Option<Vec<u8>> = None;
    let receipt = if let Some(media_send) = prepared_media {
        match media_send {
            PreparedMediaSend::Voice { silk, dur_ms } => {
                state
                    .wx
                    .send_voice(&session.wxid, req.wx_id.trim(), &silk, dur_ms, 4)
                    .await
            }
            PreparedMediaSend::Emoji { bytes } => {
                let res = state
                    .wx
                    .send_emoji_bytes(&session.wxid, req.wx_id.trim(), &bytes)
                    .await;
                if res.is_ok() {
                    emoji_sent_bytes = Some(bytes);
                }
                res
            }
            PreparedMediaSend::Image { bytes } => {
                state
                    .wx
                    .send_image(&session.wxid, req.wx_id.trim(), &bytes)
                    .await
            }
            PreparedMediaSend::Video {
                bytes,
                thumb,
                dur_sec,
            } => {
                state
                    .wx
                    .send_video(&session.wxid, req.wx_id.trim(), &bytes, &thumb, dur_sec)
                    .await
            }
            PreparedMediaSend::File { name, bytes } => {
                state
                    .wx
                    .send_file(&session.wxid, req.wx_id.trim(), &name, bytes)
                    .await
            }
        }
    } else if let Some(qid) = quote_msg_id.as_deref() {
        state
            .wx
            .send_quote_reply_typed(
                &session.wxid,
                req.wx_id.trim(),
                text,
                quote_msg_type,
                qid,
                quote_sender.as_deref().unwrap_or(req.wx_id.trim()),
                quote_name.as_deref().unwrap_or(""),
                quote_content.as_deref().unwrap_or(""),
            )
            .await
    } else {
        state
            .wx
            .send_text(&session.wxid, req.wx_id.trim(), text, &at_csv)
            .await
    };

    let (receipt, clearly_rejected) = match receipt {
        Ok(r) => (r, false),
        Err(ref e) => {
            let em = e.to_string().to_ascii_lowercase();
            let uncertain = em.contains("timeout")
                || em.contains("timed out")
                || em.contains("connect")
                || em.contains("connection")
                || em.contains("eof")
                || em.contains("500")
                || em.contains("502")
                || em.contains("503")
                || em.contains("504");
            let rejected = !uncertain
                && (em.contains("failed (") || em.contains("rejected by "));
            tracing::warn!(
                error = %e,
                rejected,
                "Pad submission returned no confirmed receipt"
            );
            if rejected {
                let _ = state.store.release_send(&request_id).await;
                let detail: String = e.to_string().chars().take(240).collect();
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({
                        "error": "wechatSendRejected",
                        "detail": detail,
                    })),
                )
                    .into_response();
            }
            (wechat_pad::types::SendReceipt::default(), false)
        }
    };
    let confirmed = receipt.new_msg_id.parse::<u64>().is_ok_and(|n| n != 0);
    if confirmed
        && let (Some(bytes), Some(att_id)) = (emoji_sent_bytes.as_deref(), attachment_id.as_deref())
    {
        let _ = record_cached_sticker(
            state.store.as_ref(),
            StickerRecordParams {
                md5: "",
                total_len: bytes.len(),
                attachment_id: att_id,
                bytes,
                width: 0,
                height: 0,
                label: None,
                favorite: None,
                source: "webui",
                wechat_md5_verified: true,
            },
        )
        .await;
    }

    let self_name = if !session.nickname.trim().is_empty() {
        session.nickname.clone()
    } else if is_room_target
        && let Ok(Some(member)) = state
            .store
            .get_room_member(req.wx_id.trim(), &session.wxid)
            .await
        && !member.best_name().trim().is_empty()
    {
        member.best_name().to_string()
    } else if let Ok(Some(contact)) = state.store.get_contact(&session.wxid).await
        && !contact.display_name().trim().is_empty()
    {
        contact.display_name().to_string()
    } else {
        session.wxid.clone()
    };

    let ts_sec = if receipt.create_time > 0 {
        receipt.create_time
    } else {
        Utc::now().timestamp()
    };
    let client_id = receipt
        .client_msg_id
        .filter(|id| *id > 0)
        .or_else(|| (receipt.msg_id > 0).then_some(receipt.msg_id));
    let mut details = json!({"origin":"webui","clientMsgId":client_id,"createTime":ts_sec});
    if let Some((title, size, mime)) = att_detail {
        details["title"] = json!(title);
        details["size"] = json!(size);
        details["mime"] = json!(mime);
    }
    if let Some(ref m) = req.mentions
        && (m.all || !m.member_ids.is_empty())
    {
        details["text"] = json!(raw_input_text);
        details["mentions"] = json!({
            "all": m.all,
            "inline": m.inline,
            "members": mention_members,
        });
    }
    if let Some(parent) = req.reply_to_id {
        details["replyTo"] =
            json!({"id":parent,"remoteId":quote_msg_id,"name":quote_name,"preview":quote_preview});
    }
    let wire_type = match sent_msg_type.as_str() {
        "voice" => 34,
        "video" => 43,
        "image" => 3,
        "emoji" => 47,
        "file" | "audio" => 49,
        _ if quoting => 49,
        _ => 1,
    };
    let source = json!({"MsgType":wire_type,"AppType":if quoting{57}else if wire_type==49{6}else{0},
        "ClientMsgId":client_id.map(|n|n.to_string()),"MsgId":receipt.msg_id.to_string(),"CreateTime":ts_sec,
        "FromUserName":session.wxid,"ToUserName":req.wx_id,"NewMsgId":receipt.new_msg_id});
    let mut msg = InboxMessage {
        id: 0,
        request_id: req.request_id,
        wxid: req.wx_id.trim().to_string(),
        remote_id: confirmed.then_some(receipt.new_msg_id),
        sender_id: Some(session.wxid.clone()),
        sender_name: Some(self_name),
        body: sent_body,
        direction: "outgoing".into(),
        msg_type: Some(sent_msg_type),
        status: if confirmed {
            "submitted"
        } else if clearly_rejected {
            "failed"
        } else {
            "unknown"
        }
        .into(),
        timestamp: ts_sec,
        attachment_id,
        telegram_status: Some(if confirmed && state.telegram.is_some() {
            "pending".into()
        } else {
            "excluded".into()
        }),
        source: Some(source.to_string()),
        details: Some(details.to_string()),
        body_format: None,
        hidden: 0,
        revoke_status: None,
        revoke_telegram_status: None,
        revoked_at: None,
    };

    match state.store.insert_inbox_message(&msg).await {
        Ok(id) => {
            msg.id = id;
            if let Err(err) = state
                .store
                .complete_send(&request_id, &id.to_string())
                .await
            {
                tracing::warn!(%err,"Could not finalize send receipt; reservation remains blocked");
            }
            if confirmed && state.telegram.is_some() {
                // Persist first, then mirror the original receipt. This is also
                // the automatic-send path for the v6 MCP message center.
                let result = sync_message(state, id, false).await;
                if let Ok(Some(current)) = state.store.get_inbox_message(id).await {
                    msg = current;
                    if !result.status().is_success()
                        && msg.telegram_status.as_deref() == Some("pending")
                    {
                        let problem = axum::body::to_bytes(result.into_body(), 4096)
                            .await
                            .ok()
                            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                        let status = match problem.as_ref().and_then(|v| v["error"].as_str()) {
                            // A competing Pad callback has already queued this delivery.
                            // Its atomic outbox transition is authoritative.
                            Some("telegramQueued") => None,
                            Some("messageExcluded" | "syncUnavailable") => Some("excluded"),
                            Some("syncUncertain") => Some("unknown"),
                            _ => Some("failed"),
                        };
                        if let Some(status) = status {
                            msg.telegram_status = Some(status.into());
                            let _ = state.store.insert_inbox_message(&msg).await;
                        }
                    }
                }
            }
            state.publish_event(WebUiEvent::Message {
                message: Box::new(msg.clone()),
            });
            Json(inbox_to_chat_message(msg)).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "failed to save outbound message to inbox");
            if !confirmed {
                let _ = state.store.release_send(&request_id).await;
            }
            internal_err(e)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RevokeBody {
    pub(super) request_id: String,
    pub(super) confirm: bool,
    #[serde(default)]
    pub(super) confirm_uncertain: bool,
}

pub(super) async fn handle_message_revoke(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
    Json(request): Json<RevokeBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !request.confirm {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if !is_valid_request_id(&request.request_id) {
        return error(StatusCode::BAD_REQUEST, "invalidRequestId");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let Ok(Some(mut msg)) = state.store.get_inbox_message(id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "messageMissing" })),
        )
            .into_response();
    };
    if msg.direction != "outgoing"
        || msg.sender_id.as_deref() != Some(session.wxid.as_str())
        || msg.hidden != 0
    {
        return error(StatusCode::FORBIDDEN, "revokeOwnOnly");
    }
    let Some(remote_id) = msg
        .remote_id
        .clone()
        .filter(|s| s.parse::<u64>().is_ok_and(|n| n != 0))
    else {
        return error(StatusCode::CONFLICT, "revokeUnavailable");
    };
    let req_fp = fingerprint(&json!([id, &msg.wxid, &remote_id]));
    let req_id_key = format!("revoke-req:{}:{}", session.wxid, request.request_id);
    // Peek existing reservation WITHOUT claiming on pre-flight rejections (`v6:messages.ts:686-695`),
    // so WebUI retries reusing the same `requestId` with `confirmUncertain: true` succeed cleanly.
    match state.store.peek_send_reservation(&req_id_key, &req_fp).await {
        Ok(None) => {}
        Ok(Some(SendReservation::Conflict)) => {
            return error(StatusCode::CONFLICT, "requestConflict");
        }
        Ok(Some(SendReservation::Completed(saved_outcome))) => match saved_outcome.as_str() {
            "revoked" | "failed" | "unknown" => {
                return Json(json!({
                    "id": id,
                    "revokeStatus": msg.revoke_status.as_deref().unwrap_or(saved_outcome.as_str()),
                    "revokeTelegramStatus": msg.revoke_telegram_status.as_deref().unwrap_or("skipped"),
                }))
                .into_response();
            }
            _ => return error(StatusCode::CONFLICT, "revokeAlreadyAttempted"),
        },
        Ok(Some(SendReservation::Pending | SendReservation::Fresh)) => {
            return error(StatusCode::CONFLICT, "revokeAlreadyAttempted");
        }
        Err(e) => return internal_err(e),
    }
    if msg.revoke_status.as_deref() == Some("revoked") {
        match state.store.reserve_send(&req_id_key, &req_fp).await {
            Ok(SendReservation::Conflict) => {
                return error(StatusCode::CONFLICT, "requestConflict");
            }
            Ok(SendReservation::Fresh) => {
                let _ = state.store.complete_send(&req_id_key, "revoked").await;
            }
            Ok(_) => {}
            Err(e) => return internal_err(e),
        }
        return Json(json!({"id":id,"revokeStatus":"revoked","revokeTelegramStatus":msg.revoke_telegram_status.as_deref().unwrap_or("skipped")}))
            .into_response();
    }
    let (client_msg_id, create_time, window) = revoke_receipt(&msg);
    let now = Utc::now().timestamp();
    if client_msg_id == 0
        || !matches!(msg.status.as_str(), "sent" | "submitted")
        || create_time <= 0
    {
        return error(StatusCode::CONFLICT, "revokeUnavailable");
    }
    if create_time > now + 5 || now.saturating_sub(create_time) >= window {
        return error(StatusCode::BAD_REQUEST, "revokeExpired");
    }
    if msg.revoke_status.as_deref() == Some("unknown") && !request.confirm_uncertain {
        return error(StatusCode::CONFLICT, "revokeUnknown");
    }
    // Prevent concurrent retries with distinct `requestId`s from calling `wx.revoke_msg` simultaneously.
    {
        let mut inflight = state.revoke_in_flight.lock().await;
        if !inflight.insert(id) {
            return error(StatusCode::CONFLICT, "revokeAlreadyAttempted");
        }
    }
    struct RevokeFlightGuard {
        state: Arc<WebUiState>,
        id: i64,
    }
    impl Drop for RevokeFlightGuard {
        fn drop(&mut self) {
            let st = Arc::clone(&self.state);
            let msg_id = self.id;
            if let Ok(mut guard) = st.revoke_in_flight.try_lock() {
                guard.remove(&msg_id);
            } else {
                tokio::spawn(async move {
                    st.revoke_in_flight.lock().await.remove(&msg_id);
                });
            }
        }
    }
    let _revoke_guard = RevokeFlightGuard {
        state: Arc::clone(&state),
        id,
    };
    match state.store.reserve_send(&req_id_key, &req_fp).await {
        Ok(SendReservation::Fresh) => {}
        Ok(SendReservation::Conflict) => return error(StatusCode::CONFLICT, "requestConflict"),
        Ok(SendReservation::Completed(saved_outcome))
            if matches!(saved_outcome.as_str(), "revoked" | "failed" | "unknown") =>
        {
            return Json(json!({
                "id": id,
                "revokeStatus": msg.revoke_status.as_deref().unwrap_or(saved_outcome.as_str()),
                "revokeTelegramStatus": msg.revoke_telegram_status.as_deref().unwrap_or("skipped"),
            }))
            .into_response();
        }
        Ok(_) => return error(StatusCode::CONFLICT, "revokeAlreadyAttempted"),
        Err(e) => return internal_err(e),
    }
    let allow_retry = matches!(
        msg.revoke_status.as_deref(),
        Some("unknown") | Some("failed")
    );
    let revoke_key = if allow_retry {
        format!("revoke:{}:{id}:{}", session.wxid, request.request_id)
    } else {
        format!("revoke:{}:{id}", session.wxid)
    };
    match state
        .store
        .reserve_send(&revoke_key, &fingerprint(&json!([msg.wxid, remote_id])))
        .await
    {
        Ok(SendReservation::Fresh) => {}
        Ok(_) => return error(StatusCode::CONFLICT, "revokeAlreadyAttempted"),
        Err(e) => return internal_err(e),
    }
    match state
        .wx
        .revoke_msg(
            &session.wxid,
            &msg.wxid,
            &remote_id,
            client_msg_id,
            create_time,
        )
        .await
    {
        Ok(()) => {
            // Never forward an already revoked message from a delayed queue.
            if let Err(err) = state
                .store
                .cancel_pending_message(&msg.wxid, &remote_id)
                .await
            {
                tracing::warn!(%err,"could not cancel pending message after revocation");
            }
            let now = Utc::now().timestamp();
            msg.revoke_status = Some("revoked".into());
            msg.revoked_at = Some(now);
            if let Err(e) = state.store.insert_inbox_message(&msg).await {
                return internal_err(e);
            }
            let telegram_result = if let Some(port) = &state.telegram
                && let Some((tg_chat_id, tg_topic_id, tg_msg_id)) =
                    resolve_revoked_tg_target(&state, &msg).await
            {
                port.mark_revoked_status(tg_chat_id, tg_topic_id, tg_msg_id)
                    .await
            } else {
                "skipped"
            };
            msg.revoke_telegram_status = Some(telegram_result.into());
            if let Err(e) = state.store.insert_inbox_message(&msg).await {
                return internal_err(e);
            }
            let _ = state
                .store
                .complete_send(&revoke_key, telegram_result)
                .await;
            let _ = state
                .store
                .complete_send(&req_id_key, "revoked")
                .await;
            let fallback_lang = state
                .store
                .get_v6_bot_config()
                .await
                .ok()
                .flatten()
                .map(|c| c.language)
                .unwrap_or_else(|| {
                    if bridge_core::is_default_language_en() {
                        "en-US".into()
                    } else {
                        "zh-CN".into()
                    }
                });
            let en = request_is_en(&headers, &fallback_lang);
            let orig_type = msg.msg_type.as_deref().unwrap_or("text").to_ascii_lowercase();
            let type_label = match orig_type.as_str() {
                "image" => Some(if en { "Image" } else { "图片" }),
                "video" => Some(if en { "Video" } else { "视频" }),
                "voice" => Some(if en { "Voice" } else { "语音" }),
                "audio" => Some(if en { "Audio" } else { "音频" }),
                "emoji" => Some(if en { "Sticker" } else { "表情" }),
                "file" => Some(if en { "File" } else { "文件" }),
                "link" => Some(if en { "Link" } else { "链接" }),
                "quote" => Some(if en { "Quoted Message" } else { "引用消息" }),
                "chat_histroy" => Some(if en { "Chat History" } else { "聊天记录" }),
                "contact" => Some(if en { "Contact Card" } else { "名片" }),
                "location" => Some(if en { "Location" } else { "位置" }),
                _ => None,
            };
            let type_code: i32 = match orig_type.as_str() {
                "image" => 3,
                "voice" => 34,
                "video" => 43,
                "emoji" => 47,
                "location" => 48,
                "contact" => 42,
                "file" | "link" | "quote" | "chat_histroy" => 49,
                _ => 1,
            };
            let strip_html_tags = |s: &str| -> String {
                let mut out = String::with_capacity(s.len());
                let mut in_tag = false;
                for ch in s.chars() {
                    match ch {
                        '<' => in_tag = true,
                        '>' => in_tag = false,
                        _ if !in_tag => out.push(ch),
                        _ => {}
                    }
                }
                out
            };
            let sanitize_preview = |cand: &str| -> String {
                let t = cand.trim();
                let low = t.to_ascii_lowercase();
                if t.is_empty()
                    || low.contains("<?xml")
                    || low.contains("<msg")
                    || low.contains("<sysmsg")
                    || low.contains("<recordinfo")
                    || low.contains("<appmsg")
                    || low.contains("&lt;msg")
                    || low.contains("&lt;sysmsg")
                    || low.contains("&lt;recordinfo")
                    || low.contains("&lt;appmsg")
                {
                    return String::new();
                }
                if t.starts_with('{')
                    && let Ok(v) = serde_json::from_str::<Value>(t)
                    && (v.get("Content").is_some()
                        || v.get("xml").is_some()
                        || v.get("fileAesKey").is_some()
                        || v.get("cdnDataKey").is_some())
                {
                    return String::new();
                }
                strip_html_tags(t)
                    .trim_start_matches('👤')
                    .trim()
                    .chars()
                    .take(500)
                    .collect()
            };
            let orig_details: Value = msg
                .details
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            let mut preview = format!(
                "[{}]",
                type_label.unwrap_or(if en { "Message" } else { "消息" })
            );
            if matches!(orig_type.as_str(), "text" | "0" | "1" | "quote") {
                let candidate = if orig_type == "quote" {
                    orig_details
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(msg.body.as_str())
                } else {
                    msg.body.as_str()
                };
                let cleaned = sanitize_preview(candidate);
                if !cleaned.is_empty() {
                    preview = cleaned;
                }
            } else if type_label.is_some() {
                let detail_title = orig_details
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let summary = {
                    let t = sanitize_preview(detail_title);
                    if !t.is_empty() {
                        t
                    } else {
                        let b = sanitize_preview(&msg.body);
                        if b == preview
                            || matches!(
                                b.as_str(),
                                "[图片]"
                                    | "[视频]"
                                    | "[语音]"
                                    | "[音频]"
                                    | "[表情]"
                                    | "[文件]"
                                    | "[链接]"
                                    | "[引用消息]"
                                    | "[聊天记录]"
                                    | "[名片]"
                                    | "[位置]"
                                    | "[消息]"
                                    | "[Image]"
                                    | "[Video]"
                                    | "[Voice]"
                                    | "[Audio]"
                                    | "[Sticker]"
                                    | "[Emoji]"
                                    | "[File]"
                                    | "[Link]"
                                    | "[Quoted Message]"
                                    | "[Chat History]"
                                    | "[Contact Card]"
                                    | "[Location]"
                                    | "[Message]"
                            )
                        {
                            String::new()
                        } else {
                            b
                        }
                    }
                };
                if !summary.is_empty() {
                    preview = format!("{preview} {summary}").chars().take(500).collect();
                }
            }
            let reply_name: String = strip_html_tags(
                msg.sender_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or(msg.sender_id.as_deref())
                    .unwrap_or(""),
            )
            .trim_start_matches('👤')
            .trim()
            .chars()
            .take(200)
            .collect();
            let notice = InboxMessage {
                id: 0,
                request_id: None,
                wxid: msg.wxid.clone(),
                remote_id: Some(format!("revoke:{remote_id}")),
                sender_id: Some(session.wxid.clone()),
                sender_name: msg.sender_name.clone(),
                body: if en {
                    "You recalled a message"
                } else {
                    "你撤回了一条消息"
                }
                .into(),
                direction: "outgoing".into(),
                msg_type: Some("revoke_notice".into()),
                status: "submitted".into(),
                timestamp: now,
                attachment_id: None,
                telegram_status: Some("excluded".into()),
                source: None,
                details: Some(
                    json!({
                        "replyTo": {
                            "id": id,
                            "remoteId": remote_id,
                            "wxId": msg.wxid,
                            "name": reply_name,
                            "preview": preview,
                            "type": type_code,
                        }
                    })
                    .to_string(),
                ),
                body_format: None,
                hidden: 0,
                revoke_status: None,
                revoke_telegram_status: None,
                revoked_at: None,
            };
            if let Ok(notice_id) = state.store.insert_inbox_message(&notice).await {
                let mut notice_ev = notice;
                notice_ev.id = notice_id;
                state.publish_event(WebUiEvent::Message {
                    message: Box::new(notice_ev),
                });
            }
            state.publish_event(WebUiEvent::Message {
                message: Box::new(msg),
            });
            Json(json!({"id":id,"revokeStatus":"revoked","revokeTelegramStatus":telegram_result}))
                .into_response()
        }
        Err(err) => {
            let err_str = err.to_string();
            let rejected = !err_str.contains("Revoke unconfirmed")
                && (err_str.contains("Pad API error")
                    || err_str.contains("RevokeMsg failed")
                    || err_str.contains("Revoke rejected")
                    || err_str.contains("Revoke HTTP 4"));
            if rejected {
                tracing::warn!(%err, id, "WebUI revoke explicitly rejected by WeChat");
                msg.revoke_status = Some("failed".into());
                let _ = state.store.complete_send(&req_id_key, "failed").await;
                let _ = state.store.complete_send(&revoke_key, "failed").await;
                if let Err(e) = state.store.insert_inbox_message(&msg).await {
                    return internal_err(e);
                }
                state.publish_event(WebUiEvent::Message {
                    message: Box::new(msg),
                });
                // Match `v6:messages.ts:696-701` & `server.ts:607`: return HTTP 200 `{revokeStatus: "failed"}`
                // so the WebUI clears `revokeRequests` and the next click can retry cleanly.
                Json(json!({
                    "id": id,
                    "revokeStatus": "failed",
                    "revokeTelegramStatus": "skipped",
                }))
                .into_response()
            } else {
                tracing::warn!(%err, id, "WebUI revoke result uncertain");
                msg.revoke_status = Some("unknown".into());
                let _ = state.store.complete_send(&req_id_key, "unknown").await;
                let _ = state.store.complete_send(&revoke_key, "unknown").await;
                if let Err(e) = state.store.insert_inbox_message(&msg).await {
                    return internal_err(e);
                }
                state.publish_event(WebUiEvent::Message {
                    message: Box::new(msg),
                });
                Json(json!({
                    "id": id,
                    "revokeStatus": "unknown",
                    "revokeTelegramStatus": "skipped",
                }))
                .into_response()
            }
        }
    }
}

#[derive(Deserialize, Default)]
pub(super) struct SyncRequest {
    #[serde(default, alias = "confirmUncertain")]
    confirm: bool,
}

pub(super) async fn handle_message_sync(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let req: SyncRequest = if body.is_empty() {
        SyncRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return error(StatusCode::BAD_REQUEST, "invalidRequest"),
        }
    };
    let mut result = sync_message(&state, id, req.confirm).await;
    if result.status().is_success() {
        *result.status_mut() = StatusCode::ACCEPTED;
    }
    result
}

pub(super) fn parse_revoked_tg_details(
    details_raw: Option<&str>,
    wxid: &str,
    legacy_standalone_chat_id: Option<i64>,
) -> Option<(i64, Option<i64>, i64)> {
    let parse_i64 = |v: &Value| -> Option<i64> {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    };
    let details: Value = serde_json::from_str(details_raw?).ok()?;
    if details.get("origin").and_then(Value::as_str) != Some("telegram") {
        return None;
    }
    let tg = details.get("telegram")?;
    let chat_id = tg.get("chatId").and_then(parse_i64).filter(|&v| v != 0)?;
    let msg_id = tg.get("messageId").and_then(parse_i64).filter(|&v| v > 0)?;
    let topic_id = tg.get("threadId").and_then(parse_i64).filter(|&v| v > 0);
    let conv_wx = tg
        .get("conversationWxId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let owned = match conv_wx {
        Some(c) => c == wxid,
        None => topic_id.is_none() && legacy_standalone_chat_id == Some(chat_id),
    };
    owned.then_some((chat_id, topic_id, msg_id))
}

pub(super) async fn resolve_revoked_tg_target(
    state: &WebUiState,
    msg: &InboxMessage,
) -> Option<(i64, Option<i64>, i64)> {
    if let Some(remote) = msg
        .remote_id
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "0")
        && let Ok(Some(link)) = state.store.find_link_by_wx_msg_id(remote).await
        && link.wx_conversation_id == msg.wxid
        && link.tg_message_id > 0
    {
        return Some((link.tg_chat_id, link.tg_topic_id, link.tg_message_id));
    }
    let legacy_chat_id = state
        .store
        .get_binding_by_wxid(&msg.wxid)
        .await
        .ok()
        .flatten()
        .filter(|b| b.tg_topic_id.is_none())
        .map(|b| b.tg_chat_id);
    parse_revoked_tg_details(msg.details.as_deref(), &msg.wxid, legacy_chat_id)
}

pub(super) async fn sync_message(state: &WebUiState, id: i64, confirm: bool) -> Response {
    if state.telegram.is_none() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "telegramOffline" })),
        )
            .into_response();
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "messageMissing" })),
        )
            .into_response();
    };
    if msg.hidden != 0 {
        return error(StatusCode::CONFLICT, "messageExcluded");
    }
    if !matches!(msg.status.as_str(), "submitted" | "received" | "sent")
        || msg
            .remote_id
            .as_deref()
            .is_none_or(|r| r.is_empty() || r == "0")
    {
        return error(StatusCode::CONFLICT, "messageNotSubmitted");
    }
    let revoked = msg.revoke_status.as_deref() == Some("revoked");
    let status = if revoked {
        msg.revoke_telegram_status.as_deref()
    } else {
        msg.telegram_status.as_deref()
    };
    if !revoked
        && (matches!(status, Some("synced" | "sent"))
            || msg.source.as_deref() == Some("telegram")
            || msg
                .details
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .is_some_and(|d| d["origin"] == "telegram"))
    {
        return Json(json!({"id":id,"telegramStatus":"synced"})).into_response();
    }
    match status {
        Some("excluded" | "cancelled") => return error(StatusCode::CONFLICT, "messageExcluded"),
        Some("syncing" | "queued" | "sending") => {
            return error(StatusCode::CONFLICT, "telegramQueued");
        }
        Some("unknown" | "unverified") if !confirm => {
            return error(StatusCode::CONFLICT, "syncUncertain");
        }
        _ => {}
    }
    // Recall sync follows the original delivered Telegram route regardless of current
    // blacklist, fold/popout, or unbind state (`v6:src/webui/messages.ts:118-136, 264-269`).
    if revoked {
        let mut msg = msg;
        let result = if msg.revoke_telegram_status.as_deref() == Some("synced") {
            "synced"
        } else if let Some(tg) = state.telegram.as_ref()
            && let Some((tg_chat_id, tg_topic_id, tg_msg_id)) =
                resolve_revoked_tg_target(state, &msg).await
        {
            tg.mark_revoked_status(tg_chat_id, tg_topic_id, tg_msg_id)
                .await
        } else {
            "skipped"
        };
        msg.revoke_telegram_status = Some(result.into());
        if let Err(e) = state.store.insert_inbox_message(&msg).await {
            return internal_err(e);
        }
        state.publish_event(WebUiEvent::Message {
            message: Box::new(msg),
        });
        return Json(json!({"id":id,"telegramStatus":result,"revokeTelegramStatus":result}))
            .into_response();
    }
    match state.store.list_blacklist().await {
        Ok(list) if list.iter().any(|item| item.wxid == msg.wxid) => {
            return error(StatusCode::CONFLICT, "messageExcluded");
        }
        Err(e) => return internal_err(e),
        _ => {}
    }
    let binding = match state.store.get_binding_by_wxid(&msg.wxid).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            let auto_create = crate::v6_setting(state.store.as_ref(), "AUTO_CREATE_GROUPS")
                .await
                .ok()
                .flatten()
                .map(|v| !v.trim().eq_ignore_ascii_case("false"))
                .unwrap_or(true);
            if auto_create
                && let Some(port) = &state.telegram
                && let Ok(Some(created)) = port.ensure_binding_for_wxid(&msg.wxid).await
            {
                created
            } else {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({ "error": "automaticGroupCreationDisabled" })),
                )
                    .into_response();
            }
        }
        Err(e) => return internal_err(e),
    };
    if msg.hidden != 0 || !binding.enabled {
        return error(StatusCode::CONFLICT, "messageExcluded");
    }
    if let Some(remote) = msg.remote_id.as_deref()
        && let Ok(Some(link)) = state.store.find_link_by_wx_msg_id(remote).await
        && link.wx_conversation_id == msg.wxid
        && link.tg_message_id > 0
    {
        return Json(json!({"id":id,"telegramStatus":"synced"})).into_response();
    }
    let en = state
        .store
        .get_v6_bot_config()
        .await
        .ok()
        .flatten()
        .map(|c| c.language.starts_with("en"))
        .unwrap_or_else(bridge_core::is_default_language_en);
    let sender = msg
        .sender_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(if en { "Me" } else { "我" });
    let body_text = if msg.body.trim().is_empty() {
        format!("[{}]", localized_msg_type_label_lang(msg.msg_type.as_deref(), en))
    } else {
        msg.body.clone()
    };
    // Render using configured `v6` message templates (`MESSAGE_DISPLAY` + group header template).
    let env_map = crate::v6_environment(state.store.as_ref())
        .await
        .unwrap_or_default();
    let tpl_val = |key: &str, default: &str| {
        crate::compat::read_env(key)
            .or_else(|| env_map.get(key).cloned())
            .unwrap_or_else(|| default.to_string())
    };
    let is_room_wx = msg.wxid.ends_with("@chatroom") || msg.wxid.ends_with("@im.chatroom");
    let is_official_wx = if is_room_wx || msg.wxid.ends_with("@openim") {
        false
    } else if msg.wxid == "app" {
        true
    } else {
        state
            .store
            .get_contact(&msg.wxid)
            .await
            .ok()
            .flatten()
            .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
            == Some(true)
    };
    let is_topic = binding.tg_topic_id.is_some();
    let group_tpl = if is_room_wx {
        let key = if is_topic {
            "ROOM_MESSAGE"
        } else {
            "ROOM_MESSAGE_GROUP"
        };
        tpl_val(key, "<a href=\"https://wx.invalid\">#[wechat_name]</a>")
    } else if is_official_wx {
        let key = if is_topic {
            "OFFICIAL_MESSAGE"
        } else {
            "OFFICIAL_MESSAGE_GROUP"
        };
        tpl_val(key, "<a href=\"https://wx.invalid\">#[name]</a>")
    } else if is_topic {
        tpl_val("CONTACT_MESSAGE", "")
    } else {
        tpl_val("CONTACT_MESSAGE_GROUP", "")
    };
    let raw_display_tpl = tpl_val("MESSAGE_DISPLAY", "#[identity]#[br]#[body]");
    let display_tpl = if raw_display_tpl.trim().is_empty() || !raw_display_tpl.contains("#[body]") {
        "#[identity]#[br]#[body]".to_string()
    } else {
        raw_display_tpl
    };
    let sender_id = msg.sender_id.as_deref().unwrap_or("").trim();
    let contact_for_sender = if !sender_id.is_empty() {
        state.store.get_contact(sender_id).await.ok().flatten()
    } else if !is_room_wx {
        state.store.get_contact(&msg.wxid).await.ok().flatten()
    } else {
        None
    };
    let member_for_sender = if is_room_wx && !sender_id.is_empty() {
        state
            .store
            .get_room_member(&msg.wxid, sender_id)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let alias_raw = contact_for_sender
        .as_ref()
        .map(|c| c.remark.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let member_raw = member_for_sender
        .as_ref()
        .map(|m| m.best_name().trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(sender);
    let name_raw = contact_for_sender
        .as_ref()
        .map(|c| c.nickname.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(sender);
    let first_raw = [alias_raw, name_raw, binding.title.as_str()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or(sender);
    let best_raw = [alias_raw, member_raw, name_raw]
        .into_iter()
        .find(|s| !s.is_empty() && (sender_id.is_empty() || *s != sender_id))
        .or_else(|| {
            [alias_raw, member_raw, name_raw, binding.title.as_str()]
                .into_iter()
                .find(|s| !s.is_empty())
        })
        .unwrap_or(sender);
    let member_tag_raw = if member_raw.is_empty()
        || member_raw == first_raw
        || (!sender_id.is_empty() && member_raw == sender_id && !first_raw.is_empty())
    {
        ""
    } else {
        member_raw
    };
    let escaped_best = bridge_core::escape_html(best_raw);
    let escaped_name = bridge_core::escape_html(name_raw);
    let escaped_alias = bridge_core::escape_html(alias_raw);
    let escaped_member = bridge_core::escape_html(member_raw);
    let escaped_member_tag = bridge_core::escape_html(member_tag_raw);
    let escaped_first = bridge_core::escape_html(first_raw);
    let escaped_body = bridge_core::escape_html(&body_text);
    let escaped_topic = bridge_core::escape_html(&binding.title);
    let identity = if group_tpl.trim().is_empty() {
        if msg.direction == "outgoing" {
            format!(
                "<a href=\"{}\">{escaped_best}</a>",
                bridge_core::SENDER_LINK_URL
            )
        } else {
            String::new()
        }
    } else {
        group_tpl
            .replace("#[wechat_name]", &escaped_best)
            .replace("#[member_name]", &escaped_member)
            .replace("#[member_tag]", &escaped_member_tag)
            .replace("#[alias_first]", &escaped_first)
            .replace("#[topic]", &escaped_topic)
            .replace("#[[name]]", &escaped_name)
            .replace("#[name]", &escaped_name)
            .replace("#[alias]", &escaped_alias)
            .replace("#[br]", "\n")
            .replace("<i></i>", "")
            .trim()
            .to_string()
    };
    let details_json = msg
        .details
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    // Fall back to parsing `<refermsg>` XML from `msg.source` for migrated `v6` `quote` rows
    // whose `details` column is `NULL` (`v6:messages.ts:333-345`).
    let parsed_source_quote = if details_json
        .as_ref()
        .and_then(|v| v.get("replyTo"))
        .is_none()
        && msg.msg_type.as_deref() == Some("quote")
    {
        extract_source_xml(msg.source.as_deref())
            .and_then(|xml| bridge_core::parse_quote(&xml))
    } else {
        None
    };
    let reply_remote_id = details_json
        .as_ref()
        .and_then(|v| {
            v.pointer("/replyTo/remoteId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            parsed_source_quote
                .as_ref()
                .map(|q| q.refer_svrid.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    let reply_to_tg_msg_id = if let Some(remote_reply) = reply_remote_id.as_deref()
        && let Ok(Some(link)) = state.store.find_link_by_wx_msg_id(remote_reply).await
        && link.tg_chat_id == binding.tg_chat_id
        && link.tg_topic_id == binding.tg_topic_id
        && link.tg_message_id > 0
    {
        Some(link.tg_message_id)
    } else {
        None
    };
    // When quoting an older/unsynced message that has no Telegram message link in this chat/topic,
    // prepend the fallback quote blockquote (`v6:messages.ts:334-345`).
    let fallback_quote_html = if reply_to_tg_msg_id.is_none() {
        let fallback_quote = details_json
            .as_ref()
            .and_then(|v| v.get("replyTo"))
            .map(|rt| {
                let q_name = rt
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(if en { "Quoted Message" } else { "引用消息" })
                    .to_string();
                let q_preview = rt
                    .get("preview")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                (q_name, q_preview)
            })
            .or_else(|| {
                parsed_source_quote.as_ref().map(|q| {
                    let q_name = if q.refer_displayname.trim().is_empty() {
                        if en { "Quoted Message" } else { "引用消息" }.to_string()
                    } else {
                        q.refer_displayname.trim().to_string()
                    };
                    let q_preview = if q.refer_type == 1 {
                        q.refer_content.trim().to_string()
                    } else if en {
                        "[Quoted Message]".to_string()
                    } else {
                        "[引用消息]".to_string()
                    };
                    (q_name, q_preview)
                })
            });
        fallback_quote
            .filter(|(_, q_preview)| !q_preview.is_empty())
            .map(|(q_name, q_preview)| {
                bridge_core::format_quote_html(&q_name, &bridge_core::escape_html(&q_preview))
            })
    } else {
        None
    };
    let body_with_quote = if let Some(q_block) = fallback_quote_html.as_deref() {
        format!("{q_block}\n{escaped_body}")
    } else {
        escaped_body.clone()
    };
    let rendered_html = if identity.is_empty() {
        body_with_quote.clone()
    } else {
        display_tpl
            .replace("#[identity]", &identity)
            .replace("#[br]", "\n")
            .replace("#[body]", &body_with_quote)
            .replace("#[wechat_name]", &escaped_best)
            .replace("#[member_name]", &escaped_member)
            .replace("#[topic]", &escaped_topic)
    };
    let html = if rendered_html.trim().is_empty() {
        body_with_quote.clone()
    } else {
        rendered_html
    };
    // For received WeChat file messages without a local cached attachment (`MsgType 49 / AppType 6`),
    // emit the lightweight clickable `wfd:row:{id}` download card (`v6:WechatFileNotice.ts`)
    // instead of eagerly downloading (which fails on >45 MiB files).
    let is_wechat_file_notice = msg.msg_type.as_deref() == Some("file")
        && msg.attachment_id.is_none()
        && msg.direction != "outgoing"
        && extract_source_xml(msg.source.as_deref()).is_some();
    let mut resolved_att = msg.attachment_id.clone();
    if resolved_att.is_none()
        && !is_wechat_file_notice
        && matches!(
            msg.msg_type.as_deref(),
            Some("image" | "voice" | "video" | "file" | "audio" | "sticker" | "emoji")
        )
        && let Some((fetched, _, _)) = try_download_inbox_media_on_demand(state, &msg).await
    {
        resolved_att = Some(fetched);
    }
    use bridge_core::TelegramDeliveryPayload as Payload;
    let mut spooled_path: Option<PathBuf> = None;
    let payload = if let Some(att) = resolved_att.as_deref() {
        use base64::Engine;
        let Some(path) = resolve_media_file(att) else {
            return error(StatusCode::NOT_FOUND, "mediaMissing");
        };
        if tokio::fs::metadata(&path)
            .await
            .is_ok_and(|m| m.len() > 45 * 1024 * 1024)
        {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "syncMediaTooLarge");
        }
        let bytes = match tokio::fs::read(path).await {
            Ok(data) => data,
            Err(e) => return internal_err(e.into()),
        };
        let is_voice = matches!(msg.msg_type.as_deref(), Some("voice"));
        let (data_b64, spool_id) = if !is_voice && bytes.len() > 1024 * 1024 {
            let sid = uuid::Uuid::new_v4().to_string();
            let sp = PathBuf::from(
                std::env::var_os("STORAGE_DIR").unwrap_or_else(|| "storage".into()),
            )
            .join("transfer")
            .join(&sid);
            if let Some(parent) = sp.parent()
                && tokio::fs::create_dir_all(parent).await.is_ok()
                && tokio::fs::write(&sp, &bytes).await.is_ok()
            {
                spooled_path = Some(sp);
                (String::new(), Some(sid))
            } else {
                (
                    base64::engine::general_purpose::STANDARD.encode(&bytes),
                    None,
                )
            }
        } else {
            (
                base64::engine::general_purpose::STANDARD.encode(&bytes),
                None,
            )
        };
        let file_name = read_media_meta(state, att)
            .await
            .and_then(|v| v["name"].as_str().map(str::to_string))
            .unwrap_or_else(|| att.to_owned());
        let caption_html = build_media_caption_html(
            &msg.body,
            msg.msg_type.as_deref(),
            Some(&file_name),
            fallback_quote_html.as_deref(),
            &identity,
            &display_tpl,
            &escaped_best,
            &escaped_member,
            &escaped_topic,
        );
        match msg.msg_type.as_deref() {
            Some("image") => Payload::Photo {
                caption_html,
                file_name,
                data_b64,
                spool_id,
                buttons: Vec::new(),
            },
            Some("emoji" | "sticker") => {
                if bytes.starts_with(b"GIF8") || file_name.to_ascii_lowercase().ends_with(".gif") {
                    Payload::Animation {
                        caption_html,
                        file_name,
                        data_b64,
                        spool_id,
                    }
                } else {
                    Payload::Photo {
                        caption_html,
                        file_name,
                        data_b64,
                        spool_id,
                        buttons: Vec::new(),
                    }
                }
            }
            Some("video") => Payload::Video {
                caption_html,
                file_name,
                data_b64,
                spool_id,
                duration_sec: None,
                width: None,
                height: None,
                thumb_b64: None,
                cover_b64: None,
            },
            Some("voice") => Payload::Voice {
                caption_html,
                file_name,
                data_b64,
                duration_sec: None,
                buttons: Vec::new(),
                auto_transcript_talker: None,
                auto_transcript_inbox_id: None,
            },
            _ => Payload::Document {
                caption_html,
                file_name,
                data_b64,
                spool_id,
                buttons: Vec::new(),
                auto_download_wfd_token: None,
            },
        }
    } else if is_wechat_file_notice {
        let app = extract_source_xml(msg.source.as_deref())
            .and_then(|xml| bridge_core::parse_app_msg(&xml));
        let title = app
            .as_ref()
            .map(|a| a.title.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                details_json
                    .as_ref()
                    .and_then(|v| v.get("title").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| (!msg.body.trim().is_empty()).then_some(msg.body.trim()))
            .unwrap_or(if en { "Untitled file" } else { "未命名文件" });
        let total_len = app
            .as_ref()
            .map(|a| a.total_len)
            .filter(|&n| n > 0)
            .or_else(|| {
                details_json
                    .as_ref()
                    .and_then(|v| v.get("size").and_then(Value::as_u64))
            })
            .unwrap_or(0);
        let size_str = if total_len < 1024 {
            format!("{total_len} B")
        } else if total_len < 1024 * 1024 {
            format!("{:.1} KB", total_len as f64 / 1024.0)
        } else if total_len < 1024 * 1024 * 1024 {
            format!("{:.1} MB", total_len as f64 / (1024.0 * 1024.0))
        } else {
            format!("{:.2} GB", total_len as f64 / (1024.0 * 1024.0 * 1024.0))
        };
        let size_label = if en { "Size: " } else { "大小：" };
        let card_body = format!(
            "📄 <b>{}</b>\n{size_label}<code>{}</code>",
            bridge_core::escape_html(title),
            bridge_core::escape_html(&size_str)
        );
        let file_html = if identity.is_empty() {
            card_body
        } else {
            format!("{identity}\n{card_body}")
        };
        Payload::Document {
            caption_html: Some(file_html),
            file_name: title.to_string(),
            data_b64: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b" "),
            spool_id: None,
            buttons: vec![vec![bridge_core::OutboxButton {
                text: if en {
                    "📥 Download File"
                } else {
                    "📥 下载文件"
                }
                .into(),
                callback_data: Some(format!("wfd:row:{id}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]],
            auto_download_wfd_token: None,
        }
    } else if matches!(
        msg.msg_type.as_deref(),
        Some("image" | "voice" | "video" | "file" | "audio" | "sticker" | "emoji")
    ) {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    } else if msg.msg_type.as_deref() == Some("location")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(loc) = bridge_core::parse_location_xml(&xml)
    {
        Payload::Venue {
            latitude: loc.wgs84_lat,
            longitude: loc.wgs84_lon,
            title: if loc.poi_name.is_empty() {
                if en { "Location" } else { "位置" }.into()
            } else {
                loc.poi_name
            },
            address: loc.label,
            buttons: Vec::new(),
        }
    } else if msg.msg_type.as_deref() == Some("chat_histroy")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(app) = bridge_core::parse_app_msg(&xml)
        && !app.record_item.trim().is_empty()
    {
        let rec = bridge_core::parse_chat_record_top_level(&app.record_item);
        let compat_html = bridge_core::render_record_compat_html_with_forwarder(&rec, &identity);
        let mut buttons: Vec<Vec<bridge_core::OutboxButton>> = Vec::new();
        let mut att_totals: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for att in rec.attachments.iter().take(20) {
            *att_totals.entry(att.kind.as_str()).or_insert(0) += 1;
        }
        let mut att_seen: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (idx, att) in rec.attachments.iter().take(20).enumerate() {
            let seq = {
                let c = att_seen.entry(att.kind.as_str()).or_insert(0);
                *c += 1;
                *c
            };
            let many = att_totals.get(att.kind.as_str()).copied().unwrap_or(0) > 1;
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
                    let short: String = att.file_name.trim().chars().take(24).collect();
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
            buttons.push(vec![bridge_core::OutboxButton {
                text: label,
                callback_data: Some(format!("record:{id}:{idx}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]);
        }
        for (idx, nr) in rec.nested_records.iter().take(6).enumerate() {
            let short: String = nr.title.chars().take(22).collect();
            buttons.push(vec![bridge_core::OutboxButton {
                text: if en {
                    format!("📂 Expand Chat History · {short}")
                } else {
                    format!("📂 展开聊天记录 · {short}")
                },
                callback_data: Some(format!("chrn:row:{id}:{idx}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]);
        }
        if let Some(rich_html) = bridge_core::try_render_record_rich_html(
            &rec,
            &std::collections::HashSet::new(),
            if identity.is_empty() {
                None
            } else {
                Some(identity.as_str())
            },
        ) {
            Payload::RichRecord {
                buttons: buttons.clone(),
                fallback_buttons: buttons,
                rich_html,
                compat_html,
                inline_photos: Vec::new(),
            }
        } else {
            Payload::HtmlText {
                html: compat_html,
                buttons,
                enable_link_preview: false,
                raw_wechat_content: true,
            }
        }
    } else if matches!(msg.msg_type.as_deref(), Some("link" | "official_account"))
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
    {
        let articles = bridge_core::parse_official_articles_xml(&xml);
        let rich_body = if !articles.is_empty() {
            articles
                .iter()
                .map(|a| {
                    let t = bridge_core::escape_html(&a.title);
                    let u = bridge_core::escape_html(&a.url);
                    let mut line = if !a.url.is_empty() {
                        format!("<a href=\"{u}\"><b>{t}</b></a>")
                    } else {
                        format!("<b>{t}</b>")
                    };
                    if !a.digest.trim().is_empty() {
                        line.push('\n');
                        line.push_str(&format!(
                            "<blockquote>{}</blockquote>",
                            bridge_core::escape_html(a.digest.trim())
                        ));
                    }
                    line
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        } else if let Some(app) = bridge_core::parse_app_msg(&xml) {
            let mut out = if !app.url.trim().is_empty() {
                format!(
                    "<a href=\"{}\"><b>{}</b></a>",
                    bridge_core::escape_html(app.url.trim()),
                    bridge_core::escape_html(if app.title.is_empty() {
                        &body_text
                    } else {
                        &app.title
                    })
                )
            } else {
                format!("<b>{}</b>", bridge_core::escape_html(&app.title))
            };
            if !app.des.trim().is_empty() {
                out.push_str(&format!(
                    "\n<blockquote>{}</blockquote>",
                    bridge_core::escape_html(app.des.trim())
                ));
            }
            out
        } else {
            escaped_body.clone()
        };
        let final_html = if identity.is_empty() {
            rich_body
        } else {
            format!("{identity}\n{rich_body}")
        };
        Payload::HtmlText {
            html: final_html,
            buttons: Vec::new(),
            enable_link_preview: true,
            raw_wechat_content: true,
        }
    } else if matches!(msg.msg_type.as_deref(), Some("miniapp" | "mini_app"))
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
    {
        let mp = bridge_core::parse_mini_program_xml(&xml);
        let card = bridge_core::render_mini_program_html(&mp);
        let final_html = if identity.is_empty() {
            card
        } else {
            format!("{identity}\n{card}")
        };
        Payload::HtmlText {
            html: final_html,
            buttons: Vec::new(),
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    } else if msg.msg_type.as_deref() == Some("contact")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(card) = bridge_core::parse_friend_card_xml(&xml)
    {
        let card_html = if en {
            format!(
                "Recommended a contact <b>{}</b>",
                bridge_core::escape_html(&card.nickname)
            )
        } else {
            format!(
                "推荐给你一位联系人 <b>{}</b>",
                bridge_core::escape_html(&card.nickname)
            )
        };
        let final_html = if identity.is_empty() {
            card_html
        } else {
            format!("{identity}\n{card_html}")
        };
        let buttons = if !card.username.is_empty() && !card.antispam_ticket.is_empty() {
            vec![vec![bridge_core::OutboxButton {
                text: if en {
                    "➕ Add Contact"
                } else {
                    "➕ 添加好友"
                }
                .into(),
                callback_data: Some(format!("af:row:{id}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]]
        } else {
            Vec::new()
        };
        Payload::HtmlText {
            html: final_html,
            buttons,
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    } else if msg.msg_type.as_deref() == Some("red_packet")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(rp) = bridge_core::parse_red_packet_xml(&xml)
    {
        let wishing = if rp.wishing.trim().is_empty() {
            if en {
                "Best Wishes"
            } else {
                "恭喜发财，大吉大利"
            }
        } else {
            rp.wishing.trim()
        };
        let rp_html = if en {
            format!(
                "🧧 <b>WeChat Red Packet</b>\n{}",
                bridge_core::escape_html(wishing)
            )
        } else {
            format!("🧧 <b>微信红包</b>\n{}", bridge_core::escape_html(wishing))
        };
        let final_html = if identity.is_empty() {
            rp_html
        } else {
            format!("{identity}\n{rp_html}")
        };
        let active_wx = state
            .store
            .get_session()
            .await
            .ok()
            .flatten()
            .map(|s| s.wxid)
            .unwrap_or_default();
        let can_claim = rp.is_claimable()
            && !active_wx.is_empty()
            && red_packet_owned_by_account(msg.source.as_deref(), &active_wx)
            && (msg.direction != "outgoing" || is_room_wx);
        let buttons = if can_claim {
            vec![vec![bridge_core::OutboxButton {
                text: if en {
                    "🧧 Open Red Packet"
                } else {
                    "🧧 拆红包"
                }
                .into(),
                callback_data: Some(format!("rp:row:{id}")),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]]
        } else {
            Vec::new()
        };
        Payload::HtmlText {
            html: final_html,
            buttons,
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    } else {
        Payload::HtmlText {
            html,
            buttons: Vec::new(),
            enable_link_preview: false,
            raw_wechat_content: true,
        }
    };
    let resets_streak = matches!(
        msg.msg_type.as_deref(),
        Some("sticker" | "location" | "contact_card")
    );
    let self_fallback = group_tpl.trim().is_empty()
        && !is_room_wx
        && !is_official_wx
        && msg.direction == "outgoing"
        && !resets_streak;
    let switch_prefix = if group_tpl.trim().is_empty()
        && !is_room_wx
        && !is_official_wx
        && msg.direction != "outgoing"
        && !resets_streak
        && !escaped_best.is_empty()
    {
        format!(
            "<a href=\"{}\">{escaped_best}</a>",
            bridge_core::SENDER_LINK_URL
        )
    } else {
        String::new()
    };
    let streak_collapsible = !identity.is_empty()
        && !resets_streak
        && !matches!(
            msg.msg_type.as_deref(),
            Some("file" | "chat_histroy" | "location" | "sticker")
        );
    let streak_sender_id = if !sender_id.is_empty() {
        sender_id.to_string()
    } else if msg.direction == "outgoing" {
        "self".to_string()
    } else {
        msg.wxid.clone()
    };
    let envelope = bridge_core::OutboxPayloadEnvelope {
        payload,
        streak: Some(bridge_core::DeliveryStreakMeta {
            sender_id: streak_sender_id,
            prefix: identity.clone(),
            collapsible: streak_collapsible,
            resets: resets_streak,
            has_header: !identity.is_empty() && !resets_streak,
            self_fallback,
            switch_prefix,
        }),
    };
    let payload_json = match serde_json::to_string(&envelope) {
        Ok(s) => s,
        Err(e) => {
            if let Some(sp) = spooled_path {
                let _ = tokio::fs::remove_file(sp).await;
            }
            return internal_err(e.into());
        }
    };
    let outbox = bridge_storage::NewOutboxItem {
        dedup_key: format!(
            "wx2tg:{}:{}",
            binding.tg_chat_id,
            msg.remote_id.as_deref().unwrap_or_default()
        ),
        wx_msg_id: msg
            .remote_id
            .clone()
            .unwrap_or_else(|| format!("webui_{}", msg.id)),
        wx_conversation_id: msg.wxid.clone(),
        tg_chat_id: binding.tg_chat_id,
        tg_topic_id: binding.tg_topic_id,
        reply_to_tg_msg_id,
        payload_json,
    };
    match state.store.enqueue_manual_outbox(&outbox, confirm).await {
        Ok(Some(_)) => Json(json!({"id":id,"telegramStatus":"syncing"})).into_response(),
        Ok(None) => {
            if let Some(sp) = spooled_path {
                let _ = tokio::fs::remove_file(sp).await;
            }
            error(StatusCode::CONFLICT, "telegramQueued")
        }
        Err(e) => {
            if let Some(sp) = spooled_path {
                let _ = tokio::fs::remove_file(sp).await;
            }
            internal_err(e)
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct SendLocationBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    latitude: f64,
    longitude: f64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    address: String,
}

pub(super) async fn handle_message_location(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<SendLocationBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let target = body.wx_id.trim();
    if target.is_empty()
        || !body.latitude.is_finite()
        || !body.longitude.is_finite()
        || !(-90.0..=90.0).contains(&body.latitude)
        || !(-180.0..=180.0).contains(&body.longitude)
    {
        return error(StatusCode::BAD_REQUEST, "invalidLocation");
    }
    let title = body.title.trim();
    let address = body.address.trim();
    let effective_title = if title.is_empty() {
        format!("{:.6}, {:.6}", body.latitude, body.longitude)
    } else {
        title.chars().take(120).collect::<String>()
    };
    let effective_address = if address.is_empty() {
        effective_title.clone()
    } else {
        address.chars().take(200).collect::<String>()
    };
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .share_location(
            &session.wxid,
            target,
            body.latitude,
            body.longitude,
            &effective_title,
            &effective_address,
        )
        .await
    {
        Ok(receipt) => {
            let ts_sec = Utc::now().timestamp();
            let en = request_is_en(
                &headers,
                if bridge_core::is_default_language_en() {
                    "en-US"
                } else {
                    "zh-CN"
                },
            );
            let self_name = state
                .store
                .get_contact(&session.wxid)
                .await
                .ok()
                .flatten()
                .map(|c| c.display_name().to_string())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| if en { "Me" } else { "我" }.to_string());
            let loc_body = if effective_address != effective_title {
                if en {
                    format!("📍 {effective_title} ({effective_address})")
                } else {
                    format!("📍 {effective_title}（{effective_address}）")
                }
            } else {
                format!("📍 {effective_title}")
            };
            let details = json!({
                "title": effective_title,
                "address": effective_address,
                "latitude": body.latitude,
                "longitude": body.longitude,
            });
            let mut msg = InboxMessage {
                id: 0,
                request_id: None,
                wxid: target.to_string(),
                remote_id: (!receipt.new_msg_id.is_empty()).then_some(receipt.new_msg_id),
                sender_id: Some(session.wxid.clone()),
                sender_name: Some(self_name),
                body: loc_body,
                direction: "outgoing".into(),
                msg_type: Some("location".into()),
                status: "submitted".into(),
                timestamp: ts_sec,
                attachment_id: None,
                telegram_status: Some("excluded".into()),
                source: None,
                details: Some(details.to_string()),
                body_format: None,
                hidden: 0,
                revoke_status: None,
                revoke_telegram_status: None,
                revoked_at: None,
            };
            if let Ok(id) = state.store.insert_inbox_message(&msg).await {
                msg.id = id;
                state.publish_event(WebUiEvent::Message {
                    message: Box::new(msg.clone()),
                });
                return Json(json!({ "ok": true, "message": inbox_to_chat_message(msg) }))
                    .into_response();
            }
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

fn localized_msg_type_label(msg_type: Option<&str>) -> &'static str {
    localized_msg_type_label_lang(msg_type, bridge_core::is_default_language_en())
}

fn localized_msg_type_label_lang(msg_type: Option<&str>, en: bool) -> &'static str {
    match msg_type
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "image" => if en { "Image" } else { "图片" },
        "video" => if en { "Video" } else { "视频" },
        "voice" => if en { "Voice" } else { "语音" },
        "audio" => if en { "Audio" } else { "音频" },
        "emoji" | "sticker" => if en { "Sticker" } else { "表情" },
        "file" => if en { "File" } else { "文件" },
        "link" | "official_account" | "article" => if en { "Link" } else { "链接" },
        "miniapp" | "mini_app" => if en { "Mini Program" } else { "小程序" },
        "quote" => if en { "Quoted Message" } else { "引用消息" },
        "chat_histroy" | "chat_history" => if en { "Chat History" } else { "聊天记录" },
        "contact" => if en { "Contact Card" } else { "名片" },
        "location" => if en { "Location" } else { "位置" },
        "red_packet" => if en { "Red Packet" } else { "红包" },
        "transfer" => if en { "Transfer" } else { "转账" },
        "video_channel" | "video_account" => if en { "Channels" } else { "视频号" },
        "solitaire" => if en { "Group Note" } else { "接龙" },
        _ => if en { "Message" } else { "消息" },
    }
}

fn is_media_placeholder_body(body: &str, msg_type: Option<&str>, file_name: Option<&str>) -> bool {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "[image]"
            | "[图片]"
            | "[video]"
            | "[视频]"
            | "[voice]"
            | "[voice message]"
            | "[语音]"
            | "[语音消息]"
            | "[audio]"
            | "[音频]"
            | "[emoji]"
            | "[sticker]"
            | "[animated sticker]"
            | "[表情]"
            | "[动画表情]"
            | "[file]"
            | "[文件]"
            | "[message]"
            | "[消息]"
    ) {
        return true;
    }
    if let Some(t) = msg_type.map(str::trim).filter(|s| !s.is_empty())
        && lower == format!("[{}]", t.to_ascii_lowercase())
    {
        return true;
    }
    if matches!(
        msg_type
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "file" | "audio"
    ) && let Some(name) = file_name.map(str::trim).filter(|s| !s.is_empty())
        && trimmed == name
    {
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn build_media_caption_html(
    raw_body: &str,
    msg_type: Option<&str>,
    file_name: Option<&str>,
    fallback_quote_html: Option<&str>,
    identity: &str,
    display_tpl: &str,
    escaped_best: &str,
    escaped_member: &str,
    escaped_topic: &str,
) -> Option<String> {
    let clean_body = if is_media_placeholder_body(raw_body, msg_type, file_name) {
        String::new()
    } else {
        bridge_core::escape_html(raw_body.trim())
    };
    let media_body_html = match (
        fallback_quote_html.map(str::trim).filter(|s| !s.is_empty()),
        clean_body.is_empty(),
    ) {
        (Some(q), false) => format!("{q}\n{clean_body}"),
        (Some(q), true) => q.to_string(),
        (None, false) => clean_body,
        (None, true) => String::new(),
    };
    let id_trimmed = identity.trim();
    if media_body_html.is_empty() {
        (!id_trimmed.is_empty()).then(|| id_trimmed.to_string())
    } else if id_trimmed.is_empty() {
        Some(media_body_html)
    } else {
        let effective_tpl = if display_tpl.trim().is_empty() || !display_tpl.contains("#[body]") {
            "#[identity]#[br]#[body]"
        } else {
            display_tpl
        };
        let caption = effective_tpl
            .replace("#[identity]", id_trimmed)
            .replace("#[br]", "\n")
            .replace("#[body]", &media_body_html)
            .replace("#[wechat_name]", escaped_best)
            .replace("#[member_name]", escaped_member)
            .replace("#[topic]", escaped_topic);
        Some(if caption.trim().is_empty() {
            media_body_html
        } else {
            caption
        })
    }
}

#[cfg(test)]
mod media_caption_tests {
    use super::{build_media_caption_html, localized_msg_type_label};

    #[test]
    fn empty_and_placeholder_media_bodies_omit_bracket_tags_in_tg_caption() {
        let id = "<a href=\"https://wx.invalid\">Alice</a>";
        let tpl = "#[identity]#[br]#[body]";
        for (body, kind, fname) in [
            ("", Some("image"), Some("pic.png")),
            ("[image]", Some("image"), Some("pic.png")),
            ("[图片]", Some("image"), Some("pic.png")),
            ("", Some("video"), Some("clip.mp4")),
            ("[video]", Some("video"), Some("clip.mp4")),
            ("", Some("voice"), Some("voice.ogg")),
            ("[emoji]", Some("emoji"), Some("meme.gif")),
            ("report.pdf", Some("file"), Some("report.pdf")),
        ] {
            assert_eq!(
                build_media_caption_html(body, kind, fname, None, id, tpl, "Alice", "Alice", ""),
                Some(id.to_string()),
                "body={body:?} kind={kind:?}"
            );
            assert_eq!(
                build_media_caption_html(body, kind, fname, None, "", tpl, "Alice", "Alice", ""),
                None,
                "empty identity body={body:?} kind={kind:?}"
            );
        }
    }

    #[test]
    fn real_media_caption_and_quote_are_preserved() {
        let id = "<a href=\"https://wx.invalid\">Alice</a>";
        let tpl = "#[identity]#[br]#[body]";
        assert_eq!(
            build_media_caption_html(
                "看下这张图",
                Some("image"),
                Some("pic.png"),
                None,
                id,
                tpl,
                "Alice",
                "Alice",
                ""
            ),
            Some(format!("{id}\n看下这张图"))
        );
        assert_eq!(
            build_media_caption_html(
                "",
                Some("image"),
                Some("pic.png"),
                Some("<blockquote>Bob\n你好</blockquote>"),
                id,
                tpl,
                "Alice",
                "Alice",
                ""
            ),
            Some(format!("{id}\n<blockquote>Bob\n你好</blockquote>"))
        );
        assert_eq!(localized_msg_type_label(Some("image")), "图片");
        assert_eq!(localized_msg_type_label(Some("video")), "视频");
        assert_eq!(localized_msg_type_label(Some("emoji")), "表情");
        assert_eq!(localized_msg_type_label(None), "消息");
    }
}

