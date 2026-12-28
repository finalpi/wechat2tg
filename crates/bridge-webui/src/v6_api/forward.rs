use super::*;
use bridge_core::AccountSession;
use chrono::{Local, TimeZone};
use md5::Md5;

const MAX_FORWARD_TARGETS: usize = 10;
const MAX_FORWARD_MESSAGES: usize = 50;
/// Maximum file size uploaded via `/Tools/UploadFileBinary` for merged chat-record items.
const MAX_RECORD_UPLOAD_BYTES: usize = 25 * 1024 * 1024 - 1024;
/// Reuse existing WeChat CDN fields directly when the source message is younger than 6 days.
const CDN_REUSE_MAX_AGE_SECS: i64 = 6 * 24 * 3600;

fn default_forward_mode() -> String {
    "single".into()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ForwardMessagesRequest {
    pub(super) target_wx_ids: Vec<String>,
    pub(super) message_ids: Vec<i64>,
    #[serde(default = "default_forward_mode")]
    pub(super) mode: String,
    #[serde(default)]
    pub(super) title: Option<String>,
    #[serde(default)]
    pub(super) note: Option<String>,
}

/// Extracts the inner `<appmsg ...>...</appmsg>` element from a WeChat message XML string.
pub fn extract_appmsg_fragment(xml: &str) -> Option<String> {
    let start = xml.find("<appmsg")?;
    let end_rel = xml[start..].rfind("</appmsg>")?;
    let end = start + end_rel + "</appmsg>".len();
    Some(xml[start..end].to_string())
}

/// Builds a clean `AppMsg(type=6)` XML payload reusing a WeChat `@cdn_...` `<attachid>`
/// (without `<overwrite_newmsgid>` / `<fileuploadtoken>` which cause WeChat `ret=-2`).
/// Allows zero-upload instant forwarding of recent WeChat files.
pub fn build_clean_file_forward_xml(
    title: &str,
    total_len: u64,
    attach_id: &str,
    file_ext: &str,
) -> Option<String> {
    let att = attach_id.trim();
    if !att.starts_with("@cdn_") || total_len == 0 {
        return None;
    }
    let esc = bridge_core::escape_html;
    let safe_title = if title.trim().is_empty() {
        "file"
    } else {
        title.trim()
    };
    let ext = if !file_ext.trim().is_empty() {
        file_ext.trim()
    } else {
        safe_title.rsplit_once('.').map(|(_, e)| e).unwrap_or("")
    };
    Some(format!(
        "<appmsg appid='wxeb7ec651dd0aefa9' sdkver=''><title>{}</title><des></des><action></action><type>6</type><content></content><url></url><lowurl></lowurl><appattach><totallen>{}</totallen><attachid>{}</attachid><fileext>{}</fileext></appattach><extinfo></extinfo></appmsg>",
        esc(safe_title),
        total_len,
        esc(att),
        esc(ext),
    ))
}

/// Extracts a reusable `@cdn_...` file attachid from a parsed `AppMsg`, synthesizing
/// `@cdn_<cdn_attach_url>_<aes_key>_1` when `<attachid>` is omitted.
pub fn extract_reusable_file_attach_id(app: &bridge_core::ParsedAppMsg) -> Option<String> {
    let att = app.attach_id.trim();
    if att.starts_with("@cdn_") {
        return Some(att.to_string());
    }
    let url = app.cdn_attach_url.trim();
    let key = app.aes_key.trim();
    if !url.is_empty() && !key.is_empty() {
        return Some(format!("@cdn_{url}_{key}_1"));
    }
    None
}

/// Extracts the inner `<recordinfo ...>...</recordinfo>` XML from a `chat_histroy` message.
fn extract_recordinfo_xml(xml: &str) -> Option<String> {
    let app = bridge_core::parse_app_msg(xml)?;
    let rec = app.record_item.trim();
    if rec.is_empty() {
        return None;
    }
    if let Some(start) = rec.find("<recordinfo")
        && let Some(end_rel) = rec[start..].rfind("</recordinfo>")
    {
        return Some(rec[start..start + end_rel + "</recordinfo>".len()].to_string());
    }
    Some(rec.to_string())
}

/// Safely escapes `]]>` sequences so content can be embedded inside `<![CDATA[...]]>`.
pub fn escape_cdata(raw: &str) -> String {
    raw.replace("]]>", "]]]]><![CDATA[>")
}

pub fn md5_hex(bytes: &[u8]) -> String {
    format!("{:x}", <Md5 as md5::Digest>::digest(bytes))
}

pub fn format_record_time(ts: i64) -> String {
    let dt = Local
        .timestamp_opt(ts.max(0), 0)
        .single()
        .unwrap_or_else(Local::now);
    dt.format("%Y-%m-%d %H:%M").to_string()
}

fn parse_details_json(msg: &InboxMessage) -> Value {
    msg.details
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null)
}

fn is_recent_for_cdn_reuse(ts: i64) -> bool {
    let now = Utc::now().timestamp();
    ts > 0 && now.saturating_sub(ts) < CDN_REUSE_MAX_AGE_SECS
}

fn resolve_sender_label(msg: &InboxMessage, self_name: &str) -> String {
    if msg.direction == "outgoing" {
        return self_name.to_string();
    }
    msg.sender_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            msg.sender_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(&msg.wxid)
        .to_string()
}

/// Loads local bytes + filename for an inbox message, downloading from WeChat on demand if needed.
async fn load_message_media_bytes(
    state: &WebUiState,
    msg: &InboxMessage,
) -> Option<(Vec<u8>, String, Option<String>)> {
    if let Some(att_id) = msg.attachment_id.as_deref()
        && let Some(path) = resolve_media_file(att_id)
        && let Ok(bytes) = tokio::fs::read(&path).await
        && !bytes.is_empty()
    {
        let meta = read_media_meta(state, att_id).await;
        let name = meta
            .as_ref()
            .and_then(|m| m.get("name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                parse_details_json(msg)
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| {
                let (_, ext) = detect_mime_and_ext(&bytes, None);
                format!("media-{}.{ext}", msg.id)
            });
        return Some((bytes, name, Some(att_id.to_string())));
    }

    if let Some((att_id, bytes, name)) = try_download_inbox_media_on_demand(state, msg).await {
        return Some((bytes, name, Some(att_id)));
    }
    None
}

async fn resolve_self_display_name(
    state: &WebUiState,
    session: &AccountSession,
    conv_wxid: &str,
) -> String {
    if !session.nickname.trim().is_empty() {
        return session.nickname.clone();
    }
    if (conv_wxid.ends_with("@chatroom") || conv_wxid.ends_with("@im.chatroom"))
        && let Ok(Some(member)) = state.store.get_room_member(conv_wxid, &session.wxid).await
        && !member.best_name().trim().is_empty()
    {
        return member.best_name().to_string();
    }
    if let Ok(Some(contact)) = state.store.get_contact(&session.wxid).await
        && !contact.display_name().trim().is_empty()
    {
        return contact.display_name().to_string();
    }
    session.wxid.clone()
}

async fn resolve_merged_title(
    state: &WebUiState,
    messages: &[InboxMessage],
    self_name: &str,
    custom_title: Option<&str>,
    en: bool,
) -> String {
    if let Some(t) = custom_title.map(str::trim).filter(|s| !s.is_empty()) {
        return t.chars().take(64).collect();
    }
    let first_wxid = messages.first().map(|m| m.wxid.as_str()).unwrap_or("");
    let all_same_conv = messages.iter().all(|m| m.wxid == first_wxid);
    if !all_same_conv || first_wxid.is_empty() {
        return if en {
            "Chat History".into()
        } else {
            "聊天记录".into()
        };
    }
    if first_wxid.ends_with("@chatroom") || first_wxid.ends_with("@im.chatroom") {
        return if en {
            "Group Chat History".into()
        } else {
            "群聊的聊天记录".into()
        };
    }
    let peer_name = if let Ok(Some(c)) = state.store.get_contact(first_wxid).await {
        let dn = c.display_name();
        if !dn.trim().is_empty() {
            dn.to_string()
        } else {
            first_wxid.to_string()
        }
    } else {
        first_wxid.to_string()
    };
    if en {
        format!("Chat History for {self_name} and {peer_name}")
    } else {
        format!("{self_name}和{peer_name}的聊天记录")
    }
}

pub struct PreparedRecordItem {
    pub xml: String,
    pub summary_line: String,
}

/// Converts a single `InboxMessage` into a WeChat `<dataitem>` XML snippet for a `type=19`
/// merged chat history, reusing valid recent WeChat CDN credentials when possible and
/// transparently uploading local/outbound media via `/Tools/UploadFileBinary` otherwise.
async fn build_record_dataitem(
    state: &WebUiState,
    session: &AccountSession,
    msg: &InboxMessage,
    index: usize,
    self_name: &str,
    en: bool,
) -> PreparedRecordItem {
    let esc = bridge_core::escape_html;
    let sender = resolve_sender_label(msg, self_name);
    let ts = if msg.timestamp > 0 {
        msg.timestamp
    } else {
        Utc::now().timestamp()
    };
    let time_str = format_record_time(ts);
    let data_id = format!("fwd_{}_{}", msg.id, index);
    let msg_type = msg.msg_type.as_deref().unwrap_or("text");
    let src_xml = extract_source_xml(msg.source.as_deref());
    let details = parse_details_json(msg);
    let recent = is_recent_for_cdn_reuse(ts);

    let meta_xml = format!(
        "<sourcename>{}</sourcename><sourcetime>{}</sourcetime><srcMsgCreateTime>{}</srcMsgCreateTime>",
        esc(&sender),
        esc(&time_str),
        ts
    );

    match msg_type {
        "image" | "emoji" | "sticker" => {
            // 1. Prefer reusing valid recent WeChat `<img>` CDN URLs directly.
            if msg_type == "image"
                && recent
                && let Some(ref xml) = src_xml
            {
                let aes_key = extract_xml_attr(xml, "aeskey");
                let big_url = extract_xml_attr(xml, "cdnbigimgurl");
                let mid_url = extract_xml_attr(xml, "cdnmidimgurl");
                let data_url = if !big_url.is_empty() {
                    big_url
                } else {
                    mid_url
                };
                if !aes_key.is_empty() && !data_url.is_empty() {
                    let thumb_url = {
                        let u = extract_xml_attr(xml, "cdnthumburl");
                        if u.is_empty() { data_url.clone() } else { u }
                    };
                    let thumb_key = {
                        let k = extract_xml_attr(xml, "cdnthumbaeskey");
                        if k.is_empty() { aes_key.clone() } else { k }
                    };
                    let thumb_len = extract_xml_attr(xml, "cdnthumblength");
                    let thumb_w = extract_xml_attr(xml, "cdnthumbwidth");
                    let thumb_h = extract_xml_attr(xml, "cdnthumbheight");
                    let data_len = {
                        let hd = extract_xml_attr(xml, "hdlength");
                        if !hd.is_empty() && hd != "0" {
                            hd
                        } else {
                            extract_xml_attr(xml, "length")
                        }
                    };
                    let md5 = extract_xml_attr(xml, "md5");
                    let item_xml = format!(
                        "<dataitem datatype=\"2\" dataid=\"{}\"><cdnthumburl>{}</cdnthumburl><cdnthumbkey>{}</cdnthumbkey><thumbsize>{}</thumbsize><thumbwidth>{}</thumbwidth><thumbheight>{}</thumbheight><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><datafmt>jpg</datafmt><thumbfiletype>1</thumbfiletype><filetype>2</filetype>{}</dataitem>",
                        esc(&data_id),
                        esc(&thumb_url),
                        esc(&thumb_key),
                        esc(if thumb_len.is_empty() { "0" } else { &thumb_len }),
                        esc(if thumb_w.is_empty() { "100" } else { &thumb_w }),
                        esc(if thumb_h.is_empty() { "100" } else { &thumb_h }),
                        esc(&data_url),
                        esc(&aes_key),
                        esc(&md5),
                        esc(if data_len.is_empty() { "0" } else { &data_len }),
                        meta_xml,
                    );
                    let tag = if en { "[Image]" } else { "[图片]" };
                    return PreparedRecordItem {
                        xml: item_xml,
                        summary_line: format!("{sender}: {tag}"),
                    };
                }
            }

            // 2. Fallback: load local/on-demand image bytes and upload via `/Tools/UploadFileBinary`.
            if let Some((raw_bytes, orig_name, _)) = load_message_media_bytes(state, msg).await
                && raw_bytes.len() <= MAX_RECORD_UPLOAD_BYTES
            {
                let (mime, ext) = detect_mime_and_ext(&raw_bytes, Some(&orig_name));
                let (upload_bytes, fmt) = if matches!(mime, "image/jpeg" | "image/png" | "image/gif")
                {
                    (raw_bytes, ext.to_string())
                } else if let Ok(png) = bridge_media::convert_image_to_png(&raw_bytes) {
                    (png, "png".to_string())
                } else {
                    (raw_bytes, ext.to_string())
                };
                let full_md5 = md5_hex(&upload_bytes);
                let upload_name = format!("img_{}.{fmt}", msg.id);
                if let Ok(uploaded) = state
                    .wx
                    .upload_file_cdn(&session.wxid, &upload_name, upload_bytes)
                    .await
                {
                    let item_xml = format!(
                        "<dataitem datatype=\"2\" dataid=\"{}\"><cdnthumburl>{}</cdnthumburl><cdnthumbkey>{}</cdnthumbkey><thumbfullmd5>{}</thumbfullmd5><thumbsize>{}</thumbsize><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><datafmt>{}</datafmt><thumbfiletype>5</thumbfiletype><filetype>5</filetype>{}</dataitem>",
                        esc(&data_id),
                        esc(&uploaded.cdn_url),
                        esc(&uploaded.cdn_key),
                        esc(&full_md5),
                        uploaded.total_len,
                        esc(&uploaded.cdn_url),
                        esc(&uploaded.cdn_key),
                        esc(&full_md5),
                        uploaded.total_len,
                        esc(&fmt),
                        meta_xml,
                    );
                    let tag = if msg_type == "image" {
                        if en { "[Image]" } else { "[图片]" }
                    } else if en {
                        "[Sticker]"
                    } else {
                        "[表情]"
                    };
                    return PreparedRecordItem {
                        xml: item_xml,
                        summary_line: format!("{sender}: {tag}"),
                    };
                }
            }
        }
        "file" | "audio" => {
            let fallback_title = details
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    let b = msg.body.trim();
                    (!b.is_empty() && !b.starts_with('<')).then(|| b.to_string())
                })
                .unwrap_or_else(|| format!("file-{}", msg.id));

            // 1. Reuse recent WeChat `<appattach>` CDN directly.
            if recent
                && let Some(ref xml) = src_xml
                && let Some(app) = bridge_core::parse_app_msg(xml)
                && !app.cdn_attach_url.is_empty()
                && !app.aes_key.is_empty()
            {
                let title = if !app.title.trim().is_empty() {
                    app.title.trim().to_string()
                } else {
                    fallback_title.clone()
                };
                let ext = if !app.file_ext.trim().is_empty() {
                    app.file_ext.trim().to_string()
                } else {
                    title.rsplit_once('.').map(|(_, e)| e).unwrap_or("").to_string()
                };
                let item_xml = format!(
                    "<dataitem datatype=\"8\" dataid=\"{}\"><datatitle>{}</datatitle><datafmt>{}</datafmt><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><filetype>5</filetype>{}</dataitem>",
                    esc(&data_id),
                    esc(&title),
                    esc(&ext),
                    esc(&app.cdn_attach_url),
                    esc(&app.aes_key),
                    esc(&app.md5),
                    app.total_len,
                    meta_xml,
                );
                let tag = if en { "[File]" } else { "[文件]" };
                return PreparedRecordItem {
                    xml: item_xml,
                    summary_line: format!("{sender}: {tag}{title}"),
                };
            }

            // 2. Fallback: load local/on-demand bytes and upload via `/Tools/UploadFileBinary`.
            if let Some((bytes, orig_name, _)) = load_message_media_bytes(state, msg).await
                && bytes.len() <= MAX_RECORD_UPLOAD_BYTES
            {
                let title = if !orig_name.trim().is_empty() && !orig_name.starts_with("media-") {
                    orig_name
                } else {
                    fallback_title.clone()
                };
                let ext = title
                    .rsplit_once('.')
                    .map(|(_, e)| e)
                    .unwrap_or("")
                    .to_string();
                let full_md5 = md5_hex(&bytes);
                if let Ok(uploaded) = state
                    .wx
                    .upload_file_cdn(&session.wxid, &title, bytes)
                    .await
                {
                    let item_xml = format!(
                        "<dataitem datatype=\"8\" dataid=\"{}\"><datatitle>{}</datatitle><datafmt>{}</datafmt><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><filetype>5</filetype>{}</dataitem>",
                        esc(&data_id),
                        esc(&title),
                        esc(&ext),
                        esc(&uploaded.cdn_url),
                        esc(&uploaded.cdn_key),
                        esc(&full_md5),
                        uploaded.total_len,
                        meta_xml,
                    );
                    let tag = if en { "[File]" } else { "[文件]" };
                    return PreparedRecordItem {
                        xml: item_xml,
                        summary_line: format!("{sender}: {tag}{title}"),
                    };
                }
            }
        }
        "video" => {
            // 1. Reuse recent WeChat `<videomsg>` CDN directly.
            if recent
                && let Some(ref xml) = src_xml
            {
                let vid_url = extract_xml_attr(xml, "cdnvideourl");
                let aes_key = extract_xml_attr(xml, "aeskey");
                if !vid_url.is_empty() && !aes_key.is_empty() {
                    let thumb_url = {
                        let u = extract_xml_attr(xml, "cdnthumburl");
                        if u.is_empty() { vid_url.clone() } else { u }
                    };
                    let thumb_key = {
                        let k = extract_xml_attr(xml, "cdnthumbaeskey");
                        if k.is_empty() { aes_key.clone() } else { k }
                    };
                    let thumb_len = extract_xml_attr(xml, "cdnthumblength");
                    let thumb_w = extract_xml_attr(xml, "cdnthumbwidth");
                    let thumb_h = extract_xml_attr(xml, "cdnthumbheight");
                    let data_len = extract_xml_attr(xml, "length");
                    let play_len = extract_xml_attr(xml, "playlength");
                    let md5 = extract_xml_attr(xml, "md5");
                    let item_xml = format!(
                        "<dataitem datatype=\"4\" dataid=\"{}\"><cdnthumburl>{}</cdnthumburl><cdnthumbkey>{}</cdnthumbkey><thumbsize>{}</thumbsize><thumbwidth>{}</thumbwidth><thumbheight>{}</thumbheight><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><datafmt>mp4</datafmt><duration>{}</duration><thumbfiletype>1</thumbfiletype><filetype>4</filetype>{}</dataitem>",
                        esc(&data_id),
                        esc(&thumb_url),
                        esc(&thumb_key),
                        esc(if thumb_len.is_empty() { "0" } else { &thumb_len }),
                        esc(if thumb_w.is_empty() { "100" } else { &thumb_w }),
                        esc(if thumb_h.is_empty() { "120" } else { &thumb_h }),
                        esc(&vid_url),
                        esc(&aes_key),
                        esc(&md5),
                        esc(if data_len.is_empty() { "0" } else { &data_len }),
                        esc(if play_len.is_empty() { "1" } else { &play_len }),
                        meta_xml,
                    );
                    let tag = if en { "[Video]" } else { "[视频]" };
                    return PreparedRecordItem {
                        xml: item_xml,
                        summary_line: format!("{sender}: {tag}"),
                    };
                }
            }

            // 2. Fallback: upload local video bytes via `/Tools/UploadFileBinary` as video/file item.
            if let Some((bytes, orig_name, _)) = load_message_media_bytes(state, msg).await
                && bytes.len() <= MAX_RECORD_UPLOAD_BYTES
            {
                let full_md5 = md5_hex(&bytes);
                let title = if orig_name.to_ascii_lowercase().ends_with(".mp4") {
                    orig_name
                } else {
                    format!("video-{}.mp4", msg.id)
                };
                if let Ok(uploaded) = state
                    .wx
                    .upload_file_cdn(&session.wxid, &title, bytes)
                    .await
                {
                    let item_xml = format!(
                        "<dataitem datatype=\"8\" dataid=\"{}\"><datatitle>{}</datatitle><datafmt>mp4</datafmt><cdndataurl>{}</cdndataurl><cdndatakey>{}</cdndatakey><fullmd5>{}</fullmd5><datasize>{}</datasize><filetype>5</filetype>{}</dataitem>",
                        esc(&data_id),
                        esc(&title),
                        esc(&uploaded.cdn_url),
                        esc(&uploaded.cdn_key),
                        esc(&full_md5),
                        uploaded.total_len,
                        meta_xml,
                    );
                    let tag = if en { "[Video]" } else { "[视频]" };
                    return PreparedRecordItem {
                        xml: item_xml,
                        summary_line: format!("{sender}: {tag}"),
                    };
                }
            }
        }
        "link" | "official_account" | "article" => {
            let title = details
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&msg.body);
            let desc = details
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let url = details
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !url.is_empty() {
                let item_xml = format!(
                    "<dataitem datatype=\"5\" dataid=\"{}\"><datatitle>{}</datatitle><datadesc>{}</datadesc><link>{}</link><weburlitem><pagetitle>{}</pagetitle><pagedesc>{}</pagedesc></weburlitem>{}</dataitem>",
                    esc(&data_id),
                    esc(title),
                    esc(desc),
                    esc(url),
                    esc(title),
                    esc(desc),
                    meta_xml,
                );
                let tag = if en { "[Link]" } else { "[链接]" };
                return PreparedRecordItem {
                    xml: item_xml,
                    summary_line: format!("{sender}: {tag}{title}"),
                };
            }
        }
        "chat_histroy" | "chat_history" => {
            if let Some(ref xml) = src_xml
                && let Some(nested_rec) = extract_recordinfo_xml(xml)
            {
                let nested_title = details
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(if en { "Chat History" } else { "聊天记录" });
                let item_xml = format!(
                    "<dataitem datatype=\"17\" dataid=\"{}\"><datatitle>{}</datatitle><recordxml>{}</recordxml>{}</dataitem>",
                    esc(&data_id),
                    esc(nested_title),
                    nested_rec,
                    meta_xml,
                );
                let tag = if en { "[Chat History]" } else { "[聊天记录]" };
                return PreparedRecordItem {
                    xml: item_xml,
                    summary_line: format!("{sender}: {tag}"),
                };
            }
        }
        "location" => {
            let poi = details
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&msg.body);
            let addr = details
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let lat = details.get("latitude").and_then(Value::as_f64);
            let lng = details.get("longitude").and_then(Value::as_f64);
            if let (Some(lat), Some(lng)) = (lat, lng) {
                let item_xml = format!(
                    "<dataitem datatype=\"6\" dataid=\"{}\"><locitem><label>{}</label><poiname>{}</poiname><lng>{}</lng><lat>{}</lat><scale>15</scale></locitem>{}</dataitem>",
                    esc(&data_id),
                    esc(addr),
                    esc(poi),
                    lng,
                    lat,
                    meta_xml,
                );
                let tag = if en { "[Location]" } else { "[位置]" };
                return PreparedRecordItem {
                    xml: item_xml,
                    summary_line: format!("{sender}: {tag}{poi}"),
                };
            }
        }
        _ => {}
    }

    // Default text / fallback representation (`datatype="1"`).
    let text_body = build_fallback_text(msg, &details, en);
    let item_xml = format!(
        "<dataitem datatype=\"1\" dataid=\"{}\"><datadesc>{}</datadesc>{}</dataitem>",
        esc(&data_id),
        esc(&text_body),
        meta_xml,
    );
    let preview_line: String = text_body
        .replace('\n', " ")
        .chars()
        .take(60)
        .collect();
    PreparedRecordItem {
        xml: item_xml,
        summary_line: format!("{sender}: {preview_line}"),
    }
}

fn build_fallback_text(msg: &InboxMessage, details: &Value, en: bool) -> String {
    let msg_type = msg.msg_type.as_deref().unwrap_or("text");
    let raw = msg.body.trim();
    if matches!(msg_type, "text" | "quote") && !raw.is_empty() && !raw.starts_with('<') {
        return raw.to_string();
    }
    if msg_type == "voice" {
        if let Some(tr_text) = details
            .get("transcriptText")
            .or_else(|| details.get("transcript"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("{} {tr_text}", if en { "[Voice]" } else { "[语音]" });
        }
        return if en { "[Voice]".into() } else { "[语音]".into() };
    }
    let title = details
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let url = details
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let label = match msg_type {
        "image" => if en { "[Image]" } else { "[图片]" },
        "video" => if en { "[Video]" } else { "[视频]" },
        "file" | "audio" => if en { "[File]" } else { "[文件]" },
        "emoji" | "sticker" => if en { "[Sticker]" } else { "[表情]" },
        "link" | "official_account" | "article" => if en { "[Link]" } else { "[链接]" },
        "miniapp" | "mini_app" => if en { "[Mini Program]" } else { "[小程序]" },
        "video_channel" | "video_account" => if en { "[Channels]" } else { "[视频号]" },
        "location" => if en { "[Location]" } else { "[位置]" },
        "contact" => if en { "[Contact Card]" } else { "[名片]" },
        "chat_histroy" | "chat_history" => if en { "[Chat History]" } else { "[聊天记录]" },
        _ => if en { "[Message]" } else { "[消息]" },
    };
    if !title.is_empty() && !url.is_empty() {
        format!("{label} {title}\n{url}")
    } else if !title.is_empty() {
        format!("{label} {title}")
    } else if !raw.is_empty() && !raw.starts_with('<') {
        raw.to_string()
    } else {
        label.to_string()
    }
}

pub fn assemble_merged_appmsg(title: &str, items: &[PreparedRecordItem]) -> String {
    let esc = bridge_core::escape_html;
    let desc: String = items
        .iter()
        .take(4)
        .map(|i| i.summary_line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let items_xml: String = items.iter().map(|i| i.xml.as_str()).collect();
    let recordinfo = format!(
        "<recordinfo><title>{}</title><desc>{}</desc><datalist count=\"{}\">{}</datalist></recordinfo>",
        esc(title),
        esc(&desc),
        items.len(),
        items_xml,
    );
    let safe_cdata = escape_cdata(&recordinfo);
    format!(
        "<appmsg appid=\"\" sdkver=\"0\"><title>{}</title><des>{}</des><type>19</type><url>https://support.weixin.qq.com/cgi-bin/mmsupport-bin/readtemplate?t=page/favorite_record__w_unsupport</url><recorditem><![CDATA[{}]]></recorditem></appmsg>",
        esc(title),
        esc(&desc),
        safe_cdata,
    )
}

#[allow(clippy::too_many_arguments)]
async fn persist_and_broadcast_forwarded(
    state: &WebUiState,
    session: &AccountSession,
    target_wxid: &str,
    self_name: &str,
    receipt: &wechat_pad::SendReceipt,
    msg_type: &str,
    body: String,
    attachment_id: Option<String>,
    wire_type: i32,
    app_type: i32,
    source_xml: Option<&str>,
    extra_details: Option<Value>,
) -> anyhow::Result<InboxMessage> {
    let ts_sec = if receipt.create_time > 0 {
        receipt.create_time
    } else {
        Utc::now().timestamp()
    };
    let client_id = receipt
        .client_msg_id
        .filter(|id| *id > 0)
        .or_else(|| (receipt.msg_id > 0).then_some(receipt.msg_id));
    let confirmed = !receipt.new_msg_id.is_empty();

    let mut details = json!({
        "origin": "webui",
        "forwarded": true,
        "clientMsgId": client_id,
        "createTime": ts_sec,
    });
    if let Some(Value::Object(map)) = extra_details
        && let Some(dst) = details.as_object_mut()
    {
        for (k, v) in map {
            dst.insert(k, v);
        }
    }

    let mut source = json!({
        "MsgType": wire_type,
        "AppType": app_type,
        "ClientMsgId": client_id.map(|n| n.to_string()),
        "MsgId": receipt.msg_id.to_string(),
        "CreateTime": ts_sec,
        "FromUserName": session.wxid,
        "ToUserName": target_wxid,
        "NewMsgId": receipt.new_msg_id,
    });
    if let Some(xml) = source_xml
        && let Some(obj) = source.as_object_mut()
    {
        obj.insert("xml".into(), json!(xml));
    }

    let mut msg = InboxMessage {
        id: 0,
        request_id: None,
        wxid: target_wxid.to_string(),
        remote_id: confirmed.then_some(receipt.new_msg_id.clone()),
        sender_id: Some(session.wxid.clone()),
        sender_name: Some(self_name.to_string()),
        body,
        direction: "outgoing".into(),
        msg_type: Some(msg_type.to_string()),
        status: if confirmed { "submitted" } else { "unknown" }.into(),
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

    let id = state.store.insert_inbox_message(&msg).await?;
    msg.id = id;
    if confirmed && state.telegram.is_some() {
        let result = sync_message(state, id, false).await;
        if let Ok(Some(current)) = state.store.get_inbox_message(id).await {
            msg = current;
            if !result.status().is_success() && msg.telegram_status.as_deref() == Some("pending") {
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
    Ok(msg)
}

enum PreparedSingleForward {
    ChatRecord {
        title: String,
        appmsg_xml: String,
    },
    Image {
        bytes: Vec<u8>,
        name: String,
        att_id: Option<String>,
    },
    Emoji {
        bytes: Vec<u8>,
        att_id: Option<String>,
    },
    File {
        bytes: Option<Vec<u8>>,
        source_msg: Option<Box<InboxMessage>>,
        name: String,
        mime: String,
        size: u64,
        msg_type: &'static str,
        att_id: Option<String>,
        fast_cdn_xml: Option<String>,
    },
    Video {
        bytes: Vec<u8>,
        thumb: Vec<u8>,
        dur_sec: u32,
        att_id: Option<String>,
    },
    AppXml {
        app_type: i32,
        msg_type: String,
        body: String,
        appmsg_xml: String,
        details: Option<Value>,
        fallback_text: String,
    },
    Location {
        lat: f64,
        lng: f64,
        title: String,
        address: String,
    },
    Text {
        text: String,
    },
}

async fn prepare_single_forward(
    state: &WebUiState,
    msg: &InboxMessage,
    en: bool,
) -> PreparedSingleForward {
    let msg_type = msg.msg_type.as_deref().unwrap_or("text");
    let src_xml = extract_source_xml(msg.source.as_deref());
    let details = parse_details_json(msg);

    match msg_type {
        "chat_histroy" | "chat_history" => {
            if let Some(ref xml) = src_xml
                && let Some(appmsg) = extract_appmsg_fragment(xml)
            {
                let title = details
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        bridge_core::parse_app_msg(xml)
                            .map(|a| a.title)
                            .filter(|s| !s.trim().is_empty())
                    })
                    .unwrap_or_else(|| {
                        if en {
                            "Chat History".into()
                        } else {
                            "聊天记录".into()
                        }
                    });
                return PreparedSingleForward::ChatRecord {
                    title,
                    appmsg_xml: appmsg,
                };
            }
        }
        "image" => {
            if let Some((raw, name, att_id)) = load_message_media_bytes(state, msg).await {
                let (mime, _) = detect_mime_and_ext(&raw, Some(&name));
                let send_bytes = if matches!(mime, "image/jpeg" | "image/png") {
                    raw
                } else {
                    bridge_media::convert_image_to_png(&raw).unwrap_or(raw)
                };
                return PreparedSingleForward::Image {
                    bytes: send_bytes,
                    name,
                    att_id,
                };
            }
        }
        "emoji" | "sticker" => {
            if let Some((bytes, _, att_id)) = load_message_media_bytes(state, msg).await {
                return PreparedSingleForward::Emoji { bytes, att_id };
            }
        }
        "file" | "audio" => {
            // 1. Zero-upload fast-path for recent WeChat files with valid `@cdn_` attachid.
            let fast_cdn = if is_recent_for_cdn_reuse(msg.timestamp)
                && let Some(ref xml) = src_xml
                && let Some(app) = bridge_core::parse_app_msg(xml)
                && let Some(cdn_attach) = extract_reusable_file_attach_id(&app)
            {
                let title = if !app.title.trim().is_empty() {
                    app.title.trim().to_string()
                } else {
                    details
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(&msg.body)
                        .trim()
                        .to_string()
                };
                build_clean_file_forward_xml(&title, app.total_len, &cdn_attach, &app.file_ext)
                    .map(|clean_xml| (title, app.total_len, clean_xml))
            } else {
                None
            };
            if let Some((name, size, clean_xml)) = fast_cdn {
                let (_, ext) = detect_mime_and_ext(&[], Some(&name));
                let _ = ext;
                let mime = details
                    .get("mime")
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream")
                    .to_string();
                return PreparedSingleForward::File {
                    bytes: None,
                    source_msg: Some(Box::new(msg.clone())),
                    name,
                    mime,
                    size,
                    msg_type: if msg_type == "audio" { "audio" } else { "file" },
                    att_id: msg.attachment_id.clone(),
                    fast_cdn_xml: Some(clean_xml),
                };
            }
            if let Some((bytes, name, att_id)) = load_message_media_bytes(state, msg).await {
                let (mime, _) = detect_mime_and_ext(&bytes, Some(&name));
                let size = bytes.len() as u64;
                return PreparedSingleForward::File {
                    bytes: Some(bytes),
                    source_msg: None,
                    name,
                    mime: mime.to_string(),
                    size,
                    msg_type: if msg_type == "audio" { "audio" } else { "file" },
                    att_id,
                    fast_cdn_xml: None,
                };
            }
        }
        "video" => {
            if let Some((bytes, name, att_id)) = load_message_media_bytes(state, msg).await {
                let (_, ext) = detect_mime_and_ext(&bytes, Some(&name));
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
                return PreparedSingleForward::Video {
                    bytes,
                    thumb,
                    dur_sec,
                    att_id,
                };
            }
        }
        "link" | "official_account" | "article" | "miniapp" | "mini_app" | "video_channel"
        | "video_account" => {
            if let Some(ref xml) = src_xml
                && let Some(appmsg) = extract_appmsg_fragment(xml)
                && let Some(parsed) = bridge_core::parse_app_msg(xml)
                && parsed.app_type > 0
            {
                let fallback_text = build_fallback_text(msg, &details, en);
                return PreparedSingleForward::AppXml {
                    app_type: parsed.app_type,
                    msg_type: msg_type.to_string(),
                    body: if !parsed.title.trim().is_empty() {
                        parsed.title
                    } else {
                        msg.body.clone()
                    },
                    appmsg_xml: appmsg,
                    details: details.is_object().then_some(details),
                    fallback_text,
                };
            }
        }
        "location" => {
            let lat = details.get("latitude").and_then(Value::as_f64);
            let lng = details.get("longitude").and_then(Value::as_f64);
            if let (Some(lat), Some(lng)) = (lat, lng) {
                let title = details
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(&msg.body)
                    .to_string();
                let address = details
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                return PreparedSingleForward::Location {
                    lat,
                    lng,
                    title,
                    address,
                };
            }
        }
        _ => {}
    }

    PreparedSingleForward::Text {
        text: build_fallback_text(msg, &details, en),
    }
}

async fn send_prepared_single(
    state: &WebUiState,
    session: &AccountSession,
    target_wxid: &str,
    self_name: &str,
    item: &PreparedSingleForward,
) -> anyhow::Result<InboxMessage> {
    match item {
        PreparedSingleForward::ChatRecord { title, appmsg_xml } => {
            let receipt = state
                .wx
                .send_app_xml(&session.wxid, target_wxid, appmsg_xml, 19)
                .await?;
            let wrapped_xml = format!("<msg>{appmsg_xml}</msg>");
            persist_and_broadcast_forwarded(
                state,
                session,
                target_wxid,
                self_name,
                &receipt,
                "chat_histroy",
                title.clone(),
                None,
                49,
                19,
                Some(&wrapped_xml),
                Some(json!({ "title": title })),
            )
            .await
        }
        PreparedSingleForward::Image {
            bytes,
            name,
            att_id,
        } => {
            let receipt = state
                .wx
                .send_image(&session.wxid, target_wxid, bytes)
                .await?;
            persist_and_broadcast_forwarded(
                state,
                session,
                target_wxid,
                self_name,
                &receipt,
                "image",
                String::new(),
                att_id.clone(),
                3,
                0,
                None,
                Some(json!({ "title": name, "size": bytes.len() })),
            )
            .await
        }
        PreparedSingleForward::Emoji { bytes, att_id } => {
            let receipt = state
                .wx
                .send_emoji_bytes(&session.wxid, target_wxid, bytes)
                .await?;
            persist_and_broadcast_forwarded(
                state,
                session,
                target_wxid,
                self_name,
                &receipt,
                "emoji",
                String::new(),
                att_id.clone(),
                47,
                0,
                None,
                None,
            )
            .await
        }
        PreparedSingleForward::File {
            bytes,
            source_msg,
            name,
            mime,
            size,
            msg_type,
            att_id,
            fast_cdn_xml,
        } => {
            let mut used_fast_cdn = false;
            let receipt = if let Some(clean_xml) = fast_cdn_xml {
                match state
                    .wx
                    .send_app_xml(&session.wxid, target_wxid, clean_xml, 6)
                    .await
                {
                    Ok(r) => {
                        used_fast_cdn = true;
                        r
                    }
                    Err(err) => {
                        tracing::debug!(%err, "zero-upload file forward rejected; falling back to upload");
                        if let Some(raw) = bytes {
                            state
                                .wx
                                .send_file(&session.wxid, target_wxid, name, raw.clone())
                                .await?
                        } else if let Some(src) = source_msg
                            && let Some((raw, _, _)) = load_message_media_bytes(state, src).await
                        {
                            state
                                .wx
                                .send_file(&session.wxid, target_wxid, name, raw)
                                .await?
                        } else {
                            return Err(err);
                        }
                    }
                }
            } else if let Some(raw) = bytes {
                state
                    .wx
                    .send_file(&session.wxid, target_wxid, name, raw.clone())
                    .await?
            } else {
                anyhow::bail!("missing file bytes for forward");
            };
            let wrapped = if used_fast_cdn {
                fast_cdn_xml.as_deref().map(|x| format!("<msg>{x}</msg>"))
            } else {
                None
            };
            persist_and_broadcast_forwarded(
                state,
                session,
                target_wxid,
                self_name,
                &receipt,
                msg_type,
                name.clone(),
                att_id.clone(),
                49,
                6,
                wrapped.as_deref(),
                Some(json!({ "title": name, "size": size, "mime": mime })),
            )
            .await
        }
        PreparedSingleForward::Video {
            bytes,
            thumb,
            dur_sec,
            att_id,
        } => {
            let receipt = state
                .wx
                .send_video(&session.wxid, target_wxid, bytes, thumb, *dur_sec)
                .await?;
            persist_and_broadcast_forwarded(
                state,
                session,
                target_wxid,
                self_name,
                &receipt,
                "video",
                String::new(),
                att_id.clone(),
                43,
                0,
                None,
                Some(json!({ "size": bytes.len() })),
            )
            .await
        }
        PreparedSingleForward::AppXml {
            app_type,
            msg_type,
            body,
            appmsg_xml,
            details,
            fallback_text,
        } => {
            match state
                .wx
                .send_app_xml(&session.wxid, target_wxid, appmsg_xml, *app_type)
                .await
            {
                Ok(receipt) => {
                    let wrapped_xml = format!("<msg>{appmsg_xml}</msg>");
                    persist_and_broadcast_forwarded(
                        state,
                        session,
                        target_wxid,
                        self_name,
                        &receipt,
                        msg_type,
                        body.clone(),
                        None,
                        49,
                        *app_type,
                        Some(&wrapped_xml),
                        details.clone(),
                    )
                    .await
                }
                Err(_) => {
                    let receipt = state
                        .wx
                        .send_text(&session.wxid, target_wxid, fallback_text, "")
                        .await?;
                    persist_and_broadcast_forwarded(
                        state,
                        session,
                        target_wxid,
                        self_name,
                        &receipt,
                        "text",
                        fallback_text.clone(),
                        None,
                        1,
                        0,
                        None,
                        None,
                    )
                    .await
                }
            }
        }
        PreparedSingleForward::Location {
            lat,
            lng,
            title,
            address,
        } => {
            let receipt = state
                .wx
                .share_location(&session.wxid, target_wxid, *lat, *lng, title, address)
                .await?;
            persist_and_broadcast_forwarded(
                state,
                session,
                target_wxid,
                self_name,
                &receipt,
                "location",
                title.clone(),
                None,
                48,
                0,
                None,
                Some(json!({
                    "title": title,
                    "description": address,
                    "latitude": lat,
                    "longitude": lng,
                })),
            )
            .await
        }
        PreparedSingleForward::Text { text } => {
            let receipt = state
                .wx
                .send_text(&session.wxid, target_wxid, text, "")
                .await?;
            persist_and_broadcast_forwarded(
                state,
                session,
                target_wxid,
                self_name,
                &receipt,
                "text",
                text.clone(),
                None,
                1,
                0,
                None,
                None,
            )
            .await
        }
    }
}

pub(super) async fn handle_messages_forward(
    State(state): State<Arc<WebUiState>>,
    headers: HeaderMap,
    Query(auth): Query<TokenOnly>,
    Json(req): Json<ForwardMessagesRequest>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers, auth.token.as_deref()) {
        return resp;
    }
    let mode = req.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "single" | "merged") {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }

    // Deduplicate & validate targets.
    let mut targets = Vec::new();
    for raw in &req.target_wx_ids {
        let t = raw.trim();
        if t.is_empty() || t.len() > 160 {
            continue;
        }
        if !targets.iter().any(|x: &String| x == t) {
            targets.push(t.to_string());
        }
    }
    if targets.is_empty() || targets.len() > MAX_FORWARD_TARGETS {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }

    // Deduplicate & load source messages.
    let mut unique_ids = Vec::new();
    for &id in &req.message_ids {
        if id > 0 && !unique_ids.contains(&id) {
            unique_ids.push(id);
        }
    }
    if unique_ids.is_empty() || unique_ids.len() > MAX_FORWARD_MESSAGES {
        return error(StatusCode::BAD_REQUEST, "invalidRequest");
    }

    let note = req
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if note.as_ref().is_some_and(|n| n.chars().count() > 2000) {
        return error(StatusCode::BAD_REQUEST, "tooLong");
    }

    let session = match state.require_live_wechat_session().await {
        Ok(s) => s,
        Err(resp) => return resp,
    };

    let en = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().starts_with("en"));

    let mut source_msgs = Vec::with_capacity(unique_ids.len());
    for id in unique_ids {
        if let Ok(Some(row)) = state.store.get_inbox_message(id).await
            && row.hidden == 0
            && row.revoke_status.as_deref() != Some("revoked")
        {
            source_msgs.push(row);
        }
    }
    if source_msgs.is_empty() {
        return error(StatusCode::NOT_FOUND, "messageMissing");
    }
    // Sort chronologically so merged records and sequential forwards read in natural order.
    source_msgs.sort_by_key(|m| (m.timestamp, m.id));

    let source_conv = source_msgs.first().map(|m| m.wxid.as_str()).unwrap_or("");
    let self_name_source = resolve_self_display_name(&state, &session, source_conv).await;

    let mut results = Vec::with_capacity(targets.len());

    if mode == "merged" {
        // Smart fast-path: if forwarding a single existing `chat_histroy` with no custom title,
        // send its original `<appmsg>` verbatim to avoid unnecessary double-nesting.
        let (merged_title, merged_appmsg) = if source_msgs.len() == 1
            && req
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
            && matches!(
                source_msgs[0].msg_type.as_deref(),
                Some("chat_histroy" | "chat_history")
            )
            && let Some(xml) = extract_source_xml(source_msgs[0].source.as_deref())
            && let Some(appmsg) = extract_appmsg_fragment(&xml)
        {
            let title = parse_details_json(&source_msgs[0])
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    bridge_core::parse_app_msg(&xml)
                        .map(|a| a.title)
                        .filter(|s| !s.trim().is_empty())
                })
                .unwrap_or_else(|| {
                    if en {
                        "Chat History".into()
                    } else {
                        "聊天记录".into()
                    }
                });
            (title, appmsg)
        } else {
            let title = resolve_merged_title(
                &state,
                &source_msgs,
                &self_name_source,
                req.title.as_deref(),
                en,
            )
            .await;
            let mut prepared = Vec::with_capacity(source_msgs.len());
            for (idx, msg) in source_msgs.iter().enumerate() {
                prepared.push(
                    build_record_dataitem(&state, &session, msg, idx, &self_name_source, en).await,
                );
            }
            let appmsg = assemble_merged_appmsg(&title, &prepared);
            (title, appmsg)
        };

        let wrapped_xml = format!("<msg>{merged_appmsg}</msg>");
        for target in &targets {
            let self_name_target = resolve_self_display_name(&state, &session, target).await;
            match state
                .wx
                .send_app_xml(&session.wxid, target, &merged_appmsg, 19)
                .await
            {
                Ok(receipt) => {
                    let mut sent_rows = Vec::new();
                    if let Ok(saved) = persist_and_broadcast_forwarded(
                        &state,
                        &session,
                        target,
                        &self_name_target,
                        &receipt,
                        "chat_histroy",
                        merged_title.clone(),
                        None,
                        49,
                        19,
                        Some(&wrapped_xml),
                        Some(json!({ "title": merged_title })),
                    )
                    .await
                    {
                        sent_rows.push(inbox_to_chat_message(saved));
                    }
                    if let Some(ref note_text) = note
                        && let Ok(note_receipt) =
                            state.wx.send_text(&session.wxid, target, note_text, "").await
                        && let Ok(saved_note) = persist_and_broadcast_forwarded(
                            &state,
                            &session,
                            target,
                            &self_name_target,
                            &note_receipt,
                            "text",
                            note_text.clone(),
                            None,
                            1,
                            0,
                            None,
                            None,
                        )
                        .await
                    {
                        sent_rows.push(inbox_to_chat_message(saved_note));
                    }
                    results.push(json!({
                        "wxId": target,
                        "ok": true,
                        "messages": sent_rows,
                    }));
                }
                Err(err) => {
                    tracing::warn!(%err, target = %target, "merged forward SendApp failed");
                    results.push(json!({
                        "wxId": target,
                        "ok": false,
                        "error": err.to_string(),
                    }));
                }
            }
        }
    } else {
        // Prepare each selected message ONCE, then deliver to every target.
        let mut prepared = Vec::with_capacity(source_msgs.len());
        for msg in &source_msgs {
            prepared.push(prepare_single_forward(&state, msg, en).await);
        }

        for target in &targets {
            let self_name_target = resolve_self_display_name(&state, &session, target).await;
            let mut sent_rows = Vec::new();
            let mut target_err: Option<String> = None;

            for item in &prepared {
                match send_prepared_single(&state, &session, target, &self_name_target, item).await
                {
                    Ok(saved) => sent_rows.push(inbox_to_chat_message(saved)),
                    Err(err) => {
                        tracing::warn!(%err, target = %target, "single forward item failed");
                        target_err = Some(err.to_string());
                        break;
                    }
                }
            }

            if target_err.is_none()
                && let Some(ref note_text) = note
                && let Ok(note_receipt) =
                    state.wx.send_text(&session.wxid, target, note_text, "").await
                && let Ok(saved_note) = persist_and_broadcast_forwarded(
                    &state,
                    &session,
                    target,
                    &self_name_target,
                    &note_receipt,
                    "text",
                    note_text.clone(),
                    None,
                    1,
                    0,
                    None,
                    None,
                )
                .await
            {
                sent_rows.push(inbox_to_chat_message(saved_note));
            }

            if let Some(err) = target_err {
                results.push(json!({
                    "wxId": target,
                    "ok": !sent_rows.is_empty(),
                    "partial": !sent_rows.is_empty(),
                    "messages": sent_rows,
                    "error": err,
                }));
            } else {
                results.push(json!({
                    "wxId": target,
                    "ok": true,
                    "messages": sent_rows,
                }));
            }
        }
    }

    let any_ok = results
        .iter()
        .any(|r| r.get("ok").and_then(Value::as_bool).unwrap_or(false));
    if any_ok {
        state.publish_event(WebUiEvent::Contacts);
    }
    Json(json!({
        "ok": any_ok,
        "mode": mode,
        "results": results,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_appmsg_fragment_cleanly() {
        let raw = r#"<?xml version="1.0"?><msg><appmsg appid=""><title>聊天记录</title><type>19</type></appmsg><scene>0</scene></msg>"#;
        assert_eq!(
            extract_appmsg_fragment(raw).as_deref(),
            Some(r#"<appmsg appid=""><title>聊天记录</title><type>19</type></appmsg>"#)
        );
    }

    #[test]
    fn escapes_cdata_terminator() {
        assert_eq!(escape_cdata("a]]>b"), "a]]]]><![CDATA[>b");
    }

    #[test]
    fn assembles_valid_parseable_merged_record() {
        let items = vec![
            PreparedRecordItem {
                xml: "<dataitem datatype=\"1\" dataid=\"d1\"><datadesc>hello &amp; world</datadesc><sourcename>Alice</sourcename><sourcetime>2026-12-28 14:00</sourcetime></dataitem>".into(),
                summary_line: "Alice: hello & world".into(),
            },
            PreparedRecordItem {
                xml: "<dataitem datatype=\"8\" dataid=\"d2\"><datatitle>doc.pdf</datatitle><datafmt>pdf</datafmt><cdndataurl>abc</cdndataurl><cdndatakey>123</cdndatakey><datasize>42</datasize><filetype>5</filetype><sourcename>Bob</sourcename><sourcetime>2026-12-28 14:01</sourcetime></dataitem>".into(),
                summary_line: "Bob: [文件]doc.pdf".into(),
            },
        ];
        let appmsg = assemble_merged_appmsg("测试聊天记录", &items);
        let wrapped = format!("<msg>{appmsg}</msg>");
        let parsed_app = bridge_core::parse_app_msg(&wrapped).expect("parse_app_msg");
        assert_eq!(parsed_app.app_type, 19);
        assert_eq!(parsed_app.title, "测试聊天记录");
        let rec = bridge_core::parse_chat_record(&parsed_app.record_item);
        assert_eq!(rec.title.as_deref(), Some("测试聊天记录"));
        assert_eq!(rec.attachments.len(), 1);
        assert_eq!(rec.attachments[0].kind, "file");
        assert_eq!(rec.attachments[0].title, "doc.pdf");
    }
}
