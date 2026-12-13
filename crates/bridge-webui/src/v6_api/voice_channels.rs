use super::*;
use tracing::warn;

#[derive(Debug, Deserialize, Default)]
pub(super) struct TranscribeRequest {
    #[serde(default)]
    pub(super) force: bool,
    pub(super) token: Option<String>,
}

pub(super) fn extract_existing_voice_transcript(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("<msg")
        || trimmed.starts_with("<?xml")
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "[voice]" | "[语音]" | "[语音消息]"
        )
    {
        return None;
    }
    Some(trimmed.to_string())
}

pub(super) fn is_allowed_channels_url(parsed: &reqwest::Url) -> bool {
    if !matches!(parsed.scheme(), "https" | "http")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return false;
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    ["qq.com", "qpic.cn", "qlogo.cn", "wechat.com"]
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

fn append_url_token(base: &str, token: &str) -> String {
    let u = base.trim();
    let tok = token.trim();
    if tok.is_empty() || u.contains(tok) {
        return u.to_string();
    }
    let clean = tok.trim_start_matches(['?', '&']);
    if clean.is_empty() {
        return u.to_string();
    }
    let sep = if u.contains('?') {
        if u.ends_with('?') || u.ends_with('&') {
            ""
        } else {
            "&"
        }
    } else {
        "?"
    };
    format!("{u}{sep}{clean}")
}

async fn fetch_channels_image(raw_url: &str) -> Option<(Vec<u8>, &'static str)> {
    let mut current = reqwest::Url::parse(raw_url.trim()).ok()?;
    if !is_allowed_channels_url(&current) {
        return None;
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .ok()?;
    const MAX_BYTES: usize = 5 * 1024 * 1024;
    for _ in 0..=4 {
        let mut resp = client.get(current.clone()).send().await.ok()?;
        if resp.status().is_redirection() {
            let loc = resp.headers().get(header::LOCATION)?.to_str().ok()?;
            current = current.join(loc).ok()?;
            if !is_allowed_channels_url(&current) {
                return None;
            }
            continue;
        }
        if !resp.status().is_success()
            || resp.content_length().is_some_and(|n| n > MAX_BYTES as u64)
        {
            return None;
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.ok()? {
            if out.len().saturating_add(chunk.len()) > MAX_BYTES {
                return None;
            }
            out.extend_from_slice(&chunk);
        }
        if out.is_empty() {
            return None;
        }
        let (mime, _) = media::detect_mime_and_ext(&out, None);
        if !mime.starts_with("image/") {
            return None;
        }
        return Some((out, mime));
    }
    None
}

pub(super) async fn handle_media_video_account_cover(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let Ok(Some(msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    }
    let Some(xml) = extract_source_xml(msg.source.as_deref()) else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };
    let Some(feed) = bridge_core::parse_channels_xml(&xml) else {
        return error(StatusCode::NOT_FOUND, "coverUnavailable");
    };

    if !feed.cover_url.is_empty()
        && let Some((bytes, ct)) = fetch_channels_image(&feed.cover_url).await
    {
        let mut resp = bytes.into_response();
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return resp;
    }

    // Fallback: refresh cover URL via Finder/GetCommentDetail when XML cover expired.
    if !feed.object_id.is_empty()
        && let Ok(session) = state.require_live_wechat_session().await
        && let Ok(detail) = state
            .wx
            .finder_get_comment_detail(&session.wxid, &feed.object_id, &feed.object_nonce_id)
            .await
    {
        let media = detail["Data"]["media"]
            .as_array()
            .or_else(|| detail["Data"]["objectDesc"]["media"].as_array())
            .and_then(|arr| arr.first())
            .unwrap_or(&detail["Data"]["media"][0]);
        let fresh_url = media["coverUrl"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(|u| append_url_token(u, media["coverUrlToken"].as_str().unwrap_or("")))
            .or_else(|| {
                media["thumbUrl"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(|u| append_url_token(u, media["thumbUrlToken"].as_str().unwrap_or("")))
            });
        if let Some(url) = fresh_url
            && let Some((bytes, ct)) = fetch_channels_image(&url).await
        {
            let mut resp = bytes.into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return resp;
        }
    }

    error(StatusCode::NOT_FOUND, "coverUnavailable")
}

pub(super) async fn download_video_account_media_on_demand(
    state: &WebUiState,
    msg: &InboxMessage,
    xml: &str,
    session_wxid: &str,
) -> Option<(Vec<u8>, String)> {
    const MAX_VIDEO_BYTES: usize = 256 * 1024 * 1024;
    let feed = bridge_core::parse_channels_xml(xml)?;
    if feed.is_live || feed.object_id.is_empty() {
        return None;
    }
    let detail = state
        .wx
        .finder_get_comment_detail(session_wxid, &feed.object_id, &feed.object_nonce_id)
        .await
        .ok()?;
    let media_list = detail["Data"]["media"]
        .as_array()
        .or_else(|| detail["Data"]["objectDesc"]["media"].as_array());
    let media = media_list
        .and_then(|arr| arr.first())
        .unwrap_or(&detail["Data"]["media"][0]);
    let media_type = media["mediaType"].as_i64().unwrap_or(4);

    if media_type == 2 {
        let img_url = media["url"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(|u| append_url_token(u, media["urlToken"].as_str().unwrap_or("")))?;
        let (bytes, _) = fetch_channels_image(&img_url).await?;
        return Some((bytes, format!("channels-{}.jpg", msg.id)));
    }

    let selected = bridge_core::select_channels_download_target(media, MAX_VIDEO_BYTES as u64)?;
    let mut current = reqwest::Url::parse(&selected.url).ok()?;
    if !is_allowed_channels_url(&current) {
        return None;
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .read_timeout(std::time::Duration::from_secs(90))
        .build()
        .ok()?;
    let mut resp_opt = None;
    for _ in 0..=5 {
        let r = client.get(current.clone()).send().await.ok()?;
        if r.status().is_redirection() {
            let loc = r.headers().get(header::LOCATION)?.to_str().ok()?;
            current = current.join(loc).ok()?;
            if !is_allowed_channels_url(&current) {
                return None;
            }
            continue;
        }
        resp_opt = Some(r);
        break;
    }
    let mut resp = resp_opt?;
    if !resp.status().is_success()
        || resp
            .content_length()
            .is_some_and(|n| n > MAX_VIDEO_BYTES as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > MAX_VIDEO_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() < 16 {
        return None;
    }
    let has_ftyp = |buf: &[u8]| buf[..buf.len().min(32)].windows(4).any(|w| w == b"ftyp");
    if !has_ftyp(&bytes) {
        let key = media["decodeKey"]
            .as_u64()
            .or_else(|| media["decodeKey"].as_str()?.parse().ok())?;
        let prefix_len = bytes.len().min(64 * 2048);
        bridge_core::decode_channels_prefix(&mut bytes[..prefix_len], key);
        if !has_ftyp(&bytes) {
            return None;
        }
    }
    Some((bytes, format!("channels-{}.mp4", msg.id)))
}

async fn load_voice_audio_bytes(state: &WebUiState, msg: &InboxMessage) -> Option<(Vec<u8>, &'static str)> {
    if let Some(att_id) = msg
        .attachment_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && let Some(path) = media::resolve_media_file(att_id)
        && let Ok(bytes) = tokio::fs::read(&path).await
        && !bytes.is_empty()
    {
        let (mime, _) = media::detect_mime_and_ext(&bytes, None);
        return Some((bytes, tencent_voice_format(mime)));
    }
    let (_, bytes, name) = media::try_download_inbox_media_on_demand(state, msg).await?;
    let (mime, _) = media::detect_mime_and_ext(&bytes, Some(&name));
    Some((bytes, tencent_voice_format(mime)))
}

fn tencent_voice_format(mime: &str) -> &'static str {
    match mime {
        "audio/ogg" => "ogg-opus",
        "audio/mpeg" => "mp3",
        "audio/wav" => "wav",
        "audio/mp4" | "audio/aac" => "m4a",
        _ => "ogg-opus",
    }
}

pub(super) async fn handle_message_transcribe(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(auth): Query<TokenOnly>,
    body: Option<Json<TranscribeRequest>>,
) -> Response {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let tok = auth.token.as_deref().or(req.token.as_deref());
    if let Err(resp) = check_auth(&state, &headers, tok) {
        return resp;
    }
    let Ok(Some(mut msg)) = state.store.get_inbox_message(id).await else {
        return error(StatusCode::NOT_FOUND, "messageMissing");
    };
    if msg.hidden != 0 || msg.revoke_status.as_deref() == Some("revoked") {
        return error(StatusCode::NOT_FOUND, "voiceTranscribeUnavailable");
    }
    if msg.msg_type.as_deref() != Some("voice") {
        return error(StatusCode::BAD_REQUEST, "voiceTranscribeUnavailable");
    }

    if !req.force
        && let Some(existing) = extract_existing_voice_transcript(&msg.body)
    {
        return Json(json!({
            "id": id,
            "text": existing,
            "provider": "cached",
        }))
        .into_response();
    }

    let provider = crate::v6_setting(state.store.as_ref(), "VOICE_TRANSCRIPT_PROVIDER")
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "wechat".into())
        .trim()
        .to_ascii_lowercase();
    let tencent_id = crate::v6_setting(state.store.as_ref(), "TENCENT_SECRET_ID")
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let tencent_key = crate::v6_setting(state.store.as_ref(), "TENCENT_SECRET_KEY")
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let has_tencent = !tencent_id.trim().is_empty() && !tencent_key.trim().is_empty();

    if provider == "tencent" && !has_tencent {
        return error(StatusCode::BAD_REQUEST, "tencentAsrNotConfigured");
    }

    let mut transcript_result: Option<(String, &'static str)> = None;
    let mut last_err = String::new();

    if provider == "tencent" || (provider == "auto" && has_tencent) {
        if let Some((audio_bytes, fmt)) = load_voice_audio_bytes(&state, &msg).await {
            match crate::transcribe_tencent_asr(
                tencent_id.trim(),
                tencent_key.trim(),
                &audio_bytes,
                fmt,
            )
            .await
            {
                Ok(text) if !text.trim().is_empty() => {
                    transcript_result = Some((text.trim().to_string(), "tencent"));
                }
                Ok(_) => last_err = "empty result".into(),
                Err(err) => last_err = err.to_string(),
            }
        } else {
            last_err = "voice audio unavailable".into();
        }
    }

    if transcript_result.is_none() && provider != "tencent" {
        let session = match state.require_live_wechat_session().await {
            Ok(s) => s,
            Err(resp) => {
                if provider == "auto" && !last_err.is_empty() {
                    return error(StatusCode::BAD_GATEWAY, "voiceTranscribeFailed");
                }
                return resp;
            }
        };
        let new_msg_id = msg
            .remote_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "0");
        let Some(new_msg_id) = new_msg_id else {
            return error(StatusCode::CONFLICT, "voiceTranscribeUnavailable");
        };
        let mut talkers: Vec<&str> = Vec::new();
        if !msg.wxid.trim().is_empty() {
            talkers.push(msg.wxid.trim());
        }
        if let Some(sid) = msg
            .sender_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !talkers.contains(s))
        {
            talkers.push(sid);
        }
        for talker in talkers {
            match state.wx.voice_to_text(&session.wxid, talker, new_msg_id).await {
                Ok(text) if !text.trim().is_empty() => {
                    transcript_result = Some((text.trim().to_string(), "wechat"));
                    break;
                }
                Ok(_) => last_err = "empty result".into(),
                Err(err) => last_err = err.to_string(),
            }
        }
    }

    let Some((cleaned, used_provider)) = transcript_result else {
        warn!(id, provider = %provider, err = %last_err, "WebUI voice transcription failed");
        return error(StatusCode::BAD_GATEWAY, "voiceTranscribeFailed");
    };

    msg.body = cleaned.clone();
    if let Err(err) = state.store.insert_inbox_message(&msg).await {
        warn!(id, %err, "failed to persist WebUI voice transcript");
    } else {
        state.publish_event(WebUiEvent::Message {
            message: Box::new(msg),
        });
    }

    Json(json!({
        "id": id,
        "text": cleaned,
        "provider": used_provider,
    }))
    .into_response()
}
