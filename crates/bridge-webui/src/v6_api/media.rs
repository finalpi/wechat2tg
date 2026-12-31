use super::*;

/// Maximum single-file download size for disk-streamed WebUI & MCP attachment downloads (2 GiB).
const MAX_STREAMING_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

async fn read_file_head_and_len(path: &std::path::Path) -> Option<(Vec<u8>, u64)> {
    use tokio::io::AsyncReadExt;

    let mut file = tokio::fs::File::open(path).await.ok()?;
    let len = file.metadata().await.ok()?.len();
    if len == 0 {
        return None;
    }
    let mut head = vec![0u8; len.min(4096) as usize];
    file.read_exact(&mut head).await.ok()?;
    Some((head, len))
}

pub(super) fn webui_media_dir() -> PathBuf {
    let storage_root = std::env::var("STORAGE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("storage"));
    storage_root.join("webui-media")
}

pub(super) fn is_strict_media_uuid(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'-')
        && uuid::Uuid::parse_str(id).is_ok()
}

pub(super) fn resolve_media_file(att_id: &str) -> Option<PathBuf> {
    // Strictly allow only UUID-shaped media IDs (never `.meta.json`, `.thumb.jpg`, or arbitrary files).
    if !is_strict_media_uuid(att_id) {
        return None;
    }
    let media_candidate = webui_media_dir().join(att_id);
    if media_candidate.is_file() {
        return Some(media_candidate);
    }
    let save_root = std::env::var("SAVE_FILES_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("save-files"));
    let legacy_candidate = save_root.join(att_id);
    if legacy_candidate.is_file() {
        return Some(legacy_candidate);
    }
    None
}

pub(super) async fn read_media_meta(state: &WebUiState, att_id: &str) -> Option<Value> {
    let meta_path = webui_media_dir().join(format!("{att_id}.meta.json"));
    if let Ok(bytes) = tokio::fs::read(&meta_path).await
        && let Ok(meta) = serde_json::from_slice(&bytes)
    {
        return Some(meta);
    }
    state.store.get_legacy_media(att_id).await.ok().flatten()
}

pub(super) fn detect_mime_and_ext(bytes: &[u8], hint_name: Option<&str>) -> (&'static str, &'static str) {
    let hint_lower = hint_name.map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    if bytes.starts_with(b"\xFF\xD8\xFF") {
        return ("image/jpeg", "jpg");
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
        return ("image/png", "png");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return ("image/gif", "gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return ("image/webp", "webp");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return ("audio/wav", "wav");
    }
    if bytes.starts_with(b"fLaC") {
        return ("audio/flac", "flac");
    }
    if bytes.starts_with(b"\x1A\x45\xDF\xA3") {
        // EBML covers both Matroska (.mkv) and WebM (video or audio). Avoid misclassifying
        // `.mkv` or video `.webm` streams as `audio/webm` (`v6:src/webui/media.ts:18-26`).
        let probe = &bytes[..bytes.len().min(4096)];
        let has_video_codec = [b"V_VP8".as_slice(), b"V_VP9", b"V_AV1", b"V_MPEG", b"V_THEORA"]
            .iter()
            .any(|needle| probe.windows(needle.len()).any(|w| w == *needle));
        if hint_lower.ends_with(".mkv") {
            return ("application/octet-stream", "mkv");
        }
        if has_video_codec {
            return (
                "application/octet-stream",
                if hint_lower.ends_with(".webm") {
                    "webm"
                } else {
                    "mkv"
                },
            );
        }
        if hint_lower.ends_with(".webm") {
            return ("audio/webm", "webm");
        }
        return ("application/octet-stream", "bin");
    }
    if bytes.starts_with(b"OggS") {
        return ("audio/ogg", "ogg");
    }
    if bytes.starts_with(b"ID3") {
        return ("audio/mpeg", "mp3");
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xF0) == 0xF0 {
        if hint_lower.ends_with(".aac") {
            return ("audio/aac", "aac");
        }
        if (bytes[1] & 0x06) == 0 {
            return ("audio/aac", "aac");
        }
        return ("audio/mpeg", "mp3");
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        return ("audio/mpeg", "mp3");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"M4A " || brand == b"M4B " || hint_lower.ends_with(".m4a") {
            return ("audio/mp4", "m4a");
        }
        return ("video/mp4", "mp4");
    }
    if bytes.starts_with(b"%PDF-") {
        return ("application/pdf", "pdf");
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return ("application/zip", "zip");
    }
    if !hint_lower.is_empty() {
        if hint_lower.ends_with(".jpg") || hint_lower.ends_with(".jpeg") {
            return ("image/jpeg", "jpg");
        }
        if hint_lower.ends_with(".png") {
            return ("image/png", "png");
        }
        if hint_lower.ends_with(".gif") {
            return ("image/gif", "gif");
        }
        if hint_lower.ends_with(".webp") {
            return ("image/webp", "webp");
        }
        if hint_lower.ends_with(".mp4") {
            return ("video/mp4", "mp4");
        }
        if hint_lower.ends_with(".m4a") {
            return ("audio/mp4", "m4a");
        }
        if hint_lower.ends_with(".webm") {
            return ("audio/webm", "webm");
        }
        if hint_lower.ends_with(".wav") {
            return ("audio/wav", "wav");
        }
        if hint_lower.ends_with(".aac") {
            return ("audio/aac", "aac");
        }
        if hint_lower.ends_with(".flac") {
            return ("audio/flac", "flac");
        }
        if hint_lower.ends_with(".ogg") || hint_lower.ends_with(".oga") {
            return ("audio/ogg", "ogg");
        }
        if hint_lower.ends_with(".mp3") {
            return ("audio/mpeg", "mp3");
        }
        if hint_lower.ends_with(".pdf") {
            return ("application/pdf", "pdf");
        }
        if hint_lower.ends_with(".txt") || hint_lower.ends_with(".md") || hint_lower.ends_with(".log")
        {
            return ("text/plain; charset=utf-8", "txt");
        }
    }
    ("application/octet-stream", "bin")
}

#[derive(Debug, Deserialize)]
pub(super) struct UploadMediaQuery {
    pub(super) name: Option<String>,
    #[serde(rename = "type")]
    pub(super) kind: Option<String>,
    pub(super) token: Option<String>,
}

pub(super) async fn handle_media_upload(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<UploadMediaQuery>,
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
    if q.name
        .as_ref()
        .is_some_and(|name| name.chars().count() > 240)
    {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    if q.kind
        .as_deref()
        .is_some_and(|k| !matches!(k, "auto" | "voice"))
    {
        return error(StatusCode::BAD_REQUEST, "invalidMediaType");
    }
    if body.len() > 50 * 1024 * 1024 {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "mediaTooLarge");
    }
    if body.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "emptyMedia" })),
        )
            .into_response();
    }
    let dir = webui_media_dir();
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        return internal_err(e.into());
    }
    let att_id = uuid::Uuid::new_v4().to_string();
    let (mime, ext) = detect_mime_and_ext(&body, q.name.as_deref());
    if q.kind.as_deref() == Some("voice") && !mime.starts_with("audio/") {
        return error(StatusCode::BAD_REQUEST, "invalidVoiceFormat");
    }
    let file_name = q
        .name
        .as_deref()
        .map(|s| {
            s.trim()
                .chars()
                .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '\0' | '"' | '<' | '>' | '|'))
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{att_id}.{ext}"));
    let kind = match q.kind.as_deref() {
        Some("voice") => "voice",
        _ if mime == "image/gif" || file_name.to_ascii_lowercase().ends_with(".gif") => "emoji",
        _ if mime.starts_with("image/") => "image",
        _ if mime.starts_with("video/") => "video",
        _ if mime.starts_with("audio/") => "audio",
        _ => "file",
    };
    if let Err(e) = tokio::fs::write(dir.join(&att_id), &body).await {
        return internal_err(e.into());
    }
    match persist_metadata(
        state.store.as_ref(),
        &att_id,
        &body,
        &file_name,
        kind,
        mime,
    )
    .await
    {
        Ok(meta) => (StatusCode::CREATED, Json(meta)).into_response(),
        Err(e) => {
            let _ = tokio::fs::remove_file(dir.join(&att_id)).await;
            internal_err(e)
        }
    }
}

/// Attempts an on-demand WeChat media download from a stored `inbox.source` JSON payload
/// (compatible with both Node `v6` and Rust `source` rows) and caches it to `webui-media/`.
pub(super) async fn try_download_inbox_media_on_demand(
    state: &WebUiState,
    msg: &InboxMessage,
) -> Option<(String, Vec<u8>, String)> {
    let session = state.store.get_session().await.ok()??;
    let src_str = msg.source.as_deref()?;
    let src: Value = serde_json::from_str(src_str).unwrap_or(Value::Null);
    let xml = extract_source_xml(Some(src_str))?;
    let raw_msg_id = src
        .get("MsgId")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    let raw_kind = msg.msg_type.as_deref().unwrap_or("file");
    let kind = if matches!(raw_kind, "app" | "unknown" | "text")
        && (xml.contains("<finderFeed") || xml.contains("<finderLive"))
    {
        "video_account"
    } else {
        raw_kind
    };

    let (bytes, suggested_name) = match kind {
        "image" => {
            let aes_key = extract_xml_attr(&xml, "aeskey");
            let big_url = extract_xml_attr(&xml, "cdnbigimgurl");
            let mid_url = extract_xml_attr(&xml, "cdnmidimgurl");
            let hd_len: u64 = extract_xml_attr(&xml, "hdlength").parse().unwrap_or(0);
            let mid_len: u64 = extract_xml_attr(&xml, "length").parse().unwrap_or(0);
            let tp_url = extract_xml_attr(&xml, "tphdurl");
            let tp_url = if tp_url.is_empty() {
                extract_xml_attr(&xml, "tpurl")
            } else {
                tp_url
            };
            let tp_auth = extract_xml_attr(&xml, "tpauthkey");
            let mut res: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("no image source"));
            if !tp_url.is_empty() {
                res = state
                    .wx
                    .download_tp_media(&tp_url, &tp_auth, &aes_key, false)
                    .await;
            }
            if res.is_err() && !aes_key.is_empty() && !big_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_image(&session.wxid, &aes_key, &big_url)
                    .await;
                if res.is_err() {
                    res = state
                        .wx
                        .cdn_download_media(&session.wxid, 2, &aes_key, &big_url, hd_len.max(mid_len), "")
                        .await;
                }
            }
            if res.is_err() {
                let to_target = if msg.wxid.ends_with("@chatroom") || msg.wxid.ends_with("@im.chatroom") || msg.direction == "outgoing" {
                    msg.wxid.as_str()
                } else {
                    session.wxid.as_str()
                };
                res = state
                    .wx
                    .download_image(&session.wxid, to_target, raw_msg_id, hd_len.max(mid_len))
                    .await;
                if res.is_err() && to_target != msg.wxid.as_str() {
                    res = state
                        .wx
                        .download_image(&session.wxid, &msg.wxid, raw_msg_id, hd_len.max(mid_len))
                        .await;
                }
            }
            if res.is_err() && !aes_key.is_empty() && !mid_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_image(&session.wxid, &aes_key, &mid_url)
                    .await;
                if res.is_err() {
                    res = state
                        .wx
                        .cdn_download_media(&session.wxid, 2, &aes_key, &mid_url, mid_len, "")
                        .await;
                }
            }
            (res.ok()?, format!("image-{}.jpg", msg.id))
        }
        "emoji" | "sticker" => {
            let parsed = bridge_core::parse_sticker_xml(&xml);
            let md5 = parsed
                .as_ref()
                .map(|p| p.md5.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| extract_xml_attr(&xml, "md5"));
            let cdn_url = parsed
                .as_ref()
                .map(|p| p.cdn_url.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| extract_xml_attr(&xml, "cdnurl"));
            let encrypt_url = parsed
                .as_ref()
                .map(|p| p.encrypt_url.clone())
                .unwrap_or_default();
            let aes_key = parsed
                .as_ref()
                .map(|p| p.aes_key.clone())
                .unwrap_or_default();
            let tp_url = parsed
                .as_ref()
                .map(|p| p.tp_url.clone())
                .unwrap_or_default();
            let tp_auth = parsed
                .as_ref()
                .map(|p| p.auth_key.clone())
                .unwrap_or_default();
            let extern_url = parsed
                .as_ref()
                .map(|p| p.extern_url.clone())
                .unwrap_or_default();
            let thumb_url = parsed
                .as_ref()
                .map(|p| p.thumb_url.clone())
                .unwrap_or_default();
            let bytes = state
                .wx
                .download_emoji_candidates(
                    &session.wxid,
                    &md5,
                    &cdn_url,
                    &encrypt_url,
                    &aes_key,
                    &tp_url,
                    &tp_auth,
                    &extern_url,
                    &thumb_url,
                )
                .await
                .ok()?;
            (bytes, format!("emoji-{}.gif", msg.id))
        }
        "voice" => {
            let buf_id = extract_xml_attr(&xml, "bufid");
            let length: u64 = extract_xml_attr(&xml, "length").parse().unwrap_or(0);
            let from_user = msg
                .sender_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    src.get("FromUserName")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                })
                .unwrap_or(&msg.wxid);
            let raw_voice = match state
                .wx
                .download_voice(&session.wxid, from_user, raw_msg_id, &buf_id, length)
                .await
            {
                Ok(b) if !b.is_empty() => b,
                _ if from_user != msg.wxid.as_str() => state
                    .wx
                    .download_voice(&session.wxid, &msg.wxid, raw_msg_id, &buf_id, length)
                    .await
                    .ok()?,
                _ => return None,
            };
            let ogg = state.media.wechat_voice_to_ogg(&raw_voice).await.ok()?;
            (ogg, format!("voice-{}.ogg", msg.id))
        }
        "video" => {
            let length: u64 = extract_xml_attr(&xml, "length").parse().unwrap_or(0);
            let aes_key = extract_xml_attr(&xml, "aeskey");
            let cdn_url = extract_xml_attr(&xml, "cdnvideourl");
            let tp_url = extract_xml_attr(&xml, "tpvideourl");
            let tp_auth = extract_xml_attr(&xml, "tpauthkey");
            let mut res: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("no video source"));
            if !tp_url.is_empty() {
                res = state
                    .wx
                    .download_tp_media(&tp_url, &tp_auth, &aes_key, false)
                    .await;
            }
            if res.is_err() {
                let to_target = if msg.wxid.ends_with("@chatroom") || msg.wxid.ends_with("@im.chatroom") || msg.direction == "outgoing" {
                    msg.wxid.as_str()
                } else {
                    session.wxid.as_str()
                };
                res = state
                    .wx
                    .download_video(&session.wxid, to_target, raw_msg_id, length)
                    .await;
                if res.is_err() && to_target != msg.wxid.as_str() {
                    res = state
                        .wx
                        .download_video(&session.wxid, &msg.wxid, raw_msg_id, length)
                        .await;
                }
            }
            if res.is_err() && !aes_key.is_empty() && !cdn_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_media(&session.wxid, 4, &aes_key, &cdn_url, length, "")
                    .await;
            }
            (res.ok()?, format!("video-{}.mp4", msg.id))
        }
        "file" => {
            let app = bridge_core::parse_app_msg(&xml)?;
            // Match `v6:media.ts:11` (`MAX_DOWNLOAD_BYTES = 256 MiB`) for buffered on-demand WebUI/MCP downloads.
            if app.total_len > 256 * 1024 * 1024 {
                return None;
            }
            let mut res: anyhow::Result<Vec<u8>> = Err(anyhow::anyhow!("no file source"));
            if !app.tp_url.is_empty() {
                res = state
                    .wx
                    .download_tp_media(&app.tp_url, &app.tp_auth_key, &app.aes_key, false)
                    .await;
            }
            if res.is_err() && (!app.attach_id.is_empty() || msg.remote_id.is_some()) {
                res = state
                    .wx
                    .download_file_v6(
                        &session.wxid,
                        &msg.wxid,
                        raw_msg_id,
                        msg.remote_id.as_deref().unwrap_or(""),
                        &xml,
                        &app.attach_id,
                        app.total_len,
                    )
                    .await;
            }
            if res.is_err() && !app.aes_key.is_empty() && !app.cdn_attach_url.is_empty() {
                res = state
                    .wx
                    .cdn_download_media(
                        &session.wxid,
                        8,
                        &app.aes_key,
                        &app.cdn_attach_url,
                        app.total_len,
                        &app.md5,
                    )
                    .await;
            }
            let bytes = res.ok()?;
            let name = if app.title.is_empty() {
                format!("file-{}.bin", msg.id)
            } else {
                app.title
            };
            (bytes, name)
        }
        "video_account" | "video_channel" => {
            voice_channels::download_video_account_media_on_demand(state, msg, &xml, &session.wxid)
                .await?
        }
        _ => return None,
    };

    if bytes.is_empty() {
        return None;
    }
    let dir = webui_media_dir();
    let _ = tokio::fs::create_dir_all(&dir).await;
    let att_id = uuid::Uuid::new_v4().to_string();
    tokio::fs::write(dir.join(&att_id), &bytes).await.ok()?;
    let (mime, _) = detect_mime_and_ext(&bytes, Some(&suggested_name));
    persist_metadata(
        state.store.as_ref(),
        &att_id,
        &bytes,
        &suggested_name,
        kind,
        mime,
    )
    .await
    .ok()?;
    let mut updated = msg.clone();
    updated.attachment_id = Some(att_id.clone());
    let _ = state.store.insert_inbox_message(&updated).await;
    Some((att_id, bytes, suggested_name))
}

/// Extracts an XML attribute value tolerating whitespace around `=` (e.g. `cdnurl = "..."`).
pub(super) fn extract_xml_attr(xml: &str, attr: &str) -> String {
    let lower_xml = xml.to_ascii_lowercase();
    let lower_attr = attr.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower_xml[search_from..].find(&lower_attr) {
        let pos = search_from + rel;
        let prev_ok = pos == 0
            || !xml.as_bytes()[pos - 1].is_ascii_alphanumeric() && xml.as_bytes()[pos - 1] != b'_';
        let after_name = &xml[pos + lower_attr.len()..];
        let trimmed = after_name.trim_start();
        if prev_ok && let Some(after_eq) = trimmed.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            if let Some(quote) = after_eq.chars().next()
                && (quote == '"' || quote == '\'')
            {
                let rest = &after_eq[1..];
                if let Some(end) = rest.find(quote) {
                    return rest[..end].replace("&amp;", "&");
                }
            }
        }
        search_from = pos + lower_attr.len();
    }
    String::new()
}

/// Disk-streamed on-demand WeChat file download for WebUI & MCP (`<= 2 GiB`, zero full-file RAM buffer).
async fn try_stream_inbox_file_to_disk(state: &WebUiState, msg: &InboxMessage) -> Option<Value> {
    use tokio::io::AsyncWriteExt;

    let session = state.store.get_session().await.ok()??;
    let src_str = msg.source.as_deref()?;
    let src: Value = serde_json::from_str(src_str).unwrap_or(Value::Null);
    let xml = extract_source_xml(Some(src_str))?;
    let app = bridge_core::parse_app_msg(&xml)?;
    if app.total_len > MAX_STREAMING_DOWNLOAD_BYTES {
        return None;
    }
    let raw_msg_id = src
        .get("MsgId")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);

    let dir = webui_media_dir();
    tokio::fs::create_dir_all(&dir).await.ok()?;
    let att_id = uuid::Uuid::new_v4().to_string();
    let part_path = dir.join(format!("{att_id}.part"));
    let final_path = dir.join(&att_id);

    let mut ok = false;
    if !app.tp_url.is_empty()
        && let Ok(n) = state
            .wx
            .download_tp_media_to_file(&app.tp_url, &app.tp_auth_key, &app.aes_key, false, &part_path)
            .await
        && n > 0
    {
        ok = true;
    }
    if !ok && (!app.attach_id.is_empty() || msg.remote_id.is_some()) {
        if let Ok(n) = state
            .wx
            .download_file_message_to_file(
                &session.wxid,
                &msg.wxid,
                raw_msg_id,
                msg.remote_id.as_deref().unwrap_or(""),
                &xml,
                &part_path,
            )
            .await
            && n > 0
        {
            ok = true;
        }
        if !ok && !app.attach_id.is_empty() {
            let _ = tokio::fs::remove_file(&part_path).await;
            if let Ok(mut file) = tokio::fs::File::create(&part_path).await {
                let res = state
                    .wx
                    .stream_attachment_with_meta(
                        &session.wxid,
                        &msg.wxid,
                        msg.remote_id.as_deref().unwrap_or(""),
                        &app.attach_id,
                        app.total_len,
                        &mut file,
                    )
                    .await;
                if res.is_ok()
                    && file.flush().await.is_ok()
                    && tokio::fs::metadata(&part_path)
                        .await
                        .is_ok_and(|m| m.len() > 0)
                {
                    ok = true;
                }
            }
        }
    }
    if !ok && !app.aes_key.is_empty() && !app.cdn_attach_url.is_empty() {
        let _ = tokio::fs::remove_file(&part_path).await;
        if let Ok(n) = state
            .wx
            .cdn_download_record_item_to_file(
                &session.wxid,
                8,
                &app.aes_key,
                &app.cdn_attach_url,
                "",
                app.total_len,
                &app.md5,
                &part_path,
                MAX_STREAMING_DOWNLOAD_BYTES,
            )
            .await
            && n > 0
        {
            ok = true;
        }
    }

    if !ok {
        let _ = tokio::fs::remove_file(&part_path).await;
        return None;
    }
    if tokio::fs::rename(&part_path, &final_path).await.is_err() {
        let _ = tokio::fs::remove_file(&part_path).await;
        return None;
    }

    let name = if app.title.trim().is_empty() {
        format!("file-{}.bin", msg.id)
    } else {
        app.title
    };
    let meta = match persist_metadata_from_file(
        state.store.as_ref(),
        &att_id,
        &final_path,
        &name,
        "file",
    )
    .await
    {
        Ok(m) => m,
        Err(_) => {
            let _ = tokio::fs::remove_file(&final_path).await;
            return None;
        }
    };

    let mut updated = msg.clone();
    updated.attachment_id = Some(att_id.clone());
    let _ = state.store.insert_inbox_message(&updated).await;

    Some(json!({
        "id": att_id,
        "name": name,
        "kind": "file",
        "mime": meta["mime"],
        "size": meta["size"],
    }))
}

pub(super) async fn handle_media_message(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    }
    let kind = match msg.msg_type.as_deref().unwrap_or("file") {
        "sticker" => "emoji",
        "video_channel" => "video_account",
        other => other,
    };
    if let Some(att_id) = msg
        .attachment_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && let Some(candidate) = resolve_media_file(att_id)
        && let Some((head, size)) = read_file_head_and_len(&candidate).await
    {
        let meta = read_media_meta(&state, att_id).await;
        let details_title = msg
            .details
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|d| d.get("title").and_then(Value::as_str).map(String::from));
        let hint_name = meta
            .as_ref()
            .and_then(|m| m.get("name").and_then(Value::as_str).map(String::from))
            .or(details_title)
            .or_else(|| {
                (!msg.body.trim().is_empty() && !msg.body.starts_with('['))
                    .then(|| msg.body.clone())
            });
        let (mime, ext) = detect_mime_and_ext(&head, hint_name.as_deref());
        let name = hint_name.unwrap_or_else(|| format!("{kind}-{id}.{ext}"));
        return Json(json!({
            "id": att_id,
            "name": name,
            "kind": kind,
            "mime": mime,
            "size": size,
        }))
        .into_response();
    }

    // Enforce streaming cap (`MAX_STREAMING_DOWNLOAD_BYTES = 2 GiB`) -> HTTP 413 `downloadTooLarge`.
    if msg.msg_type.as_deref() == Some("file")
        && let Some(xml) = extract_source_xml(msg.source.as_deref())
        && let Some(app) = bridge_core::parse_app_msg(&xml)
        && app.total_len > MAX_STREAMING_DOWNLOAD_BYTES
    {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "downloadTooLarge");
    }

    // Stream WeChat file messages directly to disk (supports large files up to 2 GiB with ~64 KiB RAM).
    if msg.msg_type.as_deref() == Some("file")
        && let Some(meta) = try_stream_inbox_file_to_disk(&state, &msg).await
    {
        return Json(meta).into_response();
    }

    // On-demand fallback download from wx2tg-server via stored `source` XML for images/videos/voice/etc.
    if let Some((att_id, bytes, name)) = try_download_inbox_media_on_demand(&state, &msg).await {
        let (mime, _) = detect_mime_and_ext(&bytes, Some(&name));
        return Json(json!({
            "id": att_id,
            "name": name,
            "kind": kind,
            "mime": mime,
            "size": bytes.len(),
        }))
        .into_response();
    }

    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "mediaMissing" })),
    )
        .into_response()
}

pub(super) async fn handle_media_by_id(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(candidate) = resolve_media_file(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    binary::file_response(&state, &headers, &id, candidate).await
}

pub(super) async fn handle_media_thumbnail(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Some(candidate) = resolve_media_file(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "thumbnailUnavailable" })),
        )
            .into_response();
    };
    let meta = read_media_meta(&state, &id).await;
    let is_video = meta
        .as_ref()
        .and_then(|m| m["kind"].as_str())
        .is_some_and(|k| k == "video")
        || meta
            .as_ref()
            .and_then(|m| m["mime"].as_str())
            .is_some_and(|m| m.starts_with("video/"));
    if meta.is_some() && !is_video {
        return error(StatusCode::NOT_FOUND, "thumbnailUnavailable");
    }
    let lock = {
        let mut locks = state.thumbnail_locks.lock().await;
        if locks.len() > 256 {
            locks.retain(|_, v| Arc::strong_count(v) > 1);
        }
        Arc::clone(
            locks
                .entry(id.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    };
    let _per_id_guard = lock.lock().await;
    let thumb_path = webui_media_dir().join(format!("{id}.thumb.jpg"));
    if !thumb_path.is_file() {
        let tmp_path = webui_media_dir().join(format!("{id}.{}.thumb.jpg", uuid::Uuid::new_v4()));
        if state
            .media
            .extract_video_thumbnail_file(&candidate, &tmp_path)
            .await
            .is_err()
        {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "thumbnailUnavailable" })),
            )
                .into_response();
        }
        let _ = tokio::fs::rename(&tmp_path, &thumb_path).await;
    }
    match tokio::fs::read(&thumb_path).await {
        Ok(bytes) if !bytes.is_empty() => {
            let etag = format!("\"thumb-{id}-{}\"", bytes.len());
            if headers
                .get(header::IF_NONE_MATCH)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.trim() == etag || v.split(',').any(|part| part.trim() == etag))
            {
                let mut resp = StatusCode::NOT_MODIFIED.into_response();
                resp.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=86400, immutable"),
                );
                if let Ok(v) = HeaderValue::from_str(&etag) {
                    resp.headers_mut().insert(header::ETAG, v);
                }
                return resp;
            }
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=86400, immutable"),
            );
            if let Ok(v) = HeaderValue::from_str(&etag) {
                resp.headers_mut().insert(header::ETAG, v);
            }
            resp
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "thumbnailUnavailable" })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct TranscriptMediaQuery {
    #[allow(dead_code)]
    pub(super) path: Option<String>,
    pub(super) id: String,
    pub(super) token: Option<String>,
}

pub(super) async fn handle_media_transcript(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(msg_id): AxumPath<i64>,
    Query(q): Query<TranscriptMediaQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let path = q.path.as_deref().unwrap_or("root");
    let valid_path = path == "root"
        || (!path.is_empty()
            && path.len() <= 80
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')));
    let valid_id = !q.id.is_empty()
        && q.id.len() <= 128
        && q.id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_path || !valid_id {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(msg_id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    let Some(app) = bridge_core::parse_app_msg(&xml) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    let Some(rec) = select_transcript(&app.record_item, path) else {
        return error(StatusCode::NOT_FOUND, "mediaMissing");
    };
    let Some(att) = rec
        .attachments
        .iter()
        .find(|a| a.id == q.id || a.data_id == q.id)
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    // Enforce streaming cap (`MAX_STREAMING_DOWNLOAD_BYTES = 2 GiB`) before downloading.
    if att.data_len > MAX_STREAMING_DOWNLOAD_BYTES {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "downloadTooLarge");
    }

    // Deterministic UUID-shaped ID (`[a-f0-9-]{36}`) compatible with `scripts/wechat-mcp.cjs:63`
    // and checked BEFORE the WeChat offline guard so cached attachments still open offline.
    let digest_hex = fingerprint(&json!(["transcript", msg_id, path, &att.id]));
    let safe_key = format!(
        "{}-{}-{}-{}-{}",
        &digest_hex[0..8],
        &digest_hex[8..12],
        &digest_hex[12..16],
        &digest_hex[16..20],
        &digest_hex[20..32]
    );
    if let Some(existing) = resolve_media_file(&safe_key)
        && let Some((head, size)) = read_file_head_and_len(&existing).await
    {
        let (mime, _) = detect_mime_and_ext(&head, Some(&att.file_name));
        return Json(json!({
            "id": safe_key,
            "name": att.file_name,
            "kind": att.kind,
            "mime": mime,
            "size": size,
        }))
        .into_response();
    }

    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };

    if att.kind != "emoji" {
        let data_type = match att.kind.as_str() {
            "image" => 2,
            "video" => 4,
            _ => 8,
        };
        let dir = webui_media_dir();
        let _ = tokio::fs::create_dir_all(&dir).await;
        let part_path = dir.join(format!("{safe_key}.{}.part", uuid::Uuid::new_v4()));
        let final_path = dir.join(&safe_key);
        let streamed = state
            .wx
            .cdn_download_record_item_to_file(
                &session.wxid,
                data_type,
                &att.cdn_key,
                &att.cdn_url,
                &att.data_id,
                att.data_len,
                &att.full_md5,
                &part_path,
                MAX_STREAMING_DOWNLOAD_BYTES,
            )
            .await;
        if !matches!(streamed, Ok(n) if n > 0) {
            let _ = tokio::fs::remove_file(&part_path).await;
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "mediaMissing" })),
            )
                .into_response();
        }
        if tokio::fs::rename(&part_path, &final_path).await.is_err() {
            let _ = tokio::fs::remove_file(&part_path).await;
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "mediaMissing" })),
            )
                .into_response();
        }
        return match persist_metadata_from_file(
            state.store.as_ref(),
            &safe_key,
            &final_path,
            &att.file_name,
            &att.kind,
        )
        .await
        {
            Ok(meta) => Json(meta).into_response(),
            Err(e) => {
                let _ = tokio::fs::remove_file(&final_path).await;
                internal_err(e)
            }
        };
    }

    let downloaded = {
        let cdn_res = if !att.cdn_key.is_empty()
            && !att.cdn_url.is_empty()
            && !att.cdn_url.starts_with("http://")
            && !att.cdn_url.starts_with("https://")
        {
            state
                .wx
                .cdn_download_record_item(
                    &session.wxid,
                    2,
                    &att.cdn_key,
                    &att.cdn_url,
                    &att.data_id,
                    att.data_len,
                    &att.full_md5,
                )
                .await
                .ok()
                .filter(|b| !b.is_empty() && wechat_pad::aes128::has_plain_image_magic(b))
        } else {
            None
        };
        match cdn_res {
            Some(b) => Ok(b),
            None => {
                state
                    .wx
                    .download_emoji_candidates(
                        &session.wxid,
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
            }
        }
    };
    let Ok(bytes) = downloaded else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    };
    if bytes.is_empty() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "mediaMissing" })),
        )
            .into_response();
    }
    let dir = webui_media_dir();
    let _ = tokio::fs::create_dir_all(&dir).await;
    let _ = tokio::fs::write(dir.join(&safe_key), &bytes).await;
    let (mime, _) = detect_mime_and_ext(&bytes, Some(&att.file_name));
    match persist_metadata(
        state.store.as_ref(),
        &safe_key,
        &bytes,
        &att.file_name,
        &att.kind,
        mime,
    )
    .await
    {
        Ok(meta) => Json(meta).into_response(),
        Err(e) => internal_err(e),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct MediaQuery {
    id: String,
    token: Option<String>,
}

pub(super) async fn handle_media(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<MediaQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let Some(path) = resolve_media_file(&q.id) else {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "mediaMissing" }))).into_response();
    };
    binary::file_response(&state, &headers, &q.id, path).await
}

pub(super) fn validate_allowed_image_url(parsed: &reqwest::Url, red_packet_only: bool) -> Result<(), &'static str> {
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return Err("invalidUrl");
    }
    let host = parsed
        .host_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    let allowed = if red_packet_only {
        host == "wx.gtimg.com" || (host.starts_with("snssvp") && host.ends_with(".video.qq.com"))
    } else {
        host == "wx.qlogo.cn"
            || host == "thirdwx.qlogo.cn"
            || host.ends_with(".qlogo.cn")
            || host.ends_with(".qpic.cn")
            || host.ends_with(".weixin.qq.com")
    };
    if !allowed {
        return Err("hostNotAllowed");
    }
    Ok(())
}

/// Strict SSRF-hardened image fetcher for `/api/avatar` and `/api/media/red-packet/{id}`:
/// allowlisted Tencent/WeChat hosts only, up to 3 re-validated redirects, 2 MiB size cap, magic-byte MIME detection.
pub(super) async fn fetch_allowed_image_bytes(
    raw_url: &str,
    red_packet_only: bool,
) -> Result<(Vec<u8>, &'static str), &'static str> {
    let mut current = reqwest::Url::parse(raw_url.trim()).map_err(|_| "invalidUrl")?;
    validate_allowed_image_url(&current, red_packet_only)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|_| "httpError")?;
    let mut resp = None;
    for _ in 0..=3 {
        let r = client.get(current.clone()).send().await.map_err(|_| "httpError")?;
        if r.status().is_redirection() {
            let loc = r
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("httpError")?;
            current = current.join(loc).map_err(|_| "invalidUrl")?;
            validate_allowed_image_url(&current, red_packet_only)?;
            continue;
        }
        resp = Some(r);
        break;
    }
    let resp = resp.ok_or("httpError")?;
    if !resp.status().is_success() {
        return Err("httpError");
    }
    if resp.content_length().is_some_and(|n| n > 2 * 1024 * 1024) {
        return Err("tooLarge");
    }
    let bytes = resp.bytes().await.map_err(|_| "httpError")?.to_vec();
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return Err("tooLarge");
    }
    let ct = if bytes.starts_with(b"\xFF\xD8\xFF") {
        "image/jpeg"
    } else if bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
        "image/png"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return Err("invalidImage");
    };
    Ok((bytes, ct))
}

/// Periodically prunes `webui-media/` local cache by retention age (`WEBUI_MEDIA_CACHE_RETENTION_DAYS`,
/// default 30, 0 = disabled) and total size cap (`WEBUI_MEDIA_CACHE_MAX_MB`, default 2048 MiB,
/// oldest-first LRU/mtime eviction) plus stale `.part` temp files older than 2 hours.
pub async fn prune_webui_media_cache(store: &dyn bridge_storage::BridgeStore) -> (usize, u64) {
    let retention_days: i64 = crate::v6_setting(store, "WEBUI_MEDIA_CACHE_RETENTION_DAYS")
        .await
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(30)
        .clamp(0, 3650);
    let max_mb: u64 = crate::v6_setting(store, "WEBUI_MEDIA_CACHE_MAX_MB")
        .await
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(2048)
        .clamp(50, 102400);
    let max_bytes = max_mb.saturating_mul(1024 * 1024);

    let dir = webui_media_dir();
    let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
        return (0, 0);
    };

    let now = std::time::SystemTime::now();
    let age_cutoff = (retention_days > 0)
        .then(|| now.checked_sub(std::time::Duration::from_secs(retention_days as u64 * 86400)))
        .flatten();
    let part_cutoff = now.checked_sub(std::time::Duration::from_secs(7200));

    let mut entries: Vec<(PathBuf, String, u64, std::time::SystemTime)> = Vec::new();
    let mut deleted_files = 0usize;
    let mut freed_bytes = 0u64;

    while let Ok(Some(entry)) = rd.next_entry().await {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(now);
        // Clean orphaned `.part` temp files older than 2 hours.
        if fname.ends_with(".part") {
            if part_cutoff.is_some_and(|cut| mtime < cut)
                && tokio::fs::remove_file(&path).await.is_ok()
            {
                deleted_files += 1;
                freed_bytes = freed_bytes.saturating_add(meta.len());
            }
            continue;
        }
        if !is_strict_media_uuid(&fname) {
            continue;
        }
        entries.push((path, fname, meta.len(), mtime));
    }

    let mut kept: Vec<(PathBuf, String, u64, std::time::SystemTime)> = Vec::with_capacity(entries.len());
    let mut total_bytes: u64 = 0;

    for (path, id, size, mtime) in entries {
        if age_cutoff.is_some_and(|cut| mtime < cut) {
            if tokio::fs::remove_file(&path).await.is_ok() {
                deleted_files += 1;
                freed_bytes = freed_bytes.saturating_add(size);
                let _ = tokio::fs::remove_file(dir.join(format!("{id}.meta.json"))).await;
                let _ = tokio::fs::remove_file(dir.join(format!("{id}.thumb.jpg"))).await;
            }
            continue;
        }
        total_bytes = total_bytes.saturating_add(size);
        kept.push((path, id, size, mtime));
    }

    if total_bytes > max_bytes {
        kept.sort_by_key(|(_, _, _, mtime)| *mtime);
        for (path, id, size, _) in kept {
            if total_bytes <= max_bytes {
                break;
            }
            if tokio::fs::remove_file(&path).await.is_ok() {
                deleted_files += 1;
                freed_bytes = freed_bytes.saturating_add(size);
                total_bytes = total_bytes.saturating_sub(size);
                let _ = tokio::fs::remove_file(dir.join(format!("{id}.meta.json"))).await;
                let _ = tokio::fs::remove_file(dir.join(format!("{id}.thumb.jpg"))).await;
            }
        }
    }

    if deleted_files > 0 {
        tracing::info!(
            deleted_files,
            freed_mb = freed_bytes / (1024 * 1024),
            remaining_mb = total_bytes / (1024 * 1024),
            retention_days,
            max_mb,
            "webui media cache cleanup finished"
        );
    }
    (deleted_files, freed_bytes)
}

