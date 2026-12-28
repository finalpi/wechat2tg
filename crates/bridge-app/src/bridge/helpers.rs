use super::*;

/// Resolves direct `@所有人` / `@all` / `@成员名` mentions in outgoing room text into
/// native WeChat `At` wxid CSV + `\u{2005}`-delimited text.
#[cfg(test)]
pub(super) fn resolve_direct_room_mentions(
    text: &str,
    members: &[bridge_core::RoomMember],
    self_wxid: &str,
) -> Option<(String, String)> {
    resolve_direct_room_mentions_detailed(text, members, self_wxid).ok()
}

pub(crate) struct MentionDisambigError {
    pub resolved_prefix: String,
    pub resolved_ids: Vec<String>,
    pub token: String,
    pub remaining: String,
    pub candidates: Vec<(String, String)>,
}

pub(super) fn trim_one_horizontal_space(s: &str) -> &str {
    s.strip_prefix(' ')
        .or_else(|| s.strip_prefix('\t'))
        .or_else(|| s.strip_prefix('\u{2005}'))
        .unwrap_or(s)
}

pub(super) fn infer_tg_reply_wx_type(reply: &TgMessage) -> i32 {
    if reply.photo.is_some() {
        3
    } else if reply.voice.is_some() {
        34
    } else if reply.video.is_some() || reply.video_note.is_some() {
        43
    } else if reply.sticker.is_some() {
        47
    } else if reply.location.is_some() || reply.venue.is_some() {
        48
    } else if reply.document.is_some() {
        49
    } else {
        1
    }
}

pub(super) fn format_byte_size(bytes: u64) -> String {
    if bytes == 0 {
        return "未知".into();
    }
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn extract_xml_attr_simple(xml: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let pat = format!("{name}={quote}");
        if let Some(idx) = xml.find(&pat) {
            let rest = &xml[idx + pat.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(
                    rest[..end]
                        .replace("&amp;", "&")
                        .replace("&quot;", "\"")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">"),
                );
            }
        }
    }
    None
}

pub(super) fn starts_with_ignore_ascii_case<'a>(haystack: &'a str, needle: &str) -> Option<&'a str> {
    if haystack.len() < needle.len() {
        return None;
    }
    let mut h_chars = haystack.char_indices();
    for nc in needle.chars() {
        let (_, hc) = h_chars.next()?;
        if !hc.eq_ignore_ascii_case(&nc) {
            return None;
        }
    }
    let end = h_chars.next().map(|(i, _)| i).unwrap_or(haystack.len());
    Some(&haystack[..end])
}

pub(super) fn is_valid_before_at(pre: &str) -> bool {
    pre.chars().last().is_none_or(|c| {
        c.is_whitespace() || "，。！？、；：（）()【】[]<>《》,;:!?\"'“”‘’".contains(c)
    })
}

pub(super) fn is_valid_after_mention(after: &str) -> bool {
    after.chars().next().is_none_or(|c| {
        c.is_whitespace() || "，。！？、；：,;:!?）)]】》\"'“”‘’>}".contains(c)
    })
}

pub(super) fn is_mention_token_stop(c: char) -> bool {
    c.is_whitespace() || "@，。！？、；：,;:!?）)]】》\"'“”‘’>}".contains(c)
}

pub(crate) fn resolve_direct_room_mentions_from(
    mut output: String,
    mut ids: Vec<String>,
    mut rest: &str,
    members: &[bridge_core::RoomMember],
    self_wxid: &str,
) -> DirectMentionResolveResult {
    while let Some((pre, tail)) = rest.split_once('@') {
        output.push_str(pre);
        rest = tail;
        if !is_valid_before_at(pre) {
            output.push('@');
            continue;
        }
        // Support quoted `@"Name With Spaces"` and `@“名字”` shorthand in addition to raw `@Name`
        let (quoted_inner, after_quote) = if let Some(qrest) = tail.strip_prefix('"')
            && let Some((inner, after)) = qrest.split_once('"')
            && !inner.trim().is_empty()
        {
            (Some(inner.trim()), Some(after))
        } else if let Some(qrest) = tail.strip_prefix('“')
            && let Some((inner, after)) = qrest.split_once('”')
            && !inner.trim().is_empty()
        {
            (Some(inner.trim()), Some(after))
        } else {
            (None, None)
        };
        if let Some(inner) = quoted_inner {
            if inner == "所有人" || inner.eq_ignore_ascii_case("all") {
                if !ids.iter().any(|existing| existing == "notify@all") {
                    ids.push("notify@all".to_string());
                }
                output.push_str("@所有人\u{2005}");
                rest = trim_one_horizontal_space(after_quote.unwrap_or(""));
                continue;
            }
            let mut exact: Vec<(&str, &str)> = Vec::new();
            let mut prefix: Vec<(&str, &str)> = Vec::new();
            let inner_lower = inner.to_lowercase();
            for m in members
                .iter()
                .filter(|m| !m.wxid.is_empty() && m.wxid != self_wxid)
            {
                let names = [
                    m.best_name(),
                    m.display_name.trim(),
                    m.nickname.trim(),
                    m.wxid.as_str(),
                ];
                if names
                    .iter()
                    .any(|n| !n.is_empty() && n.to_lowercase() == inner_lower)
                {
                    if !exact.iter().any(|(id, _)| *id == m.wxid.as_str()) {
                        exact.push((m.wxid.as_str(), m.best_name()));
                    }
                } else if !inner.is_empty()
                    && names
                        .iter()
                        .any(|n| !n.is_empty() && n.to_lowercase().starts_with(&inner_lower))
                    && !prefix.iter().any(|(id, _)| *id == m.wxid.as_str())
                {
                    prefix.push((m.wxid.as_str(), m.best_name()));
                }
            }
            let picked = if !exact.is_empty() { exact } else { prefix };
            if picked.len() == 1 {
                let (id, canon) = picked[0];
                if !ids.iter().any(|existing| existing == id) {
                    ids.push(id.to_string());
                }
                output.push('@');
                output.push_str(canon);
                output.push('\u{2005}');
                rest = trim_one_horizontal_space(after_quote.unwrap_or(""));
                continue;
            }
            if picked.len() > 1 {
                let candidates = picked
                    .into_iter()
                    .take(12)
                    .map(|(i, d)| (i.to_string(), d.to_string()))
                    .collect();
                return Err(MentionDisambigError {
                    resolved_prefix: output,
                    resolved_ids: ids,
                    token: inner.to_string(),
                    remaining: trim_one_horizontal_space(after_quote.unwrap_or("")).to_string(),
                    candidates,
                });
            }
            output.push('@');
            continue;
        }

        // Pass 1: exact longest match (including names with spaces/punctuation) + `@所有人`/`@all`
        let mut found: Vec<(&str, &str, &str, usize)> = Vec::new();
        for m in members
            .iter()
            .filter(|m| !m.wxid.is_empty() && m.wxid != self_wxid)
        {
            for name in [
                m.best_name(),
                m.display_name.trim(),
                m.nickname.trim(),
                m.wxid.as_str(),
            ] {
                if name.is_empty() {
                    continue;
                }
                if let Some(matched) = starts_with_ignore_ascii_case(tail, name) {
                    found.push((matched, m.wxid.as_str(), m.best_name(), matched.len()));
                }
            }
        }
        if tail.starts_with("所有人") {
            found.push(("所有人", "notify@all", "所有人", "所有人".len()));
        }
        if tail.get(..3).is_some_and(|v| v.eq_ignore_ascii_case("all")) {
            found.push((&tail[..3], "notify@all", "所有人", 3));
        }
        found.retain(|(_, _, _, consumed)| is_valid_after_mention(&tail[*consumed..]));
        if let Some(&(matched_tok, id, canon_name, consumed)) =
            found.iter().max_by_key(|(_, _, _, len)| *len)
        {
            if found
                .iter()
                .any(|(_, i, _, len)| *len == consumed && *i != id)
            {
                let mut seen = std::collections::HashSet::new();
                let candidates: Vec<(String, String)> = found
                    .iter()
                    .filter(|(_, _, _, len)| *len == consumed)
                    .filter(|(_, i, _, _)| seen.insert(*i))
                    .take(12)
                    .map(|(_, i, disp, _)| ((*i).to_string(), (*disp).to_string()))
                    .collect();
                return Err(MentionDisambigError {
                    resolved_prefix: output,
                    resolved_ids: ids,
                    token: matched_tok.to_string(),
                    remaining: trim_one_horizontal_space(&tail[consumed..]).to_string(),
                    candidates,
                });
            }
            if !ids.iter().any(|existing| existing == id) {
                ids.push(id.to_string());
            }
            output.push('@');
            output.push_str(canon_name);
            output.push('\u{2005}');
            rest = trim_one_horizontal_space(&tail[consumed..]);
            continue;
        }

        // Pass 2: delimited token non-empty prefix match on member names (`v6:TelegramGroupMentionService.ts:85-101`)
        let tok_end = tail
            .char_indices()
            .find(|(_, c)| is_mention_token_stop(*c))
            .map(|(i, _)| i)
            .unwrap_or(tail.len());
        let tok = &tail[..tok_end];
        if !tok.is_empty() {
            let tok_lower = tok.to_lowercase();
            let mut prefix_hits: Vec<(&str, &str)> = Vec::new();
            for m in members
                .iter()
                .filter(|m| !m.wxid.is_empty() && m.wxid != self_wxid)
            {
                let names = [m.best_name(), m.display_name.trim(), m.nickname.trim()];
                if names
                    .iter()
                    .any(|n| !n.is_empty() && n.to_lowercase().starts_with(&tok_lower))
                    && !prefix_hits.iter().any(|(i, _)| *i == m.wxid.as_str())
                {
                    prefix_hits.push((m.wxid.as_str(), m.best_name()));
                }
            }
            if prefix_hits.len() == 1 {
                let (id, canon) = prefix_hits[0];
                if !ids.iter().any(|existing| existing == id) {
                    ids.push(id.to_string());
                }
                output.push('@');
                output.push_str(canon);
                output.push('\u{2005}');
                rest = trim_one_horizontal_space(&tail[tok_end..]);
                continue;
            }
            if prefix_hits.len() > 1 {
                let candidates = prefix_hits
                    .into_iter()
                    .take(12)
                    .map(|(i, d)| (i.to_string(), d.to_string()))
                    .collect();
                return Err(MentionDisambigError {
                    resolved_prefix: output,
                    resolved_ids: ids,
                    token: tok.to_string(),
                    remaining: trim_one_horizontal_space(&tail[tok_end..]).to_string(),
                    candidates,
                });
            }
        }
        output.push('@');
    }
    output.push_str(rest);
    let at_csv = if ids.iter().any(|id| id == "notify@all") {
        "notify@all".to_string()
    } else {
        ids.join(",")
    };
    Ok((output, at_csv))
}

pub(super) fn resolve_direct_room_mentions_detailed(
    text: &str,
    members: &[bridge_core::RoomMember],
    self_wxid: &str,
) -> DirectMentionResolveResult {
    resolve_direct_room_mentions_from(String::new(), Vec::new(), text, members, self_wxid)
}

pub(super) fn format_solitaire_html(title: &str) -> String {
    let normalized = title.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized.split('\n');
    let head = escape_html(lines.next().unwrap_or(""));
    let body = lines.collect::<Vec<_>>().join("\n");
    let body = body.trim();
    if body.is_empty() {
        format!("<b>{head}</b>")
    } else {
        format!(
            "<b>{head}</b>\n\n<blockquote>{}</blockquote>",
            escape_html(body)
        )
    }
}

pub(super) fn synthetic_tg_message(message_id: i32, chat_id: i64) -> TgMessage {
    TgMessage {
        has_protected_content: false,
        message_id: i64::from(message_id),
        ephemeral_message_id: None,
        is_ephemeral: None,
        receiver_user: None,
        message_thread_id: None,
        from: None,
        chat: telegram::TgChat {
            id: chat_id,
            kind: String::new(),
            title: None,
            is_forum: None,
            custom_emoji_sticker_set_name: None,
        },
        date: Utc::now().timestamp(),
        text: None,
        caption: None,
        entities: None,
        caption_entities: None,
        photo: None,
        voice: None,
        audio: None,
        video: None,
        video_note: None,
        animation: None,
        sticker: None,
        document: None,
        location: None,
        venue: None,
        contact: None,
        media_group_id: None,
        forward_origin: None,
        forward_from: None,
        forward_sender_name: None,
        forward_from_chat: None,
        forward_from_message_id: None,
        forward_date: None,
        reply_markup: None,
        reply_to_message: None,
    }
}

#[cfg(test)]
pub(super) fn mentions_owner(source: &str, owner: &str) -> bool {
    let d = detect_wechat_self_mention(Some(source), owner);
    d.mentioned_self || d.mentioned_all
}

pub(super) fn contains_http_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("http://") || lower.contains("https://")
}

pub(super) fn starts_with_http_url(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub(super) fn clip_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Telegram Bot API strictly rejects literal 0-byte file uploads (`file must be non-empty`),
/// so placeholder document cards use a minimal 1-byte payload (`" "`) with the real filename
/// and WeChat metadata in the caption. Once downloaded, the placeholder is replaced in-place
/// via `editMessageMedia` / MTProto `messages.EditMessage` to preserve message ordering.
pub(super) const PLACEHOLDER_FILE_BYTES: &[u8] = b" ";

pub(super) fn tg_message_has_media(m: &TgMessage) -> bool {
    m.document.is_some()
        || m.photo.is_some()
        || m.video.is_some()
        || m.animation.is_some()
        || m.audio.is_some()
        || m.voice.is_some()
}

pub(super) fn tg_message_is_visual_media(m: &TgMessage) -> bool {
    m.photo.is_some() || m.video.is_some() || m.animation.is_some()
}

pub(super) fn placeholder_document_payload(
    file_name: impl Into<String>,
    caption_html: String,
    buttons: Vec<Vec<OutboxButton>>,
) -> TelegramDeliveryPayload {
    placeholder_document_payload_with_auto_download(file_name, caption_html, buttons, None)
}

pub(super) fn placeholder_document_payload_with_auto_download(
    file_name: impl Into<String>,
    caption_html: String,
    buttons: Vec<Vec<OutboxButton>>,
    auto_download_wfd_token: Option<String>,
) -> TelegramDeliveryPayload {
    TelegramDeliveryPayload::Document {
        caption_html: (!caption_html.is_empty()).then_some(caption_html),
        file_name: file_name.into(),
        data_b64: B64.encode(PLACEHOLDER_FILE_BYTES),
        spool_id: None,
        buttons,
        auto_download_wfd_token,
    }
}

pub(super) const OUTBOX_SPOOL_THRESHOLD_BYTES: usize = 1024 * 1024;

pub(super) fn spool_path(id: &str) -> Result<std::path::PathBuf> {
    let uuid = uuid::Uuid::parse_str(id)?;
    Ok(std::path::PathBuf::from(
        std::env::var_os("STORAGE_DIR").unwrap_or_else(|| "storage".into()),
    )
    .join("transfer")
    .join(uuid.to_string()))
}

/// Spools media payloads larger than 1 MiB to disk (`storage/transfer/<uuid>`) instead of
/// Base64-encoding them into `rs_outbox.payload_json`, avoiding 3x-4x transient heap spikes.
pub(super) async fn encode_or_spool_outbox_media(bytes: &[u8]) -> (String, Option<String>) {
    if bytes.len() > OUTBOX_SPOOL_THRESHOLD_BYTES {
        let sid = uuid::Uuid::new_v4().to_string();
        if let Ok(path) = spool_path(&sid)
            && let Some(parent) = path.parent()
            && tokio::fs::create_dir_all(parent).await.is_ok()
            && tokio::fs::write(&path, bytes).await.is_ok()
        {
            return (String::new(), Some(sid));
        }
    }
    (B64.encode(bytes), None)
}

pub(super) async fn load_outbox_media_bytes(
    data_b64: &str,
    spool_id: Option<&str>,
) -> std::result::Result<(Vec<u8>, Option<std::path::PathBuf>), telegram::TelegramError> {
    if let Some(sid) = spool_id.filter(|s| !s.trim().is_empty()) {
        let path = spool_path(sid).map_err(|e| telegram::TelegramError::Api {
            code: 400,
            description: e.to_string(),
        })?;
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|e| telegram::TelegramError::Preparation(e.to_string()))?;
        return Ok((bytes, Some(path)));
    }
    Ok((B64.decode(data_b64).unwrap_or_default(), None))
}

pub(super) fn inbox_msg_type_to_wx_refer_type(msg_type: &str) -> Option<i32> {
    match msg_type {
        "text" => Some(1),
        "image" => Some(3),
        "voice" => Some(34),
        "contact" => Some(42),
        "video" => Some(43),
        "emoji" => Some(47),
        "location" => Some(48),
        "file" | "link" | "quote" | "chat_histroy" | "video_channel" | "red_packet"
        | "transfer" | "mini_app" | "miniapp" | "solitaire" => Some(49),
        _ => None,
    }
}

pub(super) fn is_new_friend_added_notice(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 240 {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    (t.contains("你已添加了") && t.contains("可以开始聊天了"))
        || (t.contains("我通过了你的朋友验证请求") && t.contains("可以开始聊天了"))
        || (lower.contains("you have added ")
            && (lower.contains("start chatting") || lower.contains("wechat contact")))
        || (lower.contains("accepted your friend request") && lower.contains("chat"))
}

pub(crate) fn is_likely_raw_wxid(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && !t.contains(char::is_whitespace)
        && (t == "app"
            || t.starts_with("wxid_")
            || t.starts_with("gh_")
            || t.ends_with("@chatroom")
            || t.ends_with("@im.chatroom")
            || t.ends_with("@openim")
            || t.ends_with("@app"))
}

pub(crate) fn is_definite_wechat_send_rejection(err: &anyhow::Error) -> bool {
    let s = err.to_string();
    let low = s.to_ascii_lowercase();
    if s.contains("从 Telegram 下载") || s.contains("MTProto 获取 Telegram") {
        return true;
    }
    !low.contains("timeout")
        && !low.contains("timed out")
        && !low.contains("connection")
        && (s.contains("failed (")
            || s.contains("rejected")
            || s.contains("Pad API error")
            || s.contains("HTTP 4")
            || s.contains("HTTP status client error (4")
            || s.contains("微信文件上限")
            || s.contains("MTProto unavailable")
            || low.contains("download")
            || low.contains("ffmpeg")
            || low.contains("silk"))
}

/// Strips HTML tags and decodes basic entities to obtain clean plain text for Venue titles and Rich headers.
pub(super) fn strip_html_for_plain(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Top-level WeChat protocol control-plane filter matching `v6:src/webui/message-visibility.ts:isControlMessage`.
pub(super) fn is_control_wechat_message(msg_type: i32, raw_xml: &str) -> bool {
    if msg_type == 1 {
        return false;
    }
    let mut xml = raw_xml.trim();
    if let Some(rest) = xml.strip_prefix("<?xml")
        && let Some(end) = rest.find("?>")
    {
        xml = rest[end + 2..].trim();
    }
    if xml.is_empty() || xml.len() > 131_072 {
        return false;
    }
    let lower = xml.to_ascii_lowercase();
    let is_direct_msg_op = lower.starts_with("<msg")
        && lower.find('>').is_some_and(|gt| {
            let after = lower[gt + 1..].trim_start();
            after.starts_with("<op")
                && after
                    .as_bytes()
                    .get(3)
                    .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
        });
    if lower.contains("<name>handoffmaster</name>")
        || lower.contains("<handofflist")
        || is_direct_msg_op
    {
        return true;
    }
    if lower.starts_with("<sysmsg") && lower.ends_with("</sysmsg>") {
        if (lower.contains("type=\"functionmsg\"") || lower.contains("type='functionmsg'"))
            && lower.contains("<functionmsg")
        {
            return true;
        }
        if (lower.contains("type=\"gamecenter\"") || lower.contains("type='gamecenter'"))
            && lower.contains("<gamecenter")
        {
            return true;
        }
        // Silent `ilinkvoip` housekeeping (`<voipmt><cancel...>` / `<dismissapns...>`) with no real invite.
        if (lower.contains("type=\"ilinkvoip\"") || lower.contains("type='ilinkvoip'"))
            && lower.contains("<voipmt")
            && !lower.contains("<invite")
            && (lower.contains("<cancel") || lower.contains("<dismissapns"))
        {
            return true;
        }
    }
    lower.starts_with("<newcount>")
        && lower.ends_with("</version>")
        && lower.contains("</newcount>")
        && lower.contains("<version>")
}

/// Unified red inline cancel button (`pc:cancel`) for all interactive text/login prompts.
pub(crate) fn prompt_cancel_button(en: bool) -> InlineButton {
    InlineButton::callback(if en { "❌ Cancel" } else { "❌ 取消" }, "pc:cancel")
        .with_style("danger")
}

/// Single-row inline keyboard containing the unified cancel button (`pc:cancel`).
pub(crate) fn prompt_cancel_markup(en: bool) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::single_row(vec![prompt_cancel_button(en)])
}

#[cfg(test)]
mod placeholder_and_mtproto_tests {
    use super::*;

    #[test]
    fn placeholder_document_payload_uses_minimal_non_empty_bytes_and_preserves_buttons() {
        let payload = placeholder_document_payload(
            "report.pdf",
            "📄 <b>report.pdf</b>\n大小：<code>12.3 MB</code>".into(),
            vec![vec![OutboxButton {
                text: "📥 下载文件".into(),
                callback_data: Some("wfd:row:42".into()),
                url: None,
                copy_text: None,
                style: Some("primary".into()),
            }]],
        );
        let json = serde_json::to_string(&payload).expect("serialize placeholder document");
        let roundtrip: TelegramDeliveryPayload =
            serde_json::from_str(&json).expect("deserialize placeholder document");
        match roundtrip {
            TelegramDeliveryPayload::Document {
                file_name,
                data_b64,
                buttons,
                caption_html,
                ..
            } => {
                assert_eq!(file_name, "report.pdf");
                let decoded = B64.decode(data_b64).expect("decode base64");
                assert_eq!(decoded, PLACEHOLDER_FILE_BYTES);
                assert!(!decoded.is_empty(), "Telegram Bot API rejects 0-byte uploads");
                assert_eq!(buttons.len(), 1);
                assert_eq!(buttons[0][0].callback_data.as_deref(), Some("wfd:row:42"));
                assert!(caption_html.unwrap_or_default().contains("12.3 MB"));
            }
            other => panic!("expected Document payload, got {other:?}"),
        }
    }

    #[test]
    fn legacy_document_payload_without_buttons_deserializes() {
        let legacy = r#"{"mode":"document","caption_html":null,"file_name":"a.bin","data_b64":"IA=="}"#;
        let parsed: TelegramDeliveryPayload =
            serde_json::from_str(legacy).expect("legacy Document JSON must deserialize");
        match parsed {
            TelegramDeliveryPayload::Document {
                file_name,
                buttons,
                auto_download_wfd_token,
                ..
            } => {
                assert_eq!(file_name, "a.bin");
                assert!(buttons.is_empty());
                assert_eq!(auto_download_wfd_token, None);
            }
            other => panic!("expected Document, got {other:?}"),
        }
    }

    #[test]
    fn placeholder_document_payload_preserves_auto_download_wfd_token() {
        let payload = placeholder_document_payload_with_auto_download(
            "small.log",
            "<a href=\"https://wx.invalid\">Alice</a>\n📄 <b>small.log</b>".into(),
            vec![vec![OutboxButton {
                text: "⏳ 下载中 0%".into(),
                callback_data: Some("noop".into()),
                url: None,
                copy_text: None,
                style: None,
            }]],
            Some("row:99".into()),
        );
        let json = serde_json::to_string(&payload).expect("serialize auto-download placeholder");
        let roundtrip: TelegramDeliveryPayload =
            serde_json::from_str(&json).expect("deserialize auto-download placeholder");
        match roundtrip {
            TelegramDeliveryPayload::Document {
                file_name,
                auto_download_wfd_token,
                caption_html,
                ..
            } => {
                assert_eq!(file_name, "small.log");
                assert_eq!(auto_download_wfd_token.as_deref(), Some("row:99"));
                assert!(caption_html.unwrap_or_default().contains("Alice"));
            }
            other => panic!("expected Document, got {other:?}"),
        }
    }

    #[test]
    fn tg_message_media_classification_distinguishes_document_photo_and_text() {
        let mut msg = synthetic_tg_message(10, -1001);
        assert!(!tg_message_has_media(&msg));
        assert!(!tg_message_is_visual_media(&msg));

        msg.document = Some(telegram::TgDocument {
            file_id: "doc1".into(),
            file_name: Some("a.zip".into()),
            mime_type: None,
            file_size: Some(1),
        });
        assert!(tg_message_has_media(&msg));
        assert!(!tg_message_is_visual_media(&msg));

        msg.document = None;
        msg.photo = Some(vec![telegram::TgPhotoSize {
            file_id: "ph1".into(),
            width: 100,
            height: 100,
            file_size: Some(1000),
        }]);
        assert!(tg_message_has_media(&msg));
        assert!(tg_message_is_visual_media(&msg));
    }

    #[test]
    fn telegram_download_timeout_is_classified_as_definite_pre_wechat_failure() {
        let err1 = anyhow::anyhow!("从 Telegram 下载超时（offset=0, DC=5），请稍后重试");
        let err2 = anyhow::anyhow!("MTProto 获取 Telegram 文件信息超时");
        assert!(is_definite_wechat_send_rejection(&err1));
        assert!(is_definite_wechat_send_rejection(&err2));
    }
}

