use super::*;
use md5::Md5;
use serde::Serialize;

const STICKER_KV_PREFIX: &str = "sticker-pack:";
const STICKER_INIT_KEY: &str = "sticker-pack-init-v1";
const MAX_STICKER_UPLOAD_BYTES: usize = 5 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedSticker {
    pub md5: String,
    pub total_len: usize,
    pub attachment_id: String,
    pub mime: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub wechat_md5_verified: bool,
    #[serde(default)]
    pub use_count: u64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_used_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone)]
pub struct StickerRecordParams<'a> {
    pub md5: &'a str,
    pub total_len: usize,
    pub attachment_id: &'a str,
    pub bytes: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub label: Option<&'a str>,
    pub favorite: Option<bool>,
    pub source: &'a str,
    pub wechat_md5_verified: bool,
}

pub(super) fn normalize_md5(raw: &str) -> Option<String> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.len() == 32 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(clean)
    } else {
        None
    }
}

pub(super) fn md5_hex(bytes: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sticker_kv_key(md5: &str) -> String {
    format!("{STICKER_KV_PREFIX}{md5}")
}

fn is_supported_sticker_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/gif" | "image/png" | "image/jpeg" | "image/webp"
    )
}

pub async fn record_cached_sticker(
    store: &dyn bridge_storage::BridgeStore,
    params: StickerRecordParams<'_>,
) -> Option<CachedSticker> {
    if params.bytes.is_empty() || params.attachment_id.trim().is_empty() {
        return None;
    }
    let (mime, _) = detect_mime_and_ext(params.bytes, None);
    if !is_supported_sticker_mime(mime) {
        return None;
    }
    let md5 = normalize_md5(params.md5).unwrap_or_else(|| md5_hex(params.bytes));
    let total_len = if params.total_len > 0 {
        params.total_len
    } else {
        params.bytes.len()
    };
    let key = sticker_kv_key(&md5);
    let now = Utc::now().timestamp();

    let existing = store
        .get_kv(&key)
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<CachedSticker>(&raw).ok());

    let entry = if let Some(mut prev) = existing {
        // Respect explicit user deletion during passive auto-caching (`wechat`/`telegram`),
        // while allowing explicit user actions (`favorite == Some(true)` or upload/message save) to restore it.
        if prev.deleted && params.favorite != Some(true) && params.source != "upload" {
            return None;
        }
        prev.deleted = false;
        if resolve_media_file(&prev.attachment_id).is_none()
            && resolve_media_file(params.attachment_id).is_some()
        {
            prev.attachment_id = params.attachment_id.to_string();
        }
        if prev.total_len == 0 || (params.wechat_md5_verified && params.total_len > 0) {
            prev.total_len = total_len;
        }
        if prev.mime.is_empty() {
            prev.mime = mime.to_string();
        }
        if prev.width == 0 && params.width > 0 {
            prev.width = params.width;
        }
        if prev.height == 0 && params.height > 0 {
            prev.height = params.height;
        }
        if let Some(fav) = params.favorite {
            prev.favorite = prev.favorite || fav;
        }
        if prev.label.trim().is_empty()
            && let Some(lbl) = params.label.map(str::trim).filter(|s| !s.is_empty())
        {
            prev.label = lbl.chars().take(80).collect();
        }
        prev.wechat_md5_verified = prev.wechat_md5_verified || params.wechat_md5_verified;
        prev
    } else {
        CachedSticker {
            md5: md5.clone(),
            total_len,
            attachment_id: params.attachment_id.to_string(),
            mime: mime.to_string(),
            width: params.width,
            height: params.height,
            label: params
                .label
                .map(str::trim)
                .unwrap_or("")
                .chars()
                .take(80)
                .collect(),
            favorite: params.favorite.unwrap_or(false),
            source: params.source.to_string(),
            wechat_md5_verified: params.wechat_md5_verified,
            use_count: 0,
            created_at: now,
            last_used_at: 0,
            deleted: false,
        }
    };

    if let Ok(serialized) = serde_json::to_string(&entry) {
        let _ = store.set_kv(&key, &serialized).await;
    }
    Some(entry)
}

pub async fn record_cached_sticker_from_attachment(
    store: &dyn bridge_storage::BridgeStore,
    attachment_id: &str,
    source: &str,
    wechat_md5_verified: bool,
) -> Option<CachedSticker> {
    let path = resolve_media_file(attachment_id)?;
    let bytes = tokio::fs::read(&path).await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_STICKER_UPLOAD_BYTES {
        return None;
    }
    record_cached_sticker(
        store,
        StickerRecordParams {
            md5: "",
            total_len: bytes.len(),
            attachment_id,
            bytes: &bytes,
            width: 0,
            height: 0,
            label: None,
            favorite: None,
            source,
            wechat_md5_verified,
        },
    )
    .await
}

async fn list_all_cached_stickers(store: &dyn bridge_storage::BridgeStore) -> Vec<CachedSticker> {
    let Ok(rows) = store.list_kv_prefix(STICKER_KV_PREFIX).await else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for (_, raw) in rows {
        if let Ok(item) = serde_json::from_str::<CachedSticker>(&raw)
            && !item.deleted
            && resolve_media_file(&item.attachment_id).is_some()
        {
            out.push(item);
        }
    }
    out
}

fn sort_stickers(items: &mut [CachedSticker], recent_only: bool) {
    items.sort_by(|a, b| {
        if recent_only {
            b.last_used_at
                .cmp(&a.last_used_at)
                .then_with(|| b.use_count.cmp(&a.use_count))
                .then_with(|| b.created_at.cmp(&a.created_at))
        } else {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| b.last_used_at.cmp(&a.last_used_at))
                .then_with(|| b.use_count.cmp(&a.use_count))
                .then_with(|| b.created_at.cmp(&a.created_at))
        }
    });
}

fn extract_sticker_meta_from_inbox(msg: &InboxMessage) -> (Option<String>, usize, u32, u32, bool) {
    if let Some(xml) = extract_source_xml(msg.source.as_deref()) {
        if let Some(parsed) = bridge_core::parse_sticker_xml(&xml) {
            let md5 = normalize_md5(&parsed.md5);
            let len = if parsed.len > 0 {
                parsed.len
            } else {
                extract_xml_attr(&xml, "len").trim().parse().unwrap_or(0)
            };
            let verified = md5.is_some();
            return (md5, len, parsed.width, parsed.height, verified);
        }
        let md5 = normalize_md5(&extract_xml_attr(&xml, "md5"));
        let len = extract_xml_attr(&xml, "len").trim().parse().unwrap_or(0);
        if md5.is_some() {
            return (md5, len, 0, 0, true);
        }
    }
    if let Some(details_str) = msg.details.as_deref()
        && let Ok(details) = serde_json::from_str::<Value>(details_str)
    {
        let md5 = details
            .get("stickerMd5")
            .or_else(|| details.get("md5"))
            .and_then(Value::as_str)
            .and_then(normalize_md5);
        let len = details
            .get("totalLen")
            .or_else(|| details.get("size"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        if md5.is_some() {
            return (md5, len, 0, 0, true);
        }
    }
    (None, 0, 0, 0, false)
}

async fn sync_stickers_from_inbox(state: &WebUiState, limit: i64) -> (usize, usize) {
    let existing_keys: std::collections::HashSet<String> = state
        .store
        .list_kv_prefix(STICKER_KV_PREFIX)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(k, _)| k)
        .collect();

    let rows = match state.store.list_recent_inbox_stickers(limit).await {
        Ok(r) => r,
        Err(_) => return (0, existing_keys.len()),
    };

    let mut imported = 0usize;
    let mut seen_md5 = std::collections::HashSet::<String>::new();
    for row in rows {
        let Some(att_id) = row
            .attachment_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        else {
            continue;
        };
        let Some(path) = resolve_media_file(att_id) else {
            continue;
        };
        let Ok(bytes) = tokio::fs::read(&path).await else {
            continue;
        };
        if bytes.is_empty() || bytes.len() > MAX_STICKER_UPLOAD_BYTES {
            continue;
        }
        let (xml_md5, xml_len, width, height, xml_verified) = extract_sticker_meta_from_inbox(&row);
        let md5 = xml_md5.unwrap_or_else(|| md5_hex(&bytes));
        if !seen_md5.insert(md5.clone()) {
            continue;
        }
        let key = sticker_kv_key(&md5);
        let is_new = !existing_keys.contains(&key);
        let total_len = if xml_len > 0 { xml_len } else { bytes.len() };
        let verified = xml_verified || row.direction == "incoming";
        if record_cached_sticker(
            state.store.as_ref(),
            StickerRecordParams {
                md5: &md5,
                total_len,
                attachment_id: att_id,
                bytes: &bytes,
                width,
                height,
                label: None,
                favorite: None,
                source: "wechat",
                wechat_md5_verified: verified,
            },
        )
        .await
        .is_some()
            && is_new
        {
            imported += 1;
        }
    }
    let _ = state.store.set_kv(STICKER_INIT_KEY, "1").await;
    let total = list_all_cached_stickers(state.store.as_ref()).await.len();
    (imported, total)
}

#[derive(Deserialize)]
pub(super) struct StickersListQuery {
    pub(super) token: Option<String>,
    pub(super) q: Option<String>,
    pub(super) filter: Option<String>,
}

pub(super) async fn handle_stickers_list(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<StickersListQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let mut items = list_all_cached_stickers(state.store.as_ref()).await;
    if items.is_empty()
        && state
            .store
            .get_kv(STICKER_INIT_KEY)
            .await
            .ok()
            .flatten()
            .as_deref()
            != Some("1")
    {
        let _ = sync_stickers_from_inbox(&state, 300).await;
        items = list_all_cached_stickers(state.store.as_ref()).await;
    }
    let filter = q.filter.as_deref().unwrap_or("all");
    let query_lower = q
        .q
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    if filter == "favorites" {
        items.retain(|s| s.favorite);
    } else if filter == "recent" {
        items.retain(|s| s.last_used_at > 0);
    }
    if !query_lower.is_empty() {
        items.retain(|s| {
            s.label.to_ascii_lowercase().contains(&query_lower)
                || s.md5.contains(&query_lower)
        });
    }
    sort_stickers(&mut items, filter == "recent");
    Json(json!({
        "stickers": items,
        "total": items.len(),
    }))
    .into_response()
}

pub(super) async fn handle_stickers_sync_history(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let (imported, total) = sync_stickers_from_inbox(&state, 500).await;
    let mut items = list_all_cached_stickers(state.store.as_ref()).await;
    sort_stickers(&mut items, false);
    Json(json!({
        "ok": true,
        "imported": imported,
        "total": total,
        "stickers": items,
    }))
    .into_response()
}

pub(super) async fn handle_sticker_from_message(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "messageNotFound");
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "messageNotFound");
    }
    let msg_type = msg.msg_type.as_deref().unwrap_or("");
    if !matches!(msg_type, "emoji" | "sticker" | "image") {
        return error(StatusCode::BAD_REQUEST, "notStickerMessage");
    }

    let (att_id, bytes) = if let Some(existing_att) = msg
        .attachment_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && let Some(path) = resolve_media_file(existing_att)
        && let Ok(b) = tokio::fs::read(&path).await
        && !b.is_empty()
    {
        (existing_att.to_string(), b)
    } else if let Some((fetched_att, b, _)) = try_download_inbox_media_on_demand(&state, &msg).await
    {
        (fetched_att, b)
    } else {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    };

    if bytes.len() > MAX_STICKER_UPLOAD_BYTES {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "fileTooLarge");
    }
    let (xml_md5, xml_len, width, height, xml_verified) = extract_sticker_meta_from_inbox(&msg);
    let md5 = xml_md5.unwrap_or_else(|| md5_hex(&bytes));
    let total_len = if xml_len > 0 { xml_len } else { bytes.len() };
    let verified = xml_verified || (matches!(msg_type, "emoji" | "sticker") && msg.direction == "incoming");

    let Some(sticker) = record_cached_sticker(
        state.store.as_ref(),
        StickerRecordParams {
            md5: &md5,
            total_len,
            attachment_id: &att_id,
            bytes: &bytes,
            width,
            height,
            label: None,
            favorite: Some(true),
            source: "message",
            wechat_md5_verified: verified,
        },
    )
    .await
    else {
        return error(StatusCode::BAD_REQUEST, "unsupportedStickerFormat");
    };

    Json(json!({ "ok": true, "sticker": sticker })).into_response()
}

#[derive(Deserialize)]
pub(super) struct UploadStickerQuery {
    pub(super) token: Option<String>,
    pub(super) name: Option<String>,
    pub(super) label: Option<String>,
}

pub(super) async fn handle_sticker_upload(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<UploadStickerQuery>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let ct_ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or("").trim())
        .is_some_and(|s| s.eq_ignore_ascii_case("application/octet-stream"));
    if !ct_ok {
        return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "binaryRequired");
    }
    if body.is_empty() {
        return error(StatusCode::BAD_REQUEST, "emptyUpload");
    }
    if body.len() > MAX_STICKER_UPLOAD_BYTES {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "fileTooLarge");
    }
    let hint_name = q
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("sticker.gif");
    let (mime, ext) = detect_mime_and_ext(&body, Some(hint_name));
    if !is_supported_sticker_mime(mime) {
        return error(StatusCode::BAD_REQUEST, "unsupportedStickerFormat");
    }

    let md5 = md5_hex(&body);
    let key = sticker_kv_key(&md5);
    if let Ok(Some(raw)) = state.store.get_kv(&key).await
        && let Ok(mut existing) = serde_json::from_str::<CachedSticker>(&raw)
        && resolve_media_file(&existing.attachment_id).is_some()
    {
        existing.deleted = false;
        existing.favorite = true;
        if let Some(lbl) = q.label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            existing.label = lbl.chars().take(80).collect();
        }
        if let Ok(s) = serde_json::to_string(&existing) {
            let _ = state.store.set_kv(&key, &s).await;
        }
        return Json(json!({ "ok": true, "sticker": existing })).into_response();
    }

    let clean_name = hint_name
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("sticker-{}.{ext}", &md5[..8]));
    let att_id = match cache_telegram_media(state.store.as_ref(), &body, &clean_name, "emoji").await
    {
        Ok(id) => id,
        Err(err) => return internal_err(err),
    };

    let default_label = q.label.as_deref().map(str::trim).filter(|s| !s.is_empty()).or_else(|| {
        clean_name
            .rsplit_once('.')
            .map(|(stem, _)| stem)
            .filter(|stem| !stem.is_empty() && !stem.starts_with("sticker-"))
    });

    let Some(sticker) = record_cached_sticker(
        state.store.as_ref(),
        StickerRecordParams {
            md5: &md5,
            total_len: body.len(),
            attachment_id: &att_id,
            bytes: &body,
            width: 0,
            height: 0,
            label: default_label,
            favorite: Some(true),
            source: "upload",
            wechat_md5_verified: false,
        },
    )
    .await
    else {
        return error(StatusCode::BAD_REQUEST, "unsupportedStickerFormat");
    };

    Json(json!({ "ok": true, "sticker": sticker })).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PatchStickerBody {
    pub(super) favorite: Option<bool>,
    pub(super) label: Option<String>,
}

pub(super) async fn handle_sticker_patch(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(md5_raw): AxumPath<String>,
    Query(auth): Query<TokenOnly>,
    Json(body): Json<PatchStickerBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(md5) = normalize_md5(&md5_raw) else {
        return error(StatusCode::BAD_REQUEST, "invalidMd5");
    };
    let key = sticker_kv_key(&md5);
    let Ok(Some(raw)) = state.store.get_kv(&key).await else {
        return error(StatusCode::NOT_FOUND, "stickerNotFound");
    };
    let Ok(mut sticker) = serde_json::from_str::<CachedSticker>(&raw) else {
        return error(StatusCode::NOT_FOUND, "stickerNotFound");
    };
    if sticker.deleted {
        return error(StatusCode::NOT_FOUND, "stickerNotFound");
    }
    if let Some(fav) = body.favorite {
        sticker.favorite = fav;
    }
    if let Some(lbl) = body.label {
        sticker.label = lbl.trim().chars().take(80).collect();
    }
    if let Ok(serialized) = serde_json::to_string(&sticker)
        && let Err(err) = state.store.set_kv(&key, &serialized).await
    {
        return internal_err(err);
    }
    Json(json!({ "ok": true, "sticker": sticker })).into_response()
}

pub(super) async fn handle_sticker_delete(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(md5_raw): AxumPath<String>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(md5) = normalize_md5(&md5_raw) else {
        return error(StatusCode::BAD_REQUEST, "invalidMd5");
    };
    let key = sticker_kv_key(&md5);
    if let Ok(Some(raw)) = state.store.get_kv(&key).await
        && let Ok(mut sticker) = serde_json::from_str::<CachedSticker>(&raw)
    {
        sticker.deleted = true;
        sticker.favorite = false;
        if let Ok(serialized) = serde_json::to_string(&sticker) {
            let _ = state.store.set_kv(&key, &serialized).await;
        }
    }
    Json(json!({ "ok": true, "md5": md5 })).into_response()
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SendStickerBody {
    pub(super) wx_id: String,
    pub(super) md5: String,
    pub(super) request_id: Option<String>,
}

pub(super) async fn handle_sticker_send(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<SendStickerBody>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let wx_id = req.wx_id.trim();
    if wx_id.is_empty() || wx_id.len() > 200 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Some(md5) = normalize_md5(&req.md5) else {
        return error(StatusCode::BAD_REQUEST, "invalidMd5");
    };
    let Some(request_id) = req
        .request_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_string)
    else {
        return error(StatusCode::BAD_REQUEST, "requestIdRequired");
    };
    let Ok(Some(session)) = state.store.get_session().await else {
        return error(StatusCode::CONFLICT, "wechatOffline");
    };
    if session.wxid.trim().is_empty() {
        return error(StatusCode::CONFLICT, "wechatOffline");
    }
    let key = sticker_kv_key(&md5);
    let Ok(Some(raw)) = state.store.get_kv(&key).await else {
        return error(StatusCode::NOT_FOUND, "stickerNotFound");
    };
    let Ok(mut sticker) = serde_json::from_str::<CachedSticker>(&raw) else {
        return error(StatusCode::NOT_FOUND, "stickerNotFound");
    };
    if sticker.deleted {
        return error(StatusCode::NOT_FOUND, "stickerNotFound");
    }
    let local_bytes = resolve_media_file(&sticker.attachment_id)
        .and_then(|p| std::fs::read(p).ok())
        .filter(|b| !b.is_empty());

    let signature = fingerprint(&json!([session.wxid, wx_id, md5]));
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

    // Fast path: send directly by WeChat MD5 + TotalLen without re-uploading bytes!
    // Automatically fall back to `send_emoji_bytes` if the sticker hasn't been seen by WeChat yet
    // or if MD5 fast-send fails.
    let mut receipt_res = if sticker.wechat_md5_verified && sticker.total_len > 0 {
        state
            .wx
            .send_emoji(&session.wxid, wx_id, &sticker.md5, sticker.total_len)
            .await
    } else {
        Err(anyhow::anyhow!("md5 not yet verified on WeChat"))
    };

    if receipt_res.is_err() {
        if let Some(ref bytes) = local_bytes {
            receipt_res = state
                .wx
                .send_emoji_bytes(&session.wxid, wx_id, bytes)
                .await;
        } else if !sticker.wechat_md5_verified && sticker.total_len > 0 {
            receipt_res = state
                .wx
                .send_emoji(&session.wxid, wx_id, &sticker.md5, sticker.total_len)
                .await;
        }
    }

    let (receipt, clearly_rejected) = match receipt_res {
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
            let rejected = !uncertain && (em.contains("failed (") || em.contains("rejected by "));
            tracing::warn!(error = %e, md5 = %sticker.md5, rejected, "SendEmoji submission failed");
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

    let now = Utc::now().timestamp();
    if confirmed {
        sticker.wechat_md5_verified = true;
        sticker.use_count = sticker.use_count.saturating_add(1);
        sticker.last_used_at = now;
        if let Ok(serialized) = serde_json::to_string(&sticker) {
            let _ = state.store.set_kv(&key, &serialized).await;
        }
    }

    let is_room_target = wx_id.ends_with("@chatroom") || wx_id.ends_with("@im.chatroom");
    let self_name = if !session.nickname.trim().is_empty() {
        session.nickname.clone()
    } else if is_room_target
        && let Ok(Some(member)) = state.store.get_room_member(wx_id, &session.wxid).await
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
        now
    };
    let client_id = receipt
        .client_msg_id
        .filter(|id| *id > 0)
        .or_else(|| (receipt.msg_id > 0).then_some(receipt.msg_id));
    let details = json!({
        "origin": "webui",
        "clientMsgId": client_id,
        "createTime": ts_sec,
        "stickerMd5": sticker.md5,
        "totalLen": sticker.total_len,
        "mime": sticker.mime,
    });
    let source = json!({
        "MsgType": 47,
        "AppType": 0,
        "ClientMsgId": client_id.map(|n| n.to_string()),
        "MsgId": receipt.msg_id.to_string(),
        "CreateTime": ts_sec,
        "FromUserName": session.wxid,
        "ToUserName": wx_id,
        "NewMsgId": receipt.new_msg_id,
    });

    let mut msg = InboxMessage {
        id: 0,
        request_id: Some(request_id.clone()),
        wxid: wx_id.to_string(),
        remote_id: confirmed.then_some(receipt.new_msg_id),
        sender_id: Some(session.wxid.clone()),
        sender_name: Some(self_name),
        body: String::new(),
        direction: "outgoing".into(),
        msg_type: Some("emoji".into()),
        status: if confirmed {
            "submitted"
        } else if clearly_rejected {
            "failed"
        } else {
            "unknown"
        }
        .into(),
        timestamp: ts_sec,
        attachment_id: Some(sticker.attachment_id.clone()),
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
            let _ = state.store.complete_send(&request_id, &id.to_string()).await;
            if confirmed && state.telegram.is_some() {
                let result = sync_message(&state, id, false).await;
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
            tracing::error!(error = %e, "failed to save outbound sticker message to inbox");
            if !confirmed {
                let _ = state.store.release_send(&request_id).await;
            }
            internal_err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_hex_matches_known_digest() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"hello"), "5d41402abc4b2a76b9719d911017c592");
    }

    #[test]
    fn normalize_md5_validates_hex_and_length() {
        assert_eq!(
            normalize_md5("  5D41402ABC4B2A76B9719D911017C592 "),
            Some("5d41402abc4b2a76b9719d911017c592".into())
        );
        assert_eq!(normalize_md5("too-short"), None);
        assert_eq!(normalize_md5("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"), None);
    }
}
