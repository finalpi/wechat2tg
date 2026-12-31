use super::*;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static CONTACTS_HYDRATE_COOLDOWN: OnceLock<std::sync::Mutex<HashMap<String, Instant>>> =
    OnceLock::new();

fn is_raw_wechat_placeholder(name: &str, wxid: &str) -> bool {
    let t = name.trim();
    t.is_empty()
        || t == wxid
        || t.ends_with("@chatroom")
        || t.ends_with("@im.chatroom")
        || t.starts_with("wxid_")
        || t.starts_with("gh_")
        || t.ends_with("@openim")
}

fn claim_contacts_to_hydrate(candidates: Vec<String>) -> Vec<String> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let map = CONTACTS_HYDRATE_COOLDOWN.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if guard.len() > 1000 {
        guard.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(600));
    }
    let mut out = Vec::new();
    for id in candidates {
        if out.len() >= 40 {
            break;
        }
        if id.trim().is_empty() || id == "app" || id == "filehelper" {
            continue;
        }
        if guard
            .get(&id)
            .is_some_and(|ts| now.duration_since(*ts) < Duration::from_secs(60))
        {
            continue;
        }
        guard.insert(id.clone(), now);
        out.push(id);
    }
    out
}

fn spawn_hydrate_missing_contacts(state: Arc<WebUiState>, ids: Vec<String>) {
    let to_fetch = claim_contacts_to_hydrate(ids);
    if to_fetch.is_empty() {
        return;
    }
    tokio::spawn(async move {
        let Ok(Some(session)) = state.store.get_session().await else {
            return;
        };
        if session.wxid.trim().is_empty() {
            return;
        }
        let mut changed = false;
        for chunk in to_fetch.chunks(20) {
            if let Ok(Ok((contacts, rooms, official_exts))) = tokio::time::timeout(
                Duration::from_secs(12),
                state
                    .wx
                    .get_contact_details_with_ext(&session.wxid, chunk),
            )
            .await
            {
                if !contacts.is_empty() && state.store.upsert_contacts_batch(&contacts).await.is_ok()
                {
                    changed = true;
                }
                if !rooms.is_empty() && state.store.upsert_rooms_batch(&rooms).await.is_ok() {
                    changed = true;
                }
                for (official_wxid, ext) in official_exts {
                    if let Some(st) = ext.service_type {
                        let _ = state
                            .store
                            .set_app_setting(
                                &format!("official-service-type:{official_wxid}"),
                                &st.to_string(),
                            )
                            .await;
                    }
                    if let Some(menu) = ext.menu_json {
                        let _ = state
                            .store
                            .set_app_setting(&format!("official-menu:{official_wxid}"), &menu)
                            .await;
                    }
                }
                // For unnamed WeChat rooms (empty name & remark), ensure members are cached so
                // WebUI can immediately render a friendly WeChat-style member-list title.
                for r in &rooms {
                    if r.name.trim().is_empty()
                        && r.remark.trim().is_empty()
                        && state
                            .store
                            .list_room_members(&r.chatroom_id)
                            .await
                            .is_ok_and(|m| m.is_empty())
                        && let Ok(Ok(members)) = tokio::time::timeout(
                            Duration::from_secs(6),
                            state
                                .wx
                                .get_chatroom_members(&session.wxid, &r.chatroom_id),
                        )
                        .await
                        && !members.is_empty()
                        && state.store.upsert_room_members(&members).await.is_ok()
                    {
                        changed = true;
                    }
                }
            }
        }
        if changed {
            state.publish_event(WebUiEvent::Contacts);
        }
    });
}

/// Exact `ContactsPage` contract for `GET /api/contacts?q=&kind=&offset=&order=`.
/// Merges `inbox` conversation summaries + `bindings` + `contacts` + `rooms` so all
/// existing `v6` conversations appear immediately with real titles & timestamps!
#[derive(Debug, Deserialize)]
pub(crate) struct V6ContactsQuery {
    pub(crate) q: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) order: Option<String>,
    pub(crate) offset: Option<usize>,
    pub(crate) limit: Option<usize>,
    pub(crate) token: Option<String>,
}

pub(crate) async fn handle_v6_contacts(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<V6ContactsQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(60).clamp(1, 300);
    let kw =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
    let kind_filter = q.kind.as_deref().unwrap_or("all");
    if offset > 10000
        || kw.as_deref().is_some_and(|v| v.chars().count() > 100)
        || !matches!(
            kind_filter,
            "all"
                | "recent"
                | "group"
                | "groups"
                | "contact"
                | "contacts"
                | "person"
                | "official"
                | "service"
                | "enterprise"
                | "unknown"
        )
        || q.order.as_deref().is_some_and(|v| v != "letter")
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }

    let mut name_map: HashMap<String, (String, String)> = HashMap::new();
    let mut verify_flag_map: HashMap<String, Option<i32>> = HashMap::new();
    let mut avatar_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut aliases_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut push_alias = |wxid: &str, candidate: &str| {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            let list = aliases_map.entry(wxid.to_string()).or_default();
            if !list.iter().any(|s| s == trimmed) {
                list.push(trimmed.to_string());
            }
        }
    };
    let (
        bindings_res,
        contacts_res,
        rooms_res,
        kv_res,
        convs_res,
        unsynced_res,
        settings_res,
    ) = tokio::join!(
        state.store.list_bindings(),
        state.store.list_contacts(None, 10000),
        state.store.list_rooms(None, 10000),
        state.store.list_kv_prefix("active-topic:"),
        state.store.list_inbox_conversations(None, 10000),
        state.store.get_unsynced_counts(),
        state.store.list_app_settings(),
    );

    let mut binding_avatars: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Ok(bindings) = bindings_res {
        for b in bindings {
            if !b.avatar_hash.trim().is_empty() {
                binding_avatars.insert(b.wxid.clone());
            }
            if !b.title.trim().is_empty() {
                push_alias(&b.wxid, &b.title);
                name_map.insert(b.wxid, (b.title.clone(), b.title));
            }
        }
    }
    if let Ok(contacts) = contacts_res {
        for c in contacts {
            verify_flag_map.insert(c.wxid.clone(), c.verify_flag);
            if !c.avatar_url.trim().is_empty() {
                avatar_set.insert(c.wxid.clone());
            }
            push_alias(&c.wxid, c.display_name());
            push_alias(&c.wxid, &c.nickname);
            push_alias(&c.wxid, &c.remark);
            push_alias(&c.wxid, &c.alias);
            name_map.insert(
                c.wxid.clone(),
                (c.display_name().to_string(), c.nickname.clone()),
            );
        }
    }
    if let Ok(rooms) = rooms_res {
        for r in rooms {
            if !r.avatar_url.trim().is_empty() {
                avatar_set.insert(r.chatroom_id.clone());
            }
            push_alias(&r.chatroom_id, r.display_name());
            push_alias(&r.chatroom_id, &r.name);
            push_alias(&r.chatroom_id, &r.remark);
            name_map.insert(
                r.chatroom_id.clone(),
                (r.display_name().to_string(), r.name.clone()),
            );
        }
    }
    let official_hints: std::collections::HashSet<String> = kv_res
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| {
            (v.trim() == "official")
                .then(|| k.strip_prefix("active-topic:").map(str::to_string))
                .flatten()
        })
        .collect();

    let mut convs = convs_res.unwrap_or_default();

    let mut cached = Vec::new();
    if kind_filter != "recent" {
        let active = convs
            .iter()
            .map(|c| &c.wxid)
            .collect::<std::collections::HashSet<_>>();
        for id in name_map.keys().filter(|wxid| !active.contains(wxid)) {
            cached.push(bridge_core::ConversationSummary {
                wxid: id.clone(),
                last_message_id: 0,
                last_body: String::new(),
                last_type: None,
                last_sender_name: None,
                last_direction: String::new(),
                last_timestamp: 0,
                message_count: 0,
            });
        }
        cached.sort_by(|a, b| {
            name_map[&a.wxid]
                .0
                .cmp(&name_map[&b.wxid].0)
                .then(a.wxid.cmp(&b.wxid))
        });
    }
    convs.extend(cached);
    let unsynced: HashMap<_, _> = unsynced_res.unwrap_or_default().into_iter().collect();
    let service_types: HashMap<String, i32> = settings_res
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| {
            let wxid = k.strip_prefix("official-service-type:")?;
            let st = v.trim().parse::<i32>().ok()?;
            Some((wxid.to_string(), st))
        })
        .collect();
    let cached_avatar_urls = state.avatar_urls.read().await;
    let mut all: Vec<Value> = Vec::with_capacity(convs.len());
    // Initialize all 6 category keys to 0 and track pre-kind `total` (matching `v6:contact-directory.ts:48,62`).
    let mut counts: HashMap<&'static str, usize> = HashMap::from([
        ("person", 0),
        ("group", 0),
        ("official", 0),
        ("service", 0),
        ("enterprise", 0),
        ("unknown", 0),
    ]);
    let mut pre_kind_total = 0usize;

    for c in convs {
        let is_group = c.wxid.ends_with("@chatroom") || c.wxid.ends_with("@im.chatroom");
        let is_filehelper = c.wxid == "filehelper";
        let vf = verify_flag_map.get(&c.wxid).copied().flatten();
        let category = if is_group {
            "group"
        } else if is_filehelper {
            "person"
        } else if c.wxid.ends_with("@openim") {
            "enterprise"
        } else {
            match bridge_core::is_official_verify_flag(vf) {
                Some(true) => {
                    if service_types.get(&c.wxid).copied() == Some(1) {
                        "service"
                    } else {
                        "official"
                    }
                }
                Some(false) => "person",
                None => {
                    if let Some(&st) = service_types.get(&c.wxid) {
                        if st == 1 { "service" } else { "official" }
                    } else if official_hints.contains(&c.wxid) || c.wxid.starts_with("gh_") {
                        "official"
                    } else {
                        "unknown"
                    }
                }
            }
        };
        let (mut name, mut nickname) = name_map.get(&c.wxid).cloned().unwrap_or_else(|| {
            let fallback = c
                .last_sender_name
                .as_deref()
                .filter(|s| !s.trim().is_empty() && !is_group)
                .unwrap_or(&c.wxid);
            (fallback.to_string(), fallback.to_string())
        });
        if is_filehelper {
            if name.trim().is_empty() || name.eq_ignore_ascii_case("filehelper") {
                name = "文件传输助手".to_string();
            }
            if nickname.trim().is_empty() || nickname.eq_ignore_ascii_case("filehelper") {
                nickname = "文件传输助手".to_string();
            }
        }

        if let Some(ref needle) = kw {
            let alias_hit = aliases_map.get(&c.wxid).is_some_and(|list| {
                list.iter()
                    .any(|a| bridge_core::matches_directory_query(a, needle))
            });
            let matches = alias_hit
                || bridge_core::matches_directory_query(&name, needle)
                || bridge_core::matches_directory_query(&nickname, needle)
                || c.wxid.to_ascii_lowercase().contains(needle);
            if !matches {
                continue;
            }
        }

        *counts.entry(category).or_insert(0) += 1;
        pre_kind_total += 1;

        let kind_ok = match kind_filter {
            "all" | "" | "recent" => true,
            "group" | "groups" => is_group,
            "contact" | "contacts" => !is_group,
            "person" => category == "person",
            "official" => category == "official",
            "service" => category == "service",
            "enterprise" => category == "enterprise",
            other => category == other,
        };
        if !kind_ok {
            continue;
        }

        let has_avatar = avatar_set.contains(&c.wxid)
            || cached_avatar_urls.contains_key(&c.wxid)
            || binding_avatars.contains(&c.wxid);
        let initial = bridge_core::contact_index_letter(&name);
        let clean_last_sender = c
            .last_sender_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.ends_with("@chatroom") && !s.ends_with("@im.chatroom"))
            .map(|raw| {
                let mut out = String::with_capacity(raw.len());
                let mut in_tag = false;
                for ch in raw.chars() {
                    match ch {
                        '<' => in_tag = true,
                        '>' => in_tag = false,
                        _ if !in_tag => out.push(ch),
                        _ => {}
                    }
                }
                out.trim()
                    .trim_start_matches('👤')
                    .trim()
                    .trim_end_matches("· WebUI")
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();
        all.push(json!({
            "indexLetter": initial,
            "wxId": c.wxid,
            "name": name,
            "nickname": nickname,
            "kind": if is_group { "group" } else { "contact" },
            "category": category,
            "hasAvatar": has_avatar,
            "lastActivity": c.last_timestamp,
            "lastSequence": c.last_message_id,
            "lastBody": c.last_body,
            "lastType": c.last_type.unwrap_or_else(|| "text".into()),
            "lastDirection": c.last_direction,
            "lastSenderName": clean_last_sender,
            "unsyncedCount": unsynced.get(&c.wxid).copied().unwrap_or_default(),
        }));
    }
    drop(cached_avatar_urls);

    if q.order.as_deref() == Some("letter")
        || matches!(
            kind_filter,
            "person" | "official" | "service" | "enterprise" | "unknown" | "contacts" | "groups"
        )
    {
        all.sort_by(|a, b| {
            let key = |v: &Value| {
                let letter = v["indexLetter"].as_str().unwrap_or("#");
                (
                    letter == "#",
                    letter.to_string(),
                    v["name"].as_str().unwrap_or("").to_lowercase(),
                    v["wxId"].as_str().unwrap_or("").to_string(),
                )
            };
            key(a).cmp(&key(b))
        });
    }
    let filtered_total = all.len();
    let mut page: Vec<Value> = all.into_iter().skip(offset).take(limit).collect();
    let has_more = offset.saturating_add(page.len()) < filtered_total;

    // 1. For unnamed rooms on the current page whose title is still a raw `@chatroom`, synthesize
    //    a friendly WeChat-style display name from cached `room_members` (without mutating `rooms`).
    // 2. Trigger non-blocking background hydration for any visible items missing name or avatar so
    //    first-time WebUI opens and standalone-WebUI chats populate names/avatars live via SSE.
    let mut hydrate_ids: Vec<String> = Vec::new();
    let is_en = bridge_core::is_default_language_en();
    for item in &mut page {
        let wxid = item["wxId"].as_str().unwrap_or("").to_string();
        let name = item["name"].as_str().unwrap_or("");
        let is_group = item["kind"].as_str() == Some("group");
        let has_avatar = item["hasAvatar"].as_bool().unwrap_or(false);
        let raw_name = is_raw_wechat_placeholder(name, &wxid);
        if raw_name || (is_group && !has_avatar) {
            hydrate_ids.push(wxid.clone());
        }
        if is_group
            && raw_name
            && let Ok(members) = state.store.list_room_members(&wxid).await
            && !members.is_empty()
        {
            let mut names: Vec<String> = Vec::new();
            for m in &members {
                let n = m.best_name().trim();
                if !n.is_empty()
                    && !is_raw_wechat_placeholder(n, &m.wxid)
                    && !names.iter().any(|existing| existing == n)
                {
                    names.push(n.to_string());
                    if names.len() >= 4 {
                        break;
                    }
                }
            }
            if !names.is_empty() {
                let sep = if is_en { ", " } else { "、" };
                let joined: String = names.join(sep).chars().take(64).collect();
                let initial = bridge_core::contact_index_letter(&joined);
                item["name"] = json!(joined);
                item["nickname"] = json!(joined);
                item["indexLetter"] = json!(initial);
            }
        }
    }
    if !hydrate_ids.is_empty() {
        spawn_hydrate_missing_contacts(Arc::clone(&state), hydrate_ids);
    }

    Json(json!({
        "contacts": page,
        "hasMore": has_more,
        "offset": offset.saturating_add(page.len()),
        "directoryAvailable": true,
        "counts": counts,
        "total": pre_kind_total,
        "countsScope": "cached",
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct WxidQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    pub(super) wx_id: String,
    pub(super) token: Option<String>,
}

pub(super) async fn handle_contacts_menu(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<WxidQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let wx = q.wx_id.trim();
    if wx.is_empty() || wx.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let mut contact = state.store.get_contact(wx).await.ok().flatten();
    let mut vf = contact.as_ref().and_then(|c| c.verify_flag);
    let mut is_official = !wx.ends_with("@chatroom")
        && !wx.ends_with("@openim")
        && bridge_core::is_official_verify_flag(vf) == Some(true);
    let maybe_unsynced_gh = !wx.ends_with("@chatroom")
        && !wx.ends_with("@openim")
        && vf.is_none()
        && wx.starts_with("gh_");

    // Auto-fetch or upgrade menu on demand when WeChat is online and no v2 menu is cached yet.
    let cached_menu = state.store.get_official_menu(wx).await.ok().flatten();
    let has_v2_cache = cached_menu
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .is_some_and(|doc| doc.get("v").and_then(Value::as_i64) == Some(2));
    if (is_official || maybe_unsynced_gh)
        && !has_v2_cache
        && let Ok(Some(session)) = state.store.get_session().await
        && let Ok((contacts, _, official_exts)) = state
            .wx
            .get_contact_details_with_ext(&session.wxid, &[wx.to_string()])
            .await
    {
        if let Some(c) = contacts.into_iter().find(|c| c.wxid == wx) {
            vf = c.verify_flag;
            is_official = bridge_core::is_official_verify_flag(vf) == Some(true);
            let _ = state.store.upsert_contact(&c).await;
            contact = Some(c);
        }
        let mut wrote_menu = false;
        for (official_wxid, ext) in official_exts {
            if let Some(st) = ext.service_type {
                let _ = state
                    .store
                    .set_app_setting(
                        &format!("official-service-type:{official_wxid}"),
                        &st.to_string(),
                    )
                    .await;
            }
            if let Some(menu) = ext.menu_json {
                let _ = state
                    .store
                    .set_app_setting(&format!("official-menu:{official_wxid}"), &menu)
                    .await;
                if official_wxid == wx {
                    wrote_menu = true;
                }
            }
        }
        if is_official && !wrote_menu && contact.is_some() {
            let _ = state
                .store
                .set_app_setting(&format!("official-menu:{wx}"), r#"{"v":2,"buttons":[]}"#)
                .await;
        }
    }

    if is_official
        && let Ok(Some(raw)) = state.store.get_official_menu(wx).await
        && let Some(menu) = safe_menu(&raw)
    {
        return Json(json!({"available":true,"menu":menu})).into_response();
    }
    Json(json!({
        "available": false,
        "menu": Value::Null,
        "reason": if is_official || maybe_unsynced_gh { "notSynced" } else { "notOfficial" }
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct AvatarQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(rename = "roomId", alias = "roomid")]
    room_id: Option<String>,
    token: Option<String>,
}

pub(super) async fn handle_avatar(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<AvatarQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let wx_trimmed = q.wx_id.trim();
    if wx_trimmed.is_empty() || wx_trimmed.len() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if let Some(ref room_id) = q.room_id
        && !room_id.is_empty()
        && (room_id.len() > 256
            || (!room_id.ends_with("@chatroom") && !room_id.ends_with("@im.chatroom")))
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let avatar_resp = |bytes: Vec<u8>, ct: &str| -> Response {
        let mut resp = bytes.into_response();
        if let Ok(hv) = HeaderValue::from_str(ct) {
            resp.headers_mut().insert(header::CONTENT_TYPE, hv);
        }
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=86400"),
        );
        resp
    };
    // 1. In-memory image byte cache
    if let Some((bytes, ct)) = state.avatar_bytes.read().await.get(&q.wx_id).cloned() {
        return avatar_resp(bytes, &ct);
    }
    // 2. Local disk cache (compatible with v6 storage/webui-avatars)
    let safe_id: String = q
        .wx_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@' | '.'))
        .collect();
    let storage_root = std::env::var("STORAGE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("storage"));
    let cache_dir = storage_root.join("webui-avatars");
    for ext in ["png", "jpg", "webp"] {
        let p = cache_dir.join(format!("{safe_id}.{ext}"));
        if let Ok(bytes) = tokio::fs::read(&p).await
            && !bytes.is_empty()
        {
            let mime = match ext {
                "png" => "image/png",
                "webp" => "image/webp",
                _ => "image/jpeg",
            };
            return avatar_resp(bytes, mime);
        }
    }
    // 3. Resolve avatar URL from memory cache -> contacts -> rooms -> wx2tg-server
    let mut url = state.avatar_urls.read().await.get(&q.wx_id).cloned();
    let mut is_self_avatar = false;
    if url.is_none() {
        url = state
            .store
            .get_contact(&q.wx_id)
            .await
            .ok()
            .flatten()
            .map(|c| c.avatar_url)
            .filter(|u| !u.is_empty());
    }
    if url.is_none() && q.wx_id.ends_with("@chatroom") {
        url = state
            .store
            .get_room(&q.wx_id)
            .await
            .ok()
            .flatten()
            .map(|r| r.avatar_url)
            .filter(|u| !u.is_empty());
    }
    if url.is_none()
        && let Ok(Some(session)) = state.store.get_session().await
    {
        is_self_avatar = !session.wxid.is_empty() && session.wxid == q.wx_id;
        if let Some(room_id) = q.room_id.as_deref().filter(|s| s.ends_with("@chatroom"))
            && let Ok((_, avatars)) = state
                .wx
                .get_chatroom_members_with_avatars(&session.wxid, room_id)
                .await
        {
            url = avatars.get(&q.wx_id).cloned();
            state.cache_avatar_urls(avatars).await;
        }
        if url.is_none()
            && is_self_avatar
            && let Ok(Some(self_url)) = state.wx.get_self_avatar_url(&session.wxid).await
        {
            url = Some(self_url.clone());
            state
                .cache_avatar_url(q.wx_id.clone(), self_url)
                .await;
        }
        if url.is_none()
            && let Ok((contacts, rooms)) = state
                .wx
                .get_contact_details(&session.wxid, std::slice::from_ref(&q.wx_id))
                .await
        {
            if let Some(c) = contacts.into_iter().next()
                && !c.avatar_url.is_empty()
            {
                url = Some(c.avatar_url.clone());
                state
                    .cache_avatar_url(q.wx_id.clone(), c.avatar_url.clone())
                    .await;
                if state.store.get_contact(&c.wxid).await.ok().flatten().is_some() {
                    let _ = state.store.upsert_contact(&c).await;
                }
            } else if let Some(r) = rooms.into_iter().next()
                && !r.avatar_url.is_empty()
            {
                url = Some(r.avatar_url.clone());
                let _ = state.store.upsert_room(&r).await;
            }
        }
    }
    if let Some(u) = url {
        let url_hash = format!("{:x}", Sha256::digest(u.as_bytes()));
        let hashed_path = cache_dir.join(format!("{url_hash}.png"));
        let direct_path = cache_dir.join(format!("{safe_id}.png"));
        if let Ok(bytes) = tokio::fs::read(&hashed_path).await
            && !bytes.is_empty()
        {
            if is_self_avatar && !safe_id.is_empty() {
                let _ = tokio::fs::write(&direct_path, &bytes).await;
            }
            return avatar_resp(bytes, "image/png");
        }
        if let Ok((bytes, ct)) = fetch_allowed_image_bytes(&u, false).await
            && !bytes.is_empty()
        {
            let raw_bytes = bytes.clone();
            let (final_bytes, final_ct) = match tokio::task::spawn_blocking(move || {
                bridge_media::normalize_avatar_96_png(&raw_bytes)
            })
            .await
            {
                Ok(Ok(png)) if !png.is_empty() => {
                    let _ = tokio::fs::create_dir_all(&cache_dir).await;
                    let _ = tokio::fs::write(&hashed_path, &png).await;
                    if is_self_avatar && !safe_id.is_empty() {
                        let _ = tokio::fs::write(&direct_path, &png).await;
                    }
                    (png, "image/png")
                }
                _ => (bytes, ct),
            };
            if final_bytes.len() <= 256 * 1024 {
                let mut cache = state.avatar_bytes.write().await;
                let total_bytes: usize = cache.values().map(|(b, _)| b.len()).sum();
                if cache.len() >= 64 || total_bytes.saturating_add(final_bytes.len()) > 2 * 1024 * 1024
                {
                    cache.clear();
                }
                cache.insert(q.wx_id.clone(), (final_bytes.clone(), final_ct.to_string()));
            }
            return avatar_resp(final_bytes, final_ct);
        }
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "avatarUnavailable" })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct MomentsQuery {
    #[serde(default)]
    md5: String,
    #[serde(default, rename = "maxId", alias = "max_id")]
    max_id: u64,
    #[serde(default, rename = "wxId", alias = "wxid")]
    wx_id: String,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct SavedMomentsQuery {
    #[serde(default, rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
    token: Option<String>,
}

fn is_valid_moment_wxid(wxid: &str) -> bool {
    !wxid.is_empty()
        && wxid.len() <= 128
        && !wxid.contains("..")
        && wxid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
}

fn moments_photo_dir(account: &str, target: &str) -> PathBuf {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(format!("{account}:{target}").as_bytes());
    PathBuf::from(std::env::var_os("STORAGE_DIR").unwrap_or_else(|| "storage".into()))
        .join("moments")
        .join(format!("{hash:x}"))
}

async fn scan_saved_moment_photos(account: &str, target: &str) -> HashMap<u64, Vec<usize>> {
    let mut map: HashMap<u64, Vec<usize>> = HashMap::new();
    let folder = moments_photo_dir(account, target);
    let Ok(mut entries) = tokio::fs::read_dir(&folder).await else {
        return map;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(stem) = name_str.strip_suffix(".jpg") else {
            continue;
        };
        let Some((id_part, idx_part)) = stem.rsplit_once('-') else {
            continue;
        };
        let (Ok(post_id), Ok(idx)) = (id_part.parse::<u64>(), idx_part.parse::<usize>()) else {
            continue;
        };
        if idx < 9 {
            map.entry(post_id).or_default().push(idx);
        }
    }
    for indices in map.values_mut() {
        indices.sort_unstable();
        indices.dedup();
    }
    map
}

async fn scan_saved_moment_videos(account: &str, target: &str) -> HashMap<u64, Vec<Value>> {
    let mut mp4s: HashMap<u64, Vec<usize>> = HashMap::new();
    let mut thumbs: std::collections::HashSet<(u64, usize)> = std::collections::HashSet::new();
    let folder = moments_photo_dir(account, target);
    let Ok(mut entries) = tokio::fs::read_dir(&folder).await else {
        return HashMap::new();
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some(stem) = name_str.strip_suffix(".mp4")
            && let Some((id_part, idx_part)) = stem.rsplit_once("-v")
            && let (Ok(post_id), Ok(idx)) = (id_part.parse::<u64>(), idx_part.parse::<usize>())
            && idx < 9
        {
            mp4s.entry(post_id).or_default().push(idx);
        } else if let Some(stem) = name_str.strip_suffix(".jpg")
            && let Some((id_part, idx_part)) = stem.rsplit_once("-v")
            && let (Ok(post_id), Ok(idx)) = (id_part.parse::<u64>(), idx_part.parse::<usize>())
            && idx < 9
        {
            thumbs.insert((post_id, idx));
        }
    }
    let mut out = HashMap::new();
    for (post_id, mut indices) in mp4s {
        indices.sort_unstable();
        indices.dedup();
        let items: Vec<Value> = indices
            .into_iter()
            .map(|idx| {
                json!({
                    "index": idx,
                    "hasThumb": thumbs.contains(&(post_id, idx)),
                })
            })
            .collect();
        out.insert(post_id, items);
    }
    out
}

async fn resolve_moments_account(state: &WebUiState) -> Option<String> {
    if let Ok(Some(session)) = state.store.get_session().await {
        let wxid = session.wxid.trim();
        if !wxid.is_empty() {
            return Some(wxid.to_string());
        }
    }
    if let Ok(rows) = state.store.list_kv_prefix("moments:").await {
        for (key, _) in rows {
            if let Some(rest) = key.strip_prefix("moments:")
                && let Some((account, _)) = rest.split_once(':')
                && !account.trim().is_empty()
            {
                return Some(account.trim().to_string());
            }
        }
    }
    None
}

fn parse_timeline_moment_item(row: &Value) -> Option<Value> {
    let parsed = wechat_pad::parse_moment_row(row, None)?;
    let id_str = parsed["id"]
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| parsed["id"].as_str().map(str::to_string))
        .unwrap_or_default();
    if id_str.is_empty() {
        return None;
    }
    let photos = parsed["photos"].as_array().cloned().unwrap_or_default();
    let videos = parsed["videos"].as_array().cloned().unwrap_or_default();
    let like_list = parsed["likeList"].as_array().cloned().unwrap_or_default();
    let comment_list = parsed["commentList"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Some(json!({
        "id": id_str,
        "username": parsed["username"].as_str().unwrap_or(""),
        "name": parsed["name"].as_str().unwrap_or(""),
        "time": parsed["time"].as_u64().unwrap_or(0),
        "text": parsed["text"].as_str().unwrap_or("").chars().take(2000).collect::<String>(),
        "title": parsed["title"].as_str().unwrap_or(""),
        "likes": parsed["likes"].as_u64().unwrap_or(0),
        "comments": parsed["comments"].as_u64().unwrap_or(0),
        "likeList": like_list,
        "commentList": comment_list,
        "photoCount": photos.len(),
        "videoCount": videos.len(),
        "photos": photos,
        "videos": videos,
        "source": "live",
    }))
}

pub(super) async fn handle_moments_list(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<MomentsQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let target = q.wx_id.trim();
    if !target.is_empty() {
        match state
            .wx
            .moments_for_contact_with_tip(&session.wxid, target, q.max_id, &q.md5)
            .await
        {
            Ok((posts, next_max_id, next_md5, tip)) => {
                let saved_photos_map = scan_saved_moment_photos(&session.wxid, target).await;
                let saved_videos_map = scan_saved_moment_videos(&session.wxid, target).await;
                let items: Vec<Value> = posts
                    .into_iter()
                    .map(|p| {
                        let id_num = p["id"]
                            .as_u64()
                            .or_else(|| p["id"].as_str().and_then(|s| s.parse::<u64>().ok()))
                            .unwrap_or(0);
                        let id_str = if id_num > 0 {
                            id_num.to_string()
                        } else {
                            p["id"].as_str().unwrap_or_default().to_string()
                        };
                        let saved_photos = saved_photos_map.get(&id_num).cloned().unwrap_or_default();
                        let saved_videos = saved_videos_map.get(&id_num).cloned().unwrap_or_default();
                        let photos = p["photos"].as_array().cloned().unwrap_or_default();
                        let videos = p["videos"].as_array().cloned().unwrap_or_default();
                        let like_list = p["likeList"].as_array().cloned().unwrap_or_default();
                        let comment_list = p["commentList"].as_array().cloned().unwrap_or_default();
                        let photo_count = photos.len().max(saved_photos.len());
                        let video_count = videos.len().max(saved_videos.len());
                        json!({
                            "id": id_str,
                            "username": target,
                            "name": p["name"].as_str().unwrap_or(target),
                            "time": p["time"].as_u64().unwrap_or(0),
                            "text": p["text"].as_str().unwrap_or(""),
                            "title": p["title"].as_str().unwrap_or(""),
                            "likes": p["likes"].as_u64().unwrap_or(0),
                            "comments": p["comments"].as_u64().unwrap_or(0),
                            "likeList": like_list,
                            "commentList": comment_list,
                            "photoCount": photo_count,
                            "videoCount": video_count,
                            "photos": photos,
                            "videos": videos,
                            "savedPhotos": saved_photos,
                            "savedVideos": saved_videos,
                            "source": "live",
                        })
                    })
                    .collect();
                return Json(json!({
                    "ok": true,
                    "items": items,
                    "nextMaxId": next_max_id.to_string(),
                    "md5": next_md5,
                    "tip": tip,
                }))
                .into_response();
            }
            Err(e) => return internal_err(e),
        }
    }
    match state
        .wx
        .get_moments_list(&session.wxid, &q.md5, q.max_id)
        .await
    {
        Ok(data) => {
            let mut items = Vec::new();
            let mut next_max_id = 0u64;
            for row in data["ObjectList"].as_array().into_iter().flatten().take(40) {
                if let Some(item) = parse_timeline_moment_item(row) {
                    if let Some(id_num) = item["id"].as_str().and_then(|s| s.parse::<u64>().ok())
                        && (next_max_id == 0 || id_num < next_max_id)
                    {
                        next_max_id = id_num;
                    }
                    items.push(item);
                }
            }
            let next_md5 = data["FristPageMd5"]
                .as_str()
                .or_else(|| data["FristPageMd5"]["string"].as_str())
                .unwrap_or("");
            Json(json!({
                "ok": true,
                "data": data,
                "items": items,
                "nextMaxId": next_max_id.to_string(),
                "md5": next_md5,
            }))
            .into_response()
        }
        Err(e) => internal_err(e),
    }
}

pub(super) async fn handle_moments_saved(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<SavedMomentsQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let Some(account) = resolve_moments_account(&state).await else {
        return Json(json!({
            "ok": true,
            "items": [],
            "contacts": [],
            "total": 0,
            "offset": 0,
            "hasMore": false,
        }))
        .into_response();
    };
    let filter_wxid = q.wx_id.trim();
    let keyword = q.q.trim().to_lowercase();
    let offset = q.offset;
    let limit = q.limit.unwrap_or(30).clamp(1, 100);

    let archive_prefix = format!("moments:{account}:");
    let daily_prefix = format!("moments-daily:{account}:");
    let archive_rows = match state.store.list_kv_prefix(&archive_prefix).await {
        Ok(rows) => rows,
        Err(e) => return internal_err(e),
    };
    let daily_rows = state
        .store
        .list_kv_prefix(&daily_prefix)
        .await
        .unwrap_or_default();
    let mut daily_map: HashMap<String, bool> = HashMap::new();
    for (k, v) in daily_rows {
        if let Some(target) = k.strip_prefix(&daily_prefix) {
            daily_map.insert(target.trim().to_string(), v == "true");
        }
    }

    let mut contacts_meta: Vec<(u64, Value)> = Vec::new();
    let mut all_posts: Vec<(u64, u64, Value)> = Vec::new();

    for (key, raw) in archive_rows {
        let Some(target) = key.strip_prefix(&archive_prefix).map(str::trim) else {
            continue;
        };
        if !is_valid_moment_wxid(target) {
            continue;
        }
        let Ok(posts_map) = serde_json::from_str::<BTreeMap<u64, Value>>(&raw) else {
            continue;
        };
        if posts_map.is_empty() {
            continue;
        }
        let contact_name = match state.store.get_contact(target).await {
            Ok(Some(c)) => {
                if !c.remark.trim().is_empty() {
                    c.remark.trim().to_string()
                } else if !c.nickname.trim().is_empty() {
                    c.nickname.trim().to_string()
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        };
        let saved_photos_map = scan_saved_moment_photos(&account, target).await;
        let saved_videos_map = scan_saved_moment_videos(&account, target).await;
        let mut latest_time = 0u64;
        let mut fallback_name = String::new();
        let mut total_saved_photos = 0usize;

        for (post_id, post) in &posts_map {
            let ts = post["time"].as_u64().unwrap_or(0);
            if ts > latest_time {
                latest_time = ts;
            }
            if fallback_name.is_empty()
                && let Some(n) = post["name"].as_str().map(str::trim).filter(|s| !s.is_empty())
            {
                fallback_name = n.to_string();
            }
            let saved_photos = saved_photos_map.get(post_id).cloned().unwrap_or_default();
            let saved_videos = saved_videos_map.get(post_id).cloned().unwrap_or_default();
            total_saved_photos += saved_photos.len();

            if !filter_wxid.is_empty() && filter_wxid != target {
                continue;
            }
            let display_name = if !contact_name.is_empty() {
                contact_name.clone()
            } else if let Some(n) = post["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                n.to_string()
            } else {
                target.to_string()
            };
            let text = post["text"].as_str().unwrap_or("");
            let title = post["title"].as_str().unwrap_or("");
            if !keyword.is_empty()
                && !text.to_lowercase().contains(&keyword)
                && !title.to_lowercase().contains(&keyword)
                && !display_name.to_lowercase().contains(&keyword)
            {
                continue;
            }
            let photos = post["photos"].as_array().cloned().unwrap_or_default();
            let videos = post["videos"].as_array().cloned().unwrap_or_default();
            let like_list = post["likeList"].as_array().cloned().unwrap_or_default();
            let comment_list = post["commentList"].as_array().cloned().unwrap_or_default();
            let photo_count = photos.len().max(saved_photos.len());
            let video_count = videos.len().max(saved_videos.len());
            all_posts.push((
                ts,
                *post_id,
                json!({
                    "id": post_id.to_string(),
                    "username": target,
                    "name": display_name,
                    "time": ts,
                    "text": text.chars().take(2600).collect::<String>(),
                    "title": title,
                    "likes": post["likes"].as_u64().unwrap_or(0),
                    "comments": post["comments"].as_u64().unwrap_or(0),
                    "likeList": like_list,
                    "commentList": comment_list,
                    "photoCount": photo_count,
                    "videoCount": video_count,
                    "photos": photos,
                    "videos": videos,
                    "savedPhotos": saved_photos,
                    "savedVideos": saved_videos,
                    "source": "saved",
                }),
            ));
        }

        let summary_name = if !contact_name.is_empty() {
            contact_name
        } else if !fallback_name.is_empty() {
            fallback_name
        } else {
            target.to_string()
        };
        contacts_meta.push((
            latest_time,
            json!({
                "wxId": target,
                "name": summary_name,
                "count": posts_map.len(),
                "latestTime": latest_time,
                "savedPhotoCount": total_saved_photos,
                "dailyEnabled": daily_map.get(target).copied().unwrap_or(false),
            }),
        ));
    }

    contacts_meta.sort_by_key(|a| std::cmp::Reverse(a.0));
    all_posts.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let total = all_posts.len();
    let has_more = offset.saturating_add(limit) < total;
    let items: Vec<Value> = all_posts
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(_, _, item)| item)
        .collect();
    let contacts: Vec<Value> = contacts_meta.into_iter().map(|(_, c)| c).collect();

    Json(json!({
        "ok": true,
        "items": items,
        "contacts": contacts,
        "total": total,
        "offset": offset,
        "hasMore": has_more,
    }))
    .into_response()
}

pub(super) async fn handle_moments_photo(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    axum::extract::Path((wxid, post_id, index)): axum::extract::Path<(String, u64, usize)>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let target = wxid.trim();
    if !is_valid_moment_wxid(target) || index >= 9 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Some(account) = resolve_moments_account(&state).await else {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    };
    let path = moments_photo_dir(&account, target).join(format!("{post_id}-{index}.jpg"));
    match tokio::fs::read(&path).await {
        Ok(bytes) if !bytes.is_empty() => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=604800, immutable"),
                ),
            ],
            bytes,
        )
            .into_response(),
        _ => error(StatusCode::NOT_FOUND, "mediaMissing"),
    }
}

pub(super) async fn handle_moments_video(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    axum::extract::Path((wxid, post_id, index)): axum::extract::Path<(String, u64, usize)>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let target = wxid.trim();
    if !is_valid_moment_wxid(target) || index >= 9 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Some(account) = resolve_moments_account(&state).await else {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    };
    let path = moments_photo_dir(&account, target).join(format!("{post_id}-v{index}.mp4"));
    match tokio::fs::read(&path).await {
        Ok(bytes) if !bytes.is_empty() => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("video/mp4")),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=604800, immutable"),
                ),
            ],
            bytes,
        )
            .into_response(),
        _ => error(StatusCode::NOT_FOUND, "mediaMissing"),
    }
}

pub(super) async fn handle_moments_video_thumb(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    axum::extract::Path((wxid, post_id, index)): axum::extract::Path<(String, u64, usize)>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let target = wxid.trim();
    if !is_valid_moment_wxid(target) || index >= 9 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Some(account) = resolve_moments_account(&state).await else {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    };
    let path = moments_photo_dir(&account, target).join(format!("{post_id}-v{index}.jpg"));
    match tokio::fs::read(&path).await {
        Ok(bytes) if !bytes.is_empty() => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=604800, immutable"),
                ),
            ],
            bytes,
        )
            .into_response(),
        _ => error(StatusCode::NOT_FOUND, "mediaMissing"),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct MomentsMediaProxyQuery {
    url: String,
    token: Option<String>,
}

/// Authenticated, SSRF-safe proxy for live WeChat Moments photos and videos.
/// Injects `User-Agent: MicroMessenger Client` (required by `*.video.qq.com/snsvideodownload`)
/// and forwards `Range` headers so HTML5 `<video>` streams & seeks natively.
pub(super) async fn handle_moments_media_proxy(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<MomentsMediaProxyQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let validated = wechat_pad::moments_video_url(&q.url)
        .or_else(|| wechat_pad::moments_photo_url(&q.url));
    let Some(target_url) = validated else {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    };
    let client = match reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(e) => return internal_err(e.into()),
    };
    let mut req = client
        .get(&target_url)
        .header(header::USER_AGENT, "MicroMessenger Client");
    if let Some(range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        req = req.header(header::RANGE, range);
    }
    let upstream = match req.send().await {
        Ok(r) => r,
        Err(e) => return internal_err(e.into()),
    };
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if !status.is_success() && status != StatusCode::PARTIAL_CONTENT {
        return error(StatusCode::BAD_GATEWAY, "mediaMissing");
    }
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if target_url.contains(".video.qq.com") {
                "video/mp4".to_string()
            } else {
                "image/jpeg".to_string()
            }
        });
    let content_range = upstream
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let content_length = upstream
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let accept_ranges = upstream
        .headers()
        .get(header::ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let stream = upstream.bytes_stream();
    let mut builder = axum::http::Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "private, max-age=3600");
    if let Some(v) = content_range {
        builder = builder.header(header::CONTENT_RANGE, v);
    }
    if let Some(v) = content_length {
        builder = builder.header(header::CONTENT_LENGTH, v);
    }
    if let Some(v) = accept_ranges {
        builder = builder.header(header::ACCEPT_RANGES, v);
    }
    builder
        .body(axum::body::Body::from_stream(stream))
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "serverError"))
}

#[derive(Debug, Deserialize)]
pub(super) struct MomentsArchiveBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
}

pub(super) async fn handle_moments_archive(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<MomentsArchiveBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let target = body.wx_id.trim();
    if !is_valid_moment_wxid(target)
        || target.ends_with("@chatroom")
        || target.ends_with("@im.chatroom")
        || target.starts_with("gh_")
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let account = session.wxid.clone();
    let key = format!("moments:{account}:{target}");
    let mut posts: BTreeMap<u64, Value> = state
        .store
        .get_kv(&key)
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let before_count = posts.len();

    let mut cursor = 0u64;
    let mut md5 = String::new();
    let mut complete = false;
    for _ in 0..15 {
        let Ok((page, next, hash)) = state
            .wx
            .moments_for_contact(&account, target, cursor, &md5)
            .await
        else {
            break;
        };
        let empty = page.is_empty();
        let mut newly_added = 0usize;
        for p in page {
            if let Some(id) = p["id"].as_u64() {
                if !posts.contains_key(&id) {
                    newly_added += 1;
                }
                posts.insert(id, p);
            }
        }
        while posts.len() > 2000 {
            posts.pop_first();
        }
        if empty || next == 0 || next == cursor || (before_count > 0 && newly_added == 0) {
            complete = true;
            break;
        }
        cursor = next;
        md5 = hash;
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    if let Ok(serialized) = serde_json::to_string(&posts) {
        let _ = state.store.set_kv(&key, &serialized).await;
    }

    // Best-effort download local photo & video copies for archived posts.
    let folder = moments_photo_dir(&account, target);
    let _ = tokio::fs::create_dir_all(&folder).await;
    let mut saved_photos = 0usize;
    let mut saved_videos = 0usize;
    if let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        for (id, post) in posts.iter().rev() {
            if saved_photos < 40 {
                for (idx, photo) in post["photos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(9)
                    .enumerate()
                {
                    let dest = folder.join(format!("{id}-{idx}.jpg"));
                    if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
                        continue;
                    }
                    for field in ["url", "thumb"] {
                        if let Some(url) = photo[field].as_str().and_then(|u| {
                            wechat_pad::moments_photo_url(u)
                                .or_else(|| wechat_pad::moments_video_url(u))
                        }) && let Ok(resp) = client
                            .get(&url)
                            .header(header::USER_AGENT, "MicroMessenger Client")
                            .send()
                            .await
                            && resp.status().is_success()
                            && let Ok(bytes) = resp.bytes().await
                            && !bytes.is_empty()
                            && bytes.len() <= 5 * 1024 * 1024
                        {
                            let tmp = dest.with_extension("tmp");
                            if tokio::fs::write(&tmp, &bytes).await.is_ok()
                                && tokio::fs::rename(&tmp, &dest).await.is_ok()
                            {
                                saved_photos += 1;
                                break;
                            }
                        }
                    }
                }
            }
            if saved_videos < 5 {
                for (idx, video) in post["videos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(3)
                    .enumerate()
                {
                    let thumb_dest = folder.join(format!("{id}-v{idx}.jpg"));
                    if !tokio::fs::try_exists(&thumb_dest).await.unwrap_or(false)
                        && let Some(thumb_url) = video["thumb"].as_str().and_then(|u| {
                            wechat_pad::moments_video_url(u)
                                .or_else(|| wechat_pad::moments_photo_url(u))
                        })
                        && let Ok(resp) = client
                            .get(&thumb_url)
                            .header(header::USER_AGENT, "MicroMessenger Client")
                            .send()
                            .await
                        && resp.status().is_success()
                        && let Ok(bytes) = resp.bytes().await
                        && !bytes.is_empty()
                        && bytes.len() <= 5 * 1024 * 1024
                    {
                        let tmp = thumb_dest.with_extension("tmp");
                        if tokio::fs::write(&tmp, &bytes).await.is_ok() {
                            let _ = tokio::fs::rename(&tmp, &thumb_dest).await;
                        }
                    }
                    let video_dest = folder.join(format!("{id}-v{idx}.mp4"));
                    if tokio::fs::try_exists(&video_dest).await.unwrap_or(false) {
                        continue;
                    }
                    if let Some(video_url) = video["url"]
                        .as_str()
                        .and_then(wechat_pad::moments_video_url)
                        && let Ok(resp) = client
                            .get(&video_url)
                            .header(header::USER_AGENT, "MicroMessenger Client")
                            .send()
                            .await
                        && resp.status().is_success()
                        && let Ok(bytes) = resp.bytes().await
                        && !bytes.is_empty()
                        && bytes.len() <= 25 * 1024 * 1024
                    {
                        let tmp = video_dest.with_extension("tmp");
                        if tokio::fs::write(&tmp, &bytes).await.is_ok()
                            && tokio::fs::rename(&tmp, &video_dest).await.is_ok()
                        {
                            saved_videos += 1;
                        }
                    }
                }
            }
        }
    }

    let added = posts.len().saturating_sub(before_count);
    Json(json!({
        "ok": true,
        "total": posts.len(),
        "added": added,
        "savedPhotos": saved_photos,
        "savedVideos": saved_videos,
        "complete": complete,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct MomentsDailyBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    enabled: bool,
}

pub(super) async fn handle_moments_daily(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<MomentsDailyBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let target = body.wx_id.trim();
    if !is_valid_moment_wxid(target) {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Some(account) = resolve_moments_account(&state).await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "wechatOffline");
    };
    let key = format!("moments-daily:{account}:{target}");
    if let Err(e) = state
        .store
        .set_kv(&key, if body.enabled { "true" } else { "false" })
        .await
    {
        return internal_err(e);
    }
    Json(json!({ "ok": true, "wxId": target, "enabled": body.enabled })).into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct ContactProfileQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    token: Option<String>,
}

pub(super) async fn handle_contact_profile(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<ContactProfileQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let target = q.wx_id.trim();
    if !is_valid_moment_wxid(target) {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let local_contact = state.store.get_contact(target).await.ok().flatten();
    let live_profile = match state.require_live_wechat_session().await {
        Ok(session) => state
            .wx
            .get_contact_profile(&session.wxid, target)
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };

    let mut saved_moments_count = 0usize;
    let mut daily_moments_enabled = false;
    if let Some(account) = resolve_moments_account(&state).await {
        let key = format!("moments:{account}:{target}");
        if let Ok(Some(raw)) = state.store.get_kv(&key).await
            && let Ok(map) = serde_json::from_str::<BTreeMap<u64, Value>>(&raw)
        {
            saved_moments_count = map.len();
        }
        let daily_key = format!("moments-daily:{account}:{target}");
        daily_moments_enabled = state
            .store
            .get_kv(&daily_key)
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("true");
    }

    let nickname = live_profile
        .as_ref()
        .map(|p| p.nickname.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            local_contact
                .as_ref()
                .map(|c| c.nickname.trim())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");
    let remark = live_profile
        .as_ref()
        .map(|p| p.remark.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            local_contact
                .as_ref()
                .map(|c| c.remark.trim())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");
    let alias = live_profile
        .as_ref()
        .map(|p| p.alias.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            local_contact
                .as_ref()
                .map(|c| c.alias.trim())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");

    Json(json!({
        "ok": true,
        "wxId": target,
        "nickname": nickname,
        "remark": remark,
        "alias": alias,
        "sex": live_profile.as_ref().map(|p| p.sex).unwrap_or(0),
        "region": live_profile.as_ref().map(|p| p.region.as_str()).unwrap_or(""),
        "signature": live_profile.as_ref().map(|p| p.signature.as_str()).unwrap_or(""),
        "description": live_profile.as_ref().map(|p| p.description.as_str()).unwrap_or(""),
        "savedMomentsCount": saved_moments_count,
        "dailyMomentsEnabled": daily_moments_enabled,
    }))
    .into_response()
}

pub(super) async fn handle_wechat_qrcode(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state.wx.get_user_qrcode(&session.wxid, 0).await {
        Ok(bytes) if !bytes.is_empty() => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
                (
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                ),
            ],
            bytes,
        )
            .into_response(),
        Ok(_) => error(StatusCode::BAD_GATEWAY, "qrcodeUnavailable"),
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct ContactRemarkBody {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    #[serde(default, alias = "remark")]
    value: String,
}

pub(super) async fn handle_contact_remark(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<ContactRemarkBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let target = body.wx_id.trim();
    let remark = body.value.trim();
    if target.is_empty() {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if remark.chars().count() > 100 {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    let is_room = target.ends_with("@chatroom") || target.ends_with("@im.chatroom");
    let res = if is_room {
        state
            .wx
            .set_chatroom_remarks(&session.wxid, target, remark)
            .await
    } else {
        state
            .wx
            .set_friend_remark(&session.wxid, target, remark)
            .await
    };
    match res {
        Ok(()) => {
            if is_room {
                if let Ok(Some(mut room)) = state.store.get_room(target).await {
                    room.remark = remark.to_string();
                    room.updated_at = Utc::now().timestamp();
                    let _ = state.store.upsert_room(&room).await;
                }
            } else if let Ok(Some(mut contact)) = state.store.get_contact(target).await {
                contact.remark = remark.to_string();
                contact.updated_at = Utc::now().timestamp();
                let _ = state.store.upsert_contact(&contact).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({ "ok": true, "wxId": target, "remark": remark })).into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct MomentCommentBody {
    id: String,
    #[serde(default)]
    content: String,
    #[serde(default = "default_comment_type")]
    comment_type: i32,
}

pub(super) fn default_comment_type() -> i32 {
    2
}

pub(super) async fn handle_moments_comment(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<MomentCommentBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let id = body.id.trim();
    let content = body.content.trim();
    if id.is_empty()
        || id.len() > 64
        || !matches!(body.comment_type, 1 | 2)
        || (body.comment_type == 2 && (content.is_empty() || content.chars().count() > 2000))
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .comment_moment(&session.wxid, id, content, body.comment_type)
        .await
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => internal_err(e),
    }
}

fn is_valid_friend_request_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 64
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) async fn handle_friend_requests_list(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let rows = match state.store.list_kv_prefix("fr-pending:").await {
        Ok(r) => r,
        Err(e) => return internal_err(e),
    };
    let mut requests: Vec<(i64, Value)> = Vec::new();
    for (key, raw) in rows {
        if raw.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let token = v
            .get("token")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| key.strip_prefix("fr-pending:").map(str::to_string))
            .unwrap_or_default();
        if !is_valid_friend_request_token(&token) {
            continue;
        }
        let from_username = v
            .get("fromUsername")
            .or_else(|| v.get("from_username"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let nickname = v
            .get("nickname")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let content = v
            .get("content")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let scene = v.get("scene").and_then(|x| x.as_i64()).unwrap_or(3) as i32;
        let created_at = v.get("createdAt").and_then(|x| x.as_i64()).unwrap_or(0);
        requests.push((
            created_at,
            json!({
                "token": token,
                "fromUsername": from_username,
                "nickname": if nickname.is_empty() { from_username.clone() } else { nickname },
                "content": content,
                "scene": scene,
                "createdAt": created_at,
            }),
        ));
    }
    requests.sort_by_key(|a| std::cmp::Reverse(a.0));
    let list: Vec<Value> = requests.into_iter().map(|(_, item)| item).collect();
    Json(json!({ "requests": list })).into_response()
}

pub(super) async fn handle_friend_request_accept(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    AxumPath(token): AxumPath<String>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let token = token.trim();
    if !is_valid_friend_request_token(token) {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let kv_key = format!("fr-pending:{token}");
    let raw = match state.store.get_kv(&kv_key).await {
        Ok(Some(v)) if !v.trim().is_empty() => v,
        Ok(_) => return error(StatusCode::NOT_FOUND, "notFound"),
        Err(e) => return internal_err(e),
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return error(StatusCode::NOT_FOUND, "notFound");
    };
    let encrypt_username = v
        .get("encryptUsername")
        .or_else(|| v.get("encrypt_username"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    let ticket = v
        .get("ticket")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    let scene = v.get("scene").and_then(|x| x.as_i64()).unwrap_or(3) as i32;
    let from_username = v
        .get("fromUsername")
        .or_else(|| v.get("from_username"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let nickname = v
        .get("nickname")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if encrypt_username.is_empty() || ticket.is_empty() {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };
    match state
        .wx
        .pass_friend_verify(&session.wxid, encrypt_username, ticket, scene)
        .await
    {
        Ok(()) => {
            let _ = state.store.set_kv(&kv_key, "").await;
            if !from_username.is_empty()
                && let Ok(Ok((contacts, _, _))) = tokio::time::timeout(
                    Duration::from_secs(6),
                    state
                        .wx
                        .get_contact_details_with_ext(&session.wxid, std::slice::from_ref(&from_username)),
                )
                .await
                && !contacts.is_empty()
            {
                let _ = state.store.upsert_contacts_batch(&contacts).await;
            }
            state.publish_event(WebUiEvent::Contacts);
            Json(json!({
                "ok": true,
                "wxId": from_username,
                "nickname": nickname,
            }))
            .into_response()
        }
        Err(e) => map_group_or_friend_err(e),
    }
}

pub(super) async fn handle_friend_request_dismiss(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    AxumPath(token): AxumPath<String>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let token = token.trim();
    if !is_valid_friend_request_token(token) {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let kv_key = format!("fr-pending:{token}");
    if let Err(e) = state.store.set_kv(&kv_key, "").await {
        return internal_err(e);
    }
    state.publish_event(WebUiEvent::Contacts);
    Json(json!({ "ok": true })).into_response()
}

