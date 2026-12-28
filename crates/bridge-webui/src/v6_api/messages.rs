use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct V6MessagesQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    pub(super) wx_id: Option<String>,
    pub(super) before: Option<i64>,
    #[serde(default)]
    pub(super) after: Option<i64>,
    pub(super) limit: Option<i64>,
    pub(super) q: Option<String>,
    pub(super) token: Option<String>,
}

pub(super) fn clean_name(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("undefined"))
        .map(String::from)
}

pub fn extract_source_xml(source: Option<&str>) -> Option<String> {
    let raw = source?.trim();
    if raw.is_empty() {
        return None;
    }
    let candidate = if raw.starts_with('{') {
        let v: Value = serde_json::from_str(raw).ok()?;
        v.get("xml")
            .or_else(|| v.get("Content"))
            .and_then(Value::as_str)?
            .to_string()
    } else if raw.contains('<') {
        raw.to_string()
    } else {
        return None;
    };
    let trimmed = candidate.trim();
    // Strip optional `<sender_wxid>:\n` group prefix before XML root
    if let Some(idx) = trimmed.find(":\n") {
        let after = trimmed[idx + 2..].trim_start();
        if after.starts_with('<') {
            return Some(after.to_string());
        }
    }
    Some(trimmed.to_string())
}

pub(super) fn strip_simple_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

// v6 paths are one-based positions within the containing transcript
// ("root", "2", "2.3", ...), not indexes into a flattened list.
pub(super) fn transcript_level(xml: &str) -> (bridge_core::ChatRecord, BTreeMap<usize, String>) {
    use quick_xml::{Reader, events::Event};
    let mut reader = Reader::from_str(xml);
    let mut result = String::new();
    let mut nested = BTreeMap::new();
    let mut start = 0;
    let mut index = 0;
    let mut in_item = false;
    loop {
        let before = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Start(tag)) if tag.name().as_ref().eq_ignore_ascii_case(b"dataitem") => {
                index += 1;
                in_item = true;
            }
            Ok(Event::End(tag)) if tag.name().as_ref().eq_ignore_ascii_case(b"dataitem") => {
                in_item = false
            }
            Ok(Event::Start(tag))
                if in_item
                    && matches!(
                        tag.name().as_ref(),
                        b"recordxml" | b"recorditem" | b"recordinfo"
                    ) =>
            {
                let Ok(span) = reader.read_to_end(tag.name()) else {
                    break;
                };
                let raw = xml[span.start as usize..span.end as usize].trim();
                let child = if let Some(text) = raw
                    .strip_prefix("<![CDATA[")
                    .and_then(|x| x.strip_suffix("]]>"))
                {
                    text.to_owned()
                } else if !raw.contains('<') {
                    quick_xml::escape::unescape(raw)
                        .unwrap_or_default()
                        .into_owned()
                } else {
                    raw.to_owned()
                };
                if !child.is_empty() {
                    nested.insert(index, child);
                }
                result.push_str(&xml[start..before]);
                start = reader.buffer_position() as usize;
            }
            Err(_) | Ok(Event::Eof) => break,
            _ => {}
        }
    }
    result.push_str(&xml[start..]);
    (bridge_core::parse_chat_record(&result), nested)
}

pub(super) fn child_path(path: &str, id: usize) -> String {
    if path == "root" {
        id.to_string()
    } else {
        format!("{path}.{id}")
    }
}

pub fn select_transcript(input: &str, path: &str) -> Option<bridge_core::ChatRecord> {
    let mut current_xml = input.to_string();
    if !matches!(path, "root" | "0") {
        if path.len() > 80 || path.split('.').count() > 6 {
            return None;
        }
        for item in path.split('.') {
            let n = item.parse::<usize>().ok()?;
            let mut level = transcript_level(&current_xml);
            current_xml = level.1.remove(&n)?;
        }
    }
    Some(bridge_core::parse_chat_record_top_level(&current_xml))
}

pub(super) fn build_transcript_json(xml: &str) -> Option<Value> {
    let app = bridge_core::parse_app_msg(xml)?;
    if app.record_item.trim().is_empty() {
        return None;
    }
    let mut budget = 300usize;
    let mut text_budget = 100 * 1024usize;
    transcript_json(
        &app.record_item,
        &app.title,
        "root",
        0,
        &mut budget,
        &mut text_budget,
    )
}

fn build_transcript_json_lang(xml: &str, is_en: bool) -> Option<Value> {
    let app = bridge_core::parse_app_msg(xml)?;
    if app.record_item.trim().is_empty() {
        return None;
    }
    let mut budget = 300usize;
    let mut text_budget = 100 * 1024usize;
    transcript_json_lang(
        &app.record_item,
        &app.title,
        "root",
        0,
        &mut budget,
        &mut text_budget,
        is_en,
    )
}

pub(super) fn collect_flat_transcript_attachments(tr: &Value, out: &mut Vec<Value>) {
    if let Some(atts) = tr.get("attachments").and_then(Value::as_array) {
        for a in atts {
            out.push(a.clone());
        }
    }
    if let Some(children) = tr.get("children").and_then(Value::as_array) {
        for c in children {
            collect_flat_transcript_attachments(c, out);
        }
    }
}

pub(super) fn extract_first_href(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let idx = lower.find("href=")?;
    let rest = html[idx + 5..].trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let inner = &rest[1..];
    let end = inner.find(quote)?;
    let url = inner[..end].replace("&amp;", "&");
    if url.starts_with("http://") || url.starts_with("https://") {
        Some(url)
    } else {
        None
    }
}

pub(super) fn transcript_json(
    xml: &str,
    fallback: &str,
    path: &str,
    depth: usize,
    budget: &mut usize,
    text_budget: &mut usize,
) -> Option<Value> {
    transcript_json_lang(
        xml,
        fallback,
        path,
        depth,
        budget,
        text_budget,
        bridge_core::is_default_language_en(),
    )
}

fn transcript_json_lang(
    xml: &str,
    fallback: &str,
    path: &str,
    depth: usize,
    budget: &mut usize,
    text_budget: &mut usize,
    is_en: bool,
) -> Option<Value> {
    if *budget == 0 || depth > 6 {
        return None;
    }
    let (mut rec, mut nested) = transcript_level(xml);
    let mut truncated = rec.entries.len() > *budget;
    rec.entries.truncate(*budget);
    *budget -= rec.entries.len();
    let mut children = Vec::new();
    let default_title = if is_en { "Chat History" } else { "聊天记录" };
    let title = rec
        .title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!fallback.trim().is_empty()).then_some(fallback))
        .unwrap_or(default_title)
        .to_string();

    let mut entries = Vec::with_capacity(rec.entries.len());
    for e in &rec.entries {
        let nested_id = if let Some(child) = nested.remove(&e.index) {
            let key = child_path(path, e.index);
            if let Some(tree) = transcript_json_lang(
                &child,
                default_title,
                &key,
                depth + 1,
                budget,
                text_budget,
                is_en,
            ) {
                children.push(tree);
                Some(key)
            } else {
                truncated = true;
                None
            }
        } else {
            None
        };
        let plain = strip_simple_html_tags(&e.body_html);
        if plain.len() > *text_budget {
            truncated = true;
            break;
        }
        *text_budget -= plain.len();
        let time_str = if e.day.is_empty() {
            e.time.clone()
        } else if e.time.is_empty() {
            e.day.clone()
        } else {
            format!("{} {}", e.day, e.time)
        };
        let matched_att = e
            .image_id
            .as_deref()
            .and_then(|img_id| rec.attachments.iter().find(|a| a.id == img_id))
            .or_else(|| {
                rec.attachments
                    .iter()
                    .find(|a| a.id == e.index.to_string())
            });
        let att_id = e
            .image_id
            .clone()
            .or_else(|| matched_att.map(|a| a.id.clone()));
        let href = extract_first_href(&e.body_html);
        let entry_type = if nested_id.is_some() {
            "record"
        } else if let Some(att) = matched_att {
            match att.kind.as_str() {
                "image" => "image",
                "voice" => "voice",
                "video" => "video",
                "emoji" | "sticker" => "emoji",
                "file" => "file",
                _ => "file",
            }
        } else if e.is_image_only {
            "image"
        } else if href.is_some() {
            "link"
        } else if plain.starts_with("[语音]") || plain.starts_with("[Voice]") {
            "voice"
        } else if plain.starts_with("[视频]") || plain.starts_with("[Video]") {
            "video"
        } else if plain.starts_with("[表情]")
            || plain.starts_with("[动画表情]")
            || plain.starts_with("[Sticker]")
            || plain.starts_with("[Emoji]")
            || plain.starts_with("[Animated Sticker]")
        {
            "emoji"
        } else if plain.starts_with("[小程序]") || plain.starts_with("[Mini Program]") {
            "mini_app"
        } else if plain.starts_with("[文件]") || plain.starts_with("[File]") {
            "file"
        } else if plain.trim().is_empty() {
            "unknown"
        } else {
            "text"
        };
        let mut entry = json!({
            "id": e.index.to_string(),
            "sender": e.sender_name,
            "sourceName": e.sender_name,
            "time": time_str,
            "nestedId": nested_id,
            "type": entry_type,
            "text": plain,
            "attachmentId": att_id,
        });
        if let Some(u) = href
            && let Some(obj) = entry.as_object_mut()
        {
            obj.insert("url".into(), json!(u));
        }
        entries.push(entry);
    }

    let attachments: Vec<Value> = rec
        .attachments
        .iter()
        .map(|a| {
            json!({
                "path": path,
                "id": a.id,
                "type": a.kind,
                "name": a.file_name,
                "title": a.title,
                "size": a.data_len,
            })
        })
        .collect();

    let content = rec
        .entries
        .iter()
        .map(|e| {
            format!(
                "{}: {}",
                e.sender_name,
                strip_simple_html_tags(&e.body_html)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    Some(json!({
        "path": path,
        "title": title,
        "content": content,
        "entries": entries,
        "attachments": attachments,
        "children": children,
        "truncated": truncated,
    }))
}

/// Both v6 JSON source fields and the earlier Rust details metadata are
/// common in upgraded databases. Keep the two readers on the same rules.
pub(super) fn revoke_receipt(msg: &InboxMessage) -> (i64, i64, i64) {
    fn positive(v: &Value) -> Option<i64> {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .filter(|n| *n > 0)
    }
    let src = msg
        .source
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_default();
    let detail = msg
        .details
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_default();
    let client = positive(&src["ClientMsgId"])
        .or_else(|| positive(&src["MsgId"]))
        .or_else(|| positive(&detail["clientMsgId"]))
        .unwrap_or(0);
    let ts = positive(&src["CreateTime"])
        .or_else(|| positive(&detail["createTime"]))
        .unwrap_or(msg.timestamp);
    let ts = if ts > 100_000_000_000 { ts / 1000 } else { ts };
    let app = positive(&src["AppType"]).or_else(|| {
        extract_source_xml(msg.source.as_deref())
            .and_then(|xml| bridge_core::parse_app_msg(&xml))
            .map(|a| a.app_type as i64)
            .filter(|&n| n > 0)
    });
    let file = app == Some(6)
        || (app.is_none()
            && matches!(msg.msg_type.as_deref(), Some("file" | "audio"))
            && matches!(positive(&src["MsgType"]), Some(49) | None));
    (client, ts, if file { 10800 } else { 120 })
}

pub(super) struct MessageFormatCtx<'a> {
    pub(super) known_avatars: Option<&'a std::collections::HashSet<String>>,
    pub(super) wechat_online: bool,
    pub(super) self_wxid: Option<&'a str>,
}

pub(crate) fn inbox_to_chat_message(m: InboxMessage) -> Value {
    inbox_to_chat_message_with_ctx(
        m,
        &MessageFormatCtx {
            known_avatars: None,
            wechat_online: true,
            self_wxid: None,
        },
    )
}

pub(super) fn inbox_to_chat_message_with_ctx(m: InboxMessage, ctx: &MessageFormatCtx<'_>) -> Value {
    inbox_to_chat_message_with_ctx_lang(m, ctx, bridge_core::is_default_language_en())
}

fn inbox_to_chat_message_with_ctx_lang(
    m: InboxMessage,
    ctx: &MessageFormatCtx<'_>,
    is_en: bool,
) -> Value {
    let (client_id, created_at, window) = revoke_receipt(&m);
    let article_revoked = m.revoke_status.as_deref() == Some("revoked");
    let mut details = m
        .details
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let raw_type = m.msg_type.unwrap_or_else(|| "text".into());
    let mut body = m.body;
    let mut msg_type = match raw_type.as_str() {
        "revoke" => "revoke_notice".to_string(),
        "mini_app" => "miniapp".to_string(),
        "sticker" => "emoji".to_string(),
        "video_channel" | "video_account" => "video_account".to_string(),
        _ => raw_type,
    };
    if body.contains("<revokemsg>")
        && let Some(parsed) = bridge_core::parse_revoke(&body)
        && !parsed.replace_msg.is_empty()
    {
        body = parsed.replace_msg;
        msg_type = "revoke_notice".to_string();
    }
    // Strip accidental transport XML stored in `body` for media rows.
    let is_media_type = matches!(
        msg_type.as_str(),
        "image" | "emoji" | "video" | "voice" | "file"
    );
    if is_media_type {
        let trimmed = body.trim_start();
        if trimmed.starts_with("<msg") || trimmed.starts_with("<?xml") {
            body.clear();
        }
    }

    let source_xml = extract_source_xml(m.source.as_deref());
    if matches!(msg_type.as_str(), "app" | "unknown" | "text")
        && let Some(ref xml) = source_xml
        && (xml.contains("<finderFeed") || xml.contains("<finderLive"))
    {
        msg_type = "video_account".to_string();
    }
    if matches!(msg_type.as_str(), "other" | "unknown" | "contact" | "card") {
        let parsed_card = source_xml
            .as_deref()
            .and_then(bridge_core::parse_friend_card_xml)
            .or_else(|| {
                let trimmed = body.trim_start();
                ((trimmed.starts_with("<?xml") || trimmed.starts_with("<msg"))
                    && body.contains("bigheadimgurl="))
                .then(|| bridge_core::parse_friend_card_xml(&body))
                .flatten()
            });
        if let Some(card) = parsed_card {
            msg_type = "contact".to_string();
            let title = if !card.nickname.trim().is_empty() {
                card.nickname.trim().to_string()
            } else if !card.alias.trim().is_empty() {
                card.alias.trim().to_string()
            } else {
                card.username.trim().to_string()
            };
            let card_kind = if card.username.starts_with("gh_") || (card.cert_flag & 8) != 0 {
                "official"
            } else if card.username.ends_with("@openim") {
                "enterprise"
            } else {
                "person"
            };
            let can_add_friend = card_kind == "person"
                && !card.username.trim().is_empty()
                && ctx.self_wxid != Some(card.username.as_str());
            let mut obj = details
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            obj.entry("title".to_string()).or_insert_with(|| json!(title));
            obj.entry("wxId".to_string())
                .or_insert_with(|| json!(card.username));
            obj.insert("cardKind".into(), json!(card_kind));
            obj.insert("canAddFriend".into(), json!(can_add_friend));
            if !card.alias.trim().is_empty() {
                obj.entry("alias".to_string())
                    .or_insert_with(|| json!(card.alias.trim()));
            }
            if !card.province.trim().is_empty() {
                obj.entry("province".to_string())
                    .or_insert_with(|| json!(card.province.trim()));
            }
            if !card.city.trim().is_empty() {
                obj.entry("city".to_string())
                    .or_insert_with(|| json!(card.city.trim()));
            }
            let avatar = if !card.big_head_img_url.trim().is_empty() {
                card.big_head_img_url.trim()
            } else {
                card.small_head_img_url.trim()
            };
            if !avatar.is_empty() {
                obj.entry("avatarUrl".to_string())
                    .or_insert_with(|| json!(avatar));
            }
            details = Some(Value::Object(obj));
            let trimmed = body.trim_start();
            if trimmed.is_empty() || trimmed.starts_with("<?xml") || trimmed.starts_with("<msg") {
                body = title;
            }
        } else if msg_type == "other"
            && (body.trim_start().starts_with("<?xml") || body.trim_start().starts_with("<msg"))
            && body.contains("bigheadimgurl=")
        {
            msg_type = "contact".to_string();
            body.clear();
        }
    }
    // Mark unrecoverable legacy rows (no cached attachmentId and no XML source) as unavailable
    // so WebUI displays a clean notice instead of firing doomed 404 requests.
    if is_media_type
        && m.attachment_id
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        && source_xml.is_none()
    {
        let mut obj = details
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        obj.insert("attachmentUnavailable".into(), json!(true));
        details = Some(Value::Object(obj));
    }
    let mut transcript: Option<Value> = None;

    if msg_type == "chat_histroy"
        && let Some(ref xml) = source_xml
    {
        transcript = build_transcript_json_lang(xml, is_en);
    }

    let is_room_wx = m.wxid.ends_with("@chatroom") || m.wxid.ends_with("@im.chatroom");
    let rp_owned = ctx
        .self_wxid
        .is_none_or(|me| red_packet_owned_by_account(m.source.as_deref(), me));

    // Derive missing `details` cleanly from stored `source` XML for historical v6 & Rust rows.
    if let Some(ref xml) = source_xml {
        match msg_type.as_str() {
            "file" if details.is_none() => {
                if let Some(app) = bridge_core::parse_app_msg(xml) {
                    details = Some(json!({
                        "title": if app.title.is_empty() { body.clone() } else { app.title },
                        "size": app.total_len,
                    }));
                }
            }
            "link" | "official_account" | "article" if details.is_none() => {
                let articles = bridge_core::parse_official_articles_xml(xml);
                if !articles.is_empty() {
                    let first_title = articles[0].title.clone();
                    let first_desc = articles[0].digest.clone();
                    let first_url = articles[0].url.clone();
                    let first_cover = articles[0].cover_url.clone();
                    let mapped: Vec<Value> = articles
                        .into_iter()
                        .map(|a| {
                            json!({
                                "title": a.title,
                                "description": a.digest,
                                "coverUrl": a.cover_url,
                                "url": a.url,
                            })
                        })
                        .collect();
                    details = Some(json!({
                        "title": first_title,
                        "description": first_desc,
                        "url": first_url,
                        "coverUrl": first_cover,
                        "articles": mapped,
                    }));
                } else if let Some(app) = bridge_core::parse_app_msg(xml) {
                    let mut obj = json!({
                        "title": app.title,
                        "description": app.des,
                        "url": app.url,
                    });
                    if !app.thumb_url.trim().is_empty()
                        && let Some(map) = obj.as_object_mut()
                    {
                        map.insert("coverUrl".into(), json!(app.thumb_url.trim()));
                    }
                    details = Some(obj);
                }
            }
            "miniapp" if details.is_none() => {
                let mp = bridge_core::parse_mini_program_xml(xml);
                let title = if !mp.title.is_empty() {
                    mp.title
                } else {
                    body.clone()
                };
                details = Some(json!({
                    "title": title,
                    "description": if !mp.description.is_empty() { mp.description } else { mp.app_name },
                    "url": mp.web_url,
                }));
            }
            "location" if details.is_none() => {
                if let Some(loc) = bridge_core::parse_location_xml(xml) {
                    details = Some(json!({
                        "title": if !loc.poi_name.is_empty() { loc.poi_name } else { loc.label.clone() },
                        "description": loc.label,
                        "latitude": loc.latitude,
                        "longitude": loc.longitude,
                    }));
                }
            }
            "contact" if details.is_none() => {
                if let Some(card) = bridge_core::parse_friend_card_xml(xml) {
                    let title = if !card.nickname.trim().is_empty() {
                        card.nickname
                    } else if !card.alias.trim().is_empty() {
                        card.alias
                    } else {
                        card.username.clone()
                    };
                    details = Some(json!({
                        "title": title,
                        "wxId": card.username,
                    }));
                }
            }
            "quote" if details.is_none() => {
                if let Some(q) = bridge_core::parse_quote(xml) {
                    details = Some(json!({
                        "replyTo": {
                            "remoteId": q.refer_svrid,
                            "name": q.refer_displayname,
                            "preview": if q.refer_type == 1 {
                                q.refer_content
                            } else if is_en {
                                "[Quoted Message]".into()
                            } else {
                                "[引用消息]".into()
                            },
                        }
                    }));
                }
            }
            "voice" => {
                let mut obj = details
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                let dur_ms: u64 = media::extract_xml_attr(xml, "voicelength")
                    .parse()
                    .unwrap_or(0);
                if dur_ms > 0 {
                    obj.insert("durationMs".into(), json!(dur_ms));
                    obj.insert("durationSec".into(), json!((dur_ms / 1000).max(1)));
                }
                if let Some(tr) = voice_channels::extract_existing_voice_transcript(&body) {
                    obj.insert("transcriptText".into(), json!(tr));
                }
                let can_transcribe = !article_revoked
                    && (m.remote_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty() && s.trim() != "0")
                        || m.attachment_id
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty()));
                obj.insert("canTranscribe".into(), json!(can_transcribe));
                details = Some(Value::Object(obj));
                if voice_channels::extract_existing_voice_transcript(&body).is_none() {
                    body.clear();
                }
            }
            "video_account" => {
                let mut obj = details
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                if let Some(ch) = bridge_core::parse_channels_xml(xml) {
                    let nickname = if !ch.nickname.is_empty() {
                        ch.nickname
                    } else {
                        obj.get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string()
                    };
                    let description = if !ch.description.is_empty() {
                        ch.description
                    } else {
                        obj.get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string()
                    };
                    let has_cached = m
                        .attachment_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty());
                    let can_play = !article_revoked
                        && !ch.is_live
                        && (has_cached || (ctx.wechat_online && !ch.object_id.is_empty()));
                    let mut va = json!({
                        "nickname": nickname,
                        "description": description,
                        "durationSec": ch.duration_sec,
                        "isLive": ch.is_live,
                        "canPlay": can_play,
                    });
                    if (!ch.cover_url.is_empty() || !ch.object_id.is_empty())
                        && !article_revoked
                        && let Some(va_map) = va.as_object_mut()
                    {
                        va_map.insert(
                            "coverPath".into(),
                            json!(format!("/api/media/video-account/{}/cover", m.id)),
                        );
                    }
                    obj.insert("videoAccount".into(), va);
                } else if !obj.contains_key("videoAccount") {
                    let fallback_desc = if matches!(
                        body.trim().to_ascii_lowercase().as_str(),
                        "" | "[video_account]" | "[视频号]" | "[channels]" | "[video account]"
                    ) {
                        obj.get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string()
                    } else {
                        body.trim().to_string()
                    };
                    let fallback_nick = obj
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    obj.insert(
                        "videoAccount".into(),
                        json!({
                            "nickname": fallback_nick,
                            "description": fallback_desc,
                            "durationSec": 0,
                            "isLive": false,
                            "canPlay": false,
                        }),
                    );
                }
                details = Some(Value::Object(obj));
                body.clear();
            }
            "red_packet" => {
                let parsed_rp = bridge_core::parse_red_packet_xml(xml);
                let has_rp = details.as_ref().and_then(|d| d.get("redPacket")).is_some();
                if let Some(rp) = parsed_rp {
                    let rp_title = if !rp.wishing.trim().is_empty() {
                        rp.wishing.trim().to_string()
                    } else if !rp.title.trim().is_empty() {
                        rp.title.trim().to_string()
                    } else if !body.trim().is_empty() {
                        body.trim().to_string()
                    } else {
                        if is_en {
                            "WeChat Red Packet"
                        } else {
                            "微信红包"
                        }
                        .into()
                    };
                    let can_open = ctx.wechat_online
                        && !article_revoked
                        && rp_owned
                        && rp.is_claimable()
                        && !(m.direction == "outgoing" && !is_room_wx);
                    let mut rp_obj = json!({
                        "title": rp_title,
                        "canOpen": can_open,
                    });
                    if rp.cover_url.is_some()
                        && !article_revoked
                        && let Some(map) = rp_obj.as_object_mut()
                    {
                        map.insert(
                            "coverPath".into(),
                            json!(format!("/api/media/red-packet/{}", m.id)),
                        );
                    }
                    let mut obj = details
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default();
                    obj.insert("redPacket".into(), rp_obj);
                    details = Some(Value::Object(obj));
                } else if !has_rp {
                    let mut obj = details
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default();
                    obj.insert(
                        "redPacket".into(),
                        json!({
                            "title": if body.trim().is_empty() {
                                if is_en { "WeChat Red Packet" } else { "微信红包" }
                            } else {
                                body.trim()
                            },
                            "canOpen": false,
                        }),
                    );
                    details = Some(Value::Object(obj));
                }
                body.clear();
            }
            _ => {}
        }
    } else if msg_type == "voice" {
        let mut obj = details
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if let Some(tr) = voice_channels::extract_existing_voice_transcript(&body) {
            obj.insert("transcriptText".into(), json!(tr));
        }
        let can_transcribe = !article_revoked
            && (m.remote_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty() && s.trim() != "0")
                || m.attachment_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()));
        obj.insert("canTranscribe".into(), json!(can_transcribe));
        details = Some(Value::Object(obj));
        if voice_channels::extract_existing_voice_transcript(&body).is_none() {
            body.clear();
        }
    } else if msg_type == "video_account" {
        let mut obj = details
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if !obj.contains_key("videoAccount") {
            let fallback_desc = if matches!(
                body.trim().to_ascii_lowercase().as_str(),
                "" | "[video_account]" | "[视频号]" | "[channels]" | "[video account]"
            ) {
                obj.get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            } else {
                body.trim().to_string()
            };
            let fallback_nick = obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            obj.insert(
                "videoAccount".into(),
                json!({
                    "nickname": fallback_nick,
                    "description": fallback_desc,
                    "durationSec": 0,
                    "isLive": false,
                    "canPlay": m.attachment_id.as_deref().is_some_and(|s| !s.trim().is_empty()) && !article_revoked,
                }),
            );
        }
        details = Some(Value::Object(obj));
        body.clear();
    } else if msg_type == "red_packet" {
        let has_rp = details.as_ref().and_then(|d| d.get("redPacket")).is_some();
        if !has_rp {
            let mut obj = details
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            obj.insert(
                "redPacket".into(),
                json!({
                    "title": if body.trim().is_empty() {
                        if is_en { "WeChat Red Packet" } else { "微信红包" }
                    } else {
                        body.trim()
                    },
                    "canOpen": false,
                }),
            );
            details = Some(Value::Object(obj));
        }
        body.clear();
    }
    let effective_sender_id = m
        .sender_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if m.direction == "outgoing" {
                ctx.self_wxid.map(str::trim).filter(|s| !s.is_empty())
            } else {
                None
            }
        });
    let sender_name = clean_name(m.sender_name.as_deref());
    let sender_display = sender_name
        .clone()
        .or_else(|| effective_sender_id.map(str::to_string));
    let sender_has_avatar = effective_sender_id.is_some_and(|sid| match ctx.known_avatars {
        Some(set) => set.contains(sid),
        None => true,
    });
    let ts_sec = if m.timestamp > 100_000_000_000 {
        m.timestamp / 1000
    } else {
        m.timestamp
    };
    let now_sec = Utc::now().timestamp();
    let revoke_status = m
        .revoke_status
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "none".into());
    let has_remote = m
        .remote_id
        .as_deref()
        .is_some_and(|s| !s.is_empty() && s != "0");
    let own_account_match = match ctx.self_wxid {
        Some(me) if !me.is_empty() => m.sender_id.as_deref() == Some(me),
        _ => m.sender_id.as_deref().is_some_and(|s| !s.trim().is_empty()),
    };
    let revoke_unavailable_reason: Option<&'static str> =
        if m.direction != "outgoing" || !own_account_match {
            Some("revokeOwnOnly")
        } else if revoke_status == "revoked" {
        Some("revoked")
    } else if !matches!(m.status.as_str(), "sent" | "submitted") {
        Some("messageNotSubmitted")
    } else if !has_remote || client_id <= 0 || created_at <= 0 {
        Some("revokeUnavailable")
    } else if created_at > now_sec + 5 || now_sec.saturating_sub(created_at) >= window {
        Some("revokeExpired")
    } else if !matches!(revoke_status.as_str(), "none" | "unknown" | "failed") {
        Some("revokeUnavailable")
    } else {
        None
    };
    let can_revoke = revoke_unavailable_reason.is_none();
    let revoke_deadline = can_revoke.then(|| created_at + window);
    let status = if m.direction == "outgoing" && m.status == "sent" {
        "submitted".to_string()
    } else {
        m.status
    };
    if matches!(msg_type.as_str(), "link" | "official_account" | "article") {
        covers::enrich(&mut details, m.source.as_deref(), m.id, article_revoked);
    }
    if matches!(msg_type.as_str(), "file" | "audio")
        && let Some(att_id) = m.attachment_id.as_deref().filter(|id| is_strict_media_uuid(id))
    {
        let has_title = details
            .as_ref()
            .and_then(|d| d.get("title"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let has_size = details
            .as_ref()
            .and_then(|d| d.get("size"))
            .and_then(Value::as_u64)
            .is_some_and(|n| n > 0);
        if (!has_title || !has_size)
            && let Ok(raw_meta) = std::fs::read(webui_media_dir().join(format!("{att_id}.meta.json")))
            && let Ok(meta) = serde_json::from_slice::<Value>(&raw_meta)
        {
            let mut obj = details
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            if !has_title
                && let Some(name) = meta
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                obj.insert("title".into(), json!(name));
            }
            if !has_size
                && let Some(size) = meta.get("size").and_then(Value::as_u64).filter(|&n| n > 0)
            {
                obj.insert("size".into(), json!(size));
            }
            if obj.get("mime").is_none()
                && let Some(mime) = meta
                    .get("mime")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                obj.insert("mime".into(), json!(mime));
            }
            details = Some(Value::Object(obj));
        }
    }
    if is_room_wx
        && details.as_ref().and_then(|d| d.get("mentions")).is_none()
        && let Some(raw_src) = m.source.as_deref()
        && let Ok(src_json) = serde_json::from_str::<Value>(raw_src)
        && let Some(msg_source) = src_json.get("MsgSource").and_then(Value::as_str)
    {
        let self_ref = ctx
            .self_wxid
            .or_else(|| src_json.get("SelfWxid").and_then(Value::as_str))
            .unwrap_or("");
        let det = bridge_core::detect_wechat_self_mention(Some(msg_source), self_ref);
        if !det.at_user_list.is_empty() {
            let member_ids: Vec<String> = det
                .at_user_list
                .into_iter()
                .filter(|id| !id.eq_ignore_ascii_case("notify@all"))
                .collect();
            let mut obj = details
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            obj.insert(
                "mentions".into(),
                json!({
                    "memberIds": member_ids,
                    "all": det.mentioned_all,
                    "mentionsMe": det.mentioned_self || det.mentioned_all,
                }),
            );
            details = Some(Value::Object(obj));
        }
    }
    let mut flat_tr_attachments = Vec::new();
    if let Some(ref tr) = transcript {
        collect_flat_transcript_attachments(tr, &mut flat_tr_attachments);
    }
    let time_iso = bridge_core::format_local_time_iso(ts_sec);
    let mut out = json!({
        "id": m.id,
        "requestId": m.request_id,
        "wxId": m.wxid,
        "remoteId": m.remote_id,
        "senderId": effective_sender_id,
        "senderName": sender_name,
        "senderDisplayName": sender_display,
        "senderHasAvatar": sender_has_avatar,
        "body": body,
        "bodyFormat": m.body_format,
        "direction": if m.direction == "outgoing" { "outgoing" } else { "incoming" },
        "type": msg_type,
        "status": status,
        "timestamp": ts_sec,
        "time": time_iso,
        "attachmentId": m.attachment_id,
        "telegramStatus": m.telegram_status.as_deref().unwrap_or("skipped"),
        "telegramTracked": matches!(
            m.telegram_status.as_deref(),
            Some("synced" | "sent" | "pending" | "queued" | "failed" | "unknown" | "unverified" | "syncing")
        ),
        "revokeStatus": revoke_status,
        "revokeTelegramStatus": m.revoke_telegram_status.as_deref().unwrap_or("none"),
        "revokeWindowSeconds": window,
        "canRevoke": can_revoke,
        "revokeDeadline": revoke_deadline,
        "revokeUnavailableReason": revoke_unavailable_reason,
        "details": details,
    });
    if let Some(tr) = transcript
        && let Some(map) = out.as_object_mut()
    {
        map.insert("transcript".into(), tr);
    }
    if !flat_tr_attachments.is_empty()
        && let Some(map) = out.as_object_mut()
    {
        map.insert("transcriptAttachments".into(), json!(flat_tr_attachments));
    }
    out
}

pub(super) async fn load_message_format_context(
    state: &WebUiState,
    rows: &[InboxMessage],
) -> (std::collections::HashSet<String>, bool, Option<String>) {
    let mut avatars = std::collections::HashSet::new();
    let session = state.store.get_session().await.ok().flatten();
    let wechat_online = state.is_wechat_online(session.is_some());
    let self_wxid = session.map(|s| s.wxid).filter(|s| !s.trim().is_empty());

    let cached_urls = state.avatar_urls.read().await;
    let cached_bytes = state.avatar_bytes.read().await;
    let mut sender_ids: std::collections::HashSet<&str> = rows
        .iter()
        .filter_map(|r| r.sender_id.as_deref())
        .filter(|s| !s.trim().is_empty())
        .collect();
    if let Some(ref me) = self_wxid {
        sender_ids.insert(me.as_str());
    }
    let storage_root = std::env::var("STORAGE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("storage"));
    let cache_dir = storage_root.join("webui-avatars");

    for sid in sender_ids {
        if cached_urls.contains_key(sid) || cached_bytes.contains_key(sid) {
            avatars.insert(sid.to_string());
            continue;
        }
        if self_wxid.as_deref() == Some(sid) {
            let safe_id: String = sid
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@' | '.'))
                .collect();
            let has_disk = ["png", "jpg", "webp"]
                .iter()
                .any(|ext| cache_dir.join(format!("{safe_id}.{ext}")).exists());
            if wechat_online || has_disk {
                avatars.insert(sid.to_string());
                continue;
            }
        }
        if let Ok(Some(c)) = state.store.get_contact(sid).await
            && !c.avatar_url.trim().is_empty()
        {
            avatars.insert(sid.to_string());
        }
    }
    drop(cached_bytes);
    drop(cached_urls);
    (avatars, wechat_online, self_wxid)
}

pub(super) async fn handle_v6_messages_get(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<V6MessagesQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let before = q.before.filter(|&b| b > 0);
    let after = q.after.filter(|&a| a > 0);
    if before.is_some() && after.is_some() {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let server_time = Utc::now().timestamp();

    if let Some(wxid) = q.wx_id.as_deref().filter(|s| !s.trim().is_empty()) {
        let query = q.q.as_deref().unwrap_or("").trim();
        if query.chars().count() > 100 || wxid.chars().count() > 256 {
            return error(StatusCode::BAD_REQUEST, "invalidRequest");
        }
        let rows_res = if let Some(after_id) = after {
            if !query.is_empty() {
                return error(StatusCode::BAD_REQUEST, "invalidRequest");
            }
            state
                .store
                .list_inbox_messages_after(wxid, after_id, limit + 1)
                .await
        } else if query.is_empty() {
            state
                .store
                .list_inbox_messages(wxid, before, limit + 1)
                .await
        } else {
            state
                .store
                .search_inbox(wxid, query, before, limit + 1)
                .await
        };
        match rows_res {
            Ok(mut rows) => {
                let has_more = rows.len() > limit as usize;
                if has_more {
                    if after.is_some() {
                        rows.pop();
                    } else {
                        rows.remove(0);
                    }
                }
                // Enrich group sender names from cached contacts remarks & room_members so raw wxids / "undefined" never leak.
                if wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom") {
                    let mut member_map: HashMap<String, String> = HashMap::new();
                    if let Ok(members) = state.store.list_room_members(wxid).await {
                        for mb in members {
                            if let Some(best) = clean_name(Some(mb.best_name())) {
                                member_map.insert(mb.wxid, best);
                            }
                        }
                    }
                    let sender_ids: std::collections::HashSet<String> = rows
                        .iter()
                        .filter_map(|r| r.sender_id.clone())
                        .collect();
                    for sid in sender_ids {
                        if let Ok(Some(c)) = state.store.get_contact(&sid).await
                            && let Some(rem) = clean_name(Some(&c.remark))
                        {
                            member_map.insert(sid, rem);
                        }
                    }
                    for row in &mut rows {
                        if let Some(sid) = row.sender_id.as_deref()
                            && let Some(best) = member_map.get(sid)
                        {
                            row.sender_name = Some(best.clone());
                        }
                    }
                }
                let next_before = rows.first().map(|m| m.id).unwrap_or(0);
                let next_after = rows.last().map(|m| m.id).unwrap_or(after.unwrap_or(0));
                let (avatars, wechat_online, self_wxid) =
                    load_message_format_context(&state, &rows).await;
                let fallback_lang = if bridge_core::is_default_language_en() {
                    "en-US"
                } else {
                    "zh-CN"
                };
                let is_en = request_is_en(&headers, fallback_lang);
                let fmt_ctx = MessageFormatCtx {
                    known_avatars: Some(&avatars),
                    wechat_online,
                    self_wxid: self_wxid.as_deref(),
                };
                let messages: Vec<Value> = rows
                    .into_iter()
                    .map(|r| inbox_to_chat_message_with_ctx_lang(r, &fmt_ctx, is_en))
                    .collect();
                Json(json!({
                    "messages": messages,
                    "serverTime": server_time,
                    "hasMore": has_more,
                    "before": next_before,
                    "after": next_after,
                }))
                .into_response()
            }
            Err(e) => internal_err(e),
        }
    } else {
        match state
            .store
            .list_inbox_conversations(q.q.as_deref(), limit)
            .await
        {
            Ok(conversations) => Json(json!({
                "conversations": conversations,
                "serverTime": server_time,
            }))
            .into_response(),
            Err(e) => internal_err(e),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct V6UpdatesQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    pub(super) wx_id: Option<String>,
    pub(super) ids: Option<String>,
    pub(super) q: Option<String>,
    pub(super) token: Option<String>,
}

pub(super) async fn handle_messages_updates(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<V6UpdatesQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    let server_time = Utc::now().timestamp();
    let Some(wxid) = q
        .wx_id
        .as_deref()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256)
    else {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    };
    let filter = q.q.as_deref().unwrap_or("").trim().to_lowercase();
    let ids = q
        .ids
        .as_deref()
        .unwrap_or("")
        .split(',')
        .collect::<Vec<_>>();
    if ids.len() > 100 || filter.chars().count() > 100 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let mut member_map: HashMap<String, String> = HashMap::new();
    if (wxid.ends_with("@chatroom") || wxid.ends_with("@im.chatroom"))
        && let Ok(members) = state.store.list_room_members(wxid).await
    {
        for mb in members {
            if let Some(best) = clean_name(Some(mb.best_name())) {
                member_map.insert(mb.wxid, best);
            }
        }
    }
    let mut matched_rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in ids {
        let Some(id) = raw
            .parse::<i64>()
            .ok()
            .filter(|v| *v > 0 && *v <= 9007199254740991)
        else {
            return error(StatusCode::BAD_REQUEST, "invalidRequest");
        };
        if seen.insert(id)
            && let Some(mut row) = match state.store.get_inbox_message(id).await {
                Ok(v) => v,
                Err(e) => return internal_err(e),
            }
            && row.hidden == 0
            && row.wxid == wxid
        {
            if wxid.ends_with("@chatroom")
                && let Some(sid) = row.sender_id.as_deref()
            {
                if let Ok(Some(c)) = state.store.get_contact(sid).await
                    && let Some(rem) = clean_name(Some(&c.remark))
                {
                    row.sender_name = Some(rem);
                } else if let Some(best) = member_map.get(sid) {
                    row.sender_name = Some(best.clone());
                }
            }
            if filter.is_empty()
                || row.body.to_lowercase().contains(&filter)
                || row
                    .sender_name
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase().contains(&filter))
            {
                matched_rows.push(row);
            }
        }
    }
    let (avatars, wechat_online, self_wxid) =
        load_message_format_context(&state, &matched_rows).await;
    let fallback_lang = if bridge_core::is_default_language_en() {
        "en-US"
    } else {
        "zh-CN"
    };
    let is_en = request_is_en(&headers, fallback_lang);
    let fmt_ctx = MessageFormatCtx {
        known_avatars: Some(&avatars),
        wechat_online,
        self_wxid: self_wxid.as_deref(),
    };
    let messages: Vec<Value> = matched_rows
        .into_iter()
        .map(|r| inbox_to_chat_message_with_ctx_lang(r, &fmt_ctx, is_en))
        .collect();
    Json(json!({ "messages": messages, "serverTime": server_time })).into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct V6LocateQuery {
    #[serde(rename = "wxId", alias = "wxid")]
    wx_id: String,
    id: Option<i64>,
    #[serde(rename = "remoteId", alias = "remoteid")]
    remote_id: Option<String>,
    token: Option<String>,
}

pub(super) async fn handle_messages_locate(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(q): Query<V6LocateQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, q.token.as_deref()) {
        return resp;
    }
    if q.wx_id.trim().is_empty() || q.wx_id.chars().count() > 256 {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let remote_trimmed = q
        .remote_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(rem) = remote_trimmed {
        let valid_remote = rem.len() <= 64
            && (rem.bytes().all(|b| b.is_ascii_digit())
                || rem
                    .strip_prefix("legacy:")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                || rem
                    .strip_prefix("revoke:")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())));
        if !valid_remote {
            return error(StatusCode::BAD_REQUEST, "invalidRequest");
        }
    }
    let has_id = q.id.is_some_and(|id| id > 0);
    let has_remote = remote_trimmed.is_some();
    if !has_id && !has_remote {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }
    let target = if let Some(id) = q.id.filter(|id| *id > 0) {
        state
            .store
            .get_inbox_message(id)
            .await
            .ok()
            .flatten()
            .filter(|m| remote_trimmed.is_none_or(|r| m.remote_id.as_deref() == Some(r)))
    } else if let Some(remote) = remote_trimmed {
        match state.store.get_inbox_by_remote(&q.wx_id, remote).await {
            Ok(v) => v,
            Err(e) => return internal_err(e),
        }
    } else {
        None
    };
    let Some(target) = target.filter(|m| m.hidden == 0 && m.wxid == q.wx_id) else {
        return error(StatusCode::NOT_FOUND, "messageMissing");
    };
    let resolved_target = target.id;
    let mut rows = match state
        .store
        .list_inbox_messages(&q.wx_id, Some(target.id), 26)
        .await
    {
        Ok(v) => v,
        Err(e) => return internal_err(e),
    };
    let has_more = rows.len() > 25;
    if has_more {
        rows.remove(0);
    }
    let mut newer = match state.store.inbox_next(&q.wx_id, target.id, 25).await {
        Ok(v) => v,
        Err(e) => return internal_err(e),
    };
    let has_newer = newer.len() > 24;
    newer.truncate(24);
    rows.push(target);
    rows.extend(newer);
    let before = rows.first().map(|m| m.id).unwrap_or(0);
    if q.wx_id.ends_with("@chatroom") || q.wx_id.ends_with("@im.chatroom") {
        let mut member_map: HashMap<String, String> = HashMap::new();
        if let Ok(members) = state.store.list_room_members(&q.wx_id).await {
            for mb in members {
                if let Some(best) = clean_name(Some(mb.best_name())) {
                    member_map.insert(mb.wxid, best);
                }
            }
        }
        if let Ok(contacts) = state.store.list_contacts(None, 10000).await {
            for c in contacts {
                if let Some(remark) = clean_name(Some(&c.remark)) {
                    member_map.insert(c.wxid, remark);
                }
            }
        }
        for row in &mut rows {
            if let Some(sid) = row.sender_id.as_deref()
                && let Some(best) = member_map.get(sid)
            {
                row.sender_name = Some(best.clone());
            }
        }
    }
    let (avatars, wechat_online, self_wxid) = load_message_format_context(&state, &rows).await;
    let fallback_lang = if bridge_core::is_default_language_en() {
        "en-US"
    } else {
        "zh-CN"
    };
    let is_en = request_is_en(&headers, fallback_lang);
    let fmt_ctx = MessageFormatCtx {
        known_avatars: Some(&avatars),
        wechat_online,
        self_wxid: self_wxid.as_deref(),
    };
    let messages: Vec<Value> = rows
        .into_iter()
        .map(|r| inbox_to_chat_message_with_ctx_lang(r, &fmt_ctx, is_en))
        .collect();
    Json(json!({
        "messages": messages,
        "serverTime": Utc::now().timestamp(),
        "hasMore": has_more,
        "hasNewer": has_newer,
        "before": before,
        "targetId": resolved_target,
    }))
    .into_response()
}

