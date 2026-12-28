use super::*;

pub(super) fn map_group_or_friend_err(e: anyhow::Error) -> Response {
    let msg = e.to_string();
    let lower = msg.to_ascii_lowercase();
    if msg.contains("endpointUnsupported") || lower.contains("404") || lower.contains("405") {
        return error(StatusCode::NOT_IMPLEMENTED, "endpointUnsupported");
    }
    if msg.contains("仅群主或群管理员") || msg.contains("管理员") {
        return error(StatusCode::FORBIDDEN, "notRoomAdmin");
    }
    if msg.contains("最多允许") && msg.contains("字符") {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    if msg.contains("超过 40") || msg.contains("最多邀请") {
        return error(StatusCode::BAD_REQUEST, "tooManyMembers");
    }
    if msg.contains("需选择") && msg.contains("位好友") {
        return error(StatusCode::BAD_REQUEST, "tooFewMembers");
    }
    if msg.contains("至少") {
        return error(StatusCode::BAD_REQUEST, "tooFewMembers");
    }
    if msg.contains("群名必须") || msg.contains("1 至 64") {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    if msg.contains("不支持的群聊") || msg.contains("不支持该群类型") {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    if msg.contains("不支持的联系人 ID") || msg.contains("成员") {
        return error(StatusCode::BAD_REQUEST, "invalidMember");
    }
    tracing::warn!(%e, "WeChat group/friend management failed");
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({ "error": "manageFailed", "detail": msg })),
    )
        .into_response()
}

pub(super) fn is_system_wxid(wxid: &str) -> bool {
    matches!(
        wxid,
        "filehelper"
            | "weixin"
            | "fmessage"
            | "medianote"
            | "floatbottle"
            | "qmessage"
            | "qqmail"
            | "newsapp"
            | "mphelper"
            | "session"
    )
}

pub(super) async fn handle_group_info(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<WxidQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let self_wxid = session.wxid;
    let mut room = state.store.get_room(&q.wx_id).await.ok().flatten();
    let mut members = state
        .store
        .list_room_members(&q.wx_id)
        .await
        .unwrap_or_default();
    let mut meta = wechat_pad::ChatRoomMeta::default();
    if !self_wxid.is_empty() && q.wx_id.ends_with("@chatroom") {
        if let Ok(fetched_meta) = state.wx.get_chatroom_meta(&self_wxid, &q.wx_id).await {
            if !fetched_meta.avatar_url.is_empty() {
                state
                    .cache_avatar_url(q.wx_id.clone(), fetched_meta.avatar_url.clone())
                    .await;
            }
            meta = fetched_meta;
        }
        if room.is_none()
            && let Ok((_, fetched_rooms)) = state
                .wx
                .get_contact_details(&self_wxid, std::slice::from_ref(&q.wx_id))
                .await
            && let Some(r) = fetched_rooms.into_iter().next()
        {
            if !r.avatar_url.is_empty() {
                state
                    .cache_avatar_url(q.wx_id.clone(), r.avatar_url.clone())
                    .await;
            }
            let _ = state.store.upsert_room(&r).await;
            room = Some(r);
        }
        if members.is_empty()
            && let Ok((fetched, avatars)) = state
                .wx
                .get_chatroom_members_with_avatars(&self_wxid, &q.wx_id)
                .await
            && !fetched.is_empty()
        {
            if !avatars.is_empty() {
                state.cache_avatar_urls(avatars).await;
            }
            let _ = state.store.upsert_room_members(&fetched).await;
            members = fetched;
        }
    }
    let fallback_name = if room.is_none() && meta.name.is_empty() {
        state
            .store
            .get_binding_by_wxid(&q.wx_id)
            .await
            .ok()
            .flatten()
            .map(|b| b.title)
            .filter(|n| !n.trim().is_empty())
    } else {
        None
    };
    let name = if !meta.name.is_empty() {
        meta.name.clone()
    } else {
        room.as_ref()
            .map(|r| r.display_name().to_string())
            .or(fallback_name)
            .unwrap_or_else(|| q.wx_id.clone())
    };
    let is_owner = !self_wxid.is_empty() && meta.owner_wxid == self_wxid;
    let member_count = if meta.member_count > 0 {
        meta.member_count
    } else {
        members.len()
    };
    Json(json!({
        "roomWxId": q.wx_id,
        "selfWxId": self_wxid,
        "name": name,
        "ownerWxId": meta.owner_wxid,
        "isOwner": is_owner,
        "isAdmin": is_owner || meta.is_admin,
        "memberCount": member_count,
        "announcement": meta.announcement,
        "announcementEditor": meta.announcement_editor,
        "announcementPublishTime": meta.announcement_publish_time,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct MembersQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    pub(super) wx_id: String,
    pub(super) q: Option<String>,
    pub(super) offset: Option<usize>,
    pub(super) refresh: Option<bool>,
    pub(super) token: Option<String>,
}

pub(super) async fn handle_group_members(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<MembersQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    if !q.wx_id.ends_with("@chatroom")
        || q.wx_id.len() > 256
        || q.offset.is_some_and(|v| v > 10000)
        || q.q.as_deref().is_some_and(|v| v.chars().count() > 100)
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let offset = q.offset.unwrap_or(0);
    let mut members = if q.refresh.unwrap_or(false) {
        Vec::new()
    } else {
        state
            .store
            .list_room_members(&q.wx_id)
            .await
            .unwrap_or_default()
    };
    if members.is_empty()
        && q.wx_id.ends_with("@chatroom")
        && let Ok(Some(session)) = state.store.get_session().await
        && let Ok((fetched, avatars)) = state
            .wx
            .get_chatroom_members_with_avatars(&session.wxid, &q.wx_id)
            .await
        && !fetched.is_empty()
    {
        if !avatars.is_empty() {
            state.cache_avatar_urls(avatars).await;
        }
        let _ = state.store.upsert_room_members(&fetched).await;
        members = fetched;
    }
    let remark_map: HashMap<String, (String, bool)> = state
        .store
        .list_contacts(None, 10000)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            (
                c.wxid,
                (
                    clean_name(Some(&c.remark)).unwrap_or_default(),
                    !c.avatar_url.trim().is_empty(),
                ),
            )
        })
        .collect();
    let cached_avatars = state.avatar_urls.read().await;
    if let Some(kw) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let lower = kw.to_ascii_lowercase();
        members.retain(|m| {
            let remark = remark_map
                .get(&m.wxid)
                .map(|(r, _)| r.as_str())
                .unwrap_or("");
            m.best_name().to_ascii_lowercase().contains(&lower)
                || remark.to_ascii_lowercase().contains(&lower)
                || m.wxid.to_ascii_lowercase().contains(&lower)
        });
    }
    let total = members.len();
    let page: Vec<Value> = members
        .into_iter()
        .skip(offset)
        .take(100)
        .map(|m| {
            let nick = clean_name(Some(&m.nickname)).unwrap_or_default();
            let disp = clean_name(Some(&m.display_name)).unwrap_or_default();
            let remark = remark_map
                .get(&m.wxid)
                .map(|(r, _)| r.as_str())
                .unwrap_or("");
            let name = if !remark.is_empty() {
                remark.to_string()
            } else if !disp.is_empty() {
                disp.clone()
            } else if !nick.is_empty() {
                nick.clone()
            } else {
                m.wxid.clone()
            };
            let has_avatar = cached_avatars.contains_key(&m.wxid)
                || remark_map.get(&m.wxid).is_some_and(|(_, has)| *has);
            json!({
                "wxId": m.wxid,
                "name": name,
                "nickname": nick,
                "displayName": disp,
                "hasAvatar": has_avatar,
            })
        })
        .collect();
    Json(json!({
        "wxId": q.wx_id,
        "members": page,
        "hasMore": offset.saturating_add(page.len()) < total,
        "offset": offset.saturating_add(page.len()),
        "total": total,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct GroupEditBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(alias = "name")]
    value: String,
}

pub(super) async fn handle_group_name(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupEditBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.wx_id.ends_with("@chatroom") || body.wx_id.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    let trimmed = body.value.trim();
    if trimmed.is_empty() {
        return error(StatusCode::BAD_REQUEST, "emptyName");
    }
    if trimmed.chars().count() > 64 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let cached_owner = state
        .store
        .get_kv(&format!("room-owner:{}", body.wx_id))
        .await
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    match state
        .wx
        .set_chatroom_name_with_fallback(
            &session.wxid,
            &body.wx_id,
            trimmed,
            cached_owner.as_deref(),
        )
        .await
    {
        Ok(()) => {
            if let Ok(Some(mut room)) = state.store.get_room(&body.wx_id).await {
                room.name = trimmed.to_string();
                room.updated_at = Utc::now().timestamp();
                let _ = state.store.upsert_room(&room).await;
            }
            if let Ok(Some(mut binding)) = state.store.get_binding_by_wxid(&body.wx_id).await {
                binding.title = trimmed.to_string();
                binding.updated_at = Utc::now().timestamp();
                let _ = state.store.update_binding(&binding).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "roomWxId": body.wx_id, "name": trimmed })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

pub(super) async fn handle_group_remark(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupEditBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .set_chatroom_remarks(&session.wxid, &body.wx_id, body.value.trim())
        .await
    {
        Ok(()) => {
            if let Ok(Some(mut room)) = state.store.get_room(&body.wx_id).await {
                room.remark = body.value.trim().to_string();
                room.updated_at = Utc::now().timestamp();
                let _ = state.store.upsert_room(&room).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

pub(super) async fn handle_group_nickname(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupEditBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .set_chatroom_nickname(&session.wxid, &body.wx_id, body.value.trim())
        .await
    {
        Ok(()) => {
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct GroupCreateBody {
    #[serde(rename = "memberWxIds", default)]
    member_wx_ids: Vec<String>,
    #[serde(default)]
    name: String,
}

pub(super) async fn handle_group_create(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupCreateBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if body.name.chars().count() > 64 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    if body.member_wx_ids.len() < 2 {
        return error(StatusCode::BAD_REQUEST, "tooFewMembers");
    }
    if body.member_wx_ids.len() > 40 {
        return error(StatusCode::BAD_REQUEST, "tooManyMembers");
    }
    if body
        .member_wx_ids
        .iter()
        .any(|id| id.trim().is_empty() || id.len() > 256 || id.ends_with("@chatroom"))
    {
        return error(StatusCode::BAD_REQUEST, "invalidMember");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .create_chatroom(&session.wxid, &body.member_wx_ids)
        .await
    {
        Ok(room_id) => {
            let desired_name = body.name.trim();
            let applied_name = if !desired_name.is_empty()
                && state
                    .wx
                    .set_chatroom_name_unchecked(&session.wxid, &room_id, desired_name)
                    .await
                    .is_ok()
            {
                desired_name
            } else {
                ""
            };
            let _ = state
                .store
                .upsert_room(&bridge_core::Room {
                    chatroom_id: room_id.clone(),
                    name: applied_name.to_string(),
                    remark: String::new(),
                    avatar_url: String::new(),
                    member_count: (body.member_wx_ids.len() + 1) as i32,
                    updated_at: Utc::now().timestamp(),
                })
                .await;
            if let Ok((fetched, avatars)) = state
                .wx
                .get_chatroom_members_with_avatars(&session.wxid, &room_id)
                .await
                && !fetched.is_empty()
            {
                if !avatars.is_empty() {
                    state.cache_avatar_urls(avatars).await;
                }
                let _ = state.store.upsert_room_members(&fetched).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({
                "roomWxId": room_id,
                "name": applied_name,
                "memberWxIds": body.member_wx_ids,
            }))
            .into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct GroupInviteBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(rename = "memberWxIds", default)]
    member_wx_ids: Vec<String>,
}

pub(super) async fn handle_group_invite(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupInviteBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.wx_id.ends_with("@chatroom") || body.wx_id.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    if body.member_wx_ids.is_empty() {
        return error(StatusCode::BAD_REQUEST, "tooFewMembers");
    }
    if body.member_wx_ids.len() > 40 {
        return error(StatusCode::BAD_REQUEST, "tooManyMembers");
    }
    if body
        .member_wx_ids
        .iter()
        .any(|id| id.trim().is_empty() || id.len() > 256 || id.ends_with("@chatroom"))
    {
        return error(StatusCode::BAD_REQUEST, "invalidMember");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let live_count = state
        .wx
        .get_chatroom_meta(&session.wxid, &body.wx_id)
        .await
        .ok()
        .map(|m| m.member_count)
        .unwrap_or(0);
    let current_count = if live_count > 0 {
        live_count
    } else {
        state
            .store
            .list_room_members(&body.wx_id)
            .await
            .map(|v| v.len())
            .unwrap_or(0)
    };
    match state
        .wx
        .invite_chatroom_members(
            &session.wxid,
            &body.wx_id,
            &body.member_wx_ids,
            current_count,
        )
        .await
    {
        Ok(mode) => {
            if let Ok((fetched, avatars)) = state
                .wx
                .get_chatroom_members_with_avatars(&session.wxid, &body.wx_id)
                .await
                && !fetched.is_empty()
            {
                if !avatars.is_empty() {
                    state.cache_avatar_urls(avatars).await;
                }
                let _ = state.store.upsert_room_members(&fetched).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({
                "roomWxId": body.wx_id,
                "memberWxIds": body.member_wx_ids,
                "mode": mode,
            }))
            .into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct ConfirmWxidBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(default)]
    confirm: bool,
}

pub(super) async fn handle_group_quit(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<ConfirmWxidBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.confirm || !body.wx_id.ends_with("@chatroom") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidRequest" })),
        )
            .into_response();
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state.wx.quit_chatroom(&session.wxid, &body.wx_id).await {
        Ok(()) => {
            let _ = state.store.delete_room(&body.wx_id).await;
            let _ = state.store.delete_binding(&body.wx_id).await;
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "roomWxId": body.wx_id })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

pub(super) async fn handle_contact_delete(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<ConfirmWxidBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.confirm
        || body.wx_id.trim().is_empty()
        || body.wx_id.ends_with("@chatroom")
        || body.wx_id.ends_with("@openim")
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalidRequest" })),
        )
            .into_response();
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let is_official_contact = state
        .store
        .get_contact(&body.wx_id)
        .await
        .ok()
        .flatten()
        .and_then(|c| bridge_core::is_official_verify_flag(c.verify_flag))
        == Some(true);
    if body.wx_id == session.wxid || is_system_wxid(&body.wx_id) || is_official_contact {
        return error(StatusCode::BAD_REQUEST, "invalidFriend");
    }
    match state.wx.delete_friend(&session.wxid, &body.wx_id).await {
        Ok(()) => {
            let _ = state.store.delete_contact(&body.wx_id).await;
            let _ = state.store.delete_binding(&body.wx_id).await;
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "wxId": body.wx_id })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AddFriendFromCardBody {
    message_id: i64,
    #[serde(default)]
    greeting: String,
}

pub(super) async fn handle_contact_add_from_card(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<AddFriendFromCardBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if body.message_id <= 0 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let row = match state.store.get_inbox_message(body.message_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return error(StatusCode::NOT_FOUND, "messageNotFound"),
        Err(e) => {
            tracing::warn!(err = %e, id = body.message_id, "failed to load message for add-from-card");
            return error(StatusCode::INTERNAL_SERVER_ERROR, "storageError");
        }
    };
    let Some(raw_xml) = messages::extract_source_xml(row.source.as_deref()) else {
        return error(StatusCode::BAD_REQUEST, "invalidCard");
    };
    let Some(card) = bridge_core::parse_friend_card_xml(&raw_xml) else {
        return error(StatusCode::BAD_REQUEST, "invalidCard");
    };
    if card.username.trim().is_empty()
        || card.username == session.wxid
        || is_system_wxid(&card.username)
        || card.username.starts_with("gh_")
        || (card.cert_flag & 8) != 0
        || card.username.ends_with("@openim")
    {
        return error(StatusCode::BAD_REQUEST, "unsupportedCard");
    }
    let trimmed_greeting: String = body.greeting.trim().chars().take(120).collect();
    let greeting = if trimmed_greeting.is_empty() {
        if bridge_core::is_default_language_en() {
            "Hello".to_string()
        } else {
            "你好".to_string()
        }
    } else {
        trimmed_greeting
    };
    let scene = if card.scene > 0 { card.scene } else { 17 };
    match state
        .wx
        .send_friend_request(
            &session.wxid,
            &card.username,
            &card.antispam_ticket,
            scene,
            &greeting,
        )
        .await
    {
        Ok(()) => Json(json!({
            "ok": true,
            "wxId": card.username,
            "nickname": card.nickname,
        }))
        .into_response(),
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct GroupAnnouncementBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    announcement: String,
}

pub(super) async fn handle_group_announcement(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupAnnouncementBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    if !body.wx_id.ends_with("@chatroom") || body.wx_id.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    let raw_trimmed = body.announcement.trim();
    let normalized = if raw_trimmed == "-" || raw_trimmed.eq_ignore_ascii_case("clear") {
        ""
    } else {
        raw_trimmed
    };
    if normalized.chars().count() > 2000 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let cached_owner = state
        .store
        .get_kv(&format!("room-owner:{}", body.wx_id))
        .await
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    match state
        .wx
        .set_chatroom_announcement_with_fallback(
            &session.wxid,
            &body.wx_id,
            normalized,
            cached_owner.as_deref(),
        )
        .await
    {
        Ok(()) => Json(json!({
            "roomWxId": body.wx_id,
            "announcement": normalized,
        }))
        .into_response(),
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct GroupSolitaireBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    first: String,
    #[serde(default)]
    tail: Option<String>,
}

pub(super) async fn handle_group_solitaire(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupSolitaireBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let room_wxid = body.wx_id.trim();
    if !(room_wxid.ends_with("@chatroom") || room_wxid.ends_with("@im.chatroom")) {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    let title = body.title.trim();
    let first = body.first.trim();
    if title.is_empty() || first.is_empty() {
        return error(StatusCode::BAD_REQUEST, "invalidSolitaire");
    }
    if title.chars().count() > 200 || first.chars().count() > 500 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    let tail = body
        .tail
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(300).collect::<String>());
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .send_solitaire_create(&session.wxid, room_wxid, title, first, tail.as_deref())
        .await
    {
        wechat_pad::SolitaireOutcome::Joined {
            title: updated_title,
            new_msg_id,
        } => {
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({
                "ok": true,
                "outcome": "joined",
                "title": updated_title.unwrap_or_else(|| title.to_string()),
                "remoteId": new_msg_id,
            }))
            .into_response()
        }
        wechat_pad::SolitaireOutcome::Rejected { reason } => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "solitaireRejected", "reason": reason })),
        )
            .into_response(),
        wechat_pad::SolitaireOutcome::Unknown => Json(json!({
            "ok": true,
            "outcome": "unknown",
            "title": title,
        }))
        .into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct GroupSolitaireJoinBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(rename = "messageId", default)]
    message_id: Option<i64>,
    #[serde(rename = "remoteId", default)]
    remote_id: Option<String>,
    #[serde(default)]
    entry: String,
}

async fn resolve_self_group_nickname(
    state: &WebUiState,
    self_wxid: &str,
    room_wxid: &str,
    session_nickname: &str,
) -> String {
    if let Ok(Some(member)) = state.store.get_room_member(room_wxid, self_wxid).await {
        let name = member.best_name().trim();
        if !name.is_empty() && name != self_wxid {
            return name.to_string();
        }
    }
    let nick = session_nickname.trim();
    if !nick.is_empty() {
        return nick.to_string();
    }
    if let Ok(Some(contact)) = state.store.get_contact(self_wxid).await {
        let name = contact.display_name().trim();
        if !name.is_empty() && name != self_wxid {
            return name.to_string();
        }
    }
    String::new()
}

pub(super) async fn handle_group_solitaire_join(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<GroupSolitaireJoinBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let room_wxid = body.wx_id.trim();
    if !(room_wxid.ends_with("@chatroom") || room_wxid.ends_with("@im.chatroom")) {
        return error(StatusCode::BAD_REQUEST, "invalidRoom");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };

    let mut target_remote_id = body
        .remote_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if target_remote_id.is_none()
        && let Some(msg_id) = body.message_id
        && let Ok(Some(row)) = state.store.get_inbox_message(msg_id).await
        && let Some(rid) = row
            .remote_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        target_remote_id = Some(rid.to_string());
    }
    let Some(remote_id) = target_remote_id else {
        return error(StatusCode::BAD_REQUEST, "invalidSolitaire");
    };

    let entry_trimmed = body.entry.trim();
    if entry_trimmed.chars().count() > 500 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    let resolved_entry = if entry_trimmed.is_empty() {
        resolve_self_group_nickname(&state, &session.wxid, room_wxid, &session.nickname).await
    } else {
        entry_trimmed.to_string()
    };
    if resolved_entry.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "invalidSolitaire");
    }

    match state
        .wx
        .send_solitaire_join(&session.wxid, room_wxid, &resolved_entry, &remote_id)
        .await
    {
        wechat_pad::SolitaireOutcome::Joined {
            title: updated_title,
            new_msg_id,
        } => {
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({
                "ok": true,
                "outcome": "joined",
                "entry": resolved_entry,
                "title": updated_title,
                "remoteId": new_msg_id,
            }))
            .into_response()
        }
        wechat_pad::SolitaireOutcome::Rejected { reason } => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "solitaireRejected", "reason": reason })),
        )
            .into_response(),
        wechat_pad::SolitaireOutcome::Unknown => Json(json!({
            "ok": true,
            "outcome": "unknown",
            "entry": resolved_entry,
        }))
        .into_response(),
    }
}

